//! RTMP publishing with frame dropping: port of obs-outputs/rtmp-stream.c
//! (connect / publish sequence of librtmp as OBS drives it, the send queue
//! and check_to_drop_frames). Input is the FLV stream of the encoder
//! (ffmpeg's flv muxer on a pipe); tags are sent as RTMP messages.
//!
//! MEMORY: the send queue holds at most the drop threshold worth of packets
//! (~1 s); older video is dropped instead of growing the buffer.

use parking_lot::{Condvar, Mutex};
use std::collections::{HashMap, VecDeque};
use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

// ---------------------------------------------------------------- AMF0

#[derive(Clone, Debug, PartialEq)]
pub enum Amf {
    Number(f64),
    Bool(bool),
    Str(String),
    Object(Vec<(String, Amf)>),
    Null,
    Undefined,
    EcmaArray(Vec<(String, Amf)>),
}

impl Amf {
    pub fn encode(&self, out: &mut Vec<u8>) {
        match self {
            Amf::Number(n) => {
                out.push(0);
                out.extend_from_slice(&n.to_be_bytes());
            }
            Amf::Bool(b) => {
                out.push(1);
                out.push(*b as u8);
            }
            Amf::Str(s) => {
                out.push(2);
                put_str(out, s);
            }
            Amf::Object(props) => {
                out.push(3);
                put_props(out, props);
            }
            Amf::Null => out.push(5),
            Amf::Undefined => out.push(6),
            Amf::EcmaArray(props) => {
                out.push(8);
                out.extend_from_slice(&(props.len() as u32).to_be_bytes());
                put_props(out, props);
            }
        }
    }
    pub fn get(&self, key: &str) -> Option<&Amf> {
        match self {
            Amf::Object(p) | Amf::EcmaArray(p) => p.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Amf::Str(s) => Some(s),
            _ => None,
        }
    }
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Amf::Number(n) => Some(*n),
            _ => None,
        }
    }
}

fn put_str(out: &mut Vec<u8>, s: &str) {
    out.extend_from_slice(&(s.len() as u16).to_be_bytes());
    out.extend_from_slice(s.as_bytes());
}

fn put_props(out: &mut Vec<u8>, props: &[(String, Amf)]) {
    for (k, v) in props {
        put_str(out, k);
        v.encode(out);
    }
    out.extend_from_slice(&[0, 0, 9]);
}

/// Decode a sequence of AMF0 values (stops at the first unknown type).
pub fn amf_decode(mut b: &[u8]) -> Vec<Amf> {
    let mut out = Vec::new();
    while !b.is_empty() {
        match amf_value(&mut b) {
            Some(v) => out.push(v),
            None => break,
        }
    }
    out
}

fn take<'a>(b: &mut &'a [u8], n: usize) -> Option<&'a [u8]> {
    if b.len() < n {
        return None;
    }
    let (h, t) = b.split_at(n);
    *b = t;
    Some(h)
}

fn amf_string(b: &mut &[u8]) -> Option<String> {
    let l = take(b, 2)?;
    let n = u16::from_be_bytes([l[0], l[1]]) as usize;
    Some(String::from_utf8_lossy(take(b, n)?).into_owned())
}

fn amf_props(b: &mut &[u8]) -> Option<Vec<(String, Amf)>> {
    let mut p = Vec::new();
    loop {
        let k = amf_string(b)?;
        if k.is_empty() && b.first() == Some(&9) {
            take(b, 1)?;
            return Some(p);
        }
        let v = amf_value(b)?;
        p.push((k, v));
    }
}

fn amf_value(b: &mut &[u8]) -> Option<Amf> {
    let t = take(b, 1)?[0];
    Some(match t {
        0 => {
            let n = take(b, 8)?;
            Amf::Number(f64::from_be_bytes(n.try_into().ok()?))
        }
        1 => Amf::Bool(take(b, 1)?[0] != 0),
        2 => Amf::Str(amf_string(b)?),
        3 => Amf::Object(amf_props(b)?),
        5 => Amf::Null,
        6 => Amf::Undefined,
        8 => {
            take(b, 4)?;
            Amf::EcmaArray(amf_props(b)?)
        }
        _ => return None,
    })
}

// ---------------------------------------------------------------- chunks

/// RTMP message types used here.
pub mod msg {
    pub const SET_CHUNK_SIZE: u8 = 1;
    pub const ACK: u8 = 3;
    pub const USER_CONTROL: u8 = 4;
    pub const WINDOW_ACK_SIZE: u8 = 5;
    pub const SET_PEER_BW: u8 = 6;
    pub const AUDIO: u8 = 8;
    pub const VIDEO: u8 = 9;
    pub const DATA_AMF0: u8 = 18;
    pub const COMMAND_AMF0: u8 = 20;
}

pub const OUT_CHUNK_SIZE: usize = 4096;

