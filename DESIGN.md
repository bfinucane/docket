# Docket — client design

**Status:** design + M0 scaffold + M1 wire client, 2026-12-12. Independent project; consumes
[handoff 032](../contract/handoffs/032-engine-record-table-wire.md) (PROPOSED; engine dev build
`ea1ffa5`, not promoted). No engine code in this tree.

## 1. Purpose

Docket is the client for an xBase-like prototype: a dBASE III/IV command window over Patricia's
record-table wire. It owns the language, the session/cursor model, the presentation and the
compatibility surface. The engine owns storage, indexes, row I/O and any wire addition.

The boundary is deliberate:

- Docket speaks only `/v1/tables…` from handoff 032 (plus login/capabilities).
- If Docket needs something the wire does not have, that is a follow-up handoff to the Patricia
  session. The CLI does not open cubes directly, call engine internals, or carry a fork.
- The wire's row is logical: `{key, values}`. Row grain (`(key, measure)` facts vs a row payload)
  is the engine's business; Docket never sees it.

## 2. Architecture

```
+------------------+      +-----------------------------+
|  presentation    | <--- |  language (parser/evaluator) |
|  table / pager   |      |  commands, expressions       |
+------------------+      +--------------+--------------+
                                          |
                          +---------------v--------------+
                          |  session: areas, cursors,    |
                          |  SET state, relations        |
                          +---------------+--------------+
                                          |
                          +---------------v--------------+
                          |  store: TableStore trait     |
                          |  WireStore | MockStore       |
                          +------------------------------+
```

- **store** — one trait, two implementations. `WireStore` maps to 032; `MockStore` is an in-memory
  fixture for language/session tests.
- **session** — work areas (`SELECT`), each with a table definition, order, filter, relation and a
  cursor. One `Session` owns the SET state and memory variables.
- **lang** — lexer, parser (commands + expressions), AST, evaluator, command dispatch. The
  evaluator resolves `alias->field` through the session.
- **present** — fixed-width table printer, paging, prompt/history. **browse** — raw-key
  full-screen navigation via `crossterm`; `BROWSE PAGED` is the dependency-free, editable
  fallback. **gateway** — read-only HTTP JSON/CSV + browser over the same `TableStore`;
  std-only HTTP server, CORS `*`, bind `127.0.0.1` by default. `/v1/*` pass-through lets the
  gateway occupy 8080 while the engine moves to 8081, so existing clients keep their URL.
- **main** — argument parsing, connect/login, REPL/script loop.

No async: a CLI is blocking; a small `std::net` HTTP client keeps it dependency-free. No engine
types are imported; the wire DTOs are defined here, so the contract remains the boundary.

## 3. Wire dependency (handoff 032)

| Docket operation | 032 route |
|---|---|
| `.tables`, capability gate | `GET /v1/tables`, `GET /v1/capabilities` |
| `USE` / `.structure` | `GET /v1/tables/{table}` |
| `LIST`, `DISPLAY`, `SKIP` | `GET /v1/tables/{table}/rows?order=&after=&limit=&includeDeleted=` |
| `GO TOP` / `GO BOTTOM` / `GO n` | scan pages (cursor cache; bottom scans/caches) |
| `SEEK`, `FIND` | `GET /v1/tables/{table}/seek?index=&value=` |
| `SET ORDER` | the `order` name on scans/seeks |
| `APPEND BLANK` | `POST /v1/tables/{table}/rows` (`mode: append`) |
| `REPLACE` | `POST /v1/tables/{table}/rows/{key}` (`mode: merge`) |
| `DELETE` / `RECALL` | `DELETE /rows/{key}` / `POST /rows/{key}/recall` |
| `INDEX ON` / `DELETE TAG` | `POST/DELETE /v1/tables/{table}/indexes` |
| `SET FILTER`, `LOCATE`, `CONTINUE` | client-side predicate over scans |
| `SET RELATION`, `alias->field` | `seek` on the child table |
| `SUM` / `COUNT` / `AVERAGE` | client-side over the filtered scan (phase 1) |

