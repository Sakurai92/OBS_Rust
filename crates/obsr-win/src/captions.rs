//! ツール → 字幕 (実験的) (frontend-tools captions): speech is recognised
//! with the Windows speech recogniser (Windows.Media.SpeechRecognition,
//! continuous dictation from the default microphone) and sent like OBS does,
//! as CEA-608 captions in H.264 SEI messages of the stream. CEA-608 only
//! carries Latin characters, so other characters are dropped (same limit as
//! OBS).

use std::collections::VecDeque;
use std::sync::{Mutex, OnceLock};

use windows::Foundation::TypedEventHandler;
use windows::Globalization::Language;
use windows::Media::SpeechRecognition::*;

/// Pending CEA-608 byte pairs (field 1, CC1) to send, two per frame.
fn queue() -> &'static Mutex<VecDeque<[u8; 2]>> {
    static Q: OnceLock<Mutex<VecDeque<[u8; 2]>>> = OnceLock::new();
    Q.get_or_init(Default::default)
}

/// Last recognised text (for the dialog).
pub fn last_text() -> &'static Mutex<String> {
    static T: OnceLock<Mutex<String>> = OnceLock::new();
    T.get_or_init(Default::default)
}

fn parity(b: u8) -> u8 {
    let b = b & 0x7F;
    if b.count_ones() % 2 == 0 {
        b | 0x80
    } else {
        b
    }
}

/// Text → 608 byte pairs: roll-up 2 rows, carriage return, then characters.
pub fn encode_608(text: &str) -> Vec<[u8; 2]> {
    let mut out = vec![
        [parity(0x14), parity(0x25)], // RU2
        [parity(0x14), parity(0x25)], // control codes are sent twice
        [parity(0x14), parity(0x2D)], // CR
        [parity(0x14), parity(0x2D)],
    ];
    let chars: Vec<u8> = text
        .chars()
        .filter_map(|c| {
            let c = match c {
                '\u{3000}' => ' ',
                '\u{3001}' | '\u{FF0C}' => ',',
                '\u{3002}' | '\u{FF0E}' => '.',
                c => c,
            };
            (c.is_ascii() && !c.is_ascii_control()).then_some(c as u8)
        })
        .collect();
    // 32 columns per row
    for chunk in chars.chunks(2) {
        out.push([parity(chunk[0]), parity(*chunk.get(1).unwrap_or(&0))]);
    }
    out
}

pub fn push_text(text: &str) {
    *last_text().lock().unwrap() = text.to_string();
    let mut q = queue().lock().unwrap();
    // drop captions that fall too far behind
    if q.len() > 600 {
        q.clear();
    }
    q.extend(encode_608(text));
}

fn rbsp_escape(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() + 4);
    let mut zeros = 0;
    for &b in data {
        if zeros >= 2 && b <= 3 {
            out.push(3);
            zeros = 0;
        }
        out.push(b);
        zeros = if b == 0 { zeros + 1 } else { 0 };
    }
    out
}

/// SEI NAL (ATSC A/53 "GA94" cc_data) carrying up to two queued pairs, or
/// None when nothing is waiting.
pub fn take_sei() -> Option<Vec<u8>> {
    let pairs: Vec<[u8; 2]> = {
        let mut q = queue().lock().unwrap();
        if q.is_empty() {
            return None;
        }
        (0..2).filter_map(|_| q.pop_front()).collect()
    };
    let mut p = vec![0xB5, 0x00, 0x31, b'G', b'A', b'9', b'4', 0x03];
    p.push(0x40 | pairs.len() as u8); // process_cc_data_flag + cc_count
    p.push(0xFF); // em_data
    for pr in &pairs {
        p.extend_from_slice(&[0xFC, pr[0], pr[1]]); // cc_valid, field 1
    }
    p.push(0xFF); // marker
    let mut sei = vec![4u8]; // payload type: user_data_registered_itu_t_t35
    sei.push(p.len() as u8);
    sei.extend_from_slice(&p);
    sei.push(0x80); // rbsp trailing bits
    let mut nal = vec![0, 0, 0, 1, 0x06];
    nal.extend(rbsp_escape(&sei));
    Some(nal)
}

