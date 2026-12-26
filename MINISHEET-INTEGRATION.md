# MiniSheet as the dBASE app layer — integration sketch

Status: **slice 1 implemented (2026-12-21, handoff 040 / D44)** — inline `script` only, typed
`params`, fresh read-only Docket session, `output`/`vars`/`elapsedMs` returned, output shown in
the MiniSheet action status. The write slice (handoff 041/D45) accepts explicit
`readOnly:false` for a fresh writable headless session; writes run immediately (no prompt or
idempotency key), while terminal/screen/interactive commands stay rejected. Saved `.dkt` keys
and result binding are later slices. Docket route: `POST /api/headless/execute`; MiniSheet
proxy: `/docket/api/headless/execute`.
Owners: **Docket** (script execution + HTTP API) and **MiniSheet** (action type + UI); Patricia
owns the rows. This is an app-level interface, not an engine wire contract.

The idea: dBASE grew into systems for building interactive data apps (forms, menus, reports,
navigation, data entry). MiniSheet already has the UI primitives — sheets, cells, reports,
variables, click actions, lists, drill-downs. Docket supplies the data language and Patricia
supplies storage. Terminal-only dBASE commands do not belong in this model.

Product split:

* **Docket web UI** — Browser + Terminal tabs over one Docket session
([WEB-UI.md](WEB-UI.md));
* **MiniSheet** — interactive apps/forms/reports using Docket scripts;
* **Plateau** — charts over `/v1/datasets`.

This note is about the MiniSheet surface. The Docket web UI is specified separately.

\---

## 1\. Pieces today

```
Plateau / MiniSheet / Object Explorer ──/v1/datasets──▶ Patricia :8080
Docket browser ──HTTP──▶ Docket gateway :5190 ──/v1/tables──▶ Patricia :8080
Docket CLI/TUI ─────────────────────────────────────/v1/tables──▶ Patricia :8080
```

* MiniSheet actions are **local**: jump to a sheet, drill down, fill variables from formulas,
conditions. No network action exists.
* The Docket gateway is now **interactive and writable** (`/api/execute`, `/api/pending`,
`/api/input`); MiniSheet integration is still future work.
* The dataset adapter (handoff 033, prototype) exposes record tables as read-only cubes to the
suite. That is for OLAP clients, not for running dBASE programs.
* Docket has the dBASE language: `USE`, `LIST`, `SEEK`, `LOCATE`, `SET ORDER/FILTER`, `SUM`,
`COUNT`, `STORE`, `IF`, `DO WHILE`, `REPLACE`, `APPEND`, `DELETE`, `BROWSE`, `?`.

## 2\. Target shape

```
MiniSheet cell click
  └─ action type "docket"
       └─ POST /docket/api/execute        (same-origin via the MiniSheet proxy)
            └─ Docket server :5190
                 └─ /v1/tables ─▶ Patricia :8080
```

The browser never holds the Patricia credential. The Docket server holds one service credential
(for now), runs the script in a fresh session, and returns values/tables to the sheet.

## 3\. Two command profiles

|Profile|Used by|Commands|
|-|-|-|
|`terminal`|Docket CLI/TUI|everything, including `CLEAR`, `@ SAY/GET`, `BROWSE`, `WAIT`|
|`headless`|MiniSheet actions / HTTP|data + logic only|

Headless allows: `USE`, `SELECT`, `SET ORDER/FILTER`, `SEEK`, `LOCATE`, `SUM`, `COUNT`,
`AVERAGE`, `STORE`, `IF/ELSE/ENDIF`, `DO WHILE/ENDDO`, `?`/`??` (captured output), and writes
only when the action explicitly opts in.

Headless rejects, with a clear `unsupported\_headless` error:

* `CLEAR` and the other screen-control forms;
* `@ row,col SAY` / `@ ... GET` / `READ`;
* `BROWSE` (the sheet/report is the view);
* `WAIT`, `ACCEPT`, `INPUT`;
* `DO <file>` unless the file is inside the configured script directory (no arbitrary server
file reads);
* `SET COLOR`, `SET CONSOLE`, terminal-only SET state.

The `.dkt` text stays the same; the profile decides what is legal.

## 4\. Docket execute API (proposed)

`POST /api/execute`, same-origin through the MiniSheet proxy.

Request:

```json
{
  "script": "USE CUSTOMERS\\nSEEK customer\\n? NAME, BALANCE",
  "params": { "customer": "1001" },
  "readOnly": true,
  "limits": { "rows": 1000, "ms": 5000 }
}
```

* `script` is inline text or a named/saved script (open: inline first, saved later).
* `params` are injected as Docket memory variables before execution; scripts reference them as
`customer`/`m.customer`. No string interpolation.
* `readOnly` defaults to `true`; write actions must set it false and are separately permissioned.
* Limits are server-enforced; the response is bounded.

Response:

