# Test scenarios: P3.4 structure editor and Create Table

Run these on the build made after P3.5 ("Build 3"). "Tauri" is the normal DBX Lite app; "GPUI" is `dbx-gpui` (or "DBX GPUI.app" from `scripts/gpui/bundle-macos.sh`). Do each step in both apps side by side, at the same window size, theme and sidebar width, on SQLite and on the PostgreSQL, MySQL and SQL Server containers (OrbStack, `localhost`; remove them after use). The DDL tab and the View DDL buttons are P3.5's: until it lands they are hidden or drawn disabled. The table-info panel (P3.6) is an owner scope cut: its buttons are drawn disabled in GPUI.

## Automated coverage

The tests were written during P3.4 and run at Build 3 (`cargo test -p dbx-gpui`). By file:
- `structure_editor/tab.rs`, `state.rs`, `surface.rs` (Task 1): the open request, the five-part dedupe key, the title, the initial-tab replay, restore, the draft state and the DDL hook calls. `tests/structure_ui_tabs.rs`: open, restore, the close and save flows, Save All, discard, the fixed keys and the post-save wiring (tree refresh, completion schema, open data tabs, other editors).
- `tests/structure_ui_shell.rs`, `structure_ui_columns.rs`, `structure_ui_column_ops.rs`, `structure_ui_indexes.rs`, `structure_ui_relations.rs`, `structure_ui_preview.rs`, `structure_ui_create.rs`, `structure_ui_sqlite.rs`: the shell, the Columns, Indexes, Foreign Keys, Constraints and Triggers tabs, the SQL preview, create mode and the SQLite rebuild. They replay `tests/fixtures/structure-ui-parity.json` (generator `scripts/gpui/structure-ui-parity.mjs`). `tests/structure_ui_servers.rs` holds the `#[ignore]` live checks (`DBX_GPUI_TEST_PG_URL`, `DBX_GPUI_TEST_MYSQL_URL`, `DBX_GPUI_TEST_MSSQL_URL`).
- Task 9, the entry points:
  - `objects/sidebar.rs`: `structure_request_for_node_matches_vue` (table keeps its catalog; column `id` opens Columns with the target; index opens Indexes; a blank child name does nothing; Create Table keeps the schema, drops the catalog, name empty).
  - `sidebar/menus.rs`: `p3_4_structure_entries_are_real` (Edit Structure, Edit Column and Edit Index enabled; Create Table on database, schema and Tables folder rows; the HBase rows keep `lite:hbase`), `p3_tags_have_p3_owners` (no P3.4 tag is left).
  - `sidebar/view/tests_menu.rs`: `structure_entries_emit_object_actions`.
  - `table_data/header.rs`: `data_table_actions_match_vue` (hand port of `ContentArea.tableActions.spec.ts:204, :234, :246, :269, :276, :315, :326, :342, :355`), `compact_tier_keeps_tooltip` (`:289`, `:304`), `data_header_buttons_move_to_overflow_at_tier_2` (`:365`).
  - `grid/toolbar_tests.rs`: `edit_table_structure_shortcut_is_table_data_only` (the shortcut in a table-data grid, ignored in query results and for a dialect that cannot edit structure).
  - `editor/context_menu.rs`: `structure_and_ddl_rows_follow_the_hook`. `workspace/object_actions/structure.rs`: `editor_menu_edit_structure_refuses_views` (`App.vue:2536`), `editor_menu_view_ddl_maps_the_relation_kind`.
  - `tests/structure_ui_entries.rs`: `sidebar_edit_structure_opens_tab`, `sidebar_edit_column_opens_columns_with_search`, `create_table_from_schema_opens_create_tab`, `data_header_edit_structure_opens_tab`, `view_ddl_disabled_without_hook`, `grid_shortcut_opens_structure_on_settings_tab`, `grid_shortcut_default_ddl_tab_opens_columns`.

- End-review fixes (Indexes and relations): `structure_editor/relations.rs` `typeahead_buffer_resets_after_a_second`, `menu_step_stops_at_the_ends`; `tests/structure_ui_relations.rs` `mod_n_on_loading_fk_tab_adds_nothing_but_is_taken`, `fk_action_select_keyboard_follows_reka`, `dropped_fk_selects_leave_the_tab_order`, `oracle_timing_input_click_keeps_selection`, `trigger_row_controls_take_the_keyboard`; `tests/structure_ui_indexes.rs` `capability_gates_and_unknown_status_in_layer_a`, `capability_loss_without_create_index_clears_and_blocks`, `index_pickers_and_row_buttons_take_the_keyboard`, `index_scrollbar_drag_records_the_scroll`.

Not covered by an automated test (look at them by eye): the data header at the compact and overflow tiers on screen, the tooltip text, the overflow menu position, and everything marked "(Build 3)" below.

## Steps

### S1. Open and dedupe

