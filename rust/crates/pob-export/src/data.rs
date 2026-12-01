//! In-memory access to game tables from the pob-db database, with the same semantics the Lua
//! export scripts get from `dat("Name")`: rows with named columns, and key columns that resolve
//! to rows of the referenced table (or nothing, if the reference is null or the table is absent).

use anyhow::{bail, Context, Result};
use pob_dat::Value;
use rusqlite::Connection;
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;

pub struct ColMeta {
    pub name: String,
    pub ty: String,
    pub list: bool,
    pub ref_to: String,
}

pub struct Table {
    pub name: String,
    pub cols: Vec<ColMeta>,
    by_name: HashMap<String, usize>,
    pub rows: Vec<Vec<Value>>,
    lookup: RefCell<HashMap<String, Rc<HashMap<String, usize>>>>,
}

impl Table {
    pub fn col(&self, name: &str) -> Option<usize> {
        self.by_name.get(name).copied()
    }
}

pub struct GameData {
    conn: Connection,
    tables: RefCell<HashMap<String, Option<Rc<Table>>>>,
    files: RefCell<HashMap<String, Option<Rc<String>>>>,
}

fn json_to_value(j: &serde_json::Value, ty: &str) -> Value {
    use serde_json::Value as J;
    match j {
        J::Null => Value::Null,
        J::Bool(b) => Value::Bool(*b),
        J::Number(n) if ty == "Float" => Value::Float(n.as_f64().unwrap_or(0.0)),
        J::Number(n) => n.as_i64().map(Value::Int).unwrap_or_else(|| Value::Float(n.as_f64().unwrap_or(0.0))),
        J::String(s) => Value::Str(s.clone()),
        J::Array(a) if ty == "Interval" && a.len() == 2 && a.iter().all(|x| x.is_i64()) => {
            Value::Interval([a[0].as_i64().unwrap() as i32, a[1].as_i64().unwrap() as i32])
        }
        J::Array(a) => Value::List(a.iter().map(|x| json_to_value(x, ty)).collect()),
        J::Object(_) => Value::Null,
    }
}

impl GameData {
    pub fn open(path: &Path) -> Result<Self> {
        let conn = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .with_context(|| format!("opening {}", path.display()))?;
        Ok(Self { conn, tables: Default::default(), files: Default::default() })
    }

