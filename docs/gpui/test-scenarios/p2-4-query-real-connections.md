# Test scenarios: P2.4 query on real connections

Run these on the single build made after P2.8. "Tauri" is the normal DBX Lite app. "GPUI" is `dbx-gpui`. Do each step in both apps, side by side, at the same window size, theme and sidebar width. Use the default settings in both apps unless a step says otherwise.

Automated coverage (counts are filled in at the end of P2.4):
- `cargo test -p dbx-gpui`: lib, `query_parity`, `query_executor`, `query_open`, `query_servers` (SQLite always; PostgreSQL, MySQL and SQL Server against local containers).
- `node scripts/gpui/check-all.mjs`. Its "query parity drift" step compares the GPUI execution rules with the Vue source.

## Before you start

- **Test databases.** Use your own databases or the local test containers. The containers are bound to 127.0.0.1 only, with password `DbxTest2026`, and are deleted after P2.8:

  | Database | Address | User |
  |---|---|---|
  | PostgreSQL | `127.0.0.1:55432` | `postgres` |
  | MySQL | `127.0.0.1:53306` | `root` |
  | SQL Server | `127.0.0.1:51433` | `sa` |

- **Same connections in both apps.** Create them in Tauri first. Then run the GPUI importer, or create the same connections in GPUI with the P2.2 dialog.
- **Test objects.** In each test database, create a schema or database `p24` with:
  - a table `orders (id primary key, customer text, amount numeric)` with 250 rows;
  - a table `customers` with 40 rows.
- **A SQLite file** with the same two tables.
- **A throwaway connection** marked "Production" in its Advanced tab, and one marked "Read-only". Point both at a test database you can lose.
- **Data folder.** GPUI keeps its data in `~/Library/Application Support/com.dbx.lite.gpui-dev/`. Tauri's data is not touched.

## S1: Open a query tab from every entry point

Steps:
1. With no tab open, click **New Query** in the toolbar.
2. Press `⌘T`.
3. On the welcome screen, click **New Query**, then click a quick-start connection row.
4. In the sidebar, right-click a connection → **New Query**. Then right-click a database, a schema and the table `orders` → **New Query**.
5. Delete every connection (or start on an empty data folder) and look at the toolbar and the welcome screen.
6. Save a SQLite connection whose file is in a folder that does not exist, then click **New Query** with it as the first connection (or click its quick-start row).

Expected:
- **Target.** Each tab opens on the same connection, database and schema as in Tauri:
  - the active tab's target first;
  - else the selected tree node's target;
  - else the active connection's default database;
  - else the first connection's.
- **From a table.** The editor already holds `SELECT * FROM <orders, quoted as in Tauri>`, with the caret at the end.
- **Tab title.** `Connection@database`. With "Shorten tab titles" on, just the connection name.
- **No connections.** New Query is disabled in the toolbar and on the welcome screen, and `⌘T` does nothing, as in Tauri.
- **Quick start and the active connection.** The row makes its connection the active one and connects without opening its tree row; the tab opens at once and takes the connection's default database (the first database for MySQL without one, `postgres` for PostgreSQL, `main` for SQLite) when the list arrives.
- **A failed connect.** A toast "Connection failed: ..." for 5 seconds. The tab stays open, as in Tauri.
- **New tab position.** GPUI appends the tab at the end of the strip; Tauri inserts it after the active tab (P2.7).

## S2: Generate SQL

Steps:
1. Right-click `orders` → **Generate SQL** → SELECT, then INSERT, UPDATE and DELETE.
2. Select `orders` and `customers` together, right-click → Generate SQL → SELECT.
3. Right-click → Generate SQL → DDL.

