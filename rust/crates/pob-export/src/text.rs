//! String helpers ported from src/Modules/Common.lua.

/// `convertUTF16to8`: stops at a NUL code unit, drops unpaired surrogates.
pub fn utf16_to_utf8(b: &[u8]) -> String {
    let mut out = String::with_capacity(b.len() / 2);
    let mut high: Option<u32> = None;
    for c in b.as_chunks::<2>().0 {
        let u = u16::from_le_bytes(*c) as u32;
        if u == 0 {
            break;
        } else if (0xD800..=0xDBFF).contains(&u) {
            high = Some(u - 0xD800);
        } else if (0xDC00..=0xDFFF).contains(&u) {
            if let Some(h) = high.take() {
                if let Some(ch) = char::from_u32(h * 1024 + u - 0xDC00 + 0x10000) {
                    out.push(ch);
                }
            }
        } else if let Some(ch) = char::from_u32(u) {
            out.push(ch);
        }
    }
    out
}

/// `escapeGGGString`: strips GGG markup like `<tag>{text}`, `[Link]` and `[Link|Text]`.
pub fn escape_ggg_string(text: &str) -> String {
    use std::sync::LazyLock;
    static A: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"<[^>]+>\{([^}]+)\}").unwrap());
    static B: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"\[([^|\]]+)\]").unwrap());
    static C: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"\[[^|]+\|([^|]+)\]").unwrap());
    let s = A.replace_all(text, "$1");
    let s = B.replace_all(&s, "$1");
    C.replace_all(&s, "$1").into_owned()
}

/// Removes balanced `<...>` groups like Lua's `%b<>`.
fn strip_balanced_angles(s: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len());
    let mut i = 0;
    while i < s.len() {
        if s[i] == b'<' {
            let mut depth = 0;
            let mut j = i;
            let mut end = None;
            while j < s.len() {
                if s[j] == b'<' {
                    depth += 1;
                } else if s[j] == b'>' {
                    depth -= 1;
                    if depth == 0 {
                        end = Some(j);
                        break;
                    }
                }
                j += 1;
            }
            if let Some(e) = end {
                i = e + 1;
                continue;
            }
        }
        out.push(s[i]);
        i += 1;
    }
    out
}

fn replace_bytes(s: &[u8], from: &[u8], to: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len());
    let mut i = 0;
    while i < s.len() {
        if s[i..].starts_with(from) {
            out.extend_from_slice(to);
            i += from.len();
        } else {
            out.push(s[i]);
            i += 1;
        }
    }
    out
}

/// `sanitiseText`: only acts if the text has a non-ASCII byte or '<'.
pub fn sanitise_text(text: &str) -> String {
    let b = text.as_bytes();
    if !b.iter().any(|&c| c >= 128 || c == b'<') {
        return text.to_string();
    }
    let mut s = strip_balanced_angles(b);
    for from in [
        "\u{2010}", "\u{2011}", "\u{2012}", "\u{2013}", "\u{2014}", "\u{2015}", "\u{2212}",
    ] {
        s = replace_bytes(&s, from.as_bytes(), b"-");
    }
    // U+2022 BULLET followed by an optional space
    s = replace_bytes(&s, "\u{2022} ".as_bytes(), b"");
    s = replace_bytes(&s, "\u{2022}".as_bytes(), b"");
    for (from, to) in [("\u{e4}", "a"), ("\u{f6}", "o"), ("\u{ed}", "i"), ("\u{f3}", "o")] {
        s = replace_bytes(&s, from.as_bytes(), to.as_bytes());
    }
    for (from, to) in [(150u8, b'-'), (151, b'-'), (228, b'a'), (246, b'o')] {
        s = s.into_iter().map(|c| if c == from { to } else { c }).collect();
    }
    s.into_iter().map(|c| if c >= 128 { b'?' } else { c } as char).collect()
}

/// Lua `round(val, dec)`.
pub fn round(v: f64, dec: Option<i32>) -> f64 {
    match dec {
        Some(d) => {
            let p = 10f64.powi(d);
            (v * p + 0.5).floor() / p
        }
        None => (v + 0.5).floor(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn escape() {
        assert_eq!(escape_ggg_string("Launch a [Fire|Fire] ball and [Consume|Consumes] a [Fire]"), "Launch a Fire ball and Consumes a Fire");
        assert_eq!(escape_ggg_string("<italic>{Some text}"), "Some text");
    }
    #[test]
    fn sanitise() {
        assert_eq!(sanitise_text("plain"), "plain");
        assert_eq!(sanitise_text("a \u{2013} b"), "a - b");
        assert_eq!(sanitise_text("x<y>z"), "xz");
        assert_eq!(sanitise_text("caf\u{e9}"), "caf??");
    }
}
