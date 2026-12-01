//! Hashes used by PoB for trade stat ids (`HashStats` in src/Modules/Common.lua).

pub const GGG_STAT_HASH32_SEED: u32 = 0xC58F_1A7B;
pub const GGG_TRADE_SEED: u32 = 0x0231_2233;

/// MurmurHash2 (32-bit), as implemented in Common.lua.
pub fn murmur2(key: &[u8], seed: u32) -> u32 {
    const M: u32 = 0x5bd1_e995;
    let mut h = seed ^ key.len() as u32;
    let (chunks, tail) = key.as_chunks::<4>();
    for c in chunks {
        let mut k = u32::from_le_bytes(*c);
        k = k.wrapping_mul(M);
        k ^= k >> 24;
        k = k.wrapping_mul(M);
        h = h.wrapping_mul(M);
        h ^= k;
    }
    if !tail.is_empty() {
        let mut b = [0u8; 4];
        b[..tail.len()].copy_from_slice(tail);
        h ^= u32::from_le_bytes(b);
        h = h.wrapping_mul(M);
    }
    h ^= h >> 13;
    h = h.wrapping_mul(M);
    h ^= h >> 15;
    h
}

/// `HashStats(stats, extraStat)`: trade hash of a group of stat ids.
pub fn hash_stats(stats: &[String], extra: Option<&str>) -> u32 {
    let mut bytes = Vec::new();
    for s in stats.iter().map(String::as_str).chain(extra) {
        bytes.extend_from_slice(&murmur2(s.as_bytes(), GGG_STAT_HASH32_SEED).to_le_bytes());
    }
    murmur2(&bytes, GGG_TRADE_SEED)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn strength_trade_hash_matches_pob_data() {
        // src/Data/ModItem.lua: Strength1 tradeHashes = { [4080418644] = ... } for "additional_strength"
        assert_eq!(hash_stats(&["additional_strength".into()], None), 4080418644);
    }
}
