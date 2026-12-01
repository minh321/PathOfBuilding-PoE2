//! Port of src/Export/statdesc.lua: parses `.csd` stat description files and turns stat values
//! into display lines (`describeStats`).

use crate::data::GameData;
use crate::luafmt::{format_spec, Arg};
use crate::text::{escape_ggg_string, round, sanitise_text};
use regex::Regex;
use std::collections::HashMap;
use std::sync::LazyLock;

#[derive(Clone, Debug, PartialEq)]
pub enum Bound {
    Any,
    Num(f64),
    /// Unparseable bound; never matches a number comparison (Lua would error).
    Bad,
}

#[derive(Clone, Debug)]
pub enum Limit {
    Range(Bound, Bound),
    /// `!n`: matches anything except n.
    Not(f64),
}

#[derive(Clone, Debug)]
pub enum SpecVal {
    Num(f64),
    Str(String),
    True,
}

#[derive(Clone, Debug)]
pub struct Wording {
    pub text: String,
    pub limits: Vec<Limit>,
    /// Formatting functions in order, e.g. ("negate", 1).
    pub specs: Vec<(String, SpecVal)>,
    pub gem_quality: Option<String>,
}

#[derive(Debug, Default)]
pub struct Descriptor {
    pub order: f64,
    pub name: Option<String>,
    pub stats: Option<Vec<String>>,
    /// English wordings.
    pub lang: Vec<Wording>,
}

/// One loaded stat description file (with its includes). Descriptors live in an arena and the
/// map points stat ids at them, mirroring the Lua tables (several stats share one descriptor).
#[derive(Default)]
pub struct StatFile {
    pub descriptors: Vec<Descriptor>,
    pub map: HashMap<String, usize>,
    /// Final `order` counter (what the Lua prints as "(N stats)").
    pub count: i64,
}

static LIMIT_LINE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"([0-9\-#| !]+)\s*([A-Za-z0-9_]*)\s*"(.*?)"\s*(.*)"#).unwrap());
static STATS_LINE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[0-9]+\s+([A-Za-z0-9_+\-% ]+)").unwrap());
static STAT_TOKEN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[A-Za-z0-9_+\-%]+").unwrap());
static NO_DESC: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"no_description ([A-Za-z0-9_+\-%]+)").unwrap());
static DESC_NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"description ([A-Za-z0-9_]+)").unwrap());
static INCLUDE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"include "Data/StatDescriptions/(.+)"$"#).unwrap());
static LANG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"lang "(.+)""#).unwrap());
static LIMIT_TOKEN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[!0-9\-#|]+").unwrap());
static SPECIAL_TOKEN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[A-Za-z0-9%_]+").unwrap());
static RANGE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"([0-9\-#]+)\|([0-9\-#]+)").unwrap());

fn lua_tonumber(s: &str) -> Option<f64> {
    let t = s.trim();
    if t.is_empty() {
        return None;
    }
    t.parse::<f64>().ok().filter(|v| v.is_finite())
}

fn parse_bound(s: &str) -> Bound {
    if s == "#" {
        Bound::Any
    } else {
        lua_tonumber(s).map(Bound::Num).unwrap_or(Bound::Bad)
    }
}

fn is_int(t: &str) -> bool {
    let d = t.strip_prefix('-').unwrap_or(t);
    !d.is_empty() && d.bytes().all(|c| c.is_ascii_digit())
}

fn parse_limit(tok: &str) -> Limit {
    if tok == "#" {
        return Limit::Range(Bound::Any, Bound::Any);
    }
    if is_int(tok) {
        let n = lua_tonumber(tok).unwrap();
        return Limit::Range(Bound::Num(n), Bound::Num(n));
    }
    if let Some(rest) = tok.strip_prefix('!') {
        if is_int(rest) {
            return Limit::Not(lua_tonumber(rest).unwrap());
        }
    }
    match RANGE.captures(tok) {
        Some(c) => Limit::Range(parse_bound(&c[1]), parse_bound(&c[2])),
        None => Limit::Range(Bound::Bad, Bound::Bad),
    }
}

