# BIZSYS.PRG gap analysis

Status: **historical gap analysis; updated 2026-12-14.** The uploaded v6 (`scripts/Bizsys.dkt`)
uses the original `@`/`READ` model and now runs against the existing `CUSTOMER`/`INVENT`/
`INVOICE` tables (bare procedures, FILE, functions, dynamic `@`, `;`, 50×80 web forms).
A fresh DB still needs DDL (`CREATE STRUCTURE EXTENDED`/`INDEX ON`); real INKEY waits,
scope and the invoice transaction remain. The local [scripts/BIZSYS.dkt](scripts/BIZSYS.dkt)
is a separate line-prompt port, not the uploaded file.

## 1. Procedure/DO status

The original failure was the absence of a procedure model. Docket now implements
`PROCEDURE`/`DO name`/`RETURN` and `DO CASE`; `DO` still falls back to a file/key when no
procedure matches. `InitDatabases` still needs `DO` (a bare call is not a command).
`PARAMETERS`, `PRIVATE` scope, procedure libraries, and the screen/DDL pieces remain.

## 2. Feature matrix against the sample

### Works today (with caveats)

| Feature | Notes |
|---|---|
| `*` comments | yes |
| `SET TALK OFF` | stored; no output suppression beyond current behavior |
| `SET CENTURY ON` | stored; date display is not implemented |
| `DO WHILE` / `ENDDO` | yes |
| `IF` / `ELSE` / `ENDIF` | yes |
| `EXIT`, `LOOP`, `RETURN` | `RETURN` ends the current script, not a procedure |
| `<var> = expr`, `STORE` | yes; variables are global to the session |
| `SELECT`, `USE`, `CLOSE DATABASES` | yes, for existing engine tables |
| `SEEK`, `FOUND()`, `GO TOP`, `SKIP`, `EOF()` | yes |
| `APPEND BLANK`, `REPLACE` | yes; writes, so not usable in the read-only web shell |
| `TRIM`, `LTRIM`, `STR` | yes |
| `?` output | yes |

### Missing — language / control flow

- `PARAMETERS` and `DO name WITH args`.
- Bare procedure calls such as `InitDatabases`.
- `PRIVATE` (and any local/parameter scope); all variables are session-global.
- Procedure libraries / `SET PROCEDURE TO`.
- Line continuation `;` in `REPLACE ... ;` — the lexer rejects `;`.
- `SET SAFETY/STATUS/SCOREBOARD/DATE` (commented in the sample; `SET DATE` is missing).

### Missing — screen / interactive

- `CLEAR` in scripts (only the web action handles it; `Shell::run_line` doesn’t).
- `@ row,col TO row,col DOUBLE` boxes.
- `@ row,col SAY ...` and `@ ... GET ... PICTURE ... RANGE ...`.
- `READ`.
- `INKEY(0)` waits.
- Dynamic screen row `@ nRow, ...`.
- Terminal `BROWSE` inside a script is also not a web feature.

These are not appropriate for the read-only web shell. They belong to either the CLI/TUI or to
MiniSheet as the app layer.

### Missing — functions used by the sample

- `SPACE(n)`, `EMPTY(x)`, `REPLICATE(s,n)`.
- `DATE()`, `DTOC(date)`.
- `INKEY(0)`.
- `FILE("...DBF")` (only `TABLEEXISTS` exists; `.DBF` is a file concept).
- `CREATE STRUCTURE EXTENDED`, `CREATE ... FROM`, `ZAP`, `ERASE`, `INDEX ON ... TO ...`.
- `DOUBLE` box keyword, `PICTURE`, `RANGE`.

`SET DATE GERMAN`, `SET SAFETY`, `SET STATUS`, `SET SCOREBOARD` are commented out; if enabled,
they are additional missing options.

### Missing — DBF/DDL and data mapping

- `FILE("CUSTOMER.DBF")` / `.DBF` filenames. Docket tables are engine objects, no files.
- `CREATE STRUCTURE EXTENDED TO TempStru` + `CREATE Customer FROM TempStru` (DBF DDL).
- `ZAP`, `ERASE`.
- `INDEX ON CUST_ID TO Customer` (index creation; `INDEX ON` absent).
- `USE Customer INDEX Customer`: requires a table `Customer` and an index/tag `Customer` (or a
  field with an index); the sample’s names do not match the current shared tables
  (`CUSTOMERS`, `ORDERS`, with `CUSTNO`, not `CUST_ID`).
