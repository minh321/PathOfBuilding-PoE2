//! Ports of src/Export/Scripts/*.lua. Each module has a `run` that writes its files.

pub mod mods;

use crate::data::GameData;
use anyhow::Result;
use std::path::Path;

/// A script entry point: reads game data, writes files into the output directory.
pub type ScriptFn = fn(&GameData, &Path) -> Result<()>;

/// (name, run) for every ported script, in the order "Run All" uses.
pub const SCRIPTS: &[(&str, ScriptFn)] = &[("mods", mods::run)];
