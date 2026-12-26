//! Interactive web shell: Browser + Terminal over one writable Docket session.

use crate::error::Result;
use crate::lang::{exec, parser};
use crate::repl::Shell;
use crate::session::Session;
use crate::store::MockStore;
use crate::wire::{FieldDef, FieldType};
use serde_json::{json, Value as Json};
use std::collections::{HashMap, HashSet};

pub fn execute(session: &mut Session, line: &str) -> Result<Json> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return Ok(json!({
            "ok": true, "output": "", "action": Json::Null, "session": state(session)
        }));
    }

    let upper = trimmed.to_ascii_uppercase();
    if upper == "CLEAR" || upper.starts_with("CLEAR ") {
        session.screen.clear();
        return Ok(json!({
            "ok": true, "output": "", "action": "clear", "session": state(session)
        }));
    }
    if upper == "BROWSE" || upper.starts_with("BROWSE ") {
        return Ok(json!({
            "ok": true, "output": "", "action": "browse", "session": state(session)
        }));
    }
    if upper == "HELP"
        || upper.starts_with("HELP ")
        || upper == ".HELP"
        || upper.starts_with(".HELP ")
    {
        return Ok(json!({
            "ok": true,
            "output": crate::repl::help_text(),
            "action": Json::Null,
            "session": state(session)
        }));
    }

    // Scripts and the file list use the existing Shell/script runner, but with a
    // read-only Shell. The real session is moved in and back so DO keeps the
    // terminal's work areas/variables.
    if crate::screen::handle_line(session, trimmed)? {
        return Ok(json!({
            "ok": true, "output": "", "action": Json::Null, "session": state(session)
        }));
    }

    if upper == "DO" || upper.starts_with("DO ") {
        return execute_via_shell(session, trimmed);
    }
    if upper == ".FILES" || upper.starts_with(".FILES ") {
        return execute_via_shell(session, trimmed);
    }
    if upper == ".STATUS" || upper.starts_with(".STATUS ") {
        return Ok(json!({
            "ok": true,
            "output": crate::repl::status_text(session),
            "action": Json::Null,
            "session": state(session)
        }));
    }

    let command = parser::parse(trimmed)?;
    let output = exec::execute(session, command)?;
    // A web shell has no implicit navigation step: after USE/SELECT/SET the
    // current record and row count should be readable immediately.
    if session.area().table.is_some() {
        exec::ensure_loaded(session)?;
    }
    Ok(json!({
        "ok": true, "output": output, "action": Json::Null, "session": state(session)
    }))
}

fn execute_via_shell(session: &mut Session, line: &str) -> Result<Json> {
    // Move the real session into a Shell just for the DO/.files call. The
    // placeholder never leaves this function; scripts therefore keep the
    // terminal's work areas/variables. ACCEPT/INPUT goes through the gateway's
    // prompt broker via the input hook.
    let placeholder = Session::new(Box::new(MockStore::demo()));
    let real = std::mem::replace(session, placeholder);
    let mut shell = Shell::new(real);
    let result = crate::repl::with_output_mirror(|| shell.run_line(line));
    let real = shell.session;
    *session = real;
    let result = result?;
    Ok(json!({
        "ok": true, "output": result.output, "action": Json::Null, "session": state(session)
    }))
}

/// Forget the loaded cursor so the next rows read re-scans the engine. Keeps
/// the table/order/filter; this is the web equivalent of re-reading a table
/// after another client inserted rows.
pub fn refresh(session: &mut Session) -> Json {
    let area = session.area_mut();
    area.cursor.loaded = false;
    area.cursor.pos = 0;
    area.cursor.found = false;
    state(session)
}

