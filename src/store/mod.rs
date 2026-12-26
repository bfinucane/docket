//! Storage seam.
//!
//! The language/session layer talks only to `TableStore`. `MockStore` serves the
//! M0/M1 tests; `HttpStore` is the placeholder for handoff 032's `/v1/tables`
//! wire and will be filled in at M1.

use crate::error::Result;
use crate::wire::{Page, Row, TableDef, Value};
use std::collections::BTreeMap;

pub mod http;
pub mod mock;

pub use http::HttpStore;
pub use mock::MockStore;

pub type RowValues = BTreeMap<String, Value>;

/// One metadata file as Patricia lists it. Docket reads these; it does not own
/// or manage the store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileInfo {
    pub key: String,
    pub content_type: String,
    pub version: u64,
    pub sha256: String,
    pub size: u64,
    pub created: String,
    pub author: Option<String>,
    pub note: Option<String>,
}

pub trait TableStore: Send {
    fn list_tables(&self) -> Result<Vec<String>>;
    fn describe(&self, table: &str) -> Result<TableDef>;
    fn scan(
        &self,
        table: &str,
        order: &str,
        after: Option<&str>,
        limit: usize,
        include_deleted: bool,
    ) -> Result<Page>;
    /// First match for `value` on `index`. `CONTINUE` uses [`TableStore::seek_after`]
    /// with the `next` token from the previous match.
    fn seek(&self, table: &str, index: &str, value: &Value) -> Result<Option<Row>> {
        Ok(self
            .seek_after(table, index, value, None)?
            .map(|(row, _)| row))
    }

    /// Seek and carry the engine's opaque `next` token for the remaining matches.
    fn seek_after(
        &self,
        table: &str,
        index: &str,
        value: &Value,
        after: Option<&str>,
    ) -> Result<Option<(Row, Option<String>)>>;
    fn append(&mut self, table: &str, values: &RowValues) -> Result<String>;
    fn merge(&mut self, table: &str, key: &str, values: &RowValues) -> Result<()>;
    fn delete_row(&mut self, table: &str, key: &str) -> Result<()>;
    fn recall_row(&mut self, table: &str, key: &str) -> Result<()>;
    fn create_index(&mut self, table: &str, name: &str, field: &str) -> Result<()>;
    fn drop_index(&mut self, table: &str, name: &str) -> Result<()>;

    /// Engine-wide "writes exist in memory but have not been saved". The mock
    /// has no persistence, so it is always false.
    fn unsaved(&self) -> Result<bool> {
        Ok(false)
    }

    /// Authenticate this store against the engine (web UI login). The mock is
    /// always authenticated.
    fn login(&self, _user: &str, _password: &str) -> Result<()> {
        Err(crate::error::DocketError::unsupported("login"))
    }

    fn authenticated(&self) -> bool {
        true
    }

    /// Optional server rowset query (`POST /v1/rowsets/execute`). Clients MUST
    /// gate on the engine's `supportsRowsetQuery` capability and never probe.
    fn supports_rowset_query(&self) -> bool {
        false
    }

    fn execute_rowset(&self, _request: &serde_json::Value) -> Result<serde_json::Value> {
        Err(crate::error::DocketError::unsupported("rowset query"))
    }

    /// A second store handle for a fresh per-call session. HTTP stores share
    /// the engine token; the mock clones its in-memory tables.
    fn fork(&self) -> Box<dyn TableStore>;

    /// Read-only metadata files (`/v1/files`). The mock has none.
    fn list_files(&self, _prefix: &str) -> Result<Vec<FileInfo>> {
        Ok(Vec::new())
    }

    fn read_file(&self, _key: &str) -> Result<Vec<u8>> {
        Err(crate::error::DocketError::unsupported("metadata files"))
    }

    /// Save a script as a new version in Patricia's metadata store.
    fn put_file(&self, _key: &str, _content: &str, _note: &str) -> Result<u64> {
        Err(crate::error::DocketError::unsupported(
            "metadata file writes",
        ))
    }

    /// Save with an explicit content type (rename preserves the original type).
    fn put_file_as(
        &self,
        key: &str,
        content: &str,
        _content_type: &str,
        note: &str,
    ) -> Result<u64> {
        self.put_file(key, content, note)
    }

    fn delete_file(&self, _key: &str) -> Result<()> {
        Err(crate::error::DocketError::unsupported(
            "metadata file delete",
        ))
    }

    /// Copy the bytes to a new key, then delete the old key. If the delete
    /// fails, remove the copy so the rename leaves no duplicate.
    fn rename_file(&self, old_key: &str, new_key: &str) -> Result<()> {
        if old_key == new_key {
            return Ok(());
        }
        let files = self.list_files("")?;
        let source = files
            .iter()
            .find(|file| file.key == old_key)
            .cloned()
            .ok_or_else(|| {
                crate::error::DocketError::new(
                    "not_found",
                    format!("Metadata file '{}' not found.", old_key),
                )
            })?;
        if files.iter().any(|file| file.key == new_key) {
            return Err(crate::error::DocketError::new(
                "invalid_argument",
                format!("Metadata file '{}' already exists.", new_key),
            ));
        }
        let bytes = self.read_file(old_key)?;
        let content = String::from_utf8(bytes).map_err(|_| {
            crate::error::DocketError::new(
                "invalid_argument",
                "Only UTF-8 files can be renamed from the editor.",
            )
        })?;
        self.put_file_as(
            new_key,
            &content,
            &source.content_type,
            &format!("renamed from {}", old_key),
        )?;
        if let Err(error) = self.delete_file(old_key) {
            let _ = self.delete_file(new_key);
            return Err(error);
        }
        Ok(())
    }
}
