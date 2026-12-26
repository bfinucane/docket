# Docket web UI — Browser + Terminal tabs

Status: **interactive, writable shell + `.dkt` Files editor implemented**; `[UNSAVED]` marker
wired to Patricia `GET /v1/status` (new engine builds); editable cells/live sync pending.
Scope: the Docket user interface only. MiniSheet builds interactive apps; Plateau builds charts.

## 1. The three surfaces

| Surface | Owns | Does not own |
|---|---|---|
| **Docket web UI** | table browser, dBASE terminal/console, session state | app building, charts |
| **MiniSheet** | forms, click actions, reports, interactive apps | charting, Docket internals |
| **Plateau** | charts/analytics over `/v1/datasets` | Docket screens or scripts |

```
Docket web UI ──HTTP──▶ Docket server :5190 ──/v1/tables──▶ Patricia :8080
MiniSheet app ──/api/execute──▶ Docket server
Plateau ──/v1/datasets──▶ Patricia (record tables via the dataset adapter)
```

## 2. Docket web UI

One page, two tabs, served by the Docket server:

```
┌──────────────────────────────────────────────────────────────┐
│ Docket   [Browser] [Terminal]    CUSTOMERS  ORDER ROWID  REC 1/3 │
├──────────────────────────────────────────────────────────────┤
│ Browser tab: table picker, schema, paged grid, current row,    │
│               filter/order, edit, BROWSE-style navigation      │
│ Terminal tab: command input, history, output, session status   │
└──────────────────────────────────────────────────────────────┘
```

### Browser tab

- table picker + schema (`/api/tables`, `/api/tables/<t>`);
- paged rows (`/api/tables/<t>/rows?limit=&after=`);
- current row, order, filter, `SET DELETE` state; SET switches for DELETE/EXACT/TALK/
  HEADING/CENTURY render as green/grey toggles (click toggles the SET); Browser rows always
  include tombstones, marked `*`;
- column filter row (Enter applies via `SET FILTER TO`) and indexed header/Sort selector
  (`SET ORDER TO`); a sticky bottom bar shows the equivalent `USE`/order/filter statements;
- edit the selected row's field (same merge path as `BROWSE`/`REPLACE`);
- page navigation, goto record, refresh;
- writes use the same session as the terminal; editing cells is the next UI step.

### Files tab

- left sidebar lists every server file from Patricia `/v1/files` (name + version, active item);
- loads the selected file into the monospace editor on the right;
- **New** creates an empty key; **Upload** reads a local text file into a chosen server key
  (`scripts/` for `.dkt`, `imports/` for `.csv`, `uploads/` otherwise);
- **Save** sends `PUT /api/files/content`; **Rename** copies+deletes with rollback;
  **Delete** uses a two-click inline confirmation; **Reload** re-reads;
- **Run** is enabled for `.dkt` only and executes `DO <key>`;
- duplicate create/upload is rejected (409); storage stays in Patricia.

### Terminal tab

A **50×80 text screen**, not an HTML footer:

- output occupies the screen; the command prompt/input is on its last row
  (`Docket>`), not in a separate bottom input pane;
- forms replace the screen; there is no Submit button — Enter ends `READ`;
- command history; session status;
- `?` / `??` print to the console;
- `CLEAR` clears the console pane (not ANSI screen/cursor state);
- `@` lines build a 50×80 screen; `READ` shows a form pane with inputs at their fields
  (no footer prompts) and submits all values together;
- `BROWSE` switches to the Browser tab (and selects the current table);
- `USE`, `SELECT`, `SET ORDER/FILTER`, `SEEK`, `LOCATE`, `LIST`, `SUM`, `STORE`,
  `IF`/`DO WHILE` affect the shared session;
- `DO scripts/...` runs a Patricia-hosted `.dkt` script in the same session; `.files [prefix]`
  lists metadata keys. Scripts can write; `ACCEPT`/`INPUT` are answered through
  `/api/pending` + `/api/input` (the prompt is inline; the terminal input answers it);
- no PTY, no full-screen terminal; this keeps the browser the only renderer. The web
  Terminal fills the available height, wraps at 160 columns, retains scrollback and has
  scrollbars; `@`/`READ` forms still use the fixed 50×80 screen.

## 3. Session model

The two tabs share **one Docket session**:

- terminal `USE`/`SET ORDER`/`SET FILTER`/`SEEK` moves the browser's table/current row;
- browser navigation moves the terminal's cursor (the terminal sees `RECNO()`);
- edits in either tab reload the other's view;
- a session id travels in a cookie (or `/s/<id>`); “New session” resets work areas;
- optional: “separate session” per tab later, but the default is shared.

MiniSheet actions are **not** this session: they use the stateless headless `/api/execute`
(see [MINISHEET-INTEGRATION.md](MINISHEET-INTEGRATION.md)). A click in a sheet must not move
someone’s interactive cursor.