/// `text:gsub("\\([^nb])", "\\n%1")`: a backslash not starting \n or \b becomes a line break.
fn escape_backslashes(s: &str) -> String {
    let b: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == '\\' && i + 1 < b.len() && b[i + 1] != 'n' && b[i + 1] != 'b' {
            out.push_str("\\n");
            out.push(b[i + 1]);
            i += 2;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    out
}

impl StatFile {
    /// `loadStatFile(fileName)`. `file_name` is relative to Data/StatDescriptions/.
    pub fn load(gd: &GameData, file_name: &str) -> Self {
        let mut l = Loader { gd, out: StatFile::default(), cur: 0, order: 1, english: false };
        // The Lua starts with a bare `curDescriptor = { }`.
        l.out.descriptors.push(Descriptor::default());
        l.process_file(file_name);
        l.out.count = l.order;
        log::debug!("{file_name} loaded. ({} stats)", l.order);
        l.out
    }

    pub fn get(&self, stat: &str) -> Option<&Descriptor> {
        self.map.get(stat).map(|&i| &self.descriptors[i])
    }
}

struct Loader<'a> {
    gd: &'a GameData,
    out: StatFile,
    cur: usize,
    order: i64,
    /// Whether wordings currently go to the English list (false after a `lang` line).
    english: bool,
}

impl Loader<'_> {
    fn process_file(&mut self, file_name: &str) {
        let Some(text) = self.gd.file_text(&format!("Data/StatDescriptions/{file_name}")) else {
            log::warn!("stat description file {file_name} not found");
            return;
        };
        for line in text.split(['\r', '\n']).filter(|l| !l.is_empty()) {
            self.process_line(line);
        }
    }

    fn process_line(&mut self, line: &str) {
        if let Some(c) = INCLUDE.captures(line) {
            let inc = c[1].to_string();
            self.process_file(&inc);
            return;
        }
        if let Some(c) = NO_DESC.captures(line) {
            self.out.descriptors.push(Descriptor::default());
            self.out.map.insert(c[1].to_string(), self.out.descriptors.len() - 1);
        } else if line.contains("handed_description") || (line.contains("description") && !line.contains("_description")) {
            let name = DESC_NAME.captures(line).map(|c| c[1].to_string());
            self.out.descriptors.push(Descriptor { order: self.order as f64, name, ..Default::default() });
            self.cur = self.out.descriptors.len() - 1;
            self.english = true;
            self.order += 1;
        } else if self.out.descriptors[self.cur].stats.is_none() {
            if let Some(c) = STATS_LINE.captures(line) {
                let stats: Vec<String> = STAT_TOKEN.find_iter(&c[1]).map(|m| m.as_str().to_string()).collect();
                for s in &stats {
                    self.out.map.insert(s.clone(), self.cur);
                }
                self.out.descriptors[self.cur].stats = Some(stats);
            }
        } else if LANG.is_match(line) {
            self.english = false;
        } else if !line.contains("table_only") {
            let Some(c) = LIMIT_LINE.captures(line) else { return };
            if !self.english {
                return;
            }
            let text = escape_backslashes(&escape_ggg_string(&c[3]));
            let limits = LIMIT_TOKEN.find_iter(&c[1]).map(|m| parse_limit(m.as_str())).collect();
            let tokens: Vec<&str> = SPECIAL_TOKEN.find_iter(&c[4]).map(|m| m.as_str()).collect();
            let mut specs = Vec::new();
            let mut i = 0;
            while i < tokens.len() {
                if tokens[i] == "canonical_line" {
                    specs.push(("canonical_line".to_string(), SpecVal::True));
                    i += 1;
                } else if let Some(v) = tokens.get(i + 1) {
                    let val = lua_tonumber(v).map(SpecVal::Num).unwrap_or_else(|| SpecVal::Str(v.to_string()));
                    specs.push((tokens[i].to_string(), val));
                    i += 2;
                } else {
                    i += 1;
                }
            }
            let gem_quality = c[2].contains("gem_quality").then(|| c[2].to_string());
            self.out.descriptors[self.cur].lang.push(Wording { text, limits, specs, gem_quality });
        }
    }
}