Expected:
- **Templates.** Each opens a new query tab with the same SQL text as Tauri, character for character: column lists, quoting and placeholders.
- **Two tables.** One tab titled `SELECT - orders, customers`, holding both statements.
- **DDL.** Disabled in GPUI until P2.8 (it needs Tauri's SQL formatter). Tauri opens it.

## S3: Editor toolbar

Steps:
1. Open a PostgreSQL query tab. Compare the toolbar above the editor with Tauri's.
2. Repeat on MySQL, SQL Server, SQLite and a Redis connection.
3. Narrow the window step by step until the toolbar folds.
4. Give the connection a colour in Edit, then look again.

Expected:
- **Run button.** A small square Play button (24 px), green-tinted. No "Run" text and no shortcut text on the button. Its tooltip reads "Execute selection/query (⌘↵)".
- **Order of the icons after Run.** Preview changes (only for UPDATE/INSERT/DELETE text), Explain, Autotrace "A" (every database type), Format, Compress, keyword case "A", spell-check, INSERT hints, Save, Open SQL file, Import result archive, paste-as-IN-list, multi-database execute.
- **Transaction group.** "Tx: A" on its own after a thin divider, for PostgreSQL, MySQL and Oracle (the other types have none). Click it: the badge turns to "M" and the button turns orange. While a transaction is open, a green check (Commit) and a red undo arrow (Rollback) appear beside it. When the server rolled an idle transaction back, an amber banner under the toolbar says so and has an X to dismiss it.
- **Right side.** The connection colour bar (when coloured), the connection picker with the database logo, the database picker, the clear-database X and "Set default database", then the schema picker (PostgreSQL and SQL Server).
- **Per type.** Oracle (a single-database type) has no database picker, SQLite has one; MySQL has no schema picker; Redis shows the shield and no Explain, no Format, no spell-check and no INSERT hints.
- **Later features.** The same buttons appear in the same places, greyed out:
  - Preview changes, Format, Compress, keyword case, spell-check, INSERT hints, paste-as-IN-list (P2.8);
  - Explain and Autotrace (P4);
  - Save and Open SQL file (P2.7);
  - Import result archive and multi-database execute (P3);
  - the Redis shield (P5).
- **Folding.** As the window narrows, icons move into a "…" menu in the same order as in Tauri. The pickers stay until the narrowest step. `Esc` closes the "…" menu.
- **Colour.** The whole toolbar gets a light wash of the connection colour.

## S4: Switch connection, database and schema

Steps:
1. In the toolbar, open the connection picker, search for another connection and pick it.
2. Open the database picker and pick another database. Click the X to clear it.
3. Click **Set default database**, then click it again ("Default DB" with a check).
4. On PostgreSQL, pick another schema.
5. On a connection with several databases and none chosen, run `select 1`.
6. Open each picker and press `↓` and `↑` while the search box has the focus, then `Enter`. On a connection with more than ten databases, press `↑` on the first row.

Expected:
- **Connection picker.** A wide list grouped like the sidebar, with a search box.
- **Pickers.** The database and schema lists load when opened and show "Loading…" first. The tab title changes to the new database.
- **Picker keys.** `↓` and `↑` move the highlight and wrap around; `Enter` picks it. The list scrolls so the highlighted row stays in view (`↑` on the first row jumps to the last one).
- **Opening a tab.** The tab opens one connection only: no second password prompt, and the sidebar row shows the connection as open.
- **Result and transaction.** Changing the database, catalog or connection clears the shown result and rolls back an open manual transaction (Commit and Rollback disappear; the next run starts on the new target). A connection change also turns the tab back to auto-commit ("Tx: A"). Changing only the schema rolls back the transaction but keeps the result (on Oracle-family connections, clearing the schema also clears the result). On SQL Server, a `USE otherdb` statement in the editor moves the database picker but keeps its own result on screen.
- **Default database.** The button turns into "Default DB" with a check. The sidebar's "Default DB" badge moves too. The password still works afterwards without asking.
- **No database chosen.** The database picker turns red and shakes briefly. Nothing runs, as in Tauri (only where Tauri asks for a database).

## S5: FB1, run the same query five times

Steps:
1. Run `select * from orders` five times with `⌘↵`.
2. Turn on the **pin** button at the left of the result header ("Auto-keep query results"). Run four more times.
3. Turn the pin off. Run once more.

Expected:
- **Step 1.** One result. No "Run 1 … Run 5" tabs appear (FB1).
- **Step 2.**
  - A toast "Auto-keep results enabled".
  - The current result becomes **Run 1**; the four runs add **Run 2 … Run 5**.
  - Run 5 is active, with a white raised pill.
- **Step 3.** The toast says auto-keep is off. The new run replaces the active run's content; no new Run tab appears.

## S6: Run into a new result, pinned runs

Steps:
1. With one result shown and no runs, press `⌘\`.
2. Right-click **Run 1** → **Pin result tab**. Click Run 1, then run `select 1`.
3. Right-click any run: try Close Other Results, Close Results to the Left / Right, Unpin All.
4. Press `←` / `→` / `Home` / `End` with a run tab focused.
5. In Tauri's Settings, set the result-run display to "List". Do the same in GPUI if the setting is available there, or skip.
6. With auto-keep on, run `select * from orders`, then `update orders set amount = amount where 1 = 0`. Click the SELECT run, click **Summary**, then click the UPDATE run.

Expected:
- **`⌘\`.** The old result becomes Run 1 and the new one Run 2.
- **Pinned run.** Run 1 shows a small pin (outlined in GPUI; Tauri fills it, see parity-gaps "Filled icons"). Running while it is active does not change it: the result goes into the first unpinned run, or a new run if all are pinned.
- **Menu.** Same items, order, separator and greyed-out states as Tauri.
- **Keyboard.** The arrows move between runs and wrap around.
- **List mode.** A single dropdown replaces the run pills. `Esc` closes its menu.
- **Run without a table.** Clicking the UPDATE run shows its Summary, never an empty Table Data view with a highlighted but greyed-out "Table Data" button. Clicking the SELECT run shows its table again.
- **Hover.** The pin, X and chevron icons of the result header, and each run's small X, turn from grey to the text colour under the pointer.

## S7: Statement at the cursor, selection, run all

Steps:
1. Write three statements on separate lines. Put the cursor in the second and press `⌘↵`.
2. Select part of the third and press `⌘↵`.
3. Put the cursor on an empty line between statements and press `⌘↵`.
4. In Tauri's Settings → Editor, set "Execute all SQL" (and the same in GPUI once P2.8's settings page has it). Repeat step 1.
5. Put some Chinese text in a comment before the second statement and repeat step 1.

Expected:
- **Cursor.** Only the second statement runs.
- **Selection.** Only the selected text runs.
- **Blank line.** The same statement as Tauri runs, or the toast "No executable statement at cursor" appears, exactly as in Tauri.
- **Execute all.** All three run.
- **Chinese text.** It does not shift which statement runs.

## S8: Several statements: chips, Summary and Messages

Steps:
1. Run `select * from orders; select * from customers; update customers set customer = customer where 1 = 0;` (run all, or select it all).
2. Click each chip in the result header. Open **All results (2)** and search for `2`, then for `customers`. Clear the search and press `↓`, `End`, `Home`, `↑`, `↑`, then `Enter`.
3. Click **Summary**.
4. On PostgreSQL, run `do $$ begin raise notice 'hello'; end $$;` and click **Messages**.
5. On SQL Server, run `print 'hi'; select 1;`.

Expected:
- **Chips.** Two chips, labelled with the table names (for example `p24.orders`). The active chip is dark; the others are plain. Long labels are shortened in the middle.
- **All results.** The popover lists "Result 1 · …" and "Result 2 · …". Typing `2` shows only the second; typing `customers` finds it by name. With the search empty: `↓` highlights the first row, `End` and `Home` jump to the last and first, `↑` on the first row goes back to the search box, `↑` from there highlights the last row, and `Enter` opens it and closes the popover. The popover closes by itself when you switch runs.
- **View buttons.** A row below the header with Table Data, Summary, Chart (greyed out) and Messages, then Explain Plan and Save Results (greyed out). Profile appears only for Elasticsearch in Tauri, so it is not in this row.
- **Summary.** A row per statement: `#n`, the SQL, a green "Success" pill, the row count and the time in ms. A progress bar shows "Finished 3 / 3 · 100%".
- **Messages.** A "NOTICE" badge with `hello`. The Messages button reads "Messages" with a small "1" badge (the count is not repeated in the label).
- **SQL Server.** The data result is selected, not the PRINT message.

## S9: UPDATE, DDL and the sidebar

Steps:
1. Run `update orders set amount = amount where id < 10`.
2. Run `create table p24_new (x int)`, then look at the sidebar's Tables folder for that database.
3. Run `drop table p24_new`.

Expected:
- **UPDATE.** The Summary view opens by itself, showing 9 affected rows and the time.
- **Dangerous SQL.** Steps 1 and 3 ask first (see S11).
- **Sidebar.** After CREATE and DROP, the Tables folder refreshes and shows or drops `p24_new` without a manual refresh, as in Tauri.

## S10: Cancel a long query

Steps:
1. On PostgreSQL, run `select pg_sleep(30)`. On MySQL `select sleep(30)`. On SQL Server `waitfor delay '00:00:30'`.
2. While it runs, look at the toolbar and the result area. Click the red stop button in the result area, or the toolbar button.
3. Repeat, and click the toolbar button instead.

Expected:
- **While running.** The toolbar Play button turns into a red square Stop button. The result area shows a spinner, "Loading... · 1.23s" counting up (seconds with two decimals), and a red **Stop query** button.
- **Stop.** The label shows "Stopping..." briefly. The query ends within a second or two, and the result area shows the cancel message as in Tauri.
- **Late answer.** As in Tauri, if the server finishes the statement in the instant after a successful stop, its result is shown; with auto-keep or a run in new result on, the previous run comes back instead and the late result is dropped.
- **Server side.** In PostgreSQL, `select * from pg_stat_activity where query like '%pg_sleep%'` from another tool shows nothing active.

## S11: Guards: dangerous SQL, production, read-only

Steps:
1. Run `delete from customers where 1 = 0`. Click **Cancel**. Run it again and click **Confirm**.
2. Run it again, turn on "Don't ask again" and confirm. Run it once more.
3. On the Production connection, run `update orders set amount = amount where 1 = 0`. Then run a `select`.
4. On the Read-only connection, run the same update. Choose "1 minute" and confirm. Run it again within the minute, then after it.
5. Restore the "confirm dangerous SQL" setting in Tauri's Settings → Editor, then in GPUI (after P2.8, or by resetting GPUI's settings).

