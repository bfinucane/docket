//! The record-table wire client (handoff 032, engine `ea1ffa5`).
//!
//! Deliberately small: blocking HTTP/1.1 over `TcpStream` (the engine sends
//! `Content-Length` and closes), `serde_json` for the DTOs, bearer auth for
//! `/v1/login`. A table is addressed only through `/v1/tables`; cubes are not
//! reachable from this client.

use crate::error::{DocketError, Result};
use crate::store::{FileInfo, RowValues, TableStore};
use crate::wire::{FieldDef, FieldRole, FieldType, IndexDef, Page, Row, TableDef, Value};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const MAX_LIMIT: usize = 1000;

#[derive(Debug, Clone)]
pub struct HttpStore {
    base: String,
    token: Arc<Mutex<Option<String>>>,
}

impl HttpStore {
    pub fn new(base: impl Into<String>) -> Self {
        Self {
            base: base.into(),
            token: Arc::new(Mutex::new(None)),
        }
    }

    pub fn with_token(self, token: impl Into<String>) -> Self {
        *self.token.lock().unwrap_or_else(|p| p.into_inner()) = Some(token.into());
        self
    }

    fn current_token(&self) -> Option<String> {
        self.token.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    pub fn base(&self) -> &str {
        &self.base
    }

    /// `POST /v1/login`; the token is held in memory only.
    pub fn login(&self, user: &str, password: &str) -> Result<()> {
        let body = serde_json::json!({ "user": user, "password": password });
        let response = http_request(
            &self.base,
            "POST",
            "/v1/login",
            None,
            Some(&body.to_string()),
        )?;
        let value = decode_response(response)?;
        let login: LoginResponse = serde_json::from_value(value).map_err(|error| {
            DocketError::new("wire", format!("Malformed login response: {}", error))
        })?;
        *self.token.lock().unwrap_or_else(|p| p.into_inner()) = Some(login.token);
        Ok(())
    }

    fn request(
        &self,
        method: &str,
        path: &str,
        body: Option<&serde_json::Value>,
    ) -> Result<serde_json::Value> {
        let body_text = body.map(|body| body.to_string());
        let token = self.current_token();
        let response = http_request(
            &self.base,
            method,
            path,
            token.as_deref(),
            body_text.as_deref(),
        )?;
        decode_response(response)
    }

    fn get(&self, path: &str) -> Result<serde_json::Value> {
        self.request("GET", path, None)
    }

    fn post(&self, path: &str, body: &serde_json::Value) -> Result<serde_json::Value> {
        self.request("POST", path, Some(body))
    }

    fn delete(&self, path: &str) -> Result<serde_json::Value> {
        self.request("DELETE", path, None)
    }
}

impl TableStore for HttpStore {
    fn login(&self, user: &str, password: &str) -> Result<()> {
        HttpStore::login(self, user, password)
    }

    fn authenticated(&self) -> bool {
        self.current_token().is_some()
    }

    fn supports_rowset_query(&self) -> bool {
        self.get("/v1/capabilities")
            .ok()
            .and_then(|value| {
                value
                    .get("supportsRowsetQuery")
                    .and_then(serde_json::Value::as_bool)
            })
            .unwrap_or(false)
    }

    fn execute_rowset(&self, request: &serde_json::Value) -> Result<serde_json::Value> {
        self.post("/v1/rowsets/execute", request)
    }

    fn fork(&self) -> Box<dyn TableStore> {
        Box::new(self.clone())
    }

    fn unsaved(&self) -> Result<bool> {
        let value = self.get("/v1/status")?;
        value
            .get("unsaved")
            .and_then(|flag| flag.as_bool())
            .ok_or_else(|| {
                DocketError::new("wire", "Malformed status response: missing 'unsaved'.")
            })
    }

    fn list_files(&self, prefix: &str) -> Result<Vec<FileInfo>> {
        let value = self.get(&format!("/v1/files?prefix={}", encode(prefix)))?;
        let response: FilesResponse = parse(value, "files")?;
        Ok(response
            .files
            .into_iter()
            .map(|file| FileInfo {
                key: file.key,
                content_type: file.content_type,
                version: file.version,
                sha256: file.sha256,
                size: file.size,
                created: file.created,
                author: file.author,
                note: file.note,
            })
            .collect())
    }

