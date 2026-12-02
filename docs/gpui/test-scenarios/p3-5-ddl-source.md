# Test scenarios: P3.5 DDL view and object source

Run these on the build made after P3.5 ("Build 3"). "Tauri" is the normal DBX Lite app; "GPUI" is `dbx-gpui` (or "DBX GPUI.app" from `scripts/gpui/bundle-macos.sh`). Do each step in both apps side by side, at the same window size, theme and sidebar width, on SQLite and on the PostgreSQL, MySQL and SQL Server containers (OrbStack, `localhost`; remove them after use). The Object Browser (P3.6) is an owner scope cut: its DDL, source and export entries are not built, so the steps use the sidebar and the editor only.

## Automated coverage

The tests were written during P3.5 and run at Build 3 (`cargo test -p dbx-gpui`). By file:
- `tests/ddl_cache.rs` (Task 1, 31 tests): the cache key and envelope, the memory, disk and remote tiers, in-flight dedupe, the invalidation races (Review Focus 1), a dropped load releasing its read token, the memory budget, the R4 entry and the `refreshDdlOnOpen` setting. The hook tests are in `sidebar/view/tests_menu.rs` (`ddl_hooks`): refresh by menu, F5 and Mod+R on a closed row and on a connection that is not connected, group delete with its connections, cancelled connect, disconnect, close database, object-list refresh.
- `tests/ddl_view_dialog.rs` (Task 2, 17 tests): the View DDL dialog (open from cache, loading, error and Retry, Refresh, the switch, Copy, Copy kept during and after a failed Refresh, search, Mod+F with a structure tab in front, drag) and the multi-select tab. The pure rules are in `ddl/display.rs`, `ddl/view_dialog.rs` and `workspace/ddl_view.rs`.
- `tests/ddl_structure_tab.rs` (Task 3): the DDL tab of the structure editor (read-only and editable script, the conflict rule, Reset, Copy, search, the draft rules of Review Focus 3).
- `tests/object_source_service.rs` (Task 4): routine fallback, editable source, executable statements, the guarded save, the Informix transaction path, the PostgreSQL view hint, the MySQL view draft (Review Focus 2).
- `tests/object_source_dialog.rs` (Task 5, 14 tests): the dialog states, footer, initial editing, stale loads, Retry, save, a save that outlives the closed dialog (MySQL DROP + CREATE), Mod+S, Copy.
- `tests/object_source_tabs.rs` (Task 6, 12 tests) and `object_source/tab.rs`: the `Source - name` tab, the dedupe key, Mod+S, the close prompt, Save All, restore (Review Focus 5).
- Task 7, the routing and entries:
  - `object_source/routing.rs`: `node_kinds_match_vue` (all 13 rows of `TNC:77-91`), `plain_node_targets_itself`, `package_member_targets_its_package`, `type_source_only_where_supported` (Review Focus 4), `trigger_target_carries_relation_name`, `node_without_connection_or_database_has_no_target`, `open_mode_defaults_to_query_tab`, `editor_target_maps_view_kinds_only`.
  - `ddl/export_structure.rs`: `structure_export_targets_match_vue` (`sidebarExportRuntime.spec.ts:21`), `export_title_and_file_name`, `tsv_copy_matches_vue`, `markdown_copy_matches_vue`, `gaussdb_m_types_displayed`, `no_targets_copies_nothing`.
  - `sidebar/menus.rs`: `p3_5_entries_are_real` (view: Edit View, View Source, View DDL, Change Open Mode in that order; procedure, function, sequence, trigger, package and job: View Source; table: Export Structure and Copy Structure As > TSV / Markdown; a PostgreSQL type row keeps `p3:custom-type-ddl`; no source, DDL, open-mode or structure tag left), `p3_tags_have_p3_owners`.
  - `editor/context_menu.rs`: `structure_and_ddl_rows_follow_the_hook` (Edit View and View Source enabled).
  - `tests/ddl_source_entries.rs`: `view_source_query_tab_mode_opens_source_tab`, `edit_view_in_query_tab_mode_same_as_view_source`, `row_activation_opens_source`, `open_failure_toasts_message`, `dialog_mode_opens_dialog_with_initial_editing`, `dialog_save_invalidates_object_ddl`, `closing_dialog_mid_save_still_saves_and_invalidates`, `mod_s_in_source_dialog_with_structure_tab_saves_source`, `trigger_source_in_query_tab_mode_omits_relation_name`, `trigger_source_in_dialog_mode_passes_relation_name`, `change_open_mode_opens_navigation_settings`, `editor_view_source_routes_by_mode`, `editor_dialog_save_invalidates_metadata_and_completion`, `export_structure_loads_portable_ddl_per_target_and_joins`, `export_structure_error_shows_message`, `export_structure_save_writes_file_and_toasts`, `export_structure_cancelled_panel_writes_nothing`, `copy_structure_as_toasts_copied`, `copy_structure_as_column_failure_toasts`.