Expected:
- **Dangerous SQL.** A 480 px dialog with a red warning title and an X at the top right, the SQL in a code box (copy and wrap buttons; copy shows a green check for 1.5 s and copies the full SQL), the "do not ask again" switch row, Cancel and a red Confirm. Cancel, X, Esc and a click on the dark backdrop run nothing. A very long script shows its first and last lines with a "Preview truncated" notice.
- **Don't ask again.** The next `delete` runs without the dialog.
- **Production.** The production dialog ("Confirm production write", details Connection / Database / Source, no switch) appears for the update every time, even with "Don't ask again" on. After Confirm the update runs without a second dangerous-SQL prompt, as in Tauri. The `select` runs without a dialog.
- **Read-only.** An unlock dialog ("Unlock writes") with an "Allow writes for" box holding "1 minute" (selected) / "5 minutes". After unlocking, writes run without asking until the time is up; then it asks again. A `select` on the read-only connection runs without a dialog.

## S12: Errors

Steps:
1. Run `select * from no_such_table`.
2. Run `selec 1` (a syntax error) on PostgreSQL, MySQL and SQL Server.
3. Stop a container and run `select 1` on that connection.
4. On a connection with a 1-second query timeout (Edit → Advanced), run `select pg_sleep(5)`.

Expected:
- **Error display.** The result area shows a centred error box. Its text matches Tauri's word for word: a translated summary line, a blank line, then the database's own message (with its error code in brackets where Tauri shows one).
- **Connection failure.** The toast "Connection failed: …" for 5 seconds. The message never contains the password.
- **Timeout.** The timeout error with the same buttons as Tauri. "Change query timeout" (or "Change connection timeout" for a connect timeout) opens the connection dialog on its Advanced tab. "Fix with AI" is greyed out (P6).

