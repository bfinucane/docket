# Docket

A dBASE III/IV-compatible command-line client for Patricia's record-table wire.

**Status:** M0 scaffold + M1 wire client (builds and tests offline). The engine-side wire is
[handoff 032](../contract/handoffs/032-engine-record-table-wire.md) (PROPOSED; implemented in a
dev build at engine `ea1ffa5`, not promoted). No engine code is touched by this project. Docket
consumes that wire; it does not reach around it into cubes.

**Decisions:**

- **Rust** — one binary, blocking I/O, no async in the first cut.
- **dBASE III/IV core** — not FoxPro, not byte-level `.DBF` compatibility. See
  [DIALECT.md](DIALECT.md).
- **Independent project** — the language, session, presentation and tests live here. Any database
  addition Docket needs (a wire route, a row shape, an index capability) goes to the Patricia
  session as a follow-up handoff, never as a local patch to the engine.

## What it is

A dot-prompt command window: `USE`, `LIST`, `GO`, `SKIP`, `APPEND BLANK`, `REPLACE`, `DELETE`,
`SET ORDER`, `SEEK`, `SET RELATION`, `LOCATE`, `SUM`, … over the record-table API, with dBASE-style
output and errors. `BROWSE` (full-screen grid) is a later milestone.

## Status

- **M0 scaffold — done.** Binary, args, `.tables`/`.structure`/`.status`/`.help`/`.quit`,
  `TableStore` + `MockStore`, transcript harness.
- **M1 wire client — done.** `HttpStore` speaks the engine's `/v1/tables` routes at
  `ea1ffa5`: discovery, describe, scan/seek with opaque cursors, append/merge,
  delete/recall, index create/drop, and `POST /v1/login` bearer auth. Verified against a
  private dev engine and against the promoted 8080 release with an admin token (throwaway
  `DOCKET_SMOKE` table, dropped; nothing saved).
- **M1b read path — done.** `USE`/`SELECT`/`CLOSE`, `LIST`/`DISPLAY` with `FIELDS`/`FOR`/`WHILE`/
  `OFF` and scopes, `GO`/`SKIP`, `SET ORDER`/`FILTER`/`DELETED`/`EXACT`/`HEADING`/`CENTURY`/`TALK`,
  `SEEK`, `LOCATE`/`CONTINUE`, `?`/`??`, with expression evaluation.
- **M1b write path — done.** `APPEND BLANK`, `REPLACE` (field/`WITH` assignments, scope/`FOR`),
  `DELETE`/`RECALL` (scope/`FOR`), over the wire's append/merge/delete/recall.
- **M1b relations — done.** `SET RELATION TO <field> INTO <alias>` and `alias->field` in
  expressions. One field-keyed relation per area; the child is looked up through its loaded
  rows or a scan (no `SET SKIP` yet).
- **M1b aggregates — done.** `SUM`/`AVERAGE`/`COUNT` over the current filter/scope, with
  `TO <var>` memory variables.
- **M1b scripts — done.** `.dkt` interpreter with `IF`/`ELSE`/`ENDIF`, `DO WHILE`/`ENDDO`,
  `EXIT`/`LOOP`/`RETURN`, `STORE`/`<var> = <expr>`, and `DO <file>` (nested, max depth 16).
- **BROWSE — done (raw-key + paged).** Raw-key full-screen via `crossterm`
  (arrows/PageUp/PageDown/Home/End/Q/Ctrl-C), with `E` editing the selected row's field:
  it drops to a prompt, merges through the wire, reloads, re-selects the row, and re-enters
  the alternate screen. The footer shows the filter and `SET DELETED`. `BROWSE PAGED` keeps
  the dependency-free line-command fallback with the same edit path.
- **Gateway — done (interactive, writable).** `--serve <port>` exposes the record tables as
  JSON/CSV and a small browser; CORS `*`; binds `127.0.0.1` by default. Optional `/v1/*`
  pass-through to the engine. One writable session; `/api/pending` + `/api/input` carry
  `ACCEPT`/`INPUT` answers back into a blocked execute. Live-smoked against 8080 on a
  temporary port (prompt flow + a customer write) and stopped.
- **Demo data (in memory, 2026-12-13):** shared 8080 CUSTOMERS=3, ORDERS=4, with
  `CUSTOMERS_CITY`/`ORDERS_CUSTNO` indexes; not saved.