/// A stat value being described: `{ min, max, fmt }` in the Lua.
#[derive(Clone, Debug)]
pub struct StatVal {
    pub min: Arg,
    pub max: Arg,
    pub fmt: String,
}

impl StatVal {
    pub fn new(min: f64, max: f64) -> Self {
        Self { min: Arg::N(min), max: Arg::N(max), fmt: "d".into() }
    }
    fn minf(&self) -> f64 {
        self.min.num()
    }
    fn maxf(&self) -> f64 {
        self.max.num()
    }
    fn set(&mut self, min: f64, max: f64) {
        self.min = Arg::N(min);
        self.max = Arg::N(max);
    }
}

/// Input to [`describe_stats`]: stat id -> value, in insertion order.
pub type Stats = Vec<(String, StatVal)>;

pub struct Described {
    pub lines: Vec<String>,
    pub orders: Vec<f64>,
    /// Stats with no description (the Lua `missing` table).
    pub missing: Vec<String>,
}

fn match_limit<'w>(lang: &'w [Wording], val: &[StatVal]) -> Option<&'w Wording> {
    lang.iter().find(|w| {
        w.limits.iter().enumerate().all(|(i, l)| {
            let v = val.get(i).map(StatVal::minf).unwrap_or(0.0);
            match l {
                Limit::Not(n) => v != *n,
                Limit::Range(lo, hi) => {
                    let above = match hi {
                        Bound::Any => false,
                        Bound::Num(h) => v > *h,
                        Bound::Bad => true,
                    };
                    let below = match lo {
                        Bound::Any => false,
                        Bound::Num(l) => v < *l,
                        Bound::Bad => true,
                    };
                    !(above || below)
                }
            }
        })
    })
}

fn fmt_val(v: &StatVal, flag: &str) -> String {
    let spec = format!("{flag}{}", v.fmt);
    if v.min == v.max {
        format_spec(&spec, &v.min)
    } else {
        format!("({}-{})", format_spec(&spec, &v.min), format_spec(&spec, &v.max))
    }
}

impl StatFile {
    /// `describeStats(stats)`. Values are updated in place, as in Lua (callers rarely care).
    pub fn describe(&self, gd: &GameData, stats: &mut Stats) -> Described {
        let mut missing = Vec::new();
        let mut descs: Vec<usize> = Vec::new();
        for (s, v) in stats.iter() {
            if s == "Type" {
                continue;
            }
            match self.map.get(s) {
                Some(&di) if self.descriptors[di].stats.is_some() => {
                    if (v.minf() != 0.0 || v.maxf() != 0.0) && !descs.contains(&di) {
                        descs.push(di);
                    }
                }
                _ => missing.push(s.clone()),
            }
        }
        descs.sort_by(|a, b| self.descriptors[*a].order.total_cmp(&self.descriptors[*b].order));

        let mut lines = Vec::new();
        let mut orders = Vec::new();
        for di in descs {
            let d = &self.descriptors[di];
            let dstats = d.stats.as_deref().unwrap_or(&[]);
            // val[i] aliases the caller's table when present, a fresh {0,0} otherwise.
            let slots: Vec<Option<usize>> = dstats.iter().map(|s| stats.iter().position(|(k, _)| k == s)).collect();
            let mut val: Vec<StatVal> = slots
                .iter()
                .map(|p| match p {
                    Some(i) => StatVal { fmt: "d".into(), ..stats[*i].1.clone() },
                    None => StatVal::new(0.0, 0.0),
                })
                .collect();

            let mut desc = match_limit(&d.lang, &val);
            if desc.is_none() {
                let mut flags = vec![(false, false); val.len()];
                for (i, s) in val.iter_mut().enumerate() {
                    if s.minf() == 0.0 && s.maxf() > 0.0 {
                        s.min = Arg::N(1.0);
                        flags[i].0 = true;
                    } else if s.minf() < 0.0 && s.maxf() == 0.0 {
                        s.max = Arg::N(-1.0);
                        flags[i].1 = true;
                    }
                }
                desc = match_limit(&d.lang, &val);
                for (i, s) in val.iter_mut().enumerate() {
                    if flags[i].0 {
                        s.min = Arg::N(0.0);
                    }
                    if flags[i].1 {
                        s.max = Arg::N(0.0);
                    }
                }
            }

            if let Some(desc) = desc {
                for (k, v) in &desc.specs {
                    let SpecVal::Num(n) = v else { continue };
                    let Some(s) = val.get_mut((*n as usize).wrapping_sub(1)) else { continue };
                    apply_spec(gd, k, s);
                }
                let text = substitute(&desc.text, &val);
                let mut order = d.order;
                for line in split_lines(&text) {
                    lines.push(sanitise_text(line));
                    orders.push(order);
                    order += 0.1;
                }
            }
            // Write back so aliasing behaves like the Lua tables.
            for (slot, v) in slots.iter().zip(val) {
                if let Some(i) = slot {
                    stats[*i].1 = v;
                }
            }
        }
        Described { lines, orders, missing }
    }
}

