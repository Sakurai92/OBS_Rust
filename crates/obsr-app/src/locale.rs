//! OBS' own UI strings (frontend/data/locale/*.ini), so every label reads
//! exactly like OBS Studio. `tr("Basic.Main.Scenes")` → "シーン".

use std::collections::HashMap;
use std::sync::OnceLock;

static JA: &str = include_str!("../assets/locale/ja-JP.ini");
static EN: &str = include_str!("../assets/locale/en-US.ini");

fn parse(text: &'static str) -> HashMap<&'static str, String> {
    let mut m = HashMap::new();
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let v = v.trim();
        let v = v
            .strip_prefix('"')
            .and_then(|v| v.strip_suffix('"'))
            .unwrap_or(v);
        // Qt mnemonics: "ファイル(&F)" is shown as "ファイル(F)"; "&&" is a literal '&'
        let v = v
            .replace("&&", "\u{1}")
            .replace('&', "")
            .replace('\u{1}', "&")
            .replace("\\n", "\n")
            .replace("\\\"", "\"");
        m.insert(k.trim(), v);
    }
    m
}

fn tables() -> &'static (HashMap<&'static str, String>, HashMap<&'static str, String>) {
    static T: OnceLock<(HashMap<&'static str, String>, HashMap<&'static str, String>)> =
        OnceLock::new();
    T.get_or_init(|| {
        let mut ja = parse(JA);
        // frontend-tools plugin strings (自動シーンスイッチャー, 出力タイマー, スクリプト)
        ja.extend(parse(include_str!(
            "../assets/locale/frontend-tools.ja-JP.ini"
        )));
        (ja, parse(EN))
    })
}

/// Translated string for an OBS locale key (Japanese, falling back to English).
pub fn tr(key: &str) -> &'static str {
    let (ja, en) = tables();
    if let Some(v) = ja.get(key).or_else(|| en.get(key)) {
        return v.as_str();
    }
    // unknown key: show the key itself (interned once, not leaked per call)
    static MISSING: OnceLock<std::sync::Mutex<HashMap<String, &'static str>>> = OnceLock::new();
    let mut m = MISSING.get_or_init(Default::default).lock().unwrap();
    m.entry(key.to_string())
        .or_insert_with(|| Box::leak(key.to_string().into_boxed_str()))
}

/// `tr` with OBS' `%1`, `%2` placeholders filled in.
pub fn trf(key: &str, args: &[&str]) -> String {
    let mut s = tr(key).to_string();
    for (i, a) in args.iter().enumerate().rev() {
        s = s.replace(&format!("%{}", i + 1), a);
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn obs_strings() {
        assert_eq!(tr("Basic.Main.Scenes"), "シーン");
        assert_eq!(tr("Basic.MainMenu.File"), "ファイル(F)");
        assert_eq!(trf("StudioMode.ProgramSceneName", &["A"]), "プログラム: A");
    }
}
