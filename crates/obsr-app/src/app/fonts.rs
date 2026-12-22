//! OBS' own font (Open Sans) with the system's Japanese font behind it.

use eframe::egui::{self, FontData, FontDefinitions, FontFamily, FontTweak};
use std::sync::Arc;

const REGULAR: &[u8] = include_bytes!("../../assets/fonts/OpenSans-Regular.ttf");
const BOLD: &[u8] = include_bytes!("../../assets/fonts/OpenSans-Bold.ttf");

/// The bold family (QSS font-weight: bold).
pub fn bold() -> FontFamily {
    FontFamily::Name("bold".into())
}

fn be16(b: &[u8], at: usize) -> Option<i32> {
    Some(i16::from_be_bytes(b.get(at..at + 2)?.try_into().ok()?) as i32)
}
fn be32(b: &[u8], at: usize) -> Option<usize> {
    Some(u32::from_be_bytes(b.get(at..at + 4)?.try_into().ok()?) as usize)
}

/// (ascent, line height) of a font file's first face, in em.
fn metrics(b: &[u8]) -> Option<(f32, f32)> {
    let base = if b.get(..4)? == b"ttcf" { be32(b, 12)? } else { 0 };
    let n = be16(b, base + 4)? as usize;
    let table = |tag: &[u8]| (0..n).map(|i| base + 12 + i * 16).find(|&r| b.get(r..r + 4) == Some(tag)).and_then(|r| be32(b, r + 8));
    let em = be16(b, table(b"head")? + 18)? as u16 as f32;
    let os2 = table(b"OS/2");
    let at = match os2 {
        // USE_TYPO_METRICS
        Some(o) if be16(b, o + 62)? & 0x80 != 0 => o + 68,
        _ => table(b"hhea")? + 4,
    };
    let (asc, desc, gap) = (be16(b, at)? as f32, be16(b, at + 2)? as f32, be16(b, at + 4)? as f32);
    Some((asc / em, (asc - desc + gap) / em))
}

/// How far to shift a fallback font so its baseline meets the main one's
/// (egui centers the line boxes instead).
fn shift(main: &[u8], fallback: &[u8]) -> f32 {
    match (metrics(main), metrics(fallback)) {
        (Some((a, h)), Some((fa, fh))) => a - (fa + 0.5 * (h - fh)),
        _ => 0.0,
    }
}

pub fn install(ctx: &egui::Context) {
    let mut f = FontDefinitions::default();
    let dir = std::path::PathBuf::from(std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into())).join("Fonts");
    let mut add = |name: &str, bytes: Vec<u8>, family: FontFamily, main: &[u8], first: bool| {
        let y = if first { 0.0 } else { shift(main, &bytes) };
        let data = FontData::from_owned(bytes).tweak(FontTweak { y_offset_factor: y, ..Default::default() });
        f.font_data.insert(name.into(), Arc::new(data));
        let v = f.families.entry(family).or_default();
        if first {
            v.insert(0, name.into());
        } else {
            // before the emoji fonts, so symbols in the font win
            v.insert(1.min(v.len()), name.into());
        }
    };
    add("OpenSans", REGULAR.to_vec(), FontFamily::Proportional, REGULAR, true);
    add("OpenSansBold", BOLD.to_vec(), bold(), BOLD, true);
    let find = |names: &[&str]| names.iter().find_map(|n| std::fs::read(dir.join(n)).ok());
    if let Some(b) = find(&["YuGothM.ttc", "meiryo.ttc", "msgothic.ttc"]) {
        add("jp", b.clone(), FontFamily::Proportional, REGULAR, false);
        add("jpmono", b, FontFamily::Monospace, REGULAR, false);
    }
    if let Some(b) = find(&["YuGothB.ttc", "meiryob.ttc", "YuGothM.ttc", "msgothic.ttc"]) {
        add("jpbold", b, bold(), BOLD, false);
    }
    ctx.set_fonts(f);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_sans_metrics() {
        let (a, h) = metrics(REGULAR).unwrap();
        assert!((a - 1.069).abs() < 0.01 && (h - 1.362).abs() < 0.01, "{a} {h}");
        assert_eq!(shift(REGULAR, REGULAR), 0.0);
        assert!(metrics(b"nonsense").is_none());
    }
}