pub fn state(session: &Session) -> Json {
    let area = session.area();
    let columns: Vec<String> = area
        .table
        .as_ref()
        .map(|table| {
            table
                .fields
                .iter()
                .filter(|field| {
                    !(table.key.eq_ignore_ascii_case("ROWID")
                        && field.name.eq_ignore_ascii_case(&table.key))
                })
                .map(|field| field.name.clone())
                .collect()
        })
        .unwrap_or_default();
    json!({
        "table": area.table.as_ref().map(|table| table.table.clone()),
        "order": area.order.clone(),
        "filter": area.filter.as_ref().map(|expr| expr.render()),
        "deleted": session.set.deleted,
        "exact": session.set.exact,
        "heading": session.set.heading,
        "century": session.set.century,
        "talk": session.set.talk,
        "pos": area.cursor.pos,
        "count": area.cursor.rows.len(),
        "loaded": area.cursor.loaded,
        "columns": columns,
        "fields": area
            .table
            .as_ref()
            .map(|table| {
                table
                    .fields
                    .iter()
                    .map(|field| {
                        json!({
                            "name": field.name,
                            "type": field_type_name(field.field_type)
                        })
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default(),
        "indexes": area
            .table
            .as_ref()
            .map(|table| {
                table
                    .indexes
                    .iter()
                    .map(|index| {
                        json!({
                            "name": index.name,
                            "field": index.field,
                            "unique": index.unique,
                            "descending": index.descending
                        })
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default(),
        "authenticated": session.store.authenticated(),
        // null means the engine has no /v1/status (old build); do not pretend
        // the state is saved. Before login there is no engine token.
        "unsaved": if session.store.authenticated() {
            session.store.unsaved().ok()
        } else {
            None
        },
    })
}

fn field_type_name(field_type: FieldType) -> &'static str {
    match field_type {
        FieldType::Character => "character",
        FieldType::Numeric => "numeric",
        FieldType::Date => "date",
        FieldType::Logical => "logical",
        FieldType::Memo => "memo",
    }
}

fn visible_keys(session: &Session, table: &str, order: &str) -> Result<HashSet<String>> {
    let mut keys = HashSet::new();
    let mut after: Option<String> = None;
    loop {
        let page = session
            .store
            .scan(table, order, after.as_deref(), 500, false)?;
        keys.extend(page.rows.into_iter().map(|row| row.key));
        after = page.next;
        if after.is_none() {
            break;
        }
    }
    Ok(keys)
}

pub fn rows(session: &mut Session, params: &HashMap<String, String>) -> Result<Json> {
    let Some(def) = session.area().table.clone() else {
        return Ok(json!({
            "table": Json::Null, "columns": [], "rows": [], "offset": 0,
            "total": 0, "pos": 0, "order": "", "filter": Json::Null
        }));
    };
    exec::ensure_loaded(session)?;
    // The Browser always shows tombstones (marked); SET DELETE ON hides them
    // from Terminal commands, not from this grid. Temporarily load all rows and
    // restore the Terminal cursor afterwards.
    let saved_deleted = session.set.deleted;
    let saved_cursor = session.area().cursor.clone();
    let current_key = {
        let area = session.area();
        area.cursor
            .rows
            .get(area.cursor.pos)
            .map(|row| row.key.clone())
    };
    if saved_deleted {
        session.set.deleted = false;
        session.area_mut().cursor.loaded = false;
        exec::ensure_loaded(session)?;
        if let Some(key) = current_key.as_deref() {
            if let Some(pos) = session
                .area()
                .cursor
                .rows
                .iter()
                .position(|row| row.key == key)
            {
                session.area_mut().cursor.pos = pos;
            }
        }
    }

    let result = (|| -> Result<Json> {
        // Older engines omit the row `deleted` flag. Derive them by comparing with
        // the visible scan so the Browser can still mark tombstones.
        let table_name = def.table.clone();
        let fallback_deleted = {
            let area = session.area();
            if area
                .table
                .as_ref()
                .map(|table| table.deleted_count)
                .unwrap_or(0)
                > 0
                && !area.cursor.rows.iter().any(|row| row.deleted)
            {
                let order = if area.order.is_empty() {
                    "key"
                } else {
                    area.order.as_str()
                };
                Some(visible_keys(session, &table_name, order)?)
            } else {
                None
            }
        };

        let area = session.area();
        let total = area.cursor.rows.len();
        let limit = params
            .get("limit")
            .and_then(|value| value.parse::<usize>().ok())
            .unwrap_or(50)
            .clamp(1, 500);
        let offset = params
            .get("offset")
            .and_then(|value| value.parse::<usize>().ok())
            .unwrap_or_else(|| area.cursor.pos.saturating_sub(limit / 2))
            .min(total);
        let end = (offset + limit).min(total);

        // ROWID is the engine's internal auto key; the Browser already has a `#`
        // record number column. Hide ROWID there, but keep meaningful custom keys.
        let hide_rowid = def.key.eq_ignore_ascii_case("ROWID");
        let visible: Vec<&FieldDef> = def
            .fields
            .iter()
            .filter(|field| !(hide_rowid && field.name.eq_ignore_ascii_case(&def.key)))
            .collect();
        let columns: Vec<String> = visible.iter().map(|field| field.name.clone()).collect();
        let rows: Vec<Json> = (offset..end)
            .map(|index| {
                let row = &area.cursor.rows[index];
                let values: Vec<String> = visible
                    .iter()
                    .map(|field| {
                        if field.name.eq_ignore_ascii_case(&def.key) {
                            row.key.clone()
                        } else {
                            row.text(&field.name)
                        }
                    })
                    .collect();
                let deleted = row.deleted
                    || fallback_deleted
                        .as_ref()
                        .is_some_and(|keys| !keys.contains(&row.key));
                json!({ "recno": index + 1, "deleted": deleted, "values": values })
            })
            .collect();

        Ok(json!({
            "table": def.table,
            "columns": columns,
            "rows": rows,
            "offset": offset,
            "total": total,
            "pos": area.cursor.pos,
            "order": area.order,
            "filter": area.filter.as_ref().map(|expr| expr.render()),
        }))
    })();
    if saved_deleted {
        session.set.deleted = saved_deleted;
        session.area_mut().cursor = saved_cursor;
    }
    result
}

pub const FAVICON_SVG: &str = include_str!("../favicon.svg");

pub const HTML: &str = r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<title>Docket</title>
<link rel="icon" type="image/svg+xml" href="/favicon.svg">
<style>
  :root {
    --bg: #e9edf1; --panel: #ffffff; --panel-alt: #f6f8fa;
    --border: #d6dbe1; --border-strong: #c0c8d1;
    --line: #d6dbe1; --muted: #5f6d7b; --text: #1c2530;
    --accent: #175a8a; --accent-strong: #0e4670; --error: #b3261e;
    --mono: ui-monospace, 'Cascadia Mono', Consolas, 'Courier New', monospace;
    --sans: -apple-system, 'Segoe UI', Roboto, 'Helvetica Neue', Arial, sans-serif;
  }
  * { box-sizing: border-box; }
  body { margin: 0; background: var(--bg); color: var(--text); font: 13px/1.45 var(--sans); }
  header { position: relative; z-index: 101; display: flex; align-items: center; gap: 16px;
           padding: 9px 16px; background: linear-gradient(180deg, #274a66, #1a3349);
           color: #fff; }
  .brand { display: flex; align-items: center; gap: 10px; min-width: 0; }
  .brand-icon { width: 28px; height: 28px; border-radius: 6px; display: block; }
  .brand h1 { margin: 0; font-size: 15px; letter-spacing: .01em; color: #fff; }
  .brand-sub { margin: 0; font-size: 10.5px; letter-spacing: .09em; text-transform: uppercase;
               color: #b7ccdc; }
  nav { display: flex; gap: 4px; align-items: center; }
  nav button { font: inherit; padding: .35rem .8rem; border: 1px solid rgba(255,255,255,.22);
               background: rgba(255,255,255,.06); color: #e8f1f8; border-radius: 4px;
               cursor: pointer; }
  nav button:hover { background: rgba(255,255,255,.14); }
  nav button.active { background: #fff; border-color: #fff; color: var(--accent);
                      font-weight: 600; }
  #status { margin-left: auto; color: #c3d6e5; font: 11px var(--mono); }
  main { padding: 1rem; }
  #browser { background: var(--panel); border: 1px solid var(--border); border-radius: 6px;
             padding: .75rem; display: flex; flex-direction: column;
             min-height: calc(100vh - 7rem); }
  #browser th { background: var(--panel-alt); }
  #browser th.sortable { cursor: pointer; }
  #browser th.sorted { color: var(--accent); }
  .filter-row th { position: static; padding: .15rem .3rem; background: var(--panel-alt); }
  .filter-row input { width: 100%; min-width: 6ch; font: 11px var(--mono);
                      padding: .15rem .25rem; border: 1px solid var(--border);
                      border-radius: 3px; }
  #browser-statement { position: sticky; bottom: 0; z-index: 2; margin: .75rem 0 0;
                       padding: .55rem .7rem; background: var(--panel-alt);
                       border: 1px solid var(--border); border-radius: 4px;
                       font: 11px/1.45 var(--mono); color: #334;
                       white-space: pre-wrap; }
  #browser tr.deleted td { background: #fff4f4; color: #b3261e; font-style: italic; }
  .bar { display: flex; gap: .5rem; align-items: center; flex-wrap: wrap; margin-bottom: .75rem; }
  .bar button, .bar select, .bar input { font: inherit; padding: .3rem .5rem; }
  .set-switches { display: flex; align-items: center; gap: 10px; flex-wrap: wrap; margin-left: auto; }
  .set-switches > .set-label { font: 10px var(--mono); letter-spacing: .08em; color: var(--muted); }
  .toggle { display: inline-flex; align-items: center; gap: 5px; border: 0; background: none;
            padding: 0; cursor: pointer; color: var(--muted); font: 10px var(--mono); }
  .toggle-track { width: 28px; height: 15px; border-radius: 999px; background: #c4cbd3;
                  position: relative; transition: background .15s; flex: none; }
  .toggle-thumb { width: 11px; height: 11px; border-radius: 50%; background: #fff;
                  position: absolute; top: 2px; left: 2px; transition: transform .15s;
                  box-shadow: 0 1px 2px rgba(0,0,0,.25); }
  .toggle[aria-checked="true"] .toggle-track { background: #4caf50; }
  .toggle[aria-checked="true"] .toggle-thumb { transform: translateX(13px); }
  .toggle:hover .toggle-track { filter: brightness(.97); }
  table { border-collapse: collapse; width: 100%; font-variant-numeric: tabular-nums; }
  th, td { border-bottom: 1px solid var(--line); padding: .3rem .55rem; text-align: left; white-space: nowrap; }
  th { background: #f4f4f4; position: sticky; top: 0; }
  tbody tr.current { background: #eef4ff; }
  #terminal { display: flex; flex-direction: column; height: calc(100vh - 6rem); min-height: 0; }
  #log { display: none; }
  #term-screen-wrap { position: relative; flex: 1; min-height: 0; background: #000;
                      color: #ddd; overflow: auto; --screen-line: 1.15;
                      scrollbar-color: #5a6b7d #0d1117; }
  #term-screen-wrap::-webkit-scrollbar { width: 12px; height: 12px; }
  #term-screen-wrap::-webkit-scrollbar-thumb { background: #5a6b7d; border-radius: 6px; }
  #term-screen-wrap::-webkit-scrollbar-track { background: #0d1117; }
  #term-screen { margin: 0; padding: .5rem; box-sizing: border-box;
                 font: 14px ui-monospace, monospace; line-height: 1.15; white-space: pre;
                 min-height: 100%; }
  #term-form { position: absolute; left: 0; right: 0; margin: 0; height: 1.15em;
               font-size: 14px; }
  #term-form input { position: absolute; left: calc(.5rem + 8ch); right: .5rem;
                     top: 0; bottom: 0; margin: 0; padding: 0; border: 0; outline: 0;
                     background: #000; color: #fff; font: 14px ui-monospace, monospace; }
  #form-pane { flex: 1; border: 1px solid #555; background: #000; padding: .5rem;
               overflow: auto; color: #ddd; box-sizing: border-box; }
  #form-hint { color: #8ab4f8; margin-bottom: .5rem; }
  #form-screen { position: relative; font: 14px ui-monospace, monospace; line-height: 1.3;
                 white-space: pre; min-height: 65em; }
  #form-screen pre { margin: 0; }
  #form-screen input { position: absolute; z-index: 1; font: inherit; line-height: 1.3;
                       height: 1.3em; box-sizing: border-box; background: #000; color: #fff;
                       border: 1px solid #6cf; padding: 0 2px; margin: 0; }
  #form-screen input:focus { outline: 2px solid #ffd54f; outline-offset: 0; }
  #login { position: fixed; inset: 0; z-index: 100; background: var(--bg);
           display: flex; align-items: flex-start; justify-content: center;
           padding: 48px 20px; overflow: auto; }
  #login form { display: flex; flex-direction: column; gap: 12px; width: 100%;
                max-width: 420px; padding: 22px 24px 20px; background: var(--panel);
                color: var(--text); border: 1px solid var(--border); border-radius: 8px;
                box-shadow: 0 1px 2px rgba(20,35,50,.06), 0 8px 24px rgba(20,35,50,.07); }
  .login-head { display: flex; align-items: center; gap: 10px; }
  .login-mark { width: 36px; height: 36px; border-radius: 7px; display: block; }
  .login-head h2 { margin: 0; font-size: 18px; color: var(--text); }
  .login-engine { margin: 0; color: var(--muted); font-size: 11px; }
  .login-note { margin: 0; color: var(--muted); font-size: 12px; }
  .login-field { display: flex; flex-direction: column; gap: 4px; font-size: 12px; }
  .login-field span { font-weight: 600; }
  .login-field input { font: 13px var(--mono); padding: .45rem; border: 1px solid var(--border-strong);
                       border-radius: 4px; background: #fff; color: var(--text); }
  .login-field input:focus { outline: 2px solid #9ec8e8; border-color: var(--accent); }
  .login-submit { font: 600 13px var(--sans); padding: .55rem; background: var(--accent);
                  color: #fff; border: 0; border-radius: 4px; cursor: pointer; }
  .login-submit:hover { background: var(--accent-strong); }
  #login .err { color: var(--error); font-size: 12px; min-height: 1.2em; }
  .files-layout { display: flex; gap: .75rem; height: 65vh; min-height: 360px; }
  .file-sidebar { flex: 0 0 230px; width: 230px; border: 1px solid #555; overflow: auto;
                  background: #0d1117; padding: .25rem; box-sizing: border-box; }
  .file-item { display: flex; flex-direction: column; gap: .12rem; width: 100%;
               text-align: left; background: transparent; color: #d7dae0; border: 0;
               border-radius: 4px; padding: .45rem .55rem; cursor: pointer;
               font: 13px ui-monospace, monospace; overflow-wrap: anywhere; }
  .file-item small { color: #7f8c98; font-size: 11px; }
  .file-item:hover { background: #161b22; }
  .file-item.active { background: #1f2a3a; color: #fff; }
  .file-main { flex: 1; min-width: 0; display: flex; flex-direction: column; gap: .5rem; }
  .file-main .bar { margin-bottom: 0; }
  #file-key { width: 230px; font: 12px var(--mono); padding: .28rem .4rem; }
  #upload-key { width: 230px; font: 12px var(--mono); padding: .28rem .4rem; }
  #upload-row { border: 1px solid var(--border); border-radius: 4px; padding: .4rem;
                background: var(--panel); }
  #file-run:disabled { opacity: .45; cursor: not-allowed; }
  .editor-wrap { position: relative; height: 65vh; border: 1px solid #555;
                 background: #0d1117; box-sizing: border-box; }
  .file-main .editor-wrap { height: auto; flex: 1; min-height: 320px; }
  .editor-wrap:focus-within { border-color: #6cb6ff; }
  #highlight, #editor { position: absolute; inset: 0; width: 100%; height: 100%;
                        margin: 0; padding: .75rem; box-sizing: border-box; border: 0;
                        font: 14px ui-monospace, monospace; line-height: 1.45;
                        white-space: pre; tab-size: 4; }
  #highlight { z-index: 0; overflow: hidden; color: #d7dae0; pointer-events: none; }
  #editor { z-index: 1; resize: none; outline: none; background: transparent;
            color: transparent; -webkit-text-fill-color: transparent; caret-color: #fff;
            overflow: auto; }
  #editor::selection { background: rgba(110, 150, 255, .35); }
  #highlight .kw { color: #6cb6ff; font-weight: 600; }
  #highlight .fn { color: #d2a8ff; }
  #highlight .str { color: #ffb86c; }
  #highlight .num { color: #bd93f9; }
  #highlight .com { color: #7f8c98; font-style: italic; }
  #highlight .op { color: #ff7eb6; }
  .editor-wrap.plain #highlight { display: none; }
  .editor-wrap.plain #editor { color: #d7dae0; -webkit-text-fill-color: #d7dae0; }
  .muted { color: var(--muted); }
  .hidden { display: none !important; }
</style>
</head>
<body>
<div id="login" class="hidden">
  <form id="login-form">
    <div class="login-head">
      <img class="login-mark" src="/favicon.svg" alt="">
      <div>
        <h2>Sign in</h2>
        <p class="login-engine">Docket &middot; Patricia</p>
      </div>
    </div>
    <p class="login-note">Sign in to browse tables and run dBASE scripts.</p>
    <label class="login-field"><span>User</span>
      <input id="login-user" value="admin" autocomplete="username">
    </label>
    <label class="login-field"><span>Password</span>
      <input id="login-password" type="password" autocomplete="current-password">
    </label>
    <div id="login-error" class="err"></div>
    <button class="login-submit" type="submit">Sign in</button>
  </form>
</div>
<header>
  <div class="brand">
    <img class="brand-icon" src="/favicon.svg" alt="">
    <div>
      <h1>Docket</h1>
      <p class="brand-sub">dBASE terminal</p>
    </div>
  </div>
  <nav>
    <button id="tab-browser" class="active" type="button">Browser</button>
    <button id="tab-terminal" type="button">Terminal</button>
    <button id="tab-files" type="button">Files</button>
  </nav>
  <span id="status">interactive</span>
</header>
<main>
  <section id="browser">
    <div class="bar">
      <label>Table <select id="tables"></select></label>
      <button id="first" type="button">First</button>
      <button id="prev" type="button">Prev</button>
      <button id="next" type="button">Next</button>
      <button id="last" type="button">Last</button>
      <button id="refresh" type="button">Refresh</button>
      <label>Sort <select id="browser-sort"></select></label>
      <button id="browser-filter-clear" type="button">Clear filter</button>
      <span id="grid-status" class="muted"></span>
      <div id="set-toggles" class="set-switches" aria-label="SET switches"></div>
    </div>
    <table>
      <thead id="head"></thead>
      <tbody id="body"></tbody>
    </table>
    <pre id="browser-statement" hidden></pre>
  </section>
  <section id="terminal" class="hidden">
    <div id="log" class="hidden"></div>
    <div id="term-screen-wrap">
      <pre id="term-screen"></pre>
      <form id="term-form">
        <input id="command" autocomplete="off" autocapitalize="off" spellcheck="false"
               placeholder="">
      </form>
    </div>
    <div id="form-pane" class="hidden">
      <div id="form-hint">READ — TAB moves between fields; Enter ends READ</div>
      <div id="form-screen"></div>
    </div>
  </section>
  <section id="files" class="hidden">
    <div class="files-layout">
      <div id="file-list" class="file-sidebar" role="listbox"
           aria-label="Docket scripts"></div>
      <div class="file-main">
        <div class="bar">
          <label>Key <input id="file-key" autocomplete="off" spellcheck="false"
                            placeholder="scripts/name.dkt"></label>
          <button id="file-new" type="button">New</button>
          <button id="file-upload-button" type="button">Upload</button>
          <button id="file-save" type="button">Save</button>
          <button id="file-rename" type="button">Rename</button>
          <button id="file-delete" type="button">Delete</button>
          <button id="file-reload" type="button">Reload</button>
          <button id="file-run" type="button">Run</button>
          <span id="file-status" class="muted"></span>
        </div>
        <div id="upload-row" class="bar hidden">
          <label>File <input id="file-upload" type="file"></label>
          <label>As <input id="upload-key" autocomplete="off" spellcheck="false"
                            placeholder="server key, e.g. imports/data.csv"></label>
          <button id="upload-do" type="button">Upload</button>
          <button id="upload-cancel" type="button">Cancel</button>
          <span id="upload-status" class="muted"></span>
        </div>
        <div class="editor-wrap">
          <pre id="highlight" aria-hidden="true"></pre>
          <textarea id="editor" wrap="off" spellcheck="false" autocomplete="off"></textarea>
        </div>
      </div>
    </div>
  </section>
</main>
<script>
const $ = (id) => document.getElementById(id);
let state = null;
let tables = [];
let history = [];
let historyAt = 0;
let pendingPrompt = null;
let currentFile = '';
let filesLoaded = false;
let activeForm = null;
let submittingForm = false;
let browserFilters = {};
let lastBrowserTable = '';

async function api(path, options) {
  const response = await fetch(path, options);
  const body = await response.json().catch(() => ({ error: 'invalid JSON' }));
  if (!response.ok || body.error) {
    throw new Error(body.error || body.code || 'request failed');
  }
  return body;
}

function setTab(name) {
  const terminal = name === 'terminal';
  const files = name === 'files';
  $('browser').classList.toggle('hidden', name !== 'browser');
  $('terminal').classList.toggle('hidden', !terminal);
  $('files').classList.toggle('hidden', !files);
  $('tab-browser').classList.toggle('active', name === 'browser');
  $('tab-terminal').classList.toggle('active', terminal);
  $('tab-files').classList.toggle('active', files);
  if (terminal) {
    $('command').focus();
    $('term-screen-wrap').scrollTop = $('term-screen-wrap').scrollHeight;
  }
  if (files && !filesLoaded) loadFiles();
}

function renderState() {
  if (!state) return;
  const unsaved = state.unsaved === true
    ? '  [UNSAVED]'
    : state.unsaved === null ? '  [SAVE STATUS UNKNOWN]' : '';
  $('status').textContent = (state.table
    ? `${state.table}  ORDER ${state.order || '(none)'}  REC ${state.count ? state.pos + 1 : 0}/${state.count}` +
      (state.filter ? `  FILTER ${state.filter}` : '')
    : 'no table open') + unsaved;
  const sort = $('browser-sort');
  const indexes = state.indexes || [];
  sort.replaceChildren(
    new Option('Key order', ''),
    ...indexes.map((index) => new Option(index.field + ' (' + index.name + ')', index.name))
  );
  const order = (state.order || '').toLowerCase();
  const currentSort = indexes.find(
    (index) => index.name.toLowerCase() === order || index.field.toLowerCase() === order
  );
  sort.value = currentSort ? currentSort.name : '';
  sort.disabled = !state.table;
  const statement = $('browser-statement');
  if (state.table) {
    statement.hidden = false;
    statement.textContent =
      'USE ' + state.table + '\n' +
      'SET ORDER TO' + (state.order ? ' ' + state.order : '') + '\n' +
      'SET FILTER TO' + (state.filter ? ' ' + state.filter : '');
  } else {
    statement.hidden = true;
    statement.textContent = '';
  }
  const toggles = $('set-toggles');
  toggles.replaceChildren();
  const caption = document.createElement('span');
  caption.className = 'set-label';
  caption.textContent = 'SET';
  toggles.appendChild(caption);
  for (const [key, label] of [
    ['deleted', 'DELETE'], ['exact', 'EXACT'], ['talk', 'TALK'],
    ['heading', 'HEADING'], ['century', 'CENTURY']
  ]) {
    const on = state[key] === true;
    const button = document.createElement('button');
    button.type = 'button';
    button.className = 'toggle';
    button.setAttribute('role', 'switch');
    button.setAttribute('aria-checked', on ? 'true' : 'false');
    button.setAttribute('aria-label', 'SET ' + label);
    button.title = 'SET ' + label + ': ' + (on ? 'ON' : 'OFF') + ' — click to toggle';
    const text = document.createElement('span');
    text.textContent = label;
    const track = document.createElement('span');
    track.className = 'toggle-track';
    const thumb = document.createElement('span');
    thumb.className = 'toggle-thumb';
    track.appendChild(thumb);
    button.append(text, track);
    button.addEventListener('click', () => {
      void execute('SET ' + label + ' ' + (on ? 'OFF' : 'ON'), false);
    });
    toggles.appendChild(button);
  }
}

async function browserCommand(line) {
  try {
    await api('/api/execute', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ line })
    });
    await refresh();
  } catch (error) {
    $('grid-status').textContent = 'browser error: ' + error.message;
  }
}

function docketQuote(value) {
  return '"' + value.replace(/"/g, '""') + '"';
}

function filterClause(column, raw) {
  const value = raw.trim();
  if (!value) return '';
  const field = (state.fields || []).find(
    (candidate) => candidate.name.toLowerCase() === column.toLowerCase()
  ) || { name: column, type: 'character' };
  const type = (field.type || 'character').toLowerCase();
  if (type === 'character' || type === 'memo') {
    return 'UPPER(' + field.name + ') $ UPPER(' + docketQuote(value) + ')';
  }
  if (type === 'date') {
    return field.name + ' = ' + docketQuote(value);
  }
  if (type === 'numeric') {
    if (/^[<>]=?\s*-?\d/.test(value)) return field.name + ' ' + value;
    if (!Number.isFinite(Number(value))) return null;
    return field.name + ' = ' + value;
  }
  if (type === 'logical') {
    const upper = value.toUpperCase();
    if (['T', 'TRUE', 'Y', '1'].includes(upper)) return field.name + ' = .T.';
    if (['F', 'FALSE', 'N', '0'].includes(upper)) return field.name + ' = .F.';
    return null;
  }
  return field.name + ' $ ' + docketQuote(value);
}

async function applyBrowserFilters() {
  const parts = [];
  for (const [column, raw] of Object.entries(browserFilters)) {
    const clause = filterClause(column, raw);
    if (clause === null) {
      $('grid-status').textContent = 'Invalid filter for ' + column;
      return;
    }
    if (clause) parts.push(clause);
  }
  await browserCommand(
    'SET FILTER TO' + (parts.length ? ' ' + parts.join(' .AND. ') : '')
  );
}

async function refresh() {
  state = await api('/api/session');
  if (state.table !== lastBrowserTable) {
    browserFilters = {};
    lastBrowserTable = state.table;
  }
  renderState();
  if (!state.table) {
    $('head').replaceChildren();
    $('body').replaceChildren();
    $('grid-status').textContent = '';
    return;
  }
  const data = await api('/api/session/rows?limit=50');
  // Browser is an all-rows view; use its totals/current row for the status line.
  state.count = data.total;
  state.pos = data.pos;
  renderState();
  $('grid-status').textContent = `${data.offset + 1}-${data.offset + data.rows.length} of ${data.total}`;
  const indexes = state.indexes || [];
  const order = (state.order || '').toLowerCase();
  const headRow = document.createElement('tr');
  const numberHead = document.createElement('th');
  numberHead.textContent = '#';
  headRow.appendChild(numberHead);
  for (const column of data.columns) {
    const th = document.createElement('th');
    th.textContent = column;
    const index = indexes.find(
      (candidate) => candidate.field.toLowerCase() === column.toLowerCase()
    );
    const current = index &&
      (order === index.name.toLowerCase() || order === column.toLowerCase());
    if (index) {
      th.classList.add('sortable');
      th.title = 'Sort by ' + column;
      th.addEventListener('click', () => {
        void browserCommand('SET ORDER TO ' + index.name);
      });
    } else {
      th.title = 'No index on ' + column;
    }
    if (current) {
      th.classList.add('sorted');
      th.textContent = column + ' ▲';
    }
    headRow.appendChild(th);
  }
  const filterRow = document.createElement('tr');
  filterRow.className = 'filter-row';
  filterRow.appendChild(document.createElement('th'));
  for (const column of data.columns) {
    const th = document.createElement('th');
    const input = document.createElement('input');
    input.type = 'text';
    input.className = 'col-filter';
    input.placeholder = 'filter';
    input.title = 'Filter ' + column + ' (Enter applies)';
    input.value = browserFilters[column] || '';
    input.addEventListener('input', () => {
      browserFilters[column] = input.value;
    });
    input.addEventListener('keydown', (event) => {
      if (event.key === 'Enter') {
        event.preventDefault();
        void applyBrowserFilters();
      }
    });
    th.appendChild(input);
    filterRow.appendChild(th);
  }
  $('head').replaceChildren(headRow, filterRow);
  $('body').replaceChildren(...data.rows.map((row) => {
    const tr = document.createElement('tr');
    tr.classList.toggle('current', row.recno === data.pos + 1);
    tr.classList.toggle('deleted', row.deleted === true);
    const number = document.createElement('td');
    number.textContent = row.deleted === true ? row.recno + ' *' : row.recno;
    tr.appendChild(number);
    for (const value of row.values) {
      const td = document.createElement('td');
      td.textContent = value === null || value === undefined ? '' : String(value);
      tr.appendChild(td);
    }
    return tr;
  }));
}

const DOCKET_KEYWORDS = new Set((
  'SET USE SELECT CLOSE DATABASES ALIAS INDEX ORDER FILTER GO TOP BOTTOM SKIP ' +
  'SEEK LOCATE CONTINUE LIST DISPLAY FIELDS FOR WHILE OFF ALL APPEND BLANK ' +
  'REPLACE DELETE RECALL STORE TO ACCEPT INPUT READ CLEAR IF ELSE ENDIF DO CASE ' +
  'OTHERWISE ENDCASE ENDDO EXIT LOOP RETURN PROCEDURE PRIVATE PARAMETERS SUM ' +
  'COUNT AVERAGE TOTAL SORT SAY GET PICTURE RANGE BROWSE CREATE STRUCTURE ' +
  'EXTENDED FROM ZAP ERASE ON INTO TAG WITH UNIQUE DESCENDING ADDITIVE ' +
  'TALK CENTURY EXACT DELETED HEADING SAFETY STATUS SCOREBOARD DATE'
).split(/\s+/));
const DOCKET_FUNCTIONS = new Set((
  'UPPER LOWER TRIM LTRIM RTRIM LEN SUBSTR LEFT RIGHT AT STR VAL IIF MAX MIN ' +
  'RECNO RECCOUNT FOUND DELETED BOF EOF TABLEEXISTS TABLEXISTS SPACE REPLICATE ' +
  'EMPTY DATE DTOC INKEY FILE'
).split(/\s+/));
const DOCKET_OPS = new Set(['<=', '>=', '<>', '!=', '==', '+', '-', '*', '/', '=',
  '<', '>', '(', ')', ',', ';', ':']);

function escapeHtml(text) {
  return text.replace(/[&<>"]/g, (ch) => ({
    '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;'
  }[ch]));
}

function highlightLine(line) {
  if (/^\s*\*/.test(line)) return '<span class="com">' + escapeHtml(line) + '</span>';
  const token = /"(?:[^"]|"")*"|'(?:[^']|'')*'|&&.*$|\.[A-Za-z]+\.|\b\d+(?:\.\d+)?\b|[A-Za-z_][A-Za-z0-9_]*|<=|>=|<>|!=|==|[+\-*/=<>(),;:]/g;
  let html = '';
  let last = 0;
  let match;
  while ((match = token.exec(line))) {
    html += escapeHtml(line.slice(last, match.index));
    const text = match[0];
    const upper = text.toUpperCase();
    let cls = '';
    if (text.startsWith('&&')) cls = 'com';
    else if (text[0] === '"' || text[0] === "'") cls = 'str';
    else if (text.startsWith('.')) cls = 'kw';
    else if (/^\d/.test(text)) cls = 'num';
    else if (/^[A-Za-z_]/.test(text)) {
      if (DOCKET_KEYWORDS.has(upper)) cls = 'kw';
      else if (DOCKET_FUNCTIONS.has(upper)) cls = 'fn';
    } else if (DOCKET_OPS.has(text)) cls = 'op';
    html += cls ? '<span class="' + cls + '">' + escapeHtml(text) + '</span>' : escapeHtml(text);
    last = match.index + text.length;
  }
  html += escapeHtml(line.slice(last));
  return html;
}

function highlight(code) {
  const lines = code.split('\n');
  let html = lines.map(highlightLine).join('\n');
  if (code.endsWith('\n')) html += ' ';
  return html;
}

function syncEditorScroll() {
  const editor = $('editor');
  const view = $('highlight');
  if (editor.closest('.editor-wrap').classList.contains('plain')) return;
  view.scrollTop = editor.scrollTop;
  view.scrollLeft = editor.scrollLeft;
}

function syncEditor() {
  const editor = $('editor');
  const view = $('highlight');
  const wrap = editor.closest('.editor-wrap');
  const isScript = currentFile.toLowerCase().endsWith('.dkt');
  wrap.classList.toggle('plain', !isScript);
  if (!isScript) {
    view.textContent = '';
    return;
  }
  view.innerHTML = highlight(editor.value);
  syncEditorScroll();
}

function setActiveFile() {
  for (const item of $('file-list').children) {
    item.classList.toggle('active', item.dataset.key === currentFile);
  }
}

function isScriptFile(key) {
  return key.toLowerCase().endsWith('.dkt');
}

function inferContentType(key) {
  const lower = key.toLowerCase();
  if (lower.endsWith('.csv')) return 'text/csv; charset=utf-8';
  if (lower.endsWith('.json')) return 'application/json';
  if (lower.endsWith('.md')) return 'text/markdown; charset=utf-8';
  return 'text/plain; charset=utf-8';
}

function freshFileKey() {
  const keys = [...$('file-list').children].map((item) => item.dataset.key);
  if (!keys.includes('scripts/new.dkt')) return 'scripts/new.dkt';
  for (let i = 2; ; i += 1) {
    const key = 'scripts/new-' + i + '.dkt';
    if (!keys.includes(key)) return key;
  }
}

async function loadFiles(selectKey) {
  try {
    const data = await api('/api/files');
    const files = data.files;
    const wanted = selectKey && files.some((file) => file.key === selectKey)
      ? selectKey
      : (files.length ? files[0].key : '');
    $('file-list').replaceChildren(...files.map((file) => {
      const button = document.createElement('button');
      button.type = 'button';
      button.className = 'file-item';
      button.dataset.key = file.key;
      const name = document.createElement('span');
      name.textContent = file.key;
      const version = document.createElement('small');
      version.textContent = 'v' + file.version;
      button.append(name, version);
      button.addEventListener('click', () => openFile(file.key));
      return button;
    }));
    if (wanted) {
      await openFile(wanted);
    } else {
      currentFile = '';
      setActiveFile();
      $('file-key').value = '';
      $('editor').value = '';
      $('file-run').disabled = true;
      syncEditor();
      $('file-status').textContent = 'no server files';
    }
    filesLoaded = true;
  } catch (error) {
    $('file-status').textContent = 'files error: ' + error.message;
  }
}

async function openFile(key) {
  try {
    const data = await api('/api/files/content?key=' + encodeURIComponent(key));
    currentFile = key;
    setActiveFile();
    $('file-key').value = key;
    $('file-run').disabled = !isScriptFile(key);
    $('editor').value = data.content;
    syncEditor();
    $('file-status').textContent = key + '  v' + (data.version ?? '?');
  } catch (error) {
    $('file-status').textContent = 'load error: ' + error.message;
  }
}

async function saveFile() {
  if (!currentFile) {
    $('file-status').textContent = 'No file selected — use New or Upload.';
    return;
  }
  $('file-status').textContent = 'saving…';
  try {
    const result = await api('/api/files/content', {
      method: 'PUT',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        key: currentFile,
        content: $('editor').value,
        contentType: inferContentType(currentFile),
        note: 'web editor'
      })
    });
    $('file-status').textContent = currentFile + '  saved v' + result.version;
    await loadFiles(currentFile);
  } catch (error) {
    $('file-status').textContent = 'save error: ' + error.message;
  }
}

async function newFile() {
  const typed = $('file-key').value.trim();
  const key = typed && typed !== currentFile ? typed : freshFileKey();
  $('file-status').textContent = 'creating ' + key + '…';
  try {
    await api('/api/files', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ key, content: '', contentType: inferContentType(key) })
    });
    await loadFiles(key);
    $('editor').focus();
  } catch (error) {
    $('file-status').textContent = 'create error: ' + error.message;
  }
}

async function renameFile() {
  if (!currentFile) {
    $('file-status').textContent = 'No file selected.';
    return;
  }
  const to = $('file-key').value.trim();
  if (!to || to === currentFile) {
    $('file-status').textContent = 'Change the Key field to rename.';
    return;
  }
  $('file-status').textContent = 'renaming…';
  try {
    await api('/api/files/rename', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ from: currentFile, to })
    });
    await loadFiles(to);
  } catch (error) {
    $('file-status').textContent = 'rename error: ' + error.message;
  }
}

