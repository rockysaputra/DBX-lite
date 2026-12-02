# Test scenarios: P2.3 sidebar tree

Run these on the single build made after P2.8. "Tauri" is the normal DBX Lite app. "GPUI" is `dbx-gpui`. Do each step in both apps, side by side, at the same window size, theme and sidebar width.

Automated coverage (counts are filled in at the end of P2.3):
- `cargo test -p dbx-gpui`: lib, `sidebar_parity`, `sidebar_loader`, `sidebar_menu_actions`, `sidebar_servers` (SQLite always; PostgreSQL, MySQL and SQL Server against local containers).
- `node scripts/gpui/check-all.mjs`. Its "sidebar parity drift" step compares the GPUI tables and rules with the Vue source.

## Before you start

- **Test databases.** Use your own databases or the local test containers. The containers are bound to 127.0.0.1 only, with password `DbxTest2026`, and are deleted after P2.8:

  | Database | Address | User |
  |---|---|---|
  | PostgreSQL | `127.0.0.1:55432` | `postgres` |
  | MySQL | `127.0.0.1:53306` | `root` |
  | SQL Server | `127.0.0.1:51433` | `sa` |

- **Same connections in both apps.** Create them in Tauri first. Then run the GPUI importer, or create the same connections in GPUI with the P2.2 dialog.
- **Test objects.** In each test database, create a schema or database `p23` with:
  - a table `orders` (primary key, an index, a foreign key to a second table `customers`, a trigger, a column comment);
  - a view `v_orders`;
  - on PostgreSQL, MySQL and SQL Server, one procedure and one function.
- **A SQLite file** with two tables and a view, plus a file you can lose.
- **A large schema (S9).** One database with more than 2,000 tables. A script that creates `t0001` … `t2500` in a throwaway PostgreSQL database is enough.
- **Data folder.** GPUI keeps its data in `~/Library/Application Support/com.dbx.lite.gpui-dev/`. Tauri's data is not touched.

## S1: Sidebar frame and the empty state

Steps:
1. Start GPUI on a fresh data folder (no connections).
2. Create one connection, then look at the header.

Expected:
- **Empty state.** "No connections yet" in the middle of the tree area, as in Tauri.
- **Header buttons.** Import / Export (a dropdown since P2.8 Task 10c, see S25a in `p2-8-editor-settings.md`; its Export entry is disabled), then Collapse all, New Group, Refresh and Collapse sidebar, in Tauri's order. Collapse all, New Group and Refresh are enabled. New Group adds a group named "New Group" at the end of the list, selects it and puts its name in an inline input.
- **Search row.** Below the header: the search box with the `.*` toggle and the local switch inside it on the right, then the list-options, active-connections and locate buttons.

## S2: Row look

Steps: with three saved connections (one with a colour, one read-only, one connected), compare the rows.

