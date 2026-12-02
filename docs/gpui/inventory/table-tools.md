# Table tools inventory

Area: `components/structure`, `components/objects`, `components/generate`, `components/import`, `components/export`, `components/transfer`, `components/diff`, `components/diagram`, `components/lineage`, `components/admin`, `components/backup`, `components/codeSnapshot`, `components/dolt`.

Format: see `README.md`. Paths are relative to `apps/desktop/src/`. Labels are English locale strings (`i18n/locales/en.ts`). "Backend calls" are Tauri command names resolved from the `lib/backend/tauri.ts` wrapper (the wrapper name is not repeated); a component that only reaches the backend through a helper names the helper.

Cross-cutting facts that several entries refer to:

- **Where each area is reached.** `structure`, `objects` (ObjectBrowser, DatabaseBrowser), `admin` (all nine panels) and `dolt` are tab content routed by `components/layout/ContentArea.vue` (tab modes `structure`, `objects`, `databases`, `users`, `processlist`, `mysql-dashboard`, `postgres-dashboard`, `xugu-dashboard`, `sqlserver-trace`, `dameng-users`, `dameng-roles`, `dameng-jobs`, `dolt-version-control`). `generate`, `import`, `export/DatabaseExportDialog`, `transfer`, `diff`, `diagram`, `lineage` are modal dialogs hosted by `components/layout/AppDialogs.vue`. The object dialogs (`DdlViewDialog`, `ObjectSourceDialog`, `ElasticsearchIndexMetadataDialog`, `ProcedureExecutionDialog`) are mounted through `components/sidebar/sidebarAsyncDialogs.ts` or `App.vue`. `backup/ScheduledDatabaseBackupSettings.vue` lives inside the editor settings dialog. `codeSnapshot` is opened from `QueryEditor.vue` and `AiAssistant.vue`.
- **Background tasks.** Database export, table export, data transfer, SQL file execution, multi-database execution, schema diff and data compare all register in `composables/useExportTracker.ts` (singleton task list shown by `ExportProgressPopover.vue`). Cancel routes by task kind: `database-export` -> `cancel_database_export`, `sql-file` -> `cancel_sql_file_execution`, `data-transfer` -> `cancel_transfer`, otherwise `cancel_table_export`. Progress events: `database-export-progress`, `table-export-progress`, `query-result-export-progress`, `transfer-progress`, `table-import-progress`, `query-batch-progress`.
- **Production safety.** Writes from dialogs in this area go through `executeWithProductionSqlGuard` (`lib/database/productionExecutionGuard.ts`) with a `production.source*` label, and read-only connections are checked by `ensureReadOnlyWriteAccess` (`lib/database/readOnlyWriteAccess.ts`). A GPUI rewrite must keep both gates on every DDL/DML path listed here.
- **Tab UI state.** The admin panels and dolt view restore scroll/sort/filter state through `useTabUiState` (`lib/tabs/tabUiState.ts`, 64 KiB per tab, debounced 100 ms). That state is persisted with the open tabs, not in browser storage keys.
- **Dialog files via the Tauri dialog/fs plugins.** Several dialogs call `@tauri-apps/plugin-dialog` (`open`/`save`) and `@tauri-apps/plugin-fs` (`readTextFile`/`writeTextFile`/`writeFile`) directly instead of a Tauri command; entries say "file dialog" for these.

---

## components/structure

### components/structure/TableStructureEditor.vue
- Purpose: Full table designer used for both editing an existing table and creating a new one (tabs Columns, Indexes, Foreign Keys, Constraints, Triggers, DDL) with a live SQL preview and a single "Apply Changes" save.
- User actions: Switch tab (Columns / Indexes / Foreign Keys / Constraints / Triggers / DDL, availability from `getTableMetadataCapabilities`). Refresh Structure. Edit table name (create mode), table comment (placeholder "Enter table comment...", disabled with "Table comments are not supported by this database"), MySQL storage engine (searchable list loaded from `MYSQL_STORAGE_ENGINES_SQL`), table collation, PostgreSQL table owner (role search/enter; roles from `postgresListRolesSql`). Density menu (Compact / Standard / Comfortable, written to `EditorSettings.structureEditorDensity`). Columns tab: Search column/comment, "Go to next matching column", Add Column, "Copy Fields from Another Table" (dialog: Source table search with paging, Select fields with Select all / Clear selection / Search fields or types, "Already exists" flag, "Copy N field(s)"), "Insert Preset Fields" (templates from `lib/table/tableColumnTemplates.ts`), "Configure Preset Fields" (emits `openSettings`), drag handle "Drag to reorder column" (reorder; physical vs local-only order, notice "Column order is saved locally and does not change the database table structure."), multi-select rows, per-column fields Column name, Type (combobox "Select or type..."), Length (+ Length unit for character types), Nullable, Primary Key, Default (with "Default value presets", Yes/No for boolean-like), Comment (Edit comment popover), Charset, Collation, Extended (Auto Increment with "Edit next auto-increment value" for MySQL, "Auto Update Time" ON UPDATE CURRENT_TIMESTAMP, SQL Server Identity Seed/Increment, enum values list "Add value"/"Remove enum value", geometry type + SRID, Manticore column properties), Drop / Remove / Restore column. Indexes tab: Search index, Add Index, Index name, Columns (multi-select), Unique, Type, Included columns, Filter (partial index), Concurrent (PostgreSQL `CREATE INDEX CONCURRENTLY`, disabled with tooltips for existing indexes, partitioned parents, unverifiable partition status), drop/restore. Foreign Keys tab: Add Foreign Key with Foreign key name, Ref schema / Ref table / Ref column, On delete, On update. Constraints tab: read-only list with Disabled / Not validated badges. Triggers tab: Add Trigger with Trigger name and Trigger statement, Enabled/Disabled. DDL tab: CodeMirror DDL view with Copy DDL, "Restore database DDL", and editable DDL mode (runs as a script exactly as written; conflicts with structure-tab edits are blocked: "The DDL script and the structure tabs were both edited. Apply or discard one of them before saving."). SQL Preview bar: Ready / No changes, Expand/Collapse SQL Preview, Copy SQL. Apply Changes.
- Shortcuts: Fixed (window `keydown`, registered while mounted, not in `shortcutRegistry.ts`): `Mod+S` Apply Changes; `Mod+F` focus the active tab search box (inside the DDL editor it opens the CodeMirror search panel via `Mod-f`); `Mod+N` add item for the active tab (column / index / foreign key / trigger); in a focused column row `Shift+Enter` add column after it, `Mod+D` duplicate column, `Mod+Delete` (or `Cmd+Backspace` on macOS when the focused input is empty) drop/remove the column. Density menu: `ArrowUp` / `ArrowDown` move, `Enter` / `Space` toggle, `Escape` close.
- Context menu: Column row: `Copy Column` (or `Copy selected fields (N)` when several are selected), `Drop` (existing column) / `Remove` (new column) (or `Drop selected fields (N)`), destructive. A column marked for drop shows only `Restore`. macOS Ctrl+click is filtered via `isSyntheticContextMenuClick`.
- Backend calls: `get_columns`, `list_data_types`, `build_create_table_sql`, `build_table_structure_change_sql`, `build_table_owner_change_sql`, `preview_sqlite_table_structure_change`, `apply_sqlite_table_structure_change`, `get_table_comment`, `get_mysql_table_auto_increment`, `get_table_owner`, `get_table_partition_status`, `list_tables`, `list_indexes`, `list_foreign_keys`, `list_constraints`, `list_triggers`, `list_invalid_indexes`, `execute_query` (SHOW CHARACTER SET / SHOW COLLATION / storage engines / roles / table collation), `execute_batch` (applies the generated statement list, with a longer timeout for concurrent index builds via `queryTimeoutSecsForConcurrentIndex`). Metadata is cached through `lib/metadata/objectMetadataCache.ts`, `objectDdlCache.ts` (`load_schema_cache`, `save_schema_cache`, `delete_schema_cache_prefix`) and invalidated after save.
- Persisted keys: `dbx-structure-editor-column-widths`, `dbx-structure-editor-index-column-widths`, `dbx-structure-editor-sql-preview-collapsed`, `dbx-data-grid-table-column-order:` (local column order shared with the data grid; change broadcast through `notifyTableDataGridColumnOrderChanged`). `EditorSettings.structureEditorDensity` (default `compact`).
- Notes: 5,436 lines, summarized by section (UI labels for all column types and the per-dialect widgets were read, but individual MySQL/PostgreSQL/SQLite/SQL Server/Oracle/Manticore type help texts in `lib/table/*DataTypeHelp.ts` are not enumerated). Props: `connectionId`, `database`, `catalog?`, `schema?`, `tableName`, `initialTab?`, `initialTabRequestId?`, `initialTarget?`, `draft?`; emits `update:draft` (unsaved draft survives tab switches), `saved(commentChanged)`, `close`, `openSettings(initialTab?, initialSection?)`. Capability gates come from `getTableStructureCapabilities` (renameColumn, alterType, alterNullability, alterDefault, alterPrimaryKey, addPrimaryKey, dropColumn, comment); SQLite rebuilds the table in one transaction after keeping an inert data snapshot ("SQLite retains an inert data snapshot as a backup..."). Save is blocked when an INVALID same-name index (left by a cancelled concurrent build) exists. The SQL preview is regenerated by the Rust command whenever the draft changes.

---

## components/objects

### components/objects/ObjectBrowser.vue
- Purpose: Object list tab for one database/schema (tables, views, materialized views, procedures, functions, triggers, events, sequences, packages, types, collections, time series) with list/grid layouts, search, sort, multi-select batch actions and an inline table-info drawer.
- User actions: Schema picker (searchable, "Search schemas..."); Search box ("Search tables, views, functions, sequences, or procedures..." or "Search collections..." for MongoDB) with Clear; Sort by (Name, Type, Size, Created, Updated, Comment; Ascending/Descending); List view / Grid view toggle; Refresh; "Toggle multi-select" checkbox mode; row activation follows `EditorSettings.sidebarActivation` (`resolveRowClickAction`): single click on a table opens the table-info drawer, double click opens the data tab (views open data, routines/packages open source, events open the editor); `Shift+click` selects a range of tables, `Mod+click` toggles one table; object-type filter chips (`objectFilters`, per database type) beside the search box; resizable list columns (drag the handle, double-click a handle to reset the Estimated rows / Total size width); table-info drawer with tabs Columns, Indexes, Foreign Keys, Constraints, Triggers and DDL (Copy DDL, Word wrap, search "Search...", Refresh Structure); MySQL event editor and PostgreSQL custom type detail panel inline; selected-tables bar: "N tables selected", Export selected, Copy, Paste, Truncate selected, "Empty selected (N)", Drop selected, Clear selection; row statistics tooltip "Estimated from database statistics; no COUNT(*) is executed." and partition count; confirm dialogs: Drop Table (PostgreSQL "Use CASCADE" option), Truncate Table (PostgreSQL "Use CASCADE"), Empty Table, batch Drop/Truncate/Empty, Rename Object (name prompt), Clone as New Table (new table name), Run VACUUM (PostgreSQL: VACUUM, "Run VACUUM FULL" high-risk with exclusive lock warning, ANALYZE hint), Paste Tables dialog (per-table target name, structure only vs with data, partial-failure/cancel messages, FK-dependency ordering). Toasts such as "Table cloned as ...", "Dropped N tables".
- Shortcuts: `Mod+C` (copy selected tables to the connection-store tree clipboard when tables are selected) and `Mod+V` (open Paste Table dialog), both only when the browser root has focus and the event target allows app clipboard shortcuts (`eventTargetAllowsAppClipboardShortcut`); `Mod+A` in the table-info search/DDL area; `Enter` confirms Rename and Clone dialogs; `Escape` clears table-info search. No `shortcutRegistry` ids.
- Context menu: Table: `View Data`, `View DDL`, `Edit Structure` (if structure editor supported), `Rename` (if supported), `New Query`, `Add to AI` / `Add to AI (N tables)` (AI-capable DBs), `View Diagram` (`diagram.open`, if diagram supported), `Import Data` (if import supported), `Compare Data`, `Export Data` > `CSV` / `JSON` / `SQL INSERT` / `XLSX`, `Export Database`, `Export Structure`, `Copy Table` / `Paste Table`, `Clone as New Table`, `More` > `Run VACUUM` (PostgreSQL family), `Truncate Table`, `Empty Table`, `Drop Table` (the last three become batch variants with a count when the row is part of a multi-selection), `Copy Name`. VictoriaMetrics table: `View Data`, `New Query`, `Add to AI`, `Export Data` > `CSV` / `JSON` / `XLSX` (no SQL INSERT), `Copy Name`. View / Materialized View: `View Data`, `Edit View`, `View Source`, `View DDL`, `Rename`, `New Query`, `View Diagram`, `Export Database`, `Export Structure`, `Drop View` (destructive), `Copy Name`. Procedure / Function: `Execute Procedure` (procedures only), `Compile` (Xugu only, via `buildXuguCompileSql`), `View Source`, `Rename`, `Drop Procedure` / `Drop Function` (destructive), `Copy Name`. Event: `Edit Object`, `View Source`, `Drop Object`, `Copy Name`. Package / Package Body / Xugu source-only objects: `Compile` (Xugu), `View Source`, `Copy Name`. Type / Type Body: `View Source`, `View Details`, `View DDL`, `Copy Name`. MongoDB collection: `View Data`, `Copy Name`.
- Backend calls: `get_columns`, `list_indexes`, `list_foreign_keys`, `list_constraints`, `list_triggers`, `get_object_source`, `build_editable_object_source`, `build_executable_object_source_statements`, `build_table_select_sql`, `build_rename_object_sql`, `build_routine_rename_object_source_statements`, `build_drop_table_sql`, `build_drop_object_sql`, `build_truncate_table_sql`, `build_empty_table_sql`, `build_vacuum_table_sql`, `build_copy_table_data_sql`, `get_table_ddl`, `sort_tables_by_fk_dependency`, `execute_query`, `execute_script`, `execute_multi` (batch operations; event `query-batch-progress`), `connection_identifier_quote`, `list_schemas`, `list_objects`, `list_object_statistics`, `start_table_export` (event `table-export-progress`), `export_query_result_csv`, `export_query_result_json`, `export_query_result_xlsx`. Also `lib/export/sqlInsertMode.ts` (SQL INSERT mode dialog) and `XlsxHeaderDialog`.
- Persisted keys: - (sort, view mode and filter live in the tab state; emits `viewportChange`, `searchChange`, `filterChange`, `schemaChange`). `EditorSettings.objectBrowserShowCheckbox` (default false, the "Toggle multi-select" checkbox column) and `EditorSettings.sidebarActivation`.
- Notes: 4,331 lines; summarized from the template, menus, imports and API call list. Emits `openTable`, `schemaChange`, `viewportChange`, `searchChange`, `filterChange`, `addToAi`. Table copy/paste uses `connectionStore.treeClipboard` (also shared with the sidebar tree), and cross-connection paste is allowed when `canTransferTableClipboard()`. Menu composition depends on database capability helpers (`canOpenStructureEditor`, `canOpenDiagram`, `canOpenTableImport`, `supportsVacuumTable`, `supportsTruncateTable`, `canRename`).