**Implemented shape (engine `ea1ffa5`, dev build).** The client targets the engine's actual
routes, not the draft: `next` is an opaque hex cursor; row `values` exclude the key field;
`includeDeleted` selects tombstoned rows; `POST /v1/login` returns `{token,...}` and the token is
sent as `Authorization: Bearer`; errors are `{error, code}` (`unknown_table`, `unknown_row`,
`duplicate_key`, `invalid_argument`, `forbidden`, `unauthorized`). `TableStore` exposes
`seek_after` so `SEEK`/`CONTINUE` can use the engine's non-unique seek cursor.

### Known gaps to raise with the Patricia session

Each is a follow-up to 032, not a CLI workaround:

1. **`recno` and `deleted` in the row object.** Docket can use the key as `RECNO` and track deletion
   from `includeDeleted`, but the clean shape is a rank plus a flag.
2. **Backward navigation.** 032 is forward-only (`after`). `GO BOTTOM` / `SKIP -1` need a page
   cache (acceptable) or a `before`/descending cursor (better).
3. **Prefix seek.** dBASE `SET EXACT OFF` lets `SEEK "Smi"` match `Smith`; 032's seek is exact.
   Either the engine supports a prefix/range seek or Docket scans.
4. **Expression indexes.** `INDEX ON UPPER(name)` / `INDEX ON state+city` is core dBASE; 032 phase 1
   is field-name only. Needs a computed-key index (engine) or an explicit unsupported error.
5. **Predicate pushdown.** `SET FILTER` / `LOCATE FOR` scan. Fine for a prototype; an explicit
   `scan:true` or predicate route is the follow-up.
6. **Aggregates.** `SUM`/`COUNT`/`AVERAGE` are client-side; engine aggregation would help at scale.
7. **DDL for `TOTAL ON` / `SORT TO` / `COPY TO`.** These create tables; deferred with table DDL.
8. **`PACK` / `ZAP` / `REINDEX`.** Engine maintenance, not a row route; decide the CLI surface
   (`.pack` reports the offline command, or a future admin route).

## 4. Session model

```rust
struct Session {
    areas: Vec<Area>,
    current: usize,
    vars: HashMap<String, Value>,   // memory variables
    set: SetState,                  // deleted, exact, order, filter, heading, century, date
    store: Box<dyn TableStore>,
}

struct Area {
    table: Option<TableDef>,
    alias: String,
    order: String,                  // index name or the key
    filter: Option<Expr>,
    relation: Option<Relation>,     // to, into, additive
    cursor: Cursor,
    deleted_visible: bool,          // SET DELETED inverted for clarity
}

struct Cursor {
    key: Option<Key>,               // current row
    page: Vec<Row>,                 // fetched page
    pos: usize,
    next: Option<String>,           // opaque cursor
    eof: bool,
    bof: bool,
    found: bool,
}
```

Rules:

- The cursor is **key-anchored**, not offset-anchored: writes and other clients cannot shift it.
- `SKIP` advances in the page; at the end it fetches the next page. `SKIP -1` uses the page cache;
  a page boundary fetches the previous page if the wire supports it, otherwise the session reports
  the limitation rather than silently jumping.
- `GO BOTTOM` scans forward once and caches the last page; `GO n` scans (or uses `recno` when 032
  provides it).
- A write invalidates the current page's cached values but keeps the key and position. A delete
  removes the row from the visible cursor.
- `SET FILTER` is applied to every fetched page. `LOCATE`/`CONTINUE` scan pages until a match; a
  filter on an indexed field with a simple equality may be translated to `seek`/range later.
- `SET RELATION` stores the parent expression and child target. Evaluating `alias->field` seeks the
  child by the parent key and reads the field. Missing child key → blank/`not found`, as dBASE.

## 5. Language

- **Lexer**: identifiers (case-insensitive, 10-char field names), literals (C/N/D/L), operators,
  keywords, comments (`*`, `&&`, `NOTE`).
- **Parser**: command-specific clause parsers (`LIST`, `DISPLAY`, `REPLACE`, `SET`, `INDEX`, …) plus
  a Pratt expression parser. Unknown verbs/clauses are typed errors naming the token; no silent
  reinterpretation.
- **Values**: `Char`, `Num`, `Date`, `Logical`, `Memo`. `SET EXACT` controls `=` prefix semantics;
  `==` is exact. Dates are `YYYYMMDD` internally, formatted per `SET DATE`/`SET CENTURY`.
