# Docket — status and resume point

Updated: 2026-12-13
Milestone: **Interactive writable web shell + BIZSYS terminal MVP** (next: screen layer, DDL,
transaction)

Docs policy: design decisions go in [DESIGN.md](DESIGN.md); dialect in
[DIALECT.md](DIALECT.md); this file is the work log/resume point; the wire contract lives in
`contract/handoffs/` and `Patricia/olap_engine/WIRE-CHANGES.md`. Chat is for status only.

## Done

- **M0 scaffold**: binary, args, `.tables`/`.structure`/`.status`/`.help`/`.quit`, `TableStore`
  + `MockStore`, golden transcript.
- **M1a wire client**: `HttpStore` over `/v1/tables` at engine `ea1ffa5` — list/describe,
  scan/seek (opaque cursors), append/merge, delete/recall, index create/drop, login/token.
  Verified against the dev build and the promoted 8080 release (admin token, throwaway
  `DOCKET_SMOKE` table, dropped; nothing saved).
- **Default suite**: 23 unit + 1 transcript (`cargo test --offline`); live wire test ignored.
- **M1b read path — done 2026-12-12.** Lexer/parser/evaluator/exec, cursor cache, work-area
  selection, `format_result`, shell dispatch, expression functions.
- **M1b write path — done 2026-12-12.** `APPEND BLANK`, `REPLACE` (scope/`FOR`), `DELETE`/`RECALL`
  (scope/`FOR`) over `TableStore::append`/`merge`/`delete_row`/`recall_row`.
- **M1b relations — done 2026-12-12.** `SET RELATION TO <field> INTO <alias>`, `alias->field`;
  one relation per area, child lookup through loaded rows or a scan; no `SET SKIP`.
- **M1b aggregates — done 2026-12-12.** `SUM`/`AVERAGE`/`COUNT` with `FOR`/scope and `TO`
  memory variables; default scope `ALL`.
- **M1b scripts — done 2026-12-12.** `.dkt` interpreter: `IF`/`ELSE`/`ENDIF`,
  `DO WHILE`/`ENDDO`, `EXIT`/`LOOP`/`RETURN`, `STORE`/assignment, `DO <file>` (depth 16).
- **BROWSE — done 2026-12-12 (raw-key + paged).** Raw-key full-screen via `crossterm`
  (alternate screen, arrows/PageUp/PageDown/Home/End/Q/Ctrl-C), `E` edit with
  prompt/merge/reload/re-enter, footer showing filter and `SET DELETED`; `BROWSE PAGED`
  keeps the paged mode with the same edit path.
- **Gateway — done 2026-12-12 (read-only).** `--serve <port>`: JSON/CSV + browser over
  `/v1/tables`, CORS `*`, `127.0.0.1` by default; `/v1/*` pass-through to the engine
  (`--proxy`, default `--engine`). Route tests plus live 8080 smokes of local routes,
  proxied capabilities and proxied `POST /v1/login`.
- **Read-only web shell — done 2026-12-13.** `/` serves Browser + Terminal tabs over one
  in-process `Session`; `/api/session`, `/api/session/rows`, `/api/execute` (read-only
  allowlist); `BROWSE`/`CLEAR` actions; writes 403 `read_only`; live-smoked on 5191 with the
  mock (USE CUSTOMERS, `? NAME` → Smith, 3 rows, BROWSE action, DELETE 403).
- **Interactive writable web shell — done 2026-12-13.** The gateway now spawns a thread per
  connection and shares an `Arc<Mutex<Session>>`; `/api/execute` runs writes and scripts with a
  writable `Shell`. `ACCEPT`/`INPUT` use a thread-local input hook backed by
  `/api/pending` + `/api/input`; the prompt appears inline and the terminal input answers it. Live HTTP: `DO
  scripts/BIZSYS.dkt` answered six prompts and added Alice/2002 (Paris, balance 0). No gateway
  auth; keep it on 127.0.0.1.
