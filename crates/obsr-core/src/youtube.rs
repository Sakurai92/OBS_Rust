//! YouTube integration (UI/auth/youtube-api-wrappers.cpp + auth-youtube.cpp):
//! OAuth 2.0 for installed apps (loopback redirect + PKCE), token refresh,
//! and the Live Streaming API calls OBS' "Manage Broadcast" dialog makes:
//! liveStreams.insert, liveBroadcasts.insert, liveBroadcasts.bind and
//! liveBroadcasts.transition.
//!
//! OBS ships its own Google client id; here the user supplies theirs
//! (Google Cloud console, "Desktop app" OAuth client with the YouTube Data API v3).

use crate::updater::https_request;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::io::{self, BufRead, BufReader, Write};
use std::net::TcpListener;

pub const SCOPE: &str = "https://www.googleapis.com/auth/youtube";

#[derive(Clone, Default, Serialize, Deserialize, Debug)]
pub struct Auth {
    pub client_id: String,
    pub client_secret: String,
    pub refresh_token: String,
    #[serde(skip)]
    pub access_token: String,
    #[serde(skip)]
    pub expires_at: u64,
    pub channel_title: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct BroadcastSettings {
    pub title: String,
    pub description: String,
    /// public / unlisted / private
    pub privacy: String,
    pub made_for_kids: bool,
    /// normal / low / ultraLow
    pub latency: String,
    pub dvr: bool,
    pub auto_start: bool,
    pub auto_stop: bool,
}

impl Default for BroadcastSettings {
    fn default() -> Self {
        Self {
            title: String::new(),
            description: String::new(),
            privacy: "private".into(),
            made_for_kids: false,
            latency: "normal".into(),
            dvr: true,
            auto_start: true,
            auto_stop: true,
        }
    }
}

/// Result of creating a broadcast: where to send the stream.
#[derive(Clone, Debug)]
pub struct Created {
    pub broadcast_id: String,
    pub stream_id: String,
    pub server: String,
    pub key: String,
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn b64url(data: &[u8]) -> String {
    const T: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut o = String::new();
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        let k = c.len() + 1;
        for i in 0..k {
            o.push(T[(n >> (18 - 6 * i) & 63) as usize] as char);
        }
    }
    o
}

pub fn urlenc(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn urldec(s: &str) -> String {
    let b = s.as_bytes();
    let mut o = Vec::new();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'%' if i + 2 < b.len() => {
                o.push(u8::from_str_radix(&s[i + 1..i + 3], 16).unwrap_or(b'?'));
                i += 3;
            }
            b'+' => {
                o.push(b' ');
                i += 1;
            }
            c => {
                o.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&o).into_owned()
}

fn random(n: usize) -> Vec<u8> {
    use ring::rand::SecureRandom;
    let mut v = vec![0u8; n];
    let _ = ring::rand::SystemRandom::new().fill(&mut v);
    v
}

fn form(fields: &[(&str, &str)]) -> String {
    fields
        .iter()
        .map(|(k, v)| format!("{k}={}", urlenc(v)))
        .collect::<Vec<_>>()
        .join("&")
}

fn token_request(auth: &mut Auth, fields: &[(&str, &str)]) -> io::Result<Value> {
    let body = form(fields);
    let (st, b) = https_request(
        "POST",
        "oauth2.googleapis.com",
        "/token",
        &[("Content-Type", "application/x-www-form-urlencoded")],
        body.as_bytes(),
    )?;
    let v: Value = serde_json::from_slice(&b).unwrap_or(Value::Null);
    if st != 200 {
        return Err(io::Error::other(format!("token: HTTP {st} {}", v["error_description"].as_str().or(v["error"].as_str()).unwrap_or(""))));
    }
    auth.access_token = v["access_token"].as_str().unwrap_or("").into();
    auth.expires_at = now() + v["expires_in"].as_u64().unwrap_or(3600).saturating_sub(60);
    if let Some(r) = v["refresh_token"].as_str() {
        auth.refresh_token = r.into();
    }
    Ok(v)
}

/// Interactive sign-in: opens the browser (via `open_url`) and waits for the
/// loopback redirect. Returns with tokens and the channel name filled in.
pub fn login(auth: &mut Auth, open_url: &dyn Fn(&str)) -> io::Result<()> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port();
    let redirect = format!("http://127.0.0.1:{port}");
    let verifier = b64url(&random(32));
    let challenge = b64url(ring::digest::digest(&ring::digest::SHA256, verifier.as_bytes()).as_ref());
    let state = b64url(&random(12));
    let url = format!(
        "https://accounts.google.com/o/oauth2/v2/auth?{}",
        form(&[
            ("client_id", &auth.client_id),
            ("redirect_uri", &redirect),
            ("response_type", "code"),
            ("scope", SCOPE),
            ("code_challenge", &challenge),
            ("code_challenge_method", "S256"),
            ("access_type", "offline"),
            ("prompt", "consent"),
            ("state", &state),
        ])
    );
    open_url(&url);
    listener.set_nonblocking(false)?;
    let (mut sock, _) = listener.accept()?;
    let mut line = String::new();
    BufReader::new(&sock).read_line(&mut line)?;
    let q = line.split_whitespace().nth(1).unwrap_or("").split_once('?').map(|x| x.1).unwrap_or("");
    let get = |k: &str| {
        q.split('&')
            .filter_map(|kv| kv.split_once('='))
            .find(|(a, _)| *a == k)
            .map(|(_, v)| urldec(v))
    };
    let ok = get("code").is_some() && get("state").as_deref() == Some(state.as_str());
    let page = if ok {
        "認証が完了しました。このウィンドウを閉じて OBS_Rust に戻ってください。"
    } else {
        "認証に失敗しました。"
    };
    let _ = write!(
        sock,
        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nConnection: close\r\n\r\n<html><body><p>{page}</p></body></html>"
    );
    let code = match (ok, get("code")) {
        (true, Some(c)) => c,
        _ => return Err(io::Error::other(get("error").unwrap_or_else(|| "認証が拒否されました".into()))),
    };
    let (id, sec) = (auth.client_id.clone(), auth.client_secret.clone());
    token_request(
        auth,
        &[
            ("code", &code),
            ("client_id", &id),
            ("client_secret", &sec),
            ("redirect_uri", &redirect),
            ("grant_type", "authorization_code"),
            ("code_verifier", &verifier),
        ],
    )?;
    let ch = api(auth, "GET", "/youtube/v3/channels?part=snippet&mine=true", None)?;
    auth.channel_title = ch["items"][0]["snippet"]["title"].as_str().unwrap_or("").into();
    Ok(())
}

fn ensure_token(auth: &mut Auth) -> io::Result<()> {
    if !auth.access_token.is_empty() && now() < auth.expires_at {
        return Ok(());
    }
    if auth.refresh_token.is_empty() {
        return Err(io::Error::other("YouTube アカウントが接続されていません"));
    }
    let (id, sec, rt) = (auth.client_id.clone(), auth.client_secret.clone(), auth.refresh_token.clone());
    token_request(
        auth,
        &[
            ("client_id", &id),
            ("client_secret", &sec),
            ("refresh_token", &rt),
            ("grant_type", "refresh_token"),
        ],
    )
    .map(|_| ())
}

/// Authorized call to www.googleapis.com.
pub fn api(auth: &mut Auth, method: &str, path: &str, body: Option<&Value>) -> io::Result<Value> {
    ensure_token(auth)?;
    let bearer = format!("Bearer {}", auth.access_token);
    let data = body.map(|b| b.to_string()).unwrap_or_default();
    let mut h = vec![("Authorization", bearer.as_str())];
    if body.is_some() {
        h.push(("Content-Type", "application/json"));
    }
    let (st, b) = https_request(method, "www.googleapis.com", path, &h, data.as_bytes())?;
    let v: Value = serde_json::from_slice(&b).unwrap_or(Value::Null);
    if !(200..300).contains(&st) {
        let msg = v["error"]["message"].as_str().unwrap_or("").to_string();
        return Err(io::Error::other(format!("YouTube API: HTTP {st} {msg}")));
    }
    Ok(v)
}

pub fn broadcast_body(s: &BroadcastSettings, start_rfc3339: &str) -> Value {
    json!({
        "snippet": {
            "title": s.title,
            "description": s.description,
            "scheduledStartTime": start_rfc3339,
        },
        "status": {
            "privacyStatus": s.privacy,
            "selfDeclaredMadeForKids": s.made_for_kids,
        },
        "contentDetails": {
            "enableAutoStart": s.auto_start,
            "enableAutoStop": s.auto_stop,
            "enableDvr": s.dvr,
            "latencyPreference": s.latency,
            "monitorStream": { "enableMonitorStream": false },
        }
    })
}

pub fn rfc3339_now() -> String {
    let t = now();
    let (d, s) = (t / 86400, t % 86400);
    // civil from days (Howard Hinnant)
    let z = d as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{day:02}T{:02}:{:02}:{:02}Z", s / 3600, s / 60 % 60, s % 60)
}

/// Create a broadcast + stream and bind them (OBSYoutubeActions "Create broadcast").
pub fn create_broadcast(auth: &mut Auth, s: &BroadcastSettings) -> io::Result<Created> {
    let st = api(
        auth,
        "POST",
        "/youtube/v3/liveStreams?part=snippet,cdn,status,contentDetails",
        Some(&json!({
            "snippet": { "title": format!("OBS_Rust Video Stream ({})", s.title) },
            "cdn": { "ingestionType": "rtmp", "resolution": "variable", "frameRate": "variable" },
            "contentDetails": { "isReusable": false },
        })),
    )?;
    let b = api(
        auth,
        "POST",
        "/youtube/v3/liveBroadcasts?part=snippet,status,contentDetails",
        Some(&broadcast_body(s, &rfc3339_now())),
    )?;
    let bid = b["id"].as_str().unwrap_or("").to_string();
    let sid = st["id"].as_str().unwrap_or("").to_string();
    api(
        auth,
        "POST",
        &format!("/youtube/v3/liveBroadcasts/bind?id={bid}&streamId={sid}&part=id"),
        None,
    )?;
    let ing = &st["cdn"]["ingestionInfo"];
    Ok(Created {
        broadcast_id: bid,
        stream_id: sid,
        server: ing["rtmpsIngestionAddress"]
            .as_str()
            .or(ing["ingestionAddress"].as_str())
            .unwrap_or("")
            .into(),
        key: ing["streamName"].as_str().unwrap_or("").into(),
    })
}

/// Upcoming broadcasts (the "Select existing broadcast" tab): (id, title, bound stream id).
pub fn upcoming(auth: &mut Auth) -> io::Result<Vec<(String, String, String)>> {
    let v = api(
        auth,
        "GET",
        "/youtube/v3/liveBroadcasts?part=snippet,contentDetails&broadcastStatus=upcoming&broadcastType=all&maxResults=50",
        None,
    )?;
    Ok(v["items"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|i| {
                    (
                        i["id"].as_str().unwrap_or("").into(),
                        i["snippet"]["title"].as_str().unwrap_or("").into(),
                        i["contentDetails"]["boundStreamId"].as_str().unwrap_or("").into(),
                    )
                })
                .collect()
        })
        .unwrap_or_default())
}

