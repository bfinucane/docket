//! Interactive HTTP gateway for Docket's record tables.
//!
//! It reuses the engine client (`TableStore`) and exposes a small JSON/CSV API,
//! a writable terminal, and prompt handoff for `ACCEPT`/`INPUT`. The engine
//! credentials stay in this process. Bind to 127.0.0.1 by default.

use crate::error::{DocketError, Result};
use crate::lang::exec;
use crate::repl::{run_script, Shell};
use crate::session::Session;
use crate::store::TableStore;
use crate::web;
use crate::wire::{Page, Row, TableDef, Value as DbValue};
use serde_json::{json, Map, Value as Json};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::mpsc::{self, SyncSender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone)]
struct Upstream {
    host: String,
    port: u16,
}

impl Upstream {
    fn parse(url: &str) -> Result<Self> {
        let rest = url.strip_prefix("http://").ok_or_else(|| {
            DocketError::new("invalid_argument", "--proxy must be an http:// URL")
        })?;
        let rest = rest.trim_end_matches('/');
        let (host, port) = match rest.rsplit_once(':') {
            Some((host, port)) => (
                host.to_string(),
                port.parse::<u16>().map_err(|_| {
                    DocketError::new("invalid_argument", "--proxy needs a valid port")
                })?,
            ),
            None => (rest.to_string(), 80),
        };
        if host.is_empty() {
            return Err(DocketError::new("invalid_argument", "--proxy needs a host"));
        }
        Ok(Self { host, port })
    }
}

struct InputBroker {
    pending: Mutex<Option<PendingInput>>,
}

enum PendingKind {
    Prompt { prompt: String, numeric: bool },
    Form { form: crate::screen::FormRequest },
}

enum InputAnswer {
    Text(String),
    Values(HashMap<String, String>),
}

struct PendingInput {
    kind: PendingKind,
    output: String,
    response: SyncSender<InputAnswer>,
}

impl InputBroker {
    fn new() -> Self {
        Self {
            pending: Mutex::new(None),
        }
    }

    fn ask(&self, prompt: &str, numeric: bool) -> Result<String> {
        let answer = self.ask_kind(PendingKind::Prompt {
            prompt: prompt.to_string(),
            numeric,
        })?;
        match answer {
            InputAnswer::Text(value) => Ok(value),
            InputAnswer::Values(_) => Err(DocketError::new(
                "interactive",
                "Expected a prompt answer, got form values.",
            )),
        }
    }

    fn ask_form(&self, form: &crate::screen::FormRequest) -> Result<HashMap<String, String>> {
        let answer = self.ask_kind(PendingKind::Form { form: form.clone() })?;
        match answer {
            InputAnswer::Values(values) => Ok(values),
            InputAnswer::Text(_) => Err(DocketError::new(
                "interactive",
                "Expected form values, got a prompt answer.",
            )),
        }
    }

    fn ask_kind(&self, kind: PendingKind) -> Result<InputAnswer> {
        let (response, receiver) = mpsc::sync_channel(0);
        {
            let mut pending = self.pending.lock().unwrap_or_else(|p| p.into_inner());
            if pending.is_some() {
                return Err(DocketError::new(
                    "interactive",
                    "Another prompt or form is already pending.",
                ));
            }
            *pending = Some(PendingInput {
                kind,
                output: crate::repl::output_snapshot(),
                response,
            });
        }
        match receiver.recv_timeout(Duration::from_secs(600)) {
            Ok(value) => Ok(value),
            Err(_) => {
                let mut pending = self.pending.lock().unwrap_or_else(|p| p.into_inner());
                *pending = None;
                Err(DocketError::new(
                    "interactive",
                    "Timed out waiting for the browser's answer.",
                ))
            }
        }
    }

    fn answer_text(&self, value: String) -> Result<()> {
        self.answer(InputAnswer::Text(value))
    }

    fn answer_values(&self, values: HashMap<String, String>) -> Result<()> {
        self.answer(InputAnswer::Values(values))
    }

    fn answer(&self, value: InputAnswer) -> Result<()> {
        let pending = {
            let mut pending = self.pending.lock().unwrap_or_else(|p| p.into_inner());
            pending.take()
        };
        match pending {
            Some(pending) => pending
                .response
                .send(value)
                .map_err(|_| DocketError::new("interactive", "The waiting prompt has gone.")),
            None => Err(DocketError::new(
                "interactive",
                "There is no prompt or form waiting for an answer.",
            )),
        }
    }

    fn pending_json(&self) -> Json {
        let pending = self.pending.lock().unwrap_or_else(|p| p.into_inner());
        match pending.as_ref() {
            Some(pending) => match &pending.kind {
                PendingKind::Prompt { prompt, numeric } => json!({
                    "pending": {
                        "prompt": prompt,
                        "numeric": numeric,
                        "output": pending.output
                    }
                }),
                PendingKind::Form { form } => json!({
                    "pending": {
                        "form": form,
                        "output": pending.output
                    }
                }),
            },
            None => json!({ "pending": null }),
        }
    }
}

pub fn serve(
    store: Box<dyn TableStore>,
    bind: &str,
    port: u16,
    proxy: Option<String>,
) -> Result<()> {
    let address = format!("{}:{}", bind, port);
    let listener = TcpListener::bind(&address)
        .map_err(|error| DocketError::new("io", format!("Cannot bind {}: {}", address, error)))?;
    let proxy = proxy.map(|url| Upstream::parse(&url)).transpose()?;
    let session = Arc::new(Mutex::new(Session::new(store)));
    let broker = Arc::new(InputBroker::new());

    println!(
        "Docket gateway (interactive, writable) on http://{}",
        address
    );
    if let Some(proxy) = &proxy {
        println!("  /v1/* -> http://{}:{}", proxy.host, proxy.port);
    }
    println!("  /  Browser + Terminal   /api/session   /api/execute   /api/headless/execute   /api/pending");

    for stream in listener.incoming() {
        match stream {
            Ok(stream) => {
                let session = Arc::clone(&session);
                let broker = Arc::clone(&broker);
                let proxy = proxy.clone();
                std::thread::spawn(move || {
                    if let Err(error) = handle_connection(&session, &broker, proxy.as_ref(), stream)
                    {
                        eprintln!("request error: {}", error);
                    }
                });
            }
            Err(error) => eprintln!("accept error: {}", error),
        }
    }
    Ok(())
}

