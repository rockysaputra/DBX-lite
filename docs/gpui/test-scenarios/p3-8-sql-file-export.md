# Test scenarios: P3.8 SQL file execution, SQL Library files and database export

Run these on the build made after P3.8 ("Build 4"). "Tauri" is the normal DBX Lite app; "GPUI" is `dbx-gpui` (or "DBX GPUI.app" from `scripts/gpui/bundle-macos.sh`). Do each step in both apps side by side, at the same window size, theme and sidebar width, on SQLite and on the PostgreSQL and MySQL containers (start them in OrbStack on localhost and remove them after). The Object Browser entries are not built (owner scope cut), so no step uses them.

## Automated coverage

The tests were written during P3.8 and run at Build 4 (`cargo test -p dbx-gpui`; the two `dbx-app` tests also run alone with `cargo test -p dbx-app --test database_export`). By file:
- `sql_file_dialog/model.rs` (Task 1, 38 tests, plus 2 from the end review):
  - SPL ports: `labels_unique_names_by_file_name`, `empty_and_single_inputs`, `tooltip_is_the_real_path`, `disambiguates_same_names_by_shortest_unique_parent`, `walks_up_until_paths_diverge`, `normalizes_windows_backslashes`, `two_level_paths_are_unique_at_depth_two`;
  - previews: `line_count_splits_crlf_cr_and_lf`, `truncation_compares_bytes_with_utf16_length`, `format_preview_bytes_matches_vue`, `format_elapsed_matches_vue`, `production_review_text_is_first_20000_utf16_units`, `task_label_counts_extra_files`, `file_path_display_joins_with_semicolon`;
  - target and restore: `initial_connection_prefers_valid_prefill`, `choose_database_order`, `excluded_types_are_not_listed`, `has_sql_file_connections_uses_raw_sql_file`, `database_required_unless_connection_level_bootstrap`, `context_established_by_an_earlier_file_carries_over`, `restore_only_for_single_file_and_bootstrap_types`, `scan_error_blocks_start`, `scan_sends_checked_identities_in_scan_order`, `select_visible_keeps_selections_outside_search`, `stale_scan_result_is_ignored`, `can_start_requires_previews_connection_and_idle_loaders`, `can_start_blocked_by_restore_without_selection`;
  - run state: `apply_progress_ignores_other_execution_ids`, `statement_failed_expands_details`, `unlisted_error_hides_listed_failure_text`, `execute_request_omits_selected_tables_without_restore`, `multi_file_events_fill_per_file_rows`, `progress_percent_rules`, `cancel_before_start_is_deferred`, `cancel_while_cancelling_is_ignored`, `cancel_rejected_restores_running`, `fail_after_cancel_reports_cancelled`, `status_label_keys`, `reset_returns_to_idle`;
  - end review: `cancel_after_terminal_event_is_ignored`, `refused_cancel_is_kept_once_before_the_first_event`.
- `sql_file_dialog/view_tests.rs` (Task 2, 16 tests, plus 5 from the end review), over `FakeSqlFileBackend`:
  - `unassociated_prefill_file_selects_no_connection`, `retry_connect_failure_hides_previous_file_summary`, `cancel_during_connect_never_executes`;
  - `continue_on_error_lists_every_failure_in_order`, `stop_on_error_shows_the_failure_once`, `retry_failure_clears_stale_failure_details`;
  - `restore_scan_failure_blocks_until_full_restore`, `restore_scan_sends_checked_tables`, `stale_scan_ignored_after_switch_to_all`;
  - guards: `read_only_refused_unlock_never_executes` (the unlock shows no SQL), `production_prompt_reviews_joined_previews`, `production_esc_leaves_dialog_idle`;
  - background and cancel: `close_while_running_keeps_run_and_tracker_task`, `reopen_while_running_keeps_progress_and_ignores_prefill`, `success_refreshes_database_node_once`, `cancel_not_accepted_toasts_and_keeps_running`;
  - end review: `cancel_after_terminal_error_is_ignored`, `run_without_terminal_event_finishes_tracker_row`, `popover_cancel_during_connect_never_executes`, `cancel_before_registration_is_resent_on_started`, `failure_details_survive_tracker_clear`.