- **TABLEEXISTS — done 2026-12-13.** `TABLEEXISTS(name)`/`TABLEXISTS(name)` is a read-only
  catalog predicate usable in `IF`/`?`/scripts; no filesystem access. `TABLEEXISTS("X")` maps to
  the same catalog lookup as `USE`/`GET /v1/tables`.
- **Refresh — done 2026-12-13.** `POST /api/session/refresh` drops the cursor cache so the
  shell re-reads a table after another client wrote rows; Browser tab has a Refresh button.
  This fixes the stale-empty view after seeding 8080.
- **Dirty marker — done 2026-12-13 (engine prototype, unpromoted).** Patricia tracks
  `AtomicBool` dirty state, sets it on successful writes, clears it on successful
  `/v1/save` or CLI `.save`, and exposes authenticated `GET /v1/status` →
  `{"unsaved":bool}`. Docket `TableStore::unsaved` reads it; `/api/session` includes it and
  the shell status shows `[UNSAVED]`. Scratch lifecycle verified false→true→save→false→true.
  Handoff [034](../contract/handoffs/034-engine-dirty-status.md) PROPOSED; shared 8080 is
  still the old binary without `/v1/status`.
- **USE INDEX field names — done 2026-12-13.** `USE ORDERS INDEX CUSTNO` resolves the field to
  its first index (`ORDERS_CUSTNO`); `SET ORDER TO CUSTNO` does the same. Live 8080 check
  listed the four ORDERS rows ordered by CUSTNO.
- **Patricia metadata files — engine-side, done 2026-12-13.** `/v1/files` +
  `.put`/`.files`: content-addressed blobs + atomic manifest outside `database.bin`, versions,
  admin writes, 16 MiB/512-byte bounds. Engine commits `634c5b0`/`b19dde0`; 170 lib/50 HTTP
  tests; candidate staged, **not live on 8080**. Docket's FileStore client for `DO`/CSV/web is
  the next step; no Docket-local metadata store.
- **Metadata access — done 2026-12-13.** `TableStore::list_files`/`read_file` over Patricia
  `/v1/files`; `.files [prefix]`; `DO scripts/...` tries a local file first, then the metadata
  key. No upload/edit/delete. Scratch engine: `.put scripts/test.dkt` → `.files` listed v1 →
  `DO scripts/test.dkt` → `? answer` printed 7. Shared 8080 is still the old build without
  `/v1/files`.
- **Web `DO`/`.files` — done 2026-12-13.** `/api/execute` routes `DO scripts/...` and
  `.FILES [prefix]` through a read-only `Shell`; the real session is moved in/out so scripts
  keep work areas/variables, and writes inside a script return 403. Scratch HTTP: `.files`
  listed scripts, `DO scripts/test.dkt` → `? answer` = 7, `DO scripts/bad.dkt` (DELETE) → 403.
- **BIZSYS terminal MVP — done 2026-12-13.** `PROCEDURE`/`DO name`/`RETURN` registry and call
  stack, `DO CASE`, `ACCEPT`/`INPUT`, `PRIVATE` no-op, `SET EXACT ON` in the port.
  `scripts/BIZSYS.dkt` runs customer → inventory → invoice with plain `?` output (no
  `@`/`READ`/DDL). Created `CUSTOMER`/`INVENT`/`INVOICE` (unsaved) on 8080; walkthrough
  produced Smith/Berlin/balance 20, Widget/stock 3, invoice qty 2/total 20. Cut: screen
  boxes, DDL bootstrap, report screen, transaction.
- **Files editor — done 2026-12-14.** `TableStore::put_file`; gateway `GET /api/files`,
  `GET /api/files/content?key=`, `PUT /api/files/content`; Docket Files tab lists `.dkt`
  files, edits, Saves a new Patricia version, Reloads, Runs in Terminal. `DO` is metadata-first
  so an edited key wins over a local file. Live 8080: listed `scripts/Bizsys.dkt@6`; scratch
  save/read/delete worked. No CSV editor.
