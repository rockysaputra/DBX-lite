# Test scenarios: P2.8 editor completeness and core settings pages

Run these on the single build made after P2.8 ("Build 2"). "Tauri" is the normal DBX Lite app. "GPUI" is `dbx-gpui`. Do each step in both apps, side by side, at the same window size, theme and sidebar width. Use the default settings in both apps unless a step says otherwise. Where a step changes a setting, change it in both apps.

Automated coverage (written during P2.8, run at Build 2):
- `cargo test -p dbx-gpui` runs two kinds of tests:
  - Integration files: `settings_parity`, `shortcut_parity`, `date_time_picker_parity`, `editor_themes`, `format_parity`, `completion_parity`, `semantic_parity`, `editor_assist_parity`, `sql_params_parity`, `editor_parity`, `connection_transfer`, `theme_tokens`, `sidebar_loader`, `sidebar_parity`, and the `#[ignore]` server cases in `query_servers` and `sidebar_servers`.
  - Lib unit and UI tests in about 150 source files touched by P2.8. The main ones:
    - settings: `settings/`, `workspace/settings_page/*` (including `tunnels`, `shortcuts`, `snippets`, `formatter`, `theme_customizer`);
    - editor: `editor/commands/*`, `editor/vim/*`, `editor/{multi_cursor,snippet_session,hover,hover_sql,statement_ui,context_menu,fold,behavior}`;
    - SQL: `sql/{parameters,variables,snippets,intentions,signature,insert_hints}`, `sql/semantic/*`, `sql/completion/*`, `sql_format/`;
    - query and grid: `query/{parameter_dialog,results,result_pane,toolbar}`;
    - connections and sidebar: `connection_dialog/{visible_databases,production_databases}`, `sidebar/{menus,copy_connection_info,table_name_filter,view/drag}`;
    - workspace: `workspace/{export_tests,format_on_save,ui_scale,shortcuts}`.
- `node scripts/gpui/check-all.mjs`. Its drift steps compare GPUI with the Vue source: settings parity, shortcut parity, editor themes, SQL format bundle, format parity, completion parity, SQL params parity, editor parity and connection transfer parity.

## Before you start

- **Test databases.** Use your own databases or the local test containers. The containers are bound to 127.0.0.1 only, with password `DbxTest2026`, and are deleted after Build 2:

  | Database | Address | User |
  |---|---|---|
  | PostgreSQL | `127.0.0.1:55432` | `postgres` |
  | MySQL | `127.0.0.1:53306` | `root` |
  | SQL Server | `127.0.0.1:51433` | `sa` |

- **Same connections in both apps.** Create them in Tauri first, then run the GPUI importer, or use S21 (export from Tauri, import into GPUI).
- **Test objects.** In each test database, a schema or database `p28` with:
  - `orders (id primary key, customer_id int, customer text, amount numeric, created_at timestamp)` with 250 rows;
  - `customers (id primary key, name text, email text)` with 40 rows.
- **A SQLite file** with the same two tables.
- **An SSH host** you can reach (or skip the tunnel test steps), and an entry for it in `~/.ssh/config`.
- **Settings.** Settings opens with `⌘,` in both apps. Note your Tauri settings first if you want them back; GPUI keeps its own copy in `~/Library/Application Support/com.dbx.lite.gpui-dev/`.

## S1: Settings footer, Apply and unsaved changes

Steps:
1. Open Settings. Visit Appearance, Editor, SQL Formatter, Navigation, Data, Tunnels, Shortcuts and Snippets.
2. On Navigation, flip "Prefill new query with SELECT". Look at the footer. Click Close.
3. Repeat step 2, then choose "Discard changes". Reopen Navigation.
4. Flip it again and click Apply. Close and reopen Settings.
5. On Data, change a few values. Click "Reset Defaults". Look at the footer, then click Close and discard.

Expected:
- **Footer.** Every tab except Tunnels shows Reset Defaults on the left, and Close, Apply and Apply and Close on the right. Tunnels has its own Save / Reset / Test buttons and no footer.
- **Apply.** Apply and Apply and Close are greyed out until something changes. They also stay greyed while the Data tab's query result row limit is on and below the query page size, as in Tauri.
- **Close with changes.** The "unsaved changes" dialog asks first, as in Tauri. Discard leaves the old value.
- **After Apply.** The new value is still there after reopening.
- **Reset Defaults.** It changes only the values on that tab, and nothing is saved until Apply. It does not reset snippets, shortcuts or the formatter config from the Editor tab.
- **Changes made elsewhere survive Apply.** With an edit pending, press ⌘= (the zoom saves at once), then Apply: the zoom stays at 110 %, as in Tauri.

## S2: Navigation page

Steps:
1. Compare the Navigation page with Tauri's from top to bottom.
2. Set "Sidebar object display" to Simple and Apply. Look at the sidebar.
3. Set the table page size to 100 and Apply. Expand a schema with more than 100 tables (or skip).
4. Enter two prefixes in "Hidden table prefixes", one per line, and Apply.
5. Turn on "Sidebar table search" and "Show tooltips", hover a table.