- `sql_file_dialog/backend.rs` (end review): `backend_errors_are_scrubbed` (a connect error, an `execute` error and a statement event carry no password).
- `query/guarded.rs`: `sql_file_unlock_shows_no_sql_but_production_review_does`.
- `workspace/tests.rs` `mod sql_file`: `more_menu_sql_file_disabled_without_sql_connections`, `more_menu_sql_file_opens_dialog`, `toolbar_open_reuses_last_prefill_without_file`, `sidebar_run_sql_file_prefills_connection_and_database`.
- `tests/sql_files.rs` (Task 2, plus 2 from the end review): `too_large_sql_file_opens_executor_with_toast` (panel and Open SQL, the second toast now proven by clearing the first), `too_large_non_sql_file_still_toasts_open_failed`, `sql_files_panel_execute_prefills_file_and_remembered_target`, `escape_then_reopen_opens_dialog`, `open_dialog_follows_saved_connections`.
- `widgets/connection_select.rs`: `group_label_joins_path_or_ungrouped`, `group_label_falls_back_to_default`, `rows_carry_the_dialogs_gap`. `sidebar/template_data.rs`: `namespace_options_lists_root_schemas_or_databases`.
- `saved_sql/library_io.rs` (Tasks 3 and 4):
  - export: `saved_sql_file_name_spec_cases`, `export_file_name_sanitizes`, `segment_sanitizer_replaces_controls_and_falls_back`, `library_plan_roots_folders_and_unfiled`, `unfiled_dir_only_with_unfiled_files`, `folder_plan_nests_children_and_adds_extension`, `writer_creates_tree_in_temp_dir`, `cancelled_save_panel_writes_nothing_and_shows_no_toast`, `save_panel_writes_the_sql_and_toasts`, `library_export_writes_the_chosen_directory`;
  - import and sync entries: `collects_nested_files_with_folder_names`, `import_target_inherits_root_source`, `import_target_keeps_unassociated_at_root`, `import_target_inherits_matching_database`, `import_target_drops_database_from_other_connection`, `import_target_uses_folder_for_unassociated`, `sync_entries_follow_order_and_folder_paths`, `sync_entries_reject_unloaded_sql`, `import_creates_missing_folders_once_and_dedupes_names`, `import_none_toasts_import_none`, `import_too_large_file_toasts_import_failed`, `import_into_folder_pins_folder_connection`.
- `saved_sql/sync.rs` (Task 4, plus 2 from the end review): `queue_runs_one_sync_and_coalesces_requests`, `waiters_wake_only_when_the_queue_goes_idle`, `no_sync_without_directory`, `syncs_are_serialized_and_last_state_wins`, `every_persisting_mutation_requests_sync`, `sync_failure_does_not_fail_mutation`, `usage_and_content_loads_do_not_sync`, `unloaded_sql_is_loaded_before_sync`, `sync_writes_the_directory_with_the_real_writer`, `store_load_reads_sync_dir`, `choose_sync_dir_saves_setting_syncs_and_toasts_saved`, `choose_sync_dir_toasts_saved_even_when_the_sync_fails`, `disable_sync_dir_clears_setting_and_hides_row`, `choose_sync_dir_toasts_failed_when_sql_load_fails`, `sync_stage_labels_are_fixed_words`.
- `workspace/saved_sql_tests.rs`: `export_rows_enabled_in_panel_menus_and_header`, `import_rows_and_header_button_enabled`, `header_import_saves_the_files_of_the_chosen_directory`, `header_controls_and_import_export`. `panels/sql_library/tree.rs`: the menu test for every row. `sidebar/view/tests_menu.rs`: `queries_file_export_row_enabled`, `run_sql_file_rows_enabled`.
- `database_export/model.rs` (Task 5, 33 tests):
  - `hides_xugu_synthetic_scopes`, `keeps_scopes_for_other_types`, `xugu_plan_excludes_synthetic_scopes`;
  - plan: `single_database_schema_aware_types_export_each_selection_as_schema`, `postgres_plans_one_item_per_database`, `schema_aware_multi_schema_items_use_db_dot_schema_stems`, `blank_schemas_fall_back_to_database`, `firebird_single_database_keeps_real_database`;
  - selection and gates: `selection_valid_rules`, `selected_payload_empty_when_all_selected`, `toggle_keeps_table_order`, `select_and_clear_act_on_filtered_only`, `mysql_family_gates_create_database_and_auto_increment`, `postgres_all_schemas_needs_schemas_not_tables`, `can_export_requires_content_and_valid_selection`, `all_databases_requires_selected_databases`;
  - transitions: `opened_with_prefill_loads_databases_then_schemas_then_tables`, `prefilled_tables_select_only_known_names`, `connection_change_resets_lists_not_options`, `single_db_schema_drives_database`, `table_load_error_blocks_export`, `database_list_failure_keeps_the_open_flow`;
  - requests, files and progress: `request_sends_raw_option_values`, `postgres_all_schemas_request_has_empty_schema_and_no_tables`, `split_mb_is_normalized` (an empty or invalid size reads as 1), `file_name_sanitizer_collapses_runs`, `join_path_keeps_backslash_dirs`, `progress_percent_single_and_batch`, `status_text_while_preparing_and_exporting`, `batch_rows_accumulate_deltas_per_item`, `completion_toast_keys`, `view_begin_and_timing`, `query_timeout_hint_matches_vue_rules`.