```json
{
  "ok": true,
  "output": \["Smith 120.5"],
  "vars": { "total": 150 },
  "table": {
    "columns": \["NAME", "BALANCE"],
    "rows": \[\["Smith", 120.5], \["Jones", 80.0]]
  },
  "elapsedMs": 12
}
```

Error:

```json
{ "ok": false, "error": { "code": "invalid\_argument", "message": "...", "line": 2 } }
```

Open: how to produce `table` structurally. `LIST` currently renders text. Options: a headless
`RETURN TABLE`/`OUTPUT TABLE` command, or have the server capture the last `LIST` as rows. The
first slice can return `output` + `vars` only and add `table` once the command exists.

## 5\. MiniSheet action shape (proposed)

Add a `docket` action type to the existing action editor (Location / Type / Condition / Mode,
Parameters, Variables):

* **Script**: inline text or a saved Docket script.
* **Parameters**: cell/formula → parameter name.
* **Results**: scalar → cell/variable; variable → variable; table → cell range.
* **Read-only**: default on; write actions require an explicit toggle and confirmation.
* **Condition**: existing formula condition.
* **On error**: show the Docket error in the action's cell/status, do not partially fill results.

Example:

```
Type: Docket
Script: lookups/customer.dkt        (USE CUSTOMERS; SEEK customer; ? NAME, BALANCE)
Parameter customer = A2
Result NAME   -> B4
Result BALANCE -> C4
Condition =A2<>""
Read-only: on
```

## 6\. dBASE app concepts → MiniSheet

|dBASE|MiniSheet/Docket|
|-|-|
|`@ row,col SAY`|cell label / `?` output captured into cells|
|`@ row,col GET`, `READ`|editable cell + action validation|
|menu/button|action cell (click)|
|`DO procedure`|Docket script, called by an action|
|`SET RELATION`/lookup|Docket script (`SEEK`/scan) or engine join|
|`BROWSE`|MiniSheet table block/report|
|`SET FILTER`/`LOCATE`|script parameters + filters|
|report / `SUM`|MiniSheet report + Docket aggregate|
|`APPEND BLANK`/`REPLACE`|write action (later; see §8)|
|`CLEAR`|not applicable; navigate/refresh the sheet|

## 7\. Execution model

* **Stateless per action**: a fresh `Session`, parameters in, values out. No lingering cursors,
work areas, or variables between clicks.
* **Concurrency**: multiple actions may run at once; each gets its own session; the engine
credential is shared by the Docket server.
* **Time/size limits**: per-action deadline and output/row caps; a timeout returns a typed error.
* **Determinism**: the same inputs and table state produce the same result; actions should not
depend on `RECNO()` from a previous click.

## 8\. Writes

Read-only first. When writes are added:

* explicit `readOnly:false` + a MiniSheet confirmation;
* idempotency key per action invocation (double-click must not append twice);
* one-row `APPEND`/`REPLACE` before bulk operations;
* optimistic concurrency: the wire currently has no row version on merge, so last-write-wins
must be documented or a version precondition added (engine change);
* audit: who ran which script, with what key;
* no `DELETE ALL`/`REPLACE ALL` from a sheet action without an explicit dangerous-action flag.

## 9\. Security

* Docket server holds the Patricia service credential; browser/MiniSheet never see it.
* MiniSheet proxy (`/docket` → 5190) keeps same-origin; direct CORS is the fallback.
* Headless profile rejects terminal commands and restricts `DO <file>` to a script root.
* Script authoring is trusted for now; later: per-script permissions, read-only scripts, and
per-user Docket auth.
* The dataset adapter (033) is separate: it makes tables queryable by OLAP clients; it does not
execute scripts.

## 10\. Milestones

1. **Read-only execute**: Docket `POST /api/execute` (inline script, params, `?` output, vars,
timeout), headless profile; MiniSheet action prototype calling it.
2. **Table results**: structured table shape + mapping to a cell range.
3. **Writes**: explicit mode, idempotency, confirmation; single-row first.
4. **App templates**: customer lookup, data-entry form, report action, navigation.

## 11\. Open questions

* Result table command/shape (new headless `RETURN TABLE` vs capture `LIST`).
* Inline scripts vs saved/versioned scripts; where scripts live.
* Stateless only, or an explicit session for multi-step wizards?
* MiniSheet proxy route vs direct CORS.
* User identity/permissions in Docket actions.
* Write idempotency and row-version preconditions.
* Timeouts/limits and error display in the action cell.

## 12\. Non-goals

* Emulating a terminal or `@ SAY` screen inside MiniSheet.
* Running `CLEAR`/`BROWSE`/`WAIT` as sheet actions.
* Moving Docket rows out of Patricia.
* Making the dataset adapter an execution endpoint.

## References

* [STATUS.md](STATUS.md) — Docket work log.
* [handoff 033](../contract/handoffs/033-docket-record-table-datasets.md) — tables as read-only
datasets.
* [DESIGN.md](DESIGN.md) — current Docket architecture.
* MiniSheet `README.md` — action/variable/report model; separate session owns that tree.

