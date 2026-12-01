//! Port of Path of Building's export scripts (`src/Export/Scripts`).
//!
//! The scripts read game tables and write the Lua data files in `src/Data`. This crate reads
//! the same tables from the SQLite database built by `pob-db` and writes the same files, so the
//! existing Lua app can use auto-updated data while the rest of the Rust port is built.
//! Each script lives in [`scripts`] and mirrors its Lua original as closely as possible.

pub mod data;
pub mod hash;
pub mod luafmt;
pub mod lv;
pub mod scripts;
pub mod statdesc;
pub mod text;

pub use data::{GameData, Row};

/// Helpers for building small game databases in tests.
#[doc(hidden)]
pub mod testutil {
    use rusqlite::Connection;
    use std::path::PathBuf;

    /// Creates a database with the pob-db schema and the given raw files (UTF-8 text stored as
    /// UTF-16LE with a BOM, like the game's .csd files). Returns its path.
    pub fn db_with_files(name: &str, files: &[(&str, &str)]) -> PathBuf {
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("pob-export-test-{name}-{}-{n}.sqlite", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(
            "CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
             CREATE TABLE dat_tables (name TEXT PRIMARY KEY, path TEXT, rows INTEGER, row_size INTEGER, spec_size INTEGER, status TEXT);
             CREATE TABLE dat_columns (table_name TEXT, idx INTEGER, name TEXT, sql_name TEXT, type TEXT, list INTEGER, ref_to TEXT);
             CREATE TABLE files (path TEXT PRIMARY KEY, data BLOB NOT NULL);
             INSERT INTO meta VALUES ('game_version', 'test');",
        )
        .unwrap();
        for (p, text) in files {
            let mut b = vec![0xFF, 0xFE];
            for u in text.encode_utf16() {
                b.extend_from_slice(&u.to_le_bytes());
            }
            conn.execute("INSERT INTO files VALUES (?1, ?2)", rusqlite::params![p.to_ascii_lowercase(), b]).unwrap();
        }
        path
    }
}
