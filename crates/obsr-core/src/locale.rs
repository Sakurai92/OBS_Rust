//! OBS Studio's own Japanese locale (frontend and bundled plugins), with
//! en-US as the fallback for untranslated keys: `obs_module_text` / `QTStr`.

use std::collections::HashMap;
use std::sync::OnceLock;

static TEXT: &str = include_str!("../locale/ja-JP.txt");

fn unescape(s: &'static str) -> String {
    let mut o = String::with_capacity(s.len());
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c != '\\' {
            o.push(c);
            continue;
        }
        match it.next() {
            Some('n') => o.push('\n'),
            Some('r') => {}
            Some('t') => o.push('\t'),
            Some(x) => o.push(x),
            None => o.push('\\'),
        }
    }
    o
}

type Table = HashMap<(&'static str, &'static str), &'static str>;

fn table() -> &'static Table {
    static T: OnceLock<Table> = OnceLock::new();
    T.get_or_init(|| {
        let mut m = HashMap::new();
        let mut module = "";
        for l in TEXT.lines() {
            if let Some(n) = l.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
                module = n;
            } else if let Some((k, v)) = l.split_once('=') {
                let v: &'static str = if v.contains('\\') { Box::leak(unescape(v).into_boxed_str()) } else { v };
                m.insert((module, k), v);
            }
        }
        m
    })
}

/// `obs_module_text` of a bundled plugin; the key itself when unknown.
pub fn module(module: &'static str, key: &'static str) -> &'static str {
    table().get(&(module, key)).copied().unwrap_or(key)
}

/// `QTStr` of the frontend, without Qt's `&` mnemonic markers.
pub fn tr(key: &'static str) -> &'static str {
    static CLEAN: OnceLock<HashMap<&'static str, &'static str>> = OnceLock::new();
    let clean = CLEAN.get_or_init(|| {
        table()
            .iter()
            .filter(|((m, _), v)| *m == "frontend" && v.contains('&'))
            .map(|((_, k), v)| {
                let s = v.replace("&&", "\u{1}").replace('&', "").replace('\u{1}', "&");
                (*k, &*Box::leak(s.into_boxed_str()))
            })
            .collect()
    });
    clean.get(key).copied().unwrap_or_else(|| module("frontend", key))
}

/// `QTStr(key).arg(a).arg(b)…`: replaces %1, %2, … .
pub fn trf(key: &'static str, args: &[&dyn std::fmt::Display]) -> String {
    let mut out = String::new();
    let mut it = tr(key).chars().peekable();
    while let Some(c) = it.next() {
        let d = it.peek().and_then(|d| d.to_digit(10)).filter(|d| *d >= 1);
        match (c, d) {
            ('%', Some(d)) => {
                it.next();
                match args.get(d as usize - 1) {
                    Some(a) => out.push_str(&a.to_string()),
                    None => out.push_str(&format!("%{d}")),
                }
            }
            _ => out.push(c),
        }
    }
    out
}

/// The text of a rich-text string (egui labels are plain).
pub fn plain(s: &str) -> String {
    let s = s.replace("<br>", "\n").replace("<br/>", "\n").replace("<br />", "\n").replace("</li>", "\n");
    let mut out = String::new();
    let mut tag = false;
    for c in s.chars() {
        match c {
            '<' => tag = true,
            '>' if tag => tag = false,
            c if !tag => out.push(c),
            _ => {}
        }
    }
    out.replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn lookups() {
        assert_eq!(tr("Basic.MainMenu.File"), "ファイル(F)");
        assert_eq!(tr("no.such.key"), "no.such.key");
        assert_eq!(trf("Basic.StatusBar.Reconnecting", &[&3, &10]), "切断されました、10 秒で再接続 (試行 3)");
        assert!(tr("ConfirmStart.Text").contains('\n') || !tr("ConfirmStart.Text").contains("\\n"));
        assert_eq!(module("obs-filters", "Gain"), "ゲイン");
        assert_eq!(plain("a<br>b <b>c</b>"), "a\nb c");
    }
}