1. Open a table's data tab. Click Edit Structure in the data header; a tab "Edit Table: <name>" opens. Click the same button again from the data tab: the same structure tab comes to the front, no second tab.
2. Press `Mod+Shift+D` with the data grid focused (a cell selected): the same tab. With `tableInfoActiveTab` set to `indexes` in Settings it opens on Indexes; with the default (`ddl`) GPUI opens Columns until P3.5 (Tauri opens the DDL tab).
3. In the sidebar, right-click the table: Edit Structure; right-click a column `id`: Edit Column; the editor opens on Columns with `id` in the search box and found. Right-click an index: Edit Index; the editor opens on Indexes.
4. Click into the grid's WHERE input and press `Mod+Shift+D`: nothing opens.
5. Narrow the window until the header shows icons only, then the overflow menu: the tooltip keeps the name; at the narrowest tier the actions are rows of the `...` menu (Edit Structure, View DDL, Table Info disabled). A view's data tab has View DDL only.
6. In a query tab, right-click a table name: Edit Structure opens its tab; on a view name the row is not offered. View DDL is disabled until P3.5.

### S2. Columns (per dialect)

Rename a column, change its type (the hover card names the type), length and unit (Oracle `VARCHAR2(64 CHAR)` headless through the preview only), nullable, primary key, default and its preset, the comment popover, charset and collation (MySQL), identity (SQL Server, PostgreSQL), enum values and the next auto-increment value (MySQL), geometry and SRID (PostGIS if present). The SQL preview equals Tauri's, character for character.

### S3. Operations

Add after (Shift+Enter), copy (Mod+D), drop and restore (Mod+Delete), the multi-select menu, search with next match, drag. MySQL emits SQL; PostgreSQL shows the local-order toast once and the Tauri data grid follows the stored order (the GPUI data grid does not, see parity-gaps "Table-data column order").

### S4. Indexes

1. Add an index, pick its columns (the auto name follows), set the type, and on PostgreSQL the included columns and the filter. The preview equals Tauri's.
2. On a normal PostgreSQL table, tick Concurrent: the preview shows `CREATE INDEX CONCURRENTLY`. On a partitioned parent the checkbox is disabled.
3. The failing probe, on the PostgreSQL container (`concurrentTransition.spec.ts:324`, automated as `failed_probe_preserves_intent_and_recovers`):
   1. Open Edit Structure on a normal table and go to Indexes.
   2. Add an index on a column and tick Concurrent. The preview shows `CREATE INDEX CONCURRENTLY`.
   3. Stop the container, then click the Triggers tab, which loads a facet not loaded yet. Expected: the error bar shows "Concurrent index creation is no longer available…", the preview has no SQL, and Apply is disabled. The Triggers facet error may show too.
   4. Start the container and click Refresh while still on Triggers. Expected: the preview shows `CREATE INDEX CONCURRENTLY` again and Apply is enabled.

   Note: a Refresh on the Indexes tab reloads the indexes and drops new index drafts, in both apps (`TSE:2215`), so run step 4 from the Triggers tab.
4. Keyboard (both apps): Tab reaches the Columns and Included pickers and the Drop / Remove button of each editable row (not the primary row's). On a picker, ArrowDown opens the menu on the first item; the arrows move, a letter jumps to the next column starting with it, Enter toggles a column and keeps the menu open, and Escape closes it with the focus back on the picker. Enter on a focused Remove button removes the new index.

### S5. Foreign keys, constraints, triggers

1. Add a foreign key (MySQL, PostgreSQL). The SQLite FK tab is read-only. PostgreSQL constraint badges. MySQL trigger add and rename. PostgreSQL triggers are read-only.
2. With the Foreign Keys tab still loading (a slow container), press Mod+N: nothing is added in either app.
3. Keyboard: Tab through a foreign key card reaches the five inputs, Drop or Remove, then ON DELETE and ON UPDATE; a dropped key's selects are skipped. On a focused select, Enter or ArrowDown opens it on the current action; the arrows, Home and End move without wrapping; a letter jumps to the next action; Enter chooses and Escape closes. With the select closed, a letter changes the action directly. On a MySQL trigger row, Tab reaches the pencil, timing, event and Drop or Remove; Space on the pencil starts the rename.
4. Hover the pencil (and the Check while renaming): the tooltip says "Trigger". Hover a long trigger name in the list: the tooltip shows it in full. On Oracle, clicking into another trigger's timing or event input keeps the selected trigger.

### S6. Apply and safety

A production connection asks once (Esc keeps the draft). A read-only connection shows the backend error and no unlock prompt. A failed apply keeps the draft.

### S7. Create table

Right-click the database, the schema and the Tables folder on each engine: Create Table opens an empty editor (a second ask opens a second tab). Save: the tab closes and the tree shows the table. On SQLite a type change shows the rebuild notice.

### S8. Close flows

A dirty structure tab with `confirmUnsavedSqlClose` off still asks. Save applies and closes. Save All stops at a failing structure tab. Quit with a dirty structure tab. Restart restores the tab and its draft.

### S9. Post-save wiring

An open data tab of the table gets the new column after Refresh. A query tab on that database completes the new column. A second structure tab of the table reloads.

### S10. Engines without a container

Oracle, ClickHouse, Informix, Firebird and IRIS: run their previews headless (P3.3 fixtures) and compare the visible fields and gates in the editor against Tauri with a saved connection that is not opened.
