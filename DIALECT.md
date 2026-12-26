# Docket — dBASE III/IV dialect

**Scope:** the dBASE III PLUS / dBASE IV command core, as a *new* dialect over Patricia. Not
FoxPro, not byte-level `.DBF` compatibility, not dBASE IV SQL mode. Where III and IV differ, both
forms are noted; the CLI takes the III core and the IV index/tag syntax as a superset.

**Compatibility rule:** semantics are documented and tested, not inherited bug-for-bug. A command
or option this document lists as *unsupported* must fail with a clear error, never silently
approximate. Anything missing from the wire is a follow-up handoff to the Patricia session.

## 1. Defaults and areas

| Setting | Default | Notes |
|---|---|---|
| `SET DELETE` (alias `SET DELETED`) | OFF | commands hide tombstones when ON; the Browser always shows them marked `*`; `RECCOUNT()` counts visible rows |
| `SET EXACT` | OFF | prefix comparison with `=`; `==` is exact |
| `SET CENTURY` | OFF | two-digit years in display; storage is ISO |
| `SET DATE` | AMERICAN | display only; internal dates are `YYYYMMDD` |
| `SET HEADING` | ON | column headings in `LIST`/`DISPLAY` |
| `SET TALK` | ON | status messages; scripts may turn it off |

Work areas: 1–10 (`A`–`J`), one table each. `SELECT <n|alias>` switches; `USE` opens in the
current area; `CLOSE` closes. Each area has its own order, filter, relation and cursor.

## 2. Commands — phase 1

### Opening and areas

```
USE [<table>] [ALIAS <alias>] [INDEX <index>]
SELECT <area|alias>
CLOSE [DATABASES | INDEXES]
```

- `USE` without a table closes the current area.
- `ALIAS` defaults to the table name.
- `INDEX <name>` selects an order at open time. `<name>` may be an index name
  (`ORDERS_CUSTNO`) or a field name that has an index (`CUSTNO`); the field is resolved to its
  first index. Without it the canonical key order is used.

### Reading

```
LIST   [<scope>] [FIELDS <expr list>] [FOR <cond>] [WHILE <cond>] [OFF]
DISPLAY [<scope>] [FIELDS <expr list>] [FOR <cond>] [WHILE <cond>] [OFF]
```

- `<scope>`: `ALL`, `NEXT <n>`, `RECORD <n>`, `REST`.
- `LIST` default scope `ALL`; `DISPLAY` default the current record and pages.
- `FIELDS` accepts expressions (`FIELDS name, balance * 1.1`), not just field names.
- `FOR` filters the scanned set; `WHILE` stops at the first false row.
- `TO PRINT` / `TO FILE` are deferred.

```
GO [TOP | BOTTOM] | GO <n> | GOTO <n>
SKIP [<n>]
```

`RECNO()` is the key-order rank; with deletes, either accept gaps or compute a rank (see DESIGN
§3). `BOF()`/`EOF()` are true at the ends; `SKIP` past the end sets `EOF()`.

### Editing

```
APPEND BLANK
APPEND FROM <file> [TYPE DELIMITER] [DELIMITER=","]
COPY TO <file> [TYPE DELIMITED] [DELIMITER=","]
REPLACE [<scope>] <field> WITH <expr> [, <field> WITH <expr> ...]
        [FOR <cond>] [WHILE <cond>]
DELETE [<scope>] [FOR <cond>] [WHILE <cond>]
RECALL [<scope>] [FOR <cond>] [WHILE <cond>]
```

- `APPEND BLANK` creates a row and moves the cursor to it; key allocation is the engine's.
- `APPEND FROM` imports server-side delimited text into the current table. `TYPE DELIMITER` and
  comma are defaults. A header row matching existing field names maps by name; otherwise columns
  map positionally to existing non-key fields. Unknown/extra columns and bad values fail. It only
  appends rows; it never creates or alters tables, dimensions or fields.
- `COPY TO` exports the current table view to a Docket-server file with a header and existing
  non-key fields; `TYPE DELIMITED` and comma are defaults. It round-trips with `APPEND FROM`.
- `REPLACE` default scope is the current record; it is a row *merge*.
- `DELETE`/`RECALL` are tombstone operations; `SET DELETE` (alias `SET DELETED`) controls
  command visibility. `PACK` is not a phase-1 wire operation. With `SET TALK ON`, DELETE/RECALL
  report the count; DELETE also warns when `SET DELETE OFF` leaves rows visible. `SET TALK OFF`
  suppresses those messages. `.status` shows all SET flags. The Browser is always an all-rows
  view and marks deleted rows `*`, regardless of `SET DELETE`.

### Rowset pipeline (client first slice)