fn apply_spec(gd: &GameData, k: &str, s: &mut StatVal) {
    let (mn, mx) = (s.minf(), s.maxf());
    let g = |s: &mut StatVal| s.fmt = "g".into();
    match k {
        "negate" => s.set(-mx, -mn),
        "invert_chance" => s.set(100.0 - mx, 100.0 - mn),
        "negate_and_double" => s.set(-2.0 * mx, -2.0 * mn),
        "passive_hash" => {
            if mn < 0.0 {
                s.set(mn + 65536.0, mx + 65536.0)
            }
        }
        "divide_by_two_0dp" => s.set(round(mn / 2.0, None), round(mx / 2.0, None)),
        // The Lua sets max from the already-updated min for these two; kept for identical output.
        "divide_by_three" => {
            s.set(mn / 3.0, mn / 3.0 / 3.0);
            g(s)
        }
        "divide_by_four" => {
            s.set(mn / 4.0, mn / 4.0 / 4.0);
            g(s)
        }
        "divide_by_five" => { s.set(mn / 5.0, mx / 5.0); g(s) }
        "divide_by_six" => { s.set(mn / 6.0, mx / 6.0); g(s) }
        "divide_by_ten_0dp" => s.set(round(mn / 10.0, None), round(mx / 10.0, None)),
        "divide_by_ten_1dp" | "divide_by_ten_1dp_if_required" => { s.set(round(mn / 10.0, Some(1)), round(mx / 10.0, Some(1))); g(s) }
        "divide_by_twelve" => { s.set(mn / 12.0, mx / 12.0); g(s) }
        "divide_by_fifteen_0dp" => s.set(round(mn / 15.0, None), round(mx / 15.0, None)),
        "divide_by_twenty" => { s.set(mn / 20.0, mx / 20.0); g(s) }
        "divide_by_twenty_then_double_0dp" => s.set(round(mn / 20.0, None) * 2.0, round(mx / 20.0, None) * 2.0),
        "divide_by_fifty" => { s.set(mn / 50.0, mx / 50.0); g(s) }
        "divide_by_one_hundred" => { s.set(mn / 100.0, mx / 100.0); g(s) }
        "divide_by_one_hundred_0dp" => { s.set(round(mn / 100.0, None), round(mx / 100.0, None)); g(s) }
        "divide_by_one_hundred_1dp" => { s.set(round(mn / 100.0, Some(1)), round(mx / 100.0, Some(1))); g(s) }
        "divide_by_one_hundred_2dp_if_required" | "divide_by_one_hundred_2dp" => {
            s.set(round(mn / 100.0, Some(2)), round(mx / 100.0, Some(2)));
            g(s)
        }
        "divide_by_one_hundred_and_negate" => { s.set(-mn / 100.0, -mx / 100.0); g(s) }
        "divide_by_one_thousand" => { s.set(mn / 1000.0, mx / 1000.0); g(s) }
        "divide_by_ten_thousand_1dp" => { s.set(round(mn / 10000.0, Some(1)), round(mx / 10000.0, Some(1))); g(s) }
        "per_minute_to_per_second" => { s.set(mn / 60.0, mx / 60.0); g(s) }
        "per_minute_to_per_second_0dp" => s.set(round(mn / 60.0, None), round(mx / 60.0, None)),
        "per_minute_to_per_second_1dp" => { s.set(round(mn / 60.0, Some(1)), round(mx / 60.0, Some(1))); g(s) }
        "per_minute_to_per_second_2dp_if_required" | "per_minute_to_per_second_2dp" => {
            s.set(round(mn / 60.0, Some(2)), round(mx / 60.0, Some(2)));
            g(s)
        }
        "milliseconds_to_seconds" => { s.set(mn / 1000.0, mx / 1000.0); g(s) }
        "milliseconds_to_seconds_halved" => { s.set(mn / 1000.0 / 2.0, mx / 1000.0 / 2.0); g(s) }
        "milliseconds_to_seconds_0dp" => s.set(round(mn / 1000.0, None), round(mx / 1000.0, None)),
        "milliseconds_to_seconds_1dp" => { s.set(round(mn / 1000.0, Some(1)), round(mx / 1000.0, Some(1))); g(s) }
        "milliseconds_to_seconds_2dp" | "milliseconds_to_seconds_2dp_if_required" => {
            s.set(round(mn / 1000.0, Some(2)), round(mx / 1000.0, Some(2)));
            g(s)
        }
        "deciseconds_to_seconds" => { s.set(mn / 10.0, mx / 10.0); s.fmt = ".2f".into() }
        "30%_of_value" => s.set(mn * 0.3, mx * 0.3),
        "60%_of_value" => s.set(mn * 0.6, mx * 0.6),
        "mod_value_to_item_class" => {
            let name = |v: f64| gd.row("ItemClasses", v as usize).map(|r| r.str("Name").to_string()).unwrap_or_default();
            s.min = Arg::S(name(mn));
            s.max = Arg::S(name(mx));
            s.fmt = "s".into();
        }
        "one_hundred_divide_by_value" => { s.set(round(100.0 / mn, Some(2)), round(100.0 / mx, Some(2))); g(s) }
        "multiplicative_damage_modifier" => s.set(100.0 + mn, 100.0 + mx),
        "multiplicative_permyriad_damage_modifier" => { s.set(100.0 + mn / 100.0, 100.0 + mx / 100.0); g(s) }
        "times_one_point_five" => s.set(mn * 1.5, mx * 1.5),
        "double" => s.set(mn * 2.0, mx * 2.0),
        "multiply_by_four" => s.set(mn * 4.0, mx * 4.0),
        "multiply_by_four_and_negate" => s.set(-mn * 4.0, -mx * 4.0),
        "multiply_by_ten" => s.set(mn * 10.0, mx * 10.0),
        "times_twenty" => s.set(mn * 20.0, mx * 20.0),
        "multiply_by_one_hundred" => s.set(mn * 100.0, mx * 100.0),
        "plus_two_hundred" => s.set(mn + 200.0, mx + 200.0),
        "reminderstring" | "canonical_line" | "canonical_stat" => {}
        other => log::debug!("Unknown description function: {other}"),
    }
}