- **50×80 screen forms — done 2026-12-14.** `Screen` buffer; `CLEAR`, `@ TO`, `@ SAY`,
  `@ GET`, `READ`; `PICTURE`/`RANGE` basic; web form pane positions inputs by row/column
  (`ch`/line-height) and submits all values at once; no footer prompt. Live: `cName@2,16`,
  `cCity@3,16`, `READ` -> Name=Alice, City=Paris. CLI `READ` still uses line fallback.
- **BIZSYS v6 compatibility — 2026-12-14.** The uploaded v6 is the original `@`/`READ` script
  (not a local port). Added bare procedure calls (`InitDatabases`), `FILE()`→`TABLEEXISTS`,
  `SPACE`/`EMPTY`/`REPLICATE`/`DATE`/`DTOC`/`INKEY`, `;` continuation, dynamic `@ nRow`
  coordinates, and `ERASE` no-op. Web form flow: menu → customer ID → name/city → continue →
  exit; added customer 3001/Alice/Paris. Fresh-DB DDL, real INKEY wait, and transactions remain.
- **`DO` case-insensitive key lookup — 2026-12-14.** `DO scripts/BIZSYS.dkt` was missing the
  uploaded `scripts/Bizsys.dkt` and falling back to the local line-port (showing `ACCEPT`
  prompts). Metadata keys are now matched case-insensitively; live check: uppercase DO sent
  the v6 form (`nChoice@13,33`), not a prompt.
- **Windows double-click launcher — 2026-12-17.** `start-docket.cmd` + `start-docket.ps1`:
  checks Patricia 8080, builds, prompts for the engine password (or uses
  `DOCKET_PASSWORD`), starts Docket on 5190, opens the browser, keeps the gateway console.
  Verified on test port 5193: gateway ready and current form page served.
- **Editor syntax highlighting — 2026-12-17.** `.dkt` files only: keywords/functions/strings/
  numbers/comments in a synced overlay behind the textarea; non-`.dkt` renders plain. No
  external library. Served page script parses.
- **`HELP` — 2026-12-17.** `HELP` and `.help` print the common tables/browse/data/script/
  files commands in CLI, web Terminal, and scripts. Tests cover both Shell and `/api/execute`.
- **Web login — 2026-12-17.** Gateway starts unauthenticated with `--serve` + engine and no
  `--user`/token; `/api/session` reports `authenticated:false`, data routes return 401,
  `/api/login` exchanges user/password for a Patricia token, and the page shows a login overlay.
  Launcher no longer prompts in the console. Live: before login false/401 → login ok → 5 tables.
  CLI login unchanged.
- **Favicon — 2026-12-17.** `favicon.svg` (table grid + amber cursor) served publicly at
  `/favicon.svg`; `<link rel="icon">` in the page. Verified 200 `image/svg+xml` before login.
- **Files sidebar — 2026-12-18.** Files tab now uses a 230px left pane listing `.dkt` names
  and versions (active highlight) instead of a top dropdown; the editor uses the remaining
  width. Served markup/script verified.
- **`APPEND FROM` — 2026-12-18.** Defaults `TYPE DELIMITER`/comma; server-side source
  (Patricia metadata first, then Docket server file); header-aware or positional mapping to
  existing non-key fields; unknown/extra columns and bad values fail; keys auto. Tests: header
  and positional CSV imports; no structure change. `APPEND FROM` in HELP/DIALECT.
- **Object Explorer styling — 2026-12-18.** Blue gradient header with brand icon/subtitle and
  white active nav pills; light `#e9edf1` workspace, white Browser panel; centered white
  sign-in card (brand mark, note, fields, primary button). Terminal/editor remain dark.
- **`COPY TO` — 2026-12-18.** `COPY TO <file> [TYPE DELIMITED] [DELIMITER=","]`: writes a
  header + current non-key fields to a Docket-server file; default comma; CSV quoting; current
  table view. Round-trip test: export 3 rows → `APPEND FROM` → 6 rows, schema unchanged.
