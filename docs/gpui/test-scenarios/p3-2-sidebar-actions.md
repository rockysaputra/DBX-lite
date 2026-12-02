# Test scenarios: P3.2 sidebar object actions

Run these on the build made after P3.5 ("Build 3"). "Tauri" is the normal DBX Lite app; "GPUI" is `dbx-gpui` (or "DBX GPUI.app" from `scripts/gpui/bundle-macos.sh`). Do each step in both apps side by side, at the same window size, theme and sidebar width, using the default settings in both. Run each step on SQLite, and on PostgreSQL, MySQL and SQL Server containers where the step names them.

## Automated coverage

The `dbx-app` test ran during Task 8. The `dbx-gpui` tests were written during P3.2 and run at Build 3. The Task 7 tests (database and schema actions) are listed below.

`cargo test -p dbx-app --test sqlite_backup` covers the moved SQLite backup and restore:

| Test | Covers |
|---|---|
| `backup_copies_a_file_database` | the copy of a file database has the same rows |
| `backup_rejects_a_non_sqlite_connection` | gate order and error text |
| `memory_backup_without_an_open_pool_errors` | `:memory:` needs an open pool |
| `restore_replaces_the_contents` | restore replaces the data |
| `empty_path_is_rejected` | an empty source path (the connection's `host`) |

`cargo test -p dbx-gpui` covers the GPUI side, by file:
- `objects/sidebar.rs`: `drop_object_op_matches_vue_options`, `table_ops_need_a_table_with_a_database`, `delete_key_targets_match_vue`, `rename_key_targets_match_vue`, `dropped_tab_match_follows_schema_candidates`, `refresh_target_requires_catalog_match`, `timeout_secs_follows_inheritance`, `tree_guarded_sql_uses_origin_source`, `default_backup_name_matches_vue`.
- `objects/handoff.rs`: `kinds_close_and_hand_off_as_vue`, `timeout_without_confirmed_cancel_hands_off`, `handed_off_cancel_confirmed_closes_and_frees_slot`, `late_cancel_success_after_pending_finalizes_once`, `danger_dialog_refused_while_running`, `non_timeout_failure_does_not_hand_off`, `success_frees_the_slot`, `close_on_confirm_kind_closes_before_the_guard`.
- `objects/rename.rs`: `preview_is_empty_for_unchanged_or_blank_names`, `postgres_function_rename_is_source_backed`, `mysql_view_rename_previews_core_sql`, `renamed_node_updates_label_object_name_and_table_name`, `rename_types_and_source_kinds_match_vue`.
- `objects/dialogs/rename.rs`: `confirm_disabled_until_name_changes`, `enter_confirms`, `error_renders_inline_and_keeps_dialog_open`.
- `objects/batch.rs`: the batch drop, truncate and empty runners (`keeps_sql_server_sequential_so_progress_and_partial_failure_stay_attributable`, `maps_indexed_batch_results_back_to_their_exact_targets`, `treats_a_successful_atomic_http_sqlite_batch_as_all_or_nothing`, `fails_closed_when_a_non_atomic_batch_omits_statement_indexes`, `refreshes_completed_targets_before_propagating_a_later_failure`, `does_not_refresh_when_the_first_target_fails`, `continues_after_a_table_fails_and_collects_each_result`, `uses_submitted_feedback_for_asynchronous_mutations`, `skipped_truncate_targets_are_not_counted`, `failed_statement_without_a_message_uses_the_fallback`, `progress_percent_rounds_like_math_round`) and the 11 foreign-key dependency sort cases from `tableDependencySort.spec.ts`.
- `widgets/danger_confirm.rs`, `widgets/progress_bar.rs`: `text_input_emits_text_changed`, `progress_shows_only_while_loading`, `no_text_input_without_a_request`, `progress_bar_indeterminate_has_no_width_percent`, `slide_follows_the_keyframes`.
- `objects/duplicate.rs`: `detects_generated_table_and_column_comment_statements`, `keeps_single_statement_structure_copies_on_the_query_path`, `oracle_preserves_metadata_while_assigning_non_conflicting_dependent_object_names`, `loads_oracle_metadata_through_the_list_apis_and_builds_a_script`, `oracle_plan_uses_p3_3_drafts_through_to_sql`, `keeps_representative_non_dameng_clones_on_the_generic_path`, `forwards_the_connection_identifier_quote`, `keeps_oracle_cloning_available_when_optional_table_comment_loading_fails`, `oracle_clone_names_follow_vue`, `oracle_builder_warnings_fail_the_plan`, `generic_copy_with_a_table_comment_runs_as_a_script`.
- `objects/dialogs/name_prompt.rs`: `name_prompt_confirm_disabled_when_blank`, `name_prompt_seeds_and_enter_confirms`.
- `objects/clipboard.rs`: the five `tableClipboard.spec.ts` ports (`returns_the_shared_source_context_for_tables_copied_together`, `rejects_a_clipboard_that_combines_different_source_contexts`, `distinguishes_a_cross_schema_target_from_the_source`, `shows_paste_for_a_transferable_clipboard_from_another_context`, `keeps_batch_feedback_bounded_to_the_first_paste_error`), `declined_guard_stops_paste_and_keeps_clipboard`, `structure_and_data_uses_plan_columns_and_normalized_name`, `data_only_loads_columns_and_errors_without_writable_columns`, `refresh_targets_are_deduplicated`, `writable_columns_per_dialect`, `default_mode_follows_whole_row_support`.
- `objects/dialogs/paste.rs`: `paste_dialog_seeds_rows_and_confirms`, `confirm_disabled_only_when_every_target_is_blank`, `data_modes_disabled_without_whole_row_support`.
- `sidebar/menus.rs`: `p3_2_single_entries_are_real`, `p5_entries_are_retagged`, `mongo_index_drop_stays_disabled`, `rename_entries_are_real`, `auto_increment_and_batch_entries_are_real`, `duplicate_structure_entry_is_real`, `child_drop_entries_are_real`, `drop_index_name_strips_paren_suffix`, `backup_entry_is_real_for_a_file_sqlite`, `restore_entry_needs_ssh`, and the Paste Table menu states (`table_menu_shows_paste_only_for_the_same_single_table`, `table_menu_shows_copy_and_paste_for_same_schema_clipboard`, `cross_context_paste_row_is_drawn_disabled`, `folder_paste_row_follows_can_paste_or_transfer`, `saved_sql_paste_entry_still_follows_saved_clipboard`).
- `sidebar/tables.rs`: `supports_data_transfer_reads_raw_row`.
- `sidebar/view/tests_menu.rs`: `delete_key_emits_drop_for_table`, `delete_key_on_event_does_nothing`, `f2_on_view_emits_rename`, `object_menu_entry_emits_object_action`, `copy_table_fills_clipboard_and_replaces_saved_sql_copy`, `set_table_clipboard_bumps_generation`, `paste_target_context_normalises_schema`, `copying_a_column_clears_the_table_clipboard`, `victoriametrics_copy_clears`, `mod_v_pastes_a_same_context_table_copy`.
- `workspace/object_actions/tests.rs`, the end-to-end action tests on a scripted tree and a fake runner:
  - single actions: `drop_table_closes_tabs_removes_node_and_toasts`, `drop_view_refreshes_parent_and_removes_pin`, `drop_object_refresh_failure_removes_node_and_toasts`, `drop_object_timeout_uses_table_operation_failed`, `truncate_refreshes_matching_data_tabs_only`, `vacuum_success_toasts_and_has_no_follow_up`, `declined_guard_runs_no_follow_up`, `sidebar_event_opens_the_confirm`;
  - rename: `rename_table_success_refreshes_and_replaces_pin`, `source_backed_rename_runs_each_statement_guarded`, `rename_failure_keeps_dialog_with_error`, `declined_guard_keeps_dialog_without_toast`;
  - batch: `sidebar_batch_drop_keeps_selection_order`, `batch_drop_tables_guards_once_with_joined_sql`, `batch_drop_closes_only_succeeded_targets`, `batch_drop_mixed_objects_refresh_failure_toasts`, `batch_truncate_counts_only_executed_targets`, `batch_empty_clickhouse_toasts_submitted`, `auto_increment_value_change_rebuilds_preview`, `batch_auto_increment_partial_fail_toast`;
  - duplicate: `duplicate_runs_plan_as_script_when_required_and_refreshes`, `duplicate_failure_toasts_table_operation_failed`, `victoriametrics_duplicate_does_nothing`, `duplicate_declined_guard_runs_nothing`;
  - paste: `clipboard_cleared_only_if_unchanged`, `cross_context_paste_runs_nothing`, `partial_failure_toast_has_count_and_first_error`, `cancelled_after_partial_toast_only_when_mutated`;
  - child drops: `drop_column_removes_node_and_toasts`, `child_drop_failure_toasts_table_operation_failed`, `declined_child_drop_keeps_row_without_toast`, `batch_index_drop_uses_index_titles`.
- `workspace/object_actions/sqlite_backup.rs`: `backup_cancelled_panel_does_nothing`, `backup_copies_the_file_and_toasts_success`, `restore_without_ssh_does_nothing`.
- Task 7, the database and schema actions:
  - `objects/db_admin.rs`: `adds_guidance_for_mysql_error_1044`, `recognizes_access_denied_without_the_code`, `leaves_unrelated_and_non_mysql_errors`, `does_not_append_the_hint_twice`, `reserved_aliases_move_to_the_next_suffix`, `keeps_checking_existing_aliases_after_a_reserved_collision`, `attached_names_follow_the_file_name`, `maintenance_database_avoids_the_target`, `namespace_creation_matrix`, `property_groups`, `parse_rename_preflight_accepts_t_and_true`, `result_column_value_reads_the_named_column`, `comment_sql_matches_vue`, `plan_sql_and_step_status`, `charset_selects_follow_the_frontend_gate`;
  - `objects/dialogs/create_database.rs`: `preview_needs_a_name_and_reports_the_selection`, `loaded_metadata_repicks_the_selection`, `hide_and_reshow_keep_the_name`, `preview_closes_by_phase`;
  - `objects/dialogs/properties.rs`: `loading_disables_the_buttons_and_says_saving`, `mod_enter_in_the_comment_confirms`, `charset_choice_moves_the_collation`;
  - `workspace/object_actions/tests.rs`: `drop_database_runs_without_database`, `rename_database_closes_pool_then_runs_on_maintenance_db`, `rename_database_not_owner_shows_inline_error`, `rename_database_prepared_transactions_stop_it`, `create_database_dialog_uses_charset_fallback_on_error`, `create_database_preview_back_returns_to_form`, `create_database_failure_appends_mysql_hint`, `connection_level_schema_runs_on_empty_database`, `schema_comment_load_failure_starts_empty`, `properties_preview_follows_charset_change`, `sqlite_attach_saves_attached_database_and_selects_row`;
  - `sidebar/menus.rs`: `database_entries_are_real`.

Live checks, run at Build 3 (temp files and throwaway containers only; they drop what they create):
- `cargo test -p dbx-gpui --test object_actions_sqlite` runs on a temp SQLite file (no `#[ignore]`). Each test asserts the result through `dbx_core::schema` (`list_tables_core`, `get_columns_core`) or a read-back query:
  - `sqlite_drop_truncate_empty_change_the_file`: drop, truncate and empty through `objects::ops`;
  - `sqlite_batch_drop_reports_indexed_outcomes_through_executor`: `run_batch_table_drop` over the real `Executor` (`SqlRunner::execute_multi`), with progress and indexed outcomes;
  - `sqlite_batch_drop_attributes_a_mid_batch_failure`: the failed statement is reported and nothing after it runs;
  - `sqlite_duplicate_plan_creates_the_copy`;
  - `sqlite_paste_structure_and_data_copies_rows`: `run_table_paste` over the real executor and metadata;
  - `sqlite_attach_then_query_attached_schema`: `ATTACH` on `""`, then a read on `""` and on `main`;
  - `sqlite_backup_restore_round_trip_via_workspace_actions`: the `dbx_app::sqlite_backup` calls the Backup and Restore actions make after their file panels (the panels need a window, so the GPUI actions themselves are covered by the `sqlite_backup.rs` unit tests above).
- `cargo test -p dbx-gpui --test object_actions_servers -- --ignored --test-threads=1` is `#[ignore]` and uses `DBX_GPUI_TEST_PG_URL`, `DBX_GPUI_TEST_MYSQL_URL` and `DBX_GPUI_TEST_MSSQL_URL` (a test skips when its variable is unset). The new cases create `dbx_p32_actions` (a schema on PostgreSQL, a database on MySQL and SQL Server) and drop it in `Drop`; they share one lock, so two never use the name together. The four Task 7 tests use their own `dbx_p32_*` names.
  - PostgreSQL: `pg_vacuum_full_analyze`, `pg_truncate_cascade`, `pg_rename_table_and_view`, `pg_source_backed_function_rename`, `pg_create_drop_schema` (with the schema comment), `pg_database_comment_write_and_read`, `pg_rename_database_closes_open_pool_first`, and the Task 7 `pg_rename_database_runs_on_the_maintenance_database` and `pg_database_and_schema_comments_round_trip`.
  - MySQL: `mysql_auto_increment_u64_max` (`"18446744073709551615"`), `mysql_charset_edit`, `mysql_duplicate_with_comments`, `mysql_paste_skips_generated_column`, and the Task 7 `mysql_create_database_with_charset_on_empty_database`.
  - SQL Server: `mssql_batch_drop_runs_sequentially_and_attributes_failure`, `mssql_drop_index_child`, `mssql_create_schema`, and the Task 7 `mssql_create_and_drop_database_on_empty_database`.
  - Not covered live: the orchestrator path itself. `rename_database()` needs a GPUI window, so `pg_rename_database_closes_open_pool_first` drives the same order through the executor seam: an open pool, the preflight, `close_database_connection`, then the rename script on the maintenance database. The order inside `rename_database()` is covered by the fake-runner test `rename_database_closes_pool_then_runs_on_maintenance_db`.

`node scripts/gpui/check-all.mjs` checks the icon inventory, i18n and the sidebar parity drift.

## Before you start

- **Databases.** A SQLite file and, from OrbStack on localhost, PostgreSQL, MySQL and SQL Server with a scratch database each (and ClickHouse for the batch empty in S7, if you have one). Create throwaway tables in each. Remove the containers when you are done.
- **A second session** for PostgreSQL: `psql` or another client you can use to hold a lock (S5) and keep a connection to a database (S11).
- **Safe connections.** Use scratch databases only. These steps drop, truncate and rename.
- **A production-marked connection** and a **read-only connection** (S4, S13).

## Deliberate differences from Tauri

These are not bugs. Note them and move on.
- **R15, a declined guard shows nothing.** When you decline the production confirm or the read-only unlock, Tauri still shows the success toast and runs the follow-ups for SQL it never sent. GPUI shows no success toast and runs no follow-up. The owner confirms this.
- **A routine rename stops at the first refused statement.** A source-backed rename runs several statements (CREATE with the new name, then DROP of the old one). If the guard refuses the first, Tauri runs the next one anyway, so the routine is lost. GPUI stops, shows nothing, and keeps the dialog open.
- **The sidebar batch dialog closes on Confirm.** The progress bar is therefore not visible from the sidebar, as in Tauri. It shows only in the Object Browser, which P3.6 adds.
- **Cross-connection Paste Table** opens the Data Transfer dialog prefilled (P3.9; see S9 of its scenario).
- **Connection copy and paste (Mod+C, Mod+V of connections)** is not built (R16).
- **Create Database** has no user-authorization section; **Create DuckDB file** is not in Lite.
- **Save and open panels** have no file-type filters, and the backup panel starts in Downloads.

## Steps

**S1. Drop a table, and the Delete key**
1. Open a table in a data tab. Right-click it in the sidebar → Drop Table.
2. Expected:
   - the confirm shows the SQL preview; Confirm closes it;
   - the data tab closes, the row leaves the tree and the success toast shows;
   - no list reload runs after a table drop.
3. Select another table and press Delete. The same confirm opens.
4. Select an event (MySQL) and press Delete. Nothing happens.
5. Production connection: the production prompt appears before the SQL runs (this is the P3.1 S8 production confirm, through its first entry point).

**S2. Drop a pinned view**
1. Pin a view, then right-click the pin or the view → Drop View.
2. Expected: the pin goes, the view's data tabs close, and the parent folder refreshes without it. A failed refresh removes the row and toasts the refresh failure. The old rows do not come back in GPUI (known gap).

**S3. Truncate with an open data tab**
1. Open the table's data tab. Right-click the table → Truncate.
2. Expected: the dialog shows the TRUNCATE; the data tab reloads and is empty afterwards.
3. PostgreSQL: the CASCADE checkbox toggles the preview text. Empty (SQLite or others) behaves the same through its own dialog.

**S4. Vacuum, and a production decline**
1. PostgreSQL: Vacuum with FULL and ANALYZE ticked. Expected: the details and the label follow the checkboxes; the preview matches.
2. On a production connection, Confirm and then decline the production prompt.
3. Expected: in Tauri the dialog behaves as before; in GPUI the vacuum dialog stays open (the SQL did not run) and no toast shows (R15).

**S5. The hand-off on a slow operation**
1. PostgreSQL. In a second session, `BEGIN; LOCK TABLE t IN ACCESS EXCLUSIVE MODE;` and keep it open. Set the connection timeout to 2 s.
2. Truncate `t` and Confirm.
3. Expected: after about 2 s the timed-out toast shows (8 seconds) and the dialog stays in the loading state. This is the P3.1 S8 hand-off, through its first entry point.
4. Open Truncate or Drop on another table. Expected: the "already running" toast, no second dialog.
5. Click Cancel Query on the dialog. Expected: it closes with the "cancelled" toast and the slot is free again. If the cancel cannot be confirmed in time you get the "cancel pending" toast first.
6. Release the lock in the second session.

**S6. Rename**
1. Rename a table with the menu, and another with F2. A view as well. Type a new name: the preview updates as you type; Rename is disabled while the name is blank or unchanged.
2. PostgreSQL function: rename it. Expected: the preview reads "Recreate FUNCTION from source, then drop the original object"; the function ends up with the new name and the old one is gone. SQL Server routines do not use this path.
3. Rename to a name that already exists. Expected: the error shows inline in the dialog and the dialog stays open.
4. Pins follow the rename (the pinned row gets the new name).
5. Escape inside the input cancels the dialog (check this: it depends on the input passing the key on).
6. Production connection, source-backed rename: decline the first statement's production prompt. Expected: GPUI stops and the dialog stays open, with no toast; the original function still exists (deliberate difference).

**S7. Batch drop, truncate, empty and AUTO_INCREMENT**
1. MySQL: select 3 tables and Drop Table. Expected: the title carries the count; one confirm with one statement per line. Confirm closes the dialog at once (as in Tauri). A success toast with the count shows.
2. SQL Server: a batch where one table fails (for example one referenced by a foreign key). Expected: the tables dropped before it are gone from the tree and their tabs closed; the failure toast names the error.
3. MySQL or ClickHouse: select 2 tables and Empty. Expected: ClickHouse toasts "submitted", others "emptied". A partial failure shows the partial toast.
4. MySQL: AUTO_INCREMENT on one table, then on a batch. The input starts at 1; `18446744073709551615` is accepted verbatim; `abc` empties the preview. The counts in the toasts match the tables that ran (R15).
5. Batch truncate stops at the first error; the data tabs of the finished tables reload first.

**S8. Duplicate Structure**
1. PostgreSQL, table with comments: Duplicate Structure. The input is seeded `<name>_copy`. Confirm.
2. Expected: the new table has the same columns, indexes and comments (the plan runs as a script when comments are generated). The folder lists it.
3. MySQL: the same.
4. Oracle if available: columns, indexes, foreign keys and triggers are copied with generated names of 30 characters or fewer.
5. Duplicate on VictoriaMetrics does nothing.

**S9. Copy Table and Paste Table**
1. Right-click a table → Copy Table; right-click it again. Expected: the menu shows Paste Table (paste only for the same single table; Copy and Paste for a copy from the same schema).
2. Paste. The dialog lists each source with an input seeded `<name>_copy` and three modes: Structure and Data, Structure only, Data only. Data modes are disabled on databases without whole-row copy.
3. Confirm Structure and Data. Expected: the new table has the rows; a success toast with the count shows; the clipboard is cleared if it did not change in the meantime.
4. A failed table: the partial toast shows the counts and the first error, and the clipboard stays.
5. Production connection, decline mid-paste: the toast says it was cancelled after a partial paste, only when a table was already created.
6. Cross-connection: copy a table on a SQLite connection, then right-click a table on a writable MySQL connection (two transfer-capable types). Expected: Paste Table and Mod+V open the Data Transfer dialog prefilled with the copied tables (P3.9 S9). If either type has no transfer support or the target is read-only (and not unlocked), only Copy Table shows.
7. Mod+C copies the selected table and Mod+V pastes the same-schema copy. Copying a column or a folder empties the clipboard. Copy Name does not touch it.

**S10. Child drops**
1. Drop a column, an index, a foreign key and a trigger (SQLite lists the column drop too). Expected: the row leaves the tree; the toast names the child.
2. Select 2 indexes and Drop. Expected: index titles and the batch label "Drop indexes"; one confirm; both run.
3. Delete on a Mongo index does nothing (P5).

**S11. Database and schema actions**
1. MySQL: Create Database with a charset. PostgreSQL: Create Database. Use Back from the preview, then Apply. Expected: the database appears in the tree.
2. Edit Database Properties; Apply. Expected: the new charset or comment is saved.
3. PostgreSQL: rename a database while a second session is connected to it. Expected: the preflight tells you to disconnect; after disconnecting, the rename succeeds.
4. Drop a database (confirm). Create and drop a schema (a name prompt for the create). Edit a schema comment.
5. SQLite: Attach SQLite adds the attached file as a database.
6. Delete on a database and on a schema reaches the same actions as their menus; F2 on a database opens Rename Database. F2 on a schema does nothing (there is no schema rename, in Tauri either).

**S12. SQLite backup and restore**
1. SQLite file connection: Backup. A save panel opens (Downloads); pick a path. Expected: the in-progress toast, then success; the copy has the same rows.
2. `:memory:` connection: open the connection first, then Backup (the row shows only while connected). The no-open-pool error is backend-only and unreachable from the UI; it is covered by `memory_backup_without_an_open_pool_errors`.
3. Restore, over SSH, only if an SSH container is available: pick a file and confirm. Otherwise this is a Tauri-only note: in GPUI the Restore row only shows with an SSH layer.

**S13. Read-only and Escape**
1. Read-only connection: every write action (drop, truncate, rename, duplicate, paste, create, backup) asks to unlock first.
2. Press Escape on the unlock prompt. Expected: nothing runs; Tauri still shows a success toast for the declined SQL, GPUI shows nothing (R15).
3. Production connection: the same with the production prompt; Escape closes drop, truncate and empty, and keeps the vacuum dialog open (P3.1 S8).