static SUB_N: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\{(\d)\}").unwrap());
static SUB_FMT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\{(\d?):([+\-]?)d?\}").unwrap());

/// The three `gsub` passes plus `%%` -> `%`.
fn substitute(text: &str, val: &[StatVal]) -> String {
    let get = |n: usize| val.get(n).cloned().unwrap_or_else(|| StatVal::new(0.0, 0.0));
    let s = SUB_N.replace_all(text, |c: &regex::Captures| fmt_val(&get(c[1].parse::<usize>().unwrap()), ""));
    let s = s.replace("{}", &fmt_val(&get(0), ""));
    let s = SUB_FMT.replace_all(&s, |c: &regex::Captures| {
        let n: usize = if c[1].is_empty() { 0 } else { c[1].parse().unwrap() };
        let flag = &c[2];
        let v = get(n);
        if v.min == v.max {
            format_spec(&format!("{flag}{}", v.fmt), &v.min)
        } else if flag == "+" || flag == "-" {
            let f = |a: &Arg| format_spec(&v.fmt, a);
            if v.maxf() < 0.0 {
                format!("-({}-{})", f(&Arg::N(-v.minf())), f(&Arg::N(-v.maxf())))
            } else {
                format!("+({}-{})", f(&v.min), f(&v.max))
            }
        } else {
            format!("({}-{})", format_spec(&format!("{flag}{}", v.fmt), &v.min), format_spec(&format!("{flag}{}", v.fmt), &v.max))
        }
    });
    s.replace("%%", "%")
}

