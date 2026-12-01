//! Keeps a local SQLite database of Path of Exile 2 game data in sync with the live game.
//!
//! [`update`] checks the game version (patch server for the CDN, index hash for local installs)
//! and the spec.lua hash against what the database was built from, and re-exports only when
//! something changed. The new database is written beside the old one and swapped in at the end,
//! so readers never see a half-written file.
//!
//! Database layout:
//! - `meta(key, value)`: game_version, source, spec_sha256, export_format, updated_at, tool_version
//! - `dat_tables(name, path, rows, row_size, spec_size, status)`: one row per exported table;
//!   `status` is `ok`, `spec_short` (unknown trailing bytes) or `spec_long` (spec has columns the
//!   game no longer has; those read as NULL). Either mismatch means spec.lua needs updating.
//! - `dat_columns(table_name, idx, name, sql_name, type, list, ref_to)`: column metadata,
//!   including which table a key column refers to.
//! - Enum columns hold the raw stored value (no `enumBase`), matching the Lua exporter.
//! - one table per dat file, named like the file (`mods`, `baseitemtypes`, ...), with
//!   `_index` (0-based row number, which is what key columns store) plus one column per spec column.
//!   Lists and intervals are JSON text.
//! - `files(path, data)`: raw bytes of other needed game files (stat descriptions, .it, .ot).

use anyhow::{Context, Result};
use pob_bundle::{CdnSource, DirSource, GameFiles, GgpkSource, Source};
use pob_dat::{ColType, Column, DatFile, Spec, Value};
use regex::RegexSet;
use rusqlite::{params, params_from_iter, Connection};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

mod pull;
pub use pull::{pull, PullResult, DATA_ASSET, MANIFEST_ASSET};

/// Bump when the database layout written by this crate changes, to force a re-export.
pub const EXPORT_FORMAT: u32 = 2;

/// spec.lua as of the commit this binary was built from; used when no repo copy is found.
pub const EMBEDDED_SPEC: &str = include_str!("../../../../src/Export/spec.lua");

/// Other game files the Lua exporter uses (see GGPKData:GetNeededFiles), matched case-insensitively.
pub const DEFAULT_RAW_FILES: &[&str] = &[
    r"^data/statdescriptions/.*\.csd$",
    r"^metadata/monsters/.*\.ot$",
    r"^metadata/characters/.*\.ot$",
    r"^metadata/items/.*\.it$",
];

#[derive(Clone, Debug)]
pub enum SourceSpec {
    /// GGG's patch CDN (latest live version).
    Cdn,
    /// A Steam install directory, a standalone install directory, or a Content.ggpk path.
    Path(PathBuf),
}

#[derive(Clone, Debug)]
pub struct Options {
    pub source: SourceSpec,
    pub db_path: PathBuf,
    /// spec.lua to use; None = look for src/Export/spec.lua above the current dir, else embedded.
    pub spec_path: Option<PathBuf>,
    /// Where CDN downloads are cached (per version; old versions are pruned after an update).
    pub cache_dir: Option<PathBuf>,
    pub force: bool,
    /// Also store stat descriptions and other raw files.
    pub raw_files: bool,
}

#[derive(Clone, Debug, Default)]
pub struct DbMeta {
    pub game_version: String,
    pub source: String,
    pub spec_sha256: String,
    pub export_format: u32,
    pub updated_at: u64,
    pub tool_version: String,
}

#[derive(Debug)]
pub enum CheckResult {
    UpToDate { version: String },
    UpdateNeeded { current: Option<String>, latest: String, reason: String },
}

#[derive(Debug, Default, serde::Serialize)]
pub struct UpdateReport {
    pub skipped_up_to_date: bool,
    pub game_version: String,
    pub tables: usize,
    pub rows: usize,
    pub raw_files: usize,
    /// (table, status) for tables whose spec does not match the game data.
    pub mismatches: Vec<(String, String)>,
    /// Spec tables not present in the game files.
    pub missing: Vec<String>,
    pub seconds: f64,
}

pub fn open_source(spec: &SourceSpec, cache_dir: Option<PathBuf>) -> Result<Box<dyn Source>> {
    Ok(match spec {
        SourceSpec::Cdn => Box::new(CdnSource::latest(cache_dir)?),
        SourceSpec::Path(p) => {
            if p.is_file() {
                Box::new(GgpkSource::open(p)?)
            } else if p.join("Bundles2").join("_.index.bin").is_file() {
                Box::new(DirSource::open(p)?)
            } else if p.join("Content.ggpk").is_file() {
                Box::new(GgpkSource::open(p.join("Content.ggpk"))?)
            } else {
                anyhow::bail!("{} is not a PoE2 install (no Bundles2/ or Content.ggpk)", p.display())
            }
        }
    })
}

