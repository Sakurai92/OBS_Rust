//! FLV muxer for in-process encoders (OBS: plugins/obs-outputs/flv-mux.c).
//! Video arrives as Annex-B H.264 / HEVC, audio as raw AAC frames. HEVC uses
//! Enhanced RTMP/FLV ('hvc1' FourCC), as OBS does.

use crate::rtmp::{msg, Amf, FlvTag};

/// Splits an Annex-B byte stream into NAL units (without start codes).
pub fn annexb_nals(b: &[u8]) -> Vec<&[u8]> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 <= b.len() {
        if b[i] == 0 && b[i + 1] == 0 && b[i + 2] == 1 {
            starts.push(i + 3);
            i += 3;
        } else {
            i += 1;
        }
    }
    let mut out = Vec::new();
    for (k, &s) in starts.iter().enumerate() {
        let mut e = starts.get(k + 1).map(|n| n - 3).unwrap_or(b.len());
        while e > s && b[e - 1] == 0 {
            e -= 1; // 4-byte start code / trailing zeros
        }
        if e > s {
            out.push(&b[s..e]);
        }
    }
    if starts.is_empty() && !b.is_empty() {
        out.push(b);
    }
    out
}

/// AVCDecoderConfigurationRecord from SPS/PPS (obs_parse_avc_header).
pub fn avcc_record(sps: &[u8], pps: &[u8]) -> Vec<u8> {
    let mut v = vec![
        1,
        sps.get(1).copied().unwrap_or(100),
        sps.get(2).copied().unwrap_or(0),
    ];
    v.push(sps.get(3).copied().unwrap_or(40));
    v.push(0xff); // 4-byte NAL lengths
    v.push(0xe1);
    v.extend_from_slice(&(sps.len() as u16).to_be_bytes());
    v.extend_from_slice(sps);
    v.push(1);
    v.extend_from_slice(&(pps.len() as u16).to_be_bytes());
    v.extend_from_slice(pps);
    v
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VideoCodec {
    H264,
    Hevc,
}

impl VideoCodec {
    /// NAL unit type of a NAL (without start code).
    pub fn nal_type(self, n: &[u8]) -> u8 {
        match self {
            Self::H264 => n[0] & 0x1f,
            Self::Hevc => (n[0] >> 1) & 0x3f,
        }
    }
    /// Parameter-set / AUD NALs that live in the config record, not frames.
    fn is_header_nal(self, t: u8) -> bool {
        match self {
            Self::H264 => matches!(t, 7 | 8 | 9),
            Self::Hevc => matches!(t, 32..=35),
        }
    }
    pub fn is_sps(self, n: &[u8]) -> bool {
        self.nal_type(n) == if self == Self::H264 { 7 } else { 33 }
    }
}

/// Removes emulation prevention bytes (00 00 03).
fn unescape(n: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(n.len());
    let mut zeros = 0;
    for &b in n {
        if zeros >= 2 && b == 3 {
            zeros = 0;
            continue;
        }
        zeros = if b == 0 { zeros + 1 } else { 0 };
        v.push(b);
    }
    v
}

/// HEVCDecoderConfigurationRecord (ISO/IEC 14496-15 8.3.3.1), profile/tier/
/// level copied from the SPS (obs_parse_hevc_header).
pub fn hvcc_record(vps: &[u8], sps: &[u8], pps: &[u8], bit_depth: u8) -> Vec<u8> {
    let rbsp = unescape(sps);
    // NAL header (2) + vps_id/max_sub_layers/nesting (1) + profile_tier_level
    let ptl = rbsp
        .get(3..15)
        .map(|p| p.to_vec())
        .unwrap_or_else(|| vec![0; 12]);
    let sub_layers = rbsp.get(2).map(|b| (b >> 1) & 7).unwrap_or(0);
    let mut v = vec![1];
    v.extend_from_slice(&ptl[..11]); // profile byte, compat (4), constraint (6)
    v.push(ptl[11]); // general_level_idc
    v.extend_from_slice(&[0xf0, 0x00]); // min_spatial_segmentation_idc
    v.push(0xfc); // parallelismType
    v.push(0xfc | 1); // chroma_format_idc 4:2:0
    v.push(0xf8 | (bit_depth - 8)); // luma bit depth - 8
    v.push(0xf8 | (bit_depth - 8)); // chroma bit depth - 8
    v.extend_from_slice(&[0, 0]); // avgFrameRate
                                  // constantFrameRate 0, numTemporalLayers, temporalIdNested 1, lengthSizeMinusOne 3
    v.push(((sub_layers + 1) << 3) | (1 << 2) | 3);
    v.push(3);
    for (t, n) in [(32u8, vps), (33, sps), (34, pps)] {
        v.push(0x80 | t);
        v.extend_from_slice(&1u16.to_be_bytes());
        v.extend_from_slice(&(n.len() as u16).to_be_bytes());
        v.extend_from_slice(n);
    }
    v
}

/// AudioSpecificConfig for AAC-LC.
pub fn aac_asc(sample_rate: u32, channels: u32) -> [u8; 2] {
    const RATES: [u32; 13] = [
        96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000, 7350,
    ];
    let idx = RATES.iter().position(|&r| r == sample_rate).unwrap_or(3) as u16;
    let v: u16 = (2 << 11) | (idx << 7) | ((channels as u16 & 0xf) << 3);
    v.to_be_bytes()
}

pub struct FlvMeta {
    pub codec: VideoCodec,
    /// 8 or 10
    pub bit_depth: u8,
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub video_kbps: u32,
    pub audio_kbps: u32,
    pub sample_rate: u32,
    pub channels: u32,
}

/// Builds FLV tags; `file_header()` + tag bytes give a complete .flv stream.
pub struct FlvMuxer {
    meta: FlvMeta,
    sent_video_header: bool,
    sent_audio_header: bool,
    base_ms: Option<i64>,
    /// multitrack video track id (Enhanced RTMP); 0 = the default track
    track: u8,
}

impl FlvMuxer {
    pub fn new(meta: FlvMeta) -> Self {
        Self {
            meta,
            sent_video_header: false,
            sent_audio_header: false,
            base_ms: None,
            track: 0,
        }
    }

    /// An extra video track of a multitrack stream (flv_packet_ex idx > 0),
    /// on the same time base as track 0.
    pub fn track(meta: FlvMeta, idx: u8, base_ms: i64) -> Self {
        let mut m = Self::new(meta);
        m.track = idx;
        m.base_ms = Some(base_ms);
        m
    }

    pub fn base_ms(&self) -> Option<i64> {
        self.base_ms
    }

    pub fn file_header() -> Vec<u8> {
        let mut v = b"FLV\x01\x05\0\0\0\x09".to_vec();
        v.extend_from_slice(&[0, 0, 0, 0]);
        v
    }

    pub fn metadata(&self) -> FlvTag {
        let m = &self.meta;
        let props: Vec<(String, Amf)> = vec![
            ("width".into(), Amf::Number(m.width as f64)),
            ("height".into(), Amf::Number(m.height as f64)),
            (
                "videocodecid".into(),
                Amf::Number(match m.codec {
                    VideoCodec::H264 => 7.0,
                    VideoCodec::Hevc => u32::from_be_bytes(*b"hvc1") as f64,
                }),
            ),
            ("videodatarate".into(), Amf::Number(m.video_kbps as f64)),
            ("framerate".into(), Amf::Number(m.fps)),
            ("audiocodecid".into(), Amf::Number(10.0)),
            ("audiodatarate".into(), Amf::Number(m.audio_kbps as f64)),
            ("audiosamplerate".into(), Amf::Number(m.sample_rate as f64)),
            ("audiosamplesize".into(), Amf::Number(16.0)),
            ("audiochannels".into(), Amf::Number(m.channels as f64)),
            ("stereo".into(), Amf::Bool(m.channels == 2)),
            ("encoder".into(), Amf::Str("obs-output module".into())),
        ];
        let mut data = Vec::new();
        Amf::Str("onMetaData".into()).encode(&mut data);
        Amf::EcmaArray(props).encode(&mut data);
        FlvTag {
            typ: msg::DATA_AMF0,
            ts: 0,
            data,
        }
    }

    fn ts(&mut self, ms: i64) -> u32 {
        let b = *self.base_ms.get_or_insert(ms);
        (ms - b).max(0) as u32
    }

    /// One encoded access unit (Annex-B). `dts_ms`/`pts_ms` in ms.
    /// Emits the sequence header before the first keyframe.
    pub fn video(&mut self, annexb: &[u8], key: bool, dts_ms: i64, pts_ms: i64) -> Vec<FlvTag> {
        if self.track > 0 {
            return self.video_track(annexb, key, dts_ms, pts_ms);
        }
        let codec = self.meta.codec;
        let mut out = Vec::new();
        let nals = annexb_nals(annexb);
        let find = |t: u8| nals.iter().find(|n| codec.nal_type(n) == t).copied();
        if !self.sent_video_header {
            let record = match codec {
                VideoCodec::H264 => match (find(7), find(8)) {
                    (Some(sps), Some(pps)) => {
                        let mut d = vec![0x17, 0, 0, 0, 0];
                        d.extend(avcc_record(sps, pps));
                        d
                    }
                    _ => return out, // wait for a keyframe carrying SPS/PPS
                },
                VideoCodec::Hevc => match (find(32), find(33), find(34)) {
                    (Some(vps), Some(sps), Some(pps)) => {
                        let mut d = vec![0x90]; // ex header, key, SequenceStart
                        d.extend_from_slice(b"hvc1");
                        d.extend(hvcc_record(vps, sps, pps, self.meta.bit_depth));
                        d
                    }
                    _ => return out,
                },
            };
            let ts = self.ts(dts_ms);
            out.push(FlvTag {
                typ: msg::VIDEO,
                ts,
                data: record,
            });
            self.sent_video_header = true;
        }
        let ts = self.ts(dts_ms);
        let cts = (pts_ms - dts_ms) as i32;
        let ft: u8 = if key { 1 } else { 2 };
        let mut d = match codec {
            VideoCodec::H264 => vec![ft << 4 | 7, 1],
            VideoCodec::Hevc => {
                let mut d = vec![0x80 | ft << 4 | 1]; // CodedFrames
                d.extend_from_slice(b"hvc1");
                d
            }
        };
        d.extend_from_slice(&cts.to_be_bytes()[1..]);
        for n in nals
            .iter()
            .filter(|n| !codec.is_header_nal(codec.nal_type(n)))
        {
            d.extend_from_slice(&(n.len() as u32).to_be_bytes());
            d.extend_from_slice(n);
        }
        out.push(FlvTag {
            typ: msg::VIDEO,
            ts,
            data: d,
        });
        out
    }

    /// flv_packet_ex with idx > 0: FRAME_HEADER_EX | PACKETTYPE_MULTITRACK,
    /// MULTITRACKTYPE_ONE_TRACK | type, FourCC, trackId.
    fn video_track(&mut self, annexb: &[u8], key: bool, dts_ms: i64, pts_ms: i64) -> Vec<FlvTag> {
        let codec = self.meta.codec;
        let fourcc: &[u8; 4] = match codec {
            VideoCodec::H264 => b"avc1",
            VideoCodec::Hevc => b"hvc1",
        };
        let ft: u8 = if key { 1 } else { 2 };
        let track = self.track;
        let head = move |ptype: u8| {
            let mut d = vec![0x80 | ft << 4 | 6, ptype];
            d.extend_from_slice(fourcc);
            d.push(track);
            d
        };
        let mut out = Vec::new();
        let nals = annexb_nals(annexb);
        let find = |t: u8| nals.iter().find(|n| codec.nal_type(n) == t).copied();
        if !self.sent_video_header {
            let record = match codec {
                VideoCodec::H264 => match (find(7), find(8)) {
                    (Some(sps), Some(pps)) => avcc_record(sps, pps),
                    _ => return out,
                },
                VideoCodec::Hevc => match (find(32), find(33), find(34)) {
                    (Some(vps), Some(sps), Some(pps)) => hvcc_record(vps, sps, pps, self.meta.bit_depth),
                    _ => return out,
                },
            };
            let mut d = head(0); // SequenceStart
            d.extend(record);
            let ts = self.ts(dts_ms);
            out.push(FlvTag { typ: msg::VIDEO, ts, data: d });
            self.sent_video_header = true;
        }
        let ts = self.ts(dts_ms);
        let cts = (pts_ms - dts_ms) as i32;
        // PACKETTYPE_FRAMESX when there is no composition offset
        let mut d = head(if cts == 0 { 3 } else { 1 });
        if cts != 0 {
            d.extend_from_slice(&cts.to_be_bytes()[1..]);
        }
        for n in nals.iter().filter(|n| !codec.is_header_nal(codec.nal_type(n))) {
            d.extend_from_slice(&(n.len() as u32).to_be_bytes());
            d.extend_from_slice(n);
        }
        out.push(FlvTag { typ: msg::VIDEO, ts, data: d });
        out
    }

    /// One raw AAC frame.
    pub fn audio(&mut self, aac: &[u8], ms: i64) -> Vec<FlvTag> {
        let mut out = Vec::new();
        if !self.sent_video_header {
            return out; // OBS starts the mux on the first video keyframe
        }
        let ts = self.ts(ms);
        if !self.sent_audio_header {
            let mut d = vec![0xaf, 0];
            d.extend(aac_asc(self.meta.sample_rate, self.meta.channels));
            out.push(FlvTag {
                typ: msg::AUDIO,
                ts,
                data: d,
            });
            self.sent_audio_header = true;
        }
        let mut d = vec![0xaf, 1];
        d.extend_from_slice(aac);
        out.push(FlvTag {
            typ: msg::AUDIO,
            ts,
            data: d,
        });
        out
    }
}

/// Serialises a tag with its trailing PreviousTagSize.
pub fn tag_bytes(t: &FlvTag) -> Vec<u8> {
    let len = t.data.len() as u32;
    let mut v = Vec::with_capacity(t.data.len() + 15);
    v.push(t.typ);
    v.extend_from_slice(&len.to_be_bytes()[1..]);
    v.extend_from_slice(&t.ts.to_be_bytes()[1..]);
    v.push((t.ts >> 24) as u8);
    v.extend_from_slice(&[0, 0, 0]);
    v.extend_from_slice(&t.data);
    v.extend_from_slice(&(len + 11).to_be_bytes());
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rtmp::FlvReader;

    #[test]
    fn mux_roundtrip() {
        let mut m = FlvMuxer::new(FlvMeta {
            codec: VideoCodec::H264,
            bit_depth: 8,
            width: 1280,
            height: 720,
            fps: 30.0,
            video_kbps: 2500,
            audio_kbps: 160,
            sample_rate: 48000,
            channels: 2,
        });
        assert!(m.audio(&[1, 2], 0).is_empty());
        let au = [
            0, 0, 0, 1, 0x67, 100, 0, 31, 9, 0, 0, 1, 0x68, 0xee, 0, 0, 1, 0x65, 0xaa, 0xbb,
        ];
        let mut bytes = FlvMuxer::file_header();
        bytes.extend(tag_bytes(&m.metadata()));
        for t in m.video(&au, true, 1000, 1033) {
            bytes.extend(tag_bytes(&t));
        }
        for t in m.audio(&[0x21, 0x10], 1010) {
            bytes.extend(tag_bytes(&t));
        }
        let mut r = FlvReader::new(&bytes[..]);
        let meta = r.next_tag().unwrap();
        assert_eq!(meta.typ, msg::DATA_AMF0);
        let seq = r.next_tag().unwrap();
        assert!(seq.is_config());
        assert_eq!(&seq.data[5..9], &[1, 100, 0, 31]);
        let f = r.next_tag().unwrap();
        assert_eq!(f.frame_type(), 1);
        assert_eq!(&f.data[2..5], &[0, 0, 33]);
        assert_eq!(&f.data[5..], &[0, 0, 0, 3, 0x65, 0xaa, 0xbb]);
        let ah = r.next_tag().unwrap();
        assert!(ah.is_config());
        assert_eq!(ah.ts, 10);
        assert_eq!(&ah.data[2..], &[0x11, 0x90]);
        assert_eq!(r.next_tag().unwrap().data, vec![0xaf, 1, 0x21, 0x10]);
    }

    #[test]
    fn hevc_enhanced_flv() {
        let mut m = FlvMuxer::new(FlvMeta {
            codec: VideoCodec::Hevc,
            bit_depth: 10,
            width: 1920,
            height: 1080,
            fps: 60.0,
            video_kbps: 6000,
            audio_kbps: 160,
            sample_rate: 48000,
            channels: 2,
        });
        // VPS(32) SPS(33) PPS(34) IDR(19); SPS: header, sub-layer byte, PTL
        let sps = [
            0x42, 0x01, 0x01, 0x02, 0x20, 0, 0, 0, 0x90, 0, 0, 0, 0, 0, 0x99, 0xa0,
        ];
        let mut au = vec![0, 0, 0, 1, 0x40, 0x01, 0x0c, 0, 0, 0, 1];
        au.extend(sps);
        au.extend([0, 0, 1, 0x44, 0x01, 0xc1, 0, 0, 1, 0x26, 0x01, 0xaf]);
        let t = m.video(&au, true, 0, 0);
        assert_eq!(t.len(), 2);
        assert!(t[0].is_config());
        assert_eq!(&t[0].data[..5], b"\x90hvc1");
        let rec = &t[0].data[5..];
        assert_eq!(rec[1], 0x02); // general profile (Main10)
        assert_eq!(rec[12], 0x99); // level 5.1
        assert_eq!(rec[17], 0xfa); // 10-bit luma
        assert_eq!(rec[22], 3); // 3 arrays
        assert_eq!(t[1].frame_type(), 1);
        assert!(!t[1].is_config());
        assert_eq!(&t[1].data[1..5], b"hvc1");
        assert_eq!(&t[1].data[8..], &[0, 0, 0, 3, 0x26, 0x01, 0xaf]);
    }
}

#[cfg(test)]
mod multitrack_tests {
    use super::*;

    #[test]
    fn track_tags_carry_track_id() {
        let meta = FlvMeta {
            codec: VideoCodec::H264,
            bit_depth: 8,
            width: 640,
            height: 360,
            fps: 30.0,
            video_kbps: 1000,
            audio_kbps: 160,
            sample_rate: 48000,
            channels: 2,
        };
        let mut m = FlvMuxer::track(meta, 2, 0);
        // SPS, PPS, IDR
        let au = [0, 0, 0, 1, 0x67, 0x64, 0, 0x1f, 0, 0, 0, 1, 0x68, 0xee, 0, 0, 0, 1, 0x65, 0x88];
        let t = m.video(&au, true, 0, 0);
        assert_eq!(t.len(), 2);
        // ex header | key | multitrack, one-track | SequenceStart, 'avc1', id 2
        assert_eq!(&t[0].data[..7], &[0x80 | 0x10 | 6, 0, b'a', b'v', b'c', b'1', 2]);
        assert!(t[0].is_config());
        // FramesX (no composition offset)
        assert_eq!(&t[1].data[..7], &[0x80 | 0x10 | 6, 3, b'a', b'v', b'c', b'1', 2]);
        assert!(!t[1].is_config());
        assert_eq!(t[1].frame_type(), 1);
    }
}