let deleteArmed = false;
let deleteTimer = null;
async function deleteFile() {
  if (!currentFile) {
    $('file-status').textContent = 'No file selected.';
    return;
  }
  if (!deleteArmed) {
    deleteArmed = true;
    $('file-delete').textContent = 'Confirm delete';
    $('file-status').textContent = 'Click Confirm delete to remove ' + currentFile;
    clearTimeout(deleteTimer);
    deleteTimer = setTimeout(() => {
      deleteArmed = false;
      $('file-delete').textContent = 'Delete';
    }, 5000);
    return;
  }
  clearTimeout(deleteTimer);
  deleteArmed = false;
  $('file-delete').textContent = 'Delete';
  $('file-status').textContent = 'deleting…';
  try {
    await api('/api/files/content?key=' + encodeURIComponent(currentFile), { method: 'DELETE' });
    await loadFiles();
  } catch (error) {
    $('file-status').textContent = 'delete error: ' + error.message;
  }
}

function showUpload() {
  $('upload-row').classList.remove('hidden');
  $('file-upload').value = '';
  $('upload-key').value = '';
  $('upload-status').textContent = '';
  $('file-upload').focus();
}

function hideUpload() {
  $('upload-row').classList.add('hidden');
  $('upload-status').textContent = '';
}