/// Returns (spec text, where it came from). Line endings are normalized to LF so the spec hash
/// is the same on Windows (CRLF checkouts) and Linux.
pub fn load_spec_text(spec_path: Option<&Path>) -> Result<(String, String)> {
    let (t, from) = load_spec_text_raw(spec_path)?;
    Ok((t.replace("\r\n", "\n"), from))
}

fn load_spec_text_raw(spec_path: Option<&Path>) -> Result<(String, String)> {
    if let Some(p) = spec_path {
        let t = std::fs::read_to_string(p).with_context(|| format!("reading {}", p.display()))?;
        return Ok((t, p.display().to_string()));
    }
    let mut dir = std::env::current_dir().ok();
    while let Some(d) = dir {
        let p = d.join("src").join("Export").join("spec.lua");
        if p.is_file() {
            return Ok((std::fs::read_to_string(&p)?, p.display().to_string()));
        }
        dir = d.parent().map(Path::to_path_buf);
    }
    Ok((EMBEDDED_SPEC.to_string(), "embedded".into()))
}

fn sha256_hex(s: &str) -> String {
    hex(&Sha256::digest(s.as_bytes()))
}

pub(crate) fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn read_meta(db_path: &Path) -> Result<Option<DbMeta>> {
    if !db_path.is_file() {
        return Ok(None);
    }
    let conn = Connection::open_with_flags(db_path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let get = |k: &str| -> Option<String> {
        conn.query_row("SELECT value FROM meta WHERE key = ?1", [k], |r| r.get(0)).ok()
    };
    let Some(game_version) = get("game_version") else { return Ok(None) };
    Ok(Some(DbMeta {
        game_version,
        source: get("source").unwrap_or_default(),
        spec_sha256: get("spec_sha256").unwrap_or_default(),
        export_format: get("export_format").and_then(|v| v.parse().ok()).unwrap_or(0),
        updated_at: get("updated_at").and_then(|v| v.parse().ok()).unwrap_or(0),
        tool_version: get("tool_version").unwrap_or_default(),
    }))
}

fn needs_update(meta: Option<&DbMeta>, version: &str, spec_hash: &str) -> Option<String> {
    let Some(m) = meta else { return Some("no database yet".into()) };
    if m.game_version != version {
        return Some(format!("game updated {} -> {}", m.game_version, version));
    }
    if m.spec_sha256 != spec_hash {
        return Some("spec.lua changed".into());
    }
    if m.export_format != EXPORT_FORMAT {
        return Some("database format changed".into());
    }
    None
}

/// What a fresh export would be built from: the live game version and the spec in use.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct DataId {
    pub game_version: String,
    pub spec_sha256: String,
    pub export_format: u32,
}

impl DataId {
    /// Release tag used by the GitHub workflow, e.g. `data-0.5.5.10-6bff19e9-f1`.
    pub fn release_tag(&self) -> String {
        format!("data-{}-{}-f{}", self.game_version, &self.spec_sha256[..8], self.export_format)
    }
    pub fn of_meta(m: &DbMeta) -> Self {
        Self { game_version: m.game_version.clone(), spec_sha256: m.spec_sha256.clone(), export_format: m.export_format }
    }
}

/// Asks the source for the current game version (one patch-server round trip for the CDN).
pub fn latest(opts: &Options) -> Result<DataId> {
    let src = open_source(&opts.source, opts.cache_dir.clone())?;
    let (spec_text, _) = load_spec_text(opts.spec_path.as_deref())?;
    Ok(DataId { game_version: src.version().to_string(), spec_sha256: sha256_hex(&spec_text), export_format: EXPORT_FORMAT })
}

/// Cheap check: only asks the source for its version (one patch-server round trip for the CDN).
pub fn check(opts: &Options) -> Result<CheckResult> {
    let src = open_source(&opts.source, opts.cache_dir.clone())?;
    let (spec_text, _) = load_spec_text(opts.spec_path.as_deref())?;
    let meta = read_meta(&opts.db_path)?;
    let latest = src.version().to_string();
    Ok(match needs_update(meta.as_ref(), &latest, &sha256_hex(&spec_text)) {
        None => CheckResult::UpToDate { version: latest },
        Some(reason) => CheckResult::UpdateNeeded { current: meta.map(|m| m.game_version), latest, reason },
    })
}

