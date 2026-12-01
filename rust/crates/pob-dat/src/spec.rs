use crate::lua::{self, LuaValue};
use anyhow::{bail, Context, Result};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColType {
    Bool,
    Int,
    UInt,
    UInt16,
    Float,
    String,
    Interval,
    /// Enum value, or a row index when it refers to its own table.
    Enum,
    /// 8-byte row reference.
    ShortKey,
    /// 16-byte foreign row reference (row index + unused u64).
    Key,
}

impl ColType {
    pub fn size(self) -> usize {
        match self {
            ColType::Bool => 1,
            ColType::UInt16 => 2,
            ColType::Int | ColType::UInt | ColType::Float | ColType::Enum => 4,
            ColType::String | ColType::Interval | ColType::ShortKey => 8,
            ColType::Key => 16,
        }
    }
    fn from_name(s: &str) -> Result<Self> {
        Ok(match s {
            "Bool" => Self::Bool,
            "Int" => Self::Int,
            "UInt" => Self::UInt,
            "UInt16" => Self::UInt16,
            "Float" => Self::Float,
            "String" => Self::String,
            "Interval" => Self::Interval,
            "Enum" => Self::Enum,
            "ShortKey" => Self::ShortKey,
            "Key" => Self::Key,
            _ => bail!("unknown column type {s:?}"),
        })
    }
}

#[derive(Clone, Debug)]
pub struct Column {
    /// Empty for columns PoB has not named yet.
    pub name: String,
    pub ty: ColType,
    pub list: bool,
    /// Referenced table name (as written in spec.lua), empty if none.
    pub ref_to: String,
    pub enum_base: i64,
}

impl Column {
    pub fn size(&self) -> usize {
        if self.list { 16 } else { self.ty.size() }
    }
}

/// All table layouts from spec.lua, keyed by lower-case table name.
#[derive(Clone, Debug, Default)]
pub struct Spec {
    pub tables: BTreeMap<String, Vec<Column>>,
}

impl Spec {
    pub fn parse_lua(src: &str) -> Result<Self> {
        let LuaValue::Table(root) = lua::parse(src)? else {
            bail!("spec.lua does not return a table");
        };
        let mut tables = BTreeMap::new();
        for (name, v) in &root.fields {
            let LuaValue::Table(cols) = v else { continue };
            let mut out = Vec::with_capacity(cols.array.len());
            for (i, c) in cols.array.iter().enumerate() {
                let LuaValue::Table(c) = c else {
                    bail!("{name} column {} is not a table", i + 1);
                };
                out.push(Column {
                    name: c.get_str("name").unwrap_or("").to_string(),
                    ty: ColType::from_name(c.get_str("type").unwrap_or(""))
                        .with_context(|| format!("{name} column {}", i + 1))?,
                    list: c.get_bool("list").unwrap_or(false),
                    ref_to: c.get_str("refTo").unwrap_or("").to_string(),
                    enum_base: c.get_num("enumBase").unwrap_or(0.0) as i64,
                });
            }
            tables.insert(name.to_ascii_lowercase(), out);
        }
        Ok(Self { tables })
    }

    pub fn table(&self, name: &str) -> Option<&[Column]> {
        self.tables.get(&name.to_ascii_lowercase()).map(Vec::as_slice)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_tables_and_sizes() {
        let s = Spec::parse_lua(r#"return {
            Mods={ [1]={ list=false, name="Id", refTo="", type="String", width=150 },
                   [2]={ list=true, name="Tags", refTo="Tags", type="Key", width=100 },
                   [3]={ enumBase=1, list=false, name="", refTo="X", type="Enum", width=50 } },
            empty={ },
        }"#).unwrap();
        let m = s.table("MODS").unwrap();
        assert_eq!(m.len(), 3);
        assert_eq!((m[0].size(), m[1].size(), m[2].size()), (8, 16, 4));
        assert_eq!(m[1].ref_to, "Tags");
        assert_eq!(m[2].enum_base, 1);
        assert!(s.table("empty").unwrap().is_empty());
        assert!(s.table("nope").is_none());
    }
    #[test]
    fn rejects_unknown_types() {
        assert!(Spec::parse_lua(r#"return { t={ [1]={ name="x", type="Quux" } } }"#).is_err());
    }
}
