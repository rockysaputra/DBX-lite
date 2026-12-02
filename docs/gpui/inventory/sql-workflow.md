# SQL workflow inventory

Area: `components/connection`, `components/sidebar`, `components/editor` (query editor, completion, snippets, SQL parameters, formatter, multi-statement and multi-database execution, query history, editor settings; the AI panel `AiAssistant.vue` and `AiAttachmentCard.vue` are inventoried in `workspaces-ai.md`), `components/grid`, `components/explain`, `components/chart`, `components/sql-file`, `components/ssh`. History and saved SQL: the history list is `components/editor/QueryHistory.vue` (below); the saved SQL library and SQL file tree panels live in `components/layout/SqlLibraryPanel.vue` and `SqlFilePanel.vue` (documented in `shell.md`).

Format: see `README.md`. Paths are relative to `apps/desktop/src/`. "Backend calls" are Tauri command names resolved from the `lib/backend/api.ts` wrapper to `lib/backend/tauri.ts` `invoke("...")`; where a component reaches the backend only through a store or composable, the store/composable is named and the commands are listed.

How this file was produced: component entries were derived by reading templates, handlers and the `lib/`, `composables/`, `stores/` code they use. Six files are too large to read line by line (`ConnectionDialog.vue` 9385 lines, `EditorSettingsDialog.vue` 9979, `DataGrid.vue` 14401, `QueryEditor.vue` 7921, `SidebarTreeRuntimeHost.vue` 6595, `AiAssistant.vue` 5716, plus `ConnectionTree.vue` 3004 and `TreeItem.vue` 1899); for these the user-visible surface (templates, menu builders, keyboard handlers, emits, commands, settings) was extracted and the long per-database-type form fields were summarized. Each such entry says so in Notes.

## Cross-cutting facts for this area

- **Shortcut ids and defaults** (`lib/editor/shortcutRegistry.ts`, `Mod` = Cmd on macOS, Ctrl elsewhere, user-rebindable via `EditorSettings.shortcuts`). Editor scope: `executeSql` `Mod+Enter`; `executeSqlInNewResultTab` `Mod+\`; `explainSql` `Mod+E`; `formatSql` `Shift+Mod+F`; `expandSelectStar` `Mod+Shift+X`; `toggleLineComment` `Mod+/`; `toggleBlockComment` `Shift+Alt+A`; `saveSql` `Mod+S`; `acceptCompletion` `Tab`; `triggerCompletion` `Alt+/`; `indentMore` unbound; `indentLess` `Shift+Tab`; `insertLineBelow` `Shift+Enter`; `joinLines` `Mod+J`; `duplicateLine` `Mod+D`; `deleteLine` `Shift+Mod+K`; `moveLineUp` / `moveLineDown` `Alt+ArrowUp` / `Alt+ArrowDown`; `copyLineUp` / `copyLineDown` `Shift+Alt+ArrowUp` / `Shift+Alt+ArrowDown`; `undo` `Mod+Z`; `redo` `Shift+Mod+Z`; `selectAll` `Mod+A`; `extendSelection` `Alt+W`; `addNextSelectionOccurrence` `Ctrl+G` (non-mac default is `Alt+J`, see registry comment); `selectAllSelectionOccurrences` `Ctrl+Mod+G` (non-mac `Ctrl+Alt+Shift+J`); `uppercaseSelection` `Shift+Alt+U`; `lowercaseSelection` `Shift+Alt+L`; `convertNamingStyle` `Shift+Alt+C`; `exPasteSqlInCondition` unbound; `toggleFold` `Mod+.`; `find` `Mod+F`; `replace` `Mod+R`; `sendSelectionToAi` `Mod+Shift+A`; `sqlIntentionActions` `Shift+Mod+Enter`. Grid scope: `editTableStructure` `Mod+Shift+D`; `copyCurrentRow` `Mod+D`; `deleteCurrentRow` `Delete`; `toggleTranspose` `Tab`; `goToColumn`, `goToFirstPage`, `goToPreviousPage`, `goToNextPage`, `goToLastPage` unbound. Sidebar scope: `copySidebarSelection` `Mod+C`; `pasteSidebarSelection` `Mod+V`; `editSidebarConnection` `Mod+E`; `openDataInNewTab` modifier-only `Alt` (hold while activating a table); `viewTableDdl` `Shift+Mod+D`. Search scope: `cancelSearch` `Escape`. Global ones used here: `refreshData` `F5`, `focusSearch` `Mod+F`, `toggleSidebar` `Mod+B`, `toggleResultsPane` unbound.
- **User-defined SQL shortcuts** (`EditorSettings.sqlShortcuts`: `{ id, label, shortcut, sql, enabled }`, `lib/sql/sqlShortcutActions.ts`): a template with the `${table}` token is run against the table selected in the sidebar. Conflicts with editor/global fixed shortcuts are detected.
- **Snippets** (`EditorSettings.snippets`: `{ id, label, prefix, body, enabled }`): built-ins in `lib/sql/sqlSnippetTemplates.ts` (`DEFAULT_SQL_SNIPPETS`): prefixes `sel`, `ins`, `upd`, `cte`, `join`, `case`, `ct`, `ex`, `nex`, `at`, `ci`, plus search-engine/Redis style `match`, `facet`, `m`, `tab`, `p`. Bodies are resolved per database type at completion time. Editing UI is the Snippets tab of the settings page; GitHub/Gitee snippet sync is in the Sync tab.
- **Executing SQL** (`composables/useSqlExecution.ts`, `stores/queryStore.ts`): `EditorSettings.executeMode` `"current"` (default; run the statement under the cursor or the selection) or `"all"`; `executeAllOnBlankLine`; `continueOnErrorOnBatch`. Safety chain before a run: (1) read-only connection write unlock (`ensureReadOnlyWriteAccess`, `stores/readOnlyUnlockStore.ts`, commands `connection_write_unlock_state`, `unlock_connection_writes`, `lock_connection_writes`); (2) Redis command safety (`classifyRedisCommandSafety`: blocked / confirm); (3) production gate (`assessProductionSql`, `stores/productionSafetyStore.ts`; production writes always ask, preference cannot suppress it); (4) dangerous SQL gate when `EditorSettings.confirmDangerousSqlExecution` (default true): statements starting with `DROP|DELETE|TRUNCATE|ALTER|UPDATE|MERGE|REPLACE` open `DangerConfirmDialog` (Elasticsearch / EasySearch / Meilisearch use per-request method/path rules); (5) SQL parameter dialog for placeholders; (6) the optional execution target picker. Query timeout `globalQueryTimeoutSecs` default 60 s; result row cap `queryResultMaxRows` default 100000 (enabled by default).
- **SQL parameters** (`lib/sql/sqlParameters.ts`, `sqlVariableSyntax.ts`, `sqlVariables.ts`): five placeholder syntaxes `?` positional, `:name` named, `${name}` shell, `#{name}` MyBatis (including `<foreach>` / `<where>` blocks), `@name` SQL Server; plus `@set name = value;` variable expansion. Each can be switched off per database type (`EditorSettings.sqlVariableSyntaxOverrides`, master switch `sqlVariableSubstitutionEnabled`, default on). Remembered values: `dbx-sql-parameter-history` (8 per name).
- **Manual transactions**: `EditorSettings.defaultTransactionMode` (`"auto"` default). In transaction mode the grid and editor use `begin_manual_transaction`, `execute_in_manual_transaction`, `commit_manual_transaction`, `rollback_manual_transaction` (via `stores/queryStore.ts`) and the grid's primary buttons read "Commit" / "Rollback" instead of "Save" / "Discard".
- **Persisted settings model**: almost every preference below is a field of `EditorSettings` (`stores/settingsStore.ts`, defaults in `DEFAULT_EDITOR_SETTINGS`), persisted through the desktop settings store (browser mode: `dbx-editor-settings`). Defaults worth knowing: `executeMode` current; `showStatementRunButtons` true; `showLineNumbers` true; `showCurrentStatementFrame` true; `showInsertValueHints` true; `autoAliasTables` true; `autoCloseBrackets` true; `completionTriggerMode` `"positional"` (others `"manual"`, `"require-prefix"`); `selectFirstCompletionOnOpen` true; `insertSpaceAfterCompletion` true; `sortCompletionColumnsAlphabetically` true; `wordWrap` false; `vimModeEnabled` false; `sqlSemanticDiagnosticsMode` `"auto"`; `fontSize` 13 (font `'Fira Code', 'Cascadia Code', 'Cascadia Mono', 'JetBrains Mono', monospace`); `pageSize` 100; `tableOpenPageSize` 100; `infiniteScroll` false; `dataGridRenderMode` `"canvas"`; `dataGridSearchMode` `"filter"`; `dataGridCopyExtractor` `"smart"`; `dataGridQuickEntry` false; `numericColumnRightAlign` true; `resultRunDisplayMode` `"tabs"`; `multiStatementDefaultView` `"result"`; `cellDetailPanelLayout` `"bottom"`; `sidebarActivation` `"single"`; `sidebarObjectDisplay` `"grouped"`; `clickTableNavigationTarget` `"data"`; `dataTabReuseMode`, `openTabsRestoreMode` `"all"`, `disconnectTabHandlingMode` `"close-tabs"`; `prefillNewQueryWithSelect` true; `formatSqlOnSqlFileSave` false.

---

## components/connection

### components/connection/CloudflareD1ConnectionFields.vue
- Purpose: Connection-form fields for Cloudflare D1 (HTTP API based SQLite).
- User actions: Edit "Account ID", "Database ID", "API Token" (masked); hint "The token needs D1 Read permission; writes, DDL, and imports also require D1 Write."
- Shortcuts: -
- Context menu: -
- Backend calls: - (values land in `ConnectionConfig`; connect/test goes through `ConnectionDialog.vue`)
- Persisted keys: -
- Notes: Embedded only by `ConnectionDialog.vue`. Validation message in the dialog: "Cloudflare Account ID, D1 Database ID, and API Token are required." The sidebar hides the database Set Default entry for `cloudflare-d1`.

### components/connection/ConnectionDialog.vue
- Purpose: Create / edit a connection: pick a database type, fill connection, TLS, tunnel and advanced settings, test, save and optionally connect.
- User actions: Type picker with icon view / list view toggle, category list ("Categories"), "Search database types", "No matching databases", Next; wizard tabs "Connection", "TLS/SSL", "Tunnel / Proxy", "Advanced"; "URL (optional)" with "Parse connection URL" (Enter applies; toast "Connection URL applied"; parse errors "Failed to parse connection URL: {message}"); fields Name ("auto-generated if empty"), Type, Color (palette plus custom color), Group, Host / Port / User / Password with "Save password" toggle (off = password kept only for this session and prompted on connect), Database, default schema; File path with "Browse" and "Create SQLite database" / "Create DuckDB file" file pickers, `:memory:`, SQLite encryption key ("SQLite Encryption Key"), "SQLite Extensions" (one per line, `path|entry point`), DuckDB / SQLite "Init Script"; Oracle service name / SID / TNS (TNS_ADMIN directory, `tnsnames.ora` picker); JDBC / JDBCX drivers (driver JAR paths, driver class, Maven bundle / local bundle pickers, "Allow high-privilege extensions"), Arrow Flight SQL, legacy JDBC URL; Redis standalone / sentinel / cluster; MongoDB URL vs fields; Elasticsearch direct vs Kibana mode; SQL Server driver mode auto / legacy; H2 profiles (h2, h2-v1, h2-v2, h2-v3, h2-custom) and file / TCP; Dameng builtin / custom driver; GBase 8s / 8a; OceanBase MySQL / Oracle mode; Cassandra truststore / keystore; Hive auth; GaussDB multi-host list; Spanner and Cloudflare D1 sub-forms; TLS: ssl toggle, CA certificate, client certificate and key, Kerberos principal / keytab / krb5.conf / JAAS pickers; Tunnel / Proxy tab: ordered transport layers (SSH, proxy, HTTP tunnel; add, remove, move, pick a saved tunnel profile, "Missing tunnel profile" warning), "Test SSH tunnel"; Advanced: connect / query / idle / keepalive timeouts with inherit-global toggles, read-only toggle, production marker plus "production databases" picker, "visible databases" picker (patterns like `%n1%`), visible schemas, show system schemas, notes, docs notes path, driver install (JRE + driver download with progress, cancel), "Update driver" hint, "Test Connection", "Save", copy connection URL. After a successful test the "Tested / Current configuration" panel shows server version and driver metadata (`DatabaseConnectionInfo`).
- Shortcuts: Enter in the URL field applies the URL; Cmd/Ctrl+A is kept inside the dialog (`preventDialogDocumentSelectAll`).
- Context menu: -
- Backend calls: `test_connection_with_info`, `test_connection`, `test_ssh_tunnel`, `connect_db`, `disconnect_db`, `connection_database_info`, `list_databases`, `list_schemas`, `redis_list_databases`, `list_installed_agents`, `list_installed_agents_local`, `is_agent_installed`, `install_agent`, `cancel_agent_install` (event `agent-install-progress`), `jdbc_plugin_status`, `install_jdbc_plugin`, `list_jdbc_drivers`, `list_jdbc_maven_bundles`, `list_jdbc_local_bundles`, `list_ssh_config_hosts`; saving goes through `stores/connectionStore.ts` (`save_connections`, `load_connections`, `save_connection_database_info`); tunnel profiles through `stores/tunnelProfileStore.ts`.
- Persisted keys: `dbx-connection-picker-view` (icon / list), `dbx-recent-connection-ids-v1`, `dbx-active-connection` (via store).
- Notes: Emits `connectStarted`, `connectSucceeded`, `connectFailed`, `openDriverStore`, `openTunnelProfileSettings`. In Lite builds (`VITE_DBX_LITE === "true"`) the picker is filtered by `filterLiteConnectionOptions` (README). Summarized, not read line by line (9385 lines, mostly per-database-type field blocks for MQ / Nacos / Consul / ZooKeeper / etcd / HBase / Meilisearch / Kafka and others that are excluded from Lite plus ~60 SQL / document types). A per-type field matrix must come from `lib/connection/*` helpers and `types/generated/connectionProfiles.ts` during the GPUI form design. `dbx-tile-selected` and `dbx-` strings found in the template are CSS classes, not storage keys. Also supports connection deep links (`lib/connection/connectionDeepLink`) and connection file import (`connectionFile`).