- **Interactive, writable web shell — done.** `/` is two tabs over one in-process Docket session:
  Browser (table picker, paged grid, current row, per-column filters, indexed sort, and a
  bottom bar showing the equivalent `USE` / `SET ORDER TO` / `SET FILTER TO` statements;
  the auto `ROWID` key column is hidden because `#` is already the record number, while
  custom keys stay) and Terminal
  (`/api/execute`, `?`/`LIST`, `USE`/`SET`/`SEEK`, `BROWSE` switches tabs, `CLEAR` clears the
  console, `DO scripts/...` runs a Patricia-hosted script, `.files [prefix]` lists it). Writes
  execute; `ACCEPT`/`INPUT` appear inline in the terminal and are answered on the same input line.
  `/api/session` and `/api/session/rows` share the terminal's cursor; `POST
  /api/session/refresh` / Refresh button re-reads after external writes.
  The status line shows `[UNSAVED]` from Patricia's `GET /v1/status` (new engine builds; the
  old shared 8080 lacks it, so the marker is absent there).
- **Live 8080:** relation and aggregate transcripts run against the promoted server with
  `--user admin` + `DOCKET_PASSWORD` on temporary tables (`DOCKET_REL_PARENT`,
  `DOCKET_REL_CHILD`), then the tables are dropped; nothing is saved. `--user`/`DOCKET_USER`
  and `--password`/`DOCKET_PASSWORD` (or `--token`/`DOCKET_TOKEN`) are the auth paths.
- **Next:** start the gateway against 8080, seed a small demo table, then point another
  component/consumer at the JSON/CSV URLs. Later: `INDEX ON`/`DELETE TAG`, `SET SKIP`,
  `TOTAL ON`, `SORT TO`.
- **Patricia metadata access + Files editor — done.** `TableStore` lists/reads/writes
  `/v1/files`; `.files [prefix]` lists keys and `DO scripts/...` prefers the Patricia key, then
  falls back to a local file. The web UI Files tab is the server-file manager: left sidebar
  lists every Patricia file (name + version), editor on the right, and New / Upload / Save /
  Rename / Delete / Reload / Run. Upload creates a new key (no overwrite; duplicate returns
  409); New creates an empty key; Rename copies then deletes with rollback; Delete is a
  two-click inline confirmation. `.dkt` files get syntax highlighting and Run; other files are
  plain text. Uploads are read as UTF-8 text (`scripts/` for `.dkt`, `imports/` for `.csv`,
  `uploads/` otherwise). No local store; binary uploads are not handled by this UI.
- **50×80 screen forms — done.** `CLEAR`, `@ TO` boxes, `@ SAY`, `@ GET`, and batched
  `READ`; `PICTURE` (basic) and `RANGE`. The web Terminal renders the screen with inputs at
  their fields (no footer prompts); `READ` sends all field values together. Live form:
  `@ 2,10 SAY "Name: " GET cName`, `@ 3,10 SAY "City: " GET cCity`, `READ`. CLI `READ`
  still falls back to line prompts; the ANSI screen renderer is pending.
- **BIZSYS v6 — runs on the existing tables.** The uploaded `scripts/Bizsys.dkt` v6 (original
  `@`/`READ`, `PRIVATE`, procedures) boots, shows the 50×80 menu form, and the customer-add
  path writes rows. Added bare procedure calls, `FILE()`→table existence, `SPACE`/`EMPTY`/
  `REPLICATE`/`DATE`/`DTOC`/`INKEY`, `;` continuation, dynamic `@ nRow` coordinates. DDL on a
  *fresh* DB (`CREATE STRUCTURE`, `INDEX ON`) and a real key wait are still skipped/absent.
- **`DO` key resolution is case-insensitive** for Patricia metadata: `DO scripts/BIZSYS.dkt`
  resolves uploaded `scripts/Bizsys.dkt`. Without this, the uppercase command fell back to a
  local `scripts/BIZSYS.dkt` line-port (with `ACCEPT`), which looked like the script but was
  not v6.
- **`APPEND FROM <file> [TYPE DELIMITER] [DELIMITER=","]` — done.** Defaults: `TYPE DELIMITER`
  and comma. The source is server-side: a Patricia metadata key (`imports/...`) first, else a
  Docket-server file path. Existing non-key fields only; a header row with field names maps by
  name, otherwise columns map positionally to non-key fields. Unknown/extra columns and bad
  values fail; no table/dimension/field is created or altered; keys are auto-generated.
- **`COPY TO <file> [TYPE DELIMITED] [DELIMITER=","]` — done.** Exports the current table
  view to a Docket-server file (relative paths resolve from the Docket directory). Default
  `TYPE DELIMITED`/comma; writes a header and existing non-key fields, CSV-quoted as needed.
  Round-trips with `APPEND FROM`; never alters the table.
- **Read-only rowset pipeline (client slice) — 2026-12-25.** `LOCAL name := table |> WHERE(...) |>
  EXTEND(alias := expr, ...) |> PROJECT(cols...) |> GROUP BY(expr...) |>
  SUMMARIZE(alias := SUM/COUNT/AVG/MIN/MAX(...)) |> ORDER BY(expr [DESC]) |> LIMIT(n)`.
  `LIST ROWSET name` previews it. The source is the base table's live rows (not the current
  cursor filter/order); the internal auto `ROWID` is hidden. `=`/`==` use the normal Docket
  evaluator (`=` follows `SET EXACT`, `==` is always exact); `:=` is assignment/named output.
  `LOOKUP` and `WINDOW` are typed `unsupported` until their semantics/server execution land
  (handoff 042). When the engine reports `supportsRowsetQuery` (new engine), Docket sends the
  pipeline to `POST /v1/rowsets/execute` and applies any unpushed suffix locally; when the
  capability is absent it executes the same stages client-side. Result consumers are asked in
  handoff 043. A runnable sample is [scripts/PIPELINE-DEMO.dkt](scripts/PIPELINE-DEMO.dkt)
  (semicolon line continuations; `INVENT` filter/extend/project/order/limit and
  group/summarize, with the grouped example capped to top 5 so both lists fit the screen).
- **`HELP`** (and `.help`) lists the common command-line commands; `HELP` works in the CLI,
  web Terminal, and scripts.
- The web UI has a Docket favicon (`favicon.svg`: table grid + amber cursor), served at
  `/favicon.svg` before login; the browser tab no longer uses the generic icon.
- Shell styling follows Object Explorer: blue gradient header (`#274a66 → #1a3349`), brand icon
  and subtitle, pill nav buttons, light `#e9edf1` workspace with white Browser panel, and a
  centered white sign-in card with brand mark, fields and primary button. Terminal/editor stay
  dark.
