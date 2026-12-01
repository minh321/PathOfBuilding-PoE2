//! Port of Path of Building's export scripts (`src/Export/Scripts`).
//!
//! The scripts read game tables and write the Lua data files in `src/Data`. This crate reads
//! the same tables from the SQLite database built by `pob-db` and writes the same files, so the
//! existing Lua app can use auto-updated data while the rest of the Rust port is built.
//! Each script lives in [`scripts`] and mirrors its Lua original as closely as possible.

pub mod data;
pub mod hash;
pub mod luafmt;
pub mod scripts;
pub mod statdesc;
pub mod text;

pub use data::{GameData, Row};
