use crate::ggpk::Ggpk;
use crate::hash::murmur64a;
use anyhow::{bail, ensure, Context, Result};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Host and port of the Path of Exile 2 patch server.
pub const POE2_PATCH_SERVER: (&str, u16) = ("patch.pathofexile2.com", 13060);

/// Something that can provide files from the game's `Bundles2/` directory.
pub trait Source {
    /// Game data version. For the CDN this is the patch version (e.g. `4.4.0.3.9`); for local
    /// installs it is a hash of `_.index.bin`, which changes whenever the game is patched.
    fn version(&self) -> &str;
    fn describe(&self) -> String;
    /// Reads `Bundles2/<name>`, e.g. `_.index.bin` or `Folders/foo.bundle.bin`.
    fn read_bundle_file(&self, name: &str) -> Result<Vec<u8>>;
}

fn local_version(index: &[u8]) -> String {
    format!("local-{:016x}", murmur64a(index, 0))
}

/// Asks the patch server for the current CDN base URL (ends with `/<version>/`).
pub fn fetch_cdn_url(host: &str, port: u16) -> Result<String> {
    let addr = (host, port)
        .to_socket_addrs()?
        .next()
        .with_context(|| format!("cannot resolve {host}"))?;
    let mut s = TcpStream::connect_timeout(&addr, Duration::from_secs(10))
        .with_context(|| format!("connecting to patch server {host}:{port}"))?;
    s.set_read_timeout(Some(Duration::from_secs(10)))?;
    s.write_all(&[1, 7])?;
    let mut buf = Vec::new();
    let mut chunk = [0u8; 1024];
    loop {
        let n = s.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
        if buf.len() >= 35 {
            let chars = u16::from_be_bytes([buf[33], buf[34]]) as usize;
            if buf.len() >= 35 + chars * 2 {
                break;
            }
        }
    }
    ensure!(buf.len() >= 35 && buf[0] == 2, "unexpected patch server reply ({} bytes)", buf.len());
    let chars = u16::from_be_bytes([buf[33], buf[34]]) as usize;
    let units: Vec<u16> = buf
        .get(35..35 + chars * 2)
        .context("patch server reply truncated")?
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_le_bytes(*c))
        .collect();
    let mut url = String::from_utf16(&units)?;
    if !url.ends_with('/') {
        url.push('/');
    }
    ensure!(url.starts_with("http"), "patch server returned an odd CDN URL: {url}");
    Ok(url)
}

/// Downloads bundles from GGG's patch CDN, caching them on disk per game version.
pub struct CdnSource {
    base_url: String,
    version: String,
    cache_dir: Option<PathBuf>,
    agent: ureq::Agent,
}

impl CdnSource {
    /// Queries the PoE2 patch server for the current version.
    pub fn latest(cache_dir: Option<PathBuf>) -> Result<Self> {
        let url = fetch_cdn_url(POE2_PATCH_SERVER.0, POE2_PATCH_SERVER.1)?;
        Self::from_url(url, cache_dir)
    }

    pub fn from_url(base_url: String, cache_dir: Option<PathBuf>) -> Result<Self> {
        let version = base_url
            .trim_end_matches('/')
            .rsplit('/')
            .next()
            .filter(|v| v.starts_with(|c: char| c.is_ascii_digit()) && v.chars().all(|c| c.is_ascii_digit() || c == '.'))
            .with_context(|| format!("no game version in CDN URL {base_url}"))?
            .to_string();
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(15))
            .timeout_read(Duration::from_secs(120))
            .user_agent(concat!("pob-rust-dbupdate/", env!("CARGO_PKG_VERSION")))
            .build();
        Ok(Self { base_url, version, cache_dir, agent })
    }

    fn cache_path(&self, name: &str) -> Option<PathBuf> {
        self.cache_dir
            .as_ref()
            .map(|d| d.join(&self.version).join("Bundles2").join(name))
    }
}

