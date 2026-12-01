use anyhow::{bail, ensure, Context, Result};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::Mutex;

/// Minimal reader for the `Content.ggpk` container: a tree of PDIR (directory) and FILE records.
pub struct Ggpk {
    file: Mutex<File>,
    /// 4 = UTF-32 names (current clients), otherwise UTF-16.
    version: u32,
    root: u64,
}

pub struct Entry {
    pub name: String,
    pub offset: u64,
    pub is_dir: bool,
}

impl Ggpk {
    pub fn open(path: &Path) -> Result<Self> {
        let mut f = File::open(path).with_context(|| format!("opening {}", path.display()))?;
        let mut h = [0u8; 28];
        f.read_exact(&mut h)?;
        ensure!(&h[4..8] == b"GGPK", "{} is not a GGPK file", path.display());
        let version = u32::from_le_bytes(h[8..12].try_into()?);
        let a = u64::from_le_bytes(h[12..20].try_into()?);
        let b = u64::from_le_bytes(h[20..28].try_into()?);
        let me = Self { file: Mutex::new(f), version, root: 0 };
        let root = if me.tag_at(a)? == *b"PDIR" { a } else { b };
        ensure!(me.tag_at(root)? == *b"PDIR", "GGPK root directory not found");
        Ok(Self { root, ..me })
    }

    pub fn read_at(&self, offset: u64, len: u64) -> Result<Vec<u8>> {
        let mut f = self.file.lock().unwrap();
        f.seek(SeekFrom::Start(offset))?;
        let mut buf = vec![0u8; len as usize];
        f.read_exact(&mut buf)?;
        Ok(buf)
    }

    fn tag_at(&self, offset: u64) -> Result<[u8; 4]> {
        Ok(self.read_at(offset + 4, 4)?.try_into().unwrap())
    }

    fn char_size(&self) -> usize {
        if self.version == 4 { 4 } else { 2 }
    }

    fn decode_name(&self, b: &[u8]) -> String {
        let s: String = if self.char_size() == 4 {
            b.as_chunks::<4>()
                .0
                .iter()
                .filter_map(|c| char::from_u32(u32::from_le_bytes(*c)))
                .collect()
        } else {
            let u: Vec<u16> = b.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect();
            String::from_utf16_lossy(&u)
        };
        s.trim_end_matches('\0').to_string()
    }

    /// Returns (record length, tag, name, header size) of the record at `offset`.
    fn record_header(&self, offset: u64) -> Result<(u64, [u8; 4], String, u64, u32)> {
        let h = self.read_at(offset, 16)?;
        let len = u32::from_le_bytes(h[0..4].try_into()?) as u64;
        let tag: [u8; 4] = h[4..8].try_into()?;
        let name_len = u32::from_le_bytes(h[8..12].try_into()?) as u64;
        let cs = self.char_size() as u64;
        let (fixed, entry_count) = match &tag {
            b"PDIR" => (16 + 32, u32::from_le_bytes(h[12..16].try_into()?)),
            b"FILE" => (12 + 32, 0),
            _ => bail!("unexpected GGPK record {:?} at {offset}", String::from_utf8_lossy(&tag)),
        };
        let name = self.decode_name(&self.read_at(offset + fixed, name_len * cs)?);
        Ok((len, tag, name, fixed + name_len * cs, entry_count))
    }

    pub fn list_dir(&self, offset: u64) -> Result<Vec<Entry>> {
        let (_, tag, _, hdr, count) = self.record_header(offset)?;
        ensure!(&tag == b"PDIR", "not a directory at {offset}");
        let raw = self.read_at(offset + hdr, count as u64 * 12)?;
        let mut out = Vec::with_capacity(count as usize);
        for e in raw.as_chunks::<12>().0 {
            let child = u64::from_le_bytes(e[4..12].try_into()?);
            let (_, tag, name, _, _) = self.record_header(child)?;
            out.push(Entry { name, offset: child, is_dir: &tag == b"PDIR" });
        }
        Ok(out)
    }

    /// Finds a directory by path components (case-insensitive) from the root.
    pub fn find_dir(&self, parts: &[&str]) -> Result<Option<u64>> {
        let mut cur = self.root;
        for part in parts {
            match self
                .list_dir(cur)?
                .into_iter()
                .find(|e| e.is_dir && e.name.eq_ignore_ascii_case(part))
            {
                Some(e) => cur = e.offset,
                None => return Ok(None),
            }
        }
        Ok(Some(cur))
    }

    /// Calls `f(relative_path, data_offset, data_len)` for every file under directory `dir`.
    pub fn walk_files(&self, dir: u64, prefix: &str, f: &mut dyn FnMut(&str, u64, u64)) -> Result<()> {
        for e in self.list_dir(dir)? {
            let path = if prefix.is_empty() { e.name.clone() } else { format!("{prefix}/{}", e.name) };
            if e.is_dir {
                self.walk_files(e.offset, &path, f)?;
            } else {
                let (len, _, _, hdr, _) = self.record_header(e.offset)?;
                f(&path, e.offset + hdr, len - hdr);
            }
        }
        Ok(())
    }
}