Expected:
- **Order and texts.** The same 21 controls in the same order, with the same choice cards, selects, help tooltips and defaults.
- **Simple display.** The tree drops the Tables / Views folders as Tauri does, and refreshes at once.
- **Page size.** The tree pages tables by the new size.
- **Prefixes.** Tables with those prefixes disappear from the tree, as in Tauri.
- **Search row and tooltip.** The table-search row appears under the database, and hovering shows the detail card, as in Tauri.
- **Prefix box.** Reopening Settings shows the two prefixes one per line (the longest one first, as Tauri sorts them).
- **Cards with help icons.** "Data tab reuse" and "Sidebar object display" show their descriptions in a tooltip on the `?` icon of each card; the other cards show them under the title.

## S3: Data page and the date picker

Steps:
1. Compare the Data page with Tauri's from top to bottom.
2. Open the type colour scheme dialog, change the colour of the number type, save, Apply. Turn on "Colorize cell types". Open a table.
3. Add a column template for PostgreSQL, Apply, reopen.
4. Turn DuckDB worker isolation on.
5. Set "Date time display format" to `YYYY/MM/DD HH:mm`. Apply. Open `orders` and double-click a `created_at` cell. Press the calendar-clock button at the right of the editor. Press the up arrow of the month box, then Now, then NULL.

