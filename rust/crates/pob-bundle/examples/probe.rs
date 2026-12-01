//! cargo run -p pob-bundle --example probe [cache_dir]
use pob_bundle::{CdnSource, GameFiles};

fn main() -> anyhow::Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("debug")).init();
    let cache = std::env::args().nth(1).map(Into::into);
    let src = CdnSource::latest(cache)?;
    println!("source: {}", pob_bundle::Source::describe(&src));
    let gf = GameFiles::open(Box::new(src))?;
    println!("version {} | {} bundles | {} paths | hash {:?}", gf.version(), gf.index().bundles().len(), gf.paths().len(), gf.index().hash_kind());
    let dats: Vec<_> = gf.paths().iter().filter(|p| p.starts_with("data/balance/") && p.ends_with(".datc64")).collect();
    println!("{} english dat files, e.g. {:?}", dats.len(), &dats[..dats.len().min(5)]);
    let mods = gf.read("data/balance/mods.datc64")?;
    println!("mods.datc64: {} bytes, {} rows", mods.len(), u32::from_le_bytes(mods[..4].try_into()?));
    Ok(())
}