- `database_export/dialog.rs` (Task 6, plus 3 from the end review): `opens_with_prefill_and_selects_prefilled_table`, `all_databases_prefill_selects_every_database`, `export_button_label_follows_mode`, `cancelled_save_panel_starts_nothing`, `single_export_records_destination_and_registers_task`, `done_with_lenient_errors_toasts_warning_and_shows_timeout_button`, `error_terminal_shows_error_and_marks_task_error`, `snapshot_used_only_for_mysql_postgres_with_data`, `elapsed_ticks_only_while_open_and_exporting`, `closing_dialog_keeps_export_running_to_done`, `snapshot_ends_after_error_and_cancel`, `reopen_after_background_close_is_a_fresh_form`, `sidebar_export_database_event_opens_dialog`, `sidebar_export_table_data_event_starts_flow`.
- `database_export/run.rs` (Task 6, plus 4 from the end review): `all_databases_runs_items_sequentially_with_item_ids`, `batch_task_shows_display_name_and_accumulated_rows`, `all_databases_done_toasts_count_and_error_count`, `plan_failure_marks_batch_error`, `all_databases_cancel_stops_loop_and_cancels_active_item`, `popover_cancel_of_batch_task_cancels_active_item`, `cancel_racing_an_item_done_ends_the_row_cancelled`, `popover_cancel_between_items_cancels_next_item`, `batch_row_is_never_terminal_before_the_last_item`, `cancel_after_last_item_done_keeps_batch_done`, `error_event_text_is_not_shown_before_scrub`.
- `crates/dbx-app/tests/database_export.rs` (Task 6, run): `until_terminal_returns_done_for_sqlite`, `until_terminal_maps_error_event_to_err`.
- `sidebar/export_targets.rs` (Task 7):
  - `prepares_database_and_table_export_prefills`, `structure_targets_follow_tree_order_and_require_active`, `same_schema_targets_drop_other_schemas`, `data_export_targets_are_tables_only`, `data_export_targets_stay_in_active_execution_context`, `target_freezes_the_settings_and_node`;
  - `same_table_names_get_schema_qualified_file_names`, `unique_names_stay_unqualified`, `remaining_collisions_get_numeric_suffixes`, `file_path_join_follows_the_directory_separator`, `format_names_and_extensions`;
  - `sql_insert_export_sets_skip_count_and_default_insert_mode`, `xlsx_request_carries_columns_keys_and_header_overrides`, `header_comments_ignore_blank_text`, `page_loop_stops_on_short_page`, `page_loop_propagates_a_page_error`, `victoriametrics_fetches_one_page`.
- `sidebar/menus.rs` (Task 7): `batch_label_count_follows_data_targets` (R11, now matching the two Export Data keys exactly), `export_rows_enabled`, `mongo_collection_export_rows_stay_disabled`, `victoriametrics_export_has_no_sql_insert`. `sidebar/view/tests_menu.rs`: `export_database_prefills_selected_tables_of_same_schema`, `export_all_databases_from_connection_menu`, `export_only_active_context_tables`.
- `workspace/sidebar_export.rs` (Task 7, over a fake `TableExportBackend`, plus 1 from the end review):
  - `single_table_keeps_single_flow`, `exports_every_selected_table_in_order` (the summary toast only), `cancelled_directory_panel_exports_nothing`, `cancelled_save_panel_exports_nothing`, `table_export_registers_tracker_task_per_table`, `multi_table_counts_done_and_cancelled_not_error`;
  - `failed_export_toasts_the_message_and_marks_the_row`, `export_error_is_scrubbed_before_toast_and_row`, `export_without_terminal_event_fails_the_row`;
  - `json_export_translates_execute_errors`, `json_export_fetches_then_asks_then_writes`, `json_export_stops_at_a_short_page`, `json_batch_shows_one_summary_toast`;
  - `xlsx_asks_options_before_save_panel`, `cancelled_xlsx_question_exports_nothing`, `xlsx_header_falls_back_without_metadata`, `xlsx_header_overrides_reach_request`, `xlsx_passes_frozen_target_values`, `xlsx_batch_asks_once_then_the_directory`;
  - `victoriametrics_csv_fetches_one_page_and_marks_task_done`, `victoriametrics_xlsx_writes_locally`, `no_targets_run_nothing`.