/// Brings the database up to date (no-op if it already is, unless `force`).
pub fn update(opts: &Options) -> Result<UpdateReport> {
    let t0 = Instant::now();
    let (spec_text, spec_from) = load_spec_text(opts.spec_path.as_deref())?;
    let spec_hash = sha256_hex(&spec_text);
    let spec = Spec::parse_lua(&spec_text).with_context(|| format!("parsing spec.lua ({spec_from})"))?;
    log::info!("spec: {} tables from {}", spec.tables.len(), spec_from);

    let src = open_source(&opts.source, opts.cache_dir.clone())?;
    let version = src.version().to_string();
    let meta = read_meta(&opts.db_path)?;
    let reason = needs_update(meta.as_ref(), &version, &spec_hash);
    if reason.is_none() && !opts.force {
        log::info!("database is up to date (game {version})");
        return Ok(UpdateReport { skipped_up_to_date: true, game_version: version, ..Default::default() });
    }
    log::info!("updating: {}", reason.as_deref().unwrap_or("forced"));
    let source_desc = src.describe();
    let gf = GameFiles::open(src)?;
    log::info!("index loaded: {} files", gf.paths().len());

    let tmp = opts.db_path.with_extension("sqlite.new");
    let _ = std::fs::remove_file(&tmp);
    if let Some(dir) = opts.db_path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir)?;
    }
    let mut conn = Connection::open(&tmp)?;
    conn.execute_batch(
        "PRAGMA journal_mode = OFF; PRAGMA synchronous = OFF; PRAGMA page_size = 8192;
         CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
         CREATE TABLE dat_tables (name TEXT PRIMARY KEY, path TEXT NOT NULL, rows INTEGER NOT NULL,
             row_size INTEGER NOT NULL, spec_size INTEGER NOT NULL, status TEXT NOT NULL);
         CREATE TABLE dat_columns (table_name TEXT NOT NULL, idx INTEGER NOT NULL, name TEXT NOT NULL,
             sql_name TEXT NOT NULL, type TEXT NOT NULL, list INTEGER NOT NULL, ref_to TEXT NOT NULL,
             PRIMARY KEY (table_name, idx));
         CREATE TABLE files (path TEXT PRIMARY KEY, data BLOB NOT NULL);",
    )?;

    let mut report = UpdateReport { game_version: version.clone(), ..Default::default() };
    let tx = conn.transaction()?;

    // Dat tables: every spec table that exists in the game files.
    let mut dat_paths = Vec::new();
    for name in spec.tables.keys() {
        let found = [format!("data/balance/{name}.datc64"), format!("data/{name}.datc64")]
            .into_iter()
            .find(|p| gf.exists(p));
        match found {
            Some(p) => dat_paths.push(p),
            None => report.missing.push(name.clone()),
        }
    }
    gf.read_many(&dat_paths, |path, bytes| {
        let name = path.rsplit('/').next().unwrap().trim_end_matches(".datc64");
        let cols = spec.table(name).unwrap_or(&[]);
        let (rows, status) = write_table(&tx, name, path, cols, bytes.to_vec())?;
        report.tables += 1;
        report.rows += rows;
        if status != "ok" {
            report.mismatches.push((name.to_string(), status));
        }
        Ok(())
    })?;

    if opts.raw_files {
        let set = RegexSet::new(DEFAULT_RAW_FILES.iter().map(|r| format!("(?i){r}")))?;
        let wanted: Vec<String> = gf.paths().iter().filter(|p| set.is_match(p)).cloned().collect();
        log::info!("raw files: {}", wanted.len());
        let mut stmt = tx.prepare("INSERT OR REPLACE INTO files (path, data) VALUES (?1, ?2)")?;
        gf.read_many(&wanted, |path, bytes| {
            stmt.execute(params![path, bytes])?;
            report.raw_files += 1;
            Ok(())
        })?;
    }

    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
    let meta_rows = [
        ("game_version", version.clone()),
        ("source", source_desc),
        ("spec_sha256", spec_hash),
        ("spec_from", spec_from),
        ("export_format", EXPORT_FORMAT.to_string()),
        ("updated_at", now.to_string()),
        ("tool_version", env!("CARGO_PKG_VERSION").to_string()),
    ];
    for (k, v) in meta_rows {
        tx.execute("INSERT INTO meta (key, value) VALUES (?1, ?2)", params![k, v])?;
    }
    tx.commit()?;
    conn.execute_batch("PRAGMA optimize;")?;
    conn.close().map_err(|(_, e)| e)?;
    std::fs::rename(&tmp, &opts.db_path)
        .with_context(|| format!("replacing {} (is it open in another program?)", opts.db_path.display()))?;

    if let SourceSpec::Cdn = opts.source {
        if let Some(dir) = &opts.cache_dir {
            // Keep only the version just used (so a spec.lua change re-exports without downloading).
            let keep = dir.join(&version);
            for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                if e.path() != keep && e.path().is_dir() {
                    log::info!("removing old cache {}", e.path().display());
                    let _ = std::fs::remove_dir_all(e.path());
                }
            }
        }
    }
    report.seconds = t0.elapsed().as_secs_f64();
    Ok(report)
}