- **Files tab as server-file manager — 2026-12-20.** Lists every `/v1/files` key; New,
  text Upload, Save, Rename (copy+delete rollback), Delete (inline confirm), Reload, Run for
  `.dkt`. Create returns 409 on duplicates; content type inferred/preserved. Live HTTP:
  create → duplicate 409 → rename → read → delete → absent. Served script parses.
- **Screen-input usability — 2026-12-20.** Field width now follows initial `SPACE()` value
  (cDesc 25; cItem 10); CSS adds padding so `PICTURE "9"` shows its digit; focus selects text
  (caret at start); accepted values are written back into the 50×80 screen as read-only text,
  so later READs keep them. `PICTURE` is metadata, never the input value. Test + live payload
  check.
- **Browser deleted mark — 2026-12-20.** `DELETE` marks rows (no auto `SET DELETED ON`); engine
  row JSON now exposes `deleted`; Docket carries it and Browser shows `recno *` red/italic.
  Old-engine fallback compares visible keys so live 8080 marks the tombstone without promotion.
  Browser is always an all-rows view; `SET DELETE ON` hides tombstones only from Terminal
  commands. Handoff [038](../contract/handoffs/038-record-table-deleted-flag.md) PROPOSED.
- **DELETE/status/TALK — 2026-12-20.** `SET DELETE` is canonical (`SET DELETED` accepted as an
  alias), `.status` says `SET DELETE`, and `DELETE`/`RECALL` report counts when `SET TALK ON`;
  DELETE warns when `SET DELETE OFF`; `SET TALK OFF` suppresses the message.
- **Browser ROWID duplicate — 2026-12-20.** Auto `ROWID` key hidden from Browser/state columns
  (the `#` recno remains); meaningful custom key fields still show. APIs/CSV unchanged.
- **Web Terminal layout — 2026-12-25.** Terminal fills the available window height
  (`calc(100vh - 6rem)`), wraps output at 160 columns instead of 80, keeps scrollback
  (up to 5000 lines), and has visible vertical/horizontal scrollbars when needed. The
  50×80 `@`/`READ` form screen is unchanged.
- **SET switches — 2026-12-20.** Browser toolbar shows DELETE/EXACT/TALK/HEADING/CENTURY as
  green/grey toggle switches instead of ON/OFF words; clicking runs the corresponding SET and
  refreshes. The DELETE switch changes command visibility only, not Browser rows.
- **`.status` in web Terminal — 2026-12-20.** Shared status formatter now handles `.status`
  in `/api/execute`; it shows table/order/filter/relation and all SET flags. The bare web
  execute path previously returned `Unexpected '.'`.
- **Browser filter/sort/statement — 2026-12-21.** Per-column filter row (Enter applies;
  character contains case-insensitively, numeric/date/logical typed; combined with `.AND.`);
  indexed column headers and a Sort selector call `SET ORDER TO`; Clear filter. A sticky
  bottom bar shows equivalent `USE`, `SET ORDER TO`, `SET FILTER TO` commands. The Browser is
  session-state-driven, not a stored statement. Sort requires an engine index.
- **Handoff 040/041 Docket half — 2026-12-21.** `POST /api/headless/execute` for MiniSheet
  inline Docket actions: fresh `Session` per call, typed scalar `params` injected as memory
  variables, `limits {rows,ms}`, `{ok,output,vars,elapsedMs}` / nested typed error
  `{ok:false,error:{code,message,line}}`; inline `script` only (`scriptKey` rejected).
  Omitted/`readOnly:true` is read-only; **`readOnly:false` is the explicit writable headless
  opt-in** (handoff 041/D45): writes allowed, terminal/screen/interactive commands still
  rejected, no confirmation/idempotency. Tests 86 + 6; live mock write + read-only/terminal
  error shapes. Requires a Patricia credential in the gateway (start with `--user`/token or
  log in); browser-only launcher returns `unauthorized` to MiniSheet until authenticated.