fn handle_connection(
    session: &Arc<Mutex<Session>>,
    broker: &Arc<InputBroker>,
    proxy: Option<&Upstream>,
    mut stream: TcpStream,
) -> Result<()> {
    let mut reader = BufReader::new(stream.try_clone().map_err(io_error)?);
    let mut request_line = String::new();
    if reader.read_line(&mut request_line).map_err(io_error)? == 0 {
        return Ok(());
    }

    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("GET").to_string();
    let target = parts.next().unwrap_or("/").to_string();

    let mut headers: Vec<(String, String)> = Vec::new();
    let mut content_length = 0usize;
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header).map_err(io_error)? == 0 {
            break;
        }
        if header == "\r\n" || header == "\n" {
            break;
        }
        let header = header.trim_end_matches(['\r', '\n']);
        if let Some((name, value)) = header.split_once(':') {
            let name = name.trim().to_string();
            let value = value.trim().to_string();
            if name.eq_ignore_ascii_case("Content-Length") {
                content_length = value.parse::<usize>().unwrap_or(0);
            }
            headers.push((name, value));
        }
    }

    if content_length > 16 * 1024 * 1024 {
        let response = Response::error("413 Payload Too Large", "Request body is too large.");
        write_response(&mut stream, &method, &response)?;
        return Ok(());
    }
    let mut body = vec![0u8; content_length];
    if content_length > 0 {
        reader.read_exact(&mut body).map_err(io_error)?;
    }

    let (path, query) = target.split_once('?').unwrap_or((&target, ""));
    println!("{} {}", method, target);

    if path.starts_with("/v1/") {
        let Some(proxy) = proxy else {
            let response = Response::error("404 Not Found", "This gateway has no engine proxy.");
            write_response(&mut stream, &method, &response)?;
            return Ok(());
        };
        match proxy_request(proxy, &method, &target, &headers, &body) {
            Ok(response) => stream.write_all(&response).map_err(io_error)?,
            Err(error) => {
                let response = Response::error(
                    "502 Bad Gateway",
                    format!("Proxy to engine failed: {}", error),
                );
                write_response(&mut stream, &method, &response)?;
            }
        }
        stream.flush().map_err(io_error)?;
        return Ok(());
    }

    if path == "/api/headless/execute" && method == "POST" {
        let store = {
            let session = session.lock().unwrap_or_else(|p| p.into_inner());
            session.store.fork()
        };
        let (status, payload) = headless_execute(store, &body);
        let response = Response::json(status, payload);
        write_response(&mut stream, &method, &response)?;
        return Ok(());
    }

    if path == "/api/login" && method == "POST" {
        let request: Json = match serde_json::from_slice(&body) {
            Ok(value) => value,
            Err(error) => {
                let response = Response::error(
                    "400 Bad Request",
                    format!("Malformed login body: {}", error),
                );
                write_response(&mut stream, &method, &response)?;
                return Ok(());
            }
        };
        let user = request
            .get("user")
            .and_then(Json::as_str)
            .unwrap_or("")
            .to_string();
        let password = request
            .get("password")
            .and_then(Json::as_str)
            .unwrap_or("")
            .to_string();
        let session = session.lock().unwrap_or_else(|p| p.into_inner());
        let response = match session.store.login(&user, &password) {
            Ok(()) => Response::json("200 OK", json!({ "ok": true })),
            Err(error) => Response::error("401 Unauthorized", error),
        };
        write_response(&mut stream, &method, &response)?;
        return Ok(());
    }

    if path == "/api/session/refresh" && method == "POST" {
        let mut session = session.lock().unwrap_or_else(|p| p.into_inner());
        let response = Response::json("200 OK", web::refresh(&mut session));
        write_response(&mut stream, &method, &response)?;
        return Ok(());
    }

    if path == "/api/pending" && method == "GET" {
        let response = Response::json("200 OK", broker.pending_json());
        write_response(&mut stream, &method, &response)?;
        return Ok(());
    }

    if path == "/api/input" && method == "POST" {
        let request: Json = match serde_json::from_slice(&body) {
            Ok(value) => value,
            Err(error) => {
                let response = Response::error(
                    "400 Bad Request",
                    format!("Malformed input body: {}", error),
                );
                write_response(&mut stream, &method, &response)?;
                return Ok(());
            }
        };
        let response = if let Some(values) = request.get("values").and_then(Json::as_object) {
            let values: HashMap<String, String> = values
                .iter()
                .map(|(name, value)| (name.clone(), value.as_str().unwrap_or("").to_string()))
                .collect();
            broker.answer_values(values)
        } else {
            let value = request
                .get("value")
                .and_then(Json::as_str)
                .unwrap_or("")
                .to_string();
            broker.answer_text(value)
        };
        let response = match response {
            Ok(()) => Response::json("200 OK", json!({ "ok": true })),
            Err(error) => Response::error("409 Conflict", error),
        };
        write_response(&mut stream, &method, &response)?;
        return Ok(());
    }

    if path == "/api/files" && method == "POST" {
        {
            let session = session.lock().unwrap_or_else(|p| p.into_inner());
            if !session.store.authenticated() {
                let response = Response::error("401 Unauthorized", "Login required.");
                write_response(&mut stream, &method, &response)?;
                return Ok(());
            }
        }
        let request: Json = match serde_json::from_slice(&body) {
            Ok(value) => value,
            Err(error) => {
                let response = Response::error(
                    "400 Bad Request",
                    format!("Malformed create body: {}", error),
                );
                write_response(&mut stream, &method, &response)?;
                return Ok(());
            }
        };
        let Some(key) = request
            .get("key")
            .and_then(Json::as_str)
            .map(str::trim)
            .filter(|key| !key.is_empty())
        else {
            let response = Response::error("400 Bad Request", "Missing 'key'.");
            write_response(&mut stream, &method, &response)?;
            return Ok(());
        };
        let content = request.get("content").and_then(Json::as_str).unwrap_or("");
        let content_type = request
            .get("contentType")
            .and_then(Json::as_str)
            .filter(|value| !value.trim().is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| infer_file_content_type(key).to_string());
        let session = session.lock().unwrap_or_else(|p| p.into_inner());
        let exists = session
            .store
            .list_files("")
            .map(|files| files.iter().any(|file| file.key == key))
            .unwrap_or(false);
        if exists {
            let response = Response::error(
                "409 Conflict",
                format!("Metadata file '{}' already exists.", key),
            );
            write_response(&mut stream, &method, &response)?;
            return Ok(());
        }
        let response = match session
            .store
            .put_file_as(key, content, &content_type, "created")
        {
            Ok(version) => Response::json(
                "200 OK",
                json!({ "ok": true, "key": key, "version": version }),
            ),
            Err(error) => Response::error("400 Bad Request", error),
        };
        write_response(&mut stream, &method, &response)?;
        return Ok(());
    }

    if path == "/api/files/rename" && method == "POST" {
        {
            let session = session.lock().unwrap_or_else(|p| p.into_inner());
            if !session.store.authenticated() {
                let response = Response::error("401 Unauthorized", "Login required.");
                write_response(&mut stream, &method, &response)?;
                return Ok(());
            }
        }
        let request: Json = match serde_json::from_slice(&body) {
            Ok(value) => value,
            Err(error) => {
                let response = Response::error(
                    "400 Bad Request",
                    format!("Malformed rename body: {}", error),
                );
                write_response(&mut stream, &method, &response)?;
                return Ok(());
            }
        };
        let from = request
            .get("from")
            .and_then(Json::as_str)
            .map(str::trim)
            .unwrap_or("");
        let to = request
            .get("to")
            .and_then(Json::as_str)
            .map(str::trim)
            .unwrap_or("");
        if from.is_empty() || to.is_empty() {
            let response = Response::error("400 Bad Request", "Rename needs 'from' and 'to'.");
            write_response(&mut stream, &method, &response)?;
            return Ok(());
        }
        let session = session.lock().unwrap_or_else(|p| p.into_inner());
        let response = match session.store.rename_file(from, to) {
            Ok(()) => Response::json("200 OK", json!({ "ok": true, "key": to })),
            Err(error) if error.code == "not_found" => Response::error("404 Not Found", error),
            Err(error) => Response::error("409 Conflict", error),
        };
        write_response(&mut stream, &method, &response)?;
        return Ok(());
    }

    if path == "/api/files/content" && method == "DELETE" {
        {
            let session = session.lock().unwrap_or_else(|p| p.into_inner());
            if !session.store.authenticated() {
                let response = Response::error("401 Unauthorized", "Login required.");
                write_response(&mut stream, &method, &response)?;
                return Ok(());
            }
        }
        let params = query_params(query);
        let Some(key) = params.get("key") else {
            let response = Response::error("400 Bad Request", "Missing 'key'.");
            write_response(&mut stream, &method, &response)?;
            return Ok(());
        };
        let session = session.lock().unwrap_or_else(|p| p.into_inner());
        let response = match session.store.delete_file(key) {
            Ok(()) => Response::json("200 OK", json!({ "ok": true, "key": key })),
            Err(error) if error.code == "not_found" => Response::error("404 Not Found", error),
            Err(error) => Response::error("400 Bad Request", error),
        };
        write_response(&mut stream, &method, &response)?;
        return Ok(());
    }

    if path == "/api/files/content" && method == "PUT" {
        {
            let session = session.lock().unwrap_or_else(|p| p.into_inner());
            if !session.store.authenticated() {
                let response = Response::error("401 Unauthorized", "Login required.");
                write_response(&mut stream, &method, &response)?;
                return Ok(());
            }
        }
        let request: Json = match serde_json::from_slice(&body) {
            Ok(value) => value,
            Err(error) => {
                let response =
                    Response::error("400 Bad Request", format!("Malformed file body: {}", error));
                write_response(&mut stream, &method, &response)?;
                return Ok(());
            }
        };
        let Some(key) = request.get("key").and_then(Json::as_str) else {
            let response = Response::error("400 Bad Request", "Missing 'key'.");
            write_response(&mut stream, &method, &response)?;
            return Ok(());
        };
        let Some(content) = request.get("content").and_then(Json::as_str) else {
            let response = Response::error("400 Bad Request", "Missing 'content'.");
            write_response(&mut stream, &method, &response)?;
            return Ok(());
        };
        let note = request.get("note").and_then(Json::as_str).unwrap_or("");
        let content_type = request
            .get("contentType")
            .and_then(Json::as_str)
            .filter(|value| !value.trim().is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| infer_file_content_type(key).to_string());
        let session = session.lock().unwrap_or_else(|p| p.into_inner());
        let response = match session.store.put_file_as(key, content, &content_type, note) {
            Ok(version) => Response::json("200 OK", json!({ "ok": true, "version": version })),
            Err(error) => Response::error("400 Bad Request", error),
        };
        write_response(&mut stream, &method, &response)?;
        return Ok(());
    }

    if path == "/api/execute" && method == "POST" {
        let request: Json = match serde_json::from_slice(&body) {
            Ok(value) => value,
            Err(error) => {
                let response = Response::error(
                    "400 Bad Request",
                    format!("Malformed execute body: {}", error),
                );
                write_response(&mut stream, &method, &response)?;
                return Ok(());
            }
        };
        let line = request.get("line").and_then(Json::as_str).unwrap_or("");
        let mut session = session.lock().unwrap_or_else(|p| p.into_inner());
        if !session.store.authenticated() {
            let response = Response::error("401 Unauthorized", "Login required.");
            write_response(&mut stream, &method, &response)?;
            return Ok(());
        }
        let input_broker = Arc::clone(broker);
        let form_broker = Arc::clone(broker);
        let response = match crate::screen::with_form_hook(
            Box::new(move |form: &crate::screen::FormRequest| {
                let values = form_broker.ask_form(form)?;
                Ok(form
                    .fields
                    .iter()
                    .map(|field| {
                        (
                            field.var.clone(),
                            values.get(&field.var).cloned().unwrap_or_default(),
                        )
                    })
                    .collect())
            }),
            || {
                exec::with_input_hook(
                    Box::new(move |prompt, numeric| input_broker.ask(prompt, numeric)),
                    || web::execute(&mut session, line),
                )
            },
        ) {
            Ok(value) => Response::json("200 OK", value),
            Err(error) => Response::error("400 Bad Request", error),
        };
        write_response(&mut stream, &method, &response)?;
        return Ok(());
    }

    let mut session = session.lock().unwrap_or_else(|p| p.into_inner());
    let response = route(&mut session, &method, path, query);
    write_response(&mut stream, &method, &response)?;
    Ok(())
}