Not covered by an automated test (look at them by eye on Build 4):
- The real `AppTableExportBackend` (S11 and S12): the native open and save panels, the XLSX header dialog on the prompt layer, and the runtime calls. Only the fake-backed flow is tested.
- The real database export and SQL file backends against PostgreSQL and MySQL (the fakes cover the dialog and the runs; `dbx-app` covers SQLite).
- The real `execute` error scrubbing on a live connection (the unit test covers the helper and the connect error).
- The 8 px gap and menu alignment of the Export Database connection select.
- Native panel behaviour: no `sql` / `gz` / `zip` filter, no title (listed in `parity-gaps.md`).

## Steps

### S1. Execute SQL File, two files of the same name

More menu > Execute SQL File with `a/x.sql` and `b/x.sql` (two files named `x.sql` in two folders). The labels read `a/x.sql` and `b/x.sql`; the run shows per-file results and a total row.

### S2. Restore selected tables

A `.sql.gz` MySQL dump, "Restore selected tables", search, select two tables: only those are restored. Clear the selection: Execute is disabled. A dump that cannot be scanned blocks Execute until the scope is back to everything.

### S3. Continue on error

Three bad statements with "Continue on error": the failure list is in order, the details expand, Copy works from the popover. With stop on error, the failing statement shows once. Clear finished in the popover while the dialog is open: the failure list stays.

### S4. Read-only and production connections

1. A read-only connection: refuse the unlock (Esc): nothing runs and no task is added; allow it: the run starts. The unlock prompt shows no SQL.
2. A production connection: the review shows the file text (the joined previews).

### S5. Background and cancel

1. Run in background, then cancel from the popover: the task ends Cancelled. Reopen the dialog while it runs: the progress shows.
2. Press Cancel (dialog and popover) while the run connects, before the first progress: the run stops and executes nothing.
3. Press Cancel right after a statement failed with stop on error: nothing flips to Cancelled.

### S6. Entry points

The sidebar "Run SQL File" on a database and the SQL Files panel "Execute SQL file" prefill the connection (and the file). An 80 MB `.sql` file opened from the panel, and again from Open SQL, opens the executor with the large-file toast each time and no tab. Press Esc on the dialog and open it again from the toolbar: it opens.

### S7. SQL Library export and import

Export File, Export Folder and Export Library (compare the two trees). Import Local Folder with nested folders and a name clash; Import Into Folder on a connection folder. Import the same folder twice.

### S8. Sync directory

1. Set Sync Directory. Create, rename, move and delete files: `dbx-sql-library/` follows each change. Edit a synced file outside DBX: the next sync refuses it (a logged conflict, no toast, as Tauri). Disable Sync Directory.
2. Library rows that were loaded without their SQL (restart first): Set Sync Directory writes every file's text. Make the library unreadable (a broken storage file in a copy of the data dir): the Set toast reads "Failed to set sync directory: ..." with the cause, not "saved".
3. Run the app from a terminal while a sync fails: the log line names `kind=load|snapshot|write` and `entries=N`, and never a file or folder name.

### S9. Export Database

On PostgreSQL with "all schemas", and with 2 of 10 tables; on MySQL with create database, DROP and omit AUTO_INCREMENT; split ZIP at 1 MB. Empty the split size field and leave it: it reads 1. The connection select shows 8 px between the icon and the name in both the trigger and the rows. Check that a failing export (a read-only target directory) shows the error once, after the snapshot closes.

### S10. Export All Databases

On MySQL with three databases into a directory: cancel during the second from the dialog, then from the popover. Run again with Run in background and cancel from the popover in the gap between two databases: the row stays Running until the end and the cancel stops the next one. A full run ends Done with the completion toast and the elapsed time of the whole run.

### S11. Sidebar Export Data

CSV, JSON, SQL INSERT and XLSX (with column comments) on one table, then on three selected tables, including two `users` tables in two schemas. The save panel opens for one table, the directory panel for several; the summary toast shows once. Cancel the panels: nothing starts.

### S12. The real table-export backend (T7 concern)

1. One table to XLSX: the header dialog opens on the prompt layer (with and without a column comment), Cancel exports nothing, Confirm opens the save panel and writes the file. Open the file: headers and filter follow the dialog.
2. The native open panel (directory) and save panel appear with the right title text and suggested file name (`<table>.<ext>`).
3. Break the connection mid-export (stop the container): the row ends Error and the toast shows the message with no password. Do the same on a connection whose password is in the error text (a wrong password on a URL connection): the toast, the row and the popover show `***`.
4. Cancel a running export from the popover: the row ends Cancelled.