## S13: Transactions

Steps:
1. On PostgreSQL, click **Tx: A**. It turns into **Tx: M**.
2. Run `insert into customers (customer) values ('tx-test')`. Look in another tool: the row is not there yet.
3. Click the green check (**Commit**). Look again.
4. Insert another row, then click the red arrow (**Rollback**).
5. Insert another row, then close the tab.
6. Repeat 1–2 and leave the tab idle until the server ends the session (or restart the container), then run again.

Expected:
- **Toggle.** Orange "Tx: M" while manual. Commit and Rollback appear only while a transaction is open.
- **Commit.** The row appears in the other tool. **Rollback.** It does not.
- **Closing the tab.** The open transaction is rolled back: the third row is not there.
- **Expired session.** An amber banner "The transaction was rolled back…" with a close X, as in Tauri.

## S14: Results pane, empty and loading states

Steps:
1. Open a new query tab and look at the bottom half.
2. Run a query, then click the chevron at the right end of the result header.
3. Click **Show results**.
4. Hide the pane again, then run a query.
5. Click the result header's **X**.

Expected:
- **Empty.** Before the first run the results pane is not drawn: the editor fills the tab (Tauri shows the shared pane only while the tab has output, `isResultPaneVisible`). The "Press Cmd+Enter to execute" / "Press Cmd+S to save SQL" texts (Tauri writes `Cmd`, not the symbol; `Ctrl` off macOS) belong to the pane's empty state and show only if the pane is open with nothing in it.
- **Hide.** The results pane disappears. A round "Show results" pill (text only) sits at the bottom right of the editor.
- **Run while hidden.** The pane comes back by itself.
- **X.** The result closes. With no output left the results pane goes away and the editor fills the tab again.