Expected:
- **Height and indent.** Rows are 28 px tall. Each level is indented 16 px. An expandable row's label sits 2 px left of a leaf's (Vue's `-m-0.5` chevron button), as in Tauri.
- **Text.** Labels are 14 px, with the connection's database logo at 14 px.
- **Indicators.** The connected one shows a small green dot at the right end. The read-only one shows the read-only badge.
- **Connection colour.** A light tint across the whole row, stronger when the row is selected.
- **Hover and selection.** Hover, selected and selected-and-focused colours match Tauri in light and dark theme.

## S3: Connect and browse PostgreSQL

Steps:
1. Click the PostgreSQL connection.
2. Expand the `postgres` database, the `p23` schema, Tables, `orders`, Columns, Indexes, Foreign Keys and Triggers.
3. Expand Views, Materialized Views, Procedures, Functions, Sequences and Types.

Expected:
- **Connecting.** A spinner replaces the chevron while it connects, with a small X to cancel. Then the green dot (no toast, as in Tauri).
- **Databases.** Sorted as in Tauri. The default database shows the "Default" badge (`editor.defaultDatabase`).
- **Schemas.** Sorted by name, with an "Extensions" node.
- **Folders.** Tables, Views, Materialized Views, Procedures, Functions, Sequences and Types, in this order, each with its object count.
- **Under `orders`.** Columns, Indexes, Foreign Keys and Triggers. Columns read like `id (integer)`; the key column's icon is orange; the column comment shows greyed at the end of the row.
- **Same tree as Tauri,** label for label.

## S4: Browse MySQL, SQL Server and SQLite

Steps: repeat S3 for MySQL, SQL Server and the SQLite file.

Expected:
- **MySQL.** No schema level: Tables, Views, Procedures, Functions, Triggers and Events sit directly under the database.
- **SQL Server.**
  - Database → schemas → Tables, Views, Procedures, Functions.
  - A "Linked Servers" node follows the databases.
  - The "Users & Privileges" node at the end appears exactly when Tauri shows it.
- **SQLite.** Database `main` → Tables and Views.
- **All three.** Each tree matches Tauri's for the same database.

## S5: Oracle-style roots (optional)

Steps: if you have an Oracle or Dameng server, connect it.

Expected: schemas appear directly under the connection, with no database level, as in Tauri.

## S6: Password prompt and errors

Steps:
1. Connect a connection whose "Save password" is off. Cancel the prompt.
2. Connect it again and type the password.
3. Connect a connection with a wrong password.
4. Stop a container and expand a database of a connected server.

Expected:
- **Cancel.** The connect fails with "Password is required for this connection". The node stays collapsed.
- **Correct password.** It connects.
- **Wrong password.** The toast "Connection failed: …" stays for 5 seconds. The error indicator appears on the connection row. The message never contains the password.
- **Stopped server.** The load fails cleanly: the node does not stay expanded and empty, and the error reads like Tauri's.

## S7: Collapse, re-expand and the tree cache

Steps:
1. Expand a schema, collapse it, expand it again.
2. Quit GPUI. Start it again and expand the same connection.
3. Wait more than 15 minutes and expand again. Or click **Refresh** on the node.

Expected:
- **Re-expand.** Instant, with no spinner (the loaded children are reused).
- **After restart.** The databases appear at once from the cache, then refresh quietly in the background (the row shows its spinner meanwhile; a failed background refresh keeps the cached rows and shows no toast). Cached rows come back collapsed.
- **Refresh.** It reloads, and nodes that were open stay open and are loaded again. Refreshing a connection, database or schema also discards the stored rows under it first.
- **Editing or deleting the connection.** Its stored rows are discarded, so the next expand loads fresh.

## S8: Click and double click

Steps:
1. Click a table, a view and a procedure.
2. Double-click a connection.
3. In Settings → Navigation, Tauri only: note the activation mode. With the default "single", click a schema.

Expected:
- **Table and view click.** Selects the row. Tauri opens the data tab; GPUI opens it only after P2.6. Check this scenario again after P2.6.
- **Procedure click.** Selects it. Tauri opens its source; GPUI after P3.
- **Double-click on a connection.** Tauri opens the database browser where supported; GPUI does nothing yet (P3). It never toggles twice.
- **Schema click.** It expands and collapses, as in Tauri.

## S9: Large schema

Steps: expand Tables in the database with 2,500 tables. Click "Load more..." at the end. Then use the folder menu **Expand All**. Scroll fast from top to bottom.

Expected:
- **First page.** The first 1000 tables show, then "Load more...".
- **Paging.** Load more adds the next 1000. Expand All loads the rest, and "Load more..." disappears.
- **Scrolling.** Smooth. The database and schema rows stay pinned at the top while their tables scroll past.

## S10: Keyboard

Steps:
1. Select a row. Use Up, Down, Right and Left.
2. Press Enter.
3. Press F5 on a schema. Press F2 on a group.
4. Select two tables and press Cmd+C, then paste into a text editor.
5. Select a connection and press Cmd+E.
6. Select a connection and press Delete. Cancel.
7. With the mouse over the tree, type the first letters of a table name.

Expected:
- **Arrows.** Up and Down move the selection. Right expands, or moves to the first child. Left collapses, or moves to the parent.
- **Enter** does nothing, as in Tauri.
- **F5** refreshes the schema. **F2** starts renaming the group.
- **Cmd+C** copies `customers,orders` (visible order, no space, as Tauri).
- **Cmd+E** opens the Edit Connection dialog.
- **Delete** opens the delete confirmation with the connection's name.
- **Typing** selects the first matching row.

## S11: Multi-select

Steps:
1. Hover a connection and tick its checkbox. Tick a second one. Tick a group's checkbox.
2. Shift-click and Cmd-click rows.
3. Exit multi-select.

Expected:
- **Checkboxes.** They appear on hover. The group checkbox shows ticked, partial or empty.
- **Header.** It changes to New Group, Move to Group, Delete selected, Select all/none and Exit, as in Tauri.
- **Clicks.** Shift selects a range; Cmd adds or removes one row.
- **Exit** restores the normal header.

## S12: Search

Steps:
1. Type `ord` in the search box. Then `/^ord.*s$/` with `.*` on. Then `ord(` with `.*` on.
2. Turn on the local switch and type a table name in a schema you never opened.
3. Turn it off and type the same name.
4. Press Esc.

Expected:
- **Plain search.** About 300 ms after you stop typing, `ord` shows `orders` with its parents expanded.
- **Regex.** The regex works. `ord(` turns the box border red, and the local switch is disabled while `.*` is on.
- **Local on.** It finds nothing in the unopened schema.
- **Local off.** It loads that schema in the background (a spinner in the search icon) and shows the table.
- **Esc** (with the box focused) clears it and closes the folders the search opened on its own; the X button in the box does the same.
- **Regex and local search** never load anything: only the rows already loaded can match (Tauri's table-name index is not built, see the parity gaps).

## S13: List options and the active-connections filter

Steps:
1. Open the list-options button. Choose Name Z–A, then Manual.
2. Filter by type "Table".
3. With two connections connected, click the active-connections button. Click "Disconnect all active connections".

Expected:
- **Sort.** Connections sort Z–A inside each group, then go back to your order. The choice is remembered after restart.
- **Type filter.** Only tables (and their parents) show. The button shows a small dot. "Clear filter" resets it.
- **Active filter on.** Only connected connections show, and the disconnect-all button appears at the bottom.
- **After disconnect all.** Every connection disconnects and the filter turns itself off.

## S14: Groups

The group right-click menu is Copy Name, New Connection, New Group (subgroup), Close Connections in Group (n), Rename (F2) and Delete. In multi-select mode the header also has New Group (a 360 px name dialog) and Move to Group (a menu of groups, then Ungrouped).

Steps:
1. Click **New Group** in the header. Type a name and press Enter.
2. Right-click the group → **New Group** (subgroup). Then **New Connection** from the group menu, and save a connection.
3. Rename the group with F2 and press Esc. Then rename it and press Enter.
4. Right-click a connection → **Move to Group** → the subgroup. Then **Ungrouped**. Then **Move to New Group**.
5. Delete the subgroup with "also delete connections" unticked. Then delete a group with it ticked.

Expected:
- **New group.** It appears with an inline name field already focused.
- **New connection in a group.** It lands at the end of that group.
- **Esc** keeps the old name.
- **Move to Group submenu.** Groups indented by depth; the current group disabled; then Ungrouped and New Group.
- **Move to New Group.** A 360 px dialog. Its button stays disabled until a name is typed.
- **Delete group, unticked.** The group's connections move up a level. None disappears.
- **Delete group, ticked.** The connections are deleted too, and their passwords leave the Keychain vault.
- **Restart.** The same groups, order and collapsed state come back.

## S15: Drag reorder and pins

Steps:
1. Drag a connection onto the upper half, the middle and the lower half of a group row. Drag it between two connections.
2. Select two connections and drag them together.
3. Type in the search box and try to drag.
4. Pin a database and a table. Unpin one. Drag the pinned rows by their handle.

Expected:
- **Drop zones.** A blue line shows "before" and "after"; a ring shows "inside". The drop lands where the marker showed. The dragged row is faded while dragging.
- **Multi-drag.** The rows are placed one at a time after the target, so two rows dropped "after" a row land in reverse order, as in Tauri.
- **While filtered,** dragging is not possible, as in Tauri.
- **Pins.** Pinned rows move to the top of their siblings and show the pin icon. The pins survive a restart.
- **Group chevron and Collapse all** save the groups' open state: restart and the same groups are open.
- **Ghost.** A small bordered chip with the dragged name follows the pointer inside the list. Releasing the mouse outside the list drops nothing.
- **Edge auto-scroll.** Hold a drag in the top or bottom 40 px of a long list: it scrolls faster the closer the pointer is to the edge.
- **Sorted list.** With the connection sort set to A-Z or Z-A, only "inside a group" drops work; before and after show no marker.
- **Same in Tauri** for every step.

## S16: Context menus

Steps: right-click each of these and compare the menu with Tauri item by item:
- a disconnected and a connected connection (PostgreSQL, MySQL, SQL Server, SQLite);
- a group;
- a database;
- a schema;
- the Tables, Views and Procedures folders;
- a table;
- a view;
- a column;
- an index.

Expected:
- **Same menus.** Items, order, separators, icons, shortcut keys and destructive (red) items as in Tauri.
- **Look.** Items are 13 px. The menu is at least 160 px wide. Submenus open to the right after hovering, or to the left at the screen edge.
- **Enabled now:**
  - open and close connection, cancel connecting, disconnect and forget password;
  - copy name (Name / Full Path on MySQL objects), Copy Table, refresh, pin;
  - Move to Group, Move to New Group, Edit, Duplicate, Delete;
  - group actions (New Connection, New Group, Close Connections in Group, Rename, Delete);
  - set or clear the default database or schema, close database connection;
  - Expand All on Tables, Views and Materialized Views.
- **Drawn as in Tauri, disabled until built:** every entry of a later phase keeps Tauri's label, icon, shortcut and position but is greyed out and cannot be clicked. For example View Data (P2.6), DDL and structure (P3), ER diagram (P4) and Add to AI (P6). New Query and Generate SQL work since P2.4 (only Generate SQL → DDL stays grey, until P2.8). Entries Tauri itself greys out are grey too: Close Connections in Group (0), Paste File, the empty "No SQL history" child, Expand All while the folder loads, and the current group in Move to Group.
- **Right click.** It selects the row first (unless the row is already in the selection, which stays), then opens the menu at the pointer. The menu moves inside the window with an 8 px margin.
- **Multi-select.** With two tables selected, the More group, Export Data and MySQL auto increment show the batch labels with the count (Truncate, Empty and Drop for 2 tables). Two selected connections show the Delete and Duplicate labels for 2 connections.
- **Closing.** The menu closes on an outside click, a key press, scrolling and resizing.

## S17: Default database and schema

Steps:
1. Right-click a database → **Set as Default Database**. Then **Clear Default Database**.
2. Do the same on a PostgreSQL schema.
3. Open Edit on the connection.

Expected:
- **Badge.** It moves to the chosen database or schema.
- **Edit dialog.** It shows the new default. The password still works without asking.

## S18: Locate and welcome screen

Steps:
1. Look at the welcome screen with two connections connected.
2. Click a quick-start connection row.
3. (After P2.4) Open a query tab on a table's database, collapse the tree and click the locate button.

Expected:
- **Welcome stats.** "Connected" shows 2, and each connection has its type's logo.
- **Quick-start row.** It connects the connection and moves it to the top of the recent list. Tauri also opens a query tab; GPUI does from P2.4.
- **Locate button (before P2.4).** It plays its small animation and does nothing else: no tab has a sidebar target yet.
- **Locate (after P2.4).** The tree opens down to the target. The row is selected, scrolled into view and flashes yellow for about 2 seconds, then fades. An active search, type filter or the active-connections filter is cleared first.

## S19: Dock reopen

Steps:
1. Close the window with the red button (the app stays in the Dock).
2. Click the Dock icon.

Expected:
- **Reopen.** The window comes back.
- **Connections.** Connected connections still work: browse one level.

## S20: Language

Steps: switch the app language to Chinese (or another one you read) and repeat S1, S3 and S16.

Expected: folder names, menu items, tooltips and toasts are translated as in Tauri.

## Known gaps at this stage

- **Wired by later plans; the click or menu item does nothing yet:**
  - table and view click (including Alt+click for a new tab) and View Data / View in New Tab (P2.6);
  - New Query, Generate SQL and the quick-start query tab (P2.4): a welcome row still remembers the connection, makes it active and connects it;
  - routine source and the database / object browser (P3);
  - Users & Privileges (P6).
- **Not built yet; drawn as in Tauri, a click does nothing:**
  - visible databases / schemas dialogs, the table-name filter dialog, copy connection info, Reveal Database File (P2.8);
  - every P3 to P6 menu entry;
  - Paste Table and Mod+V (the table clipboard is P3): Copy Table copies names only.
- **Not shown yet:**
  - the saved-SQL "Queries" node under databases (P2.7);
  - the children of Redis, MongoDB, DynamoDB, Elasticsearch, Cassandra and VictoriaMetrics connections (P5);
  - drag to the editor;
  - the simple display mode;
  - the tooltip detail card.
- **Sorting of non-Latin names** may differ slightly from Tauri, which uses the system locale's collation.
- **The memory guard** ran without an expanded tree, unless the owner asked for the scenario to include one.

## Clicks, keys and selection

1. Click a connection: it connects and opens. Click again: it closes. Click the chevron: same, with no other action.
2. Double-click a connection of a SQL database: nothing more happens yet (the database browser is P3), and the row is not toggled twice.
3. Settings, "sidebar activation = double": a click only selects; a double click opens or closes a connection.
4. Click a table: nothing opens yet (P2.6); Alt+click the same.
5. Click rows with Cmd (toggle) and Shift (range): tables join a selection; database, schema and folder rows do not. Click the blank part of the tree: the selection clears.
6. With a tree row selected press Up, Down, Left, Right: the selection moves, opens and closes rows. Enter does nothing.
7. F5 or Cmd+R on a database, folder or table: it reloads. Cmd+C on two tables: paste elsewhere and see `t1,t2` (setting "copy table name separator"). Cmd+C on a connection copies its name; a "Copied" toast shows.
8. Select a connection and press Cmd+E: its edit dialog opens. Press Delete: the delete confirm opens with its name.
9. Hover a connection row: a square appears at the right. Click it: the header shows "CONNECTIONS", "Selected 1" and five buttons (New Group, Move to Group, Delete, Select all, Exit). Select all ticks every connection; click it again to leave. Exit and Escape leave too. Delete asks to confirm.
10. Hover a group row and click its box: every connection inside ticks (a dash while only some are).
11. Welcome screen, quick start: click a connection. It connects (the tree row stays closed), becomes the first quick-start row, and no query tab opens yet (P2.4).
