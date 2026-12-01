use anyhow::Result;
use clap::{Args, Parser, Subcommand};
use pob_db::{CheckResult, Options, SourceSpec};
use std::path::PathBuf;
use std::time::Duration;

/// Keeps a local SQLite database of Path of Exile 2 game data up to date.
#[derive(Parser)]
#[command(version, about)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Update the database if the game (or spec.lua) changed since it was built.
    Update {
        #[command(flatten)]
        common: Common,
        /// Rebuild even if up to date.
        #[arg(long)]
        force: bool,
        /// Skip stat descriptions and other raw files.
        #[arg(long)]
        no_raw_files: bool,
        /// Also write the update report as JSON to this file.
        #[arg(long)]
        report: Option<PathBuf>,
    },
    /// Print the current game version, spec hash and release tag as JSON (no database needed).
    Latest {
        #[command(flatten)]
        common: Common,
    },
    /// Download the newest prebuilt database from a GitHub release instead of building it.
    Pull {
        /// GitHub repository publishing data-* releases.
        #[arg(long, default_value = "minh321/PathOfBuilding-PoE2")]
        repo: String,
        #[arg(long, default_value = "poe2-data.sqlite")]
        db: PathBuf,
    },
    /// Report whether an update is needed. Exit code 0 = up to date, 10 = update needed.
    Check {
        #[command(flatten)]
        common: Common,
    },
    /// Show what the database was built from.
    Status {
        #[arg(long, default_value = "poe2-data.sqlite")]
        db: PathBuf,
    },
    /// Check periodically and update when the game is patched.
    Watch {
        #[command(flatten)]
        common: Common,
        /// Minutes between checks.
        #[arg(long, default_value_t = 30)]
        interval: u64,
    },
}

#[derive(Args, Clone)]
struct Common {
    /// Database file to create or update.
    #[arg(long, default_value = "poe2-data.sqlite")]
    db: PathBuf,
    /// Read from a local install (Steam dir, standalone dir, or Content.ggpk) instead of the CDN.
    #[arg(long)]
    game: Option<PathBuf>,
    /// spec.lua to use (default: src/Export/spec.lua found above the current dir, else built-in).
    #[arg(long)]
    spec: Option<PathBuf>,
    /// Download cache for CDN bundles (default: .pob-cache next to the database).
    #[arg(long)]
    cache: Option<PathBuf>,
}

impl Common {
    fn options(&self, force: bool, raw_files: bool) -> Options {
        let cache = self.cache.clone().unwrap_or_else(|| {
            self.db.parent().map(|p| p.to_path_buf()).unwrap_or_default().join(".pob-cache")
        });
        Options {
            source: self.game.clone().map(SourceSpec::Path).unwrap_or(SourceSpec::Cdn),
            db_path: self.db.clone(),
            spec_path: self.spec.clone(),
            cache_dir: Some(cache),
            force,
            raw_files,
        }
    }
}

fn run_update(opts: &Options, report: Option<&std::path::Path>) -> Result<()> {
    let r = pob_db::update(opts)?;
    if let Some(p) = report {
        std::fs::write(p, serde_json::to_string_pretty(&r)?)?;
    }
    if r.skipped_up_to_date {
        println!("Up to date (game version {}).", r.game_version);
        return Ok(());
    }
    println!(
        "Updated {} to game version {}: {} tables, {} rows, {} raw files in {:.1}s.",
        opts.db_path.display(), r.game_version, r.tables, r.rows, r.raw_files, r.seconds
    );
    if !r.missing.is_empty() {
        println!("{} spec tables not found in the game files (probably PoE1-only or removed).", r.missing.len());
    }
    if !r.mismatches.is_empty() {
        println!("{} tables don't match spec.lua and need their layout updated:", r.mismatches.len());
        for (t, s) in &r.mismatches {
            println!("  {t}: {s}");
        }
    }
    Ok(())
}

fn main() -> Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    match Cli::parse().cmd {
        Cmd::Update { common, force, no_raw_files, report } => {
            run_update(&common.options(force, !no_raw_files), report.as_deref())?
        }
        Cmd::Latest { common } => {
            let id = pob_db::latest(&common.options(false, true))?;
            let mut v = serde_json::to_value(&id)?;
            v["tag"] = id.release_tag().into();
            println!("{}", serde_json::to_string(&v)?);
        }
        Cmd::Pull { repo, db } => match pob_db::pull(&repo, &db)? {
            pob_db::PullResult::UpToDate { tag } => println!("Up to date ({tag})."),
            pob_db::PullResult::Updated { tag, game_version } => {
                println!("Downloaded {tag}: game version {game_version} -> {}", db.display())
            }
        },
        Cmd::Check { common } => match pob_db::check(&common.options(false, true))? {
            CheckResult::UpToDate { version } => println!("Up to date (game version {version})."),
            CheckResult::UpdateNeeded { current, latest, reason } => {
                println!("Update needed: {reason} (database: {}, game: {latest})", current.as_deref().unwrap_or("none"));
                std::process::exit(10);
            }
        },
        Cmd::Status { db } => match pob_db::read_meta(&db)? {
            None => println!("{} does not exist or is not a pob-db database.", db.display()),
            Some(m) => {
                println!("game version : {}", m.game_version);
                println!("source       : {}", m.source);
                println!("spec sha256  : {}", m.spec_sha256);
                println!("updated at   : {} (unix)", m.updated_at);
                println!("built by     : pob-db {} (format {})", m.tool_version, m.export_format);
            }
        },
        Cmd::Watch { common, interval } => {
            let opts = common.options(false, true);
            loop {
                if let Err(e) = run_update(&opts, None) {
                    log::error!("update failed: {e:#}");
                }
                std::thread::sleep(Duration::from_secs(interval * 60));
            }
        }
    }
    Ok(())
}