/// Use an existing broadcast: bind a fresh stream when it has none.
pub fn use_existing(auth: &mut Auth, broadcast_id: &str, bound: &str) -> io::Result<Created> {
    let sid = if bound.is_empty() {
        let st = api(
            auth,
            "POST",
            "/youtube/v3/liveStreams?part=snippet,cdn",
            Some(&json!({
                "snippet": { "title": "OBS_Rust Video Stream" },
                "cdn": { "ingestionType": "rtmp", "resolution": "variable", "frameRate": "variable" },
            })),
        )?;
        let sid = st["id"].as_str().unwrap_or("").to_string();
        api(
            auth,
            "POST",
            &format!("/youtube/v3/liveBroadcasts/bind?id={broadcast_id}&streamId={sid}&part=id"),
            None,
        )?;
        sid
    } else {
        bound.to_string()
    };
    let st = api(auth, "GET", &format!("/youtube/v3/liveStreams?part=cdn&id={sid}"), None)?;
    let ing = &st["items"][0]["cdn"]["ingestionInfo"];
    Ok(Created {
        broadcast_id: broadcast_id.into(),
        stream_id: sid,
        server: ing["rtmpsIngestionAddress"].as_str().or(ing["ingestionAddress"].as_str()).unwrap_or("").into(),
        key: ing["streamName"].as_str().unwrap_or("").into(),
    })
}

/// liveBroadcasts.transition (testing / live / complete).
pub fn transition(auth: &mut Auth, broadcast_id: &str, status: &str) -> io::Result<()> {
    api(
        auth,
        "POST",
        &format!("/youtube/v3/liveBroadcasts/transition?broadcastStatus={status}&id={broadcast_id}&part=status"),
        None,
    )
    .map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn helpers() {
        assert_eq!(b64url(b"hello"), "aGVsbG8");
        assert_eq!(urlenc("a b/c"), "a%20b%2Fc");
        assert_eq!(urldec("a%20b+c"), "a b c");
        assert_eq!(rfc3339_now().len(), 20);
        let b = broadcast_body(&BroadcastSettings { title: "t".into(), ..Default::default() }, "x");
        assert_eq!(b["status"]["privacyStatus"], "private");
        assert_eq!(b["contentDetails"]["enableAutoStart"], true);
    }
}