/// `(text .. "\\n"):gmatch("([^\\]+)\\n")`: lines separated by a literal backslash-n.
fn split_lines(text: &str) -> Vec<&str> {
    let s = format!("{text}\\n");
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let start = i;
        let mut j = i;
        while j < b.len() && b[j] != b'\\' {
            j += 1;
        }
        // [^\\]+ needs at least one char, then "\\n"
        if j > start && j + 1 < b.len() && b[j + 1] == b'n' {
            out.push(&text[start..j]);
            i = j + 2;
        } else {
            i = if j > start { j } else { start + 1 };
            if j > start && j < b.len() {
                // matched run but not followed by \n: Lua retries from the next char,
                // which can only start a shorter run ending at the same backslash: no match.
                i = j + 1;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn splitting() {
        assert_eq!(split_lines("a\\nb"), vec!["a", "b"]);
        // Lua's gmatch resumes at the second backslash's "n": same quirk kept.
        assert_eq!(split_lines("a\\n\\nb"), vec!["a", "nb"]);
        assert_eq!(split_lines("single"), vec!["single"]);
    }
    #[test]
    fn substitution() {
        let v = vec![StatVal::new(5.0, 8.0)];
        assert_eq!(substitute("{0:+d} to Strength", &v), "+(5-8) to Strength");
        let v = vec![StatVal::new(10.0, 10.0)];
        assert_eq!(substitute("{0}%% increased", &v), "10% increased");
        let v = vec![StatVal::new(-20.0, -10.0)];
        assert_eq!(substitute("{0:+d}", &v), "-(20-10)");
    }
    use crate::testutil::db_with_files;

    const MAIN: &str = r#"include "Data/StatDescriptions/inc.csd"
no_description hidden_stat
description
	1 base_strength
	2
		1|# "+{0} to Strength"
		#|-1 "{0} to Strength"
	lang "French"
	1
		# "French {0}"
description
	1 life_regen_per_minute
	1
		# "Regenerate {0} Life per second" per_minute_to_per_second 1
description
	2 min_dmg max_dmg
	1
		# # "Adds {0} to {1} [Fire] Damage"
description
	1 reduced_cost
	2
		1|# "{0}% reduced Cost"
		#|-1 "{0}% increased Cost" negate 1
description
	1 crit_permyriad
	1
		# "{0:+d}% to Critical Hit Chance" divide_by_one_hundred 1
description
	1 two_lines
	1
		# "First {0}\nSecond line"
description
	1 duration_ms
	1
		# "Lasts {0} seconds" milliseconds_to_seconds 1
description
	1 not_three
	2
		!3 "Not three: {0}"
		# "Exactly three"
"#;
    const INC: &str = "description\n\t1 included_stat\n\t1\n\t\t# \"Included {0}\"\n";

    fn fixture() -> (GameData, StatFile) {
        let p = db_with_files("statdesc", &[("data/statdescriptions/main.csd", MAIN), ("data/statdescriptions/inc.csd", INC)]);
        let gd = GameData::open(&p).unwrap();
        let sf = StatFile::load(&gd, "main.csd");
        (gd, sf)
    }

    fn lines(gd: &GameData, sf: &StatFile, stats: &[(&str, f64, f64)]) -> Vec<String> {
        let mut s: Stats = stats.iter().map(|(k, a, b)| (k.to_string(), StatVal::new(*a, *b))).collect();
        sf.describe(gd, &mut s).lines
    }

    #[test]
    fn loads_descriptors_includes_and_skips_other_languages() {
        let (_, sf) = fixture();
        let d = sf.get("base_strength").unwrap();
        assert_eq!(d.lang.len(), 2, "French wording must be ignored");
        assert_eq!(sf.get("included_stat").unwrap().order, 1.0, "included file is processed first");
        assert!(sf.get("hidden_stat").unwrap().stats.is_none());
        assert_eq!(sf.get("min_dmg").unwrap().order, sf.get("max_dmg").unwrap().order);
    }

    #[test]
    fn picks_wording_by_limits() {
        let (gd, sf) = fixture();
        assert_eq!(lines(&gd, &sf, &[("base_strength", 5.0, 8.0)]), vec!["+(5-8) to Strength"]);
        assert_eq!(lines(&gd, &sf, &[("base_strength", -5.0, -5.0)]), vec!["-5 to Strength"]);
        assert_eq!(lines(&gd, &sf, &[("not_three", 4.0, 4.0)]), vec!["Not three: 4"]);
        assert_eq!(lines(&gd, &sf, &[("not_three", 3.0, 3.0)]), vec!["Exactly three"]);
    }

    #[test]
    fn zero_based_ranges_use_the_fallback() {
        let (gd, sf) = fixture();
        assert_eq!(lines(&gd, &sf, &[("base_strength", 0.0, 10.0)]), vec!["+(0-10) to Strength"]);
    }

    #[test]
    fn formatting_functions() {
        let (gd, sf) = fixture();
        assert_eq!(lines(&gd, &sf, &[("life_regen_per_minute", 600.0, 600.0)]), vec!["Regenerate 10 Life per second"]);
        assert_eq!(lines(&gd, &sf, &[("life_regen_per_minute", 90.0, 90.0)]), vec!["Regenerate 1.5 Life per second"]);
        assert_eq!(lines(&gd, &sf, &[("reduced_cost", -10.0, -10.0)]), vec!["10% increased Cost"]);
        assert_eq!(lines(&gd, &sf, &[("crit_permyriad", 150.0, 150.0)]), vec!["+1.5% to Critical Hit Chance"]);
        assert_eq!(lines(&gd, &sf, &[("duration_ms", 2500.0, 2500.0)]), vec!["Lasts 2.5 seconds"]);
    }

    #[test]
    fn multi_stat_descriptors_and_markup() {
        let (gd, sf) = fixture();
        assert_eq!(lines(&gd, &sf, &[("max_dmg", 5.0, 9.0), ("min_dmg", 1.0, 2.0)]), vec!["Adds (1-2) to (5-9) Fire Damage"]);
    }

    #[test]
    fn multi_line_wordings_get_fractional_orders() {
        let (gd, sf) = fixture();
        let mut s: Stats = vec![("two_lines".into(), StatVal::new(1.0, 1.0))];
        let d = sf.describe(&gd, &mut s);
        assert_eq!(d.lines, vec!["First 1", "Second line"]);
        assert!((d.orders[1] - d.orders[0] - 0.1).abs() < 1e-9);
    }

    #[test]
    fn output_is_sorted_by_descriptor_order_and_reports_missing() {
        let (gd, sf) = fixture();
        let mut s: Stats = vec![
            ("duration_ms".into(), StatVal::new(1000.0, 1000.0)),
            ("unknown_stat".into(), StatVal::new(1.0, 1.0)),
            ("base_strength".into(), StatVal::new(1.0, 1.0)),
            ("hidden_stat".into(), StatVal::new(1.0, 1.0)),
            ("life_regen_per_minute".into(), StatVal::new(0.0, 0.0)),
        ];
        let d = sf.describe(&gd, &mut s);
        assert_eq!(d.lines, vec!["+1 to Strength", "Lasts 1 seconds"]);
        assert_eq!(d.missing, vec!["unknown_stat", "hidden_stat"]);
    }

    #[test]
    fn backslashes() {
        assert_eq!(escape_backslashes(r"a\nb\cd"), r"a\nb\ncd");
    }
}