fn sql_type(c: &Column) -> &'static str {
    if c.list {
        return "TEXT";
    }
    match c.ty {
        ColType::Float => "REAL",
        ColType::String | ColType::Interval => "TEXT",
        _ => "INTEGER",
    }
}

fn type_name(t: ColType) -> &'static str {
    match t {
        ColType::Bool => "Bool",
        ColType::Int => "Int",
        ColType::UInt => "UInt",
        ColType::UInt16 => "UInt16",
        ColType::Float => "Float",
        ColType::String => "String",
        ColType::Interval => "Interval",
        ColType::Enum => "Enum",
        ColType::ShortKey => "ShortKey",
        ColType::Key => "Key",
    }
}

fn quote(id: &str) -> String {
    format!("\"{}\"", id.replace('"', "\"\""))
}

/// Writes one dat table. Returns (row count, status).
fn write_table(tx: &rusqlite::Transaction, name: &str, path: &str, cols: &[Column], raw: Vec<u8>) -> Result<(usize, String)> {
    let dat = DatFile::parse(raw).with_context(|| format!("parsing {path}"))?;
    let spec_size: usize = cols.iter().map(Column::size).sum();
    let status = if dat.row_count() == 0 || spec_size == dat.row_size() {
        "ok".to_string()
    } else if spec_size < dat.row_size() {
        format!("spec_short ({} of {} bytes)", spec_size, dat.row_size())
    } else {
        format!("spec_long ({} of {} bytes)", spec_size, dat.row_size())
    };

    let mut used = HashSet::new();
    used.insert("_index".to_string());
    let sql_names: Vec<String> = cols
        .iter()
        .enumerate()
        .map(|(i, c)| {
            let base = if c.name.is_empty() { format!("_c{}", i + 1) } else { c.name.clone() };
            let mut n = base.clone();
            let mut k = 2;
            while !used.insert(n.to_ascii_lowercase()) {
                n = format!("{base}_{k}");
                k += 1;
            }
            n
        })
        .collect();

    let col_defs: String = cols
        .iter()
        .zip(&sql_names)
        .map(|(c, n)| format!(", {} {}", quote(n), sql_type(c)))
        .collect();
    tx.execute_batch(&format!("CREATE TABLE {} (_index INTEGER PRIMARY KEY{col_defs});", quote(name)))?;
    {
        let mut st = tx.prepare(
            "INSERT INTO dat_columns (table_name, idx, name, sql_name, type, list, ref_to) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        )?;
        for (i, (c, n)) in cols.iter().zip(&sql_names).enumerate() {
            st.execute(params![name, i as i64 + 1, c.name, n, type_name(c.ty), c.list, c.ref_to])?;
        }
    }
    tx.execute(
        "INSERT INTO dat_tables (name, path, rows, row_size, spec_size, status) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![name, path, dat.row_count() as i64, dat.row_size() as i64, spec_size as i64, status],
    )?;

    let placeholders: String = (0..=cols.len()).map(|i| if i == 0 { "?".to_string() } else { ",?".to_string() }).collect();
    let mut ins = tx.prepare(&format!("INSERT INTO {} VALUES ({placeholders})", quote(name)))?;
    for row in 0..dat.row_count() {
        let vals = dat.read_row(row, cols, name);
        let sql_vals = std::iter::once(rusqlite::types::Value::Integer(row as i64)).chain(vals.into_iter().map(to_sql));
        ins.execute(params_from_iter(sql_vals))?;
    }
    Ok((dat.row_count(), status))
}

fn to_sql(v: Value) -> rusqlite::types::Value {
    use rusqlite::types::Value as S;
    match v {
        Value::Null => S::Null,
        Value::Bool(b) => S::Integer(b as i64),
        Value::Int(i) => S::Integer(i),
        Value::Float(f) => S::Real(f),
        Value::Str(s) => S::Text(s),
        v @ (Value::Interval(_) | Value::List(_)) => S::Text(serde_json::to_string(&v).unwrap_or_default()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pob_dat::ColType;

    fn meta(v: &str, spec: &str, fmt: u32) -> DbMeta {
        DbMeta { game_version: v.into(), spec_sha256: spec.into(), export_format: fmt, ..Default::default() }
    }

    #[test]
    fn update_decision() {
        assert!(needs_update(None, "1", "s").is_some());
        assert!(needs_update(Some(&meta("1", "s", EXPORT_FORMAT)), "1", "s").is_none());
        assert!(needs_update(Some(&meta("1", "s", EXPORT_FORMAT)), "2", "s").unwrap().contains("game updated"));
        assert!(needs_update(Some(&meta("1", "s", EXPORT_FORMAT)), "1", "t").unwrap().contains("spec"));
        assert!(needs_update(Some(&meta("1", "s", EXPORT_FORMAT - 1)), "1", "s").unwrap().contains("format"));
    }

    #[test]
    fn release_tag_format() {
        let id = DataId { game_version: "0.5.5.10".into(), spec_sha256: "4df9f94a1acc".into(), export_format: 2 };
        assert_eq!(id.release_tag(), "data-0.5.5.10-4df9f94a-f2");
    }

    #[test]
    fn spec_hash_ignores_line_endings() {
        let dir = std::env::temp_dir().join("pob-db-spec-test");
        std::fs::create_dir_all(&dir).unwrap();
        let (a, b) = (dir.join("lf.lua"), dir.join("crlf.lua"));
        std::fs::write(&a, "return {\n}\n").unwrap();
        std::fs::write(&b, "return {\r\n}\r\n").unwrap();
        let ha = sha256_hex(&load_spec_text(Some(&a)).unwrap().0);
        let hb = sha256_hex(&load_spec_text(Some(&b)).unwrap().0);
        assert_eq!(ha, hb);
    }

    #[test]
    fn embedded_spec_parses() {
        let spec = Spec::parse_lua(&EMBEDDED_SPEC.replace("\r\n", "\n")).unwrap();
        assert!(spec.table("mods").is_some());
        assert!(spec.tables.len() > 1000);
    }

    #[test]
    fn writes_tables_with_metadata_and_json_lists() {
        let mut conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE dat_tables (name TEXT, path TEXT, rows INTEGER, row_size INTEGER, spec_size INTEGER, status TEXT);
             CREATE TABLE dat_columns (table_name TEXT, idx INTEGER, name TEXT, sql_name TEXT, type TEXT, list INTEGER, ref_to TEXT);",
        )
        .unwrap();
        let c = |name: &str, ty, list| Column { name: name.into(), ty, list, ref_to: String::new(), enum_base: 0 };
        // Two columns with the same name, an unnamed column and a list.
        let cols = vec![c("Id", ColType::Int, false), c("Id", ColType::Int, false), c("", ColType::Int, false), c("L", ColType::Int, true)];
        let mut raw = 1u32.to_le_bytes().to_vec();
        for v in [1i32, 2, 3] {
            raw.extend_from_slice(&v.to_le_bytes());
        }
        raw.extend_from_slice(&2u64.to_le_bytes());
        raw.extend_from_slice(&8u64.to_le_bytes());
        raw.extend_from_slice(&[0xBB; 8]);
        raw.extend_from_slice(&4i32.to_le_bytes());
        raw.extend_from_slice(&5i32.to_le_bytes());
        let tx = conn.transaction().unwrap();
        let (rows, status) = write_table(&tx, "t", "data/balance/t.datc64", &cols, raw).unwrap();
        tx.commit().unwrap();
        assert_eq!((rows, status.as_str()), (1, "ok"));
        let r: (i64, i64, i64, i64, String) = conn
            .query_row("SELECT _index, Id, Id_2, _c3, L FROM t", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))
            .unwrap();
        assert_eq!(r, (0, 1, 2, 3, "[4,5]".into()));
        let n: i64 = conn.query_row("SELECT count(*) FROM dat_columns WHERE table_name='t'", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 4);
    }

    #[test]
    fn reports_spec_drift() {
        let mut conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE dat_tables (name TEXT, path TEXT, rows INTEGER, row_size INTEGER, spec_size INTEGER, status TEXT);
             CREATE TABLE dat_columns (table_name TEXT, idx INTEGER, name TEXT, sql_name TEXT, type TEXT, list INTEGER, ref_to TEXT);",
        )
        .unwrap();
        let one = vec![Column { name: "A".into(), ty: ColType::Int, list: false, ref_to: String::new(), enum_base: 0 }];
        let mut raw = 1u32.to_le_bytes().to_vec();
        raw.extend_from_slice(&[0u8; 8]); // 8-byte rows, spec says 4
        raw.extend_from_slice(&[0xBB; 8]);
        let tx = conn.transaction().unwrap();
        let (_, status) = write_table(&tx, "short", "p", &one, raw).unwrap();
        assert!(status.starts_with("spec_short"), "{status}");
    }
}
