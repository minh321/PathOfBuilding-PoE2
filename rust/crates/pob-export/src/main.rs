use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use pob_dat::lua::{self, LuaValue};
use pob_export::{scripts::SCRIPTS, GameData};
use std::path::PathBuf;

/// Generates Path of Building's src/Data files from a pob-db game database.
#[derive(Parser)]
#[command(version, about)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Run export scripts (all ported ones by default).
    Run {
        #[arg(long, default_value = "poe2-data.sqlite")]
        db: PathBuf,
        /// Output directory (the repo's src/Data to update the Lua app's data in place).
        #[arg(long)]
        out: PathBuf,
        /// Scripts to run, e.g. --script mods. Default: all.
        #[arg(long = "script")]
        scripts: Vec<String>,
    },
    /// List ported scripts.
    List,
    /// Compare generated Lua data structurally (ignores key order and formatting). Accepts two
    /// files, or two directories (e.g. ../src/Data and the --out dir).
    Compare {
        expected: PathBuf,
        actual: PathBuf,
        /// How many differing entries to print.
        #[arg(long, default_value_t = 10)]
        show: usize,
    },
}

/// Canonical one-line rendering with sorted keys, used for comparisons.
fn render(v: &LuaValue) -> String {
    match v {
        LuaValue::Nil => "nil".into(),
        LuaValue::Bool(b) => b.to_string(),
        LuaValue::Num(n) => pob_export::luafmt::tostring(*n),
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

fn entries(v: &LuaValue) -> Result<Vec<(String, String)>> {
    let LuaValue::Table(t) = v else { bail!("file does not return a table") };
    let mut out: Vec<(String, String)> = t.fields.iter().map(|(k, v)| (k.clone(), render(v))).collect();
    out.extend(t.int_fields.iter().map(|(k, v)| (format!("[{k}]"), render(v))));
    out.extend(t.array.iter().enumerate().map(|(i, v)| (format!("[{}]", i + 1), render(v))));
    Ok(out)
}

/// Compares every .lua file under `actual` with the same relative path under `expected`
/// (case-insensitive). Prints one line per differing file and a total.
fn compare_dirs(expected: &PathBuf, actual: &PathBuf, show: usize) -> Result<bool> {
    fn walk(dir: &std::path::Path, out: &mut Vec<PathBuf>) -> Result<()> {
        for e in std::fs::read_dir(dir)? {
            let p = e?.path();
            if p.is_dir() {
                walk(&p, out)?;
            } else if p.extension().is_some_and(|x| x == "lua") {
                out.push(p);
            }
        }
        Ok(())
    }
    let mut exp_files = Vec::new();
    walk(expected, &mut exp_files)?;
    let exp_map: std::collections::HashMap<String, PathBuf> = exp_files
        .into_iter()
        .map(|p| (p.strip_prefix(expected).unwrap().to_string_lossy().replace('\\', "/").to_lowercase(), p))
        .collect();
    let mut act_files = Vec::new();
    walk(actual, &mut act_files)?;
    act_files.sort();
    let (mut same, mut differ, mut new) = (0, 0, 0);
    for a in &act_files {
        let rel = a.strip_prefix(actual).unwrap().to_string_lossy().replace('\\', "/").to_lowercase();
        match exp_map.get(&rel) {
            None => {
                new += 1;
                println!("new file (not in expected): {rel}");
            }
            Some(e) => {
                if compare(e, a, show, true)? {
                    same += 1;
                } else {
                    differ += 1;
                }
            }
        }
    }
    println!("{} files: {same} identical, {differ} differ, {new} new", act_files.len());
    Ok(differ == 0)
}

fn compare(expected: &PathBuf, actual: &PathBuf, show: usize, quiet_if_same: bool) -> Result<bool> {
    let read = |p: &PathBuf| -> Result<Vec<(String, String)>> {
        let src = std::fs::read_to_string(p).with_context(|| format!("reading {}", p.display()))?;
        entries(&lua::parse(&src).with_context(|| format!("parsing {}", p.display()))?)
    };
    let (a, b) = (read(expected)?, read(actual)?);
    let bm: std::collections::HashMap<_, _> = b.iter().cloned().collect();
    let am: std::collections::HashMap<_, _> = a.iter().cloned().collect();
    let only_a: Vec<_> = a.iter().filter(|(k, _)| !bm.contains_key(k)).map(|(k, _)| k.clone()).collect();
    let only_b: Vec<_> = b.iter().filter(|(k, _)| !am.contains_key(k)).map(|(k, _)| k.clone()).collect();
    let diff: Vec<_> = a.iter().filter(|(k, v)| bm.get(k).is_some_and(|bv| bv != v)).collect();
    let same = a.len() - only_a.len() - diff.len();
    let ok = diff.is_empty() && only_a.is_empty() && only_b.is_empty();
    if ok && quiet_if_same {
        return Ok(true);
    }
    println!(
        "{}: {} entries | {} identical, {} differ, {} only in expected, {} only in actual",
        actual.file_name().unwrap_or_default().to_string_lossy(), a.len(), same, diff.len(), only_a.len(), only_b.len()
    );
    for (k, v) in diff.iter().take(show) {
        println!("  ~ {k}\n      expected {v}\n      actual   {}", bm[k]);
    }
    if !only_a.is_empty() {
        println!("  - only in expected: {}", only_a.iter().take(show).cloned().collect::<Vec<_>>().join(", "));
    }
    if !only_b.is_empty() {
        println!("  + only in actual: {}", only_b.iter().take(show).cloned().collect::<Vec<_>>().join(", "));
    }
    Ok(ok)
}

fn main() -> Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    match Cli::parse().cmd {
        Cmd::Run { db, out, scripts } => {
            let gd = GameData::open(&db)?;
            log::info!("game data {}", gd.meta("game_version").unwrap_or_default());
            std::fs::create_dir_all(&out)?;
            for name in &scripts {
                if !SCRIPTS.iter().any(|(n, _)| n == name) {
                    bail!("unknown script {name}; ported: {}", SCRIPTS.iter().map(|(n, _)| *n).collect::<Vec<_>>().join(", "));
                }
            }
            for (name, run) in SCRIPTS {
                if scripts.is_empty() || scripts.iter().any(|s| s == name) {
                    let t = std::time::Instant::now();
                    run(&gd, &out).with_context(|| format!("script {name}"))?;
                    log::info!("{name} done in {:.1}s", t.elapsed().as_secs_f64());
                }
            }
        }
        Cmd::List => SCRIPTS.iter().for_each(|(n, _)| println!("{n}")),
        Cmd::Compare { expected, actual, show } => {
            let ok = if actual.is_dir() { compare_dirs(&expected, &actual, show)? } else { compare(&expected, &actual, show, false)? };
            if !ok {
                std::process::exit(1);
            }
        }
    }
    Ok(())
}