/// Serialize one message as chunks (type 0 header, then type 3).
pub fn write_message(out: &mut Vec<u8>, csid: u8, ts: u32, typ: u8, stream: u32, payload: &[u8]) {
    let ext = ts >= 0xFF_FFFF;
    let ts24 = if ext { 0xFF_FFFF } else { ts };
    out.push(csid & 0x3f);
    out.extend_from_slice(&ts24.to_be_bytes()[1..]);
    out.extend_from_slice(&(payload.len() as u32).to_be_bytes()[1..]);
    out.push(typ);
    out.extend_from_slice(&stream.to_le_bytes());
    if ext {
        out.extend_from_slice(&ts.to_be_bytes());
    }
    for (i, c) in payload.chunks(OUT_CHUNK_SIZE).enumerate() {
        if i > 0 {
            out.push(0xC0 | (csid & 0x3f));
            if ext {
                out.extend_from_slice(&ts.to_be_bytes());
            }
        }
        out.extend_from_slice(c);
    }
}

#[derive(Clone, Default)]
struct InHeader {
    ts: u32,
    len: usize,
    typ: u8,
    stream: u32,
    buf: Vec<u8>,
}

/// Incoming chunk stream decoder.
pub struct ChunkReader<R> {
    r: R,
    st: ChunkState,
}

#[derive(Default)]
struct ChunkState {
    chunk_size: usize,
    streams: HashMap<u32, InHeader>,
    bytes_read: u64,
}

impl ChunkState {
    fn read(&mut self, r: &mut dyn Read, n: usize) -> io::Result<Vec<u8>> {
        let mut v = vec![0u8; n];
        r.read_exact(&mut v)?;
        self.bytes_read += n as u64;
        Ok(v)
    }
}

pub struct Message {
    pub typ: u8,
    pub ts: u32,
    pub stream: u32,
    pub payload: Vec<u8>,
}

fn next_message(st: &mut ChunkState, r: &mut dyn Read) -> io::Result<Message> {
    loop {
        let b0 = st.read(r, 1)?[0];
        let fmt = b0 >> 6;
        let csid = match b0 & 0x3f {
            0 => 64 + st.read(r, 1)?[0] as u32,
            1 => {
                let b = st.read(r, 2)?;
                64 + b[0] as u32 + b[1] as u32 * 256
            }
            c => c as u32,
        };
        let mut h = st.streams.remove(&csid).unwrap_or_default();
        let mut ts_field = None;
        match fmt {
            0 | 1 | 2 => {
                let n = [11, 7, 3][fmt as usize];
                let b = st.read(r, n)?;
                let t = u32::from_be_bytes([0, b[0], b[1], b[2]]);
                ts_field = Some(t);
                if fmt <= 1 {
                    h.len = u32::from_be_bytes([0, b[3], b[4], b[5]]) as usize;
                    h.typ = b[6];
                }
                if fmt == 0 {
                    h.stream = u32::from_le_bytes([b[7], b[8], b[9], b[10]]);
                }
            }
            _ => {}
        }
        let mut t = ts_field.unwrap_or(0);
        if ts_field == Some(0xFF_FFFF) {
            let b = st.read(r, 4)?;
            t = u32::from_be_bytes([b[0], b[1], b[2], b[3]]);
        }
        if let Some(_) = ts_field {
            if h.buf.is_empty() {
                h.ts = if fmt == 0 { t } else { h.ts.wrapping_add(t) };
            }
        }
        let want = (h.len - h.buf.len()).min(st.chunk_size);
        let data = st.read(r, want)?;
        h.buf.extend_from_slice(&data);
        if h.buf.len() >= h.len {
            let payload = std::mem::take(&mut h.buf);
            let m = Message {
                typ: h.typ,
                ts: h.ts,
                stream: h.stream,
                payload,
            };
            st.streams.insert(csid, h);
            if m.typ == msg::SET_CHUNK_SIZE && m.payload.len() >= 4 {
                let p = &m.payload;
                st.chunk_size =
                    (u32::from_be_bytes([p[0], p[1], p[2], p[3]]) & 0x7fff_ffff).max(1) as usize;
            }
            return Ok(m);
        }
        st.streams.insert(csid, h);
    }
}

impl<R> ChunkReader<R> {
    pub fn new(r: R) -> Self {
        Self {
            r,
            st: ChunkState {
                chunk_size: 128,
                ..Default::default()
            },
        }
    }
    pub fn bytes_read(&self) -> u64 {
        self.st.bytes_read
    }
    /// Next message read from another reader (state kept here).
    pub fn next_from(&mut self, r: &mut impl Read) -> io::Result<Message> {
        next_message(&mut self.st, r)
    }
}

impl<R: Read> ChunkReader<R> {
    /// Next complete message (handles Set Chunk Size itself).
    pub fn next(&mut self) -> io::Result<Message> {
        next_message(&mut self.st, &mut self.r)
    }
}

// ---------------------------------------------------------------- FLV

#[derive(Clone, Debug)]
pub struct FlvTag {
    pub typ: u8,
    pub ts: u32,
    pub data: Vec<u8>,
}

impl FlvTag {
    /// FLV video frame type (1 key, 2 inter, 3 disposable), legacy and
    /// enhanced RTMP headers alike.
    pub fn frame_type(&self) -> u8 {
        self.data.first().map(|b| (b >> 4) & 7).unwrap_or(2)
    }
    /// Codec configuration (AVC/HEVC sequence header): never dropped.
    pub fn is_config(&self) -> bool {
        match self.typ {
            msg::VIDEO => {
                let b = self.data.first().copied().unwrap_or(0);
                if b & 0x80 != 0 && b & 0x0f == 6 {
                    // multitrack: the packet type is in the next byte
                    self.data.get(1).map(|x| x & 0x0f) == Some(0)
                } else if b & 0x80 != 0 {
                    b & 0x0f == 0 // enhanced: PacketTypeSequenceStart
                } else {
                    self.data.get(1) == Some(&0)
                }
            }
            msg::AUDIO => {
                self.data.first().map(|b| b >> 4) == Some(10) && self.data.get(1) == Some(&0)
            }
            _ => true,
        }
    }
}