    fn put_file(&self, key: &str, content: &str, note: &str) -> Result<u64> {
        self.put_file_as(key, content, "text/plain; charset=utf-8", note)
    }

    fn put_file_as(&self, key: &str, content: &str, content_type: &str, note: &str) -> Result<u64> {
        let note = note.replace(['\r', '\n'], " ");
        let content_type = content_type.replace(['\r', '\n'], " ");
        let token = self.current_token();
        let response = http_request_typed(
            &self.base,
            "PUT",
            &format!("/v1/files/{}", encode(key)),
            token.as_deref(),
            Some(content),
            Some(content_type.as_str()),
            &[("X-Author", "docket"), ("X-Note", note.as_str())],
        )?;
        let value = decode_response(response)?;
        value
            .get("version")
            .and_then(|version| version.as_u64())
            .ok_or_else(|| {
                DocketError::new("wire", "Malformed file-save response: missing 'version'.")
            })
    }

    fn delete_file(&self, key: &str) -> Result<()> {
        let _ = self.delete(&format!("/v1/files/{}", encode(key)))?;
        Ok(())
    }

    fn read_file(&self, key: &str) -> Result<Vec<u8>> {
        let token = self.current_token();
        let response = http_request(
            &self.base,
            "GET",
            &format!("/v1/files/{}", encode(key)),
            token.as_deref(),
            None,
        )?;
        if response.status == 200 {
            return Ok(response.body.into_bytes());
        }
        Err(decode_response(response).unwrap_err())
    }

    fn list_tables(&self) -> Result<Vec<String>> {
        let value = self.get("/v1/tables")?;
        let response: TablesResponse = parse(value, "tables")?;
        Ok(response.tables)
    }

    fn describe(&self, table: &str) -> Result<TableDef> {
        let value = self.get(&format!("/v1/tables/{}", encode(table)))?;
        let response: TableResponse = parse(value, "table describe")?;
        let fields = response
            .fields
            .into_iter()
            .map(field_from_response)
            .collect::<Result<Vec<_>>>()?;
        let indexes = response
            .indexes
            .into_iter()
            .map(index_from_response)
            .collect();
        Ok(TableDef {
            table: response.table,
            key: response.key,
            fields,
            indexes,
            row_count: response.row_count,
            deleted_count: response.deleted_count,
        })
    }

    fn scan(
        &self,
        table: &str,
        order: &str,
        after: Option<&str>,
        limit: usize,
        include_deleted: bool,
    ) -> Result<Page> {
        let order = if order.is_empty() { "key" } else { order };
        let limit = limit.clamp(1, MAX_LIMIT);
        let mut path = format!(
            "/v1/tables/{}/rows?order={}&limit={}",
            encode(table),
            encode(order),
            limit
        );
        if let Some(after) = after {
            path.push_str(&format!("&after={}", encode(after)));
        }
        if include_deleted {
            path.push_str("&includeDeleted=true");
        }
        let value = self.get(&path)?;
        let response: PageResponse = parse(value, "row scan")?;
        Ok(Page {
            rows: response.rows.into_iter().map(row_from_response).collect(),
            columns: response.columns,
            next: response.next,
            truncated: response.truncated,
        })
    }

    fn seek_after(
        &self,
        table: &str,
        index: &str,
        value: &Value,
        after: Option<&str>,
    ) -> Result<Option<(Row, Option<String>)>> {
        let mut path = format!(
            "/v1/tables/{}/seek?index={}&value={}",
            encode(table),
            encode(index),
            encode(&seek_value(value))
        );
        if let Some(after) = after {
            path.push_str(&format!("&after={}", encode(after)));
        }
        let value = self.get(&path)?;
        let response: SeekResponse = parse(value, "seek")?;
        let SeekResponse { key, values, next } = response;
        match (key, values) {
            (Some(key), Some(values)) => Ok(Some((
                Row {
                    key,
                    deleted: false,
                    values: values
                        .into_iter()
                        .map(|(name, value)| (name, value_from_json(&value)))
                        .collect(),
                },
                next,
            ))),
            (Some(key), None) => Ok(Some((
                Row {
                    key,
                    deleted: false,
                    values: BTreeMap::new(),
                },
                next,
            ))),
            _ => Ok(None),
        }
    }

