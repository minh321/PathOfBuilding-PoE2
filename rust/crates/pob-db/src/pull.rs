//! Downloading a prebuilt database from a GitHub release (published by the `rust-data` workflow),
//! so the app gets new game data without every user hitting GGG's CDN.

use crate::{hex, read_meta, DataId};
use anyhow::{bail, ensure, Context, Result};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::path::Path;
use std::time::Duration;

pub const DATA_ASSET: &str = "poe2-data.sqlite.zst";
pub const MANIFEST_ASSET: &str = "manifest.json";

/// Written by the workflow next to the database asset.
#[derive(Debug, Deserialize)]
struct Manifest {
    #[serde(flatten)]
    id: DataId,
    /// sha256 of the uncompressed database.
    sqlite_sha256: String,
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    draft: bool,
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    browser_download_url: String,
}

#[derive(Debug)]
pub enum PullResult {
    UpToDate { tag: String },
    Updated { tag: String, game_version: String },
}

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(15))
        .timeout_read(Duration::from_secs(300))
        .user_agent(concat!("pob-rust-dbupdate/", env!("CARGO_PKG_VERSION")))
        .build()
}

/// Replaces `db_path` with the newest `data-*` release of `repo` (`owner/name`) if it differs
/// from what the local database was built from.
pub fn pull(repo: &str, db_path: &Path) -> Result<PullResult> {
    let agent = agent();
    let url = format!("https://api.github.com/repos/{repo}/releases?per_page=30");
    let releases: Vec<Release> = serde_json::from_reader(
        agent.get(&url).set("Accept", "application/vnd.github+json").call()
            .with_context(|| format!("listing releases of {repo}"))?
            .into_reader(),
    )?;
    let rel = releases
        .iter()
        .find(|r| !r.draft && r.tag_name.starts_with("data-") && r.assets.iter().any(|a| a.name == DATA_ASSET))
        .with_context(|| format!("{repo} has no data-* release with {DATA_ASSET}"))?;
    let asset = |name: &str| rel.assets.iter().find(|a| a.name == name).map(|a| a.browser_download_url.as_str());

    let manifest: Manifest = serde_json::from_reader(
        agent.get(asset(MANIFEST_ASSET).context("release has no manifest.json")?).call()?.into_reader(),
    )?;
    if let Some(m) = read_meta(db_path)? {
        if DataId::of_meta(&m) == manifest.id {
            return Ok(PullResult::UpToDate { tag: rel.tag_name.clone() });
        }
    }

    log::info!("downloading {} from {}", DATA_ASSET, rel.tag_name);
    let tmp = db_path.with_extension("sqlite.download");
    {
        let resp = agent.get(asset(DATA_ASSET).unwrap()).call()?;
        let mut dec = ruzstd::decoding::StreamingDecoder::new(resp.into_reader())
            .map_err(|e| anyhow::anyhow!("bad zstd stream: {e}"))?;
        let mut out = std::io::BufWriter::new(std::fs::File::create(&tmp)?);
        let mut hasher = Sha256::new();
        let mut buf = vec![0u8; 1 << 20];
        loop {
            let n = dec.read(&mut buf)?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
            out.write_all(&buf[..n])?;
        }
        out.flush()?;
        let got = hex(&hasher.finalize());
        if got != manifest.sqlite_sha256 {
            drop(out);
            let _ = std::fs::remove_file(&tmp);
            bail!("checksum mismatch for downloaded database ({got} != {})", manifest.sqlite_sha256);
        }
    }
    let meta = read_meta(&tmp)?.context("downloaded file is not a pob-db database")?;
    ensure!(DataId::of_meta(&meta) == manifest.id, "downloaded database does not match its manifest");
    std::fs::rename(&tmp, db_path)
        .with_context(|| format!("replacing {} (is it open in another program?)", db_path.display()))?;
    Ok(PullResult::Updated { tag: rel.tag_name.clone(), game_version: meta.game_version })
}