/// Reads FLV tags from a byte stream.
pub struct FlvReader<R> {
    r: R,
    header_done: bool,
}

impl<R: Read> FlvReader<R> {
    pub fn new(r: R) -> Self {
        Self {
            r,
            header_done: false,
        }
    }
    pub fn next_tag(&mut self) -> io::Result<FlvTag> {
        if !self.header_done {
            let mut h = [0u8; 9];
            self.r.read_exact(&mut h)?;
            if &h[..3] != b"FLV" {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "not FLV"));
            }
            let skip = u32::from_be_bytes([h[5], h[6], h[7], h[8]]) as usize;
            let mut rest = vec![0u8; skip.saturating_sub(9) + 4];
            self.r.read_exact(&mut rest)?;
            self.header_done = true;
        }
        let mut h = [0u8; 11];
        self.r.read_exact(&mut h)?;
        let len = u32::from_be_bytes([0, h[1], h[2], h[3]]) as usize;
        let ts = u32::from_be_bytes([h[7], h[4], h[5], h[6]]);
        let mut data = vec![0u8; len + 4];
        self.r.read_exact(&mut data)?;
        data.truncate(len);
        Ok(FlvTag {
            typ: h[0] & 0x1f,
            ts,
            data,
        })
    }
}

// ---------------------------------------------------------------- queue

/// rtmp-stream.c defaults: DropThreshold 700 ms, PFrameDropThreshold 900 ms.
pub const DROP_THRESHOLD_MS: u32 = 700;
pub const PFRAME_DROP_THRESHOLD_MS: u32 = 900;

/// Packet queue with OBS' frame dropping (check_to_drop_frames).
#[derive(Default)]
pub struct SendQueue {
    q: VecDeque<FlvTag>,
    /// after a drop, skip video until the next keyframe
    wait_key: bool,
    pub dropped: u64,
}

impl SendQueue {
    fn video_span(&self) -> u32 {
        let mut v = self.q.iter().filter(|t| t.typ == msg::VIDEO);
        match (v.next(), self.q.iter().rev().find(|t| t.typ == msg::VIDEO)) {
            (Some(a), Some(b)) => b.ts.saturating_sub(a.ts),
            _ => 0,
        }
    }
    /// drop_frames(): remove queued video below `min_type` priority.
    fn drop_below(&mut self, keep_inter: bool) {
        let before = self.q.len();
        self.q.retain(|t| {
            t.typ != msg::VIDEO
                || t.is_config()
                || t.frame_type() == 1
                || (keep_inter && t.frame_type() == 2)
        });
        self.dropped += (before - self.q.len()) as u64;
    }
    pub fn push(&mut self, t: FlvTag) {
        if t.typ == msg::VIDEO && !t.is_config() {
            if self.wait_key {
                if t.frame_type() != 1 {
                    self.dropped += 1;
                    return;
                }
                self.wait_key = false;
            }
            let span = self.video_span();
            if span > PFRAME_DROP_THRESHOLD_MS {
                // congestion: drop all P/B frames, resume at a keyframe
                self.drop_below(false);
                if t.frame_type() != 1 {
                    self.wait_key = true;
                    self.dropped += 1;
                    return;
                }
            } else if span > DROP_THRESHOLD_MS {
                self.drop_below(true); // disposable (B) frames first
            }
            if span > DROP_THRESHOLD_MS / 2 {
                dbr::congestion();
            } else {
                dbr::stable();
            }
        }
        self.q.push_back(t);
    }
    pub fn pop(&mut self) -> Option<FlvTag> {
        self.q.pop_front()
    }
    pub fn len(&self) -> usize {
        self.q.len()
    }
    pub fn is_empty(&self) -> bool {
        self.q.is_empty()
    }
}

// ---------------------------------------------------------------- client

#[derive(Debug, Clone, PartialEq)]
pub struct RtmpUrl {
    pub host: String,
    pub port: u16,
    pub app: String,
    pub tc_url: String,
    pub key: String,
    /// rtmps:// (TLS)
    pub tls: bool,
}

/// rtmp[s]://host[:port]/app[/inst]/key (OBS joins server and key with '/').
pub fn parse_url(url: &str) -> Option<RtmpUrl> {
    let (tls, rest) = match url.strip_prefix("rtmps://") {
        Some(r) => (true, r),
        None => (false, url.strip_prefix("rtmp://")?),
    };
    let (hostport, path) = rest.split_once('/')?;
    let (host, port) = match hostport.rsplit_once(':') {
        Some((h, p)) => (h.to_string(), p.parse().ok()?),
        None => (hostport.to_string(), if tls { 443 } else { 1935 }),
    };
    let (app, key) = path.rsplit_once('/').unwrap_or((path, ""));
    Some(RtmpUrl {
        tls,
        tc_url: format!("{}://{hostport}/{app}", if tls { "rtmps" } else { "rtmp" }),
        host,
        port,
        app: app.to_string(),
        key: key.to_string(),
    })
}