    fn append(&mut self, table: &str, values: &RowValues) -> Result<String> {
        let body = serde_json::json!({
            "mode": "append",
            "values": values_to_json(values),
        });
        let value = self.post(&format!("/v1/tables/{}/rows", encode(table)), &body)?;
        let response: AppendResponse = parse(value, "append")?;
        Ok(response.key)
    }

    fn merge(&mut self, table: &str, key: &str, values: &RowValues) -> Result<()> {
        let body = serde_json::json!({
            "mode": "merge",
            "values": values_to_json(values),
        });
        let value = self.post(
            &format!("/v1/tables/{}/rows/{}", encode(table), encode(key)),
            &body,
        )?;
        let _: WriteResponse = parse(value, "row write")?;
        Ok(())
    }

    fn delete_row(&mut self, table: &str, key: &str) -> Result<()> {
        let _ = self.delete(&format!(
            "/v1/tables/{}/rows/{}",
            encode(table),
            encode(key)
        ))?;
        Ok(())
    }

    fn recall_row(&mut self, table: &str, key: &str) -> Result<()> {
        let _ = self.post(
            &format!("/v1/tables/{}/rows/{}/recall", encode(table), encode(key)),
            &serde_json::json!({}),
        )?;
        Ok(())
    }

    fn create_index(&mut self, table: &str, name: &str, field: &str) -> Result<()> {
        let body = serde_json::json!({ "name": name, "field": field });
        let _ = self.post(&format!("/v1/tables/{}/indexes", encode(table)), &body)?;
        Ok(())
    }