Not covered by an automated test (look at them by eye, or at Build 3): the toast durations (5000, 3000, 2000 ms; `Toast` keeps them private), the completion reload after an editor dialog save, the tree refresh of a live row after a sidebar dialog save (the test checks the metadata and DDL invalidation), the dialog layouts against Tauri, and every step below.

## Steps

### S1. View DDL

1. From a table row, a view row, the data header, the editor context menu (right-click a table name in a query) and `Shift+Mod+D` on a selected view: each opens "DDL - name" with the same text.
2. Turn quote omission on and off (`generateSqlQuoteIdentifiers`): the dialog follows. Copy DDL copies the shown text; Refresh reloads; Mod+F searches; drag the header; stop the container and press Retry after starting it again.

### S2. The cache

1. Open View DDL, close it, open it again: no database round trip (container log or a slow query). Turn "Refresh each time it opens" on: every open queries.
2. Quit GPUI, open Tauri on the same data dir: Tauri reads the snapshot GPUI wrote, and the reverse. After 24 h (or by editing `cachedAt`) the snapshot is ignored.

### S3. Invalidation

Alter a table from a query tab, then View DDL shows the new column (tree refresh path). Do it again with Refresh on the closed table row (context menu, then F5): View DDL shows the change. Refresh the schema row. Disconnect and reconnect.

### S4. Multi-select

Select two tables and a view, View DDL: one `DDL - a, b, v` tab.

### S5. Structure DDL tab

Open on DDL (default `Mod+Shift+D`), edit the script (dot, notice), Apply. Reset. Mix with a column edit: the conflict warning. Restart restores the edited script. Refresh on the DDL tab.

### S6. Source, query-tab mode

1. View Source on a PostgreSQL view, a MySQL procedure, a SQL Server function, a trigger and a sequence: a `Source - name` tab (read-only plain tab for the trigger and the sequence). Double-click a materialized view or procedure row: its source opens; a view row opens its data (both apps).
2. Edit the view and press Mod+S: a production connection asks, a read-only connection asks to unlock, Esc saves nothing. Close a dirty source tab: Save. Reopen a clean and a dirty tab.
3. In a query, right-click a view name: View Source and Edit View open a new tab each time; a table name offers neither.
4. Make the source fail (revoke the grant): the failure shows as a toast for about five seconds.

### S7. Source, dialog mode

1. Context menu > Change Open Mode: Settings opens on Navigation. Switch `routineSourceOpenMode` to dialog.
2. View Source, Edit View (starts in edit mode); save a PostgreSQL view that drops a column: the hint. A MySQL view edit starts formatted. Escape and an outside click close the dialog.
3. After a save, View DDL of the view shows the new text.
4. Edit a MySQL procedure, Save Source, and press Esc while it saves: the dialog closes, "Source saved" still shows, and the procedure exists with the new body (DROP and CREATE both ran).
5. With a structure tab in front: Mod+S in the Edit View dialog saves the view (the structure tab applies nothing); Mod+F in View DDL opens the dialog's search.

### S8. Export Structure and Copy Structure As

1. Export Structure on one table: "Structure - name", the portable DDL, Cancel, Copy Structure (toast), Save SQL (the save panel proposes `name.sql`; the file is written; "Exported"). Cancel the panel: nothing is written.
2. Select several tables and views (also from two connections) and Export Structure on one of them: "Structure - N objects", `structures.sql`, the DDLs joined by a blank line, each ending with `;`. Right-click a row outside the selection: that row alone.
3. Copy Structure As > TSV and Markdown, pasted into a text editor and into Excel: byte for byte like Tauri (a Table column with several tables, tabs and line breaks flattened, `|` escaped, `<br>`). On a GaussDB M connection the types show their MySQL names.
4. Stop the container and copy: "Copy failed: ...".

### S9. Oracle and Informix

No container. The Informix transaction path and the Oracle routine fallback are covered by the Task 4 tests only.