Expected:
- **Order and texts.** The same groups, controls and defaults as Tauri.
- **Type colours.** Number cells and headers use the new colour. The dialog is the same: the scheme select with Add / Duplicate / Rename / Delete, nine type rows with a sample and a hex field, Reset, Cancel and Done; nothing reaches the page until Done. Different from Tauri: the colour button opens the 16 basic colours, not a spectrum (type a hex value for anything else).
- **Templates.** The row is kept after reopening. Different from Tauri: the Type cell is a text box (no list of types), and Length stays what you typed.
- **Stored settings.** "Infinite scroll", "Quick entry" and "Show field metadata in transposed view" are saved but do nothing yet (the Redis key templates too).
- **DuckDB.** The "Restart DBX" button appears only after the isolation setting changes.
- **Date picker.** The cell editor opens the same popover as Tauri: year / month / day and hour / minute / second boxes with up / down steppers (the day clamps to the month), a fraction box when the column has fraction digits, NULL and Now. Each press rewrites the text in the editor (`YYYY-MM-DD HH:mm:ss`, the format the database takes); NULL writes `NULL`. The display format `YYYY/MM/DD HH:mm` changes how cells are shown, not what the editor writes, in Tauri and here. Pressing the button again closes the popover and commits the edit. Different from Tauri: the boxes cannot be typed into (type in the editor's own field).

## S4: Shortcuts page and rebinding

Steps:
1. Open Shortcuts. Scroll the list. Type `tab` in the search box, then `grid`, then `⌘`.
2. Record a new shortcut for "Execute SQL": click the pencil, press `⌃⇧E`. Then try to record `⌘T` for "Toggle sidebar".
3. Clear the conflict, Apply, and press `⌃⇧E` in a query editor with a statement. Press the old `⌘↵`.
4. Reset "Execute SQL" with its reset arrow. Apply.
5. In a query editor press `⌘F`. Then click into the sidebar tree and press `⌘F`. In a data grid press `⌘D`; in the editor press `⌘D`.
6. Clear "Toggle sidebar" (`⌘B`), Apply, press `⌘B`.
7. Record "Open data in new tab" (modifier only): click the pencil, press and release `⇧`.

Expected:
- **List.** 78 rows in Tauri's order, each with its scope badge. Search matches names, ids, scopes and key texts, as in Tauri.
- **Recording.** Every key is captured (`⌘W` does not close the tab while recording); Escape cancels; a modifier alone does nothing, except for "Open data in new tab", which records `Shift`.
- **Conflict.** `⌘T` for Toggle sidebar shows the inline conflict text on both rows, and Apply is greyed out, as in Tauri.
- **Rebinding.** After Apply the new key runs the statement and the old key does nothing. Tauri's native menu items (Hide, Quit, Close Window, …) are not registry shortcuts and keep their keys.
- **Reset one.** It goes back to the listed default (the macOS default, also on Windows: Ruling R3).
- **Scopes.** `⌘F` opens Find in the editor and focuses the sidebar search elsewhere. `⌘D` clones a row in the grid; in the editor it does nothing yet (duplicate line is a later task, see parity gaps).
- **Cleared.** `⌘B` does nothing.

## S5: SQL shortcuts

Steps:
1. Under Shortcuts, add a SQL shortcut "Top rows" with `⌃⌥1` and the default SQL `SELECT * FROM ${table}`. Try Save with an empty label first.
2. In a query editor, select the text `orders` and press `⌃⌥1`. Then press it with nothing selected.
3. Add another SQL shortcut with `⌘↵`.
4. Toggle "Top rows" off and on with its switch.
5. Delete "Top rows" (Cancel first, then OK).

Expected:
- **Save.** "Label is required." under the label; then it is saved at once, without Apply, and Apply stays greyed out, as in Tauri.
- **Running it.** `SELECT * FROM orders` runs as a Run does (the selected text replaces `${table}`, `QueryEditor.vue:2206-2216`). With nothing selected the key does nothing.
- **Conflict.** A toast says it conflicts (3 s), and nothing is saved.
- **Delete.** A native macOS confirm box asks first; Cancel keeps it.

## S6: UI scale and zoom

Steps:
1. Set UI Scale to 125 % on Appearance, Apply. Compare the whole window with Tauri at 125 %.
2. Press `⌘=` twice, `⌘-` once, then `⌘0`. Also try the numpad `+`, `-` and `0`.
3. Double-click a grid cell to edit it, then press `⌘=`.
4. Quit and restart at 110 %.

Expected:
- **Everything scales.** Toolbar, sidebar, tabs, editor text, grid text, dialogs and borders grow together, as Tauri's page zoom does. The traffic lights stay centred on "New Connection".
- **Shortcuts.** Each press changes the scale by 10 %, shows a short "110 %"-style toast, and is saved at once.
- **Grid editor.** `⌘=` does not zoom while typing in a grid cell, as in Tauri.
- **Restart.** The window opens at the saved scale.

## S7: Fonts

Steps:
1. On Appearance, open the UI Font list. Hover a few fonts. Pick one, Apply.
2. Open the Data Grid Font list, choose a monospaced system font, Apply. Then change it from the grid's wrench popover.
3. On Editor, open the font family list and pick "JetBrains Mono" or another installed font, Apply.
4. Type a custom font name that is not installed.
5. In the editor, hold `⌘` and scroll the wheel.

Expected:
- **List.** System fonts are listed after the first open, each drawn in its own face; the field shows the chosen font in that font.
- **Hover preview.** Hovering a UI font previews it without saving, as in Tauri.
- **Applied.** The UI, grid and editor use the chosen fonts. With the defaults, the editor and grid fonts look the same as Tauri's on this Mac.
- **Custom name.** It is accepted and falls back like Tauri when the font is missing.
- **Wheel zoom.** The editor font grows and shrinks between 10 and 24 px and is saved.

## S8: Appearance controls

Steps:
1. Compare the Appearance page with Tauri's.
2. Hover each Color Theme palette, then pick "Graphite" and Apply. Then pick "Custom" and change two colours.
3. Change Corner Style, Tab Layout, Tab Placement, Tab Group and Tab Sort. Apply.
4. Turn off a few toolbar items and Apply.

Expected:
- **All controls work** except Background Image (P6), Show Tray Icon, Update Notifications and Icon Theme (P7), which stay greyed out as before.
- **Palettes.** The whole app changes colour as in Tauri for each palette; hovering previews without saving, and leaving the list restores the saved palette. A palette, a custom colour and Corner Style apply at once, as in Tauri (the footer's Apply is not needed for them and stays disabled until another control changes). The default Corner Style is "Large" (6 / 10 px radii), as Tauri's.
- **Custom colours.** The colour fields open a small palette of basic colours with a hex box instead of the native colour panel. The grid's own colours keep the Pearl values under every palette (a gap row).
- **Others.** Corners, the tab bar and the toolbar change as in Tauri.

## S9: Editor page and the live preview

Steps:
1. Compare the Editor page with Tauri's from the preview strip down to the SQL file section.
2. Change the theme, font size and line numbers. Watch the preview, then Apply and look at an open query tab.
3. Set Execute mode to "All", then look at "Execute all on blank line".
4. In "SQL variable syntax", choose MySQL and turn off `#{name}`. Turn off the global switch.

Expected:
- **Order and texts.** The same controls, order, help tooltips and defaults as Tauri.
- **Preview.** The preview follows the draft at once; open editors change after Apply.
- **Execute all on blank line.** Greyed out unless Execute mode is "Current".
- **Variable syntax.** The six toggles show `? :name ${name} #{name} @name @set …;`, and grey out when the global switch is off.
- **Row height.** Editor lines are spaced as in Tauri (20.8 px at 13 px).
- **Known differences at this stage.** The Font Family select lists the seven presets only (no system fonts, search or custom entry until Task 3). The preview has no run-statement buttons, statement frame or `FOM` underline (Tasks 7–8); the hint text under it does appear. The description of Execute mode shows the applied Execute shortcut, not the Shortcuts tab's draft.

## S10: Editor themes and the theme customizer

Steps:
1. Try each editor theme (One Dark, VS Code light and dark, Nord, … , Claude dark) on the same SQL in both apps.
2. Set the theme to "Follow app theme", then switch the app palette and light / dark mode.
3. Pick "Custom", click Customize. Change the keyword colour, create a copy, delete the original, try to delete the last one. Export the JSON, paste invalid JSON. Save and apply.

Expected:
- **Themes.** Keywords, strings, numbers, comments, functions, background, gutter, selection and the current line have the same colours as Tauri for every theme.
- **Follow app theme.** The editor theme follows the palette and mode as in Tauri.
- **Customizer.** Same layout and behaviour as Tauri; at least one custom theme is always kept; invalid JSON shows an error and keeps the old colours.
- **Custom theme entry.** As in Tauri, a fresh install has no custom theme in the select (use a profile whose settings Tauri has saved, which has the "Migrated" or "Custom" theme). Export opens a save dialog instead of downloading. The colour palette has the basic colours and the hex field, no system colour picker.
- **Token colours.** GPUI highlights with a different SQL grammar: table names take the theme's type colour, and column names and decimal numbers stay in the text colour.

## S11: Format, Compress and keyword case

Steps:
1. Paste a long one-line PostgreSQL query with a CTE, a `CASE`, comments and a `:name` parameter into both apps. Click Format.
2. Select only the CTE and press `⇧⌘F`.
3. Click Compress, then Format again.
4. Click the keyword case "A" button, then Format.
5. Repeat step 1 on MySQL, SQL Server, SQLite and a DuckDB query with `x: 1` prefix aliases.
6. Paste `<root><a>1</a></root>` and click Format.

Expected:
- **Identical output.** The formatted text is the same as Tauri's, character for character, on every database. Copy both into a diff tool if unsure.
- **Selection.** Only the selection is formatted, and the result stays selected.
- **Compress.** The same single-line output as Tauri.
- **Keyword case.** The button switches between "A" and "a", is saved at once, and the next Format uses lower-case keywords.
- **XML.** The same "could not format" toast as Tauri.

## S12: SQL Formatter page and where else the formatter runs

Steps:
1. Compare the SQL Formatter page with Tauri's. Change Indent to Tabs and Expression width to 80; switch to JSON mode and back.
2. Break the JSON on purpose. Look at Apply. Fix it and Apply.
3. Export the config, Restore defaults, Import the exported file, Apply.
4. Right-click `orders` → Generate SQL → DDL. Turn off "Generate quoted identifiers" on the Editor page, Apply, and repeat.
5. Edit a cell in `orders` and open the SQL preview panel. Turn on its Format SQL toggle.
6. Turn on "Format SQL on SQL file save", open a `.sql` file from SQL Files, mess up its spacing, save.

Expected:
- **Page.** The 22 editor shortcut rows on top, then the form; Form and JSON stay in sync.
- **Invalid JSON.** The error text matches Tauri's, and Apply is greyed out.
- **Import / export.** The imported file restores the exported settings.
- **DDL, preview and file save.** Each is formatted exactly as Tauri formats it. With quoted identifiers off, the DDL drops the quotes from safe names (Oracle and Dameng too), as Tauri does.
- **A very large script.** Format still works on a script of several hundred KB (it may take seconds). A runaway format stops after 30 s with an error, and a save then writes the unformatted text.

## S13: Completion

Steps:
1. In a PostgreSQL tab type `SELECT * FROM o` and wait. Then `ord` and Tab.
2. Type `SELECT o. FROM orders o` and put the cursor after `o.`.
3. Type a CTE `WITH recent AS (SELECT * FROM orders) SELECT * FROM re`.
4. Type `SELECT coal` and look at the functions; repeat on MySQL and SQL Server.
5. Type `SELECT * FROM p28.` and accept the schema, then keep typing.
6. Accept `customers` three times in different queries, then type `c`.
7. Type inside a string `'ord` and inside a comment `-- ord`.
8. Set "Completion trigger" to Manual and type; then press `⌥/`.
9. Put the cursor on `*` in `SELECT * FROM orders` and press `⌘⇧X`.
10. Turn off "Select first completion" on the Editor page and Apply; open the list and press Enter, then open it again and press Tab.
11. Turn off "Sort columns alphabetically", Apply, and complete columns after `SELECT * FROM orders WHERE `.
12. With the list open press Down, Up past the top, PageDown, Escape; open it again and click a row; open it and click elsewhere in the editor.
13. In a PostgreSQL tab with `orders.customer_id → customers.id`, type `SELECT * FROM orders o JOIN customers c ON ` and look at the list.

Expected:
- **Lists.** The same items in the same order, with the same icons and details, as Tauri: tables, aliases, CTE names, columns, functions per database, schemas. The list re-sorts and filters while you type, the typed characters are shown in bold blue.
- **Accept.** Tab inserts as Tauri does (with the trailing space setting, quotes where needed); accepting a schema reopens the list.
- **History.** Recently accepted names move up, as in Tauri.
- **Strings and comments.** No list.
- **Manual.** No list while typing; `⌥/` opens it.
- **Star expansion.** `*` becomes the column list as in Tauri.
- **Popup size.** Rows are 28 px with 13 px text, an icon per type, the detail in grey after the label; at most 280 px of rows, then it scrolls. It opens under the line, starting at the word being completed (above the line when there is no room below).
- **Select first off.** No row is highlighted; Enter inserts a newline and closes the list; Tab inserts the first row.
- **Column sort off.** Columns keep the table's order.
- **Keys and mouse.** Down / Up move and wrap; PageDown moves a page; Escape closes without changing the text; a click inserts that row; clicking elsewhere closes the list.
- **Foreign keys.** The JOIN condition `o.customer_id = c.id` is offered.
- **Known differences.** No default snippets (Task 7), no side info panel, no batch-column checkboxes. Details are in English. The right-click "Expand SELECT *" entry comes with the editor menu (Task 8); foreign keys are known for the first 100 tables of the schema only.

## S14: WHERE / ORDER BY inputs and the text filter workbench

Steps:
1. Open `orders` as data. In the WHERE input type `amo` and accept; type `> 10 and cus`.
2. In ORDER BY type `crea`.
3. On Data settings, set the filter editor view to Text and Apply. Open the filter. Drag the panel's bottom edge, release, close and reopen.
4. Turn on "Keep filter editor expanded" and Apply; press the filter button.

Expected:
- **Completion and colours.** Column names complete (Enter or Tab accepts, Escape closes), AND / OR after a condition, and keywords (blue), columns (rose) and literals (teal) are coloured, as in Tauri.
- **Text workbench.** The text filter panel opens under the toolbar at the configured height (168 px by default) with the rule rows, Add rule, the SQL preview with Copy, Reset, Clear and Apply. A drag resizes it and the height is kept.
- **Pinned.** With "Keep filter editor expanded" the panel is always open and the filter button does not close it.
- **Quotes.** In WHERE, `'` or `"` inserts a pair, wraps a selection, and steps over a closing quote, as in Tauri.
- **Known differences.** No multi-line overlay or history preview in the inputs; the workbench's separator has no keyboard resize and Shift+Enter on the empty rule area does nothing; the Conditions view still opens the quick popover.

## S15: Snippets

Steps:
1. Open Snippets. Compare the list of 11 built-ins.
2. Add a snippet with an empty prefix, then with the prefix `sel`, then `topn` with body `SELECT * FROM ${1:table} LIMIT ${2:10}`. Apply.
3. In a query editor type `topn` and accept it from the list. Type `orders`, press Tab, type `5`, press Tab.
4. Delete the snippet. Reset Defaults and Apply.

Expected:
- **Validation.** "Prefix is required." and "Prefix must be unique." in English in both apps.
- **Apply.** The new snippet only works after Apply.
- **Tab stops.** The first stop selects `table`; Tab moves to `10`; the next Tab leaves the snippet, as in Tauri.
- **Delete.** A native confirm box asks `Delete snippet "topn"?`.
- **Reset.** Back to the 11 built-ins.

## S16: Hints, hover, signature help, diagnostics, intentions

Steps:
1. Type `INSERT INTO orders (id, customer, amount) VALUES (1, 'a', 2)`. Toggle the INSERT hints button.
2. Hover `orders` in a query (with "Table DDL hover preview" on).
3. Type `SELECT coalesce(` and then `amount, `.
4. Turn on the spell-check (semantic diagnostics) button. Type `SELECT nope FROM orders`.
5. Put the cursor on `*` in `SELECT * FROM orders o` and press `⇧⌘↵`. Then on a column, qualify it.
6. In `SELECT o.id, o.amount FROM orders o`, put the cursor on the `o` after `orders`, then on the `o` of `o.id`.

Expected:
- **Hints.** Each value shows its column name about 0.1 s after typing stops. The INSERT hints button (and its More-menu checkbox) turns sky blue when on, its tooltip says On / Off, and the change is saved at once. Known difference: the chip is drawn over the text just before the value (`, ` or `(`) instead of pushing the text right (GPUI has no inline widgets).
- **Hover.** Rest the pointer on `orders` for about 0.15 s: the table's DDL preview appears below it with a Copy DDL button and a "Search columns…" box (typing marks matches; "No matching columns" when none). Copying gives the SQL without the alignment padding. It closes when the pointer leaves the editor and the tooltip, on an edit and on blur. Hovering a column of a table the statement reads shows its type, table and comment. Known differences: the DDL colours are a small palette and there is no custom horizontal scrollbar thumb (the block scrolls natively).
- **Signature.** The function signature shows with the current argument marked, and follows the cursor. Known differences: it shows only while the editor has the focus, and sits above the cursor line while the completion list is open.
- **Diagnostics.** `nope` is underlined with the same message as Tauri.
- **Intentions.** The same actions are offered (expand wildcard, qualify, unqualify), and they edit the SQL the same way. The menu shows 💡 rows at the cursor; ↑ / ↓ / ↵ / Esc drive it. Known difference: in GPUI the arrows and ↵ do not also move the cursor or type a newline while the menu is open, and the labels are the translated texts (Tauri shows the key names).
- **Diagnostics button.** The tooltip says On / Off, the button turns green when on, and the More menu's checkbox follows; the change is saved at once.
- **Alias highlight.** About 0.1 s after the cursor stops on an alias, the alias and every `o.…` reference get a light green box; moving off it clears them.

## S17: SQL parameters and `@set`

Steps:
1. Run `SELECT * FROM orders WHERE id = :id AND customer = ?` on PostgreSQL.
2. Fill `id` = 5, leave the other empty, choose "Use raw for all", look at the preview, then Execute.
3. Run it again and open the value dropdown of `id`.
4. Run `@set n = 3; SELECT * FROM orders WHERE id = @n;` on MySQL.
5. Run `SELECT ':not_a_param', '?' -- ?` .
6. On SQL Server run `SELECT * FROM orders WHERE id = @id`.
7. Turn off "SQL variable substitution" in Editor settings and repeat step 1.

Expected:
- **Dialog.** Same columns, buttons, preview and highlighting as Tauri.
- **Executed SQL.** The query that runs is exactly the preview; the Messages view and History show it as Tauri does.
- **History.** The dropdown offers the earlier value.
- **`@set`.** Runs with `3` in place of `@n`.
- **Strings and comments.** No dialog.
- **Global switch off.** No dialog; the SQL runs as typed.

## S18: Statement buttons, frame, picker and Preview changes

Steps:
1. Put three statements in a tab. Look at the gutter and click the run button next to the second.
2. Move the cursor between the statements.
3. Run all three. Click each "Result N" chip, then click and double-click rows in the Summary view.
4. Make the second statement fail and run all with "Continue on error" off. Use Retry, Skip and Skip all.
5. Turn on "Show execution target picker" and click Run in the toolbar (`⌘↵` never opens the picker, as in Tauri). Use ↑ / ↓ / ↵ / Esc in it.
6. Put the cursor in `UPDATE orders SET amount = amount + 1 WHERE id < 5` and click Preview changes.

Expected:
- **Run buttons and frame.** Each statement has a run button; the current statement has the frame, as in Tauri.
- **Preview highlight.** Clicking a chip or Summary row highlights its statement; double-click puts the cursor there.
- **Recovery bar.** It shows for a SQL error on SQLite, PostgreSQL and the other native drivers, as in Tauri; Stop, Retry, Skip and Skip all work.
- **Picker.** The picker lists the same choices as Tauri, with the keyboard working the same way.
- **Preview changes.** A new result opens with the rows that would change and the new values next to the old ones, with the same comment line; nothing is written.

## S19: Editor right-click menu

Steps: right-click in the editor with and without a selection, on a table name, and on `*`. Try each item. Also put the caret on line 1, then right-click a table name on another line without clicking first. Copy `(` and use the menu's Paste.

Expected:
- **Items and order.** The same items, icons, shortcut texts and greyed-out states as Tauri.
- **Working items.** Execute, Execute in new result, Preview changes, Export (CSV, XLSX, TXT), open data, Expand `*`, comments, Format, Compress, Copy, Cut, Paste, case changes, naming style, Delimited list, occurrences, Find / Replace, Delete empty lines, Select all.
- **Greyed out.** DDL and structure (P3), Screenshot selection, Send to AI (P6).
- **Click point.** The table, `*` and Preview targets are the ones under the pointer, not at the caret.
- **Paste.** Pastes exactly the clipboard (`(` stays one character) and opens no completion list.

## S20: Find and replace, editing commands, line breaks

Steps:
1. Select `orders` and press `⌘F`. Turn on regex and search `ord\w+`. Turn on "in selection". Replace all.
2. Press `⌘R`, then Escape.
3. Try each editing shortcut: `⌘/`, `⇧⌥A`, `⌘J`, `⌘D`, `⇧⌘K`, `⌥↑`, `⌥↓`, `⇧⌥↑`, `⇧⌥↓`, `⇧⇥`, `⌘.`, `⇧⌥U`, `⇧⌥L`, `⇧⌥C`.
4. Right-click → Delimited list on a column of values.
5. Copy a column of ids from a grid and click the paste-as-IN-list toolbar button.
6. Open a `.sql` file with Windows (`\r\n`) line endings and press Enter, fold a block and use `⌘/`.

Expected:
- **Panel.** Same panel, options and match counts as Tauri; Replace all is one undo step; Escape closes in Tauri's order.
- **Commands.** Each gives the same text and selection as Tauri, except `⌘.`: it only opens a fold that hides the caret, because gpui-base cannot fold from the keyboard (listed in `docs/gpui/parity-gaps.md`).
- **Regex.** Look-around and back-references in the find box show "No results" (Rust `regex`; listed gap).
- **Delimited list and IN list.** The same dialog and the same output text as Tauri.
- **Line endings.** Lines, folds and comments behave the same as with `\n` files, as in Tauri.
- **Tab.** After text, Tab inserts the SQL Formatter indent (Tab width spaces, or a tab with Indent: Tabs); at the start of a line or with a selection it indents the lines, as in Tauri.

## S21: Multi-cursor

Steps:
1. Select `amount` and press `⌃G` three times, then type `x`.
2. Undo, then press `⌃⌘G` and type.
3. `⌘`-click in three places and type.
4. `⌥`-click once; then `⌥`-drag down over four lines and type.
5. Press `⌥W` repeatedly inside an expression.

Expected:
- **Occurrences.** Each press adds the next match; typing edits all of them; the other matches are highlighted.
- **`⌘`-click.** Adds a cursor; `⌥`-click only moves the cursor; `⌥`-drag selects a column, as in Tauri.
- **Escape.** With several cursors and the completion list open, the first Escape closes the list and keeps the cursors; the next one collapses them.
- **Extend selection.** Grows word → expression → clause → statement, as in Tauri.
- **Known difference.** Enter, Shift+Enter and the `'` rule act on the main cursor only with several cursors. After moving the cursors with the arrow keys (or Home / End, or a plain click), commands such as `⌘/` see only the main cursor again, although the others are still drawn (GPUI limit; see Known gaps).

## S22: Vim mode

Steps:
1. Turn on vim mode in Editor settings, Apply.
2. In the editor: `i` type, `Esc`; `dd`, `u`, `⌃r`; `3w`, `ciw`, `.`; `v` then `j` then `d`; `⌃v` block, `I`, type, `Esc`; `/orders` then `n`; `ma`, move, `` `a``; `"ay`, `"ap`; `:5` Enter; `:w` Enter.
3. Press `⌃[` in insert mode.
4. Press `⌘T` and `⌘↵` in normal mode.
5. Turn vim mode off.

Expected:
- **Keys.** Each sequence gives the same text, cursor and mode as Tauri.
- **Status line.** The bottom line shows the mode and pending keys as in Tauri. In normal mode the character under the caret is shaded (Tauri draws a block cursor). The `/` and `:` prompts are typed into that line; you can't move a caret inside them.
- **`:w`.** Saves the SQL as `⌘S` does.
- **`⌃[`.** Leaves insert mode.
- **App shortcuts.** `⌘T` and `⌘↵` still work in normal mode.
- **Off.** The editor behaves exactly as before.

## S23: Tunnels page

Steps:
1. Open Tunnels. Add an SSH profile: type the start of a host alias from `~/.ssh/config` and pick it; choose password auth and enter a password. Save.
2. Click Test.
3. Change the name and look for the unsaved hint; click Reset.
4. Add a Proxy and an HTTP profile, then delete one and Save.
5. In a connection's Tunnel tab click "Manage".
6. Open Keychain Access and search `tunnel_profile`.

Expected:
- **Page.** Same list, forms, buttons and hint as Tauri; Save and Reset act at once, without the footer. The alias list is a drawn box under the host input (Tauri uses the browser's list); it filters by what you type.
- **Test.** Success or failure toast/line as in Tauri. Editing the profile or picking another one while the test runs drops its result.
- **Manage.** Closes the connection dialog and opens Settings → Tunnels (also when Settings is already open on another tab).
- **Secrets.** The password is in the Keychain under the profile; the GPUI `dbx.db` holds the profile without it. The deleted profile's Keychain items are gone.

## S24: Connection pickers and sidebar dialogs

Steps:
1. Edit a PostgreSQL connection: click "Select Visible Databases" (the dialog opens after the connection is tried), pick two, save: the button now reads "2/N selected". Then, in the sidebar, right-click the connection and use its "Select Visible Databases" with a pattern. Look at the sidebar.
2. In Advanced, mark the connection Production and click "Select Databases" (the dialog opens at once and loads); pick one, then stop the server and click Retry.
3. Right-click the connection: Copy Connection Info → each entry. Choose one "with password".
4. Right-click a database: Visible Schemas. Right-click a Tables folder: Filters…; include `ord*`.
5. Right-click a SQLite connection: Reveal Database File.
6. Drag `orders` and a column from the sidebar into the editor.
7. Right-click a connection with an SSH tunnel: Copy Final Proxy Port. Paste the clipboard.
8. Delete a connection that had a Tables-folder filter, then recreate one with the same name.

Expected:
- **Dialogs.** Same layout, search, counts and results as Tauri.
- **Copy.** The same texts as Tauri; the password entries ask first.
- **Filters.** The tree shows only the matching tables / schemas, as in Tauri.
- **Reveal.** Finder opens with the file selected.
- **Drag.** The editor shows the drop cursor and inserts the quoted name as Tauri does.
- **Proxy port.** The entry is enabled only when a transport layer is on; the toast reads "Final proxy port <port> copied" and the clipboard holds the local port, as in Tauri. A failure toasts the copy-failed message.
- **Deleted filters.** The deleted connection's table-name filters are gone; nothing carries over.

## S25: Import and export connections

Steps:
1. In Tauri, sidebar → Import / Export → Export, select two connections, set a passphrase, save.
2. In GPUI, sidebar → Import / Export → Import DBX, choose that file, enter a wrong passphrase, then the right one, select one connection, import.
3. In GPUI export with "export unencrypted" and import that file into Tauri.
4. If you have Navicat, DBeaver or DataGrip exports, import each in both apps.
5. On the GPUI welcome screen click "Import Connections".
6. After importing, open Keychain Access and search `connection:`.

Expected:
- **Round trip.** Tauri's encrypted file opens in GPUI and GPUI's file opens in Tauri, with passwords, groups and tunnel profiles.
- **Wrong passphrase.** The same error text as Tauri.
- **Other tools.** The same connections as Tauri creates from the same file.
- **Welcome.** Opens the same import flow.
- **Secrets.** Imported passwords are in the Keychain, never in the GPUI `dbx.db`.

## S25a: Import connections (the import half of S25, built in Task 10c)

Use only files you made for the test: a Tauri export (encrypted and unencrypted), a Navicat `.ncx`, DBeaver `data-sources.json` with its `credentials-config.json` next to it, and DataGrip `dataSources.xml` (with `dataSources.local.xml`). Do not point GPUI at your real DBeaver or DataGrip folders; copy test files first. Run each step in Tauri and GPUI.

Steps:
1. Open the sidebar menu "Import / Export". Look at the entries, then click outside the menu.
2. Choose "Import DBX Config" and cancel the file panel. Choose it again and pick the encrypted export.
3. In the passphrase dialog click "Decrypt" with nothing typed. Type a wrong passphrase and click "Decrypt" (or press Enter). Then type the right one.
4. In the connection list untick two connections, then "Select all", then untick one, then click "Import N".
5. When the "Import Groups" dialog opens, click Cancel on a first run. Import the same file again (the connections are skipped) and this time click Apply.
6. Import the unencrypted export, a Navicat file, the DBeaver file and the DataGrip files (pick both DataGrip XML files at once; then try only `dataSources.local.xml`).
7. On the welcome screen (no tabs open) click "Import Connections".
8. Open Keychain Access and search `connection:`. Look for the passwords in a copy of the GPUI data folder (`dbx.db`).

Expected:
- **Menu.** Four import entries with the download icon, a line, then "Export Connections" greyed out and not clickable. The menu is 192 px wide and opens under the button.
- **Passphrase dialog.** Title "Decrypt File" with a lock, the hint text, a masked input with the eye button, and one "Decrypt" button. Empty: "Passphrase is required". Wrong: "Wrong passphrase or corrupted file", the dialog stays open. Closing it discards the import.
- **Select dialog.** All connections ticked, "N / N" at the top right, each row with its icon, name and "Driver · host:port · database". "Import N" is greyed out at 0. While saving, the dialog shows a spinner and cannot be closed.
- **Toasts.** "Imported N connection(s)" for DBX; the Navicat, DBeaver and DataGrip texts say to fill in empty passwords (DataGrip: "filled N password(s) from macOS Keychain"); "No new connections to import" when all were skipped. A file that is not the right kind shows its error text.
- **Layout.** The "Import Groups" confirm appears only when the file has groups. Apply merges them by folder name (a second apply adds no duplicate folders).
- **Copies.** Imported connections get new ids; a connection with the same name, host and port is skipped.
- **Secrets.** Passwords are in the Keychain under `connection:<id>:password`; `dbx.db` holds none (S25 step 6).
- **Known differences.** The file panel has no type filter and no title (parity-gaps).

## S26: Language

Steps: switch the app language to Chinese (or another one you read) and repeat S1, S4, S9, S11, S17 and S23.

Expected: page texts, help tooltips, dialog texts, toasts and error messages are translated as in Tauri. The snippet messages in S15 stay in English in both apps.

## Known gaps at this stage

- **Greyed out, in Tauri's place:**
  - Background Image (P6); Show Tray Icon, Update Notifications, Icon Theme (P7);
  - the settings search box (P6);
  - Screenshot selection (GPUI: no image capture yet) and Send to AI (P6) in the editor menu;
  - DDL and structure actions in the editor menu (P3); Explain and Autotrace (P4);
  - the Mongo and Elasticsearch format branches (P5).
- **Stored, not acted on yet:** a few Data settings whose feature is in a later phase (for example infinite scroll, Redis key templates, quick entry); each is listed in `docs/gpui/parity-gaps.md`.
- **Several cursors:** typing, Backspace, paste and undo act on every cursor. Enter, Shift+Enter and the `'` rule act on the main cursor only. Commands and vim see every cursor DBX placed (occurrences, `⌘`-click, `⌥`-drag, visual block), but not after the arrow keys move the cursors (GPUI toolkit limit).
- **Vim:** any codemirror-vim feature not ported is listed in `docs/gpui/parity-gaps.md` with its reason.
- **Not in GPUI:** the agent driver install progress dialog (P6) and deep-link prefill (P7).
- **Export:** the sidebar "Export Connections" entry is drawn disabled until the export half of Task 10 (S25 steps 1 and 3 wait for it; S25a covers import).
