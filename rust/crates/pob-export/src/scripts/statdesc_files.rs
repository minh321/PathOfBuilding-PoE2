//! Port of Scripts/statdesc.lua -> Data/StatDescriptions/**/*.lua (the stat description tables the
//! app's StatDescriber uses at runtime).

use crate::data::GameData;
use crate::lv::{write_lua_table, Key, LVal, Table};
use crate::text::{escape_ggg_string, sanitise_text};
use anyhow::Result;
use regex::Regex;
use std::path::Path;
use std::sync::LazyLock;

const STAT_FILES: &[&str] = &[
    "active_skill_gem_stat_descriptions",
    "advanced_mod_stat_descriptions",
    "gem_stat_descriptions",
    "meta_gem_stat_descriptions",
    "monster_stat_descriptions",
    "passive_skill_aura_stat_descriptions",
    "passive_skill_stat_descriptions",
    "skill_stat_descriptions",
    "stat_descriptions",
    "utility_flask_buff_stat_descriptions",
];

static PARENT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"include "Data/StatDescriptions/(.+)\.csd"$"#).unwrap());
static NO_DESC: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"no_description ([A-Za-z0-9_+\-%]+)").unwrap());
static DESC_NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"description ([A-Za-z0-9_]+)").unwrap());
static STATS_LINE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[0-9]+\s+([A-Za-z0-9_+\-% ]+)").unwrap());
static STAT_TOKEN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[A-Za-z0-9_+\-%]+").unwrap());
static LANG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"lang "(.+)""#).unwrap());
static LIMIT_LINE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"([0-9\-#| !]+)\s*([A-Za-z0-9_]*)\s*"(.*?)"\s*(.*)"#).unwrap());
static LIMIT_TOKEN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[!0-9\-#|]+").unwrap());
static RANGE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"([0-9\-#]+)\|([0-9\-#]+)").unwrap());
static SPECIAL_TOKEN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[A-Za-z0-9%_]+").unwrap());

fn tonumber_or_str(s: &str) -> LVal {
    match s.trim().parse::<f64>() {
        Ok(n) if n.is_finite() => LVal::Num(n),
        _ => LVal::Str(s.to_string()),
    }
}

fn is_int(t: &str) -> bool {
    let d = t.strip_prefix('-').unwrap_or(t);
    !d.is_empty() && d.bytes().all(|c| c.is_ascii_digit())
}

fn parse_limit(tok: &str) -> Table {
    if tok == "#" {
        return Table::list(["#", "#"]);
    }
    if is_int(tok) {
        let n = tonumber_or_str(tok);
        return Table::list([n.clone(), n]);
    }
    if let Some(rest) = tok.strip_prefix('!').filter(|r| is_int(r)) {
        return Table::list([LVal::from("!"), tonumber_or_str(rest)]);
    }
    let mut t = Table::new();
    if let Some(c) = RANGE.captures(tok) {
        t.push(tonumber_or_str(&c[1]));
        t.push(tonumber_or_str(&c[2]));
    }
    t
}

/// `text:gsub("\\([^nb])", "\\n%1")`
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

