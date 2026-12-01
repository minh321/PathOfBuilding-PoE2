//! Golden tests: run every ported script against a real game database and compare the output
//! with the checked-in src/Data files. They need a database, so they are #[ignore]d by default:
//!
//!     POB_DB=path/to/poe2-data.sqlite cargo test -p pob-export --release -- --ignored
//!
//! (POB_DB defaults to rust/poe2-data.sqlite.)

use pob_dat::lua::{self, LuaValue};
use pob_export::{scripts::SCRIPTS, GameData};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Runs all scripts once into a temp dir; returns it.
fn exported() -> &'static PathBuf {
    static OUT: OnceLock<PathBuf> = OnceLock::new();
    OUT.get_or_init(|| {
        let db = std::env::var("POB_DB").map(PathBuf::from).unwrap_or_else(|_| root().join("poe2-data.sqlite"));
        assert!(db.is_file(), "no database at {} (set POB_DB)", db.display());
        let gd = GameData::open(&db).unwrap();
        let out = std::env::temp_dir().join(format!("pob-export-golden-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&out);
        std::fs::create_dir_all(&out).unwrap();
        for (name, run) in SCRIPTS {
            run(&gd, &out).unwrap_or_else(|e| panic!("script {name} failed: {e:#}"));
        }
        out
    })
}

fn render(v: &LuaValue) -> String {
    match v {
        LuaValue::Nil => "nil".into(),
        LuaValue::Bool(b) => b.to_string(),
        LuaValue::Num(n) => format!("{n}"),
        LuaValue::Str(s) => format!("{s:?}"),
        LuaValue::Table(t) => {
            let mut parts: Vec<String> = t.array.iter().map(render).collect();
            let mut keyed: Vec<String> = t.fields.iter().map(|(k, v)| format!("{k}={}", render(v))).collect();
            keyed.extend(t.int_fields.iter().map(|(k, v)| format!("[{k}]={}", render(v))));
            keyed.sort();
            parts.extend(keyed);
            format!("{{{}}}", parts.join(","))
        }
    }
}

fn entries(p: &Path) -> HashMap<String, String> {
    let src = std::fs::read_to_string(p).unwrap_or_else(|e| panic!("{}: {e}", p.display()));
    let LuaValue::Table(t) = lua::parse(&src).unwrap_or_else(|e| panic!("{}: {e:#}", p.display())) else { panic!() };
    let mut m: HashMap<String, String> = t.fields.iter().map(|(k, v)| (k.clone(), render(v))).collect();
    m.extend(t.int_fields.iter().map(|(k, v)| (format!("[{k}]"), render(v))));
    m.extend(t.array.iter().enumerate().map(|(i, v)| (format!("[{}]", i + 1), render(v))));
    m
}

/// (identical entries, total entries in expected) for one generated file.
fn score(rel: &str) -> (usize, usize) {
    let exp = entries(&root().join("../src/Data").join(rel));
    let act = entries(&exported().join(rel));
    (exp.iter().filter(|(k, v)| act.get(*k) == Some(v)).count(), exp.len())
}

#[test]
#[ignore]
fn mod_files_match_checked_in_data() {
    for f in ["ModItem", "ModCorrupted", "ModFlask", "ModCharm", "ModJewel", "ModIncursionLimb", "ModItemExclusive", "ModVeiled"] {
        let (same, total) = score(&format!("{f}.lua"));
        assert!(total > 0, "{f}: expected file is empty");
        assert!(same as f64 >= total as f64 * 0.99, "{f}: only {same}/{total} entries identical");
    }
}

#[test]
#[ignore]
fn small_scripts_match_checked_in_data() {
    for f in ["Costs", "Essence", "LiquidEmotions", "Pantheons", "FlavourText", "InventorySlots", "ModScalability"] {
        let (same, total) = score(&format!("{f}.lua"));
        assert!(same as f64 >= total as f64 * 0.99, "{f}: only {same}/{total} entries identical");
    }
}

#[test]
#[ignore]
fn stat_description_files_match_checked_in_data() {
    let mut files = Vec::new();
    for dir in ["StatDescriptions", "StatDescriptions/Specific_Skill_Stat_Descriptions"] {
        for e in std::fs::read_dir(exported().join(dir)).unwrap() {
            let p = e.unwrap().path();
            if p.extension().is_some_and(|x| x == "lua") {
                files.push(format!("{dir}/{}", p.file_name().unwrap().to_string_lossy()));
            }
        }
    }
    assert!(files.len() > 500, "only {} stat description files exported", files.len());
    let (mut same, mut compared) = (0, 0);
    for rel in &files {
        if !root().join("../src/Data").join(rel).is_file() {
            continue;
        }
        compared += 1;
        let (s, t) = score(rel);
        if s == t {
            same += 1;
        }
    }
    assert!(same as f64 >= compared as f64 * 0.98, "only {same}/{compared} stat description files identical");
}

#[test]
#[ignore]
fn spot_check_known_entries() {
    let m = entries(&exported().join("ModItem.lua"));
    let s1 = &m["Strength1"];
    assert!(s1.contains("\"+(5-8) to Strength\""), "{s1}");
    assert!(s1.contains("[4080418644]="), "{s1}");
    assert!(s1.contains("affix=\"of the Brute\""), "{s1}");
    let costs = std::fs::read_to_string(exported().join("Costs.lua")).unwrap();
    assert!(costs.contains("Resource = \"Soul\""));
}