function uploadTarget(name) {
  if (name.toLowerCase().endsWith('.dkt')) return 'scripts/' + name;
  if (name.toLowerCase().endsWith('.csv')) return 'imports/' + name;
  return 'uploads/' + name;
}

async function uploadFile() {
  const file = $('file-upload').files[0];
  const key = $('upload-key').value.trim();
  if (!file) {
    $('upload-status').textContent = 'Choose a file first.';
    return;
  }
  if (!key) {
    $('upload-status').textContent = 'Enter the server key.';
    return;
  }
  $('upload-status').textContent = 'uploading…';
  try {
    const content = await file.text();
    await api('/api/files', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ key, content, contentType: file.type || inferContentType(key) })
    });
    hideUpload();
    await loadFiles(key);
  } catch (error) {
    $('upload-status').textContent = 'upload error: ' + error.message;
  }
}

async function loadTables() {
  const data = await api('/api/tables');
  tables = data.tables;
  $('tables').replaceChildren(...tables.map((name) => {
    const option = document.createElement('option');
    option.value = name;
    option.textContent = name;
    return option;
  }));
  if (state && state.table) $('tables').value = state.table;
}

async function sleep(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

function renderTerminal() {
  const lines = [];
  for (const child of $('log').children) {
    const text = child.textContent || '';
    for (const part of text.split('\n')) {
      if (!part.length) {
        lines.push('');
      } else {
        // The web terminal is wider than the 50x80 form screen. Wrap at a
        // generous 160 columns; the pane itself scrolls both axes when needed.
        for (let i = 0; i < part.length; i += 160) lines.push(part.slice(i, i + 160));
      }
    }
  }
  // Keep terminal scrollback so a long LIST does not appear to erase earlier
  // output. Forms still replace this pane with the fixed 50x80 screen.
  const visible = lines.slice(-5000);
  const promptRow = visible.length;
  $('term-screen').textContent = visible.join('\n') + (visible.length ? '\n' : '') + 'Docket> ';
  // The command input is on the prompt line, immediately after the output, not
  // pinned to the bottom of the 50-row screen.
  $('term-form').style.top = `calc(0.5rem + ${promptRow * 1.15}em)`;
  const wrap = $('term-screen-wrap');
  wrap.scrollTop = wrap.scrollHeight;
}

function showForm(form) {
  activeForm = form;
  const screen = $('form-screen');
  const pre = document.createElement('pre');
  pre.textContent = (form.rows || []).join('\n');
  screen.replaceChildren(pre);
  for (const field of form.fields || []) {
    const input = document.createElement('input');
    input.type = 'text';
    input.value = (field.value || '').replace(/\s+$/, '');
    input.dataset.var = field.var;
    input.title = field.var;
    input.setAttribute('aria-label', field.var);
    input.autocomplete = 'off';
    input.spellcheck = false;
    input.style.left = field.col + 'ch';
    input.style.top = (field.row * 1.3) + 'em';
    input.style.width = 'calc(' + Math.max(1, field.width || 10) + 'ch + 8px)';
    input.addEventListener('focus', () => {
      // SPACE()-initialized variables used to leave the caret at the end of
      // padding, in the middle of the field. Select so typing replaces cleanly.
      input.select();
      $('form-hint').textContent =
        'READ — editing ' + field.var + ' · TAB moves between fields · Enter ends READ';
    });
    input.addEventListener('keydown', (event) => {
      if (event.key === 'Enter') {
        event.preventDefault();
        // A held Enter must not auto-submit the next READ form.
        if (event.repeat) return;
        submitForm();
      }
    });
    screen.appendChild(input);
  }
  $('term-screen-wrap').classList.add('hidden');
  $('form-pane').classList.remove('hidden');
  $('form-hint').textContent = 'READ — TAB moves between fields; Enter ends READ';
  const first = screen.querySelector('input');
  if (first) first.focus();
}

async function submitForm() {
  if (!activeForm || submittingForm) return;
  submittingForm = true;
  const inputs = [...$('form-screen').querySelectorAll('input')];
  for (const input of inputs) input.disabled = true;
  const values = {};
  for (const input of inputs) values[input.dataset.var] = input.value;
  try {
    await api('/api/input', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ values })
    });
    submittingForm = false;
    hideForm();
  } catch (error) {
    submittingForm = false;
    for (const input of inputs) input.disabled = false;
    $('form-hint').textContent = 'Error: ' + error.message;
    const first = $('form-screen').querySelector('input');
    if (first) first.focus();
  }
}