fn proxy_request(
    proxy: &Upstream,
    method: &str,
    target: &str,
    headers: &[(String, String)],
    body: &[u8],
) -> Result<Vec<u8>> {
    let mut upstream = TcpStream::connect((proxy.host.as_str(), proxy.port)).map_err(io_error)?;
    let mut request = format!("{} {} HTTP/1.1\r\n", method, target);
    for (name, value) in headers {
        if name.eq_ignore_ascii_case("Host") || name.eq_ignore_ascii_case("Connection") {
            continue;
        }
        request.push_str(&format!("{}: {}\r\n", name, value));
    }
    request.push_str(&format!(
        "Host: {}:{}\r\nConnection: close\r\n\r\n",
        proxy.host, proxy.port
    ));
    upstream.write_all(request.as_bytes()).map_err(io_error)?;
    upstream.write_all(body).map_err(io_error)?;

    let mut response = Vec::new();
    upstream.read_to_end(&mut response).map_err(io_error)?;
    Ok(response)
}

struct Response {
    status: &'static str,
    content_type: &'static str,
    body: String,
    extra: Vec<(&'static str, String)>,
}

impl Response {
    fn json(status: &'static str, value: Json) -> Self {
        Self {
            status,
            content_type: "application/json; charset=utf-8",
            body: serde_json::to_string(&value)
                .unwrap_or_else(|_| "{\"error\":\"serialization failed\"}".to_string()),
            extra: Vec::new(),
        }
    }

    fn text(status: &'static str, content_type: &'static str, body: String) -> Self {
        Self {
            status,
            content_type,
            body,
            extra: Vec::new(),
        }
    }

    fn error(status: &'static str, message: impl ToString) -> Self {
        Self::json(status, json!({ "error": message.to_string() }))
    }
}

fn write_response(stream: &mut TcpStream, method: &str, response: &Response) -> Result<()> {
    let mut head = format!(
        "HTTP/1.1 {}\r\nContent-Type: {}\r\nContent-Length: {}\r\n\
         Access-Control-Allow-Origin: *\r\n\
         Access-Control-Allow-Methods: GET, HEAD, OPTIONS\r\n\
         Access-Control-Allow-Headers: Content-Type\r\n\
         Connection: close\r\n",
        response.status,
        response.content_type,
        response.body.len()
    );
    for (name, value) in &response.extra {
        head.push_str(&format!("{}: {}\r\n", name, value));
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes()).map_err(io_error)?;
    if method != "HEAD" {
        stream
            .write_all(response.body.as_bytes())
            .map_err(io_error)?;
    }
    stream.flush().map_err(io_error)?;
    Ok(())
}

fn headless_error(
    status: &'static str,
    code: &str,
    message: impl Into<String>,
    line: Option<usize>,
) -> (&'static str, Json) {
    (
        status,
        json!({
            "ok": false,
            "error": {
                "code": code,
                "message": message.into(),
                "line": line
            }
        }),
    )
}

fn headless_value(value: &DbValue) -> Json {
    match value {
        DbValue::Char(text) | DbValue::Date(text) => json!(text),
        DbValue::Num(number) => json!(number),
        DbValue::Logical(flag) => json!(flag),
        DbValue::Blank => Json::Null,
    }
}

fn headless_name(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(first) if first.is_ascii_alphabetic() || first == '_' => {}
        _ => return false,
    }
    chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
}

fn headless_error_line(error: &DocketError) -> Option<usize> {
    let text = format!(
        "{} {}",
        error.message,
        error.detail.as_deref().unwrap_or_default()
    );
    let words: Vec<&str> = text.split_whitespace().collect();
    for pair in words.windows(2) {
        if pair[0].eq_ignore_ascii_case("line") {
            let digits = pair[1].trim_matches(|ch: char| !ch.is_ascii_digit());
            if let Ok(number) = digits.parse::<usize>() {
                return Some(number);
            }
        }
    }
    None
}