## S15: `⌘W` with results

Steps:
1. Run a query in a tab. Press `⌘W`.
2. Press `⌘W` again.
3. Run a long query and press `⌘W` while it runs.

Expected:
- **First press.** The results are cleared; the tab stays open.
- **Second press.** The tab closes.
- **While running.** The query is stopped and the tab closes, as in Tauri (the first press cannot clear an executing tab). `⌘↵` pressed while a query runs does nothing; the toolbar button is Stop.

## S16: Rows per page and the footer

Steps:
1. Run `select * from orders` (250 rows).
2. Run `select * from customers` (40 rows).

Expected:
- **250 rows.** 200 rows come back (the default page size: the owner decision of 2026-11-18, Tauri has 100). The row-count text at the left of the footer reads the same as Tauri's.
- **40 rows.** The footer reads "Total 40 rows" in both apps.
- **Pager (interim).** At the right of the footer: the page-size trigger ("200 rows"), first, previous, the page box ("1"), next, last, each `h-5` as in Tauri. Previous and first are disabled on page 1; next works (250 rows); last is disabled until the total is known. See S21 for the full walk-through. Count-total-rows, the SQL one-liner and the Export menu arrive with P2.5. Compare those with Tauri after P2.5.

## S17: History rows

Steps:
1. Run a few successful and failing queries in GPUI.
2. After P2.7 (History panel), open History.

Expected: each run is listed with its SQL, connection, database, time, success or "Failed", as Tauri lists its own runs. Until P2.7 there is no panel to look at; the rows are already stored.

## S18: Language

Steps: switch the app language to Chinese (or another one you read) and repeat S3, S5, S8 and S12.

Expected: tooltips, toasts, the Summary columns, the dialog texts and the error summary lines are translated as in Tauri.

## S19: Drag the divider between the editor and the results (FB7)

Steps:
1. Open a query tab and run `select * from orders`. Note that the results take about a third of the tab (32 %).
2. Move the pointer over the thin line between the editor and the result header. The cursor becomes the up-down resize cursor and the line turns grey (the ring colour), 3 px thick.
3. Press on the line and drag it up. Let go.
4. Drag it down, far past the bottom of the window. Let go.
5. Drag it up as far as it goes.
6. Double-click the line.
7. Click the line once (in GPUI, press Tab until the line is focused instead), then press the Up arrow key twice, then the Down arrow key once. Then drag the line a little, let go, and type a few letters.
8. Hide the results (chevron at the right end of the result header). Look at the bottom of the editor and try to press where the line was.
9. Show them again with **Show results**.
10. Quit the app and start it again. Open a new query tab, run a query.
11. Open a second query tab, run a query in it.

