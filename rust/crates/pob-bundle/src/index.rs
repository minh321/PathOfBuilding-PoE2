use crate::bundle::Bundle;
use crate::hash::PathHash;
use anyhow::{bail, Context, Result};
use std::collections::HashMap;

#[derive(Clone, Debug)]
pub struct BundleInfo {
    pub name: String,
    pub uncompressed_size: u32,
}

#[derive(Clone, Copy, Debug)]
pub struct FileRecord {
    pub bundle: u32,
    pub offset: u32,
    pub size: u32,
}

/// The parsed `_.index.bin`: bundle list, file table keyed by path hash, and the decoded path list.
pub struct Index {
    bundles: Vec<BundleInfo>,
    files: HashMap<u64, FileRecord>,
    paths: Vec<String>,
    hash: PathHash,
}

struct Reader<'a> {
    b: &'a [u8],
    pos: usize,
}
impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let s = self
            .b
            .get(self.pos..self.pos + n)
            .with_context(|| format!("index truncated at {}", self.pos))?;
        self.pos += n;
        Ok(s)
    }
    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into()?))
    }
    fn u64(&mut self) -> Result<u64> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into()?))
    }
}

impl Index {
    /// `raw` is the compressed `_.index.bin` (itself a bundle).
    pub fn parse(raw: &[u8]) -> Result<Self> {
        let data = Bundle::parse(raw.to_vec())?.decompress_all()?;
        let mut r = Reader { b: &data, pos: 0 };

        let bundle_count = r.u32()? as usize;
        let mut bundles = Vec::with_capacity(bundle_count);
        for _ in 0..bundle_count {
            let len = r.u32()? as usize;
            let name = String::from_utf8_lossy(r.take(len)?).into_owned();
            let uncompressed_size = r.u32()?;
            bundles.push(BundleInfo { name, uncompressed_size });
        }

        let file_count = r.u32()? as usize;
        let mut files = HashMap::with_capacity(file_count);
        for _ in 0..file_count {
            let hash = r.u64()?;
            let bundle = r.u32()?;
            let offset = r.u32()?;
            let size = r.u32()?;
            files.insert(hash, FileRecord { bundle, offset, size });
        }

        let rep_count = r.u32()? as usize;
        let mut reps = Vec::with_capacity(rep_count);
        for _ in 0..rep_count {
            let _dir_hash = r.u64()?;
            let offset = r.u32()? as usize;
            let size = r.u32()? as usize;
            let _recursive_size = r.u32()?;
            reps.push((offset, size));
        }
        let path_data = Bundle::parse(data[r.pos..].to_vec())
            .context("path representation bundle")?
            .decompress_all()?;
        let mut paths = Vec::with_capacity(file_count);
        for (offset, size) in reps {
            let slice = path_data
                .get(offset..offset + size)
                .context("path rep out of range")?;
            decode_paths(slice, &mut paths)?;
        }

        // Work out which hash this index uses by checking decoded paths against the file table.
        let hash = [PathHash::Murmur64A, PathHash::Fnv1a]
            .into_iter()
            .find(|h| paths.iter().take(64).filter(|p| files.contains_key(&h.hash(p))).count() > 32)
            .context("could not determine path hash algorithm (unknown index format?)")?;
        log::debug!(
            "index: {} bundles, {} files, {} paths, hash {:?}",
            bundles.len(),
            files.len(),
            paths.len(),
            hash
        );
        Ok(Self { bundles, files, paths, hash })
    }

    pub fn bundles(&self) -> &[BundleInfo] {
        &self.bundles
    }
    pub fn paths(&self) -> &[String] {
        &self.paths
    }
    pub fn hash_kind(&self) -> PathHash {
        self.hash
    }
    pub fn lookup(&self, path: &str) -> Option<FileRecord> {
        self.files.get(&self.hash.hash(path)).copied()
    }
}