fn headless_execute(store: Box<dyn TableStore>, body: &[u8]) -> (&'static str, Json) {
    let request: Json = match serde_json::from_slice(body) {
        Ok(value) => value,
        Err(error) => {
            return headless_error(
                "400 Bad Request",
                "invalid_argument",
                format!("Malformed headless body: {}", error),
                None,
            )
        }
    };
    if request.get("scriptKey").is_some() {
        return headless_error(
            "400 Bad Request",
            "invalid_argument",
            "scriptKey is not supported in this slice; send an inline 'script'.",
            None,
        );
    }
    let Some(script) = request
        .get("script")
        .and_then(Json::as_str)
        .filter(|script| !script.trim().is_empty())
    else {
        return headless_error(
            "400 Bad Request",
            "invalid_argument",
            "Missing or empty 'script'.",
            None,
        );
    };
    let mut read_only = true;
    if let Some(read_only_value) = request.get("readOnly") {
        match read_only_value.as_bool() {
            Some(value) => read_only = value,
            None => {
                return headless_error(
                    "400 Bad Request",
                    "invalid_argument",
                    "'readOnly' must be a boolean.",
                    None,
                )
            }
        }
    }

    let mut rows_limit = 1000usize;
    let mut ms_limit = 5000u64;
    if let Some(limits) = request.get("limits") {
        let Some(limits) = limits.as_object() else {
            return headless_error(
                "400 Bad Request",
                "invalid_argument",
                "'limits' must be an object.",
                None,
            );
        };
        if let Some(value) = limits.get("rows") {
            let Some(rows) = value.as_u64().filter(|rows| *rows > 0) else {
                return headless_error(
                    "400 Bad Request",
                    "invalid_argument",
                    "'limits.rows' must be a positive integer.",
                    None,
                );
            };
            let Ok(rows) = usize::try_from(rows) else {
                return headless_error(
                    "400 Bad Request",
                    "invalid_argument",
                    "'limits.rows' is too large.",
                    None,
                );
            };
            if rows > 1_000_000 {
                return headless_error(
                    "400 Bad Request",
                    "invalid_argument",
                    "'limits.rows' exceeds 1,000,000.",
                    None,
                );
            }
            rows_limit = rows;
        }
        if let Some(value) = limits.get("ms") {
            let Some(ms) = value.as_u64().filter(|ms| *ms > 0) else {
                return headless_error(
                    "400 Bad Request",
                    "invalid_argument",
                    "'limits.ms' must be a positive integer.",
                    None,
                );
            };
            if ms > 600_000 {
                return headless_error(
                    "400 Bad Request",
                    "invalid_argument",
                    "'limits.ms' exceeds 600,000.",
                    None,
                );
            }
            ms_limit = ms;
        }
    }

    let mut session = Session::new(store);
    if !session.store.authenticated() {
        return headless_error(
            "401 Unauthorized",
            "unauthorized",
            "Docket has no Patricia credential for headless execution.",
            None,
        );
    }
    if let Some(params) = request.get("params") {
        let Some(params) = params.as_object() else {
            return headless_error(
                "400 Bad Request",
                "invalid_argument",
                "'params' must be an object.",
                None,
            );
        };
        let mut seen = std::collections::BTreeSet::new();
        for (name, value) in params {
            if !headless_name(name) {
                return headless_error(
                    "400 Bad Request",
                    "invalid_argument",
                    format!("Parameter '{}' is not a valid memory-variable name.", name),
                    None,
                );
            }
            if !seen.insert(name.to_ascii_uppercase()) {
                return headless_error(
                    "400 Bad Request",
                    "invalid_argument",
                    format!(
                        "Parameter '{}' appears more than once (case-insensitive).",
                        name
                    ),
                    None,
                );
            }
            let converted = match value {
                Json::String(text) => DbValue::Char(text.clone()),
                Json::Number(number) => match number.as_f64() {
                    Some(number) if number.is_finite() => DbValue::Num(number),
                    _ => {
                        return headless_error(
                            "400 Bad Request",
                            "invalid_argument",
                            format!("Parameter '{}' must be a finite number.", name),
                            None,
                        )
                    }
                },
                Json::Bool(flag) => DbValue::Logical(*flag),
                Json::Null => DbValue::Blank,
                _ => {
                    return headless_error(
                        "400 Bad Request",
                        "invalid_argument",
                        format!(
                            "Parameter '{}' must be a string, number, boolean, or null.",
                            name
                        ),
                        None,
                    )
                }
            };
            session.vars.insert(name.clone(), converted);
        }
    }

    let start = Instant::now();
    let mut shell = if read_only {
        Shell::new_headless(session)
    } else {
        Shell::new_headless_writable(session)
    };
    shell.set_headless_deadline(start + Duration::from_millis(ms_limit));
    let output = match run_script(&mut shell, script) {
        Ok(output) => output,
        Err(error) => {
            let line = headless_error_line(&error);
            return headless_error("400 Bad Request", error.code, error.message, line);
        }
    };
    let elapsed_ms = start.elapsed().as_millis() as u64;
    if elapsed_ms > ms_limit {
        return headless_error(
            "400 Bad Request",
            "timeout",
            format!("Headless script exceeded the {} ms limit.", ms_limit),
            None,
        );
    }
    let output_lines = output.lines().count();
    if output_lines > rows_limit {
        return headless_error(
            "400 Bad Request",
            "limit_exceeded",
            format!(
                "Headless output has {} lines; the limit is {}.",
                output_lines, rows_limit
            ),
            None,
        );
    }
    let vars: Map<String, Json> = shell
        .session
        .vars
        .iter()
        .map(|(name, value)| (name.clone(), headless_value(value)))
        .collect();
    (
        "200 OK",
        json!({
            "ok": true,
            "output": output,
            "vars": vars,
            "elapsedMs": elapsed_ms
        }),
    )
}

fn route(session: &mut Session, method: &str, path: &str, query: &str) -> Response {
    if method == "OPTIONS" {
        return Response::text("204 No Content", "text/plain; charset=utf-8", String::new());
    }
    if method != "GET" && method != "HEAD" {
        return Response::error("405 Method Not Allowed", "Only GET/HEAD/OPTIONS.");
    }

    let trimmed_path = path.trim_end_matches('/');
    if !session.store.authenticated()
        && trimmed_path != "/api/session"
        && trimmed_path != "/health"
        && trimmed_path != "/favicon.svg"
        && trimmed_path != ""
    {
        return Response::error("401 Unauthorized", "Login required.");
    }

    let segments: Vec<String> = path
        .trim_matches('/')
        .split('/')
        .filter(|segment| !segment.is_empty())
        .map(percent_decode)
        .collect();
    let parts: Vec<&str> = segments.iter().map(String::as_str).collect();
    let params = query_params(query);

    match parts.as_slice() {
        [] => Response::text("200 OK", "text/html; charset=utf-8", web::HTML.to_string()),
        ["favicon.svg"] => Response::text("200 OK", "image/svg+xml", web::FAVICON_SVG.to_string()),
        ["health"] => Response::json("200 OK", json!({ "ok": true })),
        ["api", "session"] => Response::json("200 OK", web::state(session)),
        ["api", "session", "rows"] => match web::rows(session, &params) {
            Ok(value) => Response::json("200 OK", value),
            Err(error) => Response::error("500 Internal Server Error", error),
        },
        ["api", "files"] => {
            let prefix = params.get("prefix").map(String::as_str).unwrap_or("");
            match session.store.list_files(prefix) {
                Ok(files) => {
                    let files: Vec<Json> = files
                        .iter()
                        .map(|file| {
                            json!({
                                "key": file.key,
                                "version": file.version,
                                "size": file.size,
                                "contentType": file.content_type,
                                "created": file.created,
                                "author": file.author,
                                "note": file.note,
                            })
                        })
                        .collect();
                    Response::json("200 OK", json!({ "files": files }))
                }
                Err(error) => Response::error("500 Internal Server Error", error),
            }
        }
        ["api", "files", "content"] => {
            let Some(key) = params.get("key") else {
                return Response::error("400 Bad Request", "Missing 'key'.");
            };
            match session.store.read_file(key) {
                Ok(bytes) => match String::from_utf8(bytes) {
                    Ok(content) => {
                        let info = session
                            .store
                            .list_files("")
                            .ok()
                            .and_then(|files| files.into_iter().find(|file| file.key == *key));
                        Response::json(
                            "200 OK",
                            json!({
                                "key": key,
                                "content": content,
                                "version": info.as_ref().map(|file| file.version),
                                "contentType": info.as_ref().map(|file| file.content_type.clone()),
                            }),
                        )
                    }
                    Err(_) => Response::error(
                        "400 Bad Request",
                        "File is not UTF-8 text; the editor only edits scripts.",
                    ),
                },
                Err(error) => Response::error("404 Not Found", error),
            }
        }
        ["api", "tables"] => match session.store.list_tables() {
            Ok(tables) => Response::json("200 OK", json!({ "tables": tables })),
            Err(error) => Response::error("500 Internal Server Error", error),
        },
        ["api", "tables", table] => match session.store.describe(table) {
            Ok(def) => Response::json("200 OK", schema_json(&def)),
            Err(error) => Response::error("404 Not Found", error),
        },
        ["api", "tables", table, "rows"] => {
            let def = match session.store.describe(table) {
                Ok(def) => def,
                Err(error) => return Response::error("404 Not Found", error),
            };
            let limit = params
                .get("limit")
                .and_then(|value| value.parse::<usize>().ok())
                .unwrap_or(100)
                .clamp(1, 1000);
            let after = params.get("after").map(String::as_str);
            let include_deleted = flag(&params, "deleted");
            match session
                .store
                .scan(&def.table, &def.key, after, limit, include_deleted)
            {
                Ok(page) => Response::json("200 OK", rows_json(&def, &page)),
                Err(error) => Response::error("500 Internal Server Error", error),
            }
        }
        ["tables", file] => {
            let Some(table) = file.strip_suffix(".csv") else {
                return Response::error("404 Not Found", "CSV route must end in .csv.");
            };
            let def = match session.store.describe(table) {
                Ok(def) => def,
                Err(error) => return Response::error("404 Not Found", error),
            };
            csv_response(session.store.as_ref(), &def, &params)
        }
        _ => Response::error("404 Not Found", "No such route."),
    }
}

