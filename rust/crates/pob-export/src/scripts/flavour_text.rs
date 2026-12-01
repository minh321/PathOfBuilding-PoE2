//! Port of flavourText.lua -> FlavourText.lua
use crate::data::GameData;
use crate::lv::{save_table, Table};
use crate::text::sanitise_text;
use anyhow::Result;
use std::collections::HashMap;
use std::path::Path;

/// `id:match("^[^_]+")`
fn normalize_id(id: &str) -> Option<&str> {
    let end = id.find('_').unwrap_or(id.len());
    (end > 0).then(|| &id[..end])
}

fn clean_and_split(s: &str) -> Vec<String> {
    s.replace("\r\n", "\n")
        .split('\n')
        .map(|l| l.trim_matches(|c: char| c.is_ascii_whitespace()).to_string())
        .filter(|l| !l.is_empty())
        .collect()
}

pub fn run(gd: &GameData, out_dir: &Path) -> Result<()> {
    let forced: HashMap<&str, &str> = [
        ("FourUniqueSceptre6", "Guiding Palm"),
        ("FourUniqueSceptre6a", "Guiding Palm of the Heart"),
        ("FourUniqueSceptre6b", "Guiding Palm of the Eye"),
        ("FourUniqueSceptre6c", "Guiding Palm of the Mind"),
        ("VaalLimbReplacements", "Transcendent Limb"),
    ]
    .into();
    let origins: Vec<(String, String)> = gd
        .rows("UniqueOrigins")?
        .iter()
        .map(|o| {
            let name = o.r("Unique").map(|w| sanitise_text(w.str("Text2"))).unwrap_or_else(|| "nil".into());
            (name, o.r("Origin").map(|x| x.id().to_string()).unwrap_or_default())
        })
        .collect();
    let mut names: HashMap<String, String> = HashMap::new();
    let mut origin_of: HashMap<String, String> = HashMap::new();
    for row in gd.rows("UniqueStashLayout")? {
        let name = row.r("WordsKey").map(|w| sanitise_text(w.str("Text2"))).unwrap_or_default();
        let Some(vis) = row.r("ItemVisualIdentity") else { continue };
        let Some(id) = normalize_id(vis.id()) else { continue };
        if let Some((_, o)) = origins.iter().find(|(n, _)| *n == name) {
            origin_of.insert(id.to_string(), o.clone());
        }
        names.insert(id.to_string(), name);
    }
    let mut out = Table::new();
    for c in gd.rows("FlavourText")? {
        let Some(id) = normalize_id(c.id()) else { continue };
        let Some(name) = forced.get(id).map(|s| s.to_string()).or_else(|| names.get(id).cloned()) else { continue };
        let mut e = Table::new();
        e.set("id", c.id()).set("name", name);
        if let Some(o) = origin_of.get(id) {
            e.set("origin", o.as_str());
        }
        e.set("text", Table::list(clean_and_split(c.str("Text"))));
        out.push(e);
    }
    std::fs::write(out_dir.join("FlavourText.lua"), save_table(&out, None, false))?;
    log::info!("Flavour Texts exported.");
    Ok(())
}