    pub fn meta(&self, key: &str) -> Option<String> {
        self.conn.query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| r.get(0)).ok()
    }

    /// The table, loaded on first use; None if the database doesn't have it.
    pub fn table(&self, name: &str) -> Option<Rc<Table>> {
        let key = name.to_ascii_lowercase();
        if let Some(t) = self.tables.borrow().get(&key) {
            return t.clone();
        }
        let t = self.load_table(&key).unwrap_or_else(|e| {
            log::debug!("table {key}: {e:#}");
            None
        });
        self.tables.borrow_mut().insert(key, t.clone());
        t
    }

    fn load_table(&self, name: &str) -> Result<Option<Rc<Table>>> {
        let exists: bool = self
            .conn
            .query_row("SELECT count(*) FROM dat_tables WHERE name = ?1", [name], |r| r.get::<_, i64>(0))?
            > 0;
        if !exists {
            return Ok(None);
        }
        let mut st = self.conn.prepare("SELECT name, sql_name, type, list, ref_to FROM dat_columns WHERE table_name = ?1 ORDER BY idx")?;
        let metas: Vec<(ColMeta, String)> = st
            .query_map([name], |r| {
                Ok((ColMeta { name: r.get(0)?, ty: r.get(2)?, list: r.get(3)?, ref_to: r.get(4)? }, r.get::<_, String>(1)?))
            })?
            .collect::<rusqlite::Result<_>>()?;
        let select: Vec<String> = metas.iter().map(|(_, s)| format!("\"{}\"", s.replace('"', "\"\""))).collect();
        let sql = if select.is_empty() {
            format!("SELECT _index FROM \"{name}\" ORDER BY _index")
        } else {
            format!("SELECT {} FROM \"{name}\" ORDER BY _index", select.join(", "))
        };
        let mut st = self.conn.prepare(&sql)?;
        let ncols = metas.len();
        let mut rows = Vec::new();
        let mut q = st.query([])?;
        while let Some(r) = q.next()? {
            let mut row = Vec::with_capacity(ncols);
            for (i, (m, _)) in metas.iter().enumerate() {
                use rusqlite::types::ValueRef as V;
                let v = match r.get_ref(i)? {
                    V::Null => Value::Null,
                    V::Integer(n) if m.ty == "Bool" && !m.list => Value::Bool(n != 0),
                    V::Integer(n) => Value::Int(n),
                    V::Real(f) => Value::Float(f),
                    V::Text(t) => {
                        let s = std::str::from_utf8(t)?;
                        if m.list || m.ty == "Interval" {
                            json_to_value(&serde_json::from_str(s)?, &m.ty)
                        } else {
                            Value::Str(s.to_string())
                        }
                    }
                    V::Blob(_) => bail!("unexpected blob in {name}"),
                };
                row.push(v);
            }
            rows.push(row);
        }
        let mut by_name = HashMap::new();
        for (i, (m, _)) in metas.iter().enumerate() {
            if !m.name.is_empty() {
                by_name.insert(m.name.clone(), i);
            }
        }
        Ok(Some(Rc::new(Table {
            name: name.to_string(),
            cols: metas.into_iter().map(|(m, _)| m).collect(),
            by_name,
            rows,
            lookup: Default::default(),
        })))
    }

    /// All rows of a table (like `dat(name):Rows()`). Errors if the table is not in the database.
    pub fn rows(&self, name: &str) -> Result<Vec<Row<'_>>> {
        let t = self.table(name).with_context(|| format!("table {name} is not in the database"))?;
        Ok((0..t.rows.len()).map(|idx| Row { gd: self, t: t.clone(), idx }).collect())
    }

    pub fn row(&self, table: &str, idx: usize) -> Option<Row<'_>> {
        let t = self.table(table)?;
        (idx < t.rows.len()).then_some(Row { gd: self, t, idx })
    }

    /// First row whose string column `col` equals `value` (like `dat(t):GetRow(col, value)`).
    pub fn find(&self, table: &str, col: &str, value: &str) -> Option<Row<'_>> {
        let t = self.table(table)?;
        let ci = t.col(col)?;
        let map = {
            let mut cache = t.lookup.borrow_mut();
            cache
                .entry(col.to_string())
                .or_insert_with(|| {
                    let mut m = HashMap::new();
                    for (i, r) in t.rows.iter().enumerate() {
                        if let Value::Str(s) = &r[ci] {
                            m.entry(s.clone()).or_insert(i);
                        }
                    }
                    Rc::new(m)
                })
                .clone()
        };
        map.get(value).map(|&idx| Row { gd: self, t: t.clone(), idx })
    }

    /// Rows whose column equals `pred` (like `dat(t):GetRowList(col, value)`).
    pub fn rows_where(&self, table: &str, col: &str, pred: impl Fn(&Value) -> bool) -> Vec<Row<'_>> {
        let Some(t) = self.table(table) else { return Vec::new() };
        let Some(ci) = t.col(col) else { return Vec::new() };
        (0..t.rows.len()).filter(|&i| pred(&t.rows[i][ci])).map(|idx| Row { gd: self, t: t.clone(), idx }).collect()
    }

    /// Paths in the raw `files` table matching a SQL LIKE pattern (paths are lower case).
    pub fn file_paths(&self, like: &str) -> Vec<String> {
        let Ok(mut st) = self.conn.prepare("SELECT path FROM files WHERE path LIKE ?1 ORDER BY path") else { return Vec::new() };
        st.query_map([like], |r| r.get(0)).map(|it| it.flatten().collect()).unwrap_or_default()
    }

    pub fn file_bytes(&self, path: &str) -> Option<Vec<u8>> {
        self.conn
            .query_row("SELECT data FROM files WHERE path = ?1", [path.to_ascii_lowercase()], |r| r.get(0))
            .ok()
    }

    /// A UTF-16LE game file (stat descriptions etc.) decoded like the Lua `convertUTF16to8`.
    pub fn file_text(&self, path: &str) -> Option<Rc<String>> {
        let key = path.to_ascii_lowercase();
        if let Some(f) = self.files.borrow().get(&key) {
            return f.clone();
        }
        let f = self.file_bytes(&key).map(|b| Rc::new(crate::text::utf16_to_utf8(&b)));
        self.files.borrow_mut().insert(key, f.clone());
        f
    }
}