```
LOCAL name := table
  |> WHERE(expr)
  |> EXTEND(alias := expr, ...)
  |> PROJECT(col, ...)
  |> GROUP BY(expr, ...)
  |> SUMMARIZE(alias := SUM/COUNT/AVG/MIN/MAX(...), ...)
  |> ORDER BY(expr [ASC|DESC], ...)
  |> LIMIT(n)
LIST ROWSET name
```

- The source is the base table's live rows; it does not inherit the current cursor filter/order.
- `=` follows `SET EXACT` (prefix when OFF), `==` is always exact, and `:=` is assignment/named
  output, never comparison.
- `LOOKUP` and `WINDOW` are not implemented in this slice and fail as `unsupported`; their
  server semantics are in handoff 042. With `supportsRowsetQuery`, the engine executes the
  pipeline and Docket applies any unpushed suffix locally; otherwise the client stages run.

### Order, seek, filter

```
INDEX ON <field> TO <name>                  && III form; phase 1 field only
INDEX ON <field> TAG <name> [OF <file>]     && IV form; phase 1 field only
SET INDEX TO <name>
SET ORDER TO <name> | SET ORDER TO TAG <name>
DELETE TAG <name>
SEEK <expr>
FIND <literal>
SET FILTER TO [<cond>]
LOCATE [<scope>] FOR <cond>
CONTINUE
```

- Phase 1 indexes are **single fields**; expressions (`UPPER(name)`, `state+city`) and `DESCENDING`
  / `UNIQUE` are phase 2 (engine gap 4, DESIGN §3).
- `SEEK`/`FIND` use the current order; `FOUND()` reflects the result.
- `SET EXACT OFF` prefix behaviour on character keys needs a prefix/range seek from the engine or a
  client scan (gap 3).
- `SET FILTER` and `LOCATE`/`CONTINUE` are client-side predicates over scans (gap 5).
- `SET ORDER TO` with no argument restores the key order; like `USE ... INDEX`, it accepts an
  index name or a field name that has an index.

### Relations

```
SET RELATION TO <expr> INTO <alias> [ADDITIVE]
SET RELATION TO
SET SKIP TO <alias>              && phase 2
```

`<expr>` is evaluated in the parent (usually a key field); the child is sought on its current order
or a named index. `alias->field` in an expression reads through the relation. The child key should
be indexed; otherwise the seek degrades to a scan, which is reported, not hidden.

### Aggregates

```
SUM [<scope>] [<expr list>] TO <var list> [FOR <cond>] [WHILE <cond>]
AVERAGE [<scope>] [<expr list>] TO <var list> [FOR <cond>] [WHILE <cond>]
COUNT [<scope>] TO <var> [FOR <cond>] [WHILE <cond>]
```

Phase 1 evaluates these client-side over the filtered scan. `TOTAL ON` (which creates a table) is
phase 2.

### Output and variables

```
? <expr> [, <expr> ...]
?? <expr>
STORE <expr> TO <var>
<var> = <expr>
```

Memory variables are session state; `m.<name>` is accepted as a qualifier. `PUBLIC`/`PRIVATE`/
`RELEASE`, arrays and `&` macros are deferred.

### Client/meta commands

```
.tables
.structure
.status
.help [command]
.login / .logout
.quit
```

Dot-prefixed commands are Docket meta commands; dBASE commands are bare. `.status` shows the
current area, table, key/record number, order, filter, relation and SET flags.

## 3. Expressions

Values: `C` (string), `N` (number), `D` (date), `L` (logical), `M` (memo, a string).

Operators, high to low:

```
^                     exponent (where accepted)
* / %                 arithmetic
+ -                   arithmetic; string concatenation (+); trim-concat (-)
< <= > >= = == <> # $ comparison / substring
.NOT.                 logical not
.AND.                 logical and
.OR.                  logical or
```

- `=` follows `SET EXACT`; `==` is exact; `$` is "is contained in".
- `+` on strings concatenates; `-` concatenates with trailing blanks of the left operand trimmed.
- Dates compare and subtract (days); date + number = date.
- Type mismatches are errors, not coercions (except the documented numeric/string formatting).

Phase 1 functions: `UPPER`, `LOWER`, `TRIM`, `LTRIM`, `RTRIM`, `LEN`, `SUBSTR`, `LEFT`, `RIGHT`,
`AT`, `SPACE`, `REPLICATE`, `STR`, `VAL`, `CTOD`, `DTOS`, `DATE`, `YEAR`, `MONTH`, `DAY`, `IIF`,
`MAX`, `MIN`, `RECNO`, `RECCOUNT`, `DELETED`, `FOUND`, `BOF`, `EOF`, `ALIAS`, `SELECT`,
`TABLEEXISTS` (alias `TABLEXISTS`).