- `cargo test --offline` — 90 unit tests + 6 golden transcripts. The live wire test is ignored
  by default: `$env:DOCKET_ENGINE='http://127.0.0.1:8095'; cargo test --offline --test
  wire_live -- --ignored`.
- Dependencies: `serde`/`serde_json`, `crossterm`; HTTP client and gateway use `std::net`.
- The wire is on the promoted 8080 release (dev build `ea1ffa5`); the older `olap-target-dev`
  build predates it, so rebuild before using `start-dev.ps1 -NoBuild`.

## Double-click start (Windows)

Double-click [start-docket.cmd](start-docket.cmd). It:

- checks that Patricia is running at `http://127.0.0.1:8080`;
- builds `target\debug\docket.exe` (offline) if `cargo` is available;
- starts the gateway on `5190` with **no console login** and opens the browser;
- keeps the gateway console open until you close it.

The browser shows a **Docket login** form; user/password are sent to Docket, which logs in to
Patricia and keeps the token in memory. No password is written to disk. The CLI still uses
`--user`/`--password`/`--token` because it has no browser.

`DOCKET_PORT` (default `5190`) and `DOCKET_ENGINE` override the defaults.

## Gateway (interactive, writable)

Start it in your own terminal (not as a session job). Omit `--user` to use the browser login:

```powershell
cargo run --offline -- --engine http://127.0.0.1:8080 --serve 5190
```

Then log in in the page. Passing `--user`/`--password` (or `--token`) pre-authenticates the
gateway and skips the login form; those flags remain for the CLI.

Open <http://127.0.0.1:5190>. It lists the record tables and renders up to 200 rows.