    fn drop_index(&mut self, table: &str, name: &str) -> Result<()> {
        let _ = self.delete(&format!(
            "/v1/tables/{}/indexes/{}",
            encode(table),
            encode(name)
        ))?;
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Wire DTOs (the engine's `ea1ffa5` shapes)
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct FilesResponse {
    files: Vec<FileResponse>,
}

#[derive(Deserialize)]
struct FileResponse {
    key: String,
    #[serde(rename = "contentType")]
    content_type: String,
    version: u64,
    sha256: String,
    size: u64,
    created: String,
    #[serde(default)]
    author: Option<String>,
    #[serde(default)]
    note: Option<String>,
}

#[derive(Deserialize)]
struct TablesResponse {
    #[serde(default)]
    tables: Vec<String>,
}

#[derive(Deserialize)]
struct TableResponse {
    table: String,
    key: String,
    #[serde(rename = "rowCount", default)]
    row_count: u64,
    #[serde(rename = "deletedCount", default)]
    deleted_count: u64,
    #[serde(default)]
    fields: Vec<FieldResponse>,
    #[serde(default)]
    indexes: Vec<IndexResponse>,
}

#[derive(Deserialize)]
struct FieldResponse {
    name: String,
    #[serde(rename = "type")]
    data_type: String,
    #[serde(default)]
    length: u32,
    #[serde(default)]
    decimals: u32,
    role: String,
}

#[derive(Deserialize)]
struct IndexResponse {
    name: String,
    field: String,
    #[serde(default)]
    unique: bool,
    #[serde(default)]
    descending: bool,
}

#[derive(Deserialize)]
struct RowResponse {
    key: String,
    #[serde(default)]
    deleted: bool,
    #[serde(default)]
    values: BTreeMap<String, serde_json::Value>,
}

#[derive(Deserialize)]
struct PageResponse {
    #[serde(default)]
    rows: Vec<RowResponse>,
    #[serde(default)]
    columns: Vec<String>,
    #[serde(default)]
    next: Option<String>,
    #[serde(default)]
    truncated: bool,
}

#[derive(Deserialize)]
struct SeekResponse {
    #[serde(default)]
    key: Option<String>,
    #[serde(default)]
    values: Option<BTreeMap<String, serde_json::Value>>,
    #[serde(default)]
    next: Option<String>,
}

#[derive(Deserialize)]
struct AppendResponse {
    key: String,
}

#[derive(Deserialize)]
#[allow(dead_code)]
struct WriteResponse {
    key: String,
    written: usize,
}

#[derive(Deserialize)]
struct LoginResponse {
    token: String,
}

fn field_from_response(field: FieldResponse) -> Result<FieldDef> {
    let letter = field.data_type.chars().next().unwrap_or('C');
    let field_type = FieldType::from_dbase_letter(letter).ok_or_else(|| {
        DocketError::new(
            "wire",
            format!(
                "Unknown field type '{}' for '{}'.",
                field.data_type, field.name
            ),
        )
    })?;
    let role = FieldRole::from_label(&field.role).ok_or_else(|| {
        DocketError::new(
            "wire",
            format!("Unknown field role '{}' for '{}'.", field.role, field.name),
        )
    })?;
    Ok(FieldDef {
        name: field.name,
        field_type,
        length: field.length,
        decimals: field.decimals,
        role,
    })
}

fn index_from_response(index: IndexResponse) -> IndexDef {
    IndexDef {
        name: index.name,
        field: index.field,
        unique: index.unique,
        descending: index.descending,
    }
}

fn row_from_response(row: RowResponse) -> Row {
    Row {
        key: row.key,
        deleted: row.deleted,
        values: row
            .values
            .into_iter()
            .map(|(name, value)| (name, value_from_json(&value)))
            .collect(),
    }
}

fn value_from_json(value: &serde_json::Value) -> Value {
    match value {
        serde_json::Value::String(text) => Value::Char(text.clone()),
        serde_json::Value::Number(number) => Value::Num(number.as_f64().unwrap_or(0.0)),
        serde_json::Value::Bool(flag) => Value::Logical(*flag),
        serde_json::Value::Null => Value::Blank,
        other => Value::Char(other.to_string()),
    }
}

fn value_to_json(value: &Value) -> serde_json::Value {
    match value {
        Value::Char(text) | Value::Date(text) => serde_json::Value::String(text.clone()),
        Value::Num(number) => serde_json::json!(number),
        Value::Logical(flag) => serde_json::Value::Bool(*flag),
        Value::Blank => serde_json::Value::Null,
    }
}

fn values_to_json(values: &RowValues) -> serde_json::Map<String, serde_json::Value> {
    let mut out = serde_json::Map::new();
    for (name, value) in values {
        if matches!(value, Value::Blank) {
            continue;
        }
        out.insert(name.clone(), value_to_json(value));
    }
    out
}

fn seek_value(value: &Value) -> String {
    match value {
        Value::Logical(flag) => {
            if *flag {
                "true".to_string()
            } else {
                "false".to_string()
            }
        }
        other => other.text(),
    }
}

fn parse<T: for<'de> Deserialize<'de>>(value: serde_json::Value, what: &str) -> Result<T> {
    serde_json::from_value(value).map_err(|error| {
        DocketError::new("wire", format!("Malformed {} response: {}", what, error))
    })
}

// ---------------------------------------------------------------------------
// HTTP/1.1 over TcpStream
// ---------------------------------------------------------------------------

struct HttpResponse {
    status: u16,
    body: String,
}

fn decode_response(response: HttpResponse) -> Result<serde_json::Value> {
    let value: serde_json::Value = serde_json::from_str(&response.body).map_err(|error| {
        DocketError::new(
            "wire",
            format!(
                "Engine returned non-JSON (HTTP {}): {}",
                response.status, error
            ),
        )
    })?;
    if response.status != 200 {
        let code = value
            .get("code")
            .and_then(|code| code.as_str())
            .unwrap_or("wire");
        let message = value
            .get("error")
            .and_then(|message| message.as_str())
            .unwrap_or("Engine error");
        return Err(DocketError::new(static_code(code), message.to_string()));
    }
    Ok(value)
}

fn static_code(code: &str) -> &'static str {
    match code {
        "invalid_argument" => "invalid_argument",
        "unknown_table" => "unknown_table",
        "unknown_row" => "unknown_row",
        "duplicate_key" => "duplicate_key",
        "forbidden" => "forbidden",
        "unauthorized" => "unauthorized",
        "not_found" => "not_found",
        "unknown_key" => "not_found",
        "quota" => "invalid_argument",
        "corrupt_manifest" => "wire",
        _ => "wire",
    }
}

fn parse_base(base: &str) -> Result<(String, u16)> {
    let trimmed = base.trim_end_matches('/');
    let without_scheme = trimmed.strip_prefix("http://").ok_or_else(|| {
        DocketError::new(
            "invalid_argument",
            format!("Only http:// is supported in M1: {}", base),
        )
    })?;
    if without_scheme.is_empty() || without_scheme.contains('/') {
        return Err(DocketError::new(
            "invalid_argument",
            format!("Engine URL must be http://host[:port]: {}", base),
        ));
    }
    let (host, port) = match without_scheme.rsplit_once(':') {
        Some((host, port)) => (
            host.to_string(),
            port.parse::<u16>().map_err(|_| {
                DocketError::new(
                    "invalid_argument",
                    format!("Invalid engine port in '{}'.", base),
                )
            })?,
        ),
        None => (without_scheme.to_string(), 80),
    };
    if host.is_empty() {
        return Err(DocketError::new(
            "invalid_argument",
            format!("Engine URL has no host: {}", base),
        ));
    }
    Ok((host, port))
}

fn http_request(
    base: &str,
    method: &str,
    path: &str,
    token: Option<&str>,
    body: Option<&str>,
) -> Result<HttpResponse> {
    http_request_typed(
        base,
        method,
        path,
        token,
        body,
        body.map(|_| "application/json"),
        &[],
    )
}

fn http_request_typed(
    base: &str,
    method: &str,
    path: &str,
    token: Option<&str>,
    body: Option<&str>,
    content_type: Option<&str>,
    extra_headers: &[(&str, &str)],
) -> Result<HttpResponse> {
    let (host, port) = parse_base(base)?;
    let mut stream = TcpStream::connect((host.as_str(), port)).map_err(|error| {
        DocketError::new("wire", format!("Cannot connect to {}: {}", base, error))
    })?;
    stream
        .set_read_timeout(Some(Duration::from_secs(15)))
        .map_err(|error| DocketError::new("wire", error.to_string()))?;
    stream
        .set_write_timeout(Some(Duration::from_secs(15)))
        .map_err(|error| DocketError::new("wire", error.to_string()))?;

    let mut request = format!(
        "{} {} HTTP/1.1\r\nHost: {}:{}\r\nAccept: application/json\r\nConnection: close\r\n",
        method, path, host, port
    );
    if let Some(body) = body {
        let content_type = content_type.unwrap_or("application/json");
        request.push_str(&format!(
            "Content-Type: {}\r\nContent-Length: {}\r\n",
            content_type,
            body.len()
        ));
    }
    for (name, value) in extra_headers {
        request.push_str(&format!("{}: {}\r\n", name, value));
    }
    if let Some(token) = token {
        request.push_str(&format!("Authorization: Bearer {}\r\n", token));
    }
    request.push_str("\r\n");

    stream
        .write_all(request.as_bytes())
        .map_err(|error| DocketError::new("wire", error.to_string()))?;
    if let Some(body) = body {
        stream
            .write_all(body.as_bytes())
            .map_err(|error| DocketError::new("wire", error.to_string()))?;
    }
    stream
        .flush()
        .map_err(|error| DocketError::new("wire", error.to_string()))?;

    let mut bytes = Vec::new();
    stream
        .read_to_end(&mut bytes)
        .map_err(|error| DocketError::new("wire", error.to_string()))?;
    let text = String::from_utf8_lossy(&bytes).into_owned();
    let (head, body) = text
        .split_once("\r\n\r\n")
        .ok_or_else(|| DocketError::new("wire", "Malformed HTTP response from engine."))?;
    let status = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|status| status.parse::<u16>().ok())
        .ok_or_else(|| DocketError::new("wire", "Malformed HTTP status line."))?;
    Ok(HttpResponse {
        status,
        body: body.to_string(),
    })
}

fn encode(text: &str) -> String {
    let mut out = String::new();
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{:02X}", byte)),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::thread;

    fn one_shot_server(
        status: &'static str,
        body: &'static str,
    ) -> (String, thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let handle = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            // Read the complete request (headers + Content-Length body) before
            // replying; a single read can split headers/body under load.
            let mut request = Vec::new();
            let mut chunk = [0u8; 4096];
            loop {
                let read = stream.read(&mut chunk).expect("read");
                if read == 0 {
                    break;
                }
                request.extend_from_slice(&chunk[..read]);
                if let Some(head_end) = request.windows(4).position(|window| window == b"\r\n\r\n")
                {
                    let head = String::from_utf8_lossy(&request[..head_end]);
                    let content_length = head
                        .lines()
                        .find_map(|line| {
                            let (name, value) = line.split_once(':')?;
                            if name.eq_ignore_ascii_case("content-length") {
                                value.trim().parse::<usize>().ok()
                            } else {
                                None
                            }
                        })
                        .unwrap_or(0);
                    if request.len() >= head_end + 4 + content_length {
                        break;
                    }
                }
            }
            let response = format!(
                "HTTP/1.1 {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                status,
                body.len(),
                body
            );
            stream.write_all(response.as_bytes()).expect("write");
        });
        (format!("http://127.0.0.1:{}", port), handle)
    }