- **Pipeline client slice — 2026-12-25.** Handoffs 042 (server pushdown/contract) and 043
  (consumer result shape) created. Docket parser/rowset model implements `LOCAL name :=
  table |> WHERE/EXTEND/PROJECT/GROUP BY/SUMMARIZE/ORDER BY/LIMIT` and `LIST ROWSET`; `=`
  follows `SET EXACT`, `==` is exact, `:=` is assignment/named output. `LOOKUP`/`WINDOW` are
  typed unsupported; no radix-prefix claim. **Server switch:** the new engine
  (`supportsRowsetQuery: true`) now executes `POST /v1/rowsets/execute`; Docket maps the AST,
  validates `pushed`/`rowCount`, and keeps the client stages as fallback/remainder. Live
  pipeline + group tests; `RECNO()` rejection proves server path. Runnable example:
  `scripts/PIPELINE-DEMO.dkt` (run `DO scripts/PIPELINE-DEMO.dkt`; grouped list capped at
  top 5 so both lists fit the 50-line viewport).
  Tests 90 + 6.
- **90 unit + 6 golden transcripts** (`m0`, `m1b_read`, `m1b_write`, `m1b_relation`,
  `m1b_aggregates`, `m1b_scripts`).
- **Dataset adapter prototype — engine tree, unpromoted 2026-12-12.** Record tables are
  synthesized as read-only cubes (`<table>.<field>` dimensions, `<table>.Measures` with
  measure fields + `COUNT`, one cell per measure per live row; request-local catalog clone).
  They appear in `/v1/datasets`, `describe`, `sample`, `query`; cube writes return 403.
  Engine suite: 163 lib + 47 HTTP/wire green, one adapter unit test. Scratch HTTP: table
  appears, samples, and aggregates (`Smith 25`, `Jones 25`). Handoff
  [033](../contract/handoffs/033-docket-record-table-datasets.md) PROPOSED; shared 8080
  unchanged.

## Next (in order)

1. **BIZSYS terminal**: MVP runs; next is the screen layer (`@ SAY/GET`/`READ`), native
   DDL/bootstrap, `DO CASE`/`PARAMETERS`, full report, and the invoice transaction. See
   [BIZSYS-PORT.md](BIZSYS-PORT.md).
2. **Web shell**: interactive/writable is done; next are editable cells, SSE/live sync, and the
   MiniSheet action bridge. Design in [WEB-UI.md](WEB-UI.md).
3. **Metadata access**: read/list/`DO` are done. Next: CSV import from an `imports/...` blob
   and web `.files`/`DO`; still read-only, no repository UI. Handoff
   [035](../contract/handoffs/035-docket-metadata-store.md) is engine-side, not yet promoted.
4. **Review/run the adapter**: owner triage of 033; then start the new
   `Patricia/olap_engine/target/debug/serve.exe` on a test port (or 8080 after stopping the
   old one) and point Object Explorer/Plateau/MiniSheet at it. Confirm the mapping/security
   with the owner before promotion.
5. **Run the front door** (optional): engine 8081 + Docket 8080 with `/v1/*` proxy.
6. **Index management**: `INDEX ON <field> TO <name> [UNIQUE]`, `DELETE TAG`, `SET INDEX TO`.
7. **Later**: `SET SKIP`/one-to-many relations, `TOTAL ON`/`SORT TO` (need table creation),
   parameters, `@ SAY`/`GET`; TUI function keys/horizontal scroll.

## M1b implemented scope

