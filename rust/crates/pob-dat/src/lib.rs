//! Reading Path of Exile `.datc64` tables with the column layouts from Path of Building's
//! `src/Export/spec.lua`.

pub mod lua;
mod dat;
mod spec;

pub use dat::{DatFile, Value};
pub use spec::{ColType, Column, Spec};
