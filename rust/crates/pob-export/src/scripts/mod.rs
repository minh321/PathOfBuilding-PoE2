//! Ports of src/Export/Scripts/*.lua. Each module has a `run` that writes its files.

pub mod buildplanner;
pub mod costs;
pub mod essence;
pub mod flavour_text;
pub mod mod_scalability;
pub mod mods;
pub mod pantheons;
pub mod statdesc_files;

use crate::data::GameData;
use anyhow::Result;
use std::path::Path;

/// A script entry point: reads game data, writes files into the output directory.
pub type ScriptFn = fn(&GameData, &Path) -> Result<()>;

/// (name, run) for every ported script, in the order "Run All" uses (statdesc first).
pub const SCRIPTS: &[(&str, ScriptFn)] = &[
    ("statdesc", statdesc_files::run),
    ("buildplanner", buildplanner::run),
    ("costs", costs::run),
    ("essence", essence::run),
    ("flavourText", flavour_text::run),
    ("modScalability", mod_scalability::run),
    ("mods", mods::run),
    ("pantheons", pantheons::run),
];