Read/write: `USE`/`SELECT`/`CLOSE`; `LIST`/`DISPLAY` (`FIELDS`, `FOR`, `WHILE`, `OFF`, scope
`ALL`/`NEXT`/`RECORD`/`REST`); `GO`/`GOTO` (`TOP`/`BOTTOM`/n); `SKIP`; `SET ORDER`/`SET INDEX`;
`SET DELETED`/`EXACT`/`HEADING`/`CENTURY`/`TALK`/`FILTER`; `SEEK`; `LOCATE`/`CONTINUE`; `?`/`??`;
`APPEND BLANK`; `REPLACE`; `DELETE`/`RECALL`; `SET RELATION`; `SUM`/`AVERAGE`/`COUNT`;
`STORE`/assignment.
Scripts: `IF`/`ELSE`/`ENDIF`, `DO WHILE`/`ENDDO`, `EXIT`/`LOOP`/`RETURN`, `DO <file>`.
Interactive: `BROWSE` (raw-key); `BROWSE PAGED` (`e` edits a field).
Web shell: Browser + Terminal tabs over one session; `/api/execute` read-only.

Gateway: `--serve <port>` read-only JSON/CSV + browser (`/`, `/health`, `/api/tables`,
`/api/tables/<t>/rows`, `/tables/<t>.csv`); CORS `*`; bind `127.0.0.1` by default.
Deferred: `SET SKIP`, `TOTAL ON`/`SORT TO`, procedures/parameters, `@ SAY`/`GET`; interactive
`APPEND` (without `BLANK`) is refused.

## Decisions

- **Cursor model**: load all visible rows for the current order/filter into a `Vec<Row>` via
  paged `scan` (1000/page, cap 100k). `RECNO() = pos + 1`; `GO`/`SKIP` are vector moves.
  `SET ORDER`/`SET FILTER`/`SET DELETED` invalidate and reload.
- **`SET DELETED ON`** → `includeDeleted=false` on load; `OFF` → `true`.
- **`SEEK`** uses the current order (key or an index name), linear over the cached rows, with
  `SET EXACT OFF` prefix matching for strings.
- **`LOCATE`/`CONTINUE`** use `Area.locate: Option<Expr>` and search the cache.
- **Expressions**: fields, key via `row.key`, literals, arithmetic, comparisons, `.AND.`/`.OR.`/
  `.NOT.`, `$`, function calls. `alias->field` resolves through the parent area's `SET RELATION`
  (one field-keyed relation per area; child rows are loaded or scanned).
- **Relations/aggregates**: relation key must be a field expression; the child is matched on
  that field, not necessarily through an index. `SUM`/`AVERAGE`/`COUNT` default to scope `ALL`,
  use the current filter, and store `TO` results in `Session.vars`.
- **Functions (phase 1)**: `UPPER`, `LOWER`, `TRIM`, `LTRIM`, `RTRIM`, `LEN`, `SUBSTR`, `LEFT`,
  `RIGHT`, `AT`, `STR`, `VAL`, `IIF`, `MAX`, `MIN`, `RECNO`, `RECCOUNT`, `FOUND`, `DELETED`
  (always false until the wire exposes the flag), `BOF`, `EOF`.
- **Record-number column**: `LIST`/`DISPLAY` show `#` unless `OFF`; `SET HEADING OFF` omits the
  header row.
- **Scripts**: the `.dkt` interpreter compiles `IF`/`DO WHILE` blocks to a small node tree;
  `DO <file>` resolves relative to the current script's directory (depth 16); `STORE` and
  `<var> = <expr>` write `Session.vars`.
- **BROWSE**: raw-key full-screen via `crossterm` (alternate screen, size-aware page,
  reverse-video current row, arrows/PageUp/PageDown/Home/End/Q/Ctrl-C), `E` edit: drop raw
  mode, prompt field/value, merge, reload/re-select, re-enter; footer shows filter and
  `SET DELETED`. `BROWSE PAGED` is the dependency-free line-command fallback with the same
  edit path. Both update the session record pointer.
- **Web shell**: one in-process `Session` shared by the Browser and Terminal tabs; a
  read-only allowlist in `/api/execute` (writes 403), `BROWSE`/`CLEAR` as client actions,
  `/api/session/rows` reuses the terminal cursor/order/filter. Single-user for now.