fn command(name: &str, tx: f64, args: &[Amf]) -> Vec<u8> {
    let mut p = Vec::new();
    Amf::Str(name.into()).encode(&mut p);
    Amf::Number(tx).encode(&mut p);
    for a in args {
        a.encode(&mut p);
    }
    p
}

/// Live stats of a publisher.
#[derive(Default)]
pub struct Stats {
    pub bytes_sent: AtomicU64,
    pub dropped_frames: AtomicU64,
    pub failed: AtomicBool,
    pub connected: AtomicBool,
    /// why it stopped (obs_output stop code) and the last error text
    pub error: Mutex<Option<(crate::StopCode, String)>>,
    /// rtmp_stream_congestion: queued video / drop threshold, in 1/1000
    pub congestion: AtomicU64,
    /// `Publisher::run` returned (stream ended or failed)
    pub finished: AtomicBool,
}

// ---------------------------------------------------------------- transport

/// A connection shared by the receive and send threads (TCP or TLS).
/// Reads poll with a short socket timeout so the lock is never held while
/// waiting for the server (librtmp uses one socket the same way).
trait Transport: Read + Write + Send {
    fn tcp(&self) -> &TcpStream;
}
impl Transport for TcpStream {
    fn tcp(&self) -> &TcpStream {
        self
    }
}
impl Transport for rustls::StreamOwned<rustls::ClientConnection, TcpStream> {
    fn tcp(&self) -> &TcpStream {
        &self.sock
    }
}

type Conn = Arc<Mutex<Box<dyn Transport>>>;

struct ConnRead {
    c: Conn,
    done: Arc<AtomicBool>,
    deadline: Option<std::time::Instant>,
}

impl Read for ConnRead {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            let r = self.c.lock().read(buf);
            match r {
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) =>
                {
                    if self.done.load(Ordering::Relaxed)
                        || self
                            .deadline
                            .map(|d| std::time::Instant::now() > d)
                            .unwrap_or(false)
                    {
                        return Err(io::Error::new(io::ErrorKind::TimedOut, "rtmp: no response"));
                    }
                    std::thread::sleep(Duration::from_millis(2));
                }
                r => return r,
            }
        }
    }
}

fn send(c: &Conn, data: &[u8]) -> io::Result<()> {
    let mut g = c.lock();
    g.write_all(data)?;
    g.flush()
}

/// Dynamic bitrate (rtmp-stream.c dbr_*): lower the encoder bitrate on
/// congestion, restore it gradually once the connection is stable.
pub mod dbr {
    use parking_lot::Mutex;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    use std::time::{Duration, Instant};
    pub static ENABLED: AtomicBool = AtomicBool::new(false);
    static ORIG: AtomicU32 = AtomicU32::new(0);
    static CUR: AtomicU32 = AtomicU32::new(0);
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    pub fn start(kbps: u32) {
        ORIG.store(kbps, Ordering::Relaxed);
        CUR.store(kbps, Ordering::Relaxed);
        *LAST.lock() = Some(Instant::now());
    }
    pub fn stop() {
        ORIG.store(0, Ordering::Relaxed);
    }
    /// Current target in kbps (0 = not active).
    pub fn target() -> u32 {
        if ENABLED.load(Ordering::Relaxed) { CUR.load(Ordering::Relaxed) } else { ORIG.load(Ordering::Relaxed) }
    }
    pub(super) fn congestion() {
        let orig = ORIG.load(Ordering::Relaxed);
        if orig == 0 || !ENABLED.load(Ordering::Relaxed) {
            return;
        }
        let mut l = LAST.lock();
        if l.is_some_and(|t| t.elapsed() < Duration::from_secs(1)) {
            return;
        }
        let cur = CUR.load(Ordering::Relaxed);
        CUR.store((cur * 85 / 100).max(orig / 5).max(50), Ordering::Relaxed);
        *l = Some(Instant::now());
    }
    pub(super) fn stable() {
        let orig = ORIG.load(Ordering::Relaxed);
        let cur = CUR.load(Ordering::Relaxed);
        if orig == 0 || cur >= orig {
            return;
        }
        let mut l = LAST.lock();
        if l.is_some_and(|t| t.elapsed() >= Duration::from_secs(10)) {
            CUR.store((cur + orig / 20).min(orig), Ordering::Relaxed);
            *l = Some(Instant::now());
        }
    }
}

/// Advanced > Network (OBS: BindIP, LowLatencyEnable). None = default.
/// (bind IP, low latency, IP family: 0 both / 4 IPv4 only / 6 IPv6 only)
pub static NETWORK: Mutex<(Option<std::net::IpAddr>, bool, u8)> = Mutex::new((None, false, 0));

/// Advanced > Network "Enable network optimizations" (NewSocketLoopEnable).
/// OBS' Windows socket loop sizes SO_SNDBUF from the ideal send backlog;
/// a large send buffer is used here instead.
pub static NEW_SOCKET_LOOP: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn ip_family_code(s: &str) -> u8 {
    match s {
        "IPv4 Only" => 4,
        "IPv6 Only" => 6,
        _ => 0,
    }
}

