# Test scenarios: P2.5 grid display parity

Run these on the single build made after P2.8. "Tauri" is the normal DBX Lite app; "GPUI" is `dbx-gpui`.

Set both apps up the same way:
- side by side, at the same window size, theme and sidebar width;
- with the same query in the same kind of query tab;
- with default settings, unless a step says otherwise.

FB3 (the result grid looks worse than Tauri's) is closed when every scenario below looks the same in both apps.

Automated coverage (counts are filled in at the end of P2.5):
- `cargo test -p dbx-gpui`: the `grid::` unit and layout tests, `grid_parity` (replays of the Vue grid rules) and `grid_servers` (PostgreSQL, MySQL and SQL Server against local containers).
- `node scripts/gpui/check-all.mjs`. Its "grid parity drift" step compares the GPUI grid rules with the Vue source.

## Before you start

- **Test databases.** Use the local test containers, bound to 127.0.0.1 only, with password `DbxTest2026`. They are deleted after P2.8.

  | Database | Address | User |
  |---|---|---|
  | PostgreSQL | `127.0.0.1:55432` | `postgres` |
  | MySQL | `127.0.0.1:53306` | `root` |
  | SQL Server | `127.0.0.1:51433` | `sa` |

- **Same connections in both apps.** Create them in Tauri, then run the GPUI importer.
- **Test objects.** In each server, create a schema or database `p25` with these tables:
  - `grid_types`, 30 rows, with one column per kind:
    - integer `id` (primary key) and `big` (bigint, row 1 = `9007199254740993`);
    - numeric `price numeric(10,2)`;
    - text `name varchar(50)` and `note text`, where one note is 500 characters and one has two lines;
    - boolean `flag`;
    - temporal `born date` and `seen timestamptz` / `datetime2`;
    - structured `doc json` / `jsonb`, row 1 = `{"snowflake": 1391198305898897409, "safe": 42}`;
    - identifier `uid uuid` / `uniqueidentifier`;
    - binary `blob bytea` / `varbinary(max)` / `blob`.

    Every third row is NULL in each nullable column. One column, `empty_col`, is NULL in every row.
  - `orders`, 250 rows (`id`, `customer`, `amount`).
  - `wide`, 40 columns × 20 rows, with some column names longer than 30 characters and one in Chinese.
- **A SQLite file** with the same three tables.
- **Data folder.** GPUI keeps its data in `~/Library/Application Support/com.dbx.lite.gpui-dev/`. Tauri's data is not touched.

## S1: First look (FB3 screenshot check)

Steps:
1. In both apps, run `select * from p25.grid_types` on PostgreSQL.
2. Take a screenshot of each result area and compare them at 100 % zoom.

Expected:
- **Result header (40 px).** Pin, close, the title chip, then the wrench and chevron at the right.
- **Grid toolbar (32 px plus a line).** On the left are Table Data (highlighted), Summary, Chart and Messages. On the right are Columns, Explain Plan, Save Results, Refresh, Auto and Go to column, in that order, with small 12 px icons.
- **Header row.** Each column shows its name in bold, with the short type name under it in a smaller coloured font. The `#` corner sits above the row numbers. Each column has a small sort icon and a chevron at its right.
- **Row numbers.** A grey-bordered column at least 48 px wide, numbered from 1, centred.
- **Rows.** Rows are 26 px tall, and every second row is light grey (dark grey in dark mode).
- **Cells.**
  - Numbers are right-aligned and the digits line up.
  - Text is left-aligned, with 12 px of space at the cell edge.
  - NULL is grey italic.
  - Long text ends with `...`.
- **Footer (33 px: the Export button is 24 px high).** On the left: "Total 30 rows" and the run time in ms. In the middle: the SQL, faded. On the right: "200 rows", the pager arrows with page 1 in a small box, and Export.
- **Same font.** The cells use the same font as Tauri: Geist, with even-width digits. This is what looks "monospaced" in Tauri. If you changed the Data Grid Font in Tauri's settings, GPUI shows that font too.

## S2: Type colours

Steps:
1. Look at the type line under each header in S1.
2. Open the wrench → turn on **Colorize data types**.
3. Repeat in dark mode.
4. Repeat on MySQL, SQL Server and SQLite.

Expected:
- **Header type line.** It is always coloured, with the same colour per kind as in Tauri:
  - integers dark blue; decimals teal; text green; booleans orange; dates purple;
  - JSON pink; UUID brown; binary red; geometry emerald.
  - Unknown types are grey.
- **Cells.** They stay in the normal text colour until **Colorize data types** is on. Then they take the same colours. NULL cells and selected cells stay neutral.
- **Dark mode.** It uses the lighter hues that Tauri uses.
- **SQLite.** A plain query has no column types, so there is no type line and every cell is left-aligned, as in Tauri.

## S3: Big integers (Q2)

Steps:
1. Run `select 9007199254740993::bigint as id, '{"n": 9007199254740993}'::jsonb as j` on PostgreSQL in both apps.
2. On MySQL run `select cast(9007199254740993 as signed) as id`. On SQL Server run `select cast(9007199254740993 as bigint) as id`.
3. Click the `id` cell and press ⌘C, then paste into a text editor.
4. Open the wrench → copy format **JSON**, then copy the cell again.

Expected:
- **Display.** Both apps show `9007199254740993` exactly, right-aligned. The JSON cell reads `{"n":"9007199254740993"}`: the number is in quotes, exactly as in Tauri.
- **Copy.** The plain copy gives `9007199254740993`. The JSON copy has the value in quotes, the same text in both apps.

## S4: Row-number gutter and paging numbers

Steps:
1. Run `select * from p25.orders`.
2. Go to page 3 with the pager.
3. Run `select generate_series(1, 20000) as n` with a custom page size of 10000. Go to page 2, then scroll to the bottom.

Expected:
- **Page 3.** Rows are numbered 201–250, as in Tauri.
- **Large row numbers.** On page 2 the gutter grows so that `20000` fits, in both apps by the same amount.
- **Scrolling.** Scrolling stays smooth.

## S5: Selection visuals

Steps:
1. Click a cell.
2. Shift+click a cell three rows down and two columns right.
3. ⌘+click two separate cells.
4. Click a row number, then Shift+click another row number.
5. Click a column header, then ⌘+click another header.
6. Click `#`.
7. Move the mouse over cells.

Expected:
- **One cell.** A light blue fill with a thin dark border that sits on the row line below the cell, not above it. Its row gets the active-row tint, and so does its row number.
- **Range.** Every cell is light blue with no inner lines and one slightly thicker frame round the block. The covered rows and their row numbers get the active-row tint.
- **⌘-click cells.** Each gets its own thin border. No row tint and no frame.
- **Rows.** The whole row is tinted, and its row number gets a 3 px blue bar on the left.
- **Columns.** The whole column is selected and its header turns light blue; the row numbers get the light blue coverage tint (not the active-row tint). Shift+click a second header selects the columns in between. `#` selects everything and turns blue itself.
- **Drag.** Pressing a cell and dragging (past about 12 px) extends the range; dragging past the grid's edge scrolls it. Dragging down the row numbers selects a block of rows.
- **Hover.** Query results are read-only, so cells do not hover (Tauri hovers editable cells only).
- **Same colours as Tauri** in light and dark mode.

## S6: Keyboard

Steps:
1. Click a cell, then use the arrows, Shift+arrows, Home, End, ⌘↑ / ⌘Home, ⌘End, PageDown and PageUp.
2. Press ⌘A.
3. Press ⌘R.

Expected:
- **Moves.** The active cell moves as in Tauri, and the grid scrolls just enough to keep it visible (⌘Home scrolls to the top, ⌘End to the bottom; PageDown scrolls by the rows it moved). Shift extends the range. A plain arrow moves from the top-left cell of the range.
- **⌘A** selects all cells (nothing happens on an empty result).
- **⌘R** refreshes as the toolbar Refresh does (S11): the query runs again from the first page, with the Refresh spinner showing, and the select-all stays on.

## S7: Copy (⌘C)

Steps:
1. Copy one cell, then paste.
2. Copy a 3 × 2 range, then paste into a spreadsheet.
3. Copy two full rows.
4. In the wrench, set the copy format to CSV, then SQL INSERT, then Markdown, and copy the same range each time.
5. Copy a range that contains NULL.

Expected:
- **One cell.** Its plain value.
- **Several cells.** Tab-separated rows, as in Tauri's default "smart" format.
- **Other formats.** Each one gives the same text as Tauri, byte for byte.
- **NULL.** It is copied the same way Tauri copies it.
- **Toast.** "Copied" after each copy. ⌘-clicking cells in different columns of different rows, then ⌘C, shows "This extractor requires the same columns to be selected in every row." for 5 s, as in Tauri.
- **SQL UPDATE / SQL SELECT formats.** Nothing is copied for query results, as in Tauri (they need table metadata).
- **The gear next to the copy format.** It is greyed out in GPUI; it opens a dialog in Tauri (P4).

## S8: Selection summary in the footer

Steps:
1. Select the `price` column.
2. Select a mix of text and number cells.
3. Drag a large selection slowly.

Expected:
- **Numbers.** The right of the footer shows "SUM: …", "AVG: …", "N cells" and "N rows", with the same numbers and formatting as Tauri (for example `1,234.5`).
- **Mixed cells.** Only the numbers are summed. With no numbers, AVG reads `—`.
- **While dragging.** The values read `…` from the press until the release.
- **Rows only.** Selecting rows from the row numbers shows no summary (Tauri sums cell selections only).
- **Locale.** A decimal SUM follows the app language's separators (Tauri uses the system language; they differ only when the two languages differ).

## S9: Column widths and resizing

Steps:
1. Run `select * from p25.wide`.
2. In the wrench, switch Column width to Compact, then Comfortable, then back to Standard.
3. Drag a column edge narrower than it can go.
4. Double-click a column edge.
5. Run the query again.

Expected:
- **Starting widths.** Each column starts as wide as in Tauri, within a pixel or two. Long names and long values are capped the same way. The Chinese name counts double.
- **Density.** Compact and Comfortable change the widths as in Tauri. As in Tauri, a density change also resets the columns you resized yourself (`useDataGridColumnResize.ts:235-239`). Within one density, a resized column keeps its width when later pages need more room; the others only grow.
- **Dragging.** The hover area at the right edge is 6 px wide and turns light blue. A column cannot go below 60 px.
- **Double-click.** It fits the column to its content, up to 1200 px.
- **Re-run.** The widths stay for the same result, as in Tauri. They are not saved across a restart (Tauri does not save them either).

## S10: Header decorations, sort and menus

Steps:
1. Hover a header name.
2. Click a column's sort icon.
3. Choose **Sort Current Page Ascending**, then Descending, then **Clear Sort**.
4. Click the chevron next to the sort icon.
5. Right-click a header.
6. Choose **Freeze to This Column**, scroll right, then **Unfreeze Columns**.
7. Drag a header to another position.
8. In Settings, turn off "Show column types in header" and "Compact column header actions" (in Tauri, and in GPUI after P2.8; or via import).

Expected:
- **Tooltip.** It shows Column (with a copy button) and Type (coloured), as in Tauri.
- **Comments and key icons.** Tauri also shows the comment, Nullable and Index rows, plus a key icon on the primary key, for a single-table query. In GPUI these arrive with P2.6.
- **Sort menu.**
  - It lists Sort Database Ascending/Descending (greyed out in GPUI until P2.6), Sort Current Page Ascending/Descending and Clear Sort, in Tauri's order.
  - Current-page sorting reorders the loaded rows, and the icon fills dark with an up or down arrow.
  - The row numbers keep counting from 1.
- **Chevron menu.** Column formatter (grey), Local value filter (grey in GPUI until P2.6) and Clear.
- **Header right-click menu.** The right-click selects the column. Then: Copy Column Name, Copy Column Names, Column Details (opens the detail panel), a line, Unfreeze Columns (when something is frozen), Freeze Selected Columns, Freeze to This Column, Clear Selection, a line, Snapshot (grey), Export (grey), a line, Refresh. As in Tauri, a header right-click has no sort items (those are on the sort icon and on a cell's menu). The copy items work; in GPUI, Copy Column Names copies at once with a tab between names instead of opening Tauri's small copy dialog.
- **Sort and selection.** After a current-page sort, click a cell and press ⌘C: the copied value is the one you see in that row.
- **Settings off, compact actions.** With "Compact column header actions" off, the chevron is replaced by a code icon and a filter icon (the filter is grey in GPUI until P2.6).
- **Freeze.** The frozen columns stay put when you scroll right, with a 2 px slate line after them and a darker header. The freeze is remembered for the same query after a restart.
- **Drag.** The column moves. The new order is remembered for the same query.
- **Settings off.** The type line disappears and the row height drops to 28 px. The chevron disappears.

## S11: Grid toolbar

Steps:
1. Run `select * from p25.orders`, go to page 2 with the pager, scroll down, select a row, sort a column from its header, open the cell detail panel on a cell, then click **Refresh** (try Mod+R and the header or cell context-menu Refresh too). Then run `select 1 as a; select * from p25.orders; select 2 as b`, pick the second result in the result navigator and click **Refresh** there.
2. Open **Auto**, choose "Refresh every 5s", wait 15 seconds, then choose "Stop auto-refresh".
3. Open **Go to column**, type part of a column name, press ↓ and Enter.
4. Open **Columns**: hide two columns, search, invert, reset the order, show all. Re-run the query, then restart the app and run the same query.
5. Narrow the window step by step.
6. Run `update p25.orders set amount = amount where id = 1`.

Expected:
- **Refresh, one result.** As in Tauri, a query result is re-run from the first page at the Page size setting (200 by default; Tauri 100): from page 2 the grid comes back on page 1, and the footer total is gone until it is counted again. No history row is added and the Table Data / Summary view stays as it was.
- **Refresh keeps your place.** The selection, the open detail panel and the scroll position stay on the same rows (matched by their values, so a row that moved is followed; a row that is gone is dropped). When the grid was scrolled to the very top, it scrolls to the restored selection instead, as Tauri does: selected rows (or Cmd-picked cells) to the top of the view, a cell range only as far as needed. The local sort is cleared (the rows come back unsorted; Tauri also leaves its header arrow on, GPUI clears it). A count you ran is dropped (it belongs to the old rows).
- **Refresh, several results.** The whole script runs again, the second result stays the one shown and keeps its selection and scroll.
- **Guards.** Refresh (button, Cmd+R, context menu, Auto) re-runs a guarded statement silently, as Tauri does: no read-only, production or dangerous-SQL dialog. The first Run still asks.
- **Only a new result starts fresh:** a new Run, another page or a changed column set starts at the top with nothing selected.
- **Auto.** The button reads `5s` on a light primary background while on, and the query re-runs every 5 seconds the same way as Refresh: the grid does not jump to the top or drop the selection. Stopping returns the label to "Auto". While off, hovering the button turns its timer icon to the foreground colour.
- **Set without columns.** `update p25.orders set amount = amount where id = 1` shows "Query executed successfully" and the footer only: no toolbar and no table, as in Tauri.
- **Go to column.** The list shows each name with `#N`. Enter scrolls the grid to that column.
- **Columns.** It behaves as in Tauri, and the hidden columns and order come back after the re-run and after a restart, for the same query only.
- **Narrowing.** Below 1050 px of toolbar width (the grid's breakpoint, whatever the window size), the view buttons, Columns and the result actions become icons with tooltips. Every further 40 px takes one more label away in Tauri's order: Refresh first, then Auto, then Go to column.
- **DML result.** It has no grid. The Table Data / Summary row then stands on its own line, as in Tauri.
- **Explain Plan and Save Results** are greyed out (P4, P3).

## S12: View options (wrench)

Steps:
1. Open the wrench on a table result. Compare every row with Tauri.
2. Try each control.

Expected:
- **Rows, in order.** Result display (List / Tabs), Render mode (Canvas / DOM), Column width (three choices), Data grid font, Font size (− 13 +), Search mode (Filter / Highlight), Transpose, Numeric alignment (Left / Right), Boolean display (Dropdown / Checkbox), Colorize data types, Hide NULL columns (with the count), and Copy format with its gear.
- **These work as in Tauri:**
  - Result display: the run list versus run tabs in the result header;
  - Column width;
  - Font size, live, from 8 to 16, with the rows staying 26 px;
  - Numeric alignment;
  - Boolean display: checkbox mode shows a small read-only checkbox;
  - Colorize;
  - Hide NULL columns: hides `empty_col`, and the count reads 1. It is the saved `dataGridHideNullColumns` setting, as in Tauri, so every open grid follows it and it survives a restart;
  - Copy format.
- **These differ:**
  - Render mode: switching changes nothing visible in GPUI. Tauri's two modes also look the same.
  - Data grid font, Transpose and the copy-format gear: greyed out in GPUI (P2.8, P4, P4).
- **After a restart** of either app, the choices are kept.

## S13: Footer and paging

Steps:
1. Run `select * from p25.orders` (250 rows).
2. Click "(count total rows)".
3. Click ›, then », then «.
4. Click the page box (it must take the text cursor), type 2 and press Enter. Click it again, type 99 and press Enter. Open the page-size list and click the custom size box: it takes the cursor too.
5. Choose 500 rows, then a custom 75.
6. Click the SQL in the middle of the footer. Hover it.
7. Run `select * from p25.orders where id <= 40`.
8. Open **Export**.

Expected:
- **Before counting.** "Total 200 rows (count total rows)" and the time in ms.
- **After counting.** "(250 total)", with a small refresh button in front of the number.
- **Pages.** Page 2 shows rows 201–250, numbered 201–250 (the page size is 200). » stays on page 2 (the last page), and « goes back to page 1. The page box clamps 99 to 2. There is no "of N" text.
- **Page size.** 500 rows shows all 250 rows on one page. The custom size 75 appears in the list.
- **SQL.** Clicking copies it and shows "Copied". Hovering shows the full SQL in a monospaced tooltip.
- **40 rows.** "Total 40 rows (40 total)" with the small refresh button and no "(count total rows)" link: a short page proves the total, and Tauri offers a recount (`showDataGridRerunTotalCountAction`).
- **Export.** It lists the same items as Tauri (current page, all data, and the selected rows when rows are selected), greyed out in GPUI until P2.6.
- **Counting with the setting on.** With "auto calculate total rows" turned on in Tauri's settings (imported), both apps count right after the run.

## S14: Search bar and cell detail

Steps:
1. Click into the grid and press ⌘F. Type `a`.
2. Switch Search mode to Highlight in the wrench, then use ↑ / ↓.
3. Hover a cell and click the small detail button at its right edge. Do the same on the JSON and the binary cell.

Expected:
- **Filter mode.** Only matching rows remain, and the counter shows `n/N`.
- **Highlight mode.** Matches are yellow and the current one is darker with a border.
- **Detail.** The panel shows the column, its coloured type and the value: pretty JSON, and hex for binary (the Hex Viewer tab). Copy works. The layout button moves it between the bottom and the right side. Edit, the dialogs and Copy SQL condition are greyed out in GPUI; the gap list names them.
- **Column Details.** The header right-click item opens the same panel on that column (Tauri opens a dialog with every row).
- **Filtered view.** With a filter on, select cells, press ⌘C and read the summary: they use the rows on screen. The footer row count stays the loaded row count, as in Tauri.
- **Escape** closes the bar and clears the search.

## S15: Memory and speed

Steps:
1. Run `select * from p25.wide` five times with ⌘\ (five runs).
2. Scroll quickly through each.
3. Close all runs.

Expected:
- **Scrolling.** It is smooth in each run.
- **Memory.** It stays within the guard limits (the automated memory check covers this).
- **Closing.** It frees the results, as in P2.4.

## Known gaps at this stage

- **Greyed out, in Tauri's place:**
  - Sort Database, Local value filter and Column formatter (P2.6 / later);
  - Export items (P2.6);
  - Explain Plan and Profile (P4), Save Results (P3);
  - the copy-format gear and Transpose (P4);
  - the Data grid font picker (P2.8).
- **Not shown yet:** column comments, the Nullable/Index tooltip rows and key icons for query results (P2.6, with the query metadata).
- **Render mode** has a single look in GPUI (the setting is kept).
- **Not built:** infinite scroll (off by default) and Elasticsearch page jumps (P5).
- **Motion.** The toolbar's label slide when narrowing is instant in GPUI.
- **Footer (Task 8):**
  - Stop does not cancel a page that is loading (the footer spinner shows; a new run drops it).
  - The page box is a plain text box (left-aligned, no number spinner); a non-number resets on Enter.
  - The pager of a result that cannot be paged (DML with RETURNING, PRAGMA, a capped batch statement) is shown but does nothing.
  - No keyboard page shortcuts.