- **Functions (phase 1)**: `UPPER`, `LOWER`, `TRIM`, `LTRIM`, `RTRIM`, `LEN`, `SUBSTR`, `LEFT`,
  `RIGHT`, `AT`, `SPACE`, `REPLICATE`, `STR`, `VAL`, `CTOD`, `DTOS`, `DATE`, `YEAR`, `MONTH`,
  `DAY`, `IIF`, `MAX`, `MIN`, `RECNO`, `RECCOUNT`, `DELETED`, `FOUND`, `BOF`, `EOF`.
- **Deferred**: `&` macros, `EVAL`, `TYPE`/`VARTYPE` beyond a basic form, user-defined functions,
  `@ SAY`/`@ GET`, dBASE IV SQL mode.
- **Scripts**: `.dkt` files, `DO`, `IF/ELSE/ENDIF`, `DO WHILE/ENDDO`, `PROCEDURE`, `RETURN`,
  `PARAMETERS` (phase 3). The REPL is line-at-a-time first; the interpreter shares the same command
  AST.

## 6. Presentation

- Fixed-width columns from the table definition; numerics right-aligned, dates and logicals per
  `SET DATE`/`SET CENTURY`, memos truncated to `SET MEMOWIDTH` with a `MEMO` marker.
- `LIST` streams; `DISPLAY` pages (`NEXT n`, default 1) with a wait prompt. `SET HEADING OFF`
  removes headers; `OFF` removes the record-number column.
- The prompt is `Docket>`; dot-prefixed meta commands (`.tables`, `.structure`, `.status`, `.help`,
  `.login`, `.logout`, `.quit`). `SET PROMPT` can switch to the classic `.` if wanted.
- Errors are dBASE-shaped sentences (`File does not exist`, `Variable not found`, `Data type
  mismatch`, `Record is out of range`, `End of file encountered`, `Table is not open`), mapped from
  the wire's typed errors; the wire message is kept in a detail line for debugging.
- History via `reedline` (or `rustyline`), persisted separately from credentials.

## 7. Auth and configuration

- Flags: `--engine <url>`, `--user <name>` (password prompted, never in history), `--script <file>`,
  `--json` for machine-readable output (later).
- `.login` / `.logout` in the REPL; token held in memory only.
- The shared 8080 is auth-required and user-owned; development points at a scratch instance on a
  private port (D11). No token in config or history.

## 8. Testing

- **Unit**: lexer/parser precedence, evaluator types and `SET EXACT`, command clause parsing.
- **Session**: mock store, scripted command sequences; cursor navigation, filters, relations,
  deleted visibility, error mapping.
- **Golden transcripts**: `tests/dialect/<name>.dkt` + `<name>.out`; run against `MockStore` in CI
  and against a scratch engine when 032 is available. Transcripts are also the contract evidence
  for 032.
- **Integration:** `tests/wire_live.rs` (ignored by default) exercises list/describe/append/
  scan/seek/merge/delete/recall against `DOCKET_ENGINE`. It never starts a server; the scratch
  engine is supplied by the caller (D11). The transcript suite can run the same way.
- **TUI** (later): PTY/snapshot tests.

## 9. Milestones

- **M0 — skeleton — done 2026-12-12.** Cargo binary, args, `.help`/`.tables`/`.structure`/
  `.status`/`.quit`, `TableStore` + `MockStore`, `HttpStore` seam, transcript harness.
- **M1a — wire client — done 2026-12-12.** `HttpStore` over the engine's `/v1/tables` routes at
  `ea1ffa5`: list/describe, scan/seek with opaque cursors, append/merge, delete/recall, index
  create/drop, and login. Verified against a private dev engine and against the promoted 8080
  release with an admin token (throwaway table, dropped; no save) via `tests/wire_live.rs`
  (ignored by default).
- **M1b-1 — read path — done 2026-12-12.** `USE`/`SELECT`/`CLOSE`, `LIST`/`DISPLAY`
  (`FIELDS`/`FOR`/`WHILE`/`OFF`/scopes), `GO`/`SKIP`, `SET ORDER`/`FILTER`/`DELETED`/`EXACT`/
  `HEADING`/`CENTURY`/`TALK`, `SEEK`, `LOCATE`/`CONTINUE`, `?`/`??`; lexer/parser/evaluator,
  cursor cache, 34 unit + 2 transcripts.