### components/connection/ConnectionErrorIndicator.vue
- Purpose: Small amber warning icon shown next to a connection when its last connect attempt failed.
- User actions: Click opens a popover "Last error" with a read-only selectable textarea (auto-selects on focus) and a "Clear" button that calls `connectionStore.clearConnectionError`.
- Shortcuts: -
- Context menu: -
- Backend calls: - (reads `connectionStore.connectionErrors[connectionId]`)
- Persisted keys: -
- Notes: Rendered by `sidebar/TreeItem.vue` and `layout/EditorToolbar.vue`. Hidden when there is no error. Tooltip is the "errorIndicatorHint" text.

### components/connection/ConnectionGroupBadge.vue
- Purpose: Grey pill showing the group name of a connection (max width 7rem, truncated, tooltip with the full name).
- User actions: -
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Label from `composables/useConnectionGroupLabel.ts`. Used by `sql-file/SqlFileExecutionDialog.vue` and `diagram/DiagramToolbar.vue`.

### components/connection/ConnectionPasswordPromptDialog.vue
- Purpose: Modal asking for a connection password when the connection has `save_password = false` (or the session credential is missing).
- User actions: Type the password (masked input); checkbox "Remember password" (for this session); buttons cancel / submit (labels `promptPasswordCancel` / `promptPasswordSubmit`); Enter submits. The dialog cannot be dismissed by Escape or an outside click (`escape-key-down` and `interact-outside` are prevented); only the Cancel button cancels.
- Shortcuts: Enter submits.
- Context menu: -
- Backend calls: - (queue lives in `stores/connectionPasswordPromptStore.ts`; the connection store then calls `connect_db`; `session_credential_status` and `forget_session_credential` are used by the sidebar "Disconnect and Forget Password" entry)
- Persisted keys: -
- Notes: Prompts are queued; the form resets for each new prompt.

### components/connection/ConnectionTreeSelect.vue
- Purpose: Searchable dropdown tree for choosing a connection (and groups), used wherever a connection must be picked.
- User actions: Type to filter (matching rows expand, groups collapse back after the search is cleared); click a group row to expand / collapse; click a connection row to select; arrow keys and Enter handled in `handleKeydown`.
- Shortcuts: Arrow keys, Enter, Escape (via `handleKeydown`).
- Context menu: -
- Backend calls: - (tree built by `lib/connection/connectionPickerTree.ts`)
- Persisted keys: -
- Notes: Emits `update:modelValue` and `update:open`. The list container id is `dbx-connection-tree-select-list` (a DOM id, not storage). Used by `sql-file/SqlFileExecutionDialog.vue`, `diagram/DiagramToolbar.vue` and `layout/EditorToolbar.vue`.

### components/connection/ReadOnlySessionControl.vue
- Purpose: Lock / unlock badge for connections marked read-only; temporarily unlocks writes for a limited time.
- User actions: Click the lock icon: if locked, request unlock (confirmation flow in `readOnlyUnlockStore.requestUnlock`); if unlocked, "Lock now". While unlocked shows the remaining time (`formatWriteUnlockRemaining`). Tooltip: "Read-only" badge text or "unlocked" plus "remaining {time}".
- Shortcuts: -
- Context menu: -
- Backend calls: `connection_write_unlock_state`, `unlock_connection_writes`, `lock_connection_writes` (via `stores/readOnlyUnlockStore.ts`)
- Persisted keys: -
- Notes: Only renders when `ConnectionConfig.read_only === true`. Refreshes the unlock state from the backend on mount and when the connection id changes. Props `compact` and `showLabel` change the layout.

### components/connection/SpannerConnectionFields.vue
- Purpose: Cloud Spanner connection fields.
- User actions: Toggle "Connection Mode": "Resource IDs" (Project ID / Instance ID / Database ID) or "Resource path" (`projects/my-project/instances/my-instance/databases/my-database`); hint that auth uses Application Default Credentials and a service account key file can be given as `credentials=/path/key.json` in URL Params.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Emits `change`. Path helpers in `lib/connection/spannerResourcePath.ts`. Validation: "Cloud Spanner project, instance, and database are required."

### components/connection/TunnelProfileManager.vue
- Purpose: Manage reusable SSH / proxy / HTTP-tunnel profiles (Settings > Tunnels tab), referenced from connections by `profile_id`.
- User actions: Add SSH / Add Proxy / Add HTTP Tunnel; select and edit a profile (Profile Name; SSH Host with `~/.ssh/config` alias autocomplete, SSH User, Login Method: Password / Private Key / Private Key + Password / Use ssh-agent / None, SSH Password, Key Path with "Browse", Key Passphrase, Agent Socket Path, "Expose tunnel to LAN", SSH Timeout seconds; Proxy Type / Host / Port / User / Password; HTTP tunnel: Tunnel Script URL, Tunnel Token, Tunnel Timeout seconds); "Test Target" (`host:port`, empty = endpoint check); Save; Delete.
- Shortcuts: -
- Context menu: -
- Backend calls: `list_ssh_config_hosts`; `load_tunnel_profiles`, `save_tunnel_profiles`, `test_tunnel_profile` (via `stores/tunnelProfileStore.ts`)
- Persisted keys: -
- Notes: Edits apply to every connection using the profile on its next connect. Host fingerprint prompts are handled by `ssh/SshHostKeyPromptDialog.vue`. SSH password / passphrase handling in profiles is in `lib/connection/tunnelProfiles.ts` (not read line by line).

---

## components/ssh

### components/ssh/SshHostKeyPromptDialog.vue
- Purpose: Global modal for SSH interactive prompts raised by the backend while a tunnel connects: unknown host key, changed host key, keyboard-interactive / verification code prompts.
- User actions: Unknown host: "Trust this host (remember this key for future connections)" with the fingerprint (`SHA256:`), key type and destination path; changed host key ("Host fingerprint has changed", shows saved fingerprint vs current, warns "Continue only if you are sure this host has actually changed"): "Continue" (session only), "Update and Continue" (replace the saved key), reject / cancel; file-host variant with "Remember this file host and digest" and worker digest; verification prompt: enter the response (masked) and "Verify" (Enter submits).
- Shortcuts: Enter submits the verification response.
- Context menu: -
- Backend calls: `ssh_prompt_ready`, `ssh_prompt_not_ready`, `resolve_ssh_prompt`; events listened: `ssh-prompt`, `ssh-host-key-notice`, `ssh-prompt-dismiss`.
- Persisted keys: -
- Notes: Listeners are installed before the backend is told it may emit prompts (events are not replayed). Mounted once at the app level (`layout/AppDialogs.vue`). Desktop only.

---

## components/sidebar

### components/sidebar/ActiveConnectionFilterButton.vue
- Purpose: Toggle button in the sidebar search row that limits the tree to currently connected connections.
- User actions: Click toggles "Show active connections only"; tooltip shows "Active connections: {count}".
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Emits `toggle`. State is held in `ConnectionTree.vue`.