| Route | Purpose |
| --- | --- |
| `GET /` | Browser + Terminal + Files shell |
| `GET /api/files?prefix=` | metadata file list (`.dkt` editor uses this) |
| `GET /api/files/content?key=` | file content + version |
| `PUT /api/files/content` | save `{"key","content","note"}` as a new version |
| `POST /api/files` | create/upload (`{"key","content","contentType"}`); 409 if present |
| `POST /api/files/rename` | rename (`{"from","to"}`) |
| `DELETE /api/files/content?key=` | delete a server file |
| `GET /health` | `{"ok":true}` |
| `GET /api/session` | current table/order/filter/cursor/count |
| `GET /api/session/rows?limit=&offset=` | current session's paged grid |
| `POST /api/session/refresh` | drop the cursor cache and re-read the table |
| `POST /api/execute` | one dBASE command/script (`{"line":"..."}`); blocks at `ACCEPT`/`INPUT` |
| `POST /api/headless/execute` | MiniSheet action: inline `script`, typed `params`, `limits`; fresh read-only session; `{ok,output,vars,elapsedMs}` or nested typed error |
| `GET /api/pending` | current prompt, or `{"pending":null}` |
| `POST /api/input` | answer the current prompt (`{"value":"..."}`) |
| `GET /api/tables` | `{"tables":[...]}` |
| `GET /api/tables/<t>` | schema, field types, indexes, row counts |
| `GET /api/tables/<t>/rows?limit=&after=&deleted=` | raw JSON rows (limit ≤ 1000) |
| `GET /tables/<t>.csv?limit=&deleted=` | CSV download (limit ≤ 100000) |

It is interactive and writable, has no gateway auth and CORS is `*`; keep the default
`127.0.0.1` bind. It can write the engine data and answer script prompts. Use `--bind 0.0.0.0`
only on a trusted network with your own auth in front. The engine token is obtained at startup,
so restart the gateway if it expires. Without `--engine` it serves the in-memory mock.

### Headless execute (MiniSheet action, handoff 040)

`POST /api/headless/execute` is the read-only app-level surface used by MiniSheet's Docket
action. `/api/execute` remains the interactive writable endpoint and is untouched.

Request:

```json
{
  "script": "USE CUSTOMERS\n? customer, limit, active",
  "params": { "customer": "1001", "limit": 50, "active": true, "note": null },
  "limits": { "rows": 1000, "ms": 5000 }
}
```

- Slice 1 is **inline `script` only**. `scriptKey` is a typed `invalid_argument`; saved `.dkt`
  scripts are the next slice.
- A fresh read-only `Session` is created per call; no interactive state is shared.
- `params` is a JSON object of scalars (string/number/boolean/null), injected as memory
  variables before the first line. Names must match `[A-Za-z_][A-Za-z0-9_]*` and be unique
  case-insensitively. Values are data, never interpolated as code. Final `vars` uses
  string/number/boolean/null.
- `readOnly` omitted/`true` keeps the read-only profile; **`readOnly:false`** is the explicit
  writable opt-in (handoff 041/D45): a fresh writable headless session where writes such as
  `APPEND`/`REPLACE` are allowed. Terminal/screen/interactive commands remain rejected in both
  modes; there is no confirmation prompt or idempotency key. A non-boolean `readOnly` is
  `invalid_argument`.
- Writes and terminal/screen commands are rejected: `read_only` for writes and
  `unsupported_headless` for `CLEAR`, `@`/`READ`, `BROWSE`, `ACCEPT`/`INPUT`, `WAIT`, `HELP`,
  dot commands, `INKEY`, and `DO <file>`. `DO <procedure>` within the inline script still works.
- `limits.rows` caps output lines (default 1000); `limits.ms` is a hard deadline checked
  between commands/loop iterations (default 5000). Exceeding them returns `limit_exceeded` /
  `timeout`.
- Success (`200`): `{"ok":true,"output":"...","vars":{...},"elapsedMs":12}`.
- Error (`400`/`401`): `{"ok":false,"error":{"code":"...","message":"...","line":2}}` — no
  partial output/vars. An old Docket without the route returns 404.
- The gateway must hold a Patricia credential for headless calls. Start it with
  `--user`/`--password` or `--token` (or log in through the browser first); the browser-only
  launcher's fresh process returns `unauthorized` to MiniSheet until it has a token.

