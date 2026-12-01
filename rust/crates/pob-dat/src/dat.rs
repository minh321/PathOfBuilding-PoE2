use crate::spec::{ColType, Column};
use anyhow::{ensure, Result};
use serde::Serialize;

const MAGIC: [u8; 8] = [0xBB; 8];
const NULL_KEY64: u64 = 0xFEFE_FEFE_FEFE_FEFE;
const NULL_KEY32: u32 = 0xFEFE_FEFE;
/// Guard against garbage list counts when a spec is out of date.
const MAX_LIST: u64 = 100_000;

/// A decoded cell value.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(untagged)]
pub enum Value {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    /// Two ints (min, max).
    Interval([i32; 2]),
    List(Vec<Value>),
}

/// One `.datc64` file: a row count, fixed-width rows, then a variable data section that
/// starts with eight 0xBB bytes. Strings and lists point into the variable section.
pub struct DatFile {
    raw: Vec<u8>,
    row_count: usize,
    row_size: usize,
    /// Offset of the variable data section (the magic bytes).
    var_offset: usize,
}

impl DatFile {
    pub fn parse(raw: Vec<u8>) -> Result<Self> {
        ensure!(raw.len() >= 4, "dat file too small");
        let row_count = u32::from_le_bytes(raw[..4].try_into()?) as usize;
        let var_offset = raw[4..]
            .windows(8)
            .position(|w| w == MAGIC)
            .map(|p| p + 4)
            .unwrap_or(raw.len());
        let fixed = var_offset - 4;
        let row_size = fixed.checked_div(row_count).unwrap_or(0);
        ensure!(
            row_count == 0 || fixed % row_count == 0,
            "row data ({fixed} bytes) is not a multiple of row count {row_count}"
        );
        Ok(Self { raw, row_count, row_size, var_offset })
    }

    pub fn row_count(&self) -> usize {
        self.row_count
    }
    pub fn row_size(&self) -> usize {
        self.row_size
    }

    /// Decodes a row. Columns that don't fit in the actual row width (spec out of date) are Null.
    pub fn read_row(&self, row: usize, cols: &[Column], self_name: &str) -> Vec<Value> {
        let base = 4 + row * self.row_size;
        let mut off = 0;
        cols.iter()
            .map(|c| {
                let size = c.size();
                let v = if off + size <= self.row_size {
                    self.read_cell(base + off, c, self_name)
                } else {
                    Value::Null
                };
                off += size;
                v
            })
            .collect()
    }

    fn u16_at(&self, o: usize) -> Option<u16> {
        self.raw.get(o..o + 2).map(|s| u16::from_le_bytes([s[0], s[1]]))
    }
    fn u32_at(&self, o: usize) -> Option<u32> {
        self.raw.get(o..o + 4).map(|s| u32::from_le_bytes(s.try_into().unwrap()))
    }
    fn u64_at(&self, o: usize) -> Option<u64> {
        self.raw.get(o..o + 8).map(|s| u64::from_le_bytes(s.try_into().unwrap()))
    }

    fn read_cell(&self, o: usize, c: &Column, self_name: &str) -> Value {
        if !c.list {
            return self.read_value(o, c, self_name);
        }
        let (Some(count), Some(rel)) = (self.u64_at(o), self.u64_at(o + 8)) else {
            return Value::Null;
        };
        let size = c.ty.size();
        let start = self.var_offset as u64 + rel;
        if count > MAX_LIST || start + count * size as u64 > self.raw.len() as u64 {
            return Value::Null;
        }
        Value::List(
            (0..count as usize)
                .map(|i| self.read_value(start as usize + i * size, c, self_name))
                .collect(),
        )
    }

    fn read_value(&self, o: usize, c: &Column, self_name: &str) -> Value {
        let v = match c.ty {
            ColType::Bool => self.raw.get(o).map(|&b| Value::Bool(b == 1)),
            ColType::Int => self.u32_at(o).map(|v| Value::Int(v as i32 as i64)),
            ColType::UInt => self.u32_at(o).map(|v| Value::Int(v as i64)),
            ColType::UInt16 => self.u16_at(o).map(|v| Value::Int(v as i64)),
            ColType::Float => self.u32_at(o).map(|v| Value::Float(f32::from_bits(v) as f64)),
            ColType::Interval => self
                .u32_at(o)
                .zip(self.u32_at(o + 4))
                .map(|(a, b)| Value::Interval([a as i32, b as i32])),
            ColType::String => self.u64_at(o).map(|rel| self.read_string(self.var_offset as u64 + rel)),
            ColType::Enum => self.u32_at(o).map(|v| {
                if v == NULL_KEY32 {
                    Value::Null
                } else if c.ref_to.eq_ignore_ascii_case(self_name) {
                    Value::Int(v as i64)
                } else {
                    Value::Int(v as i64 + c.enum_base)
                }
            }),
            ColType::ShortKey | ColType::Key => self.u64_at(o).map(|v| {
                if v == NULL_KEY64 {
                    Value::Null
                } else {
                    Value::Int(v as i64)
                }
            }),
        };
        v.unwrap_or(Value::Null)
    }

    /// UTF-16LE, terminated by a 0x0000 code unit.
    fn read_string(&self, start: u64) -> Value {
        let Some(bytes) = self.raw.get(start as usize..) else {
            return Value::Null;
        };
        let units: Vec<u16> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .take_while(|&u| u != 0)
            .collect();
        Value::Str(String::from_utf16_lossy(&units))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn col(ty: ColType, list: bool) -> Column {
        Column { name: String::new(), ty, list, ref_to: String::new(), enum_base: 0 }
    }

    #[test]
    fn reads_rows_strings_lists_and_null_keys() {
        // 2 rows of: Int, String, Key, list<Int>  => 4 + 8 + 16 + 16 = 44 bytes
        let mut raw = Vec::new();
        raw.extend_from_slice(&2u32.to_le_bytes());
        let var_start = 8; // after magic
        // var section: "hi\0" utf16 at rel 8, then ints [7, 9] at rel 14
        for (i, key) in [(5i32, 3u64), (-1, NULL_KEY64)] {
            raw.extend_from_slice(&i.to_le_bytes());
            raw.extend_from_slice(&(var_start as u64).to_le_bytes());
            raw.extend_from_slice(&key.to_le_bytes());
            raw.extend_from_slice(&0u64.to_le_bytes());
            raw.extend_from_slice(&2u64.to_le_bytes());
            raw.extend_from_slice(&14u64.to_le_bytes());
        }
        raw.extend_from_slice(&MAGIC);
        for u in [b'h' as u16, b'i' as u16, 0] {
            raw.extend_from_slice(&u.to_le_bytes());
        }
        raw.extend_from_slice(&7i32.to_le_bytes());
        raw.extend_from_slice(&9i32.to_le_bytes());

        let d = DatFile::parse(raw).unwrap();
        assert_eq!((d.row_count(), d.row_size()), (2, 44));
        let cols = [col(ColType::Int, false), col(ColType::String, false), col(ColType::Key, false), col(ColType::Int, true)];
        let r0 = d.read_row(0, &cols, "t");
        assert_eq!(r0, vec![Value::Int(5), Value::Str("hi".into()), Value::Int(3), Value::List(vec![Value::Int(7), Value::Int(9)])]);
        let r1 = d.read_row(1, &cols, "t");
        assert_eq!(r1[0], Value::Int(-1));
        assert_eq!(r1[2], Value::Null);
    }
}
