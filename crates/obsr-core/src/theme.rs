//! OBS theme files (.obt themes and .ovt variants, frontend/OBSApp_Themes.cpp):
//! `@OBSThemeMeta { id; name; extends; dark }` and `@OBSThemeVars { --x: ...; }`
//! with var() references and inheritance. Only the variables are used (the
//! Qt stylesheet part does not apply to egui); colors are resolved to RGBA.

use std::collections::HashMap;
use std::path::Path;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Theme {
    pub id: String,
    pub name: String,
    pub extends: Option<String>,
    pub dark: bool,
    pub vars: HashMap<String, String>,
}

fn strip_comments(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find("/*") {
        out.push_str(&rest[..i]);
        rest = match rest[i + 2..].find("*/") {
            Some(j) => &rest[i + 2 + j + 2..],
            None => "",
        };
    }
    out.push_str(rest);
    out
}

fn block<'a>(s: &'a str, name: &str) -> Option<&'a str> {
    let i = s.find(name)?;
    let open = i + s[i..].find('{')?;
    let close = open + s[open..].find('}')?;
    Some(&s[open + 1..close])
}

fn decls(b: &str) -> Vec<(String, String)> {
    b.split(';')
        .filter_map(|d| {
            let (k, v) = d.split_once(':')?;
            Some((
                k.trim().to_string(),
                v.trim().trim_matches(['\'', '"']).to_string(),
            ))
        })
        .filter(|(k, _)| !k.is_empty())
        .collect()
}

pub fn parse(text: &str) -> Option<Theme> {
    let s = strip_comments(text);
    let meta = block(&s, "@OBSThemeMeta")?;
    let mut t = Theme::default();
    for (k, v) in decls(meta) {
        match k.as_str() {
            "id" => t.id = v,
            "name" => t.name = v,
            "extends" => t.extends = Some(v),
            "dark" => t.dark = v == "true",
            _ => {}
        }
    }
    if let Some(vars) = block(&s, "@OBSThemeVars") {
        for (k, v) in decls(vars) {
            if let Some(name) = k.strip_prefix("--") {
                t.vars.insert(name.to_string(), v);
            }
        }
    }
    (!t.id.is_empty()).then_some(t)
}

/// All themes in the given directories (later directories override).
/// OBS' own themes, built in.
static BUILTIN: &[&str] = &[
    include_str!("../assets/themes/System.obt"),
    include_str!("../assets/themes/Yami.obt"),
    include_str!("../assets/themes/Yami_Acri.ovt"),
    include_str!("../assets/themes/Yami_Classic.ovt"),
    include_str!("../assets/themes/Yami_Default.ovt"),
    include_str!("../assets/themes/Yami_Grey.ovt"),
    include_str!("../assets/themes/Yami_Light.ovt"),
    include_str!("../assets/themes/Yami_Rachni.ovt"),
];

pub fn scan(dirs: &[std::path::PathBuf]) -> HashMap<String, Theme> {
    let mut out: HashMap<String, Theme> =
        BUILTIN.iter().filter_map(|s| parse(s)).map(|t| (t.id.clone(), t)).collect();
    for d in dirs {
        let Ok(rd) = std::fs::read_dir(d) else {
            continue;
        };
        for e in rd.flatten() {
            let p = e.path();
            if p.extension().is_some_and(|x| x == "obt" || x == "ovt") {
                if let Some(t) = std::fs::read_to_string(&p).ok().and_then(|s| parse(&s)) {
                    out.insert(t.id.clone(), t);
                }
            }
        }
    }
    out
}