- `Customer`, `Invent`, `Invoice` tables do not exist; Docket has no `CREATE TABLE` language.
- `DESC` as a field name is legal in the engine but is a poor/reserved-looking name.
- `FIELD_NAME`, `FIELD_TYPE`, `FIELD_LEN`, `FIELD_DEC` are DBF structure metadata; no equivalent
  needed if tables are created through the engine admin path.

### Missing — data integrity

- The invoice path updates three tables (`Invent`, `Customer`, `Invoice`) with no transaction.
  A failure mid-way leaves inconsistent stock/balance/invoice state.
- No record/file locking, no optimistic version precondition, no idempotency key.
- This is a correctness gap, not just a syntax gap.

## 3. Why this sample is not a web app

It is a **terminal menu application**:

- `CLEAR`, `@ ... TO`, `@ SAY/GET`, `READ`, `INKEY(0)` are terminal I/O.
- `DO WHILE .T.` is an interactive event loop; the web shell now bridges `ACCEPT`/`INPUT`
  prompts, but has no `@` screen drawing.
- `GET`/`READ` are the form/input model; the web shell uses `ACCEPT`/`INPUT` prompts, not
  positioned `@` forms.
- The web shell is interactive/writable now; writes work, but the screen layer still does not.

Putting screen commands into the web server would be wrong. The natural mapping is:

- **MiniSheet** for the menu/forms/lookups/report surface (cells, actions, reports).
- **Docket scripts** for the data operations, called by MiniSheet actions.
- **Patricia** for tables/indexes; table creation via the engine admin API, not DBF DDL.
- **Plateau** for charts/valuation analytics, if needed.

## 4. Recommended order

1. **Decide the target surface.** Terminal compatibility or MiniSheet app?
   - Terminal compatibility requires a screen layer and a procedure engine.
   - MiniSheet requires translating forms/actions and replacing `@`/`READ`/`INKEY`.
2. **Procedure model**: `PROCEDURE`/`DO name`/`RETURN` and `DO CASE` are done; next
   `PARAMETERS`/`WITH`, then `PRIVATE`/scope.
3. **Control flow**: `DO CASE` is done.
4. **Syntax/functions**: `;` continuation, `SPACE`, `EMPTY`, `REPLICATE`, `DATE`, `DTOC`.
5. **DDL mapping**: `FILE` → `TABLEEXISTS`, `CREATE`/`ZAP`/`ERASE`/`INDEX ON` → engine admin
   or new Docket DDL commands; rename `Customer`/`CUST_ID` to the actual engine tables or create
   matching tables.
6. **Data integrity**: multi-table invoice posting needs a transaction/compensation and
   idempotency; no silent partial writes.
7. **Screen layer**: terminal ANSI/TUI (CLI) or MiniSheet (web). Not the read-only web shell.

## 5. Minimal translation if you want to try the data logic now

- Replace the bare `InitDatabases` with `DO scripts/InitDatabases.dkt`.
- Procedures can stay in the same `.dkt`; call `DO CustModule` (or split files if preferred).
- `DO CASE` is supported; no rewrite needed.
- Remove all `CLEAR`, `@ ... TO`, `@ ... SAY/GET`, `READ`, `INKEY`; use `?` for output and drive
  inputs from a script/host.
- Replace `PRIVATE` with ordinary variables (global), accepting the leak; or prefix names.
- Replace `SPACE(n)` with `""` and `EMPTY(x)` with a comparison for now.
- Replace `FILE(...)` with `TABLEEXISTS("CUSTOMER")`.
- Create `Customer`/`Invent`/`Invoice` through the engine admin path with matching fields and
  indexes; `INDEX ON` and `CREATE` are not in the language.
- The web shell can now run prompts and writes, but it does not parse `@`/`READ`.

This is a rewrite of the shell, not a compatibility switch. No code was changed for this
analysis.
