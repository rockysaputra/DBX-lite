# Test scenarios: P4.1 explain plan and the pan/zoom canvas

Run these on the build made after P4.5 ("Build 4"). "Tauri" is the normal DBX Lite app. "GPUI" is `dbx-gpui`. Do each step in both apps, side by side, at the same window size, theme and sidebar width. The explain steps use the PostgreSQL, MySQL and SQL Server containers; Oracle has no container, so S4 is parser fixtures plus a look at a saved connection.

Automated coverage (written during P4.1, run at Build 4):
- `cargo test -p dbx-gpui` runs these integration files:
  - `explain_parsers` and `explain_parsers_text_xml`: PostgreSQL, MySQL, Oracle and SQL Server plan parsers, JS number and `toFixed` text, `JSON.stringify` of the raw plan, runtime counters, rejection messages;
  - `explain_layout`: the plan-canvas layout, categories, heat, edges, cost shares, row mismatch;
  - `explain_run`: every branch of `explainTabSql` against a fake backend (PostgreSQL plain and ANALYZE, MySQL table then JSON and the ADB fallback, Oracle agent, SQL Server SHOWPLAN and STATISTICS XML), refusals (`unsafe`, `empty`, `unsupported`, skipped types), the connect step (a failure is the plan error, a refusal never connects), cancel and late answers, session ids and closes;
  - `explain_viewer`: Tree, Summary, Raw and Table tabs, the view watch, the details popover;
  - `explain_diagram`: the Canvas tab (cards, badges, inspector, legend, zoom controls, fit, selection, re-mount, narrow-window inspector);
  - `explain_wiring`: the toolbar Explain / Stop and Autotrace, Mod+E, the parameter dialog, refusal and error toasts (a connect failure toasts its text, MySQL and Oracle toasts are translated), the target change, tab close, the saved `explain` view, `hasQueryOutput`, the tab activity mirror, and leaving and returning to the Explain view;
  - `canvas_surface`: the pan/zoom canvas (UI scale, drag and wheel pan, wheel and pinch zoom, fit waiting for bounds, culling, Space pan, middle-button pan, pointer leave, `scroll_to`);
  - `explain_servers`: `#[ignore]`, reads `DBX_GPUI_TEST_PG_URL`, `DBX_GPUI_TEST_MYSQL_URL` and `DBX_GPUI_TEST_MSSQL_URL`; run with `--ignored` against the containers.
- Lib unit tests in `widgets/canvas/model`, `explain/{tree,viewer}`, `query/toolbar` and `query/result_pane`.
- `node scripts/gpui/check-all.mjs`. Its "explain parity drift" step compares the parsers, the layout and the JS text rules with the Vue source and the fixture (`scripts/gpui/explain-parity.mjs`; its own test is `explain-parity.test.mjs`).

## Before you start

- **Test databases.** Use the local containers, bound to 127.0.0.1 only, password `DbxTest2026`:

  | Database | Address | User |
  |---|---|---|
  | PostgreSQL | `127.0.0.1:55432` | `postgres` |
  | MySQL | `127.0.0.1:53306` | `root` |
  | SQL Server | `127.0.0.1:51433` | `sa` |

- **Same connections in both apps.** Create them in Tauri first, then use the GPUI importer.
- **Test objects.** In each database a schema or database `p41` with `orders (id primary key, customer_id int, created_at timestamp, amount numeric)` with 5000 rows and `customers (id primary key, region text, name text)` with 500 rows, plus an index on `customers(region)`.
- **Query used below ("the join").** `select o.id, c.name from orders o join customers c on c.id = o.customer_id where o.created_at >= '2026-01-01' order by o.created_at desc limit 100`.
- **Window.** Start at 1440 x 900 so the inspector is visible (it hides below 768 design px).

## S1: PostgreSQL

Steps:
1. Open a query tab on the PostgreSQL connection. Run Explain (toolbar, or Mod+E) on the join.
2. Look at the Canvas tab: the selected card, the inspector, the legend and the cost badges. Then open Tree, Summary and Raw.
3. Turn Autotrace on and Explain again.
4. Replace the SQL with `update p41.orders set amount = 0` and Explain with Autotrace on. Then turn Autotrace off and Explain `drop table p41.orders`.

Expected:
- **Plain explain.** The Canvas preselects the hottest node. The inspector, legend and cost shares equal Tauri's, including the heat colours and the edge widths.
- **Autotrace.** An `ANALYZE` badge, `×` flags where estimated and actual rows differ, and Planning Time and Execution Time on the root node.
- **Refusals (step 4).** A write is refused as `unsafe`: a 5 s toast "unsafe" text and the reason shown in the viewer. Nothing is sent to the server.
- **Expected difference.** The details popover text is not selectable in GPUI (parity-gaps).

## S2: MySQL

Steps:
1. On the MySQL connection, Explain the join.
2. Look at the tabs. Open Table and Canvas.
3. Explain `select * from p41.no_such_table`.

Expected:
- **Tabs.** Table and Canvas are both present; Table shows the traditional EXPLAIN rows, Canvas the JSON plan.
- **Errors (step 3).** The viewer shows the error. A JSON error keeps the table that was already fetched. The 5 s toast shows the same translated text as the viewer.

## S3: SQL Server

