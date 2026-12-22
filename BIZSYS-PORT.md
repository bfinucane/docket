# BIZSYS terminal port plan

Status: **MVP running 2026-12-13** (`scripts/BIZSYS.dkt`). Target: run a BIZSYS-style terminal
app first, then port the same flows to MiniSheet. The web shell is now interactive/writable,
so BIZSYS's line prompts and writes work there too; `@`/`READ` screen commands do not.

MVP evidence: procedures/`DO`/`RETURN`, `ACCEPT`/`INPUT`, `PRIVATE` no-op, `SET EXACT ON`.
Tables `CUSTOMER`/`INVENT`/`INVOICE` were pre-created on 8080; the walkthrough added
Smith/Berlin, Widget/stock 5, posted an invoice for 2, and verified balance 20 / stock 3 /
invoice total 20. Data is unsaved. Screen boxes, DDL, report screen and transactions remain
cut/deferred.

## 1. Two tracks

```
Terminal track (Docket CLI)          MiniSheet track (later)
procedures, screens, DDL, writes     sheets/actions calling Docket scripts
        │                                   │
        └──────── same data/language ───────┘
```

- **Terminal track first**: proves the language, procedures, screen model, DDL and write flows.
- **MiniSheet track later**: maps menus/forms/lookups to sheets and actions; replaces `@ GET`/
  `READ`/`INKEY` with cells and clicks; reuses the data scripts.

## 2. Terminal stages

### T1 — procedure/control core

- `PROCEDURE <name> ... RETURN` blocks in one `.dkt`.
- `DO <name>` resolves a procedure before a file/key; recursion depth cap.
- `DO CASE` / `CASE` / `OTHERWISE` / `ENDCASE`.
- `PRIVATE` accepted (initially session-global; real scope later).
- `PARAMETERS` / `DO <name> WITH ...` (second half of T1).
- `;` line continuation.
- Functions used by the sample: `SPACE`, `EMPTY`, `REPLICATE`, `DATE`, `DTOC`.
- `INKEY(0)` initially line-based: "Press Enter".
- `RETURN` returns to the calling procedure; at top level it stops the script.

The sample’s bare `InitDatabases` is changed to `DO InitDatabases`; that is also the correct
dBASE form.

### T2 — terminal screen layer

- `CLEAR`.
- `@ row,col TO row,col [DOUBLE]` box drawing.
- `@ row,col SAY <expr>`.
- `@ row,col SAY <expr> GET <var> [PICTURE ...] [RANGE ...]`.
- `READ`: collect the pending GETs in order, applying PICTURE/RANGE.
- `INKEY(0)`: wait for Enter (line-based first; raw key later).
- Screen buffer/ANSI clear-home; no mouse.
- `SET COLOR`/status/scoreboard remain unimplemented (the sample comments them out).
- `PICTURE "@!"` uppercase; `"9"`/`"9999"` integer; `"99999.99"` decimal; basic `RANGE`.
- Screen commands are rejected in the web/headless profile.

### T3 — bootstrap / DDL

The sample uses DBF DDL (`CREATE STRUCTURE EXTENDED`, `CREATE ... FROM`, `ZAP`, `ERASE`,
`INDEX ON`, `FILE`). Docket has no DBF files. Choose:

- **Preferred:** add Docket-native `CREATE TABLE`, `INDEX ON <field> TO <name>`, `DROP TABLE`,
  `ZAP` using the engine admin `.table`/index routes; map `FILE("X.DBF")` to
  `TABLEEXISTS("X")`.
- **Fast demo:** pre-create `Customer`, `Invent`, `Invoice` with the exact sample fields and
  indexes; replace `InitDatabases` with `TABLEEXISTS` checks and skip DBF DDL.
- Either way the sample’s `FILE("...DBF")` is a compatibility predicate, not a filesystem call.

Sample schema to create:

```
Customer: CUST_ID C6, NAME C30, CITY C20, BALANCE N10.2; index CUST_ID
Invent:   ITEM_ID C8, DESC C25, PRICE N8.2, QTY_HAND N5; index ITEM_ID
Invoice:  INV_DATE D8, CUST_ID C6, ITEM_ID C8, QTY N5, TOTAL N10.2
```

`DESC` is a poor field name; keep it only for compatibility.

### T4 — data integrity

The invoice procedure updates `Invent`, `Customer`, `Invoice` with no transaction. Before
trusting writes:

- validate stock and customer first;
- post all three updates with a transaction or a compensating rollback;
- idempotency key for a posted invoice (double click/retry);
- record locking or optimistic preconditions;
- a failure report that does not leave partial stock/balance.

### T5 — run BIZSYS

- Split the sample into one `.dkt` file with procedures (T1).
- Replace DBF bootstrap with T3.
- Replace/keep `@` screens (T2).
- Run in a terminal: `docket --engine ... --script scripts/BIZSYS.dkt`.
- Acceptance: add customer, add inventory, post invoice, see stock/balance/invoice updated;
  restart and saved data remains (user saves).