impl Source for CdnSource {
    fn version(&self) -> &str {
        &self.version
    }
    fn describe(&self) -> String {
        format!("cdn {}", self.base_url)
    }
    fn read_bundle_file(&self, name: &str) -> Result<Vec<u8>> {
        if let Some(p) = self.cache_path(name) {
            if let Ok(b) = std::fs::read(&p) {
                return Ok(b);
            }
        }
        let url = format!("{}Bundles2/{}", self.base_url, name);
        let mut last_err = None;
        for attempt in 1..=4 {
            match self.agent.get(&url).call() {
                Ok(resp) => {
                    let mut buf = Vec::new();
                    resp.into_reader().read_to_end(&mut buf)?;
                    if let Some(p) = self.cache_path(name) {
                        std::fs::create_dir_all(p.parent().unwrap())?;
                        let tmp = p.with_extension("part");
                        std::fs::write(&tmp, &buf)?;
                        std::fs::rename(&tmp, &p)?;
                    }
                    return Ok(buf);
                }
                Err(e) => {
                    log::warn!("download {url} failed (attempt {attempt}/4): {e}");
                    last_err = Some(e);
                    std::thread::sleep(Duration::from_secs(attempt));
                }
            }
        }
        Err(last_err.unwrap()).with_context(|| format!("downloading {url}"))
    }
}

/// A directory containing `Bundles2/` (Steam installs keep bundles as loose files).
pub struct DirSource {
    root: PathBuf,
    version: String,
}

impl DirSource {
    pub fn open(root: impl AsRef<Path>) -> Result<Self> {
        let root = root.as_ref().to_path_buf();
        let idx = std::fs::read(root.join("Bundles2").join("_.index.bin"))
            .with_context(|| format!("{} has no Bundles2/_.index.bin", root.display()))?;
        Ok(Self { version: local_version(&idx), root })
    }
}

impl Source for DirSource {
    fn version(&self) -> &str {
        &self.version
    }
    fn describe(&self) -> String {
        format!("dir {}", self.root.display())
    }
    fn read_bundle_file(&self, name: &str) -> Result<Vec<u8>> {
        let p = self.root.join("Bundles2").join(name);
        std::fs::read(&p).with_context(|| format!("reading {}", p.display()))
    }
}

/// A standalone client's `Content.ggpk`.
pub struct GgpkSource {
    path: PathBuf,
    ggpk: Ggpk,
    /// lower-case path under Bundles2 -> (data offset, data length)
    files: HashMap<String, (u64, u64)>,
    version: String,
}

impl GgpkSource {
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref().to_path_buf();
        let ggpk = Ggpk::open(&path)?;
        let dir = ggpk
            .find_dir(&["Bundles2"])?
            .context("Content.ggpk has no Bundles2 directory")?;
        let mut files = HashMap::new();
        ggpk.walk_files(dir, "", &mut |p, off, len| {
            files.insert(p.to_ascii_lowercase(), (off, len));
        })?;
        let &(off, len) = files.get("_.index.bin").context("Content.ggpk has no Bundles2/_.index.bin")?;
        let idx = ggpk.read_at(off, len)?;
        Ok(Self { version: local_version(&idx), path, ggpk, files })
    }
}

impl Source for GgpkSource {
    fn version(&self) -> &str {
        &self.version
    }
    fn describe(&self) -> String {
        format!("ggpk {}", self.path.display())
    }
    fn read_bundle_file(&self, name: &str) -> Result<Vec<u8>> {
        match self.files.get(&name.to_ascii_lowercase()) {
            Some(&(off, len)) => self.ggpk.read_at(off, len),
            None => bail!("Bundles2/{name} not in Content.ggpk"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cdn_version_comes_from_url() {
        let s = CdnSource::from_url("https://patch-poe2.poecdn.com/0.5.5.10/".into(), None).unwrap();
        assert_eq!(s.version(), "0.5.5.10");
        assert!(CdnSource::from_url("https://x/".into(), None).is_err());
    }
    #[test]
    fn dir_source_requires_bundles2() {
        let dir = std::env::temp_dir().join("pob-bundle-test-empty");
        let _ = std::fs::create_dir_all(&dir);
        assert!(DirSource::open(&dir).is_err());
    }
}