`TABLEEXISTS("INVOICE")` is a catalog predicate: true/false without opening the table and without
touching the filesystem. `FILE()` is **not** implemented; if it is added, it should be a
compatibility/migration alias that checks a table name (stripping `.DBF`) or a path inside a
configured import/export root — never an arbitrary server file. For app logic, prefer
`TABLEEXISTS`.

Deferred: `&` macro substitution, `EVAL`, `TYPE`/`VARTYPE` beyond a basic form, user-defined
functions, `SET PROCEDURE`.

## 4. Display conventions

- Column widths come from the table definition; numerics right-aligned, dates formatted per
  `SET DATE`/`SET CENTURY`, logicals as `T`/`F`/`?`, memos truncated with a `MEMO` marker.
- `SET HEADING OFF` removes headings; `OFF` removes the record-number column.
- `LIST` streams; `DISPLAY` pages. A pager is optional.
- `SET MEMOWIDTH TO <n>` controls memo display width.

## 5. Errors

dBASE-shaped messages, with the wire error kept as a detail:

```
File does not exist
Unrecognized command verb
Variable not found
Data type mismatch
Record is out of range
End of file encountered
Beginning of file encountered
Table is not open
Index file is not open
Order is not set
```

## 6. Phase 2 and later

| Area | Deferred items |
|---|---|
| Indexes | expression indexes, `UNIQUE`, `DESCENDING`, `FOR`-filtered indexes |
| Relations | `SET SKIP`, many-to-many via `ADDITIVE` chains |
| Summaries | `TOTAL ON ... TO`, `SORT TO` (both create tables), `COPY TO` |
| Interactive | `BROWSE` raw-key + paged editable implemented; `EDIT`, `CHANGE`, `APPEND` (non-blank), `INSERT` deferred |
| Screens | 50×80 `@ TO`/`@ SAY`/`@ GET`/`READ`, `CLEAR`, basic `PICTURE`/`RANGE`; web form pane; CLI line fallback; dynamic row expressions/`INKEY` deferred |
| Programs | `.dkt` scripts with `DO <file>`, `PROCEDURE`/`DO <name>`/`RETURN` call stack, `DO CASE`/`OTHERWISE`, `ACCEPT`/`INPUT`, `PRIVATE` (accepted; globals), `IF/ELSE/ENDIF`, `DO WHILE/ENDDO`, `EXIT`, `LOOP`, `STORE`/assignment; `PARAMETERS` still deferred |
| Schema | `CREATE`, `MODIFY STRUCTURE` (engine DDL) |
| Maintenance | `PACK`, `ZAP`, `REINDEX` (engine/offline), transactions |
| SQL | dBASE IV SQL mode / a pass-through to the engine's SQL route (separate feature) |
| Help | `HELP` or `.help` prints the common command list in CLI, web, and scripts |

`DO <path>` resolves a Patricia metadata key (`scripts/...`) first; if no key exists, it falls
back to a local file. `.files [prefix]` lists the available keys. Patricia owns the bytes and
versions; Docket's Files tab edits `.dkt` files through `/v1/files` (no CSV editing, no local
repository). The web terminal supports `DO`/`.files` through the same writable shell;
`ACCEPT`/`INPUT` prompts are bridged to the browser via `/api/pending` + `/api/input`.

`PROCEDURE <name> ... RETURN` blocks in the same `.dkt` are registered before main code runs;
`DO <name>` calls the procedure if one exists, otherwise it falls back to a file/key. `RETURN`
returns to the caller. `ACCEPT <prompt> TO <var>` reads a string; `INPUT <prompt> TO <var>`
reads a number when possible. `PRIVATE` is accepted but variables are session-global in the MVP.
`DO CASE`/`CASE`/`OTHERWISE`/`ENDCASE` is implemented. `PARAMETERS`/`DO ... WITH` is still
deferred.

## 7. Known deviations

- **No direct `.DBF`/`.DBT` access.** The engine is the store; DBF import/export is engine work.
- **No code pages.** Strings are UTF-8; a compatibility import layer, if ever needed, is the
  engine's.
- **Memo** is a string field, not a block pointer; display behaves like a memo.
- **Field names** are mapped between dBASE's 10-character uppercase names and the engine's schema;
  the CLI reports the mapping rather than silently renaming.
- **`RECNO()`** is the key rank, not a byte offset; `PACK` does not renumber keys.
- **`SET EXACT`** is a client comparison; the engine's index seek is exact, so prefix seek needs a
  wire option or a scan.
- **`TOTAL ON` / `SORT TO`** need table creation and are not phase 1.
- **Work areas** are 1–10/A–J; more areas would be a later extension.

See [DESIGN.md](DESIGN.md) §3 for the wire mapping and the gaps that go back to the Patricia
session.
