//! FLV muxer for in-process encoders (OBS: plugins/obs-outputs/flv-mux.c).
//! Video arrives as Annex-B H.264, audio as raw AAC frames.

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
}

impl FlvMuxer {
    pub fn new(meta: FlvMeta) -> Self {
        Self {
            meta,
            sent_video_header: false,
            sent_audio_header: false,
            base_ms: None,
        }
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
            ("videocodecid".into(), Amf::Number(7.0)),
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

    /// One encoded H.264 access unit (Annex-B). `dts_ms`/`pts_ms` in ms.
    /// Emits the sequence header before the first keyframe.
    pub fn video(&mut self, annexb: &[u8], key: bool, dts_ms: i64, pts_ms: i64) -> Vec<FlvTag> {
        let mut out = Vec::new();
        let nals = annexb_nals(annexb);
        if !self.sent_video_header {
            let sps = nals.iter().find(|n| n[0] & 0x1f == 7);
            let pps = nals.iter().find(|n| n[0] & 0x1f == 8);
            let (Some(sps), Some(pps)) = (sps, pps) else {
                return out; // wait for a keyframe carrying SPS/PPS
            };
            let ts = self.ts(dts_ms);
            let mut d = vec![0x17, 0, 0, 0, 0];
            d.extend(avcc_record(sps, pps));
            out.push(FlvTag {
                typ: msg::VIDEO,
                ts,
                data: d,
            });
            self.sent_video_header = true;
        }
        let ts = self.ts(dts_ms);
        let cts = (pts_ms - dts_ms) as i32;
        let mut d = vec![if key { 0x17 } else { 0x27 }, 1];
        d.extend_from_slice(&cts.to_be_bytes()[1..]);
        for n in nals.iter().filter(|n| !matches!(n[0] & 0x1f, 7 | 8 | 9)) {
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
}