fn schema_json(def: &TableDef) -> Json {
    json!({
        "table": def.table.clone(),
        "key": def.key.clone(),
        "rowCount": def.row_count,
        "deletedCount": def.deleted_count,
        "fields": def.fields.iter().map(|field| json!({
            "name": field.name.clone(),
            "type": field.field_type.dbase_letter().to_string(),
            "length": field.length,
            "decimals": field.decimals,
            "role": field.role.label(),
        })).collect::<Vec<_>>(),
        "indexes": def.indexes.iter().map(|index| json!({
            "name": index.name.clone(),
            "field": index.field.clone(),
            "unique": index.unique,
            "descending": index.descending,
        })).collect::<Vec<_>>(),
    })
}

fn rows_json(def: &TableDef, page: &Page) -> Json {
    json!({
        "table": def.table.clone(),
        "columns": def.fields.iter().map(|field| field.name.clone()).collect::<Vec<_>>(),
        "rows": page.rows.iter().map(|row| row_json(def, row)).collect::<Vec<_>>(),
        "next": page.next.clone(),
        "truncated": page.truncated,
    })
}

fn row_json(def: &TableDef, row: &Row) -> Json {
    let mut values = Map::new();
    values.insert(def.key.clone(), Json::String(row.key.clone()));
    for (name, value) in &row.values {
        values.insert(name.clone(), db_value_json(value));
    }
    json!({ "key": row.key.clone(), "values": values })
}

fn db_value_json(value: &DbValue) -> Json {
    match value {
        DbValue::Char(text) | DbValue::Date(text) => Json::String(text.clone()),
        DbValue::Num(number) => serde_json::Number::from_f64(*number)
            .map(Json::Number)
            .unwrap_or(Json::Null),
        DbValue::Logical(flag) => Json::Bool(*flag),
        DbValue::Blank => Json::Null,
    }
}

fn csv_response(
    store: &dyn TableStore,
    def: &TableDef,
    params: &HashMap<String, String>,
) -> Response {
    let limit = params
        .get("limit")
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(10_000)
        .clamp(1, 100_000);
    let include_deleted = flag(params, "deleted");

    let mut body = String::new();
    body.push_str(
        &def.fields
            .iter()
            .map(|field| csv_escape(&field.name))
            .collect::<Vec<_>>()
            .join(","),
    );
    body.push_str("\r\n");

    let mut after: Option<String> = None;
    let mut written = 0usize;
    'pages: loop {
        let page = match store.scan(
            &def.table,
            &def.key,
            after.as_deref(),
            1000,
            include_deleted,
        ) {
            Ok(page) => page,
            Err(error) => return Response::error("500 Internal Server Error", error),
        };
        for row in &page.rows {
            let cells = def
                .fields
                .iter()
                .map(|field| {
                    let value = if field.name.eq_ignore_ascii_case(&def.key) {
                        row.key.clone()
                    } else {
                        row.text(&field.name)
                    };
                    csv_escape(&value)
                })
                .collect::<Vec<_>>();
            body.push_str(&cells.join(","));
            body.push_str("\r\n");
            written += 1;
            if written >= limit {
                break 'pages;
            }
        }
        match page.next {
            Some(next) => after = Some(next),
            None => break,
        }
    }

    Response {
        status: "200 OK",
        content_type: "text/csv; charset=utf-8",
        body,
        extra: vec![(
            "Content-Disposition",
            format!(
                "attachment; filename=\"{}.csv\"",
                def.table.replace('"', "")
            ),
        )],
    }
}

fn flag(params: &HashMap<String, String>, name: &str) -> bool {
    params
        .get(name)
        .map(|value| value == "1" || value.eq_ignore_ascii_case("true"))
        .unwrap_or(false)
}

fn infer_file_content_type(key: &str) -> &'static str {
    let lower = key.to_ascii_lowercase();
    if lower.ends_with(".csv") {
        "text/csv; charset=utf-8"
    } else if lower.ends_with(".json") {
        "application/json"
    } else if lower.ends_with(".md") {
        "text/markdown; charset=utf-8"
    } else {
        "text/plain; charset=utf-8"
    }
}

fn csv_escape(value: &str) -> String {
    if value
        .chars()
        .any(|ch| matches!(ch, ',' | '"' | '\r' | '\n'))
    {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value.to_string()
    }
}