    #[test]
    fn list_tables_over_http() {
        let (url, server) = one_shot_server("200 OK", r#"{"tables":["CUSTOMERS","ORDERS"]}"#);
        let store = HttpStore::new(url);
        assert_eq!(
            store.list_tables().expect("tables"),
            vec!["CUSTOMERS".to_string(), "ORDERS".to_string()]
        );
        server.join().expect("server");
    }

    #[test]
    fn list_files_parses_the_engine_shape() {
        let (url, server) = one_shot_server(
            "200 OK",
            r#"{"files":[{"key":"scripts/a.dkt","contentType":"text/plain","version":2,"sha256":"abc","size":12,"created":"2026-12-13T00:00:00Z","author":"admin","note":"test"}]}"#,
        );
        let store = HttpStore::new(url);
        let files = store.list_files("scripts/").expect("files");
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].key, "scripts/a.dkt");
        assert_eq!(files[0].version, 2);
        assert_eq!(files[0].author.as_deref(), Some("admin"));
        server.join().expect("server");
    }

    #[test]
    fn put_file_returns_the_new_version() {
        let (url, server) = one_shot_server(
            "200 OK",
            r#"{"key":"scripts/a.dkt","version":3,"sha256":"abc","size":4,"created":"2026-12-14T00:00:00Z","author":"docket"}"#,
        );
        let store = HttpStore::new(url).with_token("t");
        assert_eq!(
            store
                .put_file("scripts/a.dkt", "? 1\n", "editor")
                .expect("put"),
            3
        );
        server.join().expect("server");
    }

    #[test]
    fn read_file_returns_raw_body() {
        let (url, server) = one_shot_server("200 OK", "USE CUSTOMERS\n? NAME\n");
        let store = HttpStore::new(url);
        let bytes = store.read_file("scripts/a.dkt").expect("read");
        assert_eq!(
            String::from_utf8(bytes).expect("utf8"),
            "USE CUSTOMERS\n? NAME\n"
        );
        server.join().expect("server");
    }

    #[test]
    fn typed_error_is_mapped() {
        let (url, server) = one_shot_server(
            "404 Not Found",
            r#"{"error":"Record table 'NOPE' not found.","code":"unknown_table"}"#,
        );
        let store = HttpStore::new(url);
        let error = store.describe("NOPE").expect_err("missing table");
        assert_eq!(error.code, "unknown_table");
        assert!(error.message.contains("NOPE"));
        server.join().expect("server");
    }

    #[test]
    fn describe_parses_the_engine_shape() {
        let json = serde_json::json!({
            "table": "CUSTOMERS",
            "key": "ROWID",
            "rowCount": 3,
            "deletedCount": 0,
            "fields": [
                {"name":"ROWID","type":"C","length":10,"role":"key"},
                {"name":"BALANCE","type":"N","length":10,"decimals":2,"role":"measure"}
            ],
            "indexes": [
                {"name":"CUSTOMERS_ID","field":"ROWID","unique":true},
                {"name":"CUSTOMERS_CITY","field":"CITY"}
            ]
        });
        let response: TableResponse = parse(json, "describe").expect("parse");
        let fields: Vec<FieldDef> = response
            .fields
            .into_iter()
            .map(field_from_response)
            .collect::<Result<_>>()
            .expect("fields");
        assert_eq!(fields[1].decimals, 2);
        assert_eq!(fields[1].role, FieldRole::Measure);
        assert_eq!(response.indexes.len(), 2);
        assert!(response.indexes[0].unique);
    }

    #[test]
    fn seek_null_is_no_row() {
        let json = serde_json::json!({"key": null, "next": null});
        let response: SeekResponse = parse(json, "seek").expect("parse");
        assert!(response.key.is_none());
    }

    #[test]
    fn http_base_is_parsed() {
        assert_eq!(
            parse_base("http://127.0.0.1:8090").expect("base"),
            ("127.0.0.1".to_string(), 8090)
        );
        assert_eq!(
            parse_base("http://localhost").expect("base"),
            ("localhost".to_string(), 80)
        );
        assert!(parse_base("https://example.test").is_err());
    }
}