/// Path reps are a small prefix-compression scheme: a 0 index toggles between "base" phase
/// (building prefixes) and "output" phase (emitting full paths); index n>0 means
/// "prefix n-1 + this string".
fn decode_paths(b: &[u8], out: &mut Vec<String>) -> Result<()> {
    let mut pos = 0;
    let mut base_phase = false;
    let mut bases: Vec<String> = Vec::new();
    while pos + 4 <= b.len() {
        let idx = u32::from_le_bytes(b[pos..pos + 4].try_into()?) as usize;
        pos += 4;
        if idx == 0 {
            base_phase = !base_phase;
            if base_phase {
                bases.clear();
            }
            continue;
        }
        let end = match b[pos..].iter().position(|&c| c == 0) {
            Some(e) => pos + e,
            None => bail!("unterminated path string"),
        };
        let s = String::from_utf8_lossy(&b[pos..end]);
        pos = end + 1;
        let full = match bases.get(idx - 1) {
            Some(prefix) => format!("{prefix}{s}"),
            None => s.into_owned(),
        };
        if base_phase {
            bases.push(full);
        } else {
            out.push(full);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hash::murmur64a_path;

    fn u32le(v: u32) -> [u8; 4] {
        v.to_le_bytes()
    }

    /// Path reps: base phase defines "data/" and "metadata/", output phase emits files.
    fn path_rep(files: &[(usize, &str)]) -> Vec<u8> {
        let mut b = Vec::new();
        b.extend_from_slice(&u32le(0)); // enter base phase
        for s in ["data/", "metadata/"] {
            b.extend_from_slice(&u32le(0x7fff_ffff)); // index beyond bases: plain string
            b.extend_from_slice(s.as_bytes());
            b.push(0);
        }
        b.extend_from_slice(&u32le(0)); // output phase
        for (base, s) in files {
            b.extend_from_slice(&u32le(*base as u32 + 1));
            b.extend_from_slice(s.as_bytes());
            b.push(0);
        }
        b
    }

    #[test]
    fn decodes_prefix_compressed_paths() {
        let mut out = Vec::new();
        decode_paths(&path_rep(&[(0, "a.dat"), (1, "b.it")]), &mut out).unwrap();
        assert_eq!(out, vec!["data/a.dat", "metadata/b.it"]);
    }

    #[test]
    fn parses_index_and_detects_hash() {
        let names: Vec<String> = (0..40).map(|i| format!("f{i}.datc64")).collect();
        let files: Vec<(usize, &str)> = names.iter().map(|n| (0, n.as_str())).collect();
        let rep = path_rep(&files);
        let mut idx = Vec::new();
        idx.extend_from_slice(&u32le(1));
        idx.extend_from_slice(&u32le(7));
        idx.extend_from_slice(b"Folders");
        idx.extend_from_slice(&u32le(1234));
        idx.extend_from_slice(&u32le(names.len() as u32));
        for (i, n) in names.iter().enumerate() {
            idx.extend_from_slice(&murmur64a_path(&format!("data/{n}")).to_le_bytes());
            idx.extend_from_slice(&u32le(0));
            idx.extend_from_slice(&u32le(i as u32 * 10));
            idx.extend_from_slice(&u32le(10));
        }
        idx.extend_from_slice(&u32le(1));
        idx.extend_from_slice(&0u64.to_le_bytes());
        idx.extend_from_slice(&u32le(0));
        idx.extend_from_slice(&u32le(rep.len() as u32));
        idx.extend_from_slice(&u32le(rep.len() as u32));
        idx.extend_from_slice(&Bundle::build_uncompressed(&rep, 0x40000));
        let raw = Bundle::build_uncompressed(&idx, 0x40000);

        let index = Index::parse(&raw).unwrap();
        assert_eq!(index.hash_kind(), PathHash::Murmur64A);
        assert_eq!(index.bundles()[0].name, "Folders");
        assert_eq!(index.paths().len(), 40);
        let rec = index.lookup("Data/F3.datc64").expect("case-insensitive lookup");
        assert_eq!((rec.bundle, rec.offset, rec.size), (0, 30, 10));
        assert!(index.lookup("data/missing.datc64").is_none());
    }
}