Steps:
1. On the SQL Server connection, Explain the join (SHOWPLAN).
2. Turn Autotrace on and Explain again (ACTUAL).
3. Explain a script of two batches separated by `GO`.
4. Explain a query that returns no plan (for example `select 1` on a database where the server returns no showplan row).

Expected:
- **SHOWPLAN, then ACTUAL.** The ACTUAL plan shows runtime counters, with parallel and nested-loop rows as in Tauri.
- **Two batches.** Refused as `unsafe`.
- **No plan (step 4).** The error "SQL Server did not return ShowPlan XML", as in Tauri (Vue's `explain.empty` text is never reached there).
- **Session.** The statement is not left in plan-capture mode: run `select 1` normally afterwards and get rows, not XML.

## S4: Oracle (no container)

Steps:
1. Run the automated parser tests (`explain_parsers`).
2. With a saved Oracle connection, if one exists, Explain `select * from dual` and a DML statement in both apps.

Expected:
- **Parser.** Passes against the fixtures.
- **Saved connection.** The visible fields match Tauri. DML is explained (not refused) in both apps. An agent error shows the same translated text in the viewer and the toast.

## S5: Controls

Steps:
1. Start an Explain on a slow query (a `pg_sleep` in a subquery of an `EXPLAIN ANALYZE`) and click Stop while it runs.
2. Press Mod+E in the editor, with and without a selection.
3. Explain `select * from p41.orders where id = :id`.
4. Turn Autotrace on in one tab, then look at a second tab.
5. Narrow the window until the toolbar folds into the More menu.
6. Disconnect the server (stop the container), then Explain on a tab that was connected.

Expected:
- **Stop.** The Explain button becomes Stop while running. Stop cancels, nothing late is shown, and the sessions are closed.
- **Mod+E.** Explains the selection, else the statement at the cursor.
- **Parameter dialog.** Opens for `:id`; Cancel starts nothing.
- **Autotrace.** One app-wide flag: both tabs show the same state.
- **Narrow width.** Explain and Autotrace are reachable from the More menu.
- **Connect failure (step 6).** The viewer shows the connection error and the toast shows that same error, not "No SQL to explain".

## S6: Canvas

Steps:
1. On a plan with at least six nodes, use zoom out, fit and zoom in, and watch the percentage.
2. Drag the background; click a card.
3. Pan with the wheel and with a trackpad. Drag with the middle mouse button.
4. Open the tab at a window width below 768 design px.
5. Switch Tree, then Canvas.

Expected:
- **Zoom.** Steps of 15 %, between 50 % and 160 %, as in Tauri.
- **Drag and click.** A background drag pans; a card click selects and never pans.
- **Wheel, trackpad and middle button.** The view pans. The wheel never zooms.
- **Fit.** The view is fitted when the tab opens.
- **Narrow window.** The inspector is hidden.
- **Switching tabs (step 5).** Coming back shows the hottest node selected, fitted, at the top-left.
- **Expected difference.** No scrollbars in GPUI (parity-gaps).

## S7: Other tabs

Steps:
1. Tree: collapse and expand nodes, open a node's details popover.
2. Summary.
3. Raw on PostgreSQL (JSON), SQL Server (XML) and Oracle (text).
4. Table (MySQL).

Expected:
- **Tree.** Collapse and details match Tauri; the details popover text cannot be selected in GPUI.
- **Summary, Raw, Table.** The same rows and text as Tauri. Raw pretty-prints JSON with 2 spaces and shows numbers as JS does (`24000`, not `24000.0`).

## S8: State

Steps:
1. Explain, then change the tab's database.
2. Start an Explain, then close the tab while it runs.
3. Explain, switch the output to Results and back to Explain.
4. Explain, then quit and restart the app.
5. In the result pane, click Explain Plan with and without any output.

Expected:
- **Database change.** The explain result is cleared.
- **Close while running.** The explain is cancelled; no error toast.
- **Return to Explain.** The viewer starts over on the Canvas tab (as Tauri, which mounts it again).
- **Restart.** The `explain` view is restored and empty ("no plan" text), as Tauri; the plan is not saved.
- **Explain Plan button.** Enabled only when the tab has output.
- **Expected differences.** Mod+Enter still runs while explaining (as Tauri). On a blank line between two statements the Explain button stays enabled in GPUI and a click toasts "No SQL to explain" (parity-gaps).

## Canvas manual checks (M1 to M3)

"Tauri" is the normal DBX Lite app; "GPUI" is `dbx-gpui`. The canvas is `widgets::canvas`; any host works (explain plan first, the ER diagram next).

1. **Clipped pixels.** Zoom in to 160 % on a plan wider than the surface and pan so edges and card text run past each side. Nothing may paint outside the surface: not over the toolbar row, the tab bar, the sidebar or the result grid. The test platform has no rasteriser, so only the content mask is asserted (`with_content_mask` bounds equal the surface bounds).
2. **Pointer capture outside a real window.** Press on the background, drag the pointer out of the window (over the desktop or another app) and release there. Back in the window the canvas must not be stuck panning: it follows no more moves, and the next press starts a fresh pan. Repeat for a release over the title bar and over the sidebar. The tests only move to far positions inside a 1000 x 800 test window.
3. **Space key-up.** On a host with Space-drag (the ER diagram): hold Space, then Cmd+Tab away and release Space in the other app, come back: the canvas must not pan without Space held. Do the same by clicking another pane while Space is held. The test platform delivers no key-up, so only the focus-loss and deactivation paths are tested.