Expected, in both apps:
- **Hover.** The line is 3 px high, with a 1 px border-coloured edge at the top, and the pointer changes to the row-resize cursor. The line turns grey while you hover or drag.
- **Drag up.** The results grow and the editor shrinks while you drag, following the pointer. The size is the same after you let go.
- **Drag down.** The results stop at 12 % of the tab: the line cannot be pulled lower.
- **Drag up to the top.** The results stop at 80 % of the tab: the editor keeps 20 %.
- **Double click.** The results take 60 % (Tauri's splitpanes maximizes the pane to its 80 % maximum less the editor's 20 % minimum).
- **Keys.** Up moves the line up by 5 % (results +5 %), Down by 5 % the other way, each press is kept. This needs the line to have the keyboard focus (in Tauri a click gives it; in GPUI use the Tab key, a click hands the focus back to the editor).
- **Hidden results.** The editor fills the tab above a 3 px empty strip; pressing there does nothing.
- **After a restart.** The new tab uses the size you left, as does the second tab (one size for all tabs). The size is stored in the settings database row `ui:dbx-shared-results-pane-size`; a value outside 12–80 is ignored and the 32 % default is used.
- **Window resize.** The share stays the same, so both panes scale with the window.
- **GPUI only.** The drag keeps following the pointer when it leaves the tab, over the sidebar or another panel, and ends at the release. After a drag, a click or a double click on the line, the keyboard focus goes back to the SQL editor (in Tauri the line keeps it): type or press `Cmd+Enter` at once without clicking in the editor. The arrow keys move the line only while it has the focus from the Tab key, or while the mouse button is held on it. In step 7, the arrow keys after a plain click do nothing in GPUI (the click returned the focus to the editor); press Tab until the line is focused, then use the arrows.

## S20: Memory of a 100,000-row `SELECT *` (FB8)

What to expect first. A single `SELECT * FROM customers ORDER BY ...` is paged: one page of rows (the Rows per page setting: 200 in GPUI, 100 in Tauri) and a `COUNT`, in both apps, so it stays small. A script of several statements is NOT paged in Tauri: each statement fetches up to 100,000 rows (the "Max rows" setting), and Tauri keeps all of them; the owner's 300 MB came from running two statements, `SELECT * ...;` and `SELECT count(*) ...;`, together ("All results (2)"). Since the owner decision of 2026-11-07 GPUI pages every result of such a run (S21), so in GPUI steps 3 to 6 below hold 200 rows per result and the numbers are close to idle; to reproduce the old 100,000-row residency set `BATCH_PAGINATION_OWNER_OVERRIDE` to `false` in `query/executor.rs`, or pick a Rows per page of 100000 in "Custom rows" (the comparison with Tauri is then like for like).

Setup: a PostgreSQL table `customers` with 100,000 rows and about 12 columns (ids, names, e-mails, dates, timestamps). Quit and restart GPUI before each measurement so the numbers start from idle.

