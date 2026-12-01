//! A tiny parser for Lua *data* files: `return { ... }` table constructors made of string,
//! number, boolean and nil literals. Enough for `spec.lua`; it does not evaluate code.

use anyhow::{bail, Context, Result};

#[derive(Clone, Debug, PartialEq)]
pub enum LuaValue {
    Nil,
    Bool(bool),
    Num(f64),
    Str(String),
    Table(LuaTable),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct LuaTable {
    /// Positional entries, plus `[n] = v` entries with integer keys, in key order.
    pub array: Vec<LuaValue>,
    /// String-keyed entries in source order.
    pub fields: Vec<(String, LuaValue)>,
    /// Integer-keyed entries too sparse for `array` (e.g. `[4080418644] = ...`), in source order.
    pub int_fields: Vec<(i64, LuaValue)>,
}

impl LuaTable {
    pub fn get(&self, key: &str) -> Option<&LuaValue> {
        self.fields.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }
    pub fn get_str(&self, key: &str) -> Option<&str> {
        match self.get(key) {
            Some(LuaValue::Str(s)) => Some(s),
            _ => None,
        }
    }
    pub fn get_bool(&self, key: &str) -> Option<bool> {
        match self.get(key) {
            Some(LuaValue::Bool(b)) => Some(*b),
            _ => None,
        }
    }
    pub fn get_num(&self, key: &str) -> Option<f64> {
        match self.get(key) {
            Some(LuaValue::Num(n)) => Some(*n),
            _ => None,
        }
    }
}

pub fn parse(src: &str) -> Result<LuaValue> {
    let mut p = Parser { s: src.as_bytes(), pos: 0 };
    p.skip_ws();
    if p.s[p.pos..].starts_with(b"return") {
        p.pos += 6;
    }
    let v = p.value()?;
    p.skip_ws();
    if p.pos < p.s.len() {
        bail!("trailing data at {}", p.loc());
    }
    Ok(v)
}

struct Parser<'a> {
    s: &'a [u8],
    pos: usize,
}