### Put it on 8080 (front-door mode)

Stop the 8080 engine, start it on 8081, then start the gateway on 8080. `/v1/*` is proxied
to `--engine` by default, so existing clients keep using 8080:

```powershell
# terminal 1: engine on 8081
.\shared\serve.exe --bind 127.0.0.1:8081 --db .\shared\running\database.bin --security .\shared\running\security.json

# terminal 2: Docket on 8080
cd docket
$env:DOCKET_PASSWORD = '<dev-password>'
cargo run --offline -- --engine http://127.0.0.1:8081 --user admin --serve 8080
```

Then <http://127.0.0.1:8080> is the browser and <http://127.0.0.1:8080/v1/capabilities>
is the engine through the proxy. The proxy is experimental and single-threaded; stop the
gateway and start the engine on 8080 to revert.

## Record-table datasets (prototype)

The engine tree now has a read-only dataset adapter (handoff 033, **PROPOSED / unpromoted**):
record tables appear in `/v1/datasets` as synthesized cubes. Mapping:

- key + `attribute` fields → dimensions named `<table>.<field>`;
- `measure` fields + `COUNT` → `<table>.Measures`;
- one cell per measure per live row; the key dimension preserves row grain;
- `describe`/`sample`/`query` work; `POST /v1/{table}/write` is refused.

It is built into `Patricia/olap_engine/target/debug/serve.exe` only. Start that binary on a
test port (or 8080 after stopping the released engine) and point Object Explorer/Plateau/
MiniSheet at it; the shared `shared\serve.exe` is untouched. See
[handoff 033](../contract/handoffs/033-docket-record-table-datasets.md) for the open mapping,
security, capability and performance questions.

## Documents

- [DESIGN.md](DESIGN.md) — architecture, wire mapping, session model, milestones, testing.
- [DIALECT.md](DIALECT.md) — the dBASE III/IV subset, phase 1 vs later.
- [MINISHEET-INTEGRATION.md](MINISHEET-INTEGRATION.md) — MiniSheet as the dBASE app layer:
  headless command profile, `/api/execute`, action shape, writes/security, milestones.
- [WEB-UI.md](WEB-UI.md) — Docket web UI: Browser + Terminal tabs, shared session, console
  profile, server API, boundaries with MiniSheet/Plateau.
- [scripts/BIZSYS.dkt](scripts/BIZSYS.dkt) — running terminal MVP port: menu, customer,
  inventory, invoice, simple stock report. Needs the `CUSTOMER`/`INVENT`/`INVOICE` tables.
- [BIZSYS-GAP.md](BIZSYS-GAP.md) — gap analysis for a classic xBase terminal program:
  procedures, screen I/O, DDL, functions, transactions, and the MiniSheet migration path.
- [BIZSYS-PORT.md](BIZSYS-PORT.md) — terminal-first port plan (T1 procedures/control, T2 screen,
  T3 DDL, T4 integrity) and the MiniSheet mapping.
- [handoff 035](../contract/handoffs/035-docket-metadata-store.md) — Patricia metadata store:
  `/v1/files` + `.put`/`.files`, content-addressed files + atomic manifest (implemented in the
  engine; Docket client next).
- [handoff 032](../contract/handoffs/032-engine-record-table-wire.md) — the engine wire this
  client targets.

## Layout (planned)

```
docket/
  Cargo.toml
  README.md
  DESIGN.md
  DIALECT.md
  src/
    main.rs          args, banner, script/REPL entry
    lib.rs           module exports
    error.rs         DocketError
    wire.rs          DTOs for handoff 032
    repl.rs          Shell, meta commands, run_script, run_repl
    store/           TableStore trait, MockStore, HttpStore seam
    session/         work areas, cursor, SET state, relations
    present/         fixed-width table/structure formatting
    lang/            lexer/parser/evaluator (M1)
    tui/             BROWSE (M4)
  tests/
    transcript.rs    golden-transcript harness
    dialect/         *.dkt transcripts + expected output
```

## Non-goals

FoxPro extensions, direct `.DBF`/`.DBT` file access, `@ SAY`/`@ GET` screens in phase 1, SQL mode,
multi-user/transactions. DBF import/export, `PACK` and table DDL remain engine work.
