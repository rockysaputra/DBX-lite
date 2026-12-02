# Test scenarios: P2.6 edit data

Run these on the single build made after P2.8. "Tauri" is the normal DBX Lite app; "GPUI" is `dbx-gpui`.

Set both apps up the same way:
- side by side, at the same window size, theme and sidebar width;
- on the same connection, database and table;
- with default settings, unless a step says otherwise.

FB3 (the result grid is worse than Tauri's) is closed for editing when every scenario below behaves the same in both apps.

**Write safety.** Every scenario that changes data runs only on the local test containers or a local SQLite file, never on a real database. Both apps write to the same test tables, so reset them between apps: run the setup script again, or use a separate copy per app.

Automated coverage. Task 10 of the plan lists the tests per scenario; they run with the post-P2.8 build:
- `cargo test -p dbx-gpui`: the `table_data::` and `grid::edit::` unit tests, `edit_parity` (replays of the Vue rules), `table_data_sqlite`, `export_sqlite`;
- `edit_servers` (PostgreSQL, MySQL and SQL Server against the local containers);
- `node scripts/gpui/check-all.mjs`, whose "edit parity drift" step compares the GPUI rules with the Vue source.

## Before you start

- **Test databases.** Use the local test containers, bound to 127.0.0.1 only, with password `DbxTest2026`.

  | Database | Address | User |
  |---|---|---|
  | PostgreSQL | `127.0.0.1:55432` | `postgres` |
  | MySQL | `127.0.0.1:53306` | `root` |
  | SQL Server | `127.0.0.1:51433` | `sa` |

- **Same connections in both apps.** Create them in Tauri, then run the GPUI importer.
- **Test objects.** In each server, create a schema or database `p26` with these tables. Keep the script so you can reset.
  - `people`, 250 rows:
    - `id` integer primary key (auto-increment / identity / serial);
    - `name varchar(50) not null`;
    - `age int null`;
    - `active boolean` (`bit` on SQL Server);
    - `born date`;
    - `note text`, where one note has two lines and one is 500 characters;
    - `big bigint`, with row 1 = `9007199254740993`;
    - `created timestamp default current_timestamp`.
  - `pair_key`, 20 rows, with a composite primary key (`a int`, `b int`) and `val varchar(20)`.
  - `no_key`, 10 rows, with no primary key and no unique index (`x int`, `y varchar(10)`). Rows 3 and 4 are identical.
  - `people_v`, a view over `people`.
  - `color_enum` (MySQL only), with an `enum('red','green','blue')` column.
- **A SQLite file** with `people`, `pair_key` and `no_key`.
- **Production check.** A copy of the PostgreSQL connection with the production flag on, and one with read-only on.
- **Data folder.** GPUI keeps its data in `~/Library/Application Support/com.dbx.lite.gpui-dev/`. Tauri's data is not touched.

## S1: Open table data from the tree

Steps:
1. Click `p26.people` once in the tree.
2. Click `p26.pair_key`, then click `p26.people` again.
3. Right-click `people` → **View in New Tab**. Then Alt-click `people`.
4. Right-click `people_v` → **View Data**.

Expected:
- **One click opens a data tab.** It is titled `people`, with no SQL editor above the grid.
- **Data header row (36 px).** It shows chips for the connection name, `people`, `p26@<database>` and "8 Columns". The Columns, Edit Table Structure, View DDL, Table Info and Table Toolbox buttons and the wrench are at the right. The four table-tool buttons are greyed out in GPUI (they come in P3).
- **Reuse.** Clicking `people` again goes back to the existing `people` tab, with the default "same table" reuse mode. Clicking `pair_key` opens its own tab.
- **New tab.** View in New Tab and Alt-click always open another `people` tab.
- **Views.** `people_v` opens read-only. There are no Add Row, Delete Row, Commit or Rollback buttons.
- **Rows.** 200 rows load (the default page size; Tauri 100). The footer shows the pager and "(count total rows)".

## S2: Paging, count, Refresh and Auto

Steps:
1. In `people`, go to page 2, then to the last page.
2. Click "(count total rows)".
3. Change the page size to 50.
4. Press ⌘R, then F5, then right-click → **Refresh**.
5. Turn on Auto → every 5 s for 15 s, then turn it off.

Expected:
- **Paging.** Each page loads with a new query. Row numbers continue (101–200 on page 2).
- **Keyset paging (owner decision, differs from Tauri on purpose).** On a table with a primary key (MySQL, PostgreSQL, SQLite, SQL Server, Oracle) and no ORDER BY input, the rows come back ordered by the key and the footer SQL shows `ORDER BY <pk> ASC`. Next shows `WHERE (<pk> > <last key>)` with no OFFSET; Previous shows `WHERE (<pk> < <first key>) ORDER BY <pk> DESC` wrapped in `SELECT * FROM (...) dbx_keyset ORDER BY <pk> ASC`. A page number, the last page or a new page size use OFFSET (still ordered by the key). Page numbers, row numbers, the footer total and Count read exactly as in Tauri.
- **No key, or an ORDER BY input.** The SQL is Tauri's LIMIT/OFFSET (TOP / ROW_NUMBER on SQL Server) unchanged.
- **First page on SQLite / SQL Server / Oracle.** Their metadata loads in the background, so the very first page can show `SELECT *` without ORDER BY; Refresh gives the key-ordered form.
- **Count.** The footer shows "Total 250 rows".
- **Refresh.** Every Refresh path reloads the current page; it does not jump to page 1.
- **Auto.** The button reads `5s`, and the grid reloads every 5 s.

## S3: WHERE, ORDER BY and database sort

Steps:
1. Type `age > 30` in the **WHERE** box and press Enter.
2. Type `name desc` in **ORDER BY** and press Enter.
3. Click into WHERE and open its history list.
4. On the `age` header, open the sort icon → **Sort Database Ascending**.
5. Open it again → **Sort Current Page Descending**, then **Clear Sort**.
6. In a query tab, run `select * from p26.people`, then use **Sort Database Descending** on `age`.

Expected:
- **WHERE and ORDER BY.** The boxes show the literal placeholders `WHERE` and `ORDER BY`. Enter re-runs from page 1 with the condition, and the footer SQL contains it.
- **History.** The list shows the earlier conditions, newest first, at most 20.
- **Sort Database.** It re-runs with `ORDER BY "age" ASC` (quoted per database), and the ORDER BY box shows that clause.
- **Sort Current Page.** It sorts only the loaded rows, without a query.
- **Query tab.** Database sort wraps the query as Tauri does.
- **Known gap.** The WHERE box has no column completion or highlighting in GPUI yet (P2.8).
- **Refresh.** After editing WHERE or ORDER BY without pressing Enter, Refresh goes back to page 1 (and a plain Refresh stays on the page you are on). Refresh never opens a read-only, production or dangerous-SQL dialog, as in Tauri; Run still does.
- **Result group.** In a multi-statement result, Sort Database toasts "not supported" in GPUI (a single result works).

## S4: Inline edit, undo and redo

Steps:
1. In `people`, double-click a `name` cell, type `Zed`, press Enter.
2. Select three `age` cells (click, then Shift+click) and just start typing `41`, then press Enter. Then select one cell and type a letter.
3. Edit a `note` cell that has two lines.
4. Edit `active` (boolean) and `born` (date). On MySQL also edit `color_enum`.
5. Press ⌘Z twice, then ⇧⌘Z once.
6. Edit a cell back to its original value.
7. Press Esc while editing.

Expected:
- **Edited cell.** It turns light yellow (dark: dark amber). The row number turns amber.
- **Type-to-edit.** With several cells selected, typing opens one editor and Enter writes the value into every selected cell as one undo step, as in Tauri. With a single cell selected, typing does nothing (Tauri too: double-click or Enter edits one cell).
- **Editors.**
  - The multi-line note opens the taller text editor.
  - Booleans and enums open a dropdown. For a nullable column the dropdown includes NULL.
  - Date, time and datetime cells open a text editor that accepts the same formats as Tauri. The calendar-clock button at its right opens the picker popover (year / month / day and hour / minute / second steppers, NULL, Now), as in Tauri (P2.8).
- **Undo and redo.** They step back and forward exactly as in Tauri.
- **Back to the original value.** The cell is no longer marked as changed.
- **Esc.** It cancels the edit and keeps the old value.
- **Scrolling while editing.** Start editing a cell, type, then scroll its row out of view with the wheel and back. The edit is still open with the typed text, and Enter / Esc still commit / cancel, as in Tauri. Esc also cancels while the row is out of view. Clicking another cell while the editor is out of view commits the edit first.
- **Selection follows rows.** Select a row by its number, add a row above it, then press ⌘Z and ⇧⌘Z. The same row stays selected each time. The status filter and the column value filter also keep it selected while it is shown.

## S5: Set NULL and defaults

Steps:
1. Select three `age` cells → right-click → **Set NULL**.
2. Right-click a cell and look at the menu.

Expected:
- **Set NULL.** The cells show grey italic `NULL`, marked as changed.
- **Menu order.** It matches Tauri: column items, cell items (Copy submenu, Set NULL, Bulk Edit Selection, Generate Value, details), row items (Clone, Delete), Export, then Refresh.
- **Greyed out in GPUI:** Bulk Edit Selection, Generate Value and the details items (P4).

## S6: Commit and Rollback (transaction databases)

Steps:
1. In `people` on PostgreSQL, make three edits.
2. Hover **Commit**.
3. Click **Commit**.
4. Make two more edits, then click **Rollback**.
5. Repeat on MySQL, SQL Server and SQLite.

Expected:
- **Toolbar.**
  - Preview (sky blue eye), **Commit** with a count badge "3", and **Rollback** appear at the right.
  - The tooltip reads "Commit 3 pending change(s) in a transaction. (Cmd+S)" (Tauri's `formatShortcut` spells the modifier out).
  - ⌘S (the "Save SQL" shortcut) commits too, also while a cell editor is open (the edit is kept first).
  - Refresh is greyed out while a commit runs, and the auto refresh waits.
  - The status select "All rows" appears at the left of the grid toolbar.
- **Commit.** No confirmation appears, as in Tauri. The page reloads with the new values, and the marks disappear. The change is in the database (check with a query tab).
- **Rollback.** The edits are dropped and the page reloads from the database.
- **History.** The save is listed in the query history.

## S7: Composite and keyless tables

Steps:
1. In `pair_key`, edit `val` on one row and commit.
2. Open `no_key`.
3. Edit row 1 and commit.
4. Edit row 3 (one of the two identical rows) and commit.

Expected:
- **Composite key.** Only that one row changes.
- **"No primary key" badge.** An amber badge with a key icon appears in the grid toolbar. Its tooltip explains that the original values are used in the WHERE clause.
- **Row 1.** The commit works.
- **Row 3.** The commit is refused with the same message as Tauri (the duplicate row cannot be targeted on its own). The edit stays pending and a red error card is shown above the grid.

## S8: Add, Insert Multiple, Clone, Delete and Restore

Steps:
1. Click **Add Row**. Fill in `name` and commit.
2. Open the **Add Row** chevron, choose **Below selected row** with one row selected, then press ⌘N.
3. Chevron → **Insert Multiple Rows…**, enter 3, press Enter.
4. Select a row and press ⌘D (clone).
5. Select two rows and press Delete.
6. Right-click a struck-through row → **Restore Row**.
7. Delete a new, unsaved row.
8. Turn off "confirm dangerous SQL" in Tauri and in GPUI, then press Delete again.

Expected:
- **Add Row.** The new row is grey with a green row number. After commit the database creates `id` and `created`.
- **Positions.** "Above / Below selected row" are greyed out unless exactly one row is selected. The chosen position has a check mark.
- **Insert Multiple.** It adds 3 rows; the maximum is 1000.
- **Clone.** It copies the row with `id` (primary key) and auto values cleared.
- **Delete.**
  - A red confirmation dialog appears inside the window: "This row will be marked for deletion and removed from the database after saving. Continue?" (or the plural form). Its button reads "Delete 2 Rows".
  - After confirming, the rows are struck through with a pink background.
- **Restore.** It brings the row back.
- **New rows.** A deleted new row disappears at once.
- **Setting off.** Delete marks the rows without a dialog.

## S9: Save/Discard on a database without grid transactions

Steps:
1. Open a table on a connection type whose capability has `transaction: false`, if you have one (for example ClickHouse). Otherwise skip this scenario.
2. Edit one row.

Expected:
- **Labels.** The buttons read **Save** and **Discard**.
- **Tooltip.** It warns that changes are saved one by one without rollback.
- **Discard.** It drops the edits without reloading.

## S10: Errors, production and read-only connections

Steps:
1. In `people`, set `name` to NULL (it is NOT NULL) and commit.
2. Dismiss the error card.
3. On the production-flagged PostgreSQL copy, edit a row and commit.
4. On the read-only copy, edit a row and commit.

Expected:
- **NOT NULL error.**
  - A red card titled like Tauri's "save failed" card shows the database error, normalised as in Tauri.
  - The edit stays pending.
  - The next edit or undo clears the card.
- **Production.** The production confirmation (the same one used for editor writes) shows the generated SQL. Cancel keeps the edits. Confirm saves.
- **Read-only.** The read-only unlock dialog appears first, with the 1 / 5 minute choice. Unlocking saves.

## S11: SQL preview and the status filter

Steps:
1. Make one edit, one new row and one delete.
2. Click **Preview**.
3. Use Undo change and Redo change in the panel, then Copy and Hide.
4. Use the status select: Changed, Updated Items, New Items, Deleted Items, All rows.

Expected:
- **Preview panel.** It is 208 px tall under the grid and shows the exact UPDATE / INSERT / DELETE statements Tauri shows for the same changes. It updates half a second after each change.
- **Undo and Redo in the panel.** They work like ⌘Z / ⇧⌘Z.
- **Format SQL.** The toggle is greyed out in GPUI (P2.8).
- **Status filter.** It shows only the matching rows. Adding a row while on "Deleted Items" switches back to All rows.

## S12: Copy submenu, Copy Column Names and paste

Steps:
1. Select two rows → right-click → **Copy** → each format in turn (Copy Row(s) JSON, SQL INSERT, SQL INSERT without primary keys, CSV, Markdown, Copy All). Paste each into a text editor.
2. Right-click → **Copy** → **Copy Column Names…**. Try each separator and **Quote Column Names**.
3. Copy a 2 × 2 block of cells, select another cell and press ⌘V.
4. Copy one value, select five cells and press ⌘V. Select a block and press ⌘X: it is copied as TSV and the cells become NULL.
5. Add a blank new row and paste three copied rows into it.

Expected:
- **Copied text.** It is byte-identical to Tauri's for every format.
- **Copy Column Names.** The dialog shows the same choices and preview, and remembers the separator.
- **Paste a block.** It fills from the selected cell and stops at the grid edge. Read-only cells are skipped.
- **Paste one value.** It fills all selected cells.
- **Paste into a new row.** Click the new row's number first: it appends the extra rows as new rows, and the "Pasted!" toast appears. The error toasts read as in Tauri (`grid.batchAppendPaste*`).
- **Edited values.** Copy, search (highlight mode) and the SUM / AVG summary use the edited values and the new rows, not the originals.

## S13: Structured filter builder and column filters

Steps:
1. Click the filter button left of WHERE. Add `age` **greater than** `30` AND `name` **begins with** `A`. Apply.
2. Change the second rule to OR, toggle a rule off, drag to reorder, then **Apply only** on one rule.
3. Close and reopen the tab.
4. Right-click a cell → **Filter** → **Filter by This Value**, then **Exclude**, then **Clear Filter**.
5. On the `name` header chevron → **Local value filter**: tick two values. Then **Database value filter**.

Expected:
- **Builder.** It has 18 operators, AND/OR, a count badge on the filter button, and the combined WHERE (with brackets exactly as in Tauri) in the footer SQL.
- **Persistence.** The filter is still set after reopening, as in Tauri.
- **Cell Filter submenu.** It has the same items as Tauri and re-runs from page 1.
- **Local value filter.** It hides rows on the loaded page only, without a query. The filter button counts it and its popover lists it with a cross; in a query result without WHERE controls a chip with the count clears it.
- **Database value filter.** The popover lists the table's distinct values with counts (at most 1000, searchable); Apply puts one condition in the WHERE box and re-runs from page 1. The column popover is 360 px wide, resizable from both edges (the width is saved).
- **Header highlight.** While a column has a value filter, its header chevron turns blue (primary). With Settings → compact column header actions off, the header shows a Filter button instead. Clicking it opens the column's value filter, and clicking it again closes the filter. The button turns blue while the column is filtered.
- **Gaps.** The conditions and text filter views open the same popover (R7, P2.8); see "Filter builder" rows in parity-gaps.md.

## S14: Export

Steps:
1. In `people`, open **Export** in the footer → **CSV**. Save it, using the macOS save panel.
2. Export **XLSX**, **JSON**, **Markdown**, **SQL INSERT** (try both modes in the dialog) and **TXT**.
3. Select 3 rows → Export → **Export Selected Rows as CSV**.
4. In a query tab, export **Current Page** and **Current Result Set All Data** as JSON.
5. Start a CSV export of a big table and click **Cancel** in the progress dialog.

Expected:
- **Save panel.** It is the native macOS panel in both apps, with the same suggested file name.
- **Files.** Each file is identical to Tauri's for the same data. CSV starts with a UTF-8 BOM. For XLSX, compare the cell values.
- **SQL INSERT.** The dialog offers batch versus one row per statement, and the ZIP split for table data only.
- **Progress.** The dialog counts rows. Cancel stops the export and removes the partial file.

## S15: Query results: editable or read-only

Steps:
1. In a query tab, run `select * from p26.people`. Edit a cell and commit.
2. Run `select id, name as n from p26.people`.
3. Run `select name from p26.people`.
4. Run `select p.*, k.val from p26.people p join p26.pair_key k on k.a = p.id`.
5. Run `select age, count(*) from p26.people group by age`.
6. Hover each header in step 1.

Expected:
- **Step 1.** It is editable like the data tab and commits.
- **Steps 2–5.** A grey **Read-only result** badge appears in the grid toolbar. Its tooltip gives the same reason as Tauri: aliased columns; primary key not returned; joined or complex source; aggregation.
- **Known gaps.** Tauri can edit some joined and MySQL GROUP BY results. GPUI keeps them read-only for now (P4).
- **Headers (step 1).** They show the column comments, the key icon and the Nullable/Index tooltip rows, as in Tauri.

## S16: Pending edits across navigation

Steps:
1. Make two edits in `people`, switch to another tab and back.
2. With edits pending, go to page 2.
3. With edits pending, press ⌘R.

Expected:
- **Tab switch.** The edits are still there after switching back.
- **Page change.** It drops the pending edits, as in Tauri.
- **Refresh.** It drops the pending edits on transaction databases, as in Tauri.

## S17: Export

Steps:
1. Open a table (View Data) on a keyed table and click Export in the footer.
2. Choose "Export CSV": a macOS save panel opens named `<table>_<yymmddHHMMSS>.csv`. Cancel it: nothing else happens.
3. Choose it again and save: "Exporting Table Data" opens with the file name, a bar, "n / total rows", "Elapsed" and Cancel. When it ends the title shows "Export completed!" with "Open containing folder" and Close; the "Exported" toast shows.
4. Choose "Export SQL INSERT": the "SQL INSERT Export Mode" dialog (Batch append / One row per statement and, for a whole table, the ZIP split box) opens first. Cancel it: no save panel.
5. In a query tab run a SELECT, then pick "Export Current Page XLSX": the "Export Options" dialog asks for the header format and filters, then the save panel opens; the file is written at once.
6. Select two rows, right-click, Export > "Export Selected Rows as CSV": only those rows are written (with the UTF-8 BOM).
7. Start a large export and press Cancel: the dialog shows "Export cancelled." and no file is left in the folder.

Expected:
- Whole-table and whole-result exports show the progress dialog; page, selected-row and complete-result exports write at once and only toast.
- JSON and SQL files have no BOM; CSV and Markdown have one.

## Known gaps at this stage

- **Greyed out, in Tauri's place:**
  - Edit Table Structure, View DDL, Table Info, Table Toolbox, Copy ALTER SQL (P3);
  - Bulk Edit Selection, Generate Value, the details items, Transpose, grid snapshot (P4);
  - Configure Data Extractors (P4); Format SQL in the preview panel (P2.8).
- **Different from Tauri:**
  - no completion or highlighting in WHERE / ORDER BY (P2.8);
  - joined and GROUP BY results are read-only (P4);
  - after a save the whole page reloads, where Tauri may re-read only the saved rows (scroll position is kept);
  - the text filter workbench (only when "filter editor view" is set to text) is not built (P2.8);
  - table data pages are ordered by the primary key (keyset paging, owner decision); Oracle tables with a text key and SQLite tables whose key columns may hold NULL page by OFFSET instead; if Previous finds fewer than a page of rows (rows were deleted), page 1 loads;
  - an ORDER BY from a header sort on a PostgreSQL-family connection with a connection quote (GaussDB, JDBC) quotes every column name, where Tauri leaves plain lower-case names bare;
  - the data header's wrench is greyed out; the loading state has no Stop button; long MySQL/PostgreSQL text and binary values load in full (no preview);
  - F5 refreshes data tabs only; double-clicking a data tab does not toggle zen mode; HBase and document "View Data" stay greyed out (P3).
- **Export:** Minimize in the progress dialog is greyed out (background tracker, P2.7); unsaved edits and new rows are not written by a local export; a read-only table tab exports its rows on screen.
- **Not built:** the quick-entry draft row (off by default); the SQL UPDATE and SQL SELECT copy formats stay greyed out.
- **Cell detail panel.** It cannot edit values. Where it goes, and where the search bar goes if P2.5 left it out, is an open owner question.