## 3. MiniSheet mapping (later)

| Terminal | MiniSheet |
|---|---|
| main menu | sheet with action cells |
| `@ ... GET`/`READ` | input cells + an action to validate/write |
| `DO CustModule` | action calling `DO scripts/CustModule.dkt` |
| `DO CASE` | actions/conditions or a dispatcher script |
| customer lookup | action script + result cells |
| invoice posting | action with confirmation and idempotency |
| stock report | report block + Docket query |
| `CLEAR`/`INKEY` | no equivalent; UI state instead |

The terminal track is the reference behavior; MiniSheet should call the same data scripts.

## 4. Minimum viable terminal demo (cut list)

Running the sample verbatim is not the cheapest path. For the first terminal demo, cut:

| Cut | Replacement |
|---|---|
| `@ ... TO` boxes, positions, `DOUBLE` | `?` / separator lines; coordinates ignored |
| `@ SAY` | `?` / `??` |
| `@ ... GET ... READ`, `PICTURE`, `RANGE` | `ACCEPT` / `INPUT` prompts; validate/convert with `TRIM`/`UPPER`/numeric input |
| `INKEY(0)` pauses | `ACCEPT "Press Enter" TO dummy`, or remove |
| `CLEAR` | optional `CLEAR` (ANSI clear) or just `?` headings |
| `PRIVATE` and `PARAMETERS` | session-global variables for the demo |
| `;` continuation | one line |
| `SPACE(n)` | `""` |
| `EMPTY(x)` | `TRIM(x) = ""` / `x = 0` |
| `REPLICATE("-", 68)` | a literal separator string |
| `DATE()` / `DTOC()` | a fixed string or `""` for the demo |
| `FILE("X.DBF")` | `TABLEEXISTS("X")` |
| `CREATE STRUCTURE EXTENDED`, `CREATE ... FROM`, `ZAP`, `ERASE`, `INDEX ON` | pre-create `Customer`/`Invent`/`Invoice` and indexes with the engine admin route |
| `InitDatabases` DDL body | skip it; tables are already there |
| stock report module | defer, or a simple `LIST`; no report screen |
| multi-table transaction | validate first, accept no rollback for the demo; add before trusting writes |

Keep:

- `PROCEDURE` / `DO name` / `RETURN` and the call stack;
- `DO WHILE`, `IF/ELSE`, `EXIT`, `RETURN`;
- variables (`x = ...`), `USE`, `SELECT`, `SEEK`, `FOUND()`, `GO TOP`, `SKIP`, `EOF()`;
- `APPEND BLANK`, `REPLACE`, `CLOSE DATABASES`;
- `ACCEPT` / `INPUT` for line prompts;
- `TABLEEXISTS`.

**MVP port shape**

- One `.dkt` with `PROCEDURE Main`, `CustModule`, `InvModule`, `SalesModule` (stock report
  optional).
- Pre-created tables:
  `Customer(CUST_ID, NAME, CITY, BALANCE)`, `Invent(ITEM_ID, DESC, PRICE, QTY_HAND)`,
  `Invoice(INV_DATE, CUST_ID, ITEM_ID, QTY, TOTAL)`, with indexes on `CUST_ID` and `ITEM_ID`.
- Menu via `ACCEPT` of a numeric choice + `DO CASE`.
- Customer/inventory add/lookup via `USE`, `SEEK`, `APPEND BLANK`, `REPLACE`.
- Invoice: validate customer/item/qty, update stock, balance, append invoice; no rollback yet.

**First code slice for this cut**: `PROCEDURE`/`DO name`/`RETURN` + `ACCEPT`/`INPUT` +
`TABLEEXISTS`/no-op `PRIVATE`. That is enough to run a ported menu; no `@`/`READ`/DDL/screen
layer.

## 5. MVP build order

1. **Done** — `PROCEDURE` blocks + `DO name` dispatch + `RETURN` call stack.
2. **Done** — `ACCEPT` / `INPUT` line prompts; `PRIVATE` accepted as a no-op; `TABLEEXISTS`.
3. **Done for the demo** — pre-created `CUSTOMER`/`INVENT`/`INVOICE` and indexes on 8080
   (unsaved).
4. **Done** — ported menu/customer/inventory/invoice in `scripts/BIZSYS.dkt`; stock report is
   the simple `?` version. `SET EXACT ON` is required for the empty-string checks.

That avoids `@`/`READ`, DDL, and report-screen work for the first running version. `DO CASE`
is implemented and used by the port; after the MVP, add the remaining compatibility features.

## 6. Deferred choices

- Native `CREATE TABLE`/`INDEX ON` instead of keeping pre-created tables.
- Full `@ SAY/GET`/`READ` screen layer instead of `?`/`ACCEPT`.
- Real `PRIVATE`/parameter frames instead of session-global variables.
- Multi-table transaction/compensation instead of validate-then-write.
- Report screens, `PICTURE`/`RANGE`, `INKEY`.

No code changed by this plan.
