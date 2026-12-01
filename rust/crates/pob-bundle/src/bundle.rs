use anyhow::{bail, ensure, Context, Result};

/// A parsed (still compressed) bundle. Blocks are decompressed on demand, so reading a
/// small file from a large bundle only decodes the blocks that cover it.
pub struct Bundle {
    raw: Vec<u8>,
    uncompressed_size: usize,
    granularity: usize,
    /// (start offset in raw, compressed size) per block
    blocks: Vec<(usize, usize)>,
}

fn u32_at(b: &[u8], o: usize) -> Result<u32> {
    let s = b.get(o..o + 4).context("unexpected end of bundle header")?;
    Ok(u32::from_le_bytes(s.try_into()?))
}
fn u64_at(b: &[u8], o: usize) -> Result<u64> {
    let s = b.get(o..o + 8).context("unexpected end of bundle header")?;
    Ok(u64::from_le_bytes(s.try_into()?))
}

impl Bundle {
    /// Header layout (little endian):
    /// u32 uncompressed_size, u32 total_payload_size, u32 head_payload_size,
    /// u32 first_file_encode, u32 unk, u64 uncompressed_size2, u64 total_payload_size2,
    /// u32 block_count, u32 granularity, u32 unk[4], u32 block_sizes[block_count], blocks...
    pub fn parse(raw: Vec<u8>) -> Result<Self> {
        let uncompressed_size = u64_at(&raw, 20)? as usize;
        let block_count = u32_at(&raw, 36)? as usize;
        let granularity = u32_at(&raw, 40)? as usize;
        ensure!(granularity > 0, "bundle has zero block granularity");
        ensure!(
            block_count == uncompressed_size.div_ceil(granularity),
            "bundle block count {block_count} does not match size {uncompressed_size}"
        );
        let mut pos = 60 + block_count * 4;
        let mut blocks = Vec::with_capacity(block_count);
        for i in 0..block_count {
            let sz = u32_at(&raw, 60 + i * 4)? as usize;
            blocks.push((pos, sz));
            pos += sz;
        }
        ensure!(pos <= raw.len(), "bundle truncated: need {pos} bytes, have {}", raw.len());
        Ok(Self { raw, uncompressed_size, granularity, blocks })
    }

    pub fn uncompressed_size(&self) -> usize {
        self.uncompressed_size
    }

    fn decode_block(&self, i: usize, out: &mut Vec<u8>) -> Result<()> {
        let (start, len) = self.blocks[i];
        let want = self.granularity.min(self.uncompressed_size - i * self.granularity);
        let base = out.len();
        out.resize(base + want, 0);
        let n = oozextract::Extractor::new()
            .read_from_slice(&self.raw[start..start + len], &mut out[base..])
            .map_err(|e| anyhow::anyhow!("oodle decompression of block {i} failed: {e:?}"))?;
        if n != want {
            bail!("block {i} decompressed to {n} bytes, expected {want}");
        }
        Ok(())
    }

    /// Builds a bundle from raw data using Oodle "uncompressed" blocks. For tests.
    #[cfg(test)]
    pub(crate) fn build_uncompressed(data: &[u8], granularity: usize) -> Vec<u8> {
        let blocks: Vec<&[u8]> = data.chunks(granularity).collect();
        let mut out = Vec::new();
        let payload: usize = blocks.iter().map(|b| b.len() + 2).sum();
        for v in [data.len() as u32, payload as u32, (12 + blocks.len() * 4) as u32, 8, 1] {
            out.extend_from_slice(&v.to_le_bytes());
        }
        out.extend_from_slice(&(data.len() as u64).to_le_bytes());
        out.extend_from_slice(&(payload as u64).to_le_bytes());
        out.extend_from_slice(&(blocks.len() as u32).to_le_bytes());
        out.extend_from_slice(&(granularity as u32).to_le_bytes());
        out.extend_from_slice(&[0u8; 16]);
        for b in &blocks {
            out.extend_from_slice(&((b.len() + 2) as u32).to_le_bytes());
        }
        for b in &blocks {
            out.extend_from_slice(&[0x4C, 0x06]);
            out.extend_from_slice(b);
        }
        out
    }

    /// Decompresses the whole bundle.
    pub fn decompress_all(&self) -> Result<Vec<u8>> {
        self.read_range(0, self.uncompressed_size)
    }

    /// Decompresses only the blocks needed for `[offset, offset + len)`.
    pub fn read_range(&self, offset: usize, len: usize) -> Result<Vec<u8>> {
        ensure!(
            offset + len <= self.uncompressed_size,
            "range {offset}+{len} beyond bundle size {}",
            self.uncompressed_size
        );
        if len == 0 {
            return Ok(Vec::new());
        }
        let first = offset / self.granularity;
        let last = (offset + len - 1) / self.granularity;
        let mut buf = Vec::with_capacity((last - first + 1) * self.granularity);
        for i in first..=last {
            self.decode_block(i, &mut buf)?;
        }
        let skip = offset - first * self.granularity;
        buf.drain(..skip);
        buf.truncate(len);
        Ok(buf)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const G: usize = 0x40000;

    fn sample(n: usize) -> Vec<u8> {
        (0..n).map(|i| (i * 31 % 251) as u8).collect()
    }

    #[test]
    fn decompresses_whole_bundle() {
        let data = sample(2 * G);
        let b = Bundle::parse(Bundle::build_uncompressed(&data, G)).unwrap();
        assert_eq!(b.uncompressed_size(), data.len());
        assert_eq!(b.decompress_all().unwrap(), data);
    }

    #[test]
    fn reads_ranges_inside_and_across_blocks() {
        let data = sample(3 * G);
        let b = Bundle::parse(Bundle::build_uncompressed(&data, G)).unwrap();
        for (off, len) in [(0, 10), (G - 5, 10), (G, G), (G / 2, 2 * G), (3 * G - 1, 1), (123, 0)] {
            assert_eq!(b.read_range(off, len).unwrap(), &data[off..off + len], "range {off}+{len}");
        }
    }

    #[test]
    fn rejects_out_of_range_reads() {
        let b = Bundle::parse(Bundle::build_uncompressed(&sample(G), G)).unwrap();
        assert!(b.read_range(G - 1, 2).is_err());
    }

    #[test]
    fn rejects_truncated_bundles() {
        let mut raw = Bundle::build_uncompressed(&sample(G), G);
        raw.truncate(raw.len() - 100);
        assert!(Bundle::parse(raw).is_err());
        assert!(Bundle::parse(vec![0u8; 10]).is_err());
    }
}