impl Parser<'_> {
    fn loc(&self) -> String {
        let line = self.s[..self.pos.min(self.s.len())].iter().filter(|&&c| c == b'\n').count() + 1;
        format!("line {line}")
    }
    fn peek(&self) -> Option<u8> {
        self.s.get(self.pos).copied()
    }
    fn skip_ws(&mut self) {
        loop {
            while matches!(self.peek(), Some(c) if c.is_ascii_whitespace()) {
                self.pos += 1;
            }
            if self.s[self.pos..].starts_with(b"--") {
                self.pos += 2;
                if let Some(level) = self.long_bracket_level() {
                    self.long_bracket_body(level);
                } else {
                    while !matches!(self.peek(), None | Some(b'\n')) {
                        self.pos += 1;
                    }
                }
                continue;
            }
            break;
        }
    }
    /// At `[==[`, consumes it and returns the level.
    fn long_bracket_level(&mut self) -> Option<usize> {
        let rest = &self.s[self.pos..];
        if rest.first() != Some(&b'[') {
            return None;
        }
        let eq = rest[1..].iter().take_while(|&&c| c == b'=').count();
        if rest.get(1 + eq) == Some(&b'[') {
            self.pos += eq + 2;
            Some(eq)
        } else {
            None
        }
    }
    fn long_bracket_body(&mut self, level: usize) -> String {
        let close: Vec<u8> = std::iter::once(b']').chain(std::iter::repeat_n(b'=', level)).chain(std::iter::once(b']')).collect();
        let start = self.pos;
        while self.pos < self.s.len() && !self.s[self.pos..].starts_with(&close) {
            self.pos += 1;
        }
        let body = String::from_utf8_lossy(&self.s[start..self.pos]).into_owned();
        self.pos = (self.pos + close.len()).min(self.s.len());
        body
    }
    fn expect(&mut self, c: u8) -> Result<()> {
        self.skip_ws();
        if self.peek() != Some(c) {
            bail!("expected '{}' at {}", c as char, self.loc());
        }
        self.pos += 1;
        Ok(())
    }
    fn ident(&mut self) -> Option<String> {
        let start = self.pos;
        while matches!(self.peek(), Some(c) if c.is_ascii_alphanumeric() || c == b'_') {
            self.pos += 1;
        }
        (self.pos > start && !self.s[start].is_ascii_digit())
            .then(|| String::from_utf8_lossy(&self.s[start..self.pos]).into_owned())
            .or_else(|| {
                self.pos = start;
                None
            })
    }
    fn value(&mut self) -> Result<LuaValue> {
        self.skip_ws();
        match self.peek().context("unexpected end of input")? {
            b'{' => self.table(),
            b'"' | b'\'' => Ok(LuaValue::Str(self.string()?)),
            b'[' => {
                let level = self.long_bracket_level().with_context(|| format!("bad '[' at {}", self.loc()))?;
                Ok(LuaValue::Str(self.long_bracket_body(level)))
            }
            c if c == b'-' || c == b'.' || c.is_ascii_digit() => self.number(),
            _ => match self.ident().as_deref() {
                Some("true") => Ok(LuaValue::Bool(true)),
                Some("false") => Ok(LuaValue::Bool(false)),
                Some("nil") => Ok(LuaValue::Nil),
                other => bail!("unsupported expression {:?} at {}", other, self.loc()),
            },
        }
    }
    fn number(&mut self) -> Result<LuaValue> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        if self.s[self.pos..].starts_with(b"0x") || self.s[self.pos..].starts_with(b"0X") {
            self.pos += 2;
            let hs = self.pos;
            while matches!(self.peek(), Some(c) if c.is_ascii_hexdigit()) {
                self.pos += 1;
            }
            let v = u64::from_str_radix(std::str::from_utf8(&self.s[hs..self.pos])?, 16)? as f64;
            return Ok(LuaValue::Num(if self.s[start] == b'-' { -v } else { v }));
        }
        while matches!(self.peek(), Some(c) if c.is_ascii_digit() || matches!(c, b'.' | b'e' | b'E')
            || ((c == b'-' || c == b'+') && matches!(self.s[self.pos - 1], b'e' | b'E')))
        {
            self.pos += 1;
        }
        let t = std::str::from_utf8(&self.s[start..self.pos])?;
        Ok(LuaValue::Num(t.parse().with_context(|| format!("bad number {t:?} at {}", self.loc()))?))
    }
    fn string(&mut self) -> Result<String> {
        let q = self.s[self.pos];
        self.pos += 1;
        let mut out = Vec::new();
        loop {
            let c = self.peek().with_context(|| format!("unterminated string at {}", self.loc()))?;
            self.pos += 1;
            if c == q {
                break;
            }
            if c != b'\\' {
                out.push(c);
                continue;
            }
            let e = self.peek().context("bad escape")?;
            self.pos += 1;
            match e {
                b'n' => out.push(b'\n'),
                b't' => out.push(b'\t'),
                b'r' => out.push(b'\r'),
                b'a' => out.push(7),
                b'b' => out.push(8),
                b'f' => out.push(12),
                b'v' => out.push(11),
                b'\n' => out.push(b'\n'),
                b'0'..=b'9' => {
                    let mut n = (e - b'0') as u32;
                    for _ in 0..2 {
                        match self.peek() {
                            Some(d) if d.is_ascii_digit() => {
                                n = n * 10 + (d - b'0') as u32;
                                self.pos += 1;
                            }
                            _ => break,
                        }
                    }
                    out.push(n as u8);
                }
                other => out.push(other),
            }
        }
        Ok(String::from_utf8_lossy(&out).into_owned())
    }
    fn table(&mut self) -> Result<LuaValue> {
        self.expect(b'{')?;
        let mut t = LuaTable::default();
        let mut indexed: Vec<(i64, LuaValue)> = Vec::new();
        loop {
            self.skip_ws();
            match self.peek() {
                Some(b'}') => {
                    self.pos += 1;
                    break;
                }
                None => bail!("unterminated table"),
                _ => {}
            }
            if self.peek() == Some(b'[') && self.s.get(self.pos + 1).is_some_and(|&c| c != b'[' && c != b'=') {
                self.pos += 1;
                let key = self.value()?;
                self.expect(b']')?;
                self.expect(b'=')?;
                let v = self.value()?;
                match key {
                    LuaValue::Num(n) if n.fract() == 0.0 && (1.0..=100_000.0).contains(&n) => indexed.push((n as i64, v)),
                    LuaValue::Num(n) if n.fract() == 0.0 => t.int_fields.push((n as i64, v)),
                    LuaValue::Str(s) => t.fields.push((s, v)),
                    k => bail!("unsupported table key {k:?} at {}", self.loc()),
                }
            } else {
                let save = self.pos;
                let name = self.ident();
                self.skip_ws();
                match name {
                    Some(n) if self.peek() == Some(b'=') => {
                        self.pos += 1;
                        let v = self.value()?;
                        t.fields.push((n, v));
                    }
                    _ => {
                        self.pos = save;
                        let v = self.value()?;
                        t.array.push(v);
                    }
                }
            }
            self.skip_ws();
            if matches!(self.peek(), Some(b',') | Some(b';')) {
                self.pos += 1;
            }
        }
        if !indexed.is_empty() {
            indexed.sort_by_key(|(k, _)| *k);
            for (k, v) in indexed {
                let i = (k - 1).max(0) as usize;
                if t.array.len() <= i {
                    t.array.resize(i + 1, LuaValue::Nil);
                }
                t.array[i] = v;
            }
        }
        Ok(LuaValue::Table(t))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_spec_shape() {
        let v = parse(r#"-- c
return {
  mods={ [1]={ list=false, name="Id", refTo="", type="String", width=150 },
         [2]={ list=true, name="Tags", refTo="Tags", type="Key", width=-1.5e2 } },
  ["odd key"]={ 'x\n', [[long]], 0x10, nil },
}"#)
        .unwrap();
        let LuaValue::Table(t) = v else { panic!() };
        let LuaValue::Table(m) = t.get("mods").unwrap() else { panic!() };
        assert_eq!(m.array.len(), 2);
        let LuaValue::Table(c) = &m.array[1] else { panic!() };
        assert_eq!(c.get_str("refTo"), Some("Tags"));
        assert_eq!(c.get_bool("list"), Some(true));
        assert_eq!(c.get_num("width"), Some(-150.0));
        let LuaValue::Table(o) = t.get("odd key").unwrap() else { panic!() };
        assert_eq!(o.array[0], LuaValue::Str("x\n".into()));
        assert_eq!(o.array[1], LuaValue::Str("long".into()));
        assert_eq!(o.array[2], LuaValue::Num(16.0));
    }

    #[test]
    fn sparse_integer_keys_and_escapes() {
        let LuaValue::Table(t) = parse(r#"{ [4080418644] = { "+5" }, [2] = "b", [1] = "a", s = "q\"\65\\" }"#).unwrap() else { panic!() };
        assert_eq!(t.array, vec![LuaValue::Str("a".into()), LuaValue::Str("b".into())]);
        assert_eq!(t.int_fields.len(), 1);
        assert_eq!(t.int_fields[0].0, 4080418644);
        assert_eq!(t.get_str("s"), Some("q\"A\\"));
    }

    #[test]
    fn numbers_and_comments() {
        let LuaValue::Table(t) = parse("--[[ block\ncomment ]] return { -1.5, 2e3, 0x1F, 992.1 } -- tail").unwrap() else { panic!() };
        let nums: Vec<f64> = t.array.iter().map(|v| if let LuaValue::Num(n) = v { *n } else { f64::NAN }).collect();
        assert_eq!(nums, vec![-1.5, 2000.0, 31.0, 992.1]);
    }

    #[test]
    fn errors_on_garbage() {
        assert!(parse("return { a = }").is_err());
        assert!(parse("return { 1, 2").is_err());
        assert!(parse("return { f(x) }").is_err());
        assert!(parse("return {} extra").is_err());
    }
}