- **M1b-2 — write path — done 2026-12-12.** `APPEND BLANK`, `REPLACE` (scope/`FOR`),
  `DELETE`/`RECALL` (scope/`FOR`), over append/merge/delete/recall; write transcript.
- **M1b-3 — relations/aggregates — done 2026-12-12.** `SET RELATION TO <field> INTO <alias>`
  and `alias->field`; `SUM`/`AVERAGE`/`COUNT` with `TO` variables; relation and aggregate
  transcripts. Child lookup uses the child's loaded rows, or a scan when unloaded; no
  `SET SKIP`/one-to-many yet.
- **M1b-4 — scripts — done 2026-12-12.** `.dkt` interpreter: `IF`/`ELSE`/`ENDIF`,
  `DO WHILE`/`ENDDO`, `EXIT`/`LOOP`/`RETURN`, `STORE`/assignment, `DO <file>`; control-flow
  transcript. Procedures/parameters and `@ SAY` remain later.
- **M1b-5 — BROWSE — done 2026-12-12 (raw-key + paged).** Raw-key full-screen via
  `crossterm` (alternate screen, arrows/PageUp/PageDown/Home/End/Q/Ctrl-C), `E` edit with
  prompt/merge/reload/re-enter, footer showing filter and `SET DELETED`; `BROWSE PAGED` keeps
  the paged mode with the same edit path.
- **M1c — Gateway — done 2026-12-12.** `--serve <port>`: read-only JSON/CSV + browser over
  `/v1/tables`, CORS `*`, `127.0.0.1` bind by default; `/v1/*` proxy (`--proxy`, default
  `--engine`) for front-door mode on 8080 with the engine on 8081; route tests plus live
  smokes of local routes and proxied capabilities/login. Next: run the 8080 front door,
  seed a demo, point a consumer at the URLs; `INDEX ON`/`DELETE TAG`, `SET SKIP`,
  `TOTAL ON`, `SORT TO` remain later.
- **M2 — write.** `APPEND BLANK`, `REPLACE`, `DELETE`/`RECALL`, `INDEX ON` (field),
  `SET INDEX`/`DELETE TAG`, `SET RELATION`/`alias->field`.
- **M3 — language.** `SUM`/`COUNT`/`AVERAGE`, memory variables, `.dkt` scripts with control flow,
  more functions.
- **M4 — TUI — done 2026-12-12.** `BROWSE` raw-key navigation and editing, paged fallback,
  filter/deleted footer. Later: function keys, horizontal scroll, richer status.
- **M5 — polish.** completion, pager, formatting edge cases, documentation.

## 10. Risks / open questions

- 032 is PROPOSED; the CLI can start on `MockStore`, but end-to-end waits on the wire.
- Prefix `SEEK` and expression indexes are the two dBASE features most likely to force a wire
  addition; decide early whether phase 1 supports them or reports unsupported.
- Backward navigation without a wire cursor is a page-cache compromise; document it.
- dBASE III vs IV defaults (`SET EXACT`, `SET DELETED`, `SET CENTURY`, `SET DATE`) need a decision
  table; see [DIALECT.md](DIALECT.md).
- Field-name mapping/casing between dBASE names and the engine's identifiers.
- Numeric width/decimals formatting and memo display are compatibility details that affect the
  "feel" more than the architecture.
- `TOTAL ON` / `SORT TO` / `COPY TO` need table creation; keep them out of phase 1.
- Ownership: this is an independent tree. A wire gap is a Patricia handoff, not a local fork.

## 11. Crate sketch

M0 was std-only. M1 added `serde`/`serde_json`; HTTP is a small `std::net::TcpStream` client
(no `ureq` yet). Still planned:

- `clap` — argument parsing (hand-rolled for now).
- `reedline` or `rustyline` — line editing/history.
- `unicode-width` — column alignment.
- `crossterm` — raw-key full-screen `BROWSE` (fetched and cached; offline builds use it).
  `ratatui` is optional later; the paged browser remains dependency-free. The gateway uses
  `std::net` plus `serde_json`; no HTTP server crate.

No engine-internal crates; the wire DTOs are local.