Measuring with Activity Monitor:
1. Open Activity Monitor, tab **Memory**, find `dbx-gpui` (or `DBX Lite` for Tauri). Read the **Memory** column: it is the process footprint, the same number the app's own marks call `physFootprintBytes`. Activity Monitor shows only the current value, so watch the column while the query runs to catch the peak; the lifetime peak is `peakPhysFootprintBytes` in the app's marks (below).
2. Idle: open the app with one empty query tab, wait 15 s, read it. Expect about 84 MiB (the owner's reading); the guard's idle limit is 200.97 MiB.
3. Run both statements together (select all, Run, or "Run all"): `SELECT * FROM customers ORDER BY total_spent_idr DESC; SELECT count(*) FROM customers;`. The first result shows the 100,000 rows, the footer says "Total 100000 rows"; the second is the count.
4. Wait 30 s without touching the app, read Memory again, then scroll the grid to the middle and to the end and read it once more.
5. Run the same two statements again, wait 30 s, read it. The previous result is freed when the run starts, so this must not go higher than step 4 by more than the allocator's reuse noise (a few MiB).
6. Close the result (the X in the result toolbar) or press `⌘W` with results, wait 30 s, read it.

Expected numbers (arithmetic, not yet measured; the owner's numbers replace them):

| Step | Before FB8 | After FB8 |
|---|---|---|
| Rows held after step 3 (12 columns, mixed text and dates) | about 113 MB (1,130 B a row: a 72 B `Value` per cell plus a heap block per string and number) | about 17 MB (170 B a row) |
| Footprint after step 4 | idle + about 220 MB (the owner saw about 300 MB from 84 MiB) | idle + about 125 MB at most; idle + about 20 to 40 MB if the allocator hands the freed pages back |
| Step 5 | no growth (old result freed at start) | no growth |
| Step 6 | back near idle (+ allocator retention) | back near idle (+ allocator retention) |

Why "at most": the compact copy is made after dbx-core has built its `Vec<Vec<Value>>` rows, so the peak of ONE fetch is unchanged (about 130 MB above idle for these rows, including a per-row vector dbx-core drops at the end). FB8 lowers what stays resident after the fetch. The conversion runs on the runtime's blocking pool, so the window does not freeze at the end of the fetch (watch the spinner and the Stop button stay responsive until the result appears). Right after the rows are encoded and dropped, the app calls `malloc_zone_pressure_relief(NULL, 0)` once (macOS, for a fetch above 8 MiB), and again when a result above 8 MiB is replaced (step 5) or closed (step 6). Compare two numbers at steps 4 and 6:
- `heapInUseBytes` falls to about 17 MB above idle but `physFootprintBytes` stays near the peak: the pressure relief did not return the pages. Report it with both numbers.
- both fall (footprint about idle + 20 to 40 MB after step 4, near idle after step 6): done.

The app's own marks (`footprint.rs`, written by `scenario.rs`) give `physFootprintBytes`, `heapInUseBytes` and `peakPhysFootprintBytes` (the lifetime peak, which Activity Monitor does not show). They are recorded by the regression scenario, not by an interactive run:

```
cd <repo>
DBX_GPUI_SCENARIO=five-wide-tabs DBX_GPUI_RUN=1 DBX_GPUI_MEASURE_OUT=target/gpui-memory/fb8-marks.jsonl cargo run --release -p dbx-gpui
node scripts/gpui/memory-check.mjs --input target/gpui-memory/fb8-marks.jsonl
```

That scenario holds five 10,000 x 20 runs (80-character text cells), so its rows shrink from about 3,000 B to about 1,570 B each: about 70 MB less at the `five-tabs` mark than the stored baseline of 389.5 MiB. The guard limits (idle 200.97 MiB, five-tabs 428.45 MiB) still apply and must pass; do not lower the baseline until a release build has been measured.

Also check, on the same grid, that nothing looks different from before: NULLs show `NULL`, booleans `true` and `false`, timestamps and dates as text, numerics keep their digits (`1250000.00`), a very long text cell is cut at 256 characters with `...`, a multi-line text shows its first non-blank line, and a `bytea` column shows `BYTEA [n bytes]`.

## S21: Two statements on a big table are paged (owner decision 2026-11-07)

Setup: the PostgreSQL table `customers` of S20 (100,000 rows, about 12 columns). Quit and restart GPUI first. Open Activity Monitor (tab Memory) and read `dbx-gpui` at idle (about 84 MiB).

This is the one deliberate difference from Tauri: Tauri fetches and keeps 100,000 rows for each statement of a run of two or more statements; GPUI pages each result like a single statement. Record the Tauri number only for comparison.

Steps:
1. Run both statements together: `SELECT * FROM customers ORDER BY total_spent_idr DESC; SELECT count(*) FROM customers;`.
2. Read the footer of result 1 (chip "Result 1", "All results (2)"): "Total 200 rows". At its right: "200 rows", first and previous greyed, the page box "1", next enabled, last greyed (the total is not known yet). Click the chip of result 2: "Total 1 rows", pager present too (it is a `SELECT`), next greyed (a short page).
3. Read Activity Monitor 30 s after the run. Expect close to idle (a few MiB above it, plus the window's own growth), not idle + 220 MB. Tauri shows about 300 MB for the same run.
4. On result 1 click next. The grid shows the next 200 rows at the top (scroll was at the top before and after), the page box reads "2", first and previous turn on, the spinner at the left of "200 rows" shows while the page loads. Memory does not grow: the old page is freed.
5. Scroll result 1 to the bottom, click next again: the grid starts at the top again. Click previous twice: page "1", the first rows are those of step 2.
6. Open the "200 rows" menu: 50, 100, 200, 500, 1000 are listed under it, then a separator, "Custom rows", a box with the current size and a check button. Type `300` and press Enter (or click the check). The menu closes, the statement is fetched again from its first row, the trigger reads "300 rows", the page box "1", the grid holds 300 rows. Open the menu again: 300 is listed between 100 and 500. Change the size to 500 from the list: 500 rows, page 1.
7. Page-size is a setting: run the two statements again. Both results come back with 500 rows (the setting), result 2 still 1 row. Put it back to 200 (the default).
8. Result 2 and result 1 page independently: set result 1 to page 3, switch to result 2 and back; result 1 is still on page 3.
9. Run `SELECT 1; INSERT INTO scratch SELECT id FROM customers RETURNING id;` on a scratch table (a connection where writes are allowed). Result 2 holds 200 rows only, the footer reads "Loaded 200 rows" and the amber "(truncated)", and there is no pager on it (it is not a `SELECT`). Tauri would hold all 100,000 rows here.
10. Run `SELECT * FROM customers` (one statement): the footer, pager and rows are the same as before this change.
11. Disconnect (or stop the server) and click next: a toast shows the error for 4 s and the old page stays. A run started while a page loads drops the page's answer.

Expected:
- **Rows kept.** 200 rows per result (the default page size), never 100,000. A result without a pager (DML, `PRAGMA`, `EXPLAIN`, `RETURNING`) keeps at most one page.
- **Pager.** Same positions, sizes and wording as Tauri's footer (see the Tauri status bar side by side); first/last/jump to a typed page and the Export menu are P2.5.
- **Memory.** After step 1, the footprint is about idle + 10 to 30 MiB; step 4 and 5 do not raise it by more than allocator noise.

## Known gaps at this stage

- **Greyed out, in Tauri's place:**
  - Format, Compress and Generate SQL → DDL (P2.8, they need Tauri's formatter);
  - Preview changes, keyword case, spell-check, INSERT hints and paste-as-IN-list (P2.8);
  - Save and Open SQL file (P2.7);
  - Explain, Autotrace and Chart (P4; Profile is Elasticsearch-only in Tauri);
  - Import result archive, multi-database execute and Save Results (P3);
  - the result View options (wrench) popover (P2.5);
  - Fix with AI (P6);
  - the Stop / Retry / Skip buttons of the batch recovery bar (P2.8).
- **Different place until P2.5.** The Table Data / Summary / Chart / Messages row is a separate row under the result header. Tauri puts it inside the data grid's toolbar for table results.
- **Not built yet:**
  - the execution-target picker (off by default in Tauri) and the SQL parameter dialog and `@set` variables (P2.8);
  - the editor's right-click execute items (P2.8);
  - highlighting a statement when you click a chip or a Summary row (P2.8);
  - the tab's spinning icon while running (P2.7);
  - the editor-group split of P2.7 (the divider between the editor and the results is built, see S19).
- **Saved SQL in the sidebar** (the Queries rows and their Open, Copy, Export, Rename and Delete menu entries) stay greyed out until P2.7; the SQL library is not ported.
- **MQ, Nacos, etcd, ZooKeeper and Consul** connections open (spinner, toast on failure) but no tab until P3 / P4.
- **Non-SQL connections** (Redis, MongoDB and others) open a query tab, but Run is greyed out until P5.
- **Interim pager.** The footer has a minimal pager (S21); jump-to-page, the Export menu, count-total-rows and the SQL one-liner arrive with P2.5 Task 8. Results of multi-statement runs are paged on purpose, unlike Tauri (owner decision 2026-11-07).
- **Old runs stay in memory.** Tauri moves runs beyond five to disk; GPUI keeps them all until P2.7.
- **Oracle-only transaction state** is not covered (no Oracle test server).