fn tcp_connect(host: &str, port: u16) -> io::Result<TcpStream> {
    use std::net::ToSocketAddrs;
    let (bind, low_latency, family) = *NETWORK.lock();
    let mut last = io::Error::new(io::ErrorKind::NotFound, "rtmp: host not found");
    for addr in (host, port).to_socket_addrs()? {
        if bind.is_some_and(|b| b.is_ipv4() != addr.is_ipv4())
            || (family == 4 && !addr.is_ipv4())
            || (family == 6 && addr.is_ipv4())
        {
            continue;
        }
        let sock = socket2::Socket::new(
            socket2::Domain::for_address(addr),
            socket2::Type::STREAM,
            Some(socket2::Protocol::TCP),
        )?;
        if let Some(b) = bind {
            sock.bind(&std::net::SocketAddr::new(b, 0).into())?;
        }
        if low_latency {
            // small send buffer so congestion is seen (and frames dropped) early
            let _ = sock.set_send_buffer_size(64 * 1024);
        } else if NEW_SOCKET_LOOP.load(std::sync::atomic::Ordering::Relaxed) {
            let _ = sock.set_send_buffer_size(4 * 1024 * 1024);
        }
        match sock.connect_timeout(&addr.into(), Duration::from_secs(10)) {
            Ok(()) => return Ok(sock.into()),
            Err(e) => last = e,
        }
    }
    Err(last)
}

fn open(u: &RtmpUrl) -> io::Result<Conn> {
    let tcp = tcp_connect(&u.host, u.port)?;
    tcp.set_nodelay(true)?;
    tcp.set_read_timeout(Some(Duration::from_millis(5)))?;
    let t: Box<dyn Transport> = if u.tls {
        let mut roots = rustls::RootCertStore::empty();
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        #[cfg(test)]
        if let Some(c) = tests::TEST_ROOT.lock().clone() {
            let _ = roots.add(c);
        }
        #[allow(deprecated)]
        let cfg = rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .map_err(io::Error::other)?
        .with_root_certificates(roots)
        .with_no_client_auth();
        let name = rustls::pki_types::ServerName::try_from(u.host.clone())
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
        let conn = rustls::ClientConnection::new(Arc::new(cfg), name).map_err(io::Error::other)?;
        Box::new(rustls::StreamOwned::new(conn, tcp))
    } else {
        Box::new(tcp)
    };
    Ok(Arc::new(Mutex::new(t)))
}

fn handshake(s: &mut (impl Read + Write)) -> io::Result<()> {
    let mut c0c1 = vec![3u8];
    let mut c1 = vec![0u8; 1536];
    let seed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(1);
    let mut x = seed | 1;
    for b in c1[8..].iter_mut() {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        *b = x as u8;
    }
    c0c1.extend_from_slice(&c1);
    s.write_all(&c0c1)?;
    s.flush()?;
    let mut s0s1 = vec![0u8; 1 + 1536];
    s.read_exact(&mut s0s1)?;
    s.write_all(&s0s1[1..])?; // C2 = S1
    s.flush()?;
    let mut s2 = vec![0u8; 1536];
    s.read_exact(&mut s2)?;
    Ok(())
}