/// Variables of `id` merged with everything it extends (child wins).
pub fn resolved(themes: &HashMap<String, Theme>, id: &str) -> (HashMap<String, String>, bool) {
    let mut chain = Vec::new();
    let mut cur = themes.get(id);
    while let Some(t) = cur {
        if chain.len() > 16 {
            break;
        }
        chain.push(t);
        cur = t.extends.as_deref().and_then(|e| themes.get(e));
    }
    let dark = chain
        .iter()
        .find(|t| t.extends.is_none() || t.dark)
        .map(|t| t.dark)
        .unwrap_or(true)
        || chain.iter().any(|t| t.dark);
    let mut vars = HashMap::new();
    for t in chain.iter().rev() {
        vars.extend(t.vars.clone());
    }
    (vars, dark)
}

fn hex(s: &str) -> Option<[u8; 4]> {
    let h = s.strip_prefix('#')?;
    let p = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).ok();
    match h.len() {
        3 => {
            let d = |i: usize| u8::from_str_radix(&h[i..i + 1], 16).ok().map(|v| v * 17);
            Some([d(0)?, d(1)?, d(2)?, 255])
        }
        6 => Some([p(0)?, p(2)?, p(4)?, 255]),
        8 => Some([p(0)?, p(2)?, p(4)?, p(6)?]),
        _ => None,
    }
}

/// Resolve a variable to a color (follows var(), rgb(), rgba(), #hex,
/// and a few named colors).
pub fn color(vars: &HashMap<String, String>, name: &str) -> Option<[u8; 4]> {
    let mut v = vars.get(name)?.trim().to_string();
    for _ in 0..16 {
        if let Some(inner) = v.strip_prefix("var(").and_then(|x| x.strip_suffix(')')) {
            let key = inner.trim().trim_start_matches("--");
            v = vars.get(key)?.trim().to_string();
            continue;
        }
        break;
    }
    if let Some(c) = hex(&v) {
        return Some(c);
    }
    let args = v
        .strip_prefix("rgba(")
        .or_else(|| v.strip_prefix("rgb("))
        .and_then(|x| x.strip_suffix(')'));
    if let Some(a) = args {
        let n: Vec<f32> = a
            .split(',')
            .filter_map(|x| x.trim().trim_end_matches('%').parse().ok())
            .collect();
        if n.len() >= 3 {
            let alpha = n
                .get(3)
                .map(|a| if *a <= 1.0 { a * 255.0 } else { *a })
                .unwrap_or(255.0);
            return Some([n[0] as u8, n[1] as u8, n[2] as u8, alpha as u8]);
        }
    }
    match v.as_str() {
        "white" => Some([255, 255, 255, 255]),
        "black" => Some([0, 0, 0, 255]),
        "transparent" => Some([0, 0, 0, 0]),
        _ => None,
    }
}

/// Theme search directories under an OBS-style root.
pub fn theme_dirs(roots: &[&Path]) -> Vec<std::path::PathBuf> {
    roots.iter().map(|r| r.join("themes")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_resolves_inheritance() {
        let base = r#"@OBSThemeMeta { name: 'Yami'; id: 'com.obsproject.Yami'; author: 'x'; dark: 'true'; }
/* comment */
@OBSThemeVars {
    --grey1: rgb(0,88,204);
    --primary: var(--grey1);
    --bg_window: #1e1f29;
    --text: rgba(255, 255, 255, 0.5);
}
QWidget { color: red; }"#;
        let variant = r#"@OBSThemeMeta { name: 'Original'; id: 'com.obsproject.Yami.Original'; extends: 'com.obsproject.Yami'; }
@OBSThemeVars { --bg_window: #3a3a3a; }"#;
        let mut m = HashMap::new();
        for t in [parse(base).unwrap(), parse(variant).unwrap()] {
            m.insert(t.id.clone(), t);
        }
        let (vars, dark) = resolved(&m, "com.obsproject.Yami.Original");
        assert!(dark);
        assert_eq!(color(&vars, "primary"), Some([0, 88, 204, 255]));
        assert_eq!(color(&vars, "bg_window"), Some([0x3a, 0x3a, 0x3a, 255]));
        assert_eq!(color(&vars, "text"), Some([255, 255, 255, 127]));
    }
}