fn query_params(query: &str) -> HashMap<String, String> {
    query
        .split('&')
        .filter(|pair| !pair.is_empty())
        .filter_map(|pair| pair.split_once('='))
        .map(|(name, value)| (percent_decode(name), percent_decode(value)))
        .collect()
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'%' if index + 2 < bytes.len() => {
                let hex = &input[index + 1..index + 3];
                if let Ok(value) = u8::from_str_radix(hex, 16) {
                    out.push(value);
                    index += 3;
                } else {
                    out.push(bytes[index]);
                    index += 1;
                }
            }
            b'+' => {
                out.push(b' ');
                index += 1;
            }
            byte => {
                out.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn io_error(error: std::io::Error) -> DocketError {
    DocketError::new("io", error.to_string())
}

#[allow(dead_code)]
const HTML: &str = r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<title>Docket tables</title>
<style>
  body { font: 14px system-ui, sans-serif; margin: 2rem; color: #222; }
  h1 { margin-bottom: .25rem; }
  .muted { color: #666; }
  .bar { margin: 1rem 0; display: flex; gap: .75rem; align-items: center; flex-wrap: wrap; }
  table { border-collapse: collapse; width: 100%; font-variant-numeric: tabular-nums; }
  th, td { border-bottom: 1px solid #ddd; padding: .35rem .6rem; text-align: left; }
  th { background: #f4f4f4; position: sticky; top: 0; }
  tbody tr:nth-child(even) { background: #fafafa; }
  #status { margin-left: auto; color: #555; }
  a { color: #0645ad; }
</style>
</head>
<body>
<h1>Docket</h1>
<p class="muted">Record tables from the engine. JSON: <a href="/api/tables">/api/tables</a>; CSV: <code>/tables/&lt;name&gt;.csv</code>.</p>
<div class="bar">
  <label>Table <select id="tables"></select></label>
  <button id="reload" type="button">Reload</button>
  <span id="status"></span>
</div>
<table>
  <thead id="head"></thead>
  <tbody id="body"></tbody>
</table>
<script>
const tableSelect = document.getElementById('tables');
const head = document.getElementById('head');
const body = document.getElementById('body');
const status = document.getElementById('status');

async function load() {
  const name = tableSelect.value;
  if (!name) return;
  status.textContent = 'Loading ' + name + '...';
  const response = await fetch('/api/tables/' + encodeURIComponent(name) + '/rows?limit=200');
  if (!response.ok) {
    status.textContent = await response.text();
    return;
  }
  const data = await response.json();
  head.replaceChildren(...data.columns.map(column => {
    const th = document.createElement('th');
    th.textContent = column;
    return th;
  }));
  body.replaceChildren(...data.rows.map(row => {
    const tr = document.createElement('tr');
    for (const column of data.columns) {
      const td = document.createElement('td');
      const value = row.values[column];
      td.textContent = value === null || value === undefined ? '' : String(value);
      tr.appendChild(td);
    }
    return tr;
  }));
  status.textContent = data.rows.length + ' row(s)';
}

document.getElementById('reload').addEventListener('click', load);
tableSelect.addEventListener('change', load);
fetch('/api/tables')
  .then(response => response.json())
  .then(data => {
    for (const name of data.tables) {
      const option = document.createElement('option');
      option.value = name;
      option.textContent = name;
      tableSelect.appendChild(option);
    }
    if (data.tables.length) load();
  })
  .catch(error => { status.textContent = String(error); });
</script>
</body>
</html>
"#;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::MockStore;

    fn session() -> Session {
        Session::new(Box::new(MockStore::demo()))
    }

    fn run_headless(session: &Session, request: Json) -> (&'static str, Json) {
        let body = serde_json::to_vec(&request).expect("json");
        headless_execute(session.store.fork(), &body)
    }

    #[test]
    fn headless_injects_typed_params_and_returns_vars() {
        let session = session();
        let (status, response) = run_headless(
            &session,
            json!({
                "script": "USE CUSTOMERS\n? customer, limit, active, note",
                "params": { "customer": "1001", "limit": 50, "active": true, "note": null },
                "limits": { "rows": 100, "ms": 5000 }
            }),
        );
        assert_eq!(status, "200 OK");
        assert_eq!(response["ok"], true);
        assert_eq!(response["vars"]["customer"], "1001");
        assert_eq!(response["vars"]["limit"], 50.0);
        assert_eq!(response["vars"]["active"], true);
        assert_eq!(response["vars"]["note"], Json::Null);
        assert!(response["output"].as_str().unwrap_or("").contains("1001"));
        assert!(response["elapsedMs"].is_number());
    }

    #[test]
    fn headless_validates_parameter_names() {
        let session = session();
        let (_, bad_name) = run_headless(
            &session,
            json!({ "script": "? 1", "params": { "bad name": 1 } }),
        );
        assert_eq!(bad_name["error"]["code"], "invalid_argument");
        assert!(bad_name["error"]["message"]
            .as_str()
            .unwrap_or("")
            .contains("bad name"));
        let (_, duplicate) = run_headless(
            &session,
            json!({ "script": "? 1", "params": { "A": 1, "a": 2 } }),
        );
        assert_eq!(duplicate["error"]["code"], "invalid_argument");
    }

    #[test]
    fn headless_rejects_writes_and_terminal_commands() {
        let session = session();
        let (_, delete) = run_headless(
            &session,
            json!({ "script": "USE CUSTOMERS\nDELETE", "params": {} }),
        );
        assert_eq!(delete["error"]["code"], "read_only");
        assert_eq!(delete["error"]["line"], 2);
        for script in ["CLEAR", "READ", "@ 2,2 SAY \"x\""] {
            let (_, response) = run_headless(&session, json!({ "script": script }));
            assert_eq!(response["error"]["code"], "unsupported_headless");
            assert_eq!(response["error"]["line"], 1);
        }
    }

    #[test]
    fn headless_uses_a_fresh_session_per_call() {
        let session = session();
        let (_, first) = run_headless(
            &session,
            json!({ "script": "STORE 7 TO total", "params": {} }),
        );
        assert_eq!(first["vars"]["total"], 7.0);
        let (_, second) = run_headless(&session, json!({ "script": "? 1", "params": {} }));
        assert!(second["vars"].get("total").is_none());
    }

    #[test]
    fn headless_does_not_evaluate_parameter_values_as_code() {
        let session = session();
        let (_, response) = run_headless(
            &session,
            json!({
                "script": "? customer",
                "params": { "customer": "1001\nSTORE 99 TO injected" }
            }),
        );
        assert_eq!(response["vars"]["customer"], "1001\nSTORE 99 TO injected");
        assert!(response["vars"].get("injected").is_none());
    }

    #[test]
    fn headless_writes_only_with_explicit_read_only_false() {
        let session = session();
        let script = "USE CUSTOMERS\nAPPEND BLANK\n\
                      REPLACE NAME WITH cName, CITY WITH cCity, BALANCE WITH nBalance\n\
                      ? NAME, CITY, BALANCE\n? RECCOUNT()";
        let params = json!({ "cName": "Writer", "cCity": "Rome", "nBalance": 42.5 });
        let (status, written) = run_headless(
            &session,
            json!({ "script": script, "params": params, "readOnly": false }),
        );
        assert_eq!(status, "200 OK");
        assert_eq!(written["ok"], true);
        let output = written["output"].as_str().unwrap_or("");
        assert!(output.contains("Writer"), "output: {}", output);
        assert!(output.contains("Rome"), "output: {}", output);
        assert!(output.contains("4"), "output: {}", output);

        let (_, default_read_only) = run_headless(&session, json!({ "script": script }));
        assert_eq!(default_read_only["error"]["code"], "read_only");
        assert_eq!(default_read_only["error"]["line"], 2);
        let (_, explicit_read_only) =
            run_headless(&session, json!({ "script": script, "readOnly": true }));
        assert_eq!(explicit_read_only["error"]["code"], "read_only");
    }

    #[test]
    fn headless_terminal_commands_stay_rejected_in_both_modes() {
        let session = session();
        for read_only in [true, false] {
            for script in ["CLEAR", "READ", "@ 2,2 SAY \"x\"", "ACCEPT \"x\" TO x"] {
                let (_, response) =
                    run_headless(&session, json!({ "script": script, "readOnly": read_only }));
                assert_eq!(
                    response["error"]["code"], "unsupported_headless",
                    "mode {} script {}",
                    read_only, script
                );
            }
        }
    }

    #[test]
    fn headless_enforces_limits_and_rejects_forward_shapes() {
        let session = session();
        let (_, too_many) = run_headless(
            &session,
            json!({
                "script": "? \"a\"\n? \"b\"",
                "params": {},
                "limits": { "rows": 1, "ms": 5000 }
            }),
        );
        assert_eq!(too_many["error"]["code"], "limit_exceeded");
        let (_, timed_out) = run_headless(
            &session,
            json!({
                "script": "DO WHILE .T.\nLOOP\nENDDO",
                "params": {},
                "limits": { "rows": 100, "ms": 1 }
            }),
        );
        assert_eq!(timed_out["error"]["code"], "timeout");
        let (_, read_only) = run_headless(&session, json!({ "script": "? 1", "readOnly": "no" }));
        assert_eq!(read_only["error"]["code"], "invalid_argument");
        let (_, script_key) = run_headless(
            &session,
            json!({ "scriptKey": "scripts/customer.dkt", "params": {} }),
        );
        assert_eq!(script_key["error"]["code"], "invalid_argument");
    }

    #[test]
    fn lists_tables_as_json() {
        let mut session = session();
        let response = route(&mut session, "GET", "/api/tables", "");
        assert_eq!(response.status, "200 OK");
        assert!(response.body.contains("CUSTOMERS"));
    }

    #[test]
    fn schema_and_rows_are_json() {
        let mut session = session();
        let schema = route(&mut session, "GET", "/api/tables/CUSTOMERS", "");
        assert!(schema.body.contains("ROWID"));
        let rows = route(&mut session, "GET", "/api/tables/CUSTOMERS/rows", "limit=2");
        assert!(rows.body.contains("Smith"));
        assert!(rows.body.contains("\"columns\""));
    }

    #[test]
    fn csv_has_header_and_values() {
        let mut session = session();
        let response = route(&mut session, "GET", "/tables/CUSTOMERS.csv", "limit=2");
        assert_eq!(response.status, "200 OK");
        assert!(response.body.starts_with("ROWID,CUSTNO,NAME,CITY,BALANCE"));
        assert!(response.body.contains("Smith"));
    }

    #[test]
    fn favicon_is_served_publicly() {
        let mut session = session();
        let response = route(&mut session, "GET", "/favicon.svg", "");
        assert_eq!(response.status, "200 OK");
        assert!(response.body.contains("<svg"));
        assert!(web::HTML.contains("href=\"/favicon.svg\""));
    }

    #[test]
    fn browser_and_404() {
        let mut session = session();
        assert!(route(&mut session, "GET", "/", "")
            .body
            .contains("<title>Docket</title>"));
        assert!(web::HTML.contains("id=\"set-toggles\""));
        assert!(web::HTML.contains("toggle-track"));
        assert_eq!(
            route(&mut session, "GET", "/nope", "").status,
            "404 Not Found"
        );
    }

    #[test]
    fn shell_shares_one_session_between_terminal_and_rows() {
        let mut session = session();
        let used = web::execute(&mut session, "USE CUSTOMERS").expect("use");
        assert_eq!(used["session"]["table"], "CUSTOMERS");
        let printed = web::execute(&mut session, "? NAME").expect("print");
        assert!(printed["output"].as_str().unwrap_or("").contains("Smith"));

        let state = route(&mut session, "GET", "/api/session", "");
        assert!(state.body.contains("CUSTOMERS"));
        let rows = route(&mut session, "GET", "/api/session/rows", "limit=10");
        assert!(rows.body.contains("Smith"));
    }

    #[test]
    fn append_from_imports_header_and_positional_csv() {
        let mut session = session();
        web::execute(&mut session, "USE CUSTOMERS").expect("use");
        let header = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join("import")
            .join("customers.csv");
        let result = web::execute(
            &mut session,
            &format!("APPEND FROM \"{}\"", header.display()),
        )
        .expect("append header");
        assert!(result["output"]
            .as_str()
            .unwrap_or("")
            .contains("Appended 2"));
        assert_eq!(web::state(&session)["count"], 5);

        let no_header = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join("import")
            .join("customers_nohdr.csv");
        let result = web::execute(
            &mut session,
            &format!("APPEND FROM \"{}\"", no_header.display()),
        )
        .expect("append positional");
        assert!(result["output"]
            .as_str()
            .unwrap_or("")
            .contains("Appended 1"));
        assert_eq!(web::state(&session)["count"], 6);
        let listing =
            web::execute(&mut session, "LIST FIELDS CUSTNO, NAME, BALANCE").expect("list");
        let text = listing["output"].as_str().unwrap_or("");
        assert!(text.contains("9001"));
        assert!(text.contains("9100"));
        assert!(text.contains("Positional"));
        let schema = session.store.describe("CUSTOMERS").expect("describe");
        assert_eq!(schema.fields.len(), 5);
    }

    #[test]
    fn copy_to_exports_and_roundtrips() {
        let mut session = session();
        web::execute(&mut session, "USE CUSTOMERS").expect("use");
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join(format!("docket-copy-test-{}.csv", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let result = web::execute(
            &mut session,
            &format!("COPY TO \"{}\" TYPE DELIMITED", path.display()),
        )
        .expect("copy to");
        assert!(result["output"].as_str().unwrap_or("").contains("Copied 3"));
        let content = std::fs::read_to_string(&path).expect("read export");
        assert!(content.starts_with("CUSTNO,NAME,CITY,BALANCE\n"));
        assert!(content.contains("Smith"));
        assert_eq!(web::state(&session)["count"], 3);

        let imported = web::execute(&mut session, &format!("APPEND FROM \"{}\"", path.display()))
            .expect("roundtrip import");
        assert!(imported["output"]
            .as_str()
            .unwrap_or("")
            .contains("Appended 3"));
        assert_eq!(web::state(&session)["count"], 6);
        assert_eq!(
            session
                .store
                .describe("CUSTOMERS")
                .expect("describe")
                .fields
                .len(),
            5
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn web_help_lists_common_commands() {
        let mut session = session();
        let help = web::execute(&mut session, "HELP").expect("help");
        assert!(help["output"]
            .as_str()
            .unwrap_or("")
            .contains("USE <table>"));
    }

    #[test]
    fn browser_state_exposes_fields_and_indexes() {
        let mut session = session();
        web::execute(&mut session, "USE CUSTOMERS").expect("use");
        let state = web::state(&session);
        let fields = state["fields"].as_array().expect("fields");
        assert!(fields
            .iter()
            .any(|field| field["name"] == "NAME" && field["type"] == "character"));
        let indexes = state["indexes"].as_array().expect("indexes");
        assert!(indexes
            .iter()
            .any(|index| { index["name"] == "CUSTOMERS_CITY" && index["field"] == "CITY" }));
    }

    #[test]
    fn browser_filter_and_order_update_the_session() {
        let mut session = session();
        web::execute(&mut session, "USE CUSTOMERS").expect("use");
        web::execute(&mut session, "SET ORDER TO CUSTOMERS_CITY").expect("order");
        web::execute(
            &mut session,
            "SET FILTER TO UPPER(CITY) $ UPPER(\"Berlin\")",
        )
        .expect("filter");
        let state = web::state(&session);
        assert_eq!(state["order"], "CUSTOMERS_CITY");
        assert!(state["filter"].as_str().unwrap_or("").contains("CITY"));
        let page = web::rows(&mut session, &HashMap::new()).expect("rows");
        assert_eq!(page["total"], 2);
    }

    #[test]
    fn pipeline_where_extend_project_order_limit() {
        let mut session = session();
        web::execute(
            &mut session,
            "LOCAL q := CUSTOMERS |> WHERE(NAME == \"Smith\") |> \
             EXTEND(double_balance := BALANCE * 2) |> PROJECT(NAME, double_balance) |> \
             ORDER BY(double_balance DESC) |> LIMIT(1)",
        )
        .expect("pipeline");
        let listed = web::execute(&mut session, "LIST ROWSET q").expect("list rowset");
        let output = listed["output"].as_str().unwrap_or("");
        assert!(output.contains("NAME"));
        assert!(output.contains("Smith"));
        assert!(output.contains("241"));
        assert!(!output.contains("Adams"));
    }

    #[test]
    fn pipeline_group_and_summarize() {
        let mut session = session();
        web::execute(
            &mut session,
            "LOCAL totals := CUSTOMERS |> GROUP BY(CITY) |> \
             SUMMARIZE(n := COUNT(), total := SUM(BALANCE)) |> ORDER BY(total DESC)",
        )
        .expect("group");
        let listed = web::execute(&mut session, "LIST ROWSET totals").expect("list rowset");
        let output = listed["output"].as_str().unwrap_or("");
        assert!(output.contains("CITY"));
        assert!(output.contains("Berlin"));
        assert!(output.contains("2"));
        assert!(output.contains("120.5"));
        assert!(output.contains("Munich"));
    }

    #[test]
    fn pipeline_keeps_xbase_equality_semantics() {
        let mut session = session();
        web::execute(&mut session, "LOCAL q := CUSTOMERS |> WHERE(NAME = \"Sm\")")
            .expect("prefix filter");
        let listed = web::execute(&mut session, "LIST ROWSET q").expect("list");
        assert!(listed["output"].as_str().unwrap_or("").contains("Smith"));

        web::execute(&mut session, "SET EXACT ON").expect("exact");
        web::execute(
            &mut session,
            "LOCAL q := CUSTOMERS |> WHERE(NAME == \"Sm\")",
        )
        .expect("exact filter");
        let listed = web::execute(&mut session, "LIST ROWSET q").expect("list");
        assert!(!listed["output"].as_str().unwrap_or("").contains("Smith"));
    }

    #[test]
    fn pipeline_lookup_and_window_are_loudly_unsupported() {
        let mut session = session();
        for stage in [
            "LOOKUP(customers, ON: cust_id)",
            "WINDOW(running := SUM(amount) OVER (ORDER BY date))",
        ] {
            let error = web::execute(&mut session, &format!("LOCAL q := CUSTOMERS |> {}", stage))
                .expect_err("must be unsupported");
            assert_eq!(error.code, "unsupported");
        }
    }

    #[test]
    fn web_status_dot_command_reports_set_flags() {
        let mut session = session();
        web::execute(&mut session, "USE CUSTOMERS").expect("use");
        let result = web::execute(&mut session, ".status").expect("status");
        let output = result["output"].as_str().unwrap_or("");
        assert!(output.contains("Table: CUSTOMERS"));
        assert!(output.contains("SET DELETE: OFF"));
        assert!(output.contains("SET TALK: ON"));
    }

    #[test]
    fn delete_marks_rows_in_browser() {
        let mut session = session();
        web::execute(&mut session, "USE CUSTOMERS").expect("use");
        let deleted = web::execute(&mut session, "DELETE FOR CITY = \"Berlin\"").expect("delete");
        let output = deleted["output"].as_str().unwrap_or("");
        assert!(output.contains("Deleted 2 record(s)."));
        assert!(output.contains("SET DELETE is OFF"));
        assert_eq!(web::state(&session)["count"], 3);
        let page = web::rows(&mut session, &HashMap::new()).expect("rows");
        let deleted = page["rows"]
            .as_array()
            .expect("rows")
            .iter()
            .filter(|row| row["deleted"].as_bool() == Some(true))
            .count();
        assert_eq!(deleted, 2);
        web::execute(&mut session, "SET DELETE ON").expect("hide deleted");
        assert_eq!(web::state(&session)["count"], 1);
        // The Browser remains an all-rows view, with tombstones marked.
        let page = web::rows(&mut session, &HashMap::new()).expect("browser rows");
        assert_eq!(page["total"], 3);
        let still_marked = page["rows"]
            .as_array()
            .expect("rows")
            .iter()
            .filter(|row| row["deleted"].as_bool() == Some(true))
            .count();
        assert_eq!(still_marked, 2);
    }

    #[test]
    fn delete_message_honors_set_talk_off() {
        let mut session = session();
        web::execute(&mut session, "USE CUSTOMERS").expect("use");
        let result = web::execute(&mut session, "DELETE FOR NAME = \"Smith\"").expect("delete");
        assert!(result["output"]
            .as_str()
            .unwrap_or("")
            .contains("Deleted 1 record(s)."));
        web::execute(&mut session, "SET TALK OFF").expect("talk off");
        let result = web::execute(&mut session, "DELETE FOR NAME = \"Jones\"").expect("delete");
        assert_eq!(result["output"].as_str().unwrap_or(""), "");
        let state = web::state(&session);
        assert_eq!(state["talk"], false);
        assert_eq!(state["deleted"], false);
    }

    #[test]
    fn browser_hides_rowid_record_number_duplicate() {
        let mut session = session();
        web::execute(&mut session, "USE CUSTOMERS").expect("use");
        let page = web::rows(&mut session, &HashMap::new()).expect("rows");
        let columns: Vec<&str> = page["columns"]
            .as_array()
            .expect("columns")
            .iter()
            .filter_map(|value| value.as_str())
            .collect();
        assert_eq!(columns, vec!["CUSTNO", "NAME", "CITY", "BALANCE"]);
        assert_eq!(
            page["rows"][0]["values"].as_array().expect("values").len(),
            columns.len()
        );
        let state = web::state(&session);
        let state_columns: Vec<&str> = state["columns"]
            .as_array()
            .expect("state columns")
            .iter()
            .filter_map(|value| value.as_str())
            .collect();
        assert_eq!(state_columns, columns);
    }

    #[test]
    fn read_keeps_values_visible_and_sizes_fields_from_initial_value() {
        let mut session = session();
        web::execute(&mut session, "CLEAR").expect("clear");
        web::execute(&mut session, "STORE SPACE(25) TO cDesc").expect("store");
        web::execute(&mut session, "@ 7,14 SAY \"Description : \" GET cDesc").expect("say");
        crate::screen::with_form_hook(
            Box::new(|form| {
                assert_eq!(form.fields[0].width, 25);
                assert_eq!(form.fields[0].value, " ".repeat(25));
                Ok(vec![("cDesc".to_string(), "Widget".to_string())])
            }),
            || web::execute(&mut session, "READ"),
        )
        .expect("first read");
        web::execute(&mut session, "@ 8,14 SAY \"Continue? \" GET cCont").expect("say");
        let result = crate::screen::with_form_hook(
            Box::new(|form| {
                assert_eq!(form.fields.len(), 1);
                assert!(form.rows[7].contains("Widget"));
                Ok(vec![("cCont".to_string(), "Y".to_string())])
            }),
            || web::execute(&mut session, "READ"),
        )
        .expect("second read");
        assert_eq!(result["ok"], true);
    }

    #[test]
    fn read_presents_a_form_and_assigns_variables() {
        let mut session = session();
        web::execute(&mut session, "CLEAR").expect("clear");
        web::execute(&mut session, "@ 2,10 SAY \"Name: \" GET cName").expect("say");
        web::execute(&mut session, "@ 3,10 SAY \"City: \" GET cCity").expect("say");
        let result = crate::screen::with_form_hook(
            Box::new(|form| {
                assert_eq!(form.fields.len(), 2);
                assert_eq!(form.fields[0].row, 2);
                assert_eq!(form.fields[0].col, 16);
                assert_eq!(form.fields[1].var, "cCity");
                Ok(vec![
                    ("cName".to_string(), "Alice".to_string()),
                    ("cCity".to_string(), "Paris".to_string()),
                ])
            }),
            || web::execute(&mut session, "READ"),
        )
        .expect("read");
        assert_eq!(result["ok"], true);
        let name = web::execute(&mut session, "? cName").expect("print");
        assert_eq!(name["output"].as_str().unwrap_or("").trim(), "Alice");
    }

    #[test]
    fn refresh_drops_the_loaded_cursor() {
        let mut session = session();
        web::execute(&mut session, "USE CUSTOMERS").expect("use");
        assert_eq!(web::state(&session)["loaded"], true);
        let after = web::refresh(&mut session);
        assert_eq!(after["loaded"], false);
    }

    #[test]
    fn web_do_runs_in_the_session() {
        let mut session = session();
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join("dialect")
            .join("do_include.dkt");
        let result = web::execute(&mut session, &format!("DO {}", path.display())).expect("do");
        assert_eq!(result["ok"], true);
        let answer = web::execute(&mut session, "? answer").expect("print");
        assert_eq!(answer["output"].as_str().unwrap_or("").trim(), "7");
    }

    #[test]
    fn web_do_accept_uses_the_input_hook() {
        let mut session = session();
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join("dialect")
            .join("do_accept.dkt");
        let result =
            crate::lang::exec::with_input_hook(Box::new(|_, _| Ok("hello".to_string())), || {
                web::execute(&mut session, &format!("DO {}", path.display()))
            })
            .expect("ACCEPT inside DO");
        assert_eq!(result["output"].as_str().unwrap_or("").trim(), "hello");
    }

    #[test]
    fn web_do_allows_writes_inside_the_script() {
        let mut session = session();
        web::execute(&mut session, "USE CUSTOMERS").expect("use");
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join("dialect")
            .join("do_forbidden.dkt");
        let result =
            web::execute(&mut session, &format!("DO {}", path.display())).expect("write inside DO");
        assert_eq!(result["ok"], true);
    }

    #[test]
    fn shell_allows_writes_and_handles_console_actions() {
        let mut session = session();
        web::execute(&mut session, "USE CUSTOMERS").expect("use");
        let written = web::execute(&mut session, "DELETE").expect("write");
        assert_eq!(written["ok"], true);
        assert_eq!(
            web::execute(&mut session, "BROWSE").expect("browse")["action"],
            "browse"
        );
        assert_eq!(
            web::execute(&mut session, "CLEAR").expect("clear")["action"],
            "clear"
        );
    }

    #[test]
    fn parses_proxy_url() {
        let upstream = Upstream::parse("http://127.0.0.1:8081").expect("parse");
        assert_eq!(upstream.host, "127.0.0.1");
        assert_eq!(upstream.port, 8081);
        assert!(Upstream::parse("https://example.com").is_err());
    }
}