function hideForm() {
  if (!activeForm) return;
  activeForm = null;
  $('form-pane').classList.add('hidden');
  $('term-screen-wrap').classList.remove('hidden');
  $('form-screen').replaceChildren();
  renderTerminal();
}

async function execute(line, echo) {
  if (!line.trim()) return;
  if (echo !== false) {
    const command = document.createElement('div');
    command.className = 'cmd';
    command.textContent = 'Docket> ' + line;
    $('log').appendChild(command);
  }
  let running = true;
  let shownOutput = '';
  const prompts = (async () => {
    while (running) {
      await sleep(120);
      try {
        const pending = await api('/api/pending');
        const pendingValue = pending.pending;
        const live = pendingValue ? (pendingValue.output || '') : '';
        if (live.length > shownOutput.length) {
          const out = document.createElement('div');
          out.textContent = live.slice(shownOutput.length).replace(/\n$/, '');
          $('log').appendChild(out);
          shownOutput = live;
        }
        if (pendingValue && pendingValue.form && !activeForm) {
          showForm(pendingValue.form);
        } else if (pendingValue && pendingValue.prompt && !pendingPrompt) {
          pendingPrompt = pendingValue;
          const prompt = document.createElement('div');
          prompt.className = 'prompt';
          prompt.id = 'prompt-line';
          prompt.textContent = pendingValue.prompt;
          $('log').appendChild(prompt);
          $('command').placeholder = 'Answer…';
          $('command').focus();
          $('log').scrollTop = $('log').scrollHeight;
        }
      } catch (_) {
        // The execute may have finished between polls; the loop ends below.
      }
    }
  })();
  try {
    const result = await api('/api/execute', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ line })
    });
    if (result.output) {
      const delta = result.output.length >= shownOutput.length
        ? result.output.slice(shownOutput.length)
        : result.output;
      if (delta.trim()) {
        const out = document.createElement('div');
        out.textContent = delta.replace(/\n$/, '');
        $('log').appendChild(out);
      }
    }
    if (result.action === 'clear') $('log').replaceChildren();
    if (result.action === 'browse') setTab('browser');
    await refresh();
    if (state && state.table) $('tables').value = state.table;
  } catch (error) {
    const out = document.createElement('div');
    out.className = 'err';
    out.textContent = 'Error: ' + error.message;
    $('log').appendChild(out);
  }
  running = false;
  pendingPrompt = null;
  hideForm();
  $('command').placeholder = '';
  await prompts;
  $('log').scrollTop = $('log').scrollHeight;
}