/// A row of a game table.
#[derive(Clone)]
pub struct Row<'a> {
    pub gd: &'a GameData,
    pub t: Rc<Table>,
    pub idx: usize,
}

static NULL: Value = Value::Null;

impl<'a> Row<'a> {
    pub fn index(&self) -> usize {
        self.idx
    }

    /// Cell by column name. Panics on an unknown column, as the Lua scripts error.
    pub fn val(&self, col: &str) -> &Value {
        match self.t.col(col) {
            Some(i) => &self.t.rows[self.idx][i],
            None => panic!("Unknown key {col} for {}.datc64", self.t.name),
        }
    }

    pub fn val_at(&self, i: usize) -> &Value {
        self.t.rows[self.idx].get(i).unwrap_or(&NULL)
    }

    pub fn has(&self, col: &str) -> bool {
        self.t.col(col).is_some()
    }

    pub fn str(&self, col: &str) -> &str {
        match self.val(col) {
            Value::Str(s) => s,
            _ => "",
        }
    }

    pub fn id(&self) -> &str {
        self.str("Id")
    }

    pub fn int(&self, col: &str) -> Option<i64> {
        match self.val(col) {
            Value::Int(i) => Some(*i),
            Value::Float(f) => Some(*f as i64),
            Value::Bool(b) => Some(*b as i64),
            _ => None,
        }
    }

    pub fn num(&self, col: &str) -> Option<f64> {
        match self.val(col) {
            Value::Int(i) => Some(*i as f64),
            Value::Float(f) => Some(*f),
            _ => None,
        }
    }

    pub fn bool(&self, col: &str) -> bool {
        matches!(self.val(col), Value::Bool(true))
    }

    pub fn interval(&self, col: &str) -> Option<[i32; 2]> {
        match self.val(col) {
            Value::Interval(iv) => Some(*iv),
            _ => None,
        }
    }

    pub fn list(&self, col: &str) -> &[Value] {
        match self.val(col) {
            Value::List(l) => l,
            _ => &[],
        }
    }

    pub fn ints(&self, col: &str) -> Vec<i64> {
        self.list(col)
            .iter()
            .filter_map(|v| match v {
                Value::Int(i) => Some(*i),
                Value::Float(f) => Some(*f as i64),
                _ => None,
            })
            .collect()
    }

    fn resolve(&self, ci: usize, v: &Value) -> Option<Row<'a>> {
        let Value::Int(i) = v else { return None };
        let m = &self.t.cols[ci];
        if m.ty == "Enum" && !m.ref_to.eq_ignore_ascii_case(&self.t.name) {
            return None;
        }
        self.gd.row(&m.ref_to, *i as usize)
    }

    /// Follows a key column to the referenced row.
    pub fn r(&self, col: &str) -> Option<Row<'a>> {
        let ci = self.t.col(col).unwrap_or_else(|| panic!("Unknown key {col} for {}.datc64", self.t.name));
        self.resolve(ci, &self.t.rows[self.idx][ci])
    }

    /// Follows a list-of-keys column. Null or dangling entries are skipped, matching how
    /// `ipairs` stops at the first nil in Lua only approximately; see [`Row::rs_lua`].
    pub fn rs(&self, col: &str) -> Vec<Row<'a>> {
        self.rs_lua(col)
    }

    /// Like Lua's `ipairs` over a key list: stops at the first null reference.
    pub fn rs_lua(&self, col: &str) -> Vec<Row<'a>> {
        let ci = self.t.col(col).unwrap_or_else(|| panic!("Unknown key {col} for {}.datc64", self.t.name));
        let mut out = Vec::new();
        if let Value::List(l) = &self.t.rows[self.idx][ci] {
            for v in l {
                match self.resolve(ci, v) {
                    Some(r) => out.push(r),
                    None => break,
                }
            }
        }
        out
    }
}