## 4. Server API (implemented core)

| Route | Purpose |
|---|---|
| `GET /` | app shell (two tabs) |
| `POST /api/login` | browser login (`{"user","password"}` → Patricia token) |
| `GET /api/session` | current area, table, order, filter, cursor, counts, `unsaved`, `authenticated` |
| `POST /api/session/new` | reset session |
| `POST /api/session/refresh` | drop the cursor cache and re-read |
| `POST /api/execute` | run one terminal command/script in the session; blocks on `ACCEPT`/`INPUT` |
| `GET /api/pending` | current prompt, or null |
| `POST /api/input` | answer the waiting prompt |
| `GET /api/files?prefix=` | metadata file list |
| `GET /api/files/content?key=` | editable file content + version |
| `PUT /api/files/content` | save a new file version |
| `POST /api/files` | create/upload a new server file |
| `POST /api/files/rename` | rename a server file |
| `DELETE /api/files/content?key=` | delete a server file |
| `GET /api/tables` | table list |
| `GET /api/tables/<t>` | schema |
| `GET /api/tables/<t>/rows` | paged rows |
| `POST /api/tables/<t>/rows/<key>` | edit (later; same policy as REPLACE) |
| `GET /tables/<t>.csv` | download |
| `GET /api/events` | server-sent session changes (later; polling first) |

- The page starts unauthenticated: a login overlay posts to `/api/login`; data routes return
  401 until the Patricia token is present. CLI login remains command-line.
- Terminal execution is serialized per session; one gateway thread per connection.
- The browser polls `/api/pending` and answers `/api/input`; SSE can replace polling later.
- The gateway’s static browser becomes this shell; `/api/execute` is new.
- The headless MiniSheet endpoint is a separate mode: no cookie/session, fresh state per call.

## 5. Screen commands in this UI

- `CLEAR` → clear the 50×80 screen and console output.
- `@ TO` → draw a box; `@ SAY` → write a label to the screen.
- `@ SAY ... GET` + `READ` → the form pane replaces the log/command input; inputs sit at
  their screen positions with their values, TAB moves, Enter submits all values together,
  and the next `READ`/line waits for that submit. Held Enter is ignored to avoid auto-advance.
- `ACCEPT`/`INPUT` → inline terminal prompt through `/api/pending` + `/api/input`.
- `WAIT` → not parsed; use sheet cells or a browser form.
- `BROWSE` → switch to Browser tab; no nested full-screen UI inside the console.
- `SET COLOR`, `SET CONSOLE` → ignored/rejected; CSS owns appearance.

This is a **console profile**, distinct from the CLI/TUI and from headless MiniSheet:

| Profile | Screen commands |
|---|---|
| CLI/TUI | `CLEAR`/screen buffer; `@`/`READ` currently line fallback (ANSI form pending) |
| Web console | 50×80 `@`/`READ` form pane; `CLEAR`; `ACCEPT`/`INPUT` inline; `WAIT` unsupported |
| Headless | all screen commands rejected |

## 6. Boundaries

- **MiniSheet** owns app screens: forms, actions, reports, navigation between sheets. It calls
  Docket scripts for data/logic; it does not embed the Docket terminal.
- **Plateau** owns charts: it reads datasets, including record tables exposed by the dataset
  adapter; Docket does not grow a chart engine.
- **Docket** owns the table browser, the dBASE console, sessions, and script execution. It does
  not become a form designer or chart tool.

## 7. Milestones

1. **Shell — done 2026-12-13**: Browser tab + session API + console output for `?`; polling.
2. **Interactive, writable terminal — done 2026-12-13**: `/api/execute` in a shared session;
   history; `CLEAR`/`BROWSE`; writes; `ACCEPT`/`INPUT` via `/api/pending`/`/api/input`;
   `DO`/`.files` in a writable Shell.
3. **Files editor — done 2026-12-14**: `.dkt` list/load/save/reload/run, backed by Patricia
   `/v1/files`.
4. **Web login — done 2026-12-17**: login overlay → `/api/login` → Patricia token; data routes
   gated by 401; launcher no longer asks on the console.
4. **Edits**: browser field edit and in-grid `REPLACE`.
5. **Live sync**: SSE/WebSocket; browser/terminal state updates.
6. **MiniSheet bridge**: stateless `/api/execute` used by a sheet action.

## 8. Open questions

- Shared session by default — confirmed; how to expose “new session” and tab duplication?
- Polling interval vs SSE for the first cut.
- Where command history lives (client only vs server session).
- `BROWSE` switching: keep the terminal’s scrollback when returning?
- Auth: Docket users vs one service credential; cookies for the UI.
- Prompt UI: inline terminal prompt (no browser modal).