- **Gateway**: read-only HTTP over the same `TableStore`; std-only server, JSON/CSV + inline
  shell, CORS `*`, no gateway auth (default bind `127.0.0.1`), engine login at startup.
  `/v1/*` is forwarded verbatim (headers/body) to `--proxy` (default `--engine`), so moving
  the engine to 8081 lets Docket own 8080 without changing existing clients. No write routes;
  no engine/wire change. Proxy is experimental: single-threaded and buffers responses.

## Known wire gaps (phase 1 accepted)

- Row objects do not expose `deleted`; `includeDeleted` only filters. `DELETED()` returns false.
- `SEEK` is exact on the wire; prefix matching is client-side after loading.
- Indexes are field-name only; no expressions/`FOR`/descending metadata enforcement.
- No engine aggregation; `SUM`/`COUNT`/`TOTAL` are later/client-side.
- `GO BOTTOM`/`SKIP -1` work on the cache (no backward wire cursor).

## Verify

```powershell
cd docket
cargo test --offline
cargo run --offline -- --script tests/dialect/m0.dkt
```

Live wire (ignored test):

```powershell
$env:DOCKET_ENGINE='http://127.0.0.1:8095'
$env:DOCKET_TABLE='DOCKET_SMOKE'
cargo test --offline --test wire_live -- --ignored --nocapture
```

## 8080 state (2026-12-12)

- Promoted `shared\serve.exe` has the wire; 8080 is auth-required and running.
- Shared `CUSTOMERS`/`ORDERS` exist and are empty; a demo needs seeding. The smoke left no
  table and did not save; `shared\running\database.bin` was not modified by it.
- **Live auth + relation/aggregate smoke (2026-12-12):** Docket logged in with
  `--user admin` + `DOCKET_PASSWORD`, created `DOCKET_REL_PARENT` / `DOCKET_REL_CHILD`,
  ran the relation/aggregate transcript (Smith/Jones/Smith; sum 150, count 3, average 50),
  dropped both tables, and saved nothing. The password is not stored in any file.
- **Gateway smoke (2026-12-12):** temporary gateway on 5191 against 8080; `/health`,
  `/api/tables` (CUSTOMERS, ORDERS), CUSTOMERS CSV header, HTML browser, proxied
  `/v1/capabilities`, and proxied `POST /v1/login` all passed; CORS `*`; process stopped, no
  data changed. The user starts the long-lived front door.
- **Web shell smoke (2026-12-13):** temporary gateway on 5191 with the mock; `/` returned
  both tabs; `POST /api/execute` `USE CUSTOMERS` → 3 rows, `? NAME` → Smith, `BROWSE` action
  and `/api/session/rows` worked, `DELETE` → 403; process stopped.
- **Demo data seeded on 8080 (2026-12-13, in memory):** CUSTOMERS 3 rows
  (Smith/Berlin/120.5, Jones/Munich/80, Adams/Berlin/200), ORDERS 4 rows; indexes
  `CUSTOMERS_CITY` and `ORDERS_CUSTNO`. The shell against 8080 then returned
  `SET ORDER TO CUSTOMERS_CITY`, `SEEK "Berlin"` → Smith, filter Berlin → 2 rows; `REPLACE`
  still 403. **Not saved**: a restart loses the rows/indexes; save only if you want them kept.
- **Dirty marker (2026-12-13):** new engine `target/debug/serve.exe` exposes `/v1/status`;
  scratch lifecycle false→true→save→false→true; Docket `/api/session` reported it. The shared
  8080 binary is unchanged, so the live shell shows no marker until that build is promoted or
  run on 8080. The operator saved the demo rows; they now survive a normal restart.
- **Dataset adapter prototype (2026-12-12):** built only in
  `Patricia/olap_engine/target/debug/serve.exe`; `shared\serve.exe` is unchanged. Scratch
  engine on 8096 stopped; no scratch DB/security left. Engine tree dirty:
  `src/bin/serve.rs`, `src/engine/mod.rs`, new `src/engine/table_datasets.rs`.
