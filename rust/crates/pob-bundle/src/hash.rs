/// Which hash the bundle index uses for file paths.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PathHash {
    /// MurmurHash64A (seed 0x1337b33f) of the lower-cased path. Used by PoE2 and PoE1 3.21.2+.
    Murmur64A,
    /// FNV-1a 64 of the lower-cased path followed by "++". Older PoE1 builds.
    Fnv1a,
}

impl PathHash {
    pub fn hash(self, path: &str) -> u64 {
        match self {
            PathHash::Murmur64A => murmur64a_path(path),
            PathHash::Fnv1a => fnv1a64_path(path),
        }
    }
}

pub fn murmur64a_path(path: &str) -> u64 {
    murmur64a(path.to_ascii_lowercase().as_bytes(), 0x1337_b33f)
}

pub fn fnv1a64_path(path: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in path.to_ascii_lowercase().bytes().chain(*b"++") {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

pub fn murmur64a(data: &[u8], seed: u64) -> u64 {
    const M: u64 = 0xc6a4_a793_5bd1_e995;
    const R: u32 = 47;
    let mut h = seed ^ (data.len() as u64).wrapping_mul(M);
    let (chunks, rem) = data.as_chunks::<8>();
    for c in chunks {
        let mut k = u64::from_le_bytes(*c);
        k = k.wrapping_mul(M);
        k ^= k >> R;
        k = k.wrapping_mul(M);
        h ^= k;
        h = h.wrapping_mul(M);
    }
    if !rem.is_empty() {
        for (i, &b) in rem.iter().enumerate() {
            h ^= (b as u64) << (8 * i);
        }
        h = h.wrapping_mul(M);
    }
    h ^= h >> R;
    h = h.wrapping_mul(M);
    h ^= h >> R;
    h
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn murmur_empty_input_seed_zero_is_zero() {
        assert_eq!(murmur64a(b"", 0), 0);
    }
    #[test]
    fn path_hash_is_case_insensitive() {
        assert_eq!(murmur64a_path("Data/Balance/Mods.datc64"), murmur64a_path("data/balance/mods.datc64"));
        assert_eq!(fnv1a64_path("Data/X"), fnv1a64_path("data/x"));
    }
}