/// Insert the caption SEI into an H.264 access unit (after the AUD).
pub fn insert_sei(au: &[u8]) -> Option<Vec<u8>> {
    let sei = take_sei()?;
    // position of the second start code (the first NAL is the AUD from NVENC)
    let mut pos = 0;
    if au.len() > 5 && au[..4] == [0, 0, 0, 1] && au[4] & 0x1F == 9 {
        pos = au
            .windows(3)
            .skip(4)
            .position(|w| w == [0, 0, 1])
            .map(|i| {
                let i = i + 4;
                if i > 0 && au[i - 1] == 0 {
                    i - 1
                } else {
                    i
                }
            })?;
    }
    let mut out = Vec::with_capacity(au.len() + sei.len());
    out.extend_from_slice(&au[..pos]);
    out.extend_from_slice(&sei);
    out.extend_from_slice(&au[pos..]);
    Some(out)
}

pub struct Captions {
    rec: SpeechRecognizer,
}

impl Captions {
    /// `lang`: BCP-47 tag ("ja-JP", "en-US"), empty = system language.
    pub fn start(lang: &str) -> Result<Self, String> {
        let e = |x: windows::core::Error| x.to_string();
        let rec = if lang.is_empty() {
            SpeechRecognizer::new().map_err(e)?
        } else {
            SpeechRecognizer::Create(&Language::CreateLanguage(&lang.into()).map_err(e)?)
                .map_err(e)?
        };
        let c = rec.Constraints().map_err(e)?;
        let topic = SpeechRecognitionTopicConstraint::Create(
            SpeechRecognitionScenario::Dictation,
            &"captions".into(),
        )
        .map_err(e)?;
        c.Append(&topic).map_err(e)?;
        let r = rec.CompileConstraintsAsync().map_err(e)?.get().map_err(e)?;
        if r.Status().map_err(e)? != SpeechRecognitionResultStatus::Success {
            return Err("音声認識を準備できません（Windows の音声認識の言語パックとマイクの設定を確認してください）".into());
        }
        let session = rec.ContinuousRecognitionSession().map_err(e)?;
        session
            .ResultGenerated(&TypedEventHandler::new(
                |_, args: &Option<SpeechContinuousRecognitionResultGeneratedEventArgs>| {
                    if let Some(a) = args {
                        let t = a.Result()?.Text()?.to_string();
                        if !t.is_empty() {
                            log::info!("captions: {t}");
                            push_text(&t);
                        }
                    }
                    Ok(())
                },
            ))
            .map_err(e)?;
        session.StartAsync().map_err(e)?.get().map_err(e)?;
        Ok(Self { rec })
    }

    /// Languages the recogniser supports for dictation.
    pub fn languages() -> Vec<(String, String)> {
        SpeechRecognizer::SupportedTopicLanguages()
            .map(|v| {
                v.into_iter()
                    .filter_map(|l| {
                        Some((
                            l.LanguageTag().ok()?.to_string(),
                            l.DisplayName().ok()?.to_string(),
                        ))
                    })
                    .collect()
            })
            .unwrap_or_default()
    }
}

impl Drop for Captions {
    fn drop(&mut self) {
        if let Ok(s) = self.rec.ContinuousRecognitionSession() {
            if let Ok(op) = s.StopAsync() {
                let _ = op.get();
            }
        }
        queue().lock().unwrap().clear();
    }
}

/// Shared holder so the UI can start/stop captions.
pub fn global() -> &'static Mutex<Option<Captions>> {
    static G: OnceLock<Mutex<Option<Captions>>> = OnceLock::new();
    G.get_or_init(Default::default)
}

unsafe impl Send for Captions {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sei_with_608_pairs() {
        let pairs = encode_608("Hi");
        assert_eq!(pairs.len(), 5);
        assert_eq!(pairs[4], [parity(b'H'), parity(b'i')]);
        // parity: 'H' 0x48 has 2 bits set → odd parity bit added
        assert_eq!(parity(0x48), 0xC8);
        push_text("Hi");
        let au = [0, 0, 0, 1, 9, 0x10, 0, 0, 0, 1, 0x65, 0x88];
        let out = insert_sei(&au).unwrap();
        assert_eq!(&out[..6], &au[..6]);
        assert_eq!(&out[6..11], &[0, 0, 0, 1, 6]);
        assert!(out.ends_with(&[0, 0, 0, 1, 0x65, 0x88]));
        queue().lock().unwrap().clear();
    }
}
