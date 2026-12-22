//! Docket — a dBASE III/IV-style CLI for Patricia's record-table wire.
//!
//! M0 scaffold: crate layout, the `TableStore` seam (`HttpStore` stub + `MockStore`),
//! the session/area model, a fixed-width presenter, and a dot-command REPL.
//! dBASE commands land in M1; the live wire lands with handoff 032.

pub mod browse;
pub mod error;
pub mod gateway;
pub mod lang;
pub mod present;
pub mod repl;
pub mod screen;
pub mod session;
pub mod store;
pub mod web;
pub mod wire;

pub use error::{DocketError, Result};
pub use wire::{FieldDef, FieldRole, FieldType, IndexDef, Page, Row, TableDef, Value};