$('tab-browser').addEventListener('click', () => setTab('browser'));
$('tab-terminal').addEventListener('click', () => setTab('terminal'));
$('tab-files').addEventListener('click', () => setTab('files'));
$('editor').addEventListener('input', syncEditor);
$('editor').addEventListener('scroll', syncEditorScroll);
$('file-reload').addEventListener('click', () => {
  if (currentFile) openFile(currentFile);
});
$('file-save').addEventListener('click', saveFile);
$('file-new').addEventListener('click', newFile);
$('file-rename').addEventListener('click', renameFile);
$('file-delete').addEventListener('click', deleteFile);
$('file-upload-button').addEventListener('click', showUpload);
$('upload-cancel').addEventListener('click', hideUpload);
$('upload-do').addEventListener('click', uploadFile);
$('file-upload').addEventListener('change', () => {
  const file = $('file-upload').files[0];
  if (file) $('upload-key').value = uploadTarget(file.name);
  $('upload-status').textContent = '';
});
$('file-key').addEventListener('keydown', (event) => {
  if (event.key === 'Enter') {
    event.preventDefault();
    if (currentFile) renameFile();
    else newFile();
  }
});
$('file-run').addEventListener('click', async () => {
  if (!currentFile || !isScriptFile(currentFile)) return;
  setTab('terminal');
  await execute('DO ' + currentFile);
});
$('tables').addEventListener('change', () => execute('USE ' + $('tables').value));
$('browser-sort').addEventListener('change', () => {
  const value = $('browser-sort').value;
  void browserCommand(value ? 'SET ORDER TO ' + value : 'SET ORDER TO');
});
$('browser-filter-clear').addEventListener('click', () => {
  browserFilters = {};
  void browserCommand('SET FILTER TO');
});
$('first').addEventListener('click', () => execute('GO TOP', false));
$('prev').addEventListener('click', () => execute('SKIP -50', false));
$('next').addEventListener('click', () => execute('SKIP 50', false));
$('last').addEventListener('click', () => execute('GO BOTTOM', false));
$('refresh').addEventListener('click', async () => {
  try {
    state = await api('/api/session/refresh', { method: 'POST' });
    await refresh();
  } catch (error) {
    $('status').textContent = 'error: ' + error.message;
  }
});
$('term-form').addEventListener('submit', async (event) => {
  event.preventDefault();
  const line = $('command').value;
  $('command').value = '';
  if (pendingPrompt) {
    const prompt = $('prompt-line');
    if (prompt) {
      prompt.textContent += line;
      prompt.removeAttribute('id');
    }
    pendingPrompt = null;
    $('command').placeholder = '';
    try {
      await api('/api/input', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ value: line })
      });
    } catch (error) {
      const out = document.createElement('div');
      out.className = 'err';
      out.textContent = 'Error: ' + error.message;
      $('log').appendChild(out);
    }
    return;
  }
  if (!line.trim()) return;
  history.push(line);
  historyAt = history.length;
  await execute(line);
});
$('command').addEventListener('keydown', (event) => {
  if (event.key === 'ArrowUp' && history.length) {
    event.preventDefault();
    historyAt = Math.max(0, historyAt - 1);
    $('command').value = history[historyAt] || '';
  } else if (event.key === 'ArrowDown' && history.length) {
    event.preventDefault();
    historyAt = Math.min(history.length, historyAt + 1);
    $('command').value = history[historyAt] || '';
  }
});

new MutationObserver(renderTerminal).observe($('log'), {
  childList: true,
  subtree: true,
  characterData: true
});
renderTerminal();

async function startApp() {
  state = await api('/api/session');
  if (!state.authenticated) {
    $('status').textContent = 'login required';
    $('login').classList.remove('hidden');
    if (!$('login-user').value) $('login-user').value = 'admin';
    $('login-password').focus();
    return;
  }
  $('login').classList.add('hidden');
  await loadTables();
  await loadFiles();
  if (!state.table && tables.length) {
    await execute('USE ' + tables[0], false);
  } else {
    await refresh();
  }
}

$('login-form').addEventListener('submit', async (event) => {
  event.preventDefault();
  $('login-error').textContent = '';
  try {
    await api('/api/login', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        user: $('login-user').value,
        password: $('login-password').value
      })
    });
    $('login-password').value = '';
    await startApp();
  } catch (error) {
    $('login-error').textContent = error.message;
  }
});

startApp().catch((error) => {
  $('status').textContent = 'error: ' + error.message;
});
</script>
</body>
</html>
"#;
