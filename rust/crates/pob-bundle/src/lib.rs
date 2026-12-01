//! Access to Path of Exile 2 game files stored in Oodle-compressed bundles.
//!
//! Three sources are supported:
//! - [`CdnSource`]: downloads the bundle index and only the needed bundles from GGG's patch CDN
//!   (no game install required). The CDN URL, and so the game version, comes from the patch server.
//! - [`DirSource`]: a Steam (or loose-file) install, i.e. a directory containing `Bundles2/`.
//! - [`GgpkSource`]: a standalone install's `Content.ggpk`.
//!
//! [`GameFiles`] combines a source with the parsed bundle index to read files by path.

mod bundle;
mod ggpk;
mod hash;
mod index;
mod source;

pub use bundle::Bundle;
pub use ggpk::Ggpk;
pub use hash::{fnv1a64_path, murmur64a_path, PathHash};
pub use index::{FileRecord, Index};
pub use source::{fetch_cdn_url, CdnSource, DirSource, GgpkSource, Source, POE2_PATCH_SERVER};

use anyhow::{Context, Result};
use std::collections::BTreeMap;

/// A game file source plus its parsed bundle index.
pub struct GameFiles {
    source: Box<dyn Source>,
    index: Index,
}

impl GameFiles {
    pub fn open(source: Box<dyn Source>) -> Result<Self> {
        let raw = source
            .read_bundle_file("_.index.bin")
            .context("reading Bundles2/_.index.bin")?;
        let index = Index::parse(&raw).context("parsing bundle index")?;
        Ok(Self { source, index })
    }

    /// Version string of the game data (CDN patch version, or a content hash for local installs).
    pub fn version(&self) -> &str {
        self.source.version()
    }

    pub fn source_description(&self) -> String {
        self.source.describe()
    }

    pub fn index(&self) -> &Index {
        &self.index
    }

    /// All file paths in the index, as stored (lower case for current PoE2 builds).
    pub fn paths(&self) -> &[String] {
        self.index.paths()
    }

    pub fn exists(&self, path: &str) -> bool {
        self.index.lookup(path).is_some()
    }

    /// Reads one file. Prefer [`GameFiles::read_many`] for many files: it fetches each bundle once.
    pub fn read(&self, path: &str) -> Result<Vec<u8>> {
        let rec = self
            .index
            .lookup(path)
            .with_context(|| format!("file not in index: {path}"))?;
        let bundle = self.load_bundle(rec.bundle)?;
        bundle.read_range(rec.offset as usize, rec.size as usize)
    }

    /// Reads many files, grouped by bundle so each bundle is fetched and parsed once.
    /// Calls `f(path, bytes)` for every file found; paths missing from the index are returned.
    pub fn read_many<F>(&self, paths: &[String], mut f: F) -> Result<Vec<String>>
    where
        F: FnMut(&str, &[u8]) -> Result<()>,
    {
        let mut by_bundle: BTreeMap<u32, Vec<(&str, FileRecord)>> = BTreeMap::new();
        let mut missing = Vec::new();
        for p in paths {
            match self.index.lookup(p) {
                Some(rec) => by_bundle.entry(rec.bundle).or_default().push((p.as_str(), rec)),
                None => missing.push(p.clone()),
            }
        }
        let total = by_bundle.len();
        for (n, (bundle_idx, files)) in by_bundle.into_iter().enumerate() {
            let name = &self.index.bundles()[bundle_idx as usize].name;
            log::info!("bundle {}/{}: {} ({} files)", n + 1, total, name, files.len());
            let bundle = self.load_bundle(bundle_idx)?;
            for (path, rec) in files {
                let data = bundle
                    .read_range(rec.offset as usize, rec.size as usize)
                    .with_context(|| format!("extracting {path} from {name}"))?;
                f(path, &data)?;
            }
        }
        Ok(missing)
    }

    fn load_bundle(&self, idx: u32) -> Result<Bundle> {
        let info = self
            .index
            .bundles()
            .get(idx as usize)
            .with_context(|| format!("bad bundle index {idx}"))?;
        let file = format!("{}.bundle.bin", info.name);
        let raw = self
            .source
            .read_bundle_file(&file)
            .with_context(|| format!("reading bundle {file}"))?;
        Bundle::parse(raw).with_context(|| format!("parsing bundle {file}"))
    }
}