### components/sidebar/ConnectionTree.vue
- Purpose: The sidebar tree: connections and groups at the root, then databases / schemas / object groups / tables / columns etc.; search, filters, pinning, drag reorder, multi-select, danger dialogs.
- User actions: Search box ("Search...", Clear) with options menu "Sort connections / Filter by type": sort connections manual / ascending / descending, search scope database / schema / table / view; Regex search toggle; Local search toggle ("Search only currently loaded sidebar objects without remote requests"); "Locate in sidebar" button (reveal the active tab's node); "Show active connections only" toggle; "Disconnect all active connections"; object-name "Filters..." dialog with "Include object name patterns" / "Exclude object name patterns" (SQL LIKE syntax: `%` any characters, `_` one character, case-insensitive; one pattern per line; Clear / Cancel / Save); empty state "No connections yet"; type-to-search while the pointer is over the tree (`sidebarTypeSearchNextQuery`); connection multi-select and group select; drag to reorder / move into groups; pin / unpin nodes; host for the sidebar danger-confirm dialog (`confirm` / `change` option checkboxes, optional text confirmation).
- Shortcuts: `copySidebarSelection` (`Mod+C`), `pasteSidebarSelection` (`Mod+V`), `editSidebarConnection` (`Mod+E`), `viewTableDdl` (`Shift+Mod+D`); `Escape` clears the search (`cancelSearch`); `Mod+F` focuses search (global `focusSearch`); arrow keys, `F2`, `F5` / `Mod+R`, `Delete` / `Backspace` are handled per row (see `SidebarTreeRuntimeHost.vue`).
- Context menu: Builds each row's menu by calling `sidebarTreeRuntime.buildContextMenu(node)` (items listed under `SidebarTreeRuntimeHost.vue`) and opens it through `CustomContextMenu`.
- Backend calls: `list_tables`, `connection_identifier_quote` directly; everything else via `stores/connectionStore.ts`: `load_connections`, `save_connections`, `connect_db`, `disconnect_db`, `check_connection_health`, `close_database_connection`, `list_databases`, `list_schemas`, `list_schema_infos`, `list_objects`, `list_object_statistics`, `list_database_storage`, `list_tables`, `get_columns`, `list_indexes`, `list_foreign_keys`, `list_triggers`, `list_constraints`, `list_partitions`, `list_subpartitions`, `list_extensions`, `get_custom_type_details`, `list_doris_catalogs`, `list_doris_catalog_databases`, `list_sqlserver_linked_servers` (+ `_catalogs`, `_schemas`), `document_list_databases`, `document_list_collections`, `redis_list_databases`, `redis_scan_keys_batch`, `redis_execute_command`, `load_schema_cache`, `save_schema_cache`, `delete_schema_cache_prefix`, `load_pinned_tree_node_ids`, `save_pinned_tree_node_ids`, `save_sidebar_layout`, `read_keychain_passwords`, `session_credential_status`, `forget_session_credential`, `list_installed_agents`, `is_agent_installed`, `install_agent`, `completion_assistant_search`, `list_completion_objects`.
- Persisted keys: `dbx-sidebar-table-name-filters`, `dbx-pinned-tree-nodes` (legacy), `dbx-active-connection`, `dbx:sidebar-table-search-index-manifest-v1` (backend schema cache), `dbx-sidebar-layout-monitor` (developer flag).
- Notes: Emits `open-settings`, `add-to-ai`. Settings: `sidebarActivation` ("single" click or "double" click activates), `sidebarConnectionSortMode`, `sidebarObjectDisplay` (grouped / simple), `sidebarTableSearchEnabled`, `sidebarTableSearchLocal` (default true), `sidebarGlobalSearchLocal`, `autoSelectActiveSidebarNode`, `sidebarBrowseObjectsOnDatabaseActivation`, `sidebarHiddenTablePrefixes`, `sidebarCopyTableNameSeparator` / `sidebarCopyTableNameIncludeSchema`, `sidebarObjectInfoMode`, `sidebarShowConnectionNotes`, `sidebarShowTooltips`, `sidebarAllowHorizontalScroll`, `sidebarIndent`, `sidebarFontSize`. Large-schema tree is virtualised (`composables/useFlatTree.ts`, `lib/sidebar/sidebarLayout*.ts`). Summarized: the 3004-line script was read for behavior, not line by line.

### components/sidebar/MongoIndexManagerDialog.vue
- Purpose: Manage the indexes of a MongoDB collection.
- User actions: List indexes ("Index", "Keys"); "Create Index", "Edit Index" (saving rebuilds: drops the old index and creates a new one), "Drop Index", "Refresh"; draft form: index fields (field name + type, "Add Field", "Remove"), name ("Generated automatically"), Unique, Sparse, Hidden, "Expire after (seconds)" (single-field only), "Partial filter", compatibility options (Background, Bucket size); read-only property view for the selected index.
- Shortcuts: -
- Context menu: -
- Backend calls: `list_indexes`, `mongo_create_index`, `mongo_drop_indexes` (via `lib/sidebar/mongoCollectionMutation.ts` / `runMongoSidebarMutation.ts`)
- Persisted keys: -
- Notes: Emits `closed`. Opened from the collection menu entry "Manage Indexes". Mongo is a Lite-available document type.

### components/sidebar/SidebarAsyncDialogError.vue
- Purpose: Fallback shown when a lazily loaded sidebar dialog chunk fails to load.
- User actions: -
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Pure presentational (15 lines); used by `sidebarAsyncDialogs.ts`.

### components/sidebar/SidebarAsyncDialogLoading.vue
- Purpose: Placeholder while a lazily loaded sidebar dialog chunk loads.
- User actions: -
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Pure presentational (12 lines).

### components/sidebar/SidebarListOptionsIcon.vue
- Purpose: Icon for the sidebar list-options menu button (sort / filter-by-type); shows a state dot when a non-default option is active.
- User actions: -
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Presentational. The menu itself is built in `ConnectionTree.vue` (`sidebarListOptionItems`: `sort:manual|asc|desc`, `scope:database|schema|table|view`).

### components/sidebar/SidebarLocateButton.vue
- Purpose: Button that scrolls the tree to the node of the active tab.
- User actions: Click "Locate in sidebar".
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Emits `locate`.

### components/sidebar/SidebarRegexToggleButton.vue
- Purpose: Toggle for regular-expression matching in the sidebar search ("Regex search": match names, comments and aliases with JavaScript regular expressions).
- User actions: Click toggles.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Emits `toggle`. Matching index in `lib/sidebar/sidebarRegexSearchIndex.ts`; `EditorSettings.regexMaxMatchCount` default 1000 applies to the grid, not here.

### components/sidebar/SidebarTreeItemDialogs.vue
- Purpose: Dialog host for tree-item actions.
- User actions: "Delete Connection" confirm; "New Group" (group name; Enter confirms) for "Move to New Group"; "Delete Group" confirm with checkbox "Also delete all connections inside the selected groups and their subgroups"; "Rename Object" (new name); Mongo "Rename" collection, "Clone as New Collection" (new collection name, Execute), "Create Index: {collection}" (fields with type, name, Unique, Sparse, ...).
- Shortcuts: Enter confirms rename / new-group dialogs; Escape cancels.
- Context menu: -
- Backend calls: - (the runtime host executes the mutation)
- Persisted keys: -
- Notes: Emits `closed`. Dialog state in `sidebarTreeDialogState.ts`; routing in `sidebarDialogControllerRouting.ts`. Summarized: the Mongo create-index form mirrors `MongoIndexManagerDialog.vue`.

### components/sidebar/SidebarTreeRuntimeHost.vue
- Purpose: Renderless component (template is empty) that holds all tree-node behavior: click / double-click / keyboard handling, loading children, building context menus and running object mutations (DDL, drop, rename, copy, export). Exposes `buildContextMenu`, `handleRowClick`, `handleRowDoubleClick`, `handleRowKeydown`, `openPrimaryVisibleFilter`, `openDataInNewTab`, `openDdlForSelection`, `requestPaste`, `toggleNode`.
- User actions: Everything in the context menus below; double-click opens the default view (data for tables, connect for connections, depending on `sidebarActivation`); hold the `openDataInNewTab` modifier (`Alt`) to open data in a new tab; drag a table to the editor to insert its reference (`lib/editor/queryEditorTableDrop.ts`).
- Shortcuts (row focused, not in an input): `Mod+V` paste tables (`pasteSidebarSelection`), `Mod+E` edit selected connection (`editSidebarConnection`), `Mod+C` copy selected names (`copySidebarSelection`), `ArrowUp` / `ArrowDown` move selection, `ArrowLeft` / `ArrowRight` collapse / expand (`sidebarTreeArrowAction`), `F2` rename, `Mod+R` or `F5` refresh selected node, `Delete` / `Backspace` delete selected object(s) (HBase tables use their own delete flow), `Shift+Mod+D` view table DDL (`viewTableDdl`), `Escape` exits connection multi-select.
- Context menu: Per node type (labels from `en.ts`; icons omitted). **Connection**: Cancel connecting (while connecting) / Disconnect / Disconnect and Forget Password (when a session credential exists) / Open Connection (when disconnected); Copy Name; copy-connection-URL submenu; New Query; Add to AI; Browse Databases; Instance Info (Redis); Query History (submenu of saved SQL for the scope, or "No related SQL"); Users & Privileges; Process List; Activity Trace (SQL Server); Server Dashboard; Dameng Users / Dameng Roles / Dameng Agent Jobs; Copy Final Proxy Port; Execute SQL File; Export All Databases; Database Backups; create database / schema / "Create Namespace" (Nacos); Move to Group submenu (Ungrouped, existing groups, "Move to New Group", "New Group..."); Refresh; "Choose visible namespaces" (Nacos); Edit Connection; Reveal in File Manager (file databases); Backup SQLite Database; Restore SQLite Database; Pin / Unpin; Delete connection. **Connection group**: Copy Name; New Connection; New Group...; Disconnect (group); Rename group (`F2`); Delete group (`Delete`). **Database / schema**: Copy Name; Refresh; Close Database Connection; copy URL; Browse Objects; New Query; Add to AI; Query History; Set Default / Clear Default Database; Set as Default Schema / Clear Default Schema; Edit Database Properties; Rename Database; Create Table; Import Data; Create Schema; Edit Comment; Execute SQL File; View Diagram; Docs; Search Database; Schema Filter (visible schemas); Data Transfer; Compare Schemas; Compare Data; Export Database (SQL / structure / data); Drop Database; Drop Schema (confirmation text for schema "Are you sure you want to drop schema ..."). **Table / view / materialized view**: Copy Name; View Data; View in New Tab; New Query; Add to AI; View DDL; View Dependencies; Edit View / View Source (views); Change open mode; Edit Structure; Rename; Generate SQL submenu (SELECT, INSERT, UPDATE, DELETE, DDL; views only SELECT and DDL); Query History; View Diagram; Import Data; Compare Data; Export Data submenu (CSV, JSON, SQL INSERT, XLSX); Export Structure; Copy Structure As (TSV for Excel, Markdown Table); Clone as New Table; Copy Table / Paste Table; Run VACUUM (SQLite / Postgres); Set AUTO_INCREMENT (MySQL); Truncate Table; Empty Table; Drop Table / Drop View; Refresh. **Column**: Copy Name; Edit Column; View Field Lineage; Drop (child object). **Index / foreign key / trigger**: Copy Name; Compile (Xugu); View Dependencies; Edit Index; Drop Index (Mongo indexes also). **Procedure / function / package / package body / type / sequence / event / job**: Execute Procedure; View Source; Compile; Compare Schemas; Rename; Copy Name; Copy DDL; Change open mode; View Dependencies; Drop Procedure / Drop Function; Event: Edit Object, View, Drop Object; job (Xugu): Enable, Disable, Run, Drop. **Group nodes** (Tables, Views, Events, Indexes, Extensions, ...): Create Table; Import Data; Paste Table; Create View; Create Event; MySQL object templates; Create Index / Drop All Indexes (Mongo); Manage Extensions...; Expand all; Filters...; Refresh. **Saved SQL root / file**: Paste SQL; Open SQL; Copy SQL; Export SQL; Rename SQL; Delete SQL. **Mongo / Redis / vector / Elasticsearch / DynamoDB / HBase nodes**: New Query; Browse Objects; Set Default / Clear Default Database; Data Transfer; Set Database Alias and Clear current DB (Redis); Drop Database; Mongo collection: View Data, New Query, Manage Indexes, Rename, Clone Collection, Import Data, Export Data, Drop Collection; Elasticsearch index: View Mapping, View Index Settings, View Index Stats, Clear Index Data, Rename; DynamoDB table: View Data; HBase table: View Data, View in New Tab, Delete table, Create Table. **Extension**: View Details, Copy Name. **Nacos namespace**: Open Connection, Edit Namespace, Refresh, Copy Name, Delete Namespace.
- Backend calls: `build_create_database_sql`, `build_duckdb_attach_database_sql`, `build_sqlite_attach_database_sql`, `build_create_schema_sql`, `build_drop_database_sql`, `build_drop_schema_sql`, `build_drop_object_sql`, `build_update_database_properties_sql`, `build_drop_table_sql`, `build_drop_table_child_object_sql`, `build_copy_table_data_sql`, `build_empty_table_sql`, `build_truncate_table_sql`, `build_mysql_auto_increment_sql`, `build_rename_object_sql`, `build_rename_database_sql`, `build_rename_database_preflight_sql`, `build_editable_object_source`, `build_routine_rename_object_source_statements`, `backup_sqlite_database`, `restore_sqlite_database`, `close_database_connection`, `connection_identifier_quote`, `vector_collection_detail`, `delete_saved_sql_file`, `get_columns`, `list_tables`, `list_databases`, `get_table_ddl`, `get_object_source`, `get_custom_type_details`, `execute_query`, `execute_script`, `execute_batch`, `execute_multi`, `mongo_drop_indexes`, `mongo_create_database`, `hbase_delete_table`; Tauri/window events `dbx-refresh-active-kv-browser`, `dbx-open-driver-store`.
- Persisted keys: `dbx-pinned-tree-nodes` (legacy, pinned ids go through `save_pinned_tree_node_ids`).
- Notes: Emits `rename-started`, `request-connection-rename`, `request-group-rename`, `request-saved-sql-rename`, `node-toggled`, `search-toggle`, `context-menu`, `open-ddl`, `open-elasticsearch-index-metadata`, `open-object-source`, `open-procedure`, `open-settings`, `open-data`, `open-visible-databases`, `open-visible-schemas`, `open-visible-nacos-namespaces`, `open-table-name-filters`, `add-to-ai`, `open-danger-dialog`, `open-dialog-controller`, `open-install-extension`, `open-extension-details`. Destructive actions (drop, truncate, empty) go through the sidebar danger dialog and, for production connections, the production gate. Menu items are filtered by capability (read-only connection hides destructive items; many entries only appear for specific `db_type`s). Summarized: 6595 lines; the menu builder (lines ~5280-6530), keyboard handler and command list were read, per-database mutation internals (`useSidebar*Runtime.ts` composables) were not.

### components/sidebar/TreeItem.vue
- Purpose: One tree row (recursive node renderer): chevron, icon, label, badges, inline rename, table-search control row, load-more row.
- User actions: Click / double-click (activation per `sidebarActivation`); chevron toggles; inline rename (Enter confirms, Escape cancels); "Cancel connecting"; connection multi-select checkbox ("Select connection" / "Deselect connection", "Deselect group", "Execution target group"); drag handle "Reorder pinned item"; table-search row: input (placeholder is the node label), "Clear table search", "Local search" switch ("Search the local table index without remote requests. Turn off to search remotely. Use refresh to build or update the index."), "Refresh local table index"; badges: default-database "Default", "filtered", read-only lock (`ReadOnlySessionControl`), group badge, error indicator, production marker; "load-more" rows load the next page.
- Shortcuts: Row keydown is delegated to `SidebarTreeRuntimeHost.vue` (list above).
- Context menu: Opens via `contextmenu` -> emits `context-menu(event, node)`; items come from `SidebarTreeRuntimeHost.vue`.
- Backend calls: - (all through the runtime host and `connectionStore`)
- Persisted keys: -
- Notes: Emits `rename-started`, `group-created`, `context-menu`. Layout constants in `lib/sidebar/sidebarTreeItemLayout.ts`; sticky headers when `stickyHeader`. Summarized: 1899 lines.

### components/sidebar/VisibleDatabasesDialog.vue
- Purpose: Choose which databases / Redis DBs / schemas of a connection appear in the sidebar.
- User actions: Search; wildcard include patterns (`%`, `_`, comma separated, "always shown"); "Select all", "Select search results", "Clear", "Show all"; per-item checkbox; "{selected}/{total} selected"; Cancel; Save.
- Shortcuts: -
- Context menu: -
- Backend calls: `list_databases`, `list_schemas`, `redis_list_databases`
- Persisted keys: -
- Notes: Writes `ConnectionConfig.visible_databases` and `visible_database_patterns`. Emits `update:open`. Opened by the connection "Browse" gear or `openPrimaryVisibleFilter`.

### components/sidebar/VisibleNacosNamespacesDialog.vue
- Purpose: Choose visible Nacos namespaces for a connection.
- User actions: Search, Select all, Clear, Show all, per-namespace checkbox, Cancel, Save; "Select at least one namespace, or use Show all to clear the filter."
- Shortcuts: -
- Context menu: -
- Backend calls: - (namespace list passed in by the caller)
- Persisted keys: -
- Notes: Nacos is excluded in Lite for new connections, but saved Nacos connections still load (README); keep only if the owner wants parity for legacy data.

### components/sidebar/VisibleSchemasDialog.vue
- Purpose: Choose visible schemas under a connection database ("Schema Filter").
- User actions: Search; "Select all", "Select search results", "Clear", "Show all"; "Show system schemas" switch; per-schema checkbox; "Select at least one schema, or use Show all to clear the filter."; Cancel; Save.
- Shortcuts: -
- Context menu: -
- Backend calls: `list_schemas`
- Persisted keys: -
- Notes: Emits `update:open`, `draft:save`, `draft:showAll`. Writes `ConnectionConfig.visible_schemas` (per database) and `show_system_schemas`. State helper `visibleSchemasDialogState.ts`.

---

## components/editor

(`AiAssistant.vue` and `AiAttachmentCard.vue` live in this directory but are inventoried in `workspaces-ai.md`.)

### components/editor/ColumnInfoPanel.vue
- Purpose: Side panel "Column Details" shown when a column name is clicked inside the SQL editor (table, type, nullability, default, comment).
- User actions: Close; click a column name to copy it (`copyText(col.name)`); shows "Table:", "Type", "Nullable" (Yes / No), "Default", "Comment"; "Loading...".
- Shortcuts: -
- Context menu: -
- Backend calls: - (data comes from `QueryEditor.vue` via `get_columns` / `get_sqlserver_column_metadata` / `get_table_comment`)
- Persisted keys: -
- Notes: Emits `close`. Triggered by the editor's `clickColumn` emit.

### components/editor/DangerConfirmDialog.vue
- Purpose: Confirmation before running dangerous SQL or confirm-level Redis commands.
- User actions: Read the (possibly truncated) statement; "Copy full text"; "Toggle word wrap"; checkbox "Do not ask again for dangerous SQL" (sets `confirmDangerousSqlExecution = false`); "Cancel"; "Execute"; "Cancel Query" when a run is already in progress (`cancel-running`). Truncation notice "Preview truncated: {characters} characters across {lines} lines omitted. Copy still includes the full text."
- Shortcuts: Enter / Escape per dialog defaults.
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Emits `confirm`, `cancel-running`. Title "Dangerous Operation". Trigger rule: `isDangerousSql` (regex `^\s*(DROP|DELETE|TRUNCATE|ALTER|UPDATE|MERGE|REPLACE)\b` per `;`-split statement, comments stripped) in `composables/useSqlExecution.ts`. Production writes use a separate dialog (`stores/productionSafetyStore.ts`) that cannot be suppressed.

### components/editor/DelimitedListDialog.vue
- Purpose: "Convert to Delimited List": turn the selected text (one value per line, or any delimiter) into a quoted list such as an SQL `IN (...)` body.
- User actions: Fields "Column delimiter", "Result delimiter", "Quote character", "Wrap at column", "Prefix text", "Suffix text"; live "Preview" ("Nothing to preview"); "Copy"; "Cancel"; "Confirm" (replaces the selection).
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: `dbx:delimited-list-settings`
- Notes: Emits `confirm`. Default options: column delimiter newline, result delimiter `,`, quote `'`, wrap column 80. Opened from the editor menu "Delimited List".

### components/editor/EditorSearchPanel.vue
- Purpose: In-editor find / replace panel (CodeMirror search).
- User actions: "Find" input; toggles "Case sensitive", "Regular expression", "In selection"; "Previous (Shift+Enter)", "Next (Enter)"; match status ("No results", "Selected {limit}/{total}", "Found {total} matches; selected the first {limit}."); "Select all matches (up to {limit})"; expand / collapse the replace row; "Replace" and "Replace All"; "Close (Esc)".
- Shortcuts: `find` `Mod+F`, `replace` `Mod+R`; `Enter` next match, `Shift+Enter` previous, `Escape` closes (Enter in the replace field replaces). Keymaps in `lib/editor/codemirrorSearchKeymap.ts`, `queryEditorSearchKeymap.ts`.
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Emits `open`, `close`. Query building in `lib/editor/editorSearchQuery.ts`, selection seeding in `editorSearchSelection.ts`. Labels taken from the template.

### components/editor/EditorSettingsDialog.vue
- Purpose: The settings page (mounted as `EditorSettingsPage` by `App.vue`): every user preference.
- User actions: Left category nav: Appearance, Editor, SQL Formatter, Navigation, Data, Database Backups (desktop only), Tunnels, Shortcuts, Snippets, Sync, AI, MCP, Security (web only), About; settings search; "Apply" footer on Editor / Formatter / Appearance / Navigation / Data / Shortcuts / Snippets tabs. Appearance: theme mode light / dark / system, palette (pearl, mist, graphite, cobalt, sage, amber, blush, vscode, idea, xcode, jetbrains, cursor, claude, custom), custom UI colors, corner style, UI font and UI scale, background image (pick, check, clear), editor theme and theme customizer, toolbar item visibility, tab layout / placement / grouping, app layout. Editor: font family and size (with live preview), line numbers, word wrap, vim mode, auto close brackets, current-statement frame, statement run buttons, execute mode, completion options (trigger mode, auto alias, select first, insert space, column sort), insert value hints, semantic diagnostics mode, confirm dangerous SQL, SQL variable syntaxes per database type, transaction mode, timeouts. SQL Formatter: `SqlFormatterSettingsPanel` plus "format on SQL file save". Navigation: sidebar behavior and sizes, tab restore, disconnect tab handling, data tab reuse, click-table target. Data: grid page sizes, row caps, infinite scroll, render mode, search mode, copy extractor, cell detail layout, type colors, column formatters, date-time formats, export batch size / CSV quote mode / row limit. Shortcuts: rebind every action in the registry (conflict detection) and custom `sqlShortcuts`. Snippets: add / edit / enable / delete. Sync: WebDAV (endpoint, username, remote path, remember password, secrets preference, test, upload, download, auto upload interval) and GitHub / Gitee snippet sync (provider, id, token, test, upload, download). AI: provider configs, default config, test connection, max agent turns, max retries, global instructions, prompt templates. MCP: install / uninstall MCP server for coding agents (Claude Code, Cursor, CodeBuddy Code, ZCode, TRAE, VS Code, Windsurf, Codex, DeepSeek Harness, OpenCode, Pi, Cherry Studio, Qoder), stdio vs HTTP transport, HTTP token rotate, access and permissions policy. About: app support info, updates.
- Shortcuts: Per-action capture fields in the Shortcuts tab (modifier-only capture for `openDataInNewTab`).
- Context menu: -
- Backend calls: `ai_test_connection`, `check_mcp_server_status`, `install_mcp_server`, `uninstall_mcp_server`, `load_mcp_http_server_settings`, `save_mcp_http_server_settings`, `mcp_http_server_status`, `rotate_mcp_http_server_token`, `forget_snippet_saved_token`, `forget_webdav_sync_secrets_passphrase`, `forget_webdav_saved_password`, `get_app_support_info`, `check_background_image`, `clear_background_image`, `save_background_image`, `load_max_agent_turns`, `save_max_agent_turns`, `load_max_retries`, `save_max_retries`, `save_webdav_sync_secrets_preference`, `save_webdav_saved_password`, `save_snippet_saved_token`, `save_snippet_sync_id`, `retry_snippet_legacy_cleanup`, `snippet_sync_download`, `snippet_sync_settings`, `snippet_sync_test`, `snippet_sync_upload`, `snippet_token_status`, `webdav_password_status`, `webdav_sync_download`, `webdav_sync_secrets_status`, `webdav_sync_test`, `webdav_sync_upload`, `list_installed_agents_local`, `delete_ai_config`, `set_default_ai_config`; settings persistence through `stores/settingsStore.ts` (`save_desktop_settings`, editor settings store).
- Persisted keys: `dbx-mcp-config-readonly`, `dbx-mcp-config-scope-connection`, `dbx-webdav-endpoint`, `dbx-webdav-username`, `dbx-webdav-remember-password`, `dbx-webdav-remote-path`, `dbx-webdav-auto-upload-enabled`, `dbx-webdav-auto-upload-interval-minutes`, `dbx-snippet-provider`, `dbx-snippet-id-`, `dbx-snippet-remember-token-`; window events `dbx:webdav-auto-upload-config-changed`, `dbx-mcp-status-changed`.
- Notes: Emits `update:open`, `check-updates`, `ai-config-deep-link-handled`. Overlaps with `components/settings` in `shell.md` (which hosts the page frame). Summarized: 9979 lines; the category list, tab structure and command list were read, individual control labels inside each tab were not enumerated (the `EditorSettings` field list in the cross-cutting section is the authoritative set). `dbx-choice-selected` and `dbx-editor-font-family` in the source are CSS class / DOM identifiers, not storage keys.

### components/editor/ExternalSqlFileChangeDialog.vue
- Purpose: Resolve conflicts when an externally opened `.sql` file changed on disk, was deleted, or save would overwrite newer content.
- User actions: Changed on disk: "Keep editor content" / "Load latest"; save conflict: "Cancel save", "Load external version", "Overwrite file"; file deleted: "Close tab", "Keep editing", "Save as...", "Recreate file".
- Shortcuts: -
- Context menu: -
- Backend calls: - (decision handled by `composables/useExternalSqlFileChanges.ts`; commands `read_external_sql_file`, `write_external_sql_file`, `save_external_sql_file`)
- Persisted keys: `dbx-external-sql-file-targets-v1` (via `lib/sql/externalSqlFileTarget.ts`)
- Notes: Emits `decide` with `keep | load | cancel | overwrite | close | saveAs | recreate`. Large files fall back via `useLargeSqlFileFallback.ts` (`externalSqlEditorMaxMb` default 64).

### components/editor/MultiDbExecuteDialog.vue
- Purpose: Run one SQL script against many databases / connections at once with a target tree and live progress.
- User actions: Pick an "Execution target group" or select targets manually (search "Search connections, databases, schemas...", tri-state checkboxes at connection / catalog / database / schema level, "Connection-level target", "Retry validation" for failed target checks, "Clear", "{count} selected", database type filter, availability states "Available" / "Type mismatch"); "Manage groups" (create, "Rename group", "Delete group", "Load group", targets count); "SQL preview"; during run: "Execution progress ({completed}/{total})", per-target Success / Failed / Skipped / Not executed with elapsed time, "Cancel batch", "Minimize to background", "Close".
- Shortcuts: -
- Context menu: -
- Backend calls: `execute_batch` (via `composables/useMultiDbExecution.ts`); event `query-batch-progress`; group persistence in `stores/sqlExecutionTargetGroupStore.ts`
- Persisted keys: `dbx-sql-execution-target-groups`
- Notes: Target groups are execution-only and do not change connection groups. Target selection logic in `composables/useMultiDbTargetSelection.ts`. Summarized: 1058 lines.

### components/editor/QueryEditor.vue
- Purpose: The CodeMirror 6 SQL editor: syntax highlighting per dialect, completion, diagnostics, hover, navigation, folding, execution gutter, vim mode, context menu.
- User actions: Type SQL with remote-metadata-aware completion (debounce 150 ms, remote latency budget 120 ms; tables, views, columns, routines, keywords, snippets; `completionTriggerMode`); semantic completion/diagnostics (`SEMANTIC_SQL_COMPLETION_ENABLED = true`; `sqlSemanticDiagnosticsMode`); signature tooltips and hover (table DDL preview when `showTableDdlHoverPreview`); Mod+click / click navigation on a table (`clickTableNavigationTarget`: data / DDL / structure) and columns (column info panel); drag a table from the sidebar to insert its reference; insert-value hints for `INSERT`; per-statement run buttons in the gutter (`showStatementRunButtons`) and statement markers (success/failure) via `statementExecutionMarkers`; current-statement frame (`showCurrentStatementFrame`); alias highlighting; SQL block folding; line numbers; word wrap; bracket auto-close; large-paste handling; multi-cursor and rectangular/batch column selection; IN-list paste conversion (`exPasteSqlInCondition`); intention actions popup (expand `SELECT *` wildcard, qualify / unqualify identifier, batch qualify) via `sqlIntentionActions`; format / compress SQL (formatter in `lib/sql/sqlFormatter.ts`); naming-style conversion; upper/lower case selection; line operations; vim mode (below); read-only editing when `readOnly`; execution error highlighting (`executionError`, `executionErrorSql`); search panel (`EditorSearchPanel`); delimited-list dialog; execution target picker; SQL parameter dialog; change preview (`previewChangesAvailable`, `build_dml_change_preview_sql`); per-tab editor state and undo history (`tabId`); scroll/selection restore.
- Shortcuts: All editor-scope ids listed in the cross-cutting section (`executeSql`, `executeSqlInNewResultTab`, `explainSql`, `formatSql`, `expandSelectStar`, `toggleLineComment`, `toggleBlockComment`, `saveSql`, `acceptCompletion`, `triggerCompletion`, `indentLess`, `insertLineBelow`, `joinLines`, `duplicateLine`, `deleteLine`, `moveLineUp/Down`, `copyLineUp/Down`, `undo`, `redo`, `selectAll`, `extendSelection`, `addNextSelectionOccurrence`, `selectAllSelectionOccurrences`, `uppercaseSelection`, `lowercaseSelection`, `convertNamingStyle`, `toggleFold`, `find`, `replace`, `sendSelectionToAi`, `sqlIntentionActions`); user `sqlShortcuts`; `Ctrl-[` exits vim insert mode; `Escape` handling in `queryEditorEscape.ts`. Vim mode (`EditorSettings.vimModeEnabled`, `@replit/codemirror-vim`, status bar on, highest precedence): all vim normal/insert/visual keys; `:w` / `:write` saves (dispatches `dbx-vim-save`, which runs `saveSql`).
- Context menu: Shown unless `hideExecutionControls`: "Execute selection" (when text is selected) or "Execute SQL" (QueryEditor.vue:568, 1998); "Execute SQL in new result tab" (2006); "Preview changes" (2012; disabled when no previewable DML statement is under the cursor); "Export" submenu with "Export current query result to CSV", "... to XLSX", "... to TXT" (2018-2028). On a table / view reference in the SQL (right-click on the name; `contextObjectMenuItem` QueryEditor.vue:1909-1942, item set chosen by `queryContextObjectActions` in `lib/sql/queryCursorTableTarget.ts:111`; items are disabled when no target resolves): tables or unknown type get "View Data", "Edit Structure", "View DDL"; views and materialized views get "View Data", "Edit View", "View Source", "View DDL". Then: "Expand SELECT *" (when the cursor is on a star); separator; Comment selection; Block comment selection; Format selection SQL; Compress selection SQL; Copy; Screenshot selection (code snapshot, QueryEditor.vue:2072); Cut; Paste; Send to AI; Uppercase selection; Lowercase selection; Convert naming style; Delimited list; Add next selection occurrence; Select all selection occurrences; separator; Find / Replace; Delete empty lines; separator; Select all. The intention popup (`Shift+Mod+Enter`, "Expand wildcard", "Qualify identifier", "Unqualify identifier", "Batch qualify identifiers") is a separate popup, not part of this menu.
- Backend calls: `connection_identifier_quote`, `get_columns`, `get_sqlserver_column_metadata`, `get_sqlserver_completion_context`, `list_indexes`, `get_table_comment`, `list_completion_objects`, `analyze_sql_references`, `build_dml_change_preview_sql`; execution itself runs in `stores/queryStore.ts` (`execute_query`, `execute_multi`, `cancel_query`, ...).
- Persisted keys: -
- Notes: Emits `update:modelValue`, `selectionChange`, `cursorChange`, `previewChangesAvailable`, `formatError`, `execute`, `executeInNewResultTab`, `explain`, `exportQuery`, `save`, `clickTable`, `viewTableData`, `viewTableDdl`, `editTableStructure`, `openObjectSource`, `clickColumn`, `closeColumnPanel`, `viewportChange`, `selectionStateChange`, `editorStateFlushed`, `sendSelectionToAi`. `dbx-vim-save` and `dbx-editor-selection-drop-cursor` are DOM event / class names, not storage keys. The AI assistant is inventoried in `workspaces-ai.md`. Editor themes in `lib/editor/editorThemes.ts` (customised by `ThemeCustomizerDialog.vue`). Summarized: 7921 lines; extension set, emits, menu and shortcuts were read, dialect-specific completion/diagnostic code (`lib/sql/*`, `lib/sql/semantic/*`) was not.

### components/editor/QueryHistory.vue
- Purpose: Query history side panel (right sidebar) with search, filters and restore.
- User actions: Title "History"; filter chips all / query / data_change / schema_change / failed; "Search history..."; time-range popover ("Time range": start/end date, "Clear", "Cancel", "Apply"; error when start is after end); connection-and-database scope filter ("Connection and database", "All connections", "Current", per-connection and per-database checkboxes, "Reset"); clear history (confirmation); click row selects, detail pane: "View details", "Copy SQL", "Rollback SQL" copy, "Analyze with AI", "Restore to editor", "Rollback"; "Load more"; failed entries marked "Failed"; empty state "No history matches the current filters".
- Shortcuts: -
- Context menu: On a history row: View details; Restore to editor; Analyze with AI; Copy SQL; Rollback (only when the entry has `rollback_sql`); Delete (destructive).
- Backend calls: `execute_script` (rollback execution, with confirm and a new history entry `details_json {rollback_of}`); store `stores/historyStore.ts`: `search_history`, `load_history_connection_options`, `save_history`, `delete_history_entry`, `clear_history`.
- Persisted keys: -
- Notes: Emits `restore`, `analyzeAi`, `close`. Width `dbx-history-width` is held by the panel host. Activity kinds in `lib/history/historyActivityKind.ts`: `query`, `data_change`, `schema_change`, `import`, `transfer`, `redis_command`. Virtualised list (`historyVirtualList.ts`); latest 200 entries are loaded first. Summarized: 743 lines.

### components/editor/SqlExecutionTargetPicker.vue
- Purpose: Inline picker shown before executing when more than one execution target (statement/selection candidate) exists and `showExecutionTargetPicker` is on.
- User actions: Choose a candidate with click or arrow keys, confirm, cancel.
- Shortcuts: Arrow keys move, Enter confirms, Escape cancels (`onKeydown`).
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Emits `update:activeIndex`, `confirm`, `cancel`. `dbx-exec-target-` is a DOM id prefix, not a storage key. Target resolution in `lib/sql/sqlExecutionTarget.ts`.

### components/editor/SqlFormatterSettingsPanel.vue
- Purpose: SQL formatter configuration UI inside the settings page.
- User actions: "Import config", "Export config", "Restore defaults"; Form / JSON view; options "Keyword case", "Function case", "Data type case", "Identifier case", "Indent" Spaces / Tabs, "Tab width", "Indent style", "Logical operator newline", "FROM clause layout", "Expression width", "Lines between queries", "Preserve empty lines", "Dense operators", "Semicolon on new line", "Advanced options" ("Param types"); JSON view: "Format JSON", "Copy JSON", "Apply config" (falls back to a basic input if the JSON editor fails to load).
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Emits `update:modelValue`, `validityChange` (an invalid config blocks Apply). Stored as `EditorSettings.sqlFormatter`; schema in `lib/sql/sqlFormatterConfig.ts`. File name for import/export is `dbx-sql-formatter.json`.

### components/editor/SqlParameterDialog.vue
- Purpose: Prompt for values of SQL placeholders before execution.
- User actions: Title "SQL Parameters"; table of Parameter / Syntax / Type / Value; type per parameter: string, number, boolean, null, raw (raw SQL fragment); collection parameters accept "a JSON array or comma-separated values"; remembered values per name; "Clear Values"; "Use Raw SQL for All"; "SQL Preview" of the resolved statement; "Ignore" (run as-is); "Copy" resolved SQL; "Cancel"; "Execute".
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: `dbx-sql-parameter-history`
- Notes: Emits `execute`. Resolution in `lib/sql/sqlParameters.ts` (1814 lines, not read line by line; see cross-cutting section for syntaxes).

### components/editor/SqlPreviewPanel.vue
- Purpose: Preview of pending SQL changes generated from edits (from `build_dml_change_preview_sql`).
- User actions: "Format SQL" toggle; "Undo change"; "Redo change"; "Copy"; "Hide SQL Preview"; empty state "No pending SQL changes to preview".
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Emits `close`, `undo`, `redo`. Used by the data grid (toolbar preview button) and the editor.

### components/editor/ThemeCustomizerDialog.vue
- Purpose: Create and edit custom editor / UI colour themes.
- User actions: "Custom Theme Configuration": list "My Themes" (select, rename with Enter / Escape, duplicate, delete), "New Theme"; "Visual Editor" (colour tokens with palette and basic colours, "Preset Theme" + "Apply") or "JSON Config"; "Paste Import", "Export JSON"; "Live Preview" with a SQL example; "Cancel"; "Save & Apply".
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: - (themes stored in `EditorSettings.customThemes` / `activeCustomThemeId`; `dbx-theme-custom-ui` and `dbx-theme-custom-ui-dark` belong to the app-level palette in `lib/app/appTheme.ts`)
- Notes: Emits `update:open`, `save`. `dbx-theme-` strings are CSS variable prefixes.

---

## components/explain

### components/explain/ExplainPlanDiagram.vue
- Purpose: Canvas (graph) rendering of a parsed explain plan: nodes sized/heat-coloured by cost.
- User actions: "Zoom in", "Zoom out", "Fit"; click a node to select it; side panel for the selected node ("Select a node" placeholder) showing "Details", "Cost", "Est. rows", "Actual rows", "Cost share"; legend "Heat = % of total cost", "Edge width = rows".
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Pure rendering of `ParsedExplainPlan` from `lib/` explain parsers. GPUI needs a custom-drawn graph.

### components/explain/ExplainPlanNodeTree.vue
- Purpose: Collapsible tree view of plan nodes.
- User actions: Expand / collapse a node (`toggleCollapsed`); "Details" per node.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Recursive; 107 lines.

### components/explain/ExplainPlanViewer.vue
- Purpose: Explain Plan result view with several presentations of the same plan.
- User actions: Header "Explain Plan" with "{count} nodes"; switch views "Canvas", "Tree", "Summary", Raw (raw explain text), "Table"; loading state "Reading explain plan..."; empty "No explain plan"; error text; table view columns "Node", "Table", "Index", "Cost", "Rows", "Details".
- Shortcuts: `explainSql` (`Mod+E`) in the editor starts it.
- Context menu: -
- Backend calls: - (the explain run is in `stores/queryStore.ts`: `build_explain_sql`, `get_explain_info`, `execute_query`; the viewer receives `plan`, `error`, `loading`, `sourceSql`, `explainSql`, `tableResult`, `tableError`)
- Persisted keys: -
- Notes: Shown in the result-surface output views (`activeOutputView` `"explain"`, alongside `result`, `summary`, `chart`, `messages`, `profile`). The AI panel can also open it (`openExplainPlan`).

## components/chart

### components/chart/MetricLineChart.vue
- Purpose: Time-series line chart (ECharts) for live metrics on admin dashboards.
- User actions: Hover tooltips and legend (ECharts defaults).
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Props `title`, `labels`, `series[] {name, data, color?}`, `height`, `valueFormatter`. Used only by `admin/MySqlDashboard.vue`, `admin/PostgresDashboard.vue` and `nacos/NacosDashboard.vue`. Theme-aware axis colours.

### components/chart/QueryChart.vue
- Purpose: Chart view of a query result (ECharts canvas).
- User actions: Choose chart type "Type": bar (default), line, pie (buttons); X column select; Y columns via a checkbox dropdown (DropdownMenuCheckboxItem per numeric column, QueryChart.vue:158-170, multi-select); "No numeric data available for charting" when nothing is chartable.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Prop `result: QueryResult`. Column eligibility in `lib/dataGrid/chartData.ts`. Output view id `chart` in `QueryResultSurface`.

## components/sql-file

### components/sql-file/SqlFileExecutionDialog.vue
- Purpose: Execute one or more `.sql` files (dumps / scripts) against a chosen connection and database, with preview, table selection and live progress.
- User actions: "Execute SQL File": "File" (Browse / "Select SQL file", multiple files with a preview list), "Target": "Connection" (tree select with group badge) and "Database" (select or typed "Database name"); "Restore scope": "All contents" or "Selected tables" (scans the backup: "Scanning backup tables...", "Search backup tables...", "Select visible tables", "{selected} / {total} tables selected", "No matching tables in the backup"; only table structure and data are restored, views / routines / triggers / events are excluded); "Options": "Continue on error"; progress: "File {current} of {total}", statements, "Succeeded", "Failed", "Affected rows", "Current statement"; failure list ("Failure details ({count})", "Hide failure details", truncation notices); "Run in background", "Cancel" / "Cancelling...", "Close", "Execute".
- Shortcuts: -
- Context menu: -
- Backend calls: `preview_sql_file`, `inspect_sql_file_tables`, `execute_sql_files`, `cancel_sql_file_execution`; event `sql-file-progress`
- Persisted keys: -
- Notes: Opened from the toolbar "Execute SQL File", the connection / database menu "Execute SQL File", or a dropped `.sql` file. Progress listener in the web build is HTTP-based (`lib/sql/httpSqlFileProgress.ts`); desktop uses the Tauri event. Summarized: 944 lines.

---

## components/grid

Shared facts for the grid (`DataGrid.vue` plus ~37 sub-components):

- Contexts: `props.context` is `"results"` (query results), `"table-data"` (opened table; editable, structured filters, server-side sort and paging) or other special contexts (Mongo/document and so on). Rendering mode `EditorSettings.dataGridRenderMode` `"canvas"` (default) draws cells on a canvas (`lib/dataGrid/canvasDataGridRenderer.ts`); the GPUI grid replaces this natively.
- Grid keys handled in `DataGrid.vue` `onGridKeydown`: `Mod+R` refresh, `Mod+Z` undo, `Shift+Mod+Z` or `Ctrl+Y` redo, `Mod+N` add row, `Mod+S` save (`saveSql` binding reused as `isSaveShortcut`), `Mod+C` / `Mod+X` / `Mod+V` / `Mod+A` clipboard operations, `Enter` edit selected cell, arrows (+`Shift` extends the selection), `Home` / `End` (+`Mod` = document start/end), `PageUp` / `PageDown`, `Tab` toggles transpose (`toggleTranspose`), `Mod+F` focus the search bar, `goToColumn` / paging actions (unbound by default), `editTableStructure` (`Mod+Shift+D`), `copyCurrentRow` (`Mod+D`), `deleteCurrentRow` (`Delete`).
- Pagination: page size options 50 / 100 / 500 / 1000 plus custom (1 to 1,000,000); default 100; `infiniteScroll` loads more while scrolling (cap `queryResultMaxRows`); large cell values are replaced by a marker (`__DBX_LARGE_VALUE_BYTES_...`) and fetched on demand (`TABLE_DATA_RESULT_MAX_BYTES` 32 MiB, preview max 24 MiB).
- Column state persistence: `dbx-data-grid-column-layout:`, `dbx-data-grid-table-column-order:`, `dbx-data-grid-frozen-columns:` (prefixes plus scope key); filters `dbx-data-grid-structured-filters`; WHERE / ORDER BY history `dbx-data-grid-condition-history`.
- Grid-related backend commands (verified in `composables/useDataGrid*.ts` and `lib/dataGrid/dataGridSql.ts`): `build_table_select_sql`, `build_sorted_query_sql`, `build_data_grid_count_sql`, `build_data_grid_conditional_update_sql`, `build_data_grid_context_filter_condition`, `build_data_grid_column_value_filter_condition`, `build_data_grid_column_values_filter_condition`, `build_data_grid_column_distinct_values_sql`, `build_data_grid_copy_insert_statement`, `build_data_grid_copy_update_statements`, `build_hive_table_properties_sql`, `build_single_column_alter_sql`, `prepare_data_grid_save`, `execute_query`, `execute_batch`, `execute_in_transaction`, `execute_in_manual_transaction`, `execute_conditional_update`, `cancel_conditional_update`, `execute_multi`, `cancel_query`, `get_columns`, `list_indexes`, `list_foreign_keys`, `list_triggers`, `list_constraints`, `list_reference_keys`, `get_table_owner`, `list_tables`, `list_schemas`, `extract_data_grid_selection`, `export_query_result_csv`, `export_query_result_json`, `export_query_result_markdown`, `export_query_result_xlsx`, `export_query_results_xlsx`, `start_table_export`, `cancel_table_export`, `start_query_result_export`, `cancel_query_result_export` (events `table-export-progress`, `query-result-export-progress`), `mongo_drop_indexes`.

### components/grid/DataGrid.vue
- Purpose: The result / table-data grid: display, selection, in-place editing with commit/rollback, filter, sort, search, paging, copy, export, cell detail, transpose, column layout.
- User actions: Browse cells with mouse and keyboard; single cell, range, row and column selection (click row number / column header; `Shift` and `Mod` extend), drag-select; resize columns (drag the header edge, double-click auto-fits); reorder columns (layout popover); freeze columns; hide / show columns; edit a cell (double-click or `Enter`: text editor, enum dropdown, temporal date/time picker, boolean dropdown or checkbox per `dataGridBooleanDisplayMode`, JSON/long text detail editor); Set NULL; bulk edit selection; add rows (end, above or below the selected row, insert multiple rows, clone row); delete / restore rows; undo / redo draft edits; Save or Commit and Discard or Rollback pending changes with a SQL preview; foreign-key navigation; transpose a row or the view; row details, column details, cell details; copy cells/rows/columns via data extractors; export; Layer Preview for geometry columns; image preview; grid snapshot to PNG; table info drawer (DDL, columns, indexes, foreign keys, triggers, constraints); auto refresh; local (current page) vs database sort; column value filters; filter builder / text filter / WHERE and ORDER BY inputs; search with filter or highlight mode.
- Shortcuts: See the shared list above and the registry entries `refreshData` (`F5`), `toggleTranspose` (`Tab`), `editTableStructure` (`Mod+Shift+D`), `copyCurrentRow` (`Mod+D`), `deleteCurrentRow` (`Delete`), `goToColumn`, `Mod+A` (selects all DDL text in the table-info DDL tab, `onDdlKeydown` DataGrid.vue:10109), `goToFirstPage` / `goToPreviousPage` / `goToNextPage` / `goToLastPage`.
- Context menu: Built in `gridContextMenuItems` (DataGrid.vue:11299-11470) from `lib/dataGrid/dataGridContextMenu.ts`. **Cell menu**: Open Cell Details; Open Column Details; Open Row Details; separator; Set NULL; Bulk Edit Selection; "Import from File" (`grid.importBinaryValue`, `binaryImportItem` DataGrid.vue:9106, only for importable binary cells); "Download Value" (`grid.downloadBinaryValue`, `binaryDownloadSubmenu` DataGrid.vue:9092, only for downloadable binary cells) with submenu from `BINARY_CELL_DOWNLOAD_MODES` (`lib/dataGrid/binaryCellDownload.ts:24`): "Raw binary", "Decoded text (UTF-8)", "Decoded text (GBK)"; foreign-key item "Go to {table}" (`contextForeignKeyMenuItem` DataGrid.vue:10712, only on FK columns with a resolvable value); Transpose Row; Copy submenu (below); Clear Selection; Generate Value submenu (`generateSelectionMenuItems` DataGrid.vue:8323-8361, disabled when the selection has no editable cell): "Empty String", "NULL", "Current Datetime", "Current Date", "UUID v4", "UUID v7", "Snowflake ID", "Increment ID" (opens a dialog); Screenshot selected cells / rows / columns (`gridSnapshot.open`, `openRows`, `openColumns`, opens GridSnapshotDialog); filter submenu "Filter" (shown when WHERE search is usable): "Filter by This Value", "Exclude This Value", "Contains Value", "Does Not Contain", "Less Than Value", "Greater Than Value", separator, "Show NULL Values", "Show Non-NULL Values", separator, "Clear Filter" (DataGrid.vue:11150); **Copy submenu** (`copySubmenu` 11224): the default-extractor entry (label of the saved preference, e.g. "Smart Copy") and "Configure Data Extractors...", then Copy Cell (cell target), "Copy Entire Row (JSON Object)" or "Copy {count} Rows (JSON Array)", Copy All (TSV), Copy Column Names (opens DataGridCopyColumnNamesDialog), plus one-off extractor entries from `buildExtractorContextItems` (11170): Cell Text, TSV, "TSV with Headers", CSV, "CSV with Headers", Pipe-separated, DSV, JSON Array, JSON Lines, One-row, SQL IN List, "SQL Inserts (with Primary Keys)" / "SQL Inserts (without Primary Keys)", SQL Updates (needs a primary key), SQL Select, Where Clause, Markdown, HTML, XML, Pretty Table (each hidden when it equals the saved default or is unavailable for the database type); **Row menu** (editable grids, `createDataGridRowContextMenuItems`): "Clone as New Row" / "Clone {count} as New Rows", "Restore Row" / "Restore {count} Rows" (deleted rows), "Delete Row" / "Delete {count} Rows"; **Export submenu** (`exportSubmenu` 11253): Export CSV, XLSX, JSON, Markdown, SQL INSERT, TXT, "Export XLSX with SQL" (results with SQL), and when several rows are selected the "Export Selected Rows as CSV / XLSX / XLSX with SQL / JSON / Markdown / SQL INSERT / TXT" entries; **Layer Preview** (geometry columns); **Refresh** (`Mod+R`, disabled while saving, DataGrid.vue:11463). **Column header menu** (`createDataGridColumnContextMenuItems`): Copy Column Name / "Copy Selected Column Names ({count})"; Copy Column Names; Open Column Details; "Copy as SQL ALTER"; database sort items "Sort Database Ascending" / "Sort Database Descending" (only where `databaseSortSupportedForDatabase`); "Sort Current Page Ascending" / "Sort Current Page Descending"; "Clear Sort"; Filter submenu as above; "Freeze to This Column"; "Freeze Selected Columns"; "Unfreeze Columns". **Header dropdowns**: sort dropdown (`sortMenuItems` DataGrid.vue:847: the four sort entries with check marks plus "Clear Sort") and compact column actions (`compactColumnActionMenuItems` 1340): "Column formatter", "Local value filter", "Database value filter" (when available), separator, "Clear" formatter.
- Backend calls: see the shared command list above (verified in `DataGrid.vue` directly: `build_table_select_sql`, `build_data_grid_conditional_update_sql`, `build_data_grid_context_filter_condition`, `build_data_grid_count_sql`, `build_hive_table_properties_sql`, `connection_identifier_quote`, `execute_query`, `execute_conditional_update`, `cancel_conditional_update`, `build_single_column_alter_sql`, `get_columns`, `list_reference_keys`, `mongo_drop_indexes`).
- Persisted keys: `dbx-cell-detail-formatted-json-edit-warning-count`, `dbx-data-grid-column-layout:`, `dbx-data-grid-table-column-order:`, `dbx-data-grid-frozen-columns:`, `dbx-data-grid-condition-history`, `dbx-data-grid-structured-filters`, `dbx-copy-column-names-separator`; window events `dbx:ui-scale-applied`, `dbx:before-tab-switch`. Settings: all `dataGrid*`, `showColumnCommentsInHeader` / `showColumnTypesInHeader` (default true), `showIndexIndicatorsInHeader`, `compactColumnHeaderActions`, `columnWidthDensity`, `colorizeDataGridCellTypes`, `dataGridTypeColorSchemes`, `numericColumnRightAlign`, `tableFontFamily` / `tableFontSize`, `cellDetail*`, `tableInfo*`, `columnFormatters`, `customColumnFormatters`, `globalDateTime*Format`, `flatteningMultiLineText`, `dataGridShowWhitespace`, `regexMaxMatchCount` (1000), `autoCalculateTotalRows`, `mongoViewMode`.
- Notes: Emits `reload`, `paginate`, `sort`, `update:whereInput`, `update:orderByInput`, `local-column-filters-change`, `changeQueryTimeout`. Blocks app update install while changes are pending (`useUpdateBlocker`). Toolbar: see `DataGridToolbar.vue`. Summarized: 14401 lines; the keyboard handler, menu builders, toolbar capabilities, emits, commands and composable list were read, canvas painting, selection geometry and every edit-path corner case were not (see `lib/dataGrid/*` and `composables/useDataGrid*.ts` for the real behavior). **Export dropdown** (toolbar and pagination bar, `exportMenuItems` DataGrid.vue:7525-7630, handler `selectExportMenuItem` 7634): table data: Export CSV / XLSX / XLSX with SQL / JSON / Markdown / SQL INSERT / TXT, "Export This Run's All Result Sets as XLSX" (and with SQL) when the run has several result sets, "Export Selected Rows as CSV / XLSX / XLSX with SQL / JSON / Markdown / SQL INSERT / TXT" when rows are selected; query results: "Export Current Page as CSV / XLSX / XLSX with SQL / JSON / Markdown / SQL INSERT / TXT" and (when the full result is exportable) "Export Current Result Set All Data as CSV / XLSX / XLSX with SQL / JSON / Markdown / SQL INSERT / TXT". Page-size dropdown entries read "{size} rows per page" short form (`grid.rowsPerPageShort`).

### components/grid/DataGridBulkEditDialog.vue
- Purpose: Set one value on many cells, either staged on the selected cells or applied by SQL to all rows matching a condition.
- User actions: "Bulk Edit Selection": scope "Selected cells only" ("Stage changes for {count} selected cell(s)") or "All rows matching a condition" ("Update {column} for every database row matching a condition you provide"); value input; condition source: "Use current table filter", "Set matching conditions" (builder), "Advanced: WHERE SQL" ("WHERE condition (required)"); "Preview affected rows"; confirmation text with estimate; apply.
- Shortcuts: -
- Context menu: -
- Backend calls: - (apply path: `execute_conditional_update`, `cancel_conditional_update`, `build_data_grid_conditional_update_sql` via the grid)
- Persisted keys: -
- Notes: Emits `apply`, `previewCount`. Uses the value font `dbx-data-grid-value-font` (a CSS variable, not storage).

### components/grid/DataGridCellDetailDialog.vue
- Purpose: Modal "Cell Details" for one cell.
- User actions: View Column, Row, Type, Length, Comment ("No comment"), Value; "Formatted JSON" toggle; "Edit Value"; "Copy Value"; "Import from File" and "Download Value" for binary; "Geometry Preview" and image preview; "Copy Column Name"; truncation notice "Previewing first {count} characters. Copy still uses the full value."
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Emits `edit`. Binary helpers `lib/dataGrid/binaryCellDownload.ts`, `binaryHexViewer.ts`. The "Download Value" button opens a dropdown with the binary download modes "Raw binary", "Decoded text (UTF-8)", "Decoded text (GBK)" (DataGridCellDetailPanel.vue:158-163, DataGridCellDetailDialog.vue:173-184).

### components/grid/DataGridCellDetailHeader.vue
- Purpose: Header bar for the cell detail panel.
- User actions: Expand / collapse cell metadata; tabs "Cell Details", "Hex Viewer", "Value Editor"; toggle layout "Move to Right" / "Move to Bottom"; "Open Cell Details", "Open Row Details", "Open Column Details"; close.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: - (layout stored in `EditorSettings.cellDetailPanelLayout`, `cellDetailMetadataCollapsed`)
- Notes: Emits `toggleMetadata`, `toggleLayout`, `openCellDetails`, `openRowDetails`, `openColumnDetails`, `close`.

### components/grid/DataGridCellDetailHexViewer.vue
- Purpose: Hex dump of a binary cell.
- User actions: Read-only table "Offset / Hex / ASCII", "{count} bytes", "No binary bytes to display."
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: 40 lines.

### components/grid/DataGridCellDetailPanel.vue
- Purpose: Docked cell detail panel (bottom or right) with an inline value editor.
- User actions: Metadata (Column, Row, Type, NULL, Length, Comment); "Compare" (JSON diff of original vs current, opens `DataGridValueDiffDialog`), "Compact JSON", "Formatted JSON" toggle, "Edit Value" (double-click on the value starts editing), "Copy Value", "Import from File", "Download Value", Geometry / Image preview; while editing: "Execute" (commit), "Cancel", "Set NULL", copy column name, copy SQL condition; value transform (`DataGridValueTransform`).
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Emits `startEdit`, `compactJson`, `compareJson`, `toggleFormatted`, `copyValue`, `commit`, `cancel`, `setNull`, `copyColumnName`, `copySqlCondition`. Editing uses CodeMirror for JSON/XML/text (`composables/useCellDetailEditor.ts`, `useDataGridCellDetailEdit.ts`). Formatted-JSON edit warning shown at most 3 times (`dbx-cell-detail-formatted-json-edit-warning-count`). The "Download Value" button opens a dropdown with the binary download modes "Raw binary", "Decoded text (UTF-8)", "Decoded text (GBK)" (DataGridCellDetailPanel.vue:158-163, DataGridCellDetailDialog.vue:173-184).

### components/grid/DataGridColumnFilterPopover.vue
- Purpose: Excel-style local value filter for a column.
- User actions: "Local value filter": "Search values...", select-all toggle, value list with counts ("Value", "Count"), "Loading values...", "Showing first {count} values", "{count} more values, keep typing to narrow results", "Use '{value}'" (typed value), "No matches"; "Clear Filter", "Cancel", "Apply Filter"; "Database value filter" link opens the server-side filter.
- Shortcuts: -
- Context menu: -
- Backend calls: - (values via `build_data_grid_column_distinct_values_sql` + `execute_query` in `composables/useDataGridColumnFilters.ts`; server conditions via `build_data_grid_column_value(s)_filter_condition`)
- Persisted keys: -
- Notes: Emits `update:open`, `update:search`, `resizeStart`, `toggleAll`, `toggleValue`, `applyTypedValue`, `clear`, `close`, `apply`, `openServerFilter`. Popover width setting `localFilterPopoverWidth` (default 360).

### components/grid/DataGridColumnHeader.vue
- Purpose: One header cell (name, type, comment, index indicator, sort indicator).
- User actions: Click (sort / select column); right-click header menu; drag edge to resize, double-click to auto fit; copy name button; hover info tooltip.
- Shortcuts: -
- Context menu: Column header menu (see `DataGrid.vue`).
- Backend calls: -
- Persisted keys: -
- Notes: Emits `pointerdown`, `clickCapture`, `click`, `contextmenu`, `resizeStart`, `autoFit`, `copyName`. `dbx-column-info-tooltip` is a DOM id, not storage.

### components/grid/DataGridColumnLayoutPopover.vue
- Purpose: "Columns" popover to show/hide and reorder columns.
- User actions: "Search columns..."; per-column visibility toggle ("At least one column stays visible."); drag to reorder ("Drag to reorder columns.", disabled while searching: "Clear the search to reorder columns."); "Invert", "Reset order", "Show all"; "No matches".
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: `dbx-data-grid-column-layout:`, `dbx-data-grid-table-column-order:`
- Notes: Drives the grid via injected methods `toggleColumnVisibility`, `invertColumnVisibility`, `resetColumnOrder`, `showAllColumns`. Logic in `composables/useDataGridColumnLayout.ts`.

### components/grid/DataGridConditionEditor.vue
- Purpose: Single-line WHERE / ORDER BY editor with autocomplete, highlighting and history.
- User actions: Type a condition; column-name and keyword suggestions; history popup ("No history yet", "No matching history"); clear; Enter applies; resize width via double-click reset.
- Shortcuts: Enter apply, arrows / Tab navigate suggestions, Escape closes suggestions (`onKeydown`).
- Context menu: -
- Backend calls: -
- Persisted keys: `dbx-data-grid-condition-history`; window event `dbx:ui-scale-applied`
- Notes: Emits `apply`, `clear`. History is stored per table scope. Highlight and completion helpers `lib/dataGrid/dataGridConditionHighlight.ts`, `dataGridConditionCompletion.ts`. Summarized: 960 lines; template handlers read, suggestion positioning math not.

### components/grid/DataGridCopyColumnNamesDialog.vue
- Purpose: Options for copying column names.
- User actions: "Copy Column Names ({count})": "Column Separator" (tab / comma / newline / comma + newline), "Quote Column Names", "Show by Comment", "Preview", "Cancel", "Copy".
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: `dbx-copy-column-names-separator`
- Notes: Emits `copy`.

### components/grid/DataGridCopyFormatControl.vue
- Purpose: Dropdown in the toolbar to choose the default copy behavior (data extractor).
- User actions: "Default copy behavior" selection; "Configure Data Extractors..." opens `DataGridExtractorDialog`.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Emits `configure`, `select`. Preference `EditorSettings.dataGridCopyExtractor` (default `"smart"`).

### components/grid/DataGridDetailDialogs.vue
- Purpose: Row details and column details dialogs.
- User actions: "Row {row} Details" ("{count} columns"): field table (No., Column, Value, NULL, Length), "Search field or value...", per-field "Copy Value", Formatted JSON toggle, image preview; "Copy Entire Row (JSON Object)", "Copy Row (TSV)"; "{column} Column Details": Column, Type, Rows, Comment, per-row value table with search, "Copy Column (JSON)", Copy Column (TSV); navigate to previous/next row or column.
- Shortcuts: Arrow keys navigate rows / columns (`onRowDetailKeydown`, `onColumnDetailKeydown`).
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Emits `navigateRow`, `navigateColumn`. Navigation in `lib/dataGrid/dataGridDetailNavigation.ts`.

### components/grid/DataGridExportMenu.vue
- Purpose: Export format dropdown used by the pagination bar.
- User actions: Select an export format from the dropdown (the grid maps it to the Export menu formats: CSV, XLSX, JSON, Markdown, SQL INSERT, TXT).
- Shortcuts: -
- Context menu: -
- Backend calls: - (export commands listed in the shared section, run by `composables/useDataGridExport.ts`)
- Persisted keys: -
- Notes: 28 lines; select handler wired by the pagination bar (`selectExport`); the exact option list is built in DataGrid.vue.

### components/grid/DataGridExtractorDialog.vue
- Purpose: Configure data extractors used by Copy: DSV (TSV/CSV-like) and SQL INSERT.
- User actions: "Configure Data Extractors...": "Default copy behavior"; DSV options "Column separator", "Row separator", "NULL text", "Quote character", "Quoting" (When needed / Always / Never), "Include column header", "Include row numbers"; SQL options "Skip computed columns", "Skip generated columns" and insert mode; save.
- Shortcuts: -
- Context menu: -
- Backend calls: - (`extract_data_grid_selection`, `build_data_grid_copy_insert_statement` at copy time)
- Persisted keys: -
- Notes: Emits `update:open`, `save`, `options`. Stored in `EditorSettings.dataGridExtractorOptions`.

### components/grid/DataGridFilterBuilder.vue
- Purpose: Visual structured filter (rule list) for table data.
- User actions: Rules with enable/disable toggle, column select (searchable, ArrowUp/Down/Enter in the search), operator (equals, not equals, like, not like, begins/ends with, less/greater than (or equal), in, not in, between, not between, is null / not null, is blank / not blank), value editors ("Start value", "End value", "Values (comma or newline separated)"), drag or ArrowUp/ArrowDown to reorder ("Drag or use arrow keys to reorder condition"), remove, add; "Clear Filter"; a value-shortcut hint is shown at most 2 times per day on 3 days.
- Shortcuts: ArrowUp / ArrowDown reorder a focused rule; Enter in a value commits; IME composition handled.
- Context menu: -
- Backend calls: -
- Persisted keys: `dbx-filter-builder-value-shortcut-hint-days`, `dbx-data-grid-structured-filters`
- Notes: Emits `add`, `apply`, `applyOnly`, `reset`, `clear`, `remove`, `move`, `updateRule`, `update:columnSearch`. Summarized: 801 lines.

### components/grid/DataGridFilterWorkbench.vue
- Purpose: Wrapper that shows the filter builder with the SQL preview and actions.
- User actions: "Add rule", "SQL condition preview", "Copy SQL condition", "Reset rules", "Clear Filter", "Apply Filter".
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Emits `update:columnSearch`, `ensureRule`, `addRule`, `applyOnly`, `apply`, `reset`, `clear`, `copySql`, `removeRule`, `moveRule`, `updateRule`. Mode chosen by `EditorSettings.dataGridFilterEditorView` (`"quick"` default / text) and `dataGridKeepFilterEditorExpanded`.

### components/grid/DataGridFontFamilyControl.vue
- Purpose: Table font picker in the grid toolbar overflow.
- User actions: "Table font": "Select font...", "Search fonts...", "No fonts found"; loads system fonts on open.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: - (`EditorSettings.tableFontFamily`)
- Notes: 55 lines.

### components/grid/DataGridInsertRowsDialog.vue
- Purpose: Create several draft rows at once.
- User actions: "Insert Multiple Rows": "Row count" (whole number greater than 0, "Up to {max} rows"), "Position" (Above selected row / Below selected row / At the end of data), Cancel, Insert; Enter inserts.
- Shortcuts: Enter.
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Emits `insert`. Empty draft rows are ignored on save.

### components/grid/DataGridMongoJsonPreview.vue
- Purpose: JSON preview pane for the selected MongoDB document.
- User actions: "JSON Preview", "Copy JSON", close, drag to resize, right-click menu; empty "Select a MongoDB document to preview."
- Shortcuts: -
- Context menu: Emits `contextMenu` for the pane (Copy etc., handled by the grid).
- Backend calls: -
- Persisted keys: -
- Notes: Emits `copy`, `close`, `resizeStart`, `contextMenu`. Mongo view mode `EditorSettings.mongoViewMode` document / table.

### components/grid/DataGridPagination.vue
- Purpose: Bottom bar: counts, selection aggregates, paging and export.
- User actions: Selection stats ("{count} cells", "SUM: {value}", "AVG: {value}"); "{count} rows" / "all loaded"; page size dropdown plus "Custom rows" with Apply; first / previous / next / last page; "Jump to page" input (Enter); "Export" dropdown.
- Shortcuts: Enter in custom rows / jump-to-page inputs.
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Emits `selectPageSize`, `applyCustomPageSize`, `firstPage`, `previousPage`, `nextPage`, `jumpPage`, `lastPage`, `selectExport`. Preference helpers `lib/dataGrid/dataGridPageSizePreference.ts`, `paginationPageSize.ts`.

### components/grid/DataGridQueryControls.vue
- Purpose: Filter row above table data: WHERE and ORDER BY inputs and the filter builder trigger.
- User actions: "Filter" button (opens the builder popover), "Clear Filter", local value filters summary ("{count} local value filters", "Clear local", per-column clear), WHERE and ORDER BY inputs with history, builder events.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Emits `update:whereInput`, `update:orderByInput`, `update:filterBuilderOpen`, `update:columnSearch`, `ensureRule`, `addRule`, `applyOnly`, `applyFilters`, `resetFilters`, `clearFilters`, `removeRule`, `moveRule`, `updateRule`, `clearLocalFilter`.

### components/grid/DataGridReadonlyTextSelection.vue
- Purpose: Read-only text overlay allowing native text selection inside a grid cell.
- User actions: Select text, copy; close.
- Shortcuts: Escape closes; keydown is stopped from reaching the grid.
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Emits `close`, `escape`. Related: `dbx-data-grid-native-selection-blocked` is a CSS / DOM marker in `lib/dataGrid/dataGridNativeSelection.ts`.

### components/grid/DataGridSearchBar.vue
- Purpose: In-grid search box.
- User actions: Type "Search..."; previous / next match; close; suggestions list (accept, hover); warning that long truncated values may be missed ("the search only covers loaded cell text").
- Shortcuts: `focusSearch` `Mod+F`; `cancelSearch` `Escape`; Enter next; arrows in suggestions.
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Emits `keydown`, `close`, `navigate`, `acceptSuggestion`, `hoverSuggestion`. Mode `EditorSettings.dataGridSearchMode` (`"filter"` default or highlight). State persistence `lib/dataGrid/dataGridSearchStatePersistence.ts`.

### components/grid/DataGridTableInfoPanels.vue
- Purpose: Table info drawer tab bodies: columns, indexes, foreign keys, triggers, constraints.
- User actions: Click a column to scroll to it in the grid; "Drop Index" for Mongo indexes; "No results" / "No metadata" states; constraint states "Disabled", "Not validated".
- Shortcuts: Enter / Space on a column row scrolls to it.
- Context menu: -
- Backend calls: - (metadata from `composables/useDataGridTableMetadataLoaders.ts`: `get_columns`, `get_table_owner`, `list_indexes`, `list_foreign_keys`, `list_triggers`, `list_constraints`)
- Persisted keys: -
- Notes: Emits `tableInfoColumnClick`, `scrollToTableInfoColumn`, `requestDropMongoIndex`. Active tab `EditorSettings.tableInfoActiveTab` (default `"ddl"`), pinned `tableInfoDrawerPinned`, width `tableInfoDrawerWidth` 320.

### components/grid/DataGridTextFilterWorkbench.vue
- Purpose: Text-mode filter editor (rules as one editable text) with resizable panel.
- User actions: "Text view", "Add rule", "SQL condition preview", "Copy SQL condition", "Reset rules", "Clear Filter", "Apply Filter", "Resize filter panel" (drag or keyboard).
- Shortcuts: Keyboard resize via arrow keys; add rule from blank area.
- Context menu: -
- Backend calls: -
- Persisted keys: - (`EditorSettings.dataGridTextFilterPanelHeight`)
- Notes: Emits `update:height`, `update:columnSearch`, `ensureRule`, `addRule`, `applyOnly`, `apply`, `reset`, `clear`, `copySql`, `removeRule`, `moveRule`, `updateRule`.

### components/grid/DataGridToolbar.vue
- Purpose: Grid action toolbar.
- User actions: Refresh (tooltip "Refresh (Mod+R)"); auto-refresh menu (start / stop, "Refresh every {seconds}s" intervals, "Start auto-refresh" / "Stop auto-refresh"); copy data with format choices; "Add Row" (Mod+N) with menu "Insert Multiple Rows...", insert above / below / at end; "Delete Row" / "Delete {count} Rows" (shortcut from `deleteCurrentRow`); export menu; transpose; "Table Info"; "Layer Preview"; SQL preview ("Preview SQL" / "Preview Query" for non-SQL stores: MongoDB, Elasticsearch, EasySearch, Meilisearch); Save/Commit and Discard/Rollback with pending count; actions collapse into an overflow menu as the width shrinks (`dataGridToolbarActionCollapseCount`).
- Shortcuts: tooltips show `Mod+R`, `Mod+N`, and the bound `deleteCurrentRow`.
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Capabilities are built in `DataGrid.vue` (`refreshToolbarCapability`, `deleteRowToolbarCapability`, `previewToolbarCapability`, `layerPreviewToolbarCapability`, `rollbackToolbarCapability`). Save mode in `lib/dataGrid/dataGridSaveUi.ts`: with a transaction the buttons read "Commit" / "Rollback", otherwise "Save" / "Discard".

### components/grid/DataGridTypeColorSchemeDialog.vue
- Purpose: Manage colour schemes used to colour grid cells by data type.
- User actions: "Data type colors": pick scheme ("Follow theme" or custom), "New scheme", "Duplicate scheme", "Rename scheme" (Enter confirms), "Delete scheme", per-type colour pickers (text + native colour input), "Reset colors", "Create scheme from these colors", Cancel, Done.
- Shortcuts: Enter confirms rename.
- Context menu: -
- Backend calls: -
- Persisted keys: - (`EditorSettings.dataGridTypeColorSchemes`, `activeDataGridTypeColorSchemeId`)
- Notes: Emits `update:open`, `change`. Active only when `colorizeDataGridCellTypes` is on (default off).

### components/grid/DataGridValueDiffDialog.vue
- Purpose: Compare original vs current JSON cell value.
- User actions: "{column} JSON difference": format "JSON" / "Raw"; side-by-side "Original" and "Current"; "Copy original value", "Copy current value".
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Diff in `lib/dataGrid/jsonValueDiff.ts`.

### components/grid/DataGridValueTransform.vue
- Purpose: Non-destructive conversion helper for a cell value in the detail view ("Convert the current value for viewing or copying. The source value and editor draft stay unchanged.").
- User actions: choose "Conversion": timestamp, JSON, JSON compact, XML, Base64 encode / decode, URL encode / decode, radix; options "Timestamp unit", "Time zone", "Date format", "Source base", "Target base"; "Convert"; "Result" with "Copy result".
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Limits: input 50,000 chars, output 200,000, radix digits 4,096 (`lib/dataGrid/cellValueTransform.ts`).

### components/grid/EnumCellEditor.vue
- Purpose: Dropdown editor for enum / set columns.
- User actions: Choose a value, "NULL", "Empty string".
- Shortcuts: Enter commits, Escape cancels; arrows move.
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Emits `update:modelValue`, `commit`, `cancel`.

### components/grid/GridSnapshotDialog.vue
- Purpose: Render the grid (rows, columns or cells) to a styled PNG image.
- User actions: "Grid Snapshot" ("{count} rows / columns / cells"); "Appearance" Light / Dark; "Window Controls"; "Layout": Transpose, Field Names, Row Numbers, Wrap Cell Content, Compact Cells; "Field Metadata": Column Types, Field Descriptions; "Title (optional)"; "Reset"; "Close"; "Copy to Clipboard"; "Save PNG".
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Rendering in `lib/gridSnapshot/gridSnapshot.ts` (CSS classes `dbx-grid-snapshot*` are not storage keys). The editor has a similar code snapshot (`codeSnapshot` area).

### components/grid/ImagePreviewDialog.vue
- Purpose: Image viewer for image cells.
- User actions: "Zoom In", "Zoom Out", "Fit to View", double-click to toggle, "Open Image" (system viewer), Cancel; "Image failed to load".
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Emits `update:open`. Helpers `lib/dataGrid/cellImageUrl.ts`, `imagePreviewViewer.ts`.

### components/grid/JsonValueTable.vue
- Purpose: Renders a JSON value as a nested table.
- User actions: -
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: NOT IMPORTED anywhere (dead code; 86 lines).

### components/grid/LayerPreviewDialog.vue
- Purpose: Map preview of geometry columns (GeoJSON / WKT / WKB) on a basemap.
- User actions: Choose SRID (list or "Custom EPSG..." with "EPSG code"); label property; basemap select including "Custom basemap..." (Name, Tile URL with `{z}`/`{x}`/`{y}`, Overlay URL, Attribution, Max zoom); "Skipped {count} feature(s)"; "Export image"; Maximize / Restore; Cancel; "Loading map...".
- Shortcuts: Enter in the EPSG field.
- Context menu: -
- Backend calls: -
- Persisted keys: `dbx-layer-preview-custom-basemap`, `dbx-layer-preview-selected-basemap` (sessionStorage)
- Notes: Emits `update:open`. Libraries: `lib/dataGrid/geometry*.ts`, `spatialReferenceCatalog.ts`. Summarized: 817 lines; web map tiles need a native tile renderer in GPUI.

### components/grid/TemporalCellEditor.vue
- Purpose: Date / time / datetime picker editor for temporal columns.
- User actions: Step year / month / day / hour / minute / second up or down, "Set NULL", "Now", type a value, commit.
- Shortcuts: Enter commits, Escape cancels.
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Emits `update:modelValue`, `commit`, `cancel`. Format logic `lib/dataGrid/dataGridTemporalEditor.ts`; global formats `globalDateTimeDisplayFormat` / `ExportFormat` / `ImportFormat`.