/// Connect and publish: returns the socket, a reader and the stream id.
fn connect_publish(u: &RtmpUrl) -> io::Result<(Conn, ChunkReader<ConnRead>, u32)> {
    let conn = open(u)?;
    let done = Arc::new(AtomicBool::new(false));
    let mut rd = ConnRead {
        c: conn.clone(),
        done,
        deadline: Some(std::time::Instant::now() + Duration::from_secs(10)),
    };
    struct Duplex<'a>(&'a mut ConnRead, &'a Conn);
    impl Read for Duplex<'_> {
        fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
            self.0.read(b)
        }
    }
    impl Write for Duplex<'_> {
        fn write(&mut self, b: &[u8]) -> io::Result<usize> {
            send(self.1, b).map(|_| b.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    handshake(&mut Duplex(&mut rd, &conn))?;
    let s = &conn;
    let mut out = Vec::new();
    write_message(
        &mut out,
        2,
        0,
        msg::SET_CHUNK_SIZE,
        0,
        &(OUT_CHUNK_SIZE as u32).to_be_bytes(),
    );
    let connect = command(
        "connect",
        1.0,
        &[Amf::Object(vec![
            ("app".into(), Amf::Str(u.app.clone())),
            ("type".into(), Amf::Str("nonprivate".into())),
            (
                "flashVer".into(),
                Amf::Str("FMLE/3.0 (compatible; FMSc/1.0)".into()),
            ),
            ("swfUrl".into(), Amf::Str(u.tc_url.clone())),
            ("tcUrl".into(), Amf::Str(u.tc_url.clone())),
        ])],
    );
    write_message(&mut out, 3, 0, msg::COMMAND_AMF0, 0, &connect);
    send(s, &out)?;
    let mut r = ChunkReader::new(rd);
    let mut stage = 0; // 0 connect, 1 createStream, 2 publish
    let mut stream_id = 0u32;
    loop {
        let m = r.next()?;
        if m.typ != msg::COMMAND_AMF0 {
            continue;
        }
        let v = amf_decode(&m.payload);
        let name = v.first().and_then(|a| a.as_str()).unwrap_or("");
        match (stage, name) {
            (0, "_result") => {
                let mut out = Vec::new();
                for (n, tx) in [("releaseStream", 2.0), ("FCPublish", 3.0)] {
                    write_message(
                        &mut out,
                        3,
                        0,
                        msg::COMMAND_AMF0,
                        0,
                        &command(n, tx, &[Amf::Null, Amf::Str(u.key.clone())]),
                    );
                }
                write_message(
                    &mut out,
                    3,
                    0,
                    msg::COMMAND_AMF0,
                    0,
                    &command("createStream", 4.0, &[Amf::Null]),
                );
                send(s, &out)?;
                stage = 1;
            }
            (1, "_result") if v.get(1).and_then(|a| a.as_f64()) == Some(4.0) => {
                stream_id = v.get(3).and_then(|a| a.as_f64()).unwrap_or(1.0) as u32;
                let mut out = Vec::new();
                write_message(
                    &mut out,
                    4,
                    0,
                    msg::COMMAND_AMF0,
                    stream_id,
                    &command(
                        "publish",
                        5.0,
                        &[Amf::Null, Amf::Str(u.key.clone()), Amf::Str("live".into())],
                    ),
                );
                send(s, &out)?;
                stage = 2;
            }
            (_, "onStatus") => {
                let code = v
                    .get(3)
                    .and_then(|o| o.get("code"))
                    .and_then(|c| c.as_str())
                    .unwrap_or("")
                    .to_string();
                if code == "NetStream.Publish.Start" {
                    r.r.deadline = None;
                    return Ok((conn.clone(), r, stream_id));
                }
                if code.contains("Failed") || code.contains("BadName") || code.contains("Rejected")
                {
                    return Err(io::Error::new(io::ErrorKind::PermissionDenied, code));
                }
            }
            (_, "_error") => {
                let desc = v
                    .get(3)
                    .and_then(|o| o.get("description").or_else(|| o.get("code")))
                    .and_then(|c| c.as_str())
                    .unwrap_or("connect rejected")
                    .to_string();
                return Err(io::Error::new(io::ErrorKind::ConnectionRefused, desc));
            }
            _ => {}
        }
    }
}

/// A running publisher: feed FLV with [`Publisher::run`] on any reader.
pub struct Publisher {
    pub stats: Arc<Stats>,
}

impl Publisher {
    /// Connect, then send every FLV tag read from `flv` until it ends or
    /// the connection fails. Blocks; run it on its own thread.
    pub fn run(url: &str, flv: impl Read, stats: Arc<Stats>) -> io::Result<()> {
        let r = Self::run_inner(url, flv, &stats);
        stats.finished.store(true, Ordering::Relaxed);
        r
    }

    fn run_inner(url: &str, flv: impl Read, stats: &Arc<Stats>) -> io::Result<()> {
        let u = parse_url(url)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "bad rtmp url"))?;
        let (sock, mut reader, stream_id) = match connect_publish(&u) {
            Ok(v) => v,
            Err(e) => {
                let code = match e.kind() {
                    io::ErrorKind::PermissionDenied => crate::StopCode::InvalidStream,
                    io::ErrorKind::InvalidInput => crate::StopCode::BadPath,
                    _ => crate::StopCode::ConnectFailed,
                };
                *stats.error.lock() = Some((code, e.to_string()));
                stats.failed.store(true, Ordering::Relaxed);
                return Err(e);
            }
        };
        stats.connected.store(true, Ordering::Relaxed);
        let queue = Arc::new((Mutex::new(SendQueue::default()), Condvar::new()));
        let done = reader.r.done.clone();
        // control messages from the server (ping, ack window)
        let ctrl_sock = sock.clone();
        let d2 = done.clone();
        std::thread::Builder::new()
            .name("rtmp: recv".into())
            .spawn(move || {
                let mut window = 2_500_000u64;
                let mut acked = 0u64;
                while !d2.load(Ordering::Relaxed) {
                    let Ok(m) = reader.next() else { break };
                    let mut out = Vec::new();
                    match m.typ {
                        msg::WINDOW_ACK_SIZE if m.payload.len() >= 4 => {
                            let p = &m.payload;
                            window = u32::from_be_bytes([p[0], p[1], p[2], p[3]]) as u64;
                        }
                        msg::USER_CONTROL if m.payload.len() >= 6 && m.payload[1] == 6 => {
                            // PingRequest -> PingResponse
                            let mut p = vec![0, 7];
                            p.extend_from_slice(&m.payload[2..6]);
                            write_message(&mut out, 2, 0, msg::USER_CONTROL, 0, &p);
                        }
                        _ => {}
                    }
                    if reader.bytes_read() - acked >= window / 2 {
                        acked = reader.bytes_read();
                        write_message(&mut out, 2, 0, msg::ACK, 0, &(acked as u32).to_be_bytes());
                    }
                    if !out.is_empty() && send(&ctrl_sock, &out).is_err() {
                        break;
                    }
                }
            })?;
        // sender
        let (q2, d3, st2) = (queue.clone(), done.clone(), stats.clone());
        let send_sock = sock.clone();
        let sender = std::thread::Builder::new()
            .name("rtmp: send".into())
            .spawn(move || -> io::Result<()> {
                let mut buf = Vec::with_capacity(64 * 1024);
                loop {
                    let tag = {
                        let (m, cv) = &*q2;
                        let mut g = m.lock();
                        loop {
                            if let Some(t) = g.pop() {
                                break Some(t);
                            }
                            if d3.load(Ordering::Relaxed) {
                                break None;
                            }
                            cv.wait_for(&mut g, Duration::from_millis(100));
                        }
                    };
                    let Some(t) = tag else { return Ok(()) };
                    buf.clear();
                    let (csid, payload) = match t.typ {
                        msg::DATA_AMF0 => {
                            // onMetaData is sent as @setDataFrame like OBS
                            let mut p = Vec::new();
                            Amf::Str("@setDataFrame".into()).encode(&mut p);
                            p.extend_from_slice(&t.data);
                            (5, p)
                        }
                        msg::AUDIO => (4, t.data),
                        _ => (6, t.data),
                    };
                    write_message(&mut buf, csid, t.ts, t.typ, stream_id, &payload);
                    send(&send_sock, &buf)?;
                    st2.bytes_sent
                        .fetch_add(buf.len() as u64, Ordering::Relaxed);
                }
            })?;
        let mut flv = FlvReader::new(flv);
        let res = loop {
            match flv.next_tag() {
                Ok(t) => {
                    let (m, cv) = &*queue;
                    let mut g = m.lock();
                    g.push(t);
                    stats.dropped_frames.store(g.dropped, Ordering::Relaxed);
                    let c = g.video_span() as u64 * 1000 / DROP_THRESHOLD_MS as u64;
                    stats.congestion.store(c.min(1000), Ordering::Relaxed);
                    cv.notify_one();
                    if sender.is_finished() {
                        break Err(io::Error::new(
                            io::ErrorKind::BrokenPipe,
                            "rtmp send failed",
                        ));
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => break Ok(()),
                Err(e) => break Err(e),
            }
        };
        // drain the queue, then FCUnpublish / deleteStream
        done.store(true, Ordering::Relaxed);
        queue.1.notify_all();
        let sent = sender.join().unwrap_or(Ok(()));
        let mut out = Vec::new();
        write_message(
            &mut out,
            3,
            0,
            msg::COMMAND_AMF0,
            0,
            &command("FCUnpublish", 6.0, &[Amf::Null, Amf::Str(u.key.clone())]),
        );
        write_message(
            &mut out,
            3,
            0,
            msg::COMMAND_AMF0,
            0,
            &command(
                "deleteStream",
                7.0,
                &[Amf::Null, Amf::Number(stream_id as f64)],
            ),
        );
        let _ = send(&sock, &out);
        let _ = sock.lock().tcp().shutdown(std::net::Shutdown::Both);
        let r = res.and(sent);
        if let Err(e) = &r {
            *stats.error.lock() = Some((crate::StopCode::Disconnected, e.to_string()));
            stats.failed.store(true, Ordering::Relaxed);
        }
        r
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn amf_roundtrip_and_url() {
        let mut b = Vec::new();
        let v = Amf::Object(vec![(
            "code".into(),
            Amf::Str("NetStream.Publish.Start".into()),
        )]);
        Amf::Str("onStatus".into()).encode(&mut b);
        Amf::Number(0.0).encode(&mut b);
        Amf::Null.encode(&mut b);
        v.encode(&mut b);
        let d = amf_decode(&b);
        assert_eq!(d.len(), 4);
        assert_eq!(d[3], v);
        let u = parse_url("rtmp://live.example.com/app/inst/abc?x=1").unwrap();
        assert_eq!(u.app, "app/inst");
        assert_eq!(u.key, "abc?x=1");
        assert_eq!(u.port, 1935);
        assert_eq!(u.tc_url, "rtmp://live.example.com/app/inst");
        let t = parse_url("rtmps://a.rtmps.youtube.com/live2/k").unwrap();
        assert!(t.tls);
        assert_eq!(t.port, 443);
        assert_eq!(t.tc_url, "rtmps://a.rtmps.youtube.com/live2");
    }

    fn vtag(ts: u32, key: bool) -> FlvTag {
        FlvTag {
            typ: msg::VIDEO,
            ts,
            data: vec![if key { 0x17 } else { 0x27 }, 1, 0, 0, 0],
        }
    }

    #[test]
    fn drops_frames_on_congestion() {
        let mut q = SendQueue::default();
        q.push(vtag(0, true));
        for i in 1..=30 {
            q.push(vtag(i * 33, false)); // up to ~990 ms queued
        }
        assert!(q.dropped > 0, "nothing dropped");
        // queue never spans past the P-frame threshold by more than a frame
        assert!(q.video_span() <= PFRAME_DROP_THRESHOLD_MS + 33);
        // keyframe resumes delivery
        let before = q.len();
        q.push(vtag(2000, true));
        assert_eq!(q.len(), before + 1);
    }

    pub(super) static TEST_ROOT: Mutex<Option<rustls::pki_types::CertificateDer<'static>>> =
        Mutex::new(None);

    /// Minimal RTMP server session: handshake, answers connect /
    /// createStream / publish and collects media messages.
    fn serve(mut s: impl Read + Write) -> (String, Vec<(u8, u32, usize)>) {
        let mut c0c1 = vec![0u8; 1537];
        s.read_exact(&mut c0c1).unwrap();
        let mut s0s1s2 = vec![3u8];
        s0s1s2.extend_from_slice(&[0u8; 1536]);
        s0s1s2.extend_from_slice(&c0c1[1..]);
        s.write_all(&s0s1s2).unwrap();
        s.flush().unwrap();
        let mut c2 = vec![0u8; 1536];
        s.read_exact(&mut c2).unwrap();
        let mut r = ChunkReader::new(());
        let mut media = Vec::new();
        let mut key = String::new();
        loop {
            let Ok(m) = r.next_from(&mut s) else { break };
            let mut out = Vec::new();
            match m.typ {
                msg::COMMAND_AMF0 => {
                    let v = amf_decode(&m.payload);
                    let name = v[0].as_str().unwrap().to_string();
                    let tx = v[1].as_f64().unwrap();
                    match name.as_str() {
                        "connect" => write_message(
                            &mut out,
                            3,
                            0,
                            msg::COMMAND_AMF0,
                            0,
                            &command("_result", tx, &[Amf::Null, Amf::Null]),
                        ),
                        "createStream" => write_message(
                            &mut out,
                            3,
                            0,
                            msg::COMMAND_AMF0,
                            0,
                            &command("_result", tx, &[Amf::Null, Amf::Number(1.0)]),
                        ),
                        "publish" => {
                            key = v[3].as_str().unwrap().to_string();
                            write_message(
                                &mut out,
                                5,
                                0,
                                msg::COMMAND_AMF0,
                                1,
                                &command(
                                    "onStatus",
                                    0.0,
                                    &[
                                        Amf::Null,
                                        Amf::Object(vec![(
                                            "code".into(),
                                            Amf::Str("NetStream.Publish.Start".into()),
                                        )]),
                                    ],
                                ),
                            );
                        }
                        "deleteStream" => break,
                        _ => {}
                    }
                }
                msg::AUDIO | msg::VIDEO | msg::DATA_AMF0 => {
                    media.push((m.typ, m.ts, m.payload.len()))
                }
                _ => {}
            }
            if !out.is_empty() {
                s.write_all(&out).unwrap();
                s.flush().unwrap();
            }
        }
        (key, media)
    }

    fn sample_flv() -> Vec<u8> {
        // FLV: header, metadata, a big keyframe (spans chunks), audio
        let mut flv = b"FLV\x01\x05\x00\x00\x00\x09\x00\x00\x00\x00".to_vec();
        let mut tag = |typ: u8, ts: u32, data: &[u8]| {
            flv.push(typ);
            flv.extend_from_slice(&(data.len() as u32).to_be_bytes()[1..]);
            flv.extend_from_slice(&ts.to_be_bytes()[1..]);
            flv.push((ts >> 24) as u8);
            flv.extend_from_slice(&[0, 0, 0]);
            flv.extend_from_slice(data);
            flv.extend_from_slice(&(data.len() as u32 + 11).to_be_bytes());
        };
        let mut meta = Vec::new();
        Amf::Str("onMetaData".into()).encode(&mut meta);
        Amf::EcmaArray(vec![("width".into(), Amf::Number(1280.0))]).encode(&mut meta);
        tag(18, 0, &meta);
        let mut key = vec![0x17, 1, 0, 0, 0];
        key.extend(std::iter::repeat_n(7u8, 10_000));
        tag(9, 0, &key);
        tag(8, 23, &[0xAF, 1, 1, 2, 3]);
        tag(9, 33, &[0x27, 1, 0, 0, 0, 9]);
        flv
    }

    fn check(key: &str, media: &[(u8, u32, usize)], stats: &Stats) {
        assert_eq!(key, "streamkey");
        assert_eq!(media.len(), 4, "{media:?}");
        assert_eq!(media[0].0, msg::DATA_AMF0);
        assert_eq!(media[1], (msg::VIDEO, 0, 10_005));
        assert_eq!(media[2], (msg::AUDIO, 23, 5));
        assert!(stats.bytes_sent.load(Ordering::Relaxed) > 10_000);
        assert!(!stats.failed.load(Ordering::Relaxed));
    }

    #[test]
    fn publishes_to_server() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let server = std::thread::spawn(move || serve(l.accept().unwrap().0));
        let flv = sample_flv();
        let stats = Arc::new(Stats::default());
        Publisher::run(
            &format!("rtmp://127.0.0.1:{port}/live/streamkey"),
            std::io::Cursor::new(flv),
            stats.clone(),
        )
        .unwrap();
        let (key, media) = server.join().unwrap();
        check(&key, &media, &stats);
    }

    /// rtmps:// through rustls against a TLS server with a test CA.
    #[test]
    fn publishes_over_tls() {
        let ck = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
        let cert = ck.cert.der().clone();
        *TEST_ROOT.lock() = Some(cert.clone());
        let key = rustls::pki_types::PrivateKeyDer::Pkcs8(ck.key_pair.serialize_der().into());
        #[allow(deprecated)]
        let cfg = rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![cert], key)
        .unwrap();
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let tcp = l.accept().unwrap().0;
            let conn = rustls::ServerConnection::new(Arc::new(cfg)).unwrap();
            serve(rustls::StreamOwned::new(conn, tcp))
        });
        let stats = Arc::new(Stats::default());
        Publisher::run(
            &format!("rtmps://localhost:{port}/live/streamkey"),
            std::io::Cursor::new(sample_flv()),
            stats.clone(),
        )
        .unwrap();
        let (key, media) = server.join().unwrap();
        check(&key, &media, &stats);
    }
}