/// `processStatFile(name)`: returns the Lua table written to the output file.
pub fn process(gd: &GameData, name: &str) -> Option<Table> {
    let text = gd.file_text(&format!("Data/StatDescriptions/{name}.csd"))?;
    let mut sd = Table::new();
    // Current descriptor: index into sd (1-based), or None for the initial bare table.
    let mut cur: Option<i64> = None;
    let mut cur_has_stats = false;
    // Whether wordings are collected (curLang ~= nil).
    let mut lang_on = false;
    let mut prepend = String::new();

    fn cur_tbl(sd: &mut Table, cur: i64) -> &mut Table {
        match sd.get_mut(&Key::Int(cur)) {
            Some(LVal::Table(t)) => t,
            _ => unreachable!(),
        }
    }

    for raw in text.split(['\r', '\n']).filter(|l| !l.is_empty()) {
        let line = format!("{prepend}{raw}");
        prepend.clear();
        if let Some(c) = PARENT.captures(&line) {
            let p = c[1].replace('\\', "/").replace("/statset", "_statset");
            sd.set("parent", p);
            continue;
        }
        if let Some(c) = NO_DESC.captures(&line) {
            let mut d = Table::new();
            d.set("stats", Table::list([c[1].to_string()]));
            sd.push(d);
            let n = sd.len() as i64;
            sd.set(c[1].to_string(), n);
        } else if line.contains("handed_description") || (line.contains("description") && !line.contains("_description")) {
            let mut d = Table::new();
            d.push(Table::new());
            if let Some(c) = DESC_NAME.captures(&line) {
                d.set("name", c[1].to_string());
            }
            sd.push(d);
            cur = Some(sd.len() as i64);
            cur_has_stats = false;
            lang_on = true;
        } else if !cur_has_stats {
            if let Some(c) = STATS_LINE.captures(&line) {
                let stats: Vec<String> = STAT_TOKEN.find_iter(&c[1]).map(|m| m.as_str().to_string()).collect();
                let n = sd.len() as i64;
                if let Some(ci) = cur {
                    cur_tbl(&mut sd, ci).set("stats", Table::list(stats.clone()));
                }
                for s in stats {
                    sd.set(s, n);
                }
                cur_has_stats = true;
            } else {
                prepend = line;
            }
        } else if LANG.is_match(&line) {
            lang_on = false;
        } else if lang_on && !line.contains("table_only") {
            let Some(c) = LIMIT_LINE.captures(&line) else { continue };
            let mut desc = Table::new();
            desc.set("text", escape_backslashes(&sanitise_text(&escape_ggg_string(&c[3]))));
            desc.set("limit", Table::list(LIMIT_TOKEN.find_iter(&c[1]).map(|m| parse_limit(m.as_str()))));
            let tokens: Vec<&str> = SPECIAL_TOKEN.find_iter(&c[4]).map(|m| m.as_str()).collect();
            let mut i = 0;
            while i < tokens.len() {
                if tokens[i] == "canonical_line" {
                    let mut kv = Table::new();
                    kv.set("k", "canonical_line").set("v", true);
                    desc.push(kv);
                    i += 1;
                } else if let Some(v) = tokens.get(i + 1) {
                    let mut kv = Table::new();
                    kv.set("k", tokens[i]).set("v", tonumber_or_str(v));
                    desc.push(kv);
                    i += 2;
                } else {
                    i += 1;
                }
            }
            if c[2].contains("gem_quality") {
                desc.set(c[2].to_string(), true);
            }
            if let Some(ci) = cur {
                if let Some(LVal::Table(lang)) = cur_tbl(&mut sd, ci).get_mut(&Key::Int(1)) {
                    lang.push(desc);
                }
            }
        }
    }
    Some(sd)
}

fn write(path: &Path, t: &Table) -> Result<()> {
    let mut out = String::from("-- This file is automatically generated, do not edit!\n-- Item data (c) Grinding Gear Games\n\nreturn ");
    write_lua_table(&mut out, t, Some(1));
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, out)?;
    Ok(())
}

pub fn run(gd: &GameData, out_dir: &Path) -> Result<()> {
    let base = out_dir.join("StatDescriptions");
    let specific = base.join("Specific_Skill_Stat_Descriptions");
    let mut n = 0;
    for name in STAT_FILES {
        if let Some(t) = process(gd, name) {
            write(&base.join(format!("{name}.lua")), &t)?;
            n += 1;
        }
    }
    let prefix = "data/statdescriptions/specific_skill_stat_descriptions/";
    for path in gd.file_paths(&format!("{prefix}%.csd")) {
        let rel = path[prefix.len()..].trim_end_matches(".csd").to_string();
        let name = format!("specific_skill_stat_descriptions/{rel}");
        let Some(t) = process(gd, &name) else { continue };
        // Top-level files keep their name; files in sub-folders become folder_file.lua.
        write(&specific.join(format!("{}.lua", rel.replace('/', "_"))), &t)?;
        n += 1;
    }
    log::info!("Stat descriptions exported ({n} files).");
    Ok(())
}