### components/objects/DatabaseBrowser.vue
- Purpose: Database list tab for a connection (opened when a connection's database list is shown as a tab).
- User actions: Search databases ("Search databases..." with Clear); Sort by (Name, Size, Created, Updated, Charset, Collation, Comment; Ascending/Descending); List view / Grid view; Refresh Data; open a database (double-click or `Enter`) which calls `queryStore.openObjectBrowser(connectionId, database)`; "More actions" overflow when narrow. Empty/error states "No databases found", "Could not load databases: {message}".
- Shortcuts: `Enter` on a focused row opens the database (double-click does the same).
- Context menu: -
- Backend calls: `list_database_metadata`, `list_databases`.
- Persisted keys: -
- Notes: Columns shown: Name, Size, Created, Updated, Charset, Collation, Comment (Charset/Collation only where metadata provides them).

### components/objects/DdlViewDialog.vue
- Purpose: Read-only DDL viewer for tables/views/types with a CodeMirror SQL view.
- User actions: Copy DDL ("DDL copied"); Refresh Structure; toggle "Refresh each time it opens" (hint "When enabled, DDL is reloaded from the database each time it opens; when disabled, cached data is preferred"); Retry on load failure; Close. Loading text "Loading DDL...".
- Shortcuts: `Mod+F` opens the in-editor search panel (CodeMirror `Mod-f`).
- Context menu: -
- Backend calls: via `lib/metadata/objectDdlCache.ts` `loadObjectDdl` (loader callback supplied by the opener, typically `get_table_ddl` / `get_object_source`) plus cache commands `load_schema_cache`, `save_schema_cache`, `delete_schema_cache_prefix`.
- Persisted keys: - (`EditorSettings.refreshDdlOnOpen`, default false)
- Notes: Emits `update:open`. DDL display strips identifier quotes via `omitDdlIdentifierQuotes` and formats with `formatSqlForDisplay`.

### components/objects/ObjectSourceDialog.vue
- Purpose: View and edit the source of views, procedures, functions, packages and similar objects.
- User actions: View Source / Edit View title; edit in CodeMirror; Save ("Source saved") / Cancel (labels `objects.saveSource`, `objects.cancelEdit`); Copy; Retry; Close; read-only banner "This source is read-only and cannot be edited."; PostgreSQL view column-change warning; routine metadata panel (`RoutineMetadataPanel`).
- Shortcuts: -
- Context menu: -
- Backend calls: `build_editable_object_source`, `build_executable_object_source_statements`, then `execute_in_transaction` (multi-statement) or `execute_query` / `execute_script` via `lib/table/objectSourceEditor.ts` `executeObjectSourceSave`; load through `loadObjectSourceWithRoutineFallback` (`get_object_source`). Saves go through the production SQL guard (label "Object source editor").
- Persisted keys: -
- Notes: Emits `update:open`, `saved`. Uses `connectionStore` and `settingsStore` for editor theme and connection lookup.

### components/objects/RoutineMetadataPanel.vue
- Purpose: Small read-only table of routine parameters shown inside the source dialog.
- User actions: - (display only: Name, Type, Mode, DEFAULT)
- Shortcuts: -
- Context menu: -
- Backend calls: - (data passed in by `ObjectSourceDialog`, derived by `xuguRoutineMetadataFromDefinition` for Xugu)
- Persisted keys: -
- Notes: Imported only by `ObjectSourceDialog.vue`.

### components/objects/ProcedureExecutionDialog.vue
- Purpose: Confirm and parameterize "Execute Procedure" before running it.
- User actions: Edit parameter values per row (Name, Type, Mode, Value, NULL checkbox, DEFAULT checkbox, "Output only" for OUT parameters); read "N input parameters" / "N output parameters"; edit or "Reset SQL" in the SQL Preview; Execute Procedure; Open in Editor; Cancel.
- Shortcuts: -
- Context menu: -
- Backend calls: - (emits `execute(sql)` and `openSql(sql)`; the parent runs the SQL; parameter metadata comes from `ObjectBrowser`)
- Persisted keys: -
- Notes: When metadata cannot load it still allows editing the SQL ("Could not load parameter metadata. You can still edit the SQL below and execute it."). DEFAULT omits the argument so the database default applies.

### components/objects/MySqlEventEditor.vue
- Purpose: Create/edit a MySQL scheduled event (shown inline in the object browser).
- User actions: Edit Name, Definition ("Event body, e.g. CALL procedure();"), Schedule (one-time "Execute at" or recurring "Interval value" + "Interval unit", optional Starts / Ends in `YYYY-MM-DD HH:mm:ss`), Completion (preserve), Status (enabled/disabled), Comment; SQL preview tab; Save; Cancel.
- Shortcuts: -
- Context menu: -
- Backend calls: `get_event_info`, `execute_query` (CREATE/ALTER EVENT).
- Persisted keys: -
- Notes: Emits `saved(name)`, `close`.

### components/objects/CustomTypeInfoPanel.vue
- Purpose: Detail panel for PostgreSQL custom types (enum, composite, domain, range) opened from "View Details".
- User actions: Tabs Members (Name, Type, Nullable, Default, Comment), Properties (Base type, Not null, Default, Collation, Constraint, Range subtype, Multirange type), DDL (Copy DDL); Retry on failure.
- Shortcuts: -
- Context menu: -
- Backend calls: `get_custom_type_details`.
- Persisted keys: -
- Notes: Emits `close`. Empty states: "This type has no members.", "No attributes available.", "No DDL is available for this type."

### components/objects/ExtensionDetailsDialog.vue
- Purpose: Show details (Extension name, Version, Comment) of an installed PostgreSQL extension.
- User actions: Close.
- Shortcuts: -
- Context menu: -
- Backend calls: - (data passed in by the sidebar tree)
- Persisted keys: -
- Notes: Opened from `ConnectionTree.vue`.

### components/objects/InstallExtensionDialog.vue
- Purpose: Manage PostgreSQL extensions ("Manage Extensions"): Available and Installed lists.
- User actions: Install an available extension (choose schema, default schema from `list_schema_infos`); Drop an installed extension; Close. Empty states "All available extensions are already installed.", "No extensions installed."
- Shortcuts: -
- Context menu: -
- Backend calls: `list_available_extensions`, `list_extensions`, `list_schema_infos`, `execute_query` (`CREATE EXTENSION` / `DROP EXTENSION`). Uses the production guard (label "Extension manager").
- Persisted keys: -
- Notes: Emits `close`, `changed`. Opened from `ConnectionTree.vue`.

### components/objects/ElasticsearchIndexMetadataDialog.vue
- Purpose: Display Elasticsearch index metadata JSON (settings, mappings, aliases).
- User actions: Copy (toast "Copied"); Refresh; Retry; Close.
- Shortcuts: -
- Context menu: -
- Backend calls: `elasticsearch_get_index_metadata`.
- Persisted keys: -
- Notes: Emits `update:open`. Opened via `sidebarAsyncDialogs.ts` from the sidebar tree.

---

## components/generate

### components/generate/DataGenerateDialog.vue
- Purpose: Wizard that generates test rows for one or more tables from per-column generator rules and inserts them in batches.
- User actions: Step 1 (Target): choose schema/tables from the left tree "Database Objects", set "Rows to generate" (large counts show a batching hint), pick a table to configure. Step 2 (rules): per column choose a generator (`GeneratorSelect`, grouped General, Personal, Payment, Business, Location, Product, Computer), edit its parameters, `Include DEFAULT`, `Include NULL`, `Set unique`, "Disable data links between columns", Reset; preview table with `N rows`, Regenerate, "Copy sample SQL" (first sample rows only), "Generate Order" (FK dependency order). Options: "Continue on error", "Truncate table before generation", "Use transaction", "Use extended INSERT", "Timeout (seconds)" (0 = none), "Rows per batch". Save Profile / Load Profile (JSON file). Buttons Previous, Next, Back, Confirm, Start Insert, "Cancel insert", OK. Results panel "Execution Results" with "N succeeded", "N failed", "/ N entries", cancelled note "Cancelled; rows already written remain in the table".
- Shortcuts: -
- Context menu: -
- Backend calls: `list_schemas`, `list_tables`, `get_columns`, `execute_query`, `cancel_query`, `execute_multi` (event `query-batch-progress`), `execute_batch`. Profile save/load uses file dialog (`plugin-dialog` `save`/`open`, filter JSON) plus `plugin-fs` `writeTextFile` / `readTextFile`; web build downloads a JSON blob and reads via `<input type=file>`.
- Persisted keys: -
- Notes: 1,364 lines. Insert goes through `executeWithProductionSqlGuard` (label "Data generator"). Generation logic lives in `lib/dataGrid/dataGenerate.ts` (`ColumnGenerateConfig`, `TableGenerateConfig`, `GenerateResult`) and accounting in `lib/dataGrid/generateInsertAccounting.ts`. Unique generators retry up to a cap and fail with "Could not generate a distinct value for {table}.{column} within {attempts} attempts."; samples show only the first rows while all rows are generated at insert time. Foreign Key generator reads existing rows of the referenced table. The dialog is also reached from the data grid / table context menus (`tableToolbox.generateData`).

### components/generate/GeneratorSelect.vue
- Purpose: Grouped generator picker for one column.
- User actions: Choose a generator (placeholder "Select a generator..."). Labels `dataGenerate.gen.*`: Full Name, Gender, Title, Marital Status, Phone, Email, Job Title, Social ID, Payment Method, Credit Card Type / Number / Date, Company Name, Department, Industry, Address, City, Region, Product Name, Product Category, Color, Size, Weight Unit, Barcode, SKU, IP Address, MAC Address, File Path, File Name, File Extension, URL, Hostname, ID Number, Number, Date Time, Date, Time, Sequence, Enum, Text, Image or Binary, Foreign Key, UUID, Regex.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Group tree is defined in `lib/dataGrid/dataGenerate.ts` (hard-coded Chinese labels there; English labels come from `dataGenerate.gen.*`). Groups: General (Number, Date Time, Date, Time, Sequence, Enum, Text, Image or Binary, Foreign Key, UUID, Regex), Personal, Payment, Business, Location, Product, Computer.

### components/generate/params/GeneratorParamsPanel.vue
- Purpose: Dispatcher that shows the generator selector, Reset and the parameter component matching the selected generator.
- User actions: Choose Generator; Reset; "Please select a generator" hint when none.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Maps every generator id to one `*Params.vue` below (`DefaultParams.vue` is the fallback). Most parameter components use `CommonOptions.vue` for the shared toggles.

### components/generate/params/CommonOptions.vue
- Purpose: Shared option checkboxes for generators.
- User actions: Include DEFAULT; Include NULL; Set unique; Disable data links between columns.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Imported by the parameter components that support these options.

### components/generate/params/DefaultParams.vue
- Purpose: Fallback parameter panel with no options.
- User actions: -
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Nine lines; renders nothing configurable.

### components/generate/params/AddressParams.vue
- Purpose: Parameter editor for the "Address" generator of the data generator.
- User actions: Type (Address line 1, Address line 2, Full address); Region (United States, United Kingdom, China (English), Japan (English)); Preview.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Mutates the column's `GeneratorParams` in place (`lib/dataGrid/dataGenerate.ts`); the generated value preview is computed locally in the browser, not by a backend call. Summarized from labels and logic; the full word lists, regex tables and per-country datasets are in the component source / `lib/dataGrid/dataGenerate.ts` and are not reproduced.

### components/generate/params/BarcodeParams.vue
- Purpose: Parameter editor for the "Barcode" generator of the data generator.
- User actions: Type (barcode formats); Regex (read-only pattern for the chosen type); Preview.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Mutates the column's `GeneratorParams` in place (`lib/dataGrid/dataGenerate.ts`); the generated value preview is computed locally in the browser, not by a backend call. Summarized from labels and logic; the full word lists, regex tables and per-country datasets are in the component source / `lib/dataGrid/dataGenerate.ts` and are not reproduced.

### components/generate/params/CityParams.vue
- Purpose: Parameter editor for the "City" generator of the data generator.
- User actions: Region (United States, United Kingdom, China, Japan); Language (English, Native language); Preview.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Mutates the column's `GeneratorParams` in place (`lib/dataGrid/dataGenerate.ts`); the generated value preview is computed locally in the browser, not by a backend call. Summarized from labels and logic; the full word lists, regex tables and per-country datasets are in the component source / `lib/dataGrid/dataGenerate.ts` and are not reproduced.

### components/generate/params/ColorParams.vue
- Purpose: Parameter editor for the "Color" generator of the data generator.
- User actions: Language (English, Simplified Chinese or Traditional Chinese word lists; stored as `en` / `zh` / `zh_hant`); Preview.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Mutates the column's `GeneratorParams` in place (`lib/dataGrid/dataGenerate.ts`); the generated value preview is computed locally in the browser, not by a backend call. Summarized from labels and logic; the full word lists, regex tables and per-country datasets are in the component source / `lib/dataGrid/dataGenerate.ts` and are not reproduced.

### components/generate/params/CompanyNameParams.vue
- Purpose: Parameter editor for the "Company Name" generator of the data generator.
- User actions: Language (English, Simplified Chinese or Traditional Chinese word lists; stored as `en` / `zh` / `zh_hant`); Preview.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Mutates the column's `GeneratorParams` in place (`lib/dataGrid/dataGenerate.ts`); the generated value preview is computed locally in the browser, not by a backend call. Summarized from labels and logic; the full word lists, regex tables and per-country datasets are in the component source / `lib/dataGrid/dataGenerate.ts` and are not reproduced.

### components/generate/params/CreditCardDateParams.vue
- Purpose: Parameter editor for the "Credit Card Date" generator of the data generator.
- User actions: Date Type; Year range (offset from the current year) with Min and Max; Include DEFAULT / NULL / unique via `CommonOptions`; Preview.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Mutates the column's `GeneratorParams` in place (`lib/dataGrid/dataGenerate.ts`); the generated value preview is computed locally in the browser, not by a backend call. Summarized from labels and logic; the full word lists, regex tables and per-country datasets are in the component source / `lib/dataGrid/dataGenerate.ts` and are not reproduced.

### components/generate/params/CreditCardNumberParams.vue
- Purpose: Parameter editor for the "Credit Card Number" generator of the data generator.
- User actions: Type (card network, generating Luhn-valid numbers); Preview.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Mutates the column's `GeneratorParams` in place (`lib/dataGrid/dataGenerate.ts`); the generated value preview is computed locally in the browser, not by a backend call. Summarized from labels and logic; the full word lists, regex tables and per-country datasets are in the component source / `lib/dataGrid/dataGenerate.ts` and are not reproduced.

### components/generate/params/CreditCardTypeParams.vue
- Purpose: Parameter editor for the "Credit Card Type" generator of the data generator.
- User actions: Type (card networks to draw from); Preview.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Mutates the column's `GeneratorParams` in place (`lib/dataGrid/dataGenerate.ts`); the generated value preview is computed locally in the browser, not by a backend call. Summarized from labels and logic; the full word lists, regex tables and per-country datasets are in the component source / `lib/dataGrid/dataGenerate.ts` and are not reproduced.

### components/generate/params/DateParams.vue
- Purpose: Parameter editor for the "Date" generator of the data generator.
- User actions: Start Date; End Date; Weekday (All, Weekdays, Custom day selection); Preview.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Mutates the column's `GeneratorParams` in place (`lib/dataGrid/dataGenerate.ts`); the generated value preview is computed locally in the browser, not by a backend call. Summarized from labels and logic; the full word lists, regex tables and per-country datasets are in the component source / `lib/dataGrid/dataGenerate.ts` and are not reproduced.

### components/generate/params/DateTimeParams.vue
- Purpose: Parameter editor for the "Date Time" generator of the data generator.
- User actions: Start Date; End Date; All day or Start Time / End Time; Weekday (All, Weekdays, Custom); Preview.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Mutates the column's `GeneratorParams` in place (`lib/dataGrid/dataGenerate.ts`); the generated value preview is computed locally in the browser, not by a backend call. Summarized from labels and logic; the full word lists, regex tables and per-country datasets are in the component source / `lib/dataGrid/dataGenerate.ts` and are not reproduced.

### components/generate/params/DepartmentParams.vue
- Purpose: Parameter editor for the "Department" generator of the data generator.
- User actions: Language (English, Simplified Chinese or Traditional Chinese word lists; stored as `en` / `zh` / `zh_hant`); Preview.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Mutates the column's `GeneratorParams` in place (`lib/dataGrid/dataGenerate.ts`); the generated value preview is computed locally in the browser, not by a backend call. Summarized from labels and logic; the full word lists, regex tables and per-country datasets are in the component source / `lib/dataGrid/dataGenerate.ts` and are not reproduced.

### components/generate/params/EmailParams.vue
- Purpose: Parameter editor for the "Email" generator of the data generator.
- User actions: Domain list (one per line; "(no domain)" placeholder when empty); Preview.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Mutates the column's `GeneratorParams` in place (`lib/dataGrid/dataGenerate.ts`); the generated value preview is computed locally in the browser, not by a backend call. Summarized from labels and logic; the full word lists, regex tables and per-country datasets are in the component source / `lib/dataGrid/dataGenerate.ts` and are not reproduced.

### components/generate/params/EnumParams.vue
- Purpose: Parameter editor for the "Enum" generator of the data generator.
- User actions: Values (one value per line); "(none)" placeholder.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Mutates the column's `GeneratorParams` in place (`lib/dataGrid/dataGenerate.ts`); the generated value preview is computed locally in the browser, not by a backend call. Summarized from labels and logic; the full word lists, regex tables and per-country datasets are in the component source / `lib/dataGrid/dataGenerate.ts` and are not reproduced.

### components/generate/params/FileExtensionParams.vue
- Purpose: Parameter editor for the "File Extension" generator of the data generator.
- User actions: Extension Type (category); Extension list display; Preview.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Mutates the column's `GeneratorParams` in place (`lib/dataGrid/dataGenerate.ts`); the generated value preview is computed locally in the browser, not by a backend call. Summarized from labels and logic; the full word lists, regex tables and per-country datasets are in the component source / `lib/dataGrid/dataGenerate.ts` and are not reproduced.

### components/generate/params/FileNameParams.vue
- Purpose: Parameter editor for the "File Name" generator of the data generator.
- User actions: Include extension; Extension Type; Available extensions list; Preview.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Mutates the column's `GeneratorParams` in place (`lib/dataGrid/dataGenerate.ts`); the generated value preview is computed locally in the browser, not by a backend call. Summarized from labels and logic; the full word lists, regex tables and per-country datasets are in the component source / `lib/dataGrid/dataGenerate.ts` and are not reproduced.

### components/generate/params/FilePathParams.vue
- Purpose: Parameter editor for the "File Path" generator of the data generator.
- User actions: Path Type; Include file name; Extension Type; Available extensions list; Preview.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Mutates the column's `GeneratorParams` in place (`lib/dataGrid/dataGenerate.ts`); the generated value preview is computed locally in the browser, not by a backend call. Summarized from labels and logic; the full word lists, regex tables and per-country datasets are in the component source / `lib/dataGrid/dataGenerate.ts` and are not reproduced.

### components/generate/params/ForeignKeyParams.vue
- Purpose: Parameter editor for the "Foreign Key" generator of the data generator.
- User actions: Schema; Table; Column (loaded from the target connection, "Loading..."); Generation Mode (Random, No duplicates, Repeat each value).
- Shortcuts: -
- Context menu: -
- Backend calls: `list_schemas`, `list_tables`, `get_columns` (loads the referenced schema, table and column lists from the dialog's connection)
- Persisted keys: -
- Notes: Mutates the column's `GeneratorParams` in place (`lib/dataGrid/dataGenerate.ts`); the generated value preview is computed locally in the browser, not by a backend call. Summarized from labels and logic; the full word lists, regex tables and per-country datasets are in the component source / `lib/dataGrid/dataGenerate.ts` and are not reproduced.

### components/generate/params/FullNameParams.vue
- Purpose: Parameter editor for the "Full Name" generator of the data generator.
- User actions: Name Format (Full name, Last name only, First name only); Language (English, Simplified Chinese or Traditional Chinese word lists; stored as `en` / `zh` / `zh_hant`); Preview.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Mutates the column's `GeneratorParams` in place (`lib/dataGrid/dataGenerate.ts`); the generated value preview is computed locally in the browser, not by a backend call. Summarized from labels and logic; the full word lists, regex tables and per-country datasets are in the component source / `lib/dataGrid/dataGenerate.ts` and are not reproduced.

### components/generate/params/GenderParams.vue
- Purpose: Parameter editor for the "Gender" generator of the data generator.
- User actions: Language (English, Simplified Chinese or Traditional Chinese word lists; stored as `en` / `zh` / `zh_hant`); Preview.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Mutates the column's `GeneratorParams` in place (`lib/dataGrid/dataGenerate.ts`); the generated value preview is computed locally in the browser, not by a backend call. Summarized from labels and logic; the full word lists, regex tables and per-country datasets are in the component source / `lib/dataGrid/dataGenerate.ts` and are not reproduced.

### components/generate/params/HostnameParams.vue
- Purpose: Parameter editor for the "Hostname" generator of the data generator.
- User actions: Subdomains (one per line); Preview.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Mutates the column's `GeneratorParams` in place (`lib/dataGrid/dataGenerate.ts`); the generated value preview is computed locally in the browser, not by a backend call. Summarized from labels and logic; the full word lists, regex tables and per-country datasets are in the component source / `lib/dataGrid/dataGenerate.ts` and are not reproduced.

### components/generate/params/IdNumberParams.vue
- Purpose: Parameter editor for the "ID Number" generator of the data generator.
- User actions: ID Type multi-select (Chinese ID Card, Passport, HK/Macau Permit, Taiwan Permit, Unified Social Credit Code, Bank Card, Driver's License, Custom); for Custom: Custom Pattern (e.g. `([A-Z]{2})-([0-9]{8})`, supports `[A-Z]`, `[0-9]`, `{n}`, hyphens); Preview.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Mutates the column's `GeneratorParams` in place (`lib/dataGrid/dataGenerate.ts`); the generated value preview is computed locally in the browser, not by a backend call. Summarized from labels and logic; the full word lists, regex tables and per-country datasets are in the component source / `lib/dataGrid/dataGenerate.ts` and are not reproduced.

### components/generate/params/ImageBinaryParams.vue
- Purpose: Parameter editor for the "Image or Binary" generator of the data generator.
- User actions: Mode (Generate, From folder); Image Width; Image Height; Image Format; Folder Path; Filter by extensions (one per line).
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Mutates the column's `GeneratorParams` in place (`lib/dataGrid/dataGenerate.ts`); the generated value preview is computed locally in the browser, not by a backend call. Summarized from labels and logic; the full word lists, regex tables and per-country datasets are in the component source / `lib/dataGrid/dataGenerate.ts` and are not reproduced.

### components/generate/params/IndustryParams.vue
- Purpose: Parameter editor for the "Industry" generator of the data generator.
- User actions: Language (English, Simplified Chinese or Traditional Chinese word lists; stored as `en` / `zh` / `zh_hant`); Preview.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Mutates the column's `GeneratorParams` in place (`lib/dataGrid/dataGenerate.ts`); the generated value preview is computed locally in the browser, not by a backend call. Summarized from labels and logic; the full word lists, regex tables and per-country datasets are in the component source / `lib/dataGrid/dataGenerate.ts` and are not reproduced.

### components/generate/params/IpAddressParams.vue
- Purpose: Parameter editor for the "IP Address" generator of the data generator.
- User actions: IP Address Type (v4/v6 and ranges); Regex (read-only); Preview.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Mutates the column's `GeneratorParams` in place (`lib/dataGrid/dataGenerate.ts`); the generated value preview is computed locally in the browser, not by a backend call. Summarized from labels and logic; the full word lists, regex tables and per-country datasets are in the component source / `lib/dataGrid/dataGenerate.ts` and are not reproduced.

### components/generate/params/JobTitleParams.vue
- Purpose: Parameter editor for the "Job Title" generator of the data generator.
- User actions: Language (English, Simplified Chinese or Traditional Chinese word lists; stored as `en` / `zh` / `zh_hant`); Preview.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Mutates the column's `GeneratorParams` in place (`lib/dataGrid/dataGenerate.ts`); the generated value preview is computed locally in the browser, not by a backend call. Summarized from labels and logic; the full word lists, regex tables and per-country datasets are in the component source / `lib/dataGrid/dataGenerate.ts` and are not reproduced.

### components/generate/params/MacAddressParams.vue
- Purpose: Parameter editor for the "MAC Address" generator of the data generator.
- User actions: Regex (read-only pattern); Preview.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Mutates the column's `GeneratorParams` in place (`lib/dataGrid/dataGenerate.ts`); the generated value preview is computed locally in the browser, not by a backend call. Summarized from labels and logic; the full word lists, regex tables and per-country datasets are in the component source / `lib/dataGrid/dataGenerate.ts` and are not reproduced.

### components/generate/params/MaritalStatusParams.vue
- Purpose: Parameter editor for the "Marital Status" generator of the data generator.
- User actions: Language (English, Simplified Chinese or Traditional Chinese word lists; stored as `en` / `zh` / `zh_hant`); Preview.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Mutates the column's `GeneratorParams` in place (`lib/dataGrid/dataGenerate.ts`); the generated value preview is computed locally in the browser, not by a backend call. Summarized from labels and logic; the full word lists, regex tables and per-country datasets are in the component source / `lib/dataGrid/dataGenerate.ts` and are not reproduced.

### components/generate/params/NumberParams.vue
- Purpose: Parameter editor for the "Number" generator of the data generator.
- User actions: Number Type (Integer, Decimal); Min; Max; Decimal places; Preview.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Mutates the column's `GeneratorParams` in place (`lib/dataGrid/dataGenerate.ts`); the generated value preview is computed locally in the browser, not by a backend call. Summarized from labels and logic; the full word lists, regex tables and per-country datasets are in the component source / `lib/dataGrid/dataGenerate.ts` and are not reproduced.

### components/generate/params/PaymentMethodParams.vue
- Purpose: Parameter editor for the "Payment Method" generator of the data generator.
- User actions: Value List (one payment method per line; "(none)" placeholder).
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Mutates the column's `GeneratorParams` in place (`lib/dataGrid/dataGenerate.ts`); the generated value preview is computed locally in the browser, not by a backend call. Summarized from labels and logic; the full word lists, regex tables and per-country datasets are in the component source / `lib/dataGrid/dataGenerate.ts` and are not reproduced.

### components/generate/params/PhoneParams.vue
- Purpose: Parameter editor for the "Phone" generator of the data generator.
- User actions: Region (United States, United Kingdom, China, Japan, Other); Format (Domestic, International); Include separators; Preview.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Mutates the column's `GeneratorParams` in place (`lib/dataGrid/dataGenerate.ts`); the generated value preview is computed locally in the browser, not by a backend call. Summarized from labels and logic; the full word lists, regex tables and per-country datasets are in the component source / `lib/dataGrid/dataGenerate.ts` and are not reproduced.

### components/generate/params/ProductCategoryParams.vue
- Purpose: Parameter editor for the "Product Category" generator of the data generator.
- User actions: Language (English, Simplified Chinese or Traditional Chinese word lists; stored as `en` / `zh` / `zh_hant`); Preview.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Mutates the column's `GeneratorParams` in place (`lib/dataGrid/dataGenerate.ts`); the generated value preview is computed locally in the browser, not by a backend call. Summarized from labels and logic; the full word lists, regex tables and per-country datasets are in the component source / `lib/dataGrid/dataGenerate.ts` and are not reproduced.

### components/generate/params/ProductNameParams.vue
- Purpose: Parameter editor for the "Product Name" generator of the data generator.
- User actions: Generate from keywords toggle; Keywords (one per line; "(none)" placeholder); shares `CommonOptions`.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Mutates the column's `GeneratorParams` in place (`lib/dataGrid/dataGenerate.ts`); the generated value preview is computed locally in the browser, not by a backend call. Summarized from labels and logic; the full word lists, regex tables and per-country datasets are in the component source / `lib/dataGrid/dataGenerate.ts` and are not reproduced.

### components/generate/params/RegexParams.vue
- Purpose: Parameter editor for the "Regex" generator of the data generator.
- User actions: Regex pattern (shows "(not set)", "(no match)", "(invalid regex)"); Raw pattern mode; Preview.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Mutates the column's `GeneratorParams` in place (`lib/dataGrid/dataGenerate.ts`); the generated value preview is computed locally in the browser, not by a backend call. Summarized from labels and logic; the full word lists, regex tables and per-country datasets are in the component source / `lib/dataGrid/dataGenerate.ts` and are not reproduced.

### components/generate/params/RegionParams.vue
- Purpose: Parameter editor for the "Region" generator of the data generator.
- User actions: Format (Name, Code, Code + Name); Language (English, Simplified Chinese or Traditional Chinese word lists; stored as `en` / `zh` / `zh_hant`); Transform values to (As is, UPPERCASE, lowercase, Title Case); Preview.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Mutates the column's `GeneratorParams` in place (`lib/dataGrid/dataGenerate.ts`); the generated value preview is computed locally in the browser, not by a backend call. Summarized from labels and logic; the full word lists, regex tables and per-country datasets are in the component source / `lib/dataGrid/dataGenerate.ts` and are not reproduced.

### components/generate/params/SequenceParams.vue
- Purpose: Parameter editor for the "Sequence" generator of the data generator.
- User actions: Start; Increment; Min; Max; Cycle when exceeded; Preview.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Mutates the column's `GeneratorParams` in place (`lib/dataGrid/dataGenerate.ts`); the generated value preview is computed locally in the browser, not by a backend call. Summarized from labels and logic; the full word lists, regex tables and per-country datasets are in the component source / `lib/dataGrid/dataGenerate.ts` and are not reproduced.

### components/generate/params/SizeParams.vue
- Purpose: Parameter editor for the "Size" generator of the data generator.
- User actions: Language (English, Simplified Chinese or Traditional Chinese word lists; stored as `en` / `zh` / `zh_hant`); Preview.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Mutates the column's `GeneratorParams` in place (`lib/dataGrid/dataGenerate.ts`); the generated value preview is computed locally in the browser, not by a backend call. Summarized from labels and logic; the full word lists, regex tables and per-country datasets are in the component source / `lib/dataGrid/dataGenerate.ts` and are not reproduced.

### components/generate/params/SkuParams.vue
- Purpose: Parameter editor for the "SKU" generator of the data generator.
- User actions: Regex (read-only pattern); Preview.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Mutates the column's `GeneratorParams` in place (`lib/dataGrid/dataGenerate.ts`); the generated value preview is computed locally in the browser, not by a backend call. Summarized from labels and logic; the full word lists, regex tables and per-country datasets are in the component source / `lib/dataGrid/dataGenerate.ts` and are not reproduced.

### components/generate/params/SocialIdParams.vue
- Purpose: Parameter editor for the "Social ID" generator of the data generator.
- User actions: Preview only (fixed pattern).
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Mutates the column's `GeneratorParams` in place (`lib/dataGrid/dataGenerate.ts`); the generated value preview is computed locally in the browser, not by a backend call. Summarized from labels and logic; the full word lists, regex tables and per-country datasets are in the component source / `lib/dataGrid/dataGenerate.ts` and are not reproduced.

### components/generate/params/TextParams.vue
- Purpose: Parameter editor for the "Text" generator of the data generator.
- User actions: Characters (count); Preview.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Mutates the column's `GeneratorParams` in place (`lib/dataGrid/dataGenerate.ts`); the generated value preview is computed locally in the browser, not by a backend call. Summarized from labels and logic; the full word lists, regex tables and per-country datasets are in the component source / `lib/dataGrid/dataGenerate.ts` and are not reproduced.

### components/generate/params/TimeParams.vue
- Purpose: Parameter editor for the "Time" generator of the data generator.
- User actions: All day or Start Time / End Time; Preview.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Mutates the column's `GeneratorParams` in place (`lib/dataGrid/dataGenerate.ts`); the generated value preview is computed locally in the browser, not by a backend call. Summarized from labels and logic; the full word lists, regex tables and per-country datasets are in the component source / `lib/dataGrid/dataGenerate.ts` and are not reproduced.

### components/generate/params/TitleParams.vue
- Purpose: Parameter editor for the "Title" generator of the data generator.
- User actions: Language (English, Simplified Chinese or Traditional Chinese word lists; stored as `en` / `zh` / `zh_hant`); Preview.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Mutates the column's `GeneratorParams` in place (`lib/dataGrid/dataGenerate.ts`); the generated value preview is computed locally in the browser, not by a backend call. Summarized from labels and logic; the full word lists, regex tables and per-country datasets are in the component source / `lib/dataGrid/dataGenerate.ts` and are not reproduced.

### components/generate/params/UrlParams.vue
- Purpose: Parameter editor for the "URL" generator of the data generator.
- User actions: Subdomains (one per line); shares `CommonOptions`; Preview.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Mutates the column's `GeneratorParams` in place (`lib/dataGrid/dataGenerate.ts`); the generated value preview is computed locally in the browser, not by a backend call. Summarized from labels and logic; the full word lists, regex tables and per-country datasets are in the component source / `lib/dataGrid/dataGenerate.ts` and are not reproduced.

### components/generate/params/UuidParams.vue
- Purpose: Parameter editor for the "UUID" generator of the data generator.
- User actions: UUID Format (With hyphens, No hyphens); Regex (read-only); Preview.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Mutates the column's `GeneratorParams` in place (`lib/dataGrid/dataGenerate.ts`); the generated value preview is computed locally in the browser, not by a backend call. Summarized from labels and logic; the full word lists, regex tables and per-country datasets are in the component source / `lib/dataGrid/dataGenerate.ts` and are not reproduced.

### components/generate/params/WeightUnitParams.vue
- Purpose: Parameter editor for the "Weight Unit" generator of the data generator.
- User actions: Values (one unit per line; "(none)" placeholder).
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Mutates the column's `GeneratorParams` in place (`lib/dataGrid/dataGenerate.ts`); the generated value preview is computed locally in the browser, not by a backend call. Summarized from labels and logic; the full word lists, regex tables and per-country datasets are in the component source / `lib/dataGrid/dataGenerate.ts` and are not reproduced.

---

## components/import

### components/import/TableImportDialog.vue
- Purpose: Import a CSV / TSV / delimited text / JSON / Excel / SQL file into an existing or a new table with preview and column mapping.
- User actions: Select File / Change File (file dialog filter "Data files": csv, tsv, txt, json, xlsx, xlsm, xls, sql; multiple files allowed in create mode); Source format (CSV, TSV, Delimited, JSON, Excel, SQL; auto-detected from extension); Target: "Existing table" (searchable "Search tables...") or "Create table" ("Infer columns from the file", Table name, per-column "Columns to create" with a type picker supporting Arrow keys/Enter/Escape); Encoding (with "Detected: ..."), Delimiter, "Title row (0 for none)", "Data start row", "Last data row (0 for end)", "Trim values", "Empty string as NULL", "JSON rows" (Auto-detect / Objects / Arrays), Sheet (First sheet or named), "Preview rows"; Load Preview / Reload Preview; Column Mapping (Source -> Target, Type, Skip, Preview); required-unmapped warning; Import mode (Append data / Truncate then import with warning "Existing rows in the target table will be removed before import starts."); Batch size; Start Import; Cancel; progress with "N rows imported" and "Elapsed"; Back, Next, Retry, Close, Done.
- Shortcuts: Data type picker: `ArrowUp` / `ArrowDown` / `Enter` / `Escape`.
- Context menu: -
- Backend calls: `list_data_types`, `list_tables`, `get_columns`, `preview_table_import_file`, `import_table_file` (event `table-import-progress`), `cancel_table_import`, `releaseTableImportSource` is called on close but is a no-op in the Tauri backend (returns false; only the HTTP build stages uploaded sources). File dialog via `plugin-dialog` `open`.
- Persisted keys: -
- Notes: 1,630 lines. Writes use the production guard and `ensureReadOnlyWriteAccess` (label "Table import"). Preview is partial for large files ("Previewed {rows} rows"); target column loading times out with "Loading target table columns timed out...". Opened from the table context menu "Import Data" and the toolbox; web build uses `<input type=file>`.

---

## components/export

### components/export/DatabaseExportDialog.vue
- Purpose: Export a database (or all databases) to SQL files with selectable tables and options, running as a background task.
- User actions: Source Connection and Source Database selectors (Select connection / Select database / Select schema or "All schemas"); Databases multi-select with "Search databases...", Select all, Clear ("N/M selected"); Tables multi-select with "Search tables...", Select all, Clear; Options: "Table structure (DDL)", "Include database setup (CREATE DATABASE / USE)", "Add DROP TABLE IF EXISTS before DDL", "Omit AUTO_INCREMENT (for fresh-install scripts)", "Table data (INSERT)", "Views / Procedures / Functions / Sequences", "Split SQL export into a ZIP archive" with "Maximum size per SQL part (MB)"; destination directory/file via file dialog (`save` / `open` directory); Export or "Export All Databases"; progress ("Preparing export (reading tables and metadata)...", "Current: {table} ({current}/{total})", "Total rows exported", Elapsed, "Change query timeout" link emitting `openConnectionSettings`); Cancel, "Run in background", Close.
- Shortcuts: -
- Context menu: -
- Backend calls: `list_databases`, `list_schemas`, `list_tables`, `database_export_destination_needs_confirmation`, `record_database_export_destination`, `begin_database_backup_snapshot` (consistent snapshot), `export_database_sql` (event `database-export-progress`), `cancel_database_export`, `clear_database_export_cancellation`, `rollback_manual_transaction` (ends the snapshot). File dialog via `plugin-dialog`.
- Persisted keys: -
- Notes: 1,071 lines. Plan builders and terminal-state polling are in `lib/export/databaseExport.ts` (`buildAllDatabaseExportPlan`, `runDatabaseExportUntilTerminal`, `runWithDatabaseBackupSnapshot`). Success message includes failed-object count and points to `-- ERROR` comments in the file. Failures that look like query timeouts show the change-timeout hint.

### components/export/ExportProgressDialog.vue
- Purpose: Progress dialog for a single table/query-result export started from the data grid.
- User actions: Minimize to background; Cancel; "Open containing folder"; "Change query timeout" (on timeout errors); Close. States "Fetching data from database...", "Writing to file...", "Export completed!", "Export failed", "Export cancelled.", "N / M rows".
- Shortcuts: -
- Context menu: -
- Backend calls: `reveal_path_in_file_manager`.
- Persisted keys: -
- Notes: Emits `cancel`, `minimize`, `changeQueryTimeout`, `update:open`. Imported only by `components/grid/DataGrid.vue` (async). Progress comes from `table-export-progress` / `query-result-export-progress` through `useExportTracker`.

### components/export/ExportProgressPopover.vue
- Purpose: Toolbar popover "Background Tasks" listing all tracked tasks (table export, database export, SQL file execution, data transfer, multi-database execution, schema compare, data compare, scheduled backup).
- User actions: Open task (navigates to the owning dialog); "Open containing folder"; Cancel; Remove (delete task); "Clear finished"; "Show N more" / "Show less"; "Failure details (N)" expander with "Copy failure details" (toast "Failure details copied"); failed-tasks badge tooltip "N background tasks failed".
- Shortcuts: -
- Context menu: -
- Backend calls: `reveal_path_in_file_manager`; cancel goes through `useExportTracker.cancelTask` (`cancel_database_export`, `cancel_sql_file_execution`, `cancel_transfer`, `cancel_table_export`).
- Persisted keys: -
- Notes: Mounted by `AppToolbar.vue`. Row titles: "SQL file: {name}", "Data transfer: {name}", "Multi-database execution: {name}", "Schema compare: {name}", "Data compare: {name}". Failure text built by `components/export/failureDetailCopyText.ts`.

### components/export/SqlInsertModeDialog.vue
- Purpose: Prompt for SQL INSERT export mode, shown programmatically by `showSqlInsertModeDialog` (creates a Vue app instance on demand).
- User actions: Choose "Batch append" or "One row per statement"; optionally "Split SQL export into a ZIP archive" with "Maximum size per SQL part (MB)"; Cancel; Confirm.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Emits `confirm(options)` / `cancel`. Used by `ObjectBrowser.vue` and `composables/useDataGridExport.ts`; the split option is offered only for table-data context (`allowSplit`). The helper lives in `lib/export/sqlInsertMode.ts`.

### components/export/XlsxHeaderDialog.vue
- Purpose: Prompt for XLSX export options, shown programmatically.
- User actions: Header format: "Use column names as headers", "Use column comments as headers", "Use column names and comments as headers"; "Include filters" (auto-filter); Cancel; Confirm.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Emits `confirm(options)` / `cancel`. Used by `ObjectBrowser.vue`, `composables/useDataGridExport.ts`, `composables/useSidebarTreeExportRuntime.ts`; the file itself is written by `export_query_result_xlsx` / `export_query_results_xlsx`.

---

## components/transfer

### components/transfer/DataTransferDialog.vue
- Purpose: Copy structure and/or data between two connections/databases with saved, foldered transfer tasks, as a background task.
- User actions: Left pane `TransferTaskTree` (saved tasks); Source (Source Connection searchable "Search connections...", Source Catalog for Doris-family, Source Database, Source Schema) and Target (same four) with "Swap source and target"; Objects tree (`ObjectSelectionTree`); Transfer content: "Structure and data" / "Structure only" / "Data only"; Target table handling: "Append (INSERT)" (or "Keep existing tables" for structure-only), "Overwrite (TRUNCATE + INSERT)", "Upsert (INSERT or UPDATE by PK)", "Rebuild structure and data (RENAME + CREATE + INSERT)" (renames existing target tables to backups, rebuilds, removes backups after success; "Rebuilding replaces the selected target tables..."); "Target table name case" (Preserve / Lowercase / Uppercase); "Quote target column names"; "Batch size"; Save config; "Save as task"; Start Transfer (opens "Confirm transfer": "Transfer N selected objects from A to B. Start now?"); ownership confirm ("Confirm ownership": Skip / Confirm); unsaved-change prompt (Discard); Cancel.
- Shortcuts: -
- Context menu: - (task tree menu is in `TransferTaskTree.vue`)
- Backend calls: `list_doris_catalogs`, `list_schemas`, `list_tables`, `list_objects`, `preview_transfer_ownership`, `start_transfer` (event `transfer-progress`) via `useExportTracker.startDataTransferTask`, `cancel_transfer`, `load_transfer_task_library`, `save_transfer_task_library` (via `stores/transferTaskStore.ts`).
- Persisted keys: - (task library is stored by the backend commands above)
- Notes: 1,493 lines. Guards: `confirmTransferWithProductionSafety`, `ensureReadOnlyWriteAccess`, and `findActiveOverlappingTransfer` ("Another transfer is already writing target table(s): ..."). Disabled reasons: "Non-table objects are not transferred in data-only mode", "Cross-database transfer supports sequences only (plain DDL; view query bodies cannot be translated)", "Rebuild is unavailable for data-only transfers...", "The selected target engine does not support rebuilding target tables." Object kinds depend on `lib/database/transferObjectKinds.ts` (same-family vs cross-family). Strategy mapping is in `components/transfer/transferStrategy.ts`; selection payload in `transferSelections.ts`. Rebuild requires a backend rebuild plan ("The backend did not provide a rebuild plan...").

### components/transfer/ObjectSelectionTree.vue
- Purpose: Searchable checkbox tree of transferable objects grouped by kind.
- User actions: Search ("Search object names..."); Select All / Deselect All per group; toggle objects; empty/loading states "No objects", "Loading...".
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: `v-model` is `Record<kind, string[]>`; emits `update:modelValue`, `update:search`.

### components/transfer/TransferTaskTree.vue
- Purpose: Tree of saved transfer tasks and folders with inline rename, drag/move and search.
- User actions: Search tasks ("Search tasks..."); New task; New folder / New subfolder; Open (load into the form); Duplicate (copy name via `nextTransferTaskCopyName`); Move to folder (submenu incl. Ungrouped); Rename (inline input, `Enter` confirm, `Escape` cancel); Delete (confirm "Delete transfer task ..." / "Delete ... and all transfer tasks inside it?"); name-conflict error "\"{name}\" already exists in this location".
- Shortcuts: `Enter` confirm rename, `Escape` cancel rename.
- Context menu: Empty area: `New task`, `New folder`. Folder: `New subfolder`, `Rename`, `Delete`. Task: `Open`, `Duplicate`, `Move to folder` (folder list + `Ungrouped`), `Rename`, `Delete`.
- Backend calls: via `stores/transferTaskStore.ts` (`load_transfer_task_library`, `save_transfer_task_library`).
- Persisted keys: -
- Notes: Emits `select(task)` (parent may veto when dirty), `newBlank`, `update:selectedTaskId`.

---

## components/diff

### components/diff/SchemaDiffDialog.vue
- Purpose: Four-step schema comparison and deploy wizard (config -> compare -> result -> deploy review) with forward and rollback SQL.
- User actions: Title "Compare Schemas"; maximize/restore; resizable dialog and split panes; Config step (`SchemaDiffConfigStep`); Compare; progress phases ("Reading source and target database objects...", "Reading source database table structures", "Reading target database table structures", "Reading other database objects...", "Analyzing schema differences...", "Generating comparison result..."); result tabs "Tables (N)" and "Routines (N)"; object tree grouped by operation (Create / Modify / Delete) with group and per-object selection; DDL panel for the selected object; routine list with source/target DDL view and Copy source DDL / Copy target DDL ("Routine sync/deploy is not available yet. Compare definitions here and copy DDL to apply manually."); "Compare again"; Previous; "Next (Review Deploy)" / "Next (Review routine deploy)"; rename-candidate confirmation (detected renames with similarity); Final Confirmation dialog (Target Server, Database Version, Target Database, Target Schema, per-operation counts, destructive-statement list, Cancel, Confirm Deploy); deploy result dialog (Deploy Successful / Deploy Failed / Rolled Back / Partially Deployed with executed/affected counts, Back to Result, Close); save/load config prompts ("Please enter config name:", Config saved, Config deleted).
- Shortcuts: -
- Context menu: -
- Backend calls: `prepare_schema_diff` (via `useSchemaDiffSession`), `generate_schema_sync_plan` (re-run when the selection changes to regenerate forward and rollback SQL), `list_tables`, `get_table_ddl`, `get_columns`, `list_indexes`, `list_foreign_keys`, `list_triggers`, `list_functions`, `list_sequences`, `list_rules`, `list_owners` (metadata load in `lib/schema/schemaDiffMetadataLoad.ts`, `composables/useSchemaDiffSession.ts`), `get_object_source`, `execute_query`, `execute_script_with_2pc` (deploy). Deploy runs under the production guard (label "Schema diff").
- Persisted keys: `dbx-schema-diff-size`, `dbx-schema-diff-splitpanes-v2`, `dbx-schema-diff-configs`, `dbx-schema-diff-history` (the last two through `composables/useSchemaDiffConfig.ts`).
- Notes: 1,612 lines. Rollback completeness: the plan returns `rollbackSyncSql`, `rollbackCompleteness` (`"complete"` | `"incomplete"`) and `missingRollbackObjects` (`kind`, `name`, `table?`, `reason`). When incomplete, switching to Rollback mode, `handleExecuteScript`, `handleDeploy` and `onConfirmDeploy` all refuse with "Rollback SQL is incomplete (missing objects). Execution is blocked." (a native rewrite must block at every one of those four points). Destructive statements are detected (`destructiveStatements`) and passed as `destructiveConfirmed` to `execute_script_with_2pc`. Deploy result status values are `committed`, `mixed`, `rolled_back` mapped by `lib/schema/deployTxResult.ts`. Compare options (`SchemaDiffCompareOptions`) are listed in `SchemaDiffOptionsPanel.vue`. Step state: `step` = `"config" | "compare" | "result" | "deploy-review"`. Routine compare is supported only for MySQL, SQL Server, and PostgreSQL-family on both sides and deploy of routines is deferred.

### components/diff/SchemaDiffConfigStep.vue
- Purpose: Config step of the schema diff wizard: source and target pickers, table/routine selection and mapping, saved configs.
- User actions: Source and Target Connection ("Search connections..."), Database, Schema; read-only Info (Connection type / name, Host, Port, Server Version); "Compare tables" switch; table selection ("Compare all tables" / "Choose tables..." via `TableMultiSelect`) with note "Comparing all tables (after regex filters)..."; Target table matching (Status, "Select target table", "Search target tables...", "N/M tables matched", warnings "N selected source table(s) have no target mapping", "This target table is already used by another source table"); "Compare routines" switch with routine selection and same-name matching; "Ignore comment differences"; Recent Configs select; Save config / Load config; Options (opens `SchemaDiffOptionsPanel`); Field Mapping (opens `FieldMappingDialog`); Compare.
- Shortcuts: -
- Context menu: -
- Backend calls: `list_objects`, `list_databases`, `list_schemas`, `execute_query` (server version lookup).
- Persisted keys: - (recent configs are persisted by the parent through `useSchemaDiffConfig`)
- Notes: Emits many `update:*` events (`sourceConnectionId`, `sourceDatabase`, `sourceSchema`, `targetConnectionId`, `targetDatabase`, `targetSchema`, `ignoreComments`, field mapping, table mappings). Routine compare disabled message "Procedure/function compare requires the same supported dialect on both sides (MySQL, SQL Server, or PostgreSQL-family)." and a limit warning when the schema has too many routines for unrestricted compare.

### components/diff/SchemaDiffOptionsPanel.vue
- Purpose: Compare options panel (checkbox tree from `lib/schema/schemaDiffOptions.ts` per database type, table regex filter, advanced and batch sections).
- User actions: Toggle compare items (tables, primary keys, foreign keys, unique keys, checks, exclusions, views, functions, indexes, sequences, triggers, rules, owners, cascade delete, sequence last values, compare column order, ignore table/column name case; availability depends on dialect); "Only compare matched tables" regex, "Skip matched tables" regex, "When both match" (Exclude wins / Include wins), Table filter help; Advanced: "Detect renames", "Rename threshold", "Compatibility threshold", "Source dialect" / "Target dialect" (auto or explicit); Batch: "Table patterns (comma-separated)"; Cancel; Done.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Emits `update:options`, `close`. Regexes match the full table name and must not be written as `/.../`.

### components/diff/SchemaDiffObjectTree.vue
- Purpose: Result tree of differing objects grouped by operation with selection checkboxes.
- User actions: Expand/collapse operation group; select group; select object (affects generated deploy SQL); click an object to view its DDL compare; columns Source object, Operation, Target object; "N selected of M".
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Emits `toggleGroup`, `toggleGroupSelection`, `toggleObjectSelection`, `selectObject`. Includes `Table options` object kind.

### components/diff/SchemaDiffRoutineList.vue
- Purpose: List of differing routines (procedures/functions) with selection and a diff view action.
- User actions: Toggle selection; activate a row to view the diff (shows differences "+added -removed ~modified"); "No differences found" empty state.
- Shortcuts: `Enter` / `Space` on a row activates it.
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Emits `toggle-selection`, `view-diff`.

### components/diff/SchemaDiffDdlPanel.vue
- Purpose: Right pane of the result step: DDL comparison, deploy script, rollback comparison and dependency graph for the selected object.
- User actions: Tabs "DDL compare", "Deploy script", "All deploy scripts", "Rollback Comparison"; Source DDL / Target DDL side-by-side diff; Forward SQL / Rollback SQL toggle (rollback blocked with the banner "Rollback is incomplete — missing trigger/table DDL. Fix missing objects before executing." when incomplete); "Compatibility Warnings"; "Dependency graph" (depends on / depended by, drawn with `DiffSvgConnector`); Copy; "Execute all".
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Emits `executeScript`, `update:deploySqlMode`. Locates changed lines with `lib/schema/schemaDiffDdlLocate.ts` / `schemaDiffHighlight.ts`.

### components/diff/SchemaDiffDeployStep.vue
- Purpose: Deploy-review step: final SQL script, mode switch and deploy trigger.
- User actions: Mode "Deploy" / "Rollback"; edit the script text; "Copy Script" ("Copied to clipboard"); "Export .sql" (file save, "Export successful"); "Deploy to Server"; Back to Result; Cancel; banners "N destructive operation(s) detected; explicit confirmation is required", "Compatibility warnings: N", "Rollback is incomplete — missing trigger/table DDL..."; "N selected of M"; renamed-object count; embeds `ImpactReportPanel`.
- Shortcuts: -
- Context menu: -
- Backend calls: - (parent runs `execute_script_with_2pc`); Export .sql uses `lib/export/saveTextFile.ts` (file dialog).
- Persisted keys: -
- Notes: Emits `update:deploySql`, `update:deploySqlMode`, `back`, `deploy`.

### components/diff/FieldMappingDialog.vue
- Purpose: Dialog hosting the cross-database field type mapping editor.
- User actions: Edit mappings (via `FieldMappingPanel`); Clear; Import (JSON, warns on source/target type mismatch "The imported mappings were exported for A -> B, but the current comparison is C -> D..."); Export (JSON); Done. Messages "Field mappings imported successfully", "Failed to import field mappings. Please check the JSON format."
- Shortcuts: -
- Context menu: -
- Backend calls: - (file dialog/blob for import/export)
- Persisted keys: -
- Notes: Emits `update:open`, `save(entries)`. `FieldMappingEntry` is `{ sourceType, targetType, paramStrategy, customParams? }`.

### components/diff/FieldMappingPanel.vue
- Purpose: Editable table of source type -> target type mappings used when comparing across different database types.
- User actions: Built-in Preset select (`lib/fieldMappingPresets.ts`: `mysql-to-dameng`, `mysql-to-postgresql`, `mysql-to-oracle`, and their reverses); Auto-Generate; Add Mapping; per row Source Type, Target Type (searchable from the target dialect's data types), Param Strategy (Preserve / Strip / Custom with "e.g. (100)"); remove row; message "Source and target are the same database type. Field mapping is only needed when comparing across different database types."
- Shortcuts: -
- Context menu: -
- Backend calls: `list_data_types`.
- Persisted keys: -
- Notes: Emits `update:mappings`.

### components/diff/ImpactReportPanel.vue
- Purpose: Displays an impact analysis (overall risk, DDL risk, recommended strategy online/lazy/offline/batch, estimated duration, maintenance window, reversibility, lock analysis, warnings) inside the deploy step.
- User actions: - (display only; i18n keys `impact.*` are not all present in `en.ts`, resolved dynamically)
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Imported by `SchemaDiffDeployStep.vue`; the report data comes from the sync plan result when the backend provides it (could not verify which backend field populates it).

### components/diff/DiffSvgConnector.vue
- Purpose: SVG line connector between the source and target DDL panes for matched changed lines.
- User actions: -
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Pure presentation, imported by `SchemaDiffDdlPanel.vue`.

### components/diff/TableMultiSelect.vue
- Purpose: Searchable multi-select list of tables with Select all / Deselect all.
- User actions: Search ("Search tables..."); Select all; Deselect all; toggle table; "N/M selected"; "No tables available".
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Emits `update:modelValue`. Used by `SchemaDiffConfigStep.vue` and `DataCompareDialog.vue`; logic in `lib/diff/tableMultiSelect.ts`.

### components/diff/DataCompareDialog.vue
- Purpose: Row-level data comparison between source and target tables (single or batch) that generates and executes sync SQL.
- User actions: Source connection/database/schema pickers, "Source tables" selection (`TableMultiSelect`, "No tables available for compare"), swap source and target, Target table select (single mode) or automatic same-name matching in batch mode ("N/M tables matched", "Missing same-name target tables: ..."); "Key Columns" input (comma-separated; blank auto-detects primary keys per table); Compare Data; progress "Comparing {current}/{total}: {table}"; summary tables with Table / Status (Different / Same / Failed) / Details; per-kind row sections Added / Removed / Modified with "Select all {kind}", "Clear {kind}", "Clear all selections", preview-limit selector ("Preview N"), "Show all N" / "Show less"; "Plan: N inserts, N updates, N deletes, N statements"; Sync SQL tab with Copy SQL; Execute Sync (progress "Executing: current/total"; result "Succeeded N, failed N"); Close.
- Shortcuts: -
- Context menu: -
- Backend calls: `list_schemas`, `list_databases`, `list_tables`, `get_columns`, `build_data_compare_sync_plan`, `execute_batch`. Production guard label "Data compare".
- Persisted keys: -
- Notes: 1,139 lines. Errors: "Key columns must exist in both source and target tables", "Source and target tables do not have common columns to compare", "Select at least one key column". Tracks progress in `useExportTracker` (`addDataCompareTask`). Opened from the table context menu "Compare Data" and the toolbar More menu.

### components/diff/SchemaDiffConfigSelector.vue
- Purpose: Dropdown for managing named schema diff configs (new/rename/duplicate/delete/import/export).
- User actions: Select config; New Config; Rename Config; Duplicate Config; Delete Config; Export Config; Export All Configs; Import Config (from file or pasted text "Paste JSON config...").
- Shortcuts: `Enter` confirms rename.
- Context menu: -
- Backend calls: -
- Persisted keys: - (storage is in `useSchemaDiffConfig`: `dbx-schema-diff-configs`, `dbx-schema-diff-history`)
- Notes: NOT IMPORTED anywhere (config management in the wizard uses Recent Configs / Save config / Load config in `SchemaDiffConfigStep.vue` instead).

### components/diff/ConflictMatrix.vue
- Purpose: Table of rebase conflicts with resolve-with-source / resolve-with-target actions.
- User actions: Resolve with source; resolve with target (`conflictMatrix.*` keys, not present in the English locale).
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: NOT IMPORTED anywhere. Emits `resolveWithSource(objectName)`, `resolveWithTarget(objectName)`.

### components/diff/RebasePanel.vue
- Purpose: Baseline drift / rebase report panel (object count, auto-resolved, conflicts, current vs new baseline).
- User actions: Skip object; Overwrite baseline (`rebase.*` keys, not present in the English locale).
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: NOT IMPORTED anywhere. Emits `overwriteBaseline`, `skipObject(objectName)`.

### components/diff/OscStatusPanel.vue
- Purpose: Online schema change (OSC) progress panel.
- User actions: - (display: title, "no active OSC", estimated remaining; `osc.*` keys not in English locale)
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: NOT IMPORTED anywhere.

### components/diff/StrictTagAlertPanel.vue
- Purpose: Strict-tag violation alert list (file name, line number, tag name, suggestion).
- User actions: Register tag; Remove tag; Ignore (`strictTag.*` keys, not in English locale).
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: NOT IMPORTED anywhere. Emits `registerTag`, `removeTag`, `ignore`.

---

## components/diagram

### components/diagram/SchemaDiagramDialog.vue
- Purpose: Interactive ER diagram ("Relationship Diagram") of a connection/database/schema(s) built on `@vue-flow/core` with ELK auto-layout, draft/live table editing, layers, relationship modeling and auto-matching.
- User actions: Pick connection / database / schema or multiple schemas; Search tables, columns, keys; Table View vs Engineering ER mode; "Related Tables" vs "All Tables" scope; Auto Layout (`elkjs`, per-layer free/auto layout); drag nodes; pan (hold `Space` + drag) and wheel/pinch zoom; select a table or relationship to open the inspector; New table (draft); Sync to database; Model Relationships (manual add: source/target table and column, cardinality 1:1 / 1:N / N:1 / N:N, optional name, "Add relationship", "Remove relationship"); Match panel; Layers panel; Copy SQL (relationship join SQL, "No relationship SQL to copy" when empty); Export (SVG, PNG, JSON, DBML, Mermaid; each "{format} exported"); Refresh diagram (confirm "Refreshing reloads table metadata and resets the canvas layout and undo history. Saved modeled relationships are kept. Continue?"); zoom/fit controls; Undo/Redo; Fullscreen / Exit fullscreen; open a table from the diagram (emits `open-target`); progress "Reading relationships... loaded/total"; partial error "Skipped metadata for N tables that failed to load"; empty design hint "No tables yet. Create a layer and tables, edit fields in the inspector, then sync to the database."
- Shortcuts: `Mod+Z` undo; `Mod+Y` or `Mod+Shift+Z` redo; `Delete` / `Backspace` delete the selected table (draft: removes; live: marks for `DROP TABLE` on next sync); `Escape` closes the inspector; `Space` held enables pan. Ignored while typing in input/textarea/select/contenteditable.
- Context menu: - (node and edge interactions are click/hover; hovering an edge for 400 ms opens a relationship popover, see `RelationshipEdge.vue`)
- Backend calls: `list_databases`, `list_schemas`, `get_columns`, `list_foreign_keys`, `list_indexes`, `list_tables`; export writes through `lib/export/saveDiagramExport.ts` (file dialog `save` + `plugin-fs` `writeTextFile`/`writeFile`). Sync is delegated to `DiagramSyncDialog.vue`.
- Persisted keys: `dbx:diagram:relationships:v1:<connectionId>:<database>:<schema>` (this component), plus via libs `dbx:diagram:draft-tables:v1:...`, `dbx:diagram:layers:v1:...`, `dbx:diagram:positions:v1:...`, `dbx:diagram:live-patches:v1:...`, `dbx:diagram:match-confirms:v1:...`, `dbx:diagram:match-ignores:v1:...`, `dbx:diagram:match-rules:v1:...`, `dbx:diagram:match-enabled` (see `persisted-keys.md`).
- Notes: 2,392 lines, summarized; read in full for keyboard, storage, export and relationship paths. Rendering helpers: `lib/diagram/vue-flow-adapter.ts`, `elk-layout.ts` (`computeLayout`, `computeLayoutWithLayers`), `edge-obstacle-router.ts` (orthogonal routing around table/layer rects), `layout-manager.ts`, `layer-store.ts`, `graph-store.ts`, `ltr-auto-layout.ts`, `engineeringDiagram.ts`, `cardinality.ts`, `erDiagram.ts`. Card geometry constants in `diagram-constants.ts` (`CARD_WIDTH` 360, header 44, row 24, `GAP_X` 80, `GAP_Y` 60). Export formats in `lib/export/diagramFormats.ts` / `diagramSvgExport.ts`. Relationship kinds: Foreign key (read-only), Custom (modeled, stored locally), Inferred (auto-matched). Matching (`match-engine.ts`, `match-strategies.ts`): naming convention (`<table>_id` -> `<table>.id`, snake-case/partial name match) and type signature, confidence High / Medium / Low. Live tables can only gain columns (ALTER ADD), mark columns for drop, or be marked for DROP TABLE; indexes of live tables are edited in the structure editor.

### components/diagram/DiagramToolbar.vue
- Purpose: Top toolbar of the diagram dialog.
- User actions: Connection select, database select, schema select (`DiagramSchemaSelect`), search box "Search tables, columns, keys...", Table View / Engineering ER switch, New table, Sync to database, Model Relationships, Layers, Auto Layout, Copy SQL, Related Tables / All Tables scope, counts ("N tables", "N relationships", "N matches", "N modeled"), Export menu (SVG, PNG, JSON, DBML, Mermaid), Refresh diagram, Zoom out / Zoom in, Fullscreen / Exit fullscreen. Disabled states "Creating tables is not supported for this database", "Table structure sync is not supported for this database".
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Emits `set-connection`, `set-database`, `set-schema`, `set-selected-schemas`, `update:table-search`, `set-diagram-mode`, `toggle-match-panel`, `toggle-layers-panel`, `copy-join-sql` and others for each button.

### components/diagram/DiagramSchemaSelect.vue
- Purpose: Schema picker supporting multi-schema selection.
- User actions: Search schemas ("Search schemas..."); toggle schemas; "Entire database (All schemas)"; "N schemas selected"; "Clear selection"; "Only" (select only this schema).
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Emits `update:selectedSchemas`.

### components/diagram/DiagramInspector.vue
- Purpose: Right-hand inspector for the selected table or relationship.
- User actions: Table: edit Table name; tabs Fields and Indexes; Fields: Add field, per field name, type ("Select or type..."), Length, Length unit, Default, Comment, nullable/PK, "Delete field", "Undo drop field"; live tables allow only add (ALTER ADD) or drop marking ("Add columns (ALTER ADD) or mark existing ones for drop (ALTER DROP), then sync. Editing existing column types remains in the table structure editor."); Indexes: Add index, Index name, UNIQUE, Columns (draft tables only; live tables: "Edit indexes for live tables in the table structure editor"); Delete draft table / Delete table (live: "Marks the table for DROP TABLE on the next sync. Undo via history if needed.", confirm "Mark this table for DROP TABLE when you sync to the database?"); badges "Drop table", "Pending changes". Relationship: kind badge (Foreign key read-only: "This relationship comes from a database foreign key and cannot be edited here.", Custom, Inferred); edit Source/Target table and column, Cardinality, Name; Save, Confirm, Ignore, Remove relationship (confirm "Delete this relationship?").
- Shortcuts: `Escape` closes (handled by the dialog).
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Emits `close`, `update-table`, `delete-draft-table`, `delete-live-table`, `update-relationship`, `remove-relationship`, `save-relationship`, and match confirm/ignore events. Dialect gating through `diagram-dialect-adapter.ts` (reuses `getTableStructureCapabilities`; ER does not own dialect SQL).

### components/diagram/LayerPanel.vue
- Purpose: Layer manager (groups of tables with lock/hide and per-layer layout mode).
- User actions: Add layer; rename layer (inline; `Enter` confirm, `Escape` cancel; validation: required, under 50 characters, allowed characters, unique); Lock layer (skip auto-layout inside) / Unlock; Hide layer / Show layer; Delete layer; focus layer on the canvas ("Layer is hidden — show it to focus on the canvas"); layout mode `free` / `auto` per layer (`layout-mode-changed`); add tables to a layer: tab "Select existing" (Select all, Clear, "Filter tables...", "Tables in other layers", "Add N selected") or tab "New table" (Table name, "Include default id primary key", Create); Remove from layer; Delete table.
- Shortcuts: `Enter` / `Escape` while renaming; `Enter` submits the new-table form.
- Context menu: -
- Backend calls: -
- Persisted keys: - (layers persist via `dbx:diagram:layers:v1:...` from `lib/diagram/layer-store.ts`)
- Notes: Emits `layer-changed`, `add-layer`, `layout-mode-changed`, `focus-layer`, `create-draft-table`, `delete-table`.

### components/diagram/MatchPanel.vue
- Purpose: Panel of inferred (auto-matched) relationships with confirmation workflow.
- User actions: Per match Confirm (after choosing cardinality 1:1 / 1:N / N:1 / N:N; hint "Confirm a match after choosing cardinality") or Ignore; Confirm all; Ignore all; Clear all; counters total / confirmed / pending / conflicts; confidence badges High / Medium / Low; empty "No inferred relationships".
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: - (confirms, ignores and rules persist via `lib/diagram/match-storage.ts`: `dbx:diagram:match-confirms:v1:...`, `match-ignores`, `match-rules`, `dbx:diagram:match-enabled`)
- Notes: Emits `confirm`, `ignore`, `confirm-all`, `ignore-all`, `clear-all`. `MatchRule` is `{ id, name, pattern, enabled, priority }`.

### components/diagram/DiagramSyncDialog.vue
- Purpose: Preview and execute SQL generated from draft/live diagram changes ("Sync to database").
- User actions: Review "N change(s) to sync (create / alter / drop)"; SQL preview ("Building SQL...", "No SQL yet"); Copy SQL; Execute ("Syncing..."); Cancel. Disabled reasons for unsupported create table / add column / drop column / drop table.
- Shortcuts: -
- Context menu: -
- Backend calls: `build_create_table_sql`, `build_table_structure_change_sql`, `build_drop_table_sql`, `execute_batch`.
- Persisted keys: -
- Notes: Emits `update:open`, `synced(tableNames)`. Reuses the structure-editor SQL builders.

### components/diagram/CreateDraftTableDialog.vue
- Purpose: Dialog to create a draft (not yet in the database) table in the diagram.
- User actions: Table name (validation "Table name is required", "A table with this name already exists"); Layer select ("No layer" option); "Include default id primary key"; Create (or `Enter`); Cancel.
- Shortcuts: `Enter` submits.
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Emits `update:open`, `create({ name, layerId, withDefaultId })`.

### components/diagram/ZoomControls.vue
- Purpose: Floating canvas controls.
- User actions: Undo; Redo; Zoom in; Zoom out; Fit view; Reset zoom.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Emits `undo`, `redo` (zoom handled through the vue-flow instance).

### components/diagram/TableNode.vue
- Purpose: Vue Flow node rendering a table card (header, columns with PK/FK markers and types) with connection handles.
- User actions: Double-click a card (emits `dblclick`, opens the table); select; drag.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Truncation limits `TABLE_NAME_MAX_CHARS` 40, `COLUMN_NAME_MAX_CHARS` 36, `COLUMN_TYPE_MAX_CHARS` 22.

### components/diagram/LayerNode.vue
- Purpose: Vue Flow background node drawing a layer rectangle with a Locked / Unlocked label.
- User actions: - (drag/resize via `ResizerHandle`)
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Position/size persist with the layer.

### components/diagram/RelationshipEdge.vue
- Purpose: Vue Flow edge drawing a cardinality-marked orthogonal relationship line routed around obstacles.
- User actions: Hover (after 400 ms shows detail popover/highlight, `EDGE_POPOVER_OPEN_DELAY_MS`); click selects and opens the inspector.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Stroke widths 1.6 idle / 3.5 hover; route offset 36; uses inject keys `DIAGRAM_HOVERED_EDGE_KEY` and `DIAGRAM_EDGE_OBSTACLES_KEY` (`edge-obstacle-router.ts`).

### components/diagram/ResizerHandle.vue
- Purpose: Drag handle used to resize side panels and layer nodes.
- User actions: Drag horizontally (emits `resize(delta)`).
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Pure presentation.

---

## components/lineage

### components/lineage/FieldLineageDialog.vue
- Purpose: Estimate where a column is referenced ("Field Lineage"): foreign keys, views, query history and same-name fields in other tables.
- User actions: View "Current Field"; filter by confidence All / Certain / Likely / Possible; filter by source including "Query History"; search ("Search tables, fields, views, or SQL snippets..."); "Open table" (emits `open-target`); "Copy name"; "Analyze Again"; Cancel while scanning; Close. Progress "Reading metadata done/total"; results "Showing shown/total results"; empties "No related lineage found", "No results match the current filters". Each row explains its basis (verified foreign key incoming/outgoing; view definition mentions table+field (likely) or field only (possible); history SQL mentions; same-name field).
- Shortcuts: -
- Context menu: -
- Backend calls: `list_tables`, `get_columns`, `list_foreign_keys`, `get_table_ddl` (view definitions), `load_history` (query history).
- Persisted keys: -
- Notes: Heuristic text matching in `lib/diagram/fieldLineage.ts`; no SQL parser. Emits `update:open`, `open-target`.

---

## components/admin

Admin tabs are routed from `ContentArea.vue`. Reachability in Lite: MySQL dashboard, PostgreSQL dashboard, process list, SQL Server trace, and the database users panel serve `sql`-category connections and are reachable. The Dameng (`dameng-users`, `dameng-roles`, `dameng-jobs`) and Xugu dashboard (`xugu-dashboard`) panels serve the `domestic` category, which `filterLiteConnectionOptions` does not offer for new connections, so they are only reachable through already-saved connections of those types. They are kept in this inventory as requested.

### components/admin/DatabaseUserAdmin.vue
- Purpose: Users & Privileges manager for MySQL-compatible and PostgreSQL-compatible connections (provider chosen by `resolveDatabaseUserAdminProviderForConnection`).
- User actions: Refresh; search ("Search user or host"); New User (wizard: Standard user "Grant only the databases and privileges selected below" vs Administrative user "Create an instance-level, high-privilege account" with a warning; Username, Host (MySQL), Password, "Allow login", Database access list with per-database presets Read/Write, Read Only, DDL Only, DML Only, Custom and table scope All tables / Specific tables (searchable table picker)); per user: Change Host, Change Password (New password / New Host), Disable Login / Enable Login (PostgreSQL), Lock / Unlock (MySQL), Drop User; Grants list; Privilege Editor (Grant scope: Database / Schema / Table / Role membership, Member role, Privileges, "Allow membership management (WITH ADMIN OPTION)", "Allow further grants (WITH GRANT OPTION)", Grant / Revoke); "Preview SQL" then "Apply SQL" with per-step results ("Skipped because a required previous step failed."); PostgreSQL steps for current and future objects (`ALTER DEFAULT PRIVILEGES`); Retry, Close result.
- Shortcuts: -
- Context menu: -
- Backend calls: `execute_query` (provider SQL from `lib/database/databaseUserAdmin.ts` for user list and grants), `list_databases`, `list_schemas`, `list_tables`, `execute_multi` (apply). Writes use the production guard (label "Database administration").
- Persisted keys: -
- Notes: 1,081 lines, summarized. All privilege logic is SQL generated client-side in `lib/database/databaseUserAdmin.ts` (`DatabaseUserIdentity`, `PrivilegeScope`, `grantsFromQueryResult`). The unsupported-connection text states "MySQL-compatible and PostgreSQL-compatible connections are supported." Uses `fetchNamespaceOptionsForConnection` and `useSqlHighlighter` for SQL preview.

### components/admin/ProcessListPanel.vue
- Purpose: Live session list ("Process List") with query cancel for MySQL-compatible, PostgreSQL, openGauss and KingbaseES (`lib/database/processListDrivers.ts`).
- User actions: Filter sessions; Auto-refresh interval (seconds, clamped by `clampInterval`, default `DEFAULT_REFRESH_SECONDS`); Refresh; sort by column; select sessions (checkbox, select eligible loaded sessions in the current filter); statement preview (Copy); per row "Cancel query" with confirm ("Cancel the running query for session {id} ({user})? The session will remain connected."); batch "Cancel selected queries (N)" confirm and summary ("Cancellation requests: N succeeded, N failed."); own session is protected ("You cannot cancel a query on your own session", tagged "you").
- Shortcuts: -
- Context menu: -
- Backend calls: `execute_query` (process list SQL), `execute_multi` (cancel statements). Guarded (label "Database administration").
- Persisted keys: - (sort/filter/interval restored via `useTabUiState`)
- Notes: Batch cancel only when the driver sets `supportsBatchCancel`. Load coordination in `createProcessListLoadCoordinator`.

### components/admin/MySqlDashboard.vue
- Purpose: MySQL server dashboard with live charts derived from `SHOW GLOBAL STATUS` deltas.
- User actions: Auto-refresh interval (Off or seconds); Refresh; KPI cards (Queries / sec, Connections, Threads running, Traffic in/out, Slow queries, Uptime, InnoDB hit rate); charts (Queries per second, Sessions per second, Network traffic /s, Commands per second); "Status variables" table with "Filter status variables".
- Shortcuts: -
- Context menu: -
- Backend calls: `execute_query` (`GLOBAL_STATUS_SQL`, `GLOBAL_VARIABLES_SQL` from `lib/database/serverDashboard*`).
- Persisted keys: - (via `useTabUiState`)
- Notes: Keeps up to `MAX_SAMPLES` samples in memory only.

### components/admin/PostgresDashboard.vue
- Purpose: PostgreSQL server dashboard from `pg_stat_*` views.
- User actions: Auto-refresh (Off or seconds); Refresh; KPI cards (Transactions / sec, Connections total/active/idle, Active queries, Cache hit rate, Deadlocks, Temp files, Uptime, WAL rate); charts (Server sessions, Block I/O read/hits, Tuples in fetched/returned, Tuples out, Transactions per second commit/rollback).
- Shortcuts: -
- Context menu: -
- Backend calls: `execute_query`.
- Persisted keys: - (via `useTabUiState`)
- Notes: Driver resolution through `resolveServerDashboardDriverForConnection`.

### components/admin/SqlServerActivityTracePanel.vue
- Purpose: SQL Server Extended Events activity trace (batches/RPC/optional statements) with polling and CSV export.
- User actions: choose Database; Event limit; Duration (min); toggle Statements (high overhead, captures statements inside stored procedures); Start; Pause polling / Resume; Stop; Clear events; Export filtered events as CSV (file save); filters Procedure or SQL text, Login, Client or host, Session ID; event table columns Time, Event, Procedure / SQL and parameters, Duration ms, CPU ms, Reads, Writes, Rows, Session, Login, Client, Database, Host, Result; select an event for detail; "Showing N / M events"; permission hint "Requires ALTER ANY EVENT SESSION and server-state viewing permissions".
- Shortcuts: -
- Context menu: -
- Backend calls: `list_databases`; polling runtime in `lib/sqlserver/sqlServerActivityTraceRuntime.ts` uses `execute_query` (create/read/drop the XE session) and `cancel_query`. CSV export via `lib/export/saveTextFile.ts` (file dialog).
- Persisted keys: -
- Notes: `normalizeSqlServerTraceDurationMinutes` and `normalizeSqlServerTraceMaxEvents` clamp inputs. Locale text lives in `i18n/locales/sqlServerTraceMessages.ts`.

### components/admin/DamengUserAdmin.vue
- Purpose: Dameng (DM8) user manager: users grouped by type, roles and system privileges.
- User actions: Refresh; New User (Username, User type (admin grants DBA, audit grants DB_AUDIT_ADMIN, security grants DB_POLICY_ADMIN), Password with DM8 policy hint, Default tablespace, "Lock account after creation"); search users; per user Change Password (New/Confirm password; disabled when not SYSDBA or self), Lock / Unlock, Drop User (system users protected); detail tabs Roles (Grant Role / Revoke Role, built-in and inherited-from badges) and System Privileges (Grant Privilege / Revoke Privilege; ANY-type privileges disabled when `ENABLE_DDL_ANY_PRIV=0`, with a SYSDBA hint); Preview SQL / Apply SQL.
- Shortcuts: -
- Context menu: -
- Backend calls: `execute_query`, `execute_multi` (helpers in `lib/database/damengPrincipalAdmin.ts`). Guarded (label "Database administration").
- Persisted keys: -
- Notes: Dameng-only (unsupported text "This page only supports Dameng database connections."). `domestic` category: unreachable for new connections in Lite.

### components/admin/DamengRoleAdmin.vue
- Purpose: Dameng role manager.
- User actions: Refresh; New Role (Role name e.g. APP_ROLE); search roles; Drop Role (built-in roles protected: "Predefined roles cannot be dropped or modified"); tabs Members (users granted this role; Grant to User; Revoke, system users protected) and System Privileges (Grant Privilege / Revoke Privilege, ANY privileges disabled when `ENABLE_DDL_ANY_PRIV=0`); Preview SQL / Apply SQL.
- Shortcuts: -
- Context menu: -
- Backend calls: `execute_query`, `execute_multi`.
- Persisted keys: -
- Notes: Dameng-only; `domestic` category.

### components/admin/DamengJobAdmin.vue
- Purpose: Dameng Agent job manager (SYSJOB environment).
- User actions: Refresh; Initialize Job Environment (shown when missing; "Job Environment Ready" when present); New Job (Job name, Description, Step name, SQL script, Schedule name, Schedule type Daily / Once, Start date, Start time, End time, Minute interval); search jobs; per job Run Now, Stop Current Run (only running jobs), Enable / Disable, Clear History, Drop; tabs Steps, Schedules, History; Preview SQL / Apply SQL.
- Shortcuts: -
- Context menu: -
- Backend calls: `execute_query`, `execute_multi` (SQL from `lib/database/damengJobAdmin.ts`). Guarded.
- Persisted keys: -
- Notes: Dameng-only; `domestic` category.

### components/admin/XuguServerDashboard.vue
- Purpose: Read-only Xugu server dashboard from system views.
- User actions: Auto-refresh (Off or seconds); Refresh; cards for Database version, Online nodes, Sessions (active/idle/executing/other), Active transactions, Lock waits (table-level), Cache & memory (data buffer pool used %, dirty pages, SGA, swap), Runtime & writes (disk read/write, WAL pending checkpoint, transaction ID span, free stores, data files), Locks & capacity (held locks and modes, tablespaces, media errors, DATA/TEMP free), Node status table (Node, Type, State, CPU load, Boot time, Rack, stores); partial-data warning when system views are not readable.
- Shortcuts: -
- Context menu: -
- Backend calls: `execute_query` (SQL in `lib/database/xuguServerStatus.ts`).
- Persisted keys: - (via `useTabUiState`)
- Notes: Xugu-only; `domestic` category.

---

## components/backup

### components/backup/ScheduledDatabaseBackupSettings.vue
- Purpose: Settings section for scheduled and one-time database backups, run history and restore.
- User actions: Add schedule / "Back up now" (one-time backup dialog "Run a one-time database backup..."); per schedule: Enable/Disable schedule, Back up now (Run now), Cancel backup, Edit, Delete (confirm "Delete schedule ... Existing backup files will remain in history."), status/next-run/"Keep N" retention display; schedule editor (Schedule name, Frequency Every few hours / Daily / Weekly, Interval (hours), Time, Day of week, "Keep latest runs", "Schedule enabled", `DatabaseBackupConfigFields`); Backup history with filters (connection, backup method All/Manual/Scheduled/One-time, status Completed/Failed/Cancelled), Select all filtered, Delete selected, per run: show files ("N files"), Rename backup, Show in file manager, Delete backup, progress; per file Restore.
- Shortcuts: -
- Context menu: -
- Backend calls: `list_databases`, `record_database_export_destination`, `database_export_destination_needs_confirmation`, `reveal_path_in_file_manager`; via `composables/useScheduledDatabaseBackups.ts`: `list_schemas`, `list_tables`, `execute_query` (`SHOW VARIABLES LIKE 'lower_case_table_names'`), `begin_database_backup_snapshot`, `export_database_sql` (event `database-export-progress`), `rollback_manual_transaction`, `cancel_database_export`, `clear_database_export_cancellation`, `delete_database_backup_files`. File dialog (`plugin-dialog` `open`, directory) for destination.
- Persisted keys: `dbx-database-backup-schedules`, `dbx-database-backup-runs`.
- Notes: 974 lines. The scheduler is a frontend `setInterval` in `useScheduledDatabaseBackups` (singleton), so backups only run while the app is open ("Scheduled backups run while DBX is open, including when it is minimized to the tray."); the native rewrite needs a Rust-side scheduler and the browser-storage records migrated. Supports MySQL and PostgreSQL connections only ("Create a MySQL or PostgreSQL connection before adding a backup schedule."). Cross-window sync listens to the `storage` event for the two keys. Restore sets `connectionStore.sqlFileSource = { connectionId, database, filePath }`, which opens the Execute SQL File dialog. Output is gzip-compressed SQL (`.sql.gz`).

### components/backup/DatabaseBackupConfigFields.vue
- Purpose: Reusable field group for a backup definition.
- User actions: Connection (searchable "Search connections..."); Destination directory (choose via `chooseDestination`); Output path template: "Run directory template" and "File name template" with variables `{schedule}`, `{date}`, `{timestamp}`, `{runId}`, `{database}` (help popover "Available variables"; validation messages for invalid relative path or file name; "Output path preview"); Compression (Gzip (.sql.gz)); Databases (All databases or searchable multi-select); Table scope (All tables and views / Include matches only / Exclude matches) with "Table name rules" (comma-separated; `*`, `?` and `schema.table`); Backup contents: Table structure (DDL), Table data (INSERT), Views / Procedures / Functions / Sequences, Add DROP TABLE IF EXISTS before DDL.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Emits `changeConnection`, `chooseDestination`, `toggleDatabase`, `update:allDatabases`, `update:tablePatternsInput`, `update:runDirectoryPattern`.

---

## components/codeSnapshot

### components/codeSnapshot/CodeSnapshotDialog.vue
- Purpose: Render SQL/code as a styled screenshot image (preview, copy as PNG, save PNG).
- User actions: Theme (Light / Dark); Window Controls toggle (traffic lights); Line Numbers toggle; Title (optional, e.g. "Query example"); Copy to Clipboard ("Copied"); Save PNG ("Saved"); Close; failure toast "Failed: {message}".
- Shortcuts: -
- Context menu: -
- Backend calls: none. Image rendering with `dom-to-image` (`domtoimage.toPng`) in `lib/codeSnapshot/codeSnapshot.ts`; clipboard via `@tauri-apps/plugin-clipboard-manager` `writeImage` (web: `ClipboardItem`); file via save dialog (`savePngDataUrlToFile`).
- Persisted keys: `dbx:code-snapshot-settings`
- Notes: Opened from `QueryEditor.vue` and `AiAssistant.vue`. A native rewrite should render the image natively (GPUI text layout to PNG) instead of a DOM snapshot.

---

## components/dolt

### components/dolt/DoltVersionControl.vue
- Purpose: Git-like version control UI for Dolt databases: branches/tags, commit graph, working tree, revision comparison and row diffs.
- User actions: Switch database; Switch branch; filter refs ("Filter branches and tags"); sections Branches / Tags; commit graph (Graph, Commit, Author, Date; lane drawing) with an "Uncommitted" row for the working tree (Staged N / Unstaged N); select a commit or ref to compare against the current branch ("Current comparison", "Swap comparison sides"); "Changed tables" list; row-level diff table with paging (`DoltDiffPagination`) and cell selection; cell detail dialog; Refresh; dialogs: Create branch (Branch name, source revision), Create tag (Tag name), Merge branch, Delete branch, Delete tag, Commit working tree (Commit message), Discard working tree changes; each shows an SQL preview and high-risk confirmation ("This is a high-risk operation. Confirm the target commit before continuing."); history operations Revert this commit and Hard reset current branch to this commit (SQL preview + confirmation).
- Shortcuts: `Enter` submits the branch/tag dialog and the commit dialog; `Ctrl`/`Cmd`+click on a ref, commit or the working-tree row adds it to the multi-revision selection (compare two revisions) instead of replacing it. Revision selector keys in `DoltRevisionSelector.vue`.
- Context menu: Branch (tree row or list row): `Compare with current branch`, `Switch to branch` (disabled when active or read-only), `Create branch`, `Create tag`, `Merge branch`, `Delete branch` (destructive; disabled for the active branch). Tag: `Compare with current branch`, `Create branch`, `Create tag`, `Delete tag` (destructive). Working tree row: `Stage all changes`, `Commit working tree`, `Discard working tree changes` (destructive). Commit row: `Compare with current branch`, `Copy commit hash`, `Create branch`, `Create tag`, `Revert this commit`, `Hard reset current branch to this commit` (destructive; disabled for the current HEAD). Diff cell: `Copy current value`, `Copy before value`, `Copy after value`, `View difference details`. All mutating items are disabled on read-only connections or while a mutation runs.
- Backend calls: `execute_query` for every operation: Dolt SQL procedures/tables `DOLT_ADD`, `DOLT_BRANCH`, `DOLT_CHECKOUT`, `DOLT_COMMIT`, `DOLT_MERGE`, `DOLT_RESET`, `DOLT_REVERT`, `DOLT_TAG`, `DOLT_LOG`, `DOLT_DIFF`, `DOLT_DIFF_SUMMARY`, and tables `dolt_branches`, `dolt_tags`, `dolt_status` (builders in `lib/dolt/doltVersionControl.ts`); `list_databases`; `close_client_connection_session` (releases the dedicated session used for branch checkout). Toasts include "Switched to branch {name}", "Working tree changes committed".
- Persisted keys: - (pane sizes and view state via `useTabUiState`)
- Notes: 2,068 lines, summarized from the template, menus and imports. Constants: left pane and main-top pane default/min/max sizes (`DOLT_LEFT_PANE_*`, `DOLT_MAIN_TOP_PANE_*`), diff default page size, metadata columns hidden from the diff. Checkout is session-scoped, so the dedicated connection session matters.

### components/dolt/DoltRevisionSelector.vue
- Purpose: Searchable revision (branch/tag/commit hash) combobox used in comparison.
- User actions: Type or pick a revision, commit with `Enter`.
- Shortcuts: `ArrowDown` / `ArrowUp` move through options, `Enter` commit, `Escape` cancel.
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Emits `commit(value)`.

### components/dolt/DoltDiffTable.vue
- Purpose: Grid rendering row diffs (before/after highlighting per cell).
- User actions: Resize columns (`column-widths-change`); click cell (`cell-select`); right-click cell (`cell-context-menu`); double-click or menu to open details (`cell-open-details`); empty state "No row changes were returned. The change may be schema-only."
- Shortcuts: -
- Context menu: Delegated to the parent (`diffCellContextMenuItems` in `DoltVersionControl.vue`).
- Backend calls: -
- Persisted keys: -
- Notes: Helper `lib/dolt/doltCellDiff.ts` supplies copy text and cell targets.

### components/dolt/DoltDiffPagination.vue
- Purpose: Paging bar for the diff table.
- User actions: Page back/forward, page-size select ("rows"), "Jump to page" input (`Enter` applies); "Total N rows", "Page N".
- Shortcuts: `Enter` in the page input.
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Emits `pageChange`, `pageSizeChange`.

### components/dolt/DoltCellDiffDialog.vue
- Purpose: Before/after comparison of a single cell value ("{table}.{column} difference").
- User actions: Comparison format (Auto / Raw; "Detected: {format}"); Copy before value; Copy after value; display NULL / "Row does not exist" / "Column does not exist"; fallback "Formatting failed; showing raw value: {message}".
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: JSON/other pretty-printing handled by `lib/dolt/doltCellDiff.ts`.
