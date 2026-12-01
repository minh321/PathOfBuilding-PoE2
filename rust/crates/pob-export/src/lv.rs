//! A Lua value tree plus PoB's two table serializers: `writeLuaTable` (src/Modules/Common.lua)
//! and `Utils.stringify` / `saveTableToFile` (src/Modules/Utils.lua).

use crate::luafmt::tostring;
use std::cmp::Ordering;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Key {
    Int(i64),
    Str(String),
}

impl From<&str> for Key {
    fn from(s: &str) -> Self {
        Key::Str(s.to_string())
    }
}
impl From<String> for Key {
    fn from(s: String) -> Self {
        Key::Str(s)
    }
}
impl From<i64> for Key {
    fn from(i: i64) -> Self {
        Key::Int(i)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum LVal {
    Bool(bool),
    Num(f64),
    Str(String),
    Table(Table),
}

impl From<&str> for LVal {
    fn from(s: &str) -> Self {
        LVal::Str(s.to_string())
    }
}
impl From<String> for LVal {
    fn from(s: String) -> Self {
        LVal::Str(s)
    }
}
impl From<f64> for LVal {
    fn from(n: f64) -> Self {
        LVal::Num(n)
    }
}
impl From<i64> for LVal {
    fn from(n: i64) -> Self {
        LVal::Num(n as f64)
    }
}
impl From<bool> for LVal {
    fn from(b: bool) -> Self {
        LVal::Bool(b)
    }
}
impl From<Table> for LVal {
    fn from(t: Table) -> Self {
        LVal::Table(t)
    }
}

/// A Lua table: entries in insertion order; assigning an existing key replaces its value.
#[derive(Clone, Debug, Default)]
pub struct Table {
    pub entries: Vec<(Key, LVal)>,
    index: std::collections::HashMap<Key, usize>,
    /// Border for `#t` / push, kept up to date incrementally.
    border: usize,
}

impl PartialEq for Table {
    fn eq(&self, other: &Self) -> bool {
        self.entries == other.entries
    }
}

impl Table {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn set(&mut self, k: impl Into<Key>, v: impl Into<LVal>) -> &mut Self {
        let k = k.into();
        let v = v.into();
        match self.index.get(&k) {
            Some(&i) => self.entries[i].1 = v,
            None => {
                self.index.insert(k.clone(), self.entries.len());
                self.entries.push((k, v));
                while self.index.contains_key(&Key::Int(self.border as i64 + 1)) {
                    self.border += 1;
                }
            }
        }
        self
    }
    /// `table.insert(t, v)`
    pub fn push(&mut self, v: impl Into<LVal>) -> &mut Self {
        let n = self.len() as i64 + 1;
        self.set(n, v)
    }
    pub fn get(&self, k: &Key) -> Option<&LVal> {
        self.index.get(k).map(|&i| &self.entries[i].1)
    }
    pub fn get_mut(&mut self, k: &Key) -> Option<&mut LVal> {
        self.index.get(k).map(|&i| &mut self.entries[i].1)
    }
    /// `#t` (the border, for tables built with push).
    pub fn len(&self) -> usize {
        self.border
    }
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
    pub fn list<I: Into<LVal>>(items: impl IntoIterator<Item = I>) -> Self {
        let mut t = Self::new();
        for i in items {
            t.push(i);
        }
        t
    }
}

/// `qFmt` from Common.lua: escapes newlines and double quotes only.
fn q_fmt(s: &str) -> String {
    format!("\"{}\"", s.replace('\n', "\\n").replace('"', "\\\""))
}

fn is_ident(s: &str) -> bool {
    let mut c = s.chars();
    matches!(c.next(), Some(f) if f.is_ascii_alphabetic()) && c.all(|x| x.is_ascii_alphanumeric())
}

fn cmp_keys(a: &Key, b: &Key) -> Ordering {
    match (a, b) {
        (Key::Int(x), Key::Int(y)) => x.cmp(y),
        (Key::Str(x), Key::Str(y)) => x.as_bytes().cmp(y.as_bytes()),
        // type(a) < type(b): "number" < "string"
        (Key::Int(_), Key::Str(_)) => Ordering::Less,
        (Key::Str(_), Key::Int(_)) => Ordering::Greater,
    }
}

fn scalar(v: &LVal) -> String {
    match v {
        LVal::Bool(b) => b.to_string(),
        LVal::Num(n) if n.is_infinite() && *n > 0.0 => "math.huge".into(),
        LVal::Num(n) => tostring(*n),
        LVal::Str(s) => q_fmt(s),
        LVal::Table(_) => unreachable!(),
    }
}

/// `writeLuaTable(out, t, indent)`: keys sorted (numbers first), one entry per line when indented.
pub fn write_lua_table(out: &mut String, t: &Table, indent: Option<usize>) {
    out.push('{');
    if indent.is_some() {
        out.push('\n');
    }
    let mut keys: Vec<&(Key, LVal)> = t.entries.iter().collect();
    keys.sort_by(|a, b| cmp_keys(&a.0, &b.0));
    let n = keys.len();
    for (i, (k, v)) in keys.into_iter().enumerate() {
        if let Some(ind) = indent {
            out.push_str(&"\t".repeat(ind));
        }
        match k {
            Key::Str(s) if is_ident(s) && s != "hexproof" && s != "in" => {
                out.push_str(s);
                out.push('=');
            }
            Key::Str(s) => {
                out.push('[');
                out.push_str(&q_fmt(s));
                out.push_str("]=");
            }
            Key::Int(i) => {
                out.push('[');
                out.push_str(&i.to_string());
                out.push_str("]=");
            }
        }
        match v {
            LVal::Table(sub) => write_lua_table(out, sub, indent.map(|i| i + 1)),
            _ => out.push_str(&scalar(v)),
        }
        if i + 1 < n {
            out.push(',');
        }
        if indent.is_some() {
            out.push('\n');
        }
    }
    if let Some(ind) = indent {
        out.push_str(&"\t".repeat(ind - 1));
    }
    out.push('}');
}

/// Lua `string.format("%q", s)` as LuaJIT does it (bytes >= 0x80 pass through).
pub fn lua_q(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for (i, &ch) in chars.iter().enumerate() {
        let next_digit = chars.get(i + 1).is_some_and(|n| n.is_ascii_digit());
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\\n"),
            '\r' => out.push_str("\\r"),
            c if (c as u32) < 32 || c as u32 == 127 => {
                if next_digit {
                    out.push_str(&format!("\\{:03}", c as u32));
                } else {
                    out.push_str(&format!("\\{}", c as u32));
                }
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn stringify_into(buf: &mut String, v: &LVal, allow_newlines: bool, tabs: usize) {
    let indent = |k: usize| "\t".repeat(k);
    match v {
        LVal::Str(s) => {
            let s = if allow_newlines { s.clone() } else { s.replace("\r\n", " ").replace(['\r', '\n'], " ") };
            buf.push_str(&lua_q(&s));
        }
        LVal::Bool(b) => buf.push_str(&b.to_string()),
        LVal::Num(n) => buf.push_str(&tostring(*n)),
        LVal::Table(t) => {
            buf.push_str("{\n");
            let n = t.len();
            for i in 1..=n {
                buf.push_str(&indent(tabs));
                stringify_into(buf, t.get(&Key::Int(i as i64)).unwrap(), allow_newlines, tabs + 1);
                buf.push_str(",\n");
            }
            let mut rest: Vec<&(Key, LVal)> = t
                .entries
                .iter()
                .filter(|(k, _)| !matches!(k, Key::Int(i) if *i >= 1 && (*i as usize) <= n))
                .collect();
            let key_str = |k: &Key| match k {
                Key::Int(i) => i.to_string(),
                Key::Str(s) => s.clone(),
            };
            rest.sort_by(|a, b| key_str(&a.0).as_bytes().cmp(key_str(&b.0).as_bytes()));
            for (k, v) in rest {
                buf.push_str(&indent(tabs));
                buf.push('[');
                match k {
                    Key::Int(i) => buf.push_str(&i.to_string()),
                    Key::Str(s) => buf.push_str(&lua_q(s)),
                }
                buf.push_str("] = ");
                stringify_into(buf, v, allow_newlines, tabs + 1);
                buf.push_str(",\n");
            }
            buf.push_str(&indent(tabs.saturating_sub(1)));
            buf.push('}');
        }
    }
}

/// `Utils.saveTableToFile(fileName, table, description, allowMultiLine)` contents.
pub fn save_table(t: &Table, description: Option<&str>, allow_multiline: bool) -> String {
    let mut desc = String::new();
    if let Some(d) = description {
        let d = if d.ends_with('\n') { d.to_string() } else { format!("{d}\n") };
        for line in d.split_inclusive('\n') {
            desc.push_str("-- ");
            desc.push_str(line);
        }
    }
    let mut body = String::new();
    stringify_into(&mut body, &LVal::Table(t.clone()), allow_multiline, 1);
    format!("-- This file is automatically generated, do not edit!\n-- Game data (c) Grinding Gear Games\n\n{desc}\n-- spell-checker: disable\nreturn {body}\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn write_lua_table_matches_pob_format() {
        let mut lim = Table::new();
        lim.push(LVal::Table(Table::list(["#", "#"])));
        let mut d = Table::new();
        d.set("limit", lim).set("text", "{0}% more");
        let mut lang = Table::new();
        lang.push(d);
        let mut desc = Table::new();
        desc.push(lang).set("stats", Table::list(["a_stat"]));
        let mut root = Table::new();
        root.push(desc).set("a_stat", 1i64).set("gem_quality", true);
        let mut out = String::new();
        write_lua_table(&mut out, &root, Some(1));
        assert_eq!(out, "{\n\t[1]={\n\t\t[1]={\n\t\t\t[1]={\n\t\t\t\tlimit={\n\t\t\t\t\t[1]={\n\t\t\t\t\t\t[1]=\"#\",\n\t\t\t\t\t\t[2]=\"#\"\n\t\t\t\t\t}\n\t\t\t\t},\n\t\t\t\ttext=\"{0}% more\"\n\t\t\t}\n\t\t},\n\t\tstats={\n\t\t\t[1]=\"a_stat\"\n\t\t}\n\t},\n\t[\"a_stat\"]=1,\n\t[\"gem_quality\"]=true\n}");
    }
    #[test]
    fn q_escapes() {
        assert_eq!(lua_q("a\"b\\c\nd"), "\"a\\\"b\\\\c\\\nd\"");
        assert_eq!(lua_q("riders\u{2014}death"), "\"riders\u{2014}death\"");
    }
}
