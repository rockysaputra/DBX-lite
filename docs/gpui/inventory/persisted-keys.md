# Persisted keys inventory

Every `localStorage` / `sessionStorage` key (and key prefix) the Vue frontend reads or writes, derived from `apps/desktop/src`. Checked by `node scripts/gpui/check-inventory.mjs`: each key string below must appear verbatim in this file.

Conventions:
- `<x>` in a key is a runtime-built suffix; the static prefix is what the checker matches.
- "Desktop" notes say where the Tauri build keeps the same state when it is NOT localStorage. In those cases the localStorage key is a legacy/browser-mode copy that the desktop build migrates once and then deletes. The GPUI app only needs the Desktop backing store; legacy keys only matter for one-time import of an existing user's data.
- Paths are relative to `apps/desktop/src/`.
- "Layout" keys are UI sizes/visibility; the GPUI app should persist an equivalent in its own settings file.

## App shell and layout

| Key | Source | Stores | Value shape |
|-----|--------|--------|-------------|
| `dbx-sidebar-open` | `App.vue` | Connection sidebar visible | `"true"` / `"false"`; missing = open |
| `dbx-sidebar-width` | `composables/usePanelResize.ts` | Sidebar width (px) | number string; default 260; min 180 |
| `dbx-ai-panel-open` | `App.vue` | AI assistant right panel open | `"true"` / `"false"`; default closed |
| `dbx-ai-panel-width` | `composables/usePanelResize.ts` | AI panel width (px) | number string; default 360; max is dynamic (`availableAiPanelMaxWidth`) |
| `dbx-history-width` | `composables/usePanelResize.ts` | Query history panel width (px) | number string; default 288 |
| `dbx-sql-library-open` | `App.vue` | Saved SQL library panel open | `"true"` / `"false"` |
| `dbx-sql-library-width` | `composables/usePanelResize.ts` | SQL library panel width | number string; default 288 |
| `dbx-sql-file-panel-open` | `App.vue` | SQL file panel open | `"true"` / `"false"` |
| `dbx-sql-file-panel-width` | `composables/usePanelResize.ts` | SQL file panel width | number string; default 288 |
| `dbx-tab-bar-width` | `composables/usePanelResize.ts` | Vertical tab bar width | number string; default 240 |
| `dbx-tab-bar-collapsed` | `composables/usePanelResize.ts` | Vertical tab bar collapsed | `"true"` / `"false"` |
| `dbx-results-pane-size` | `components/layout/ContentArea.vue` | Results pane share of the editor/results split | percent number string; default 68 |
| `dbx-shared-results-pane-size` | `components/layout/SqlEditorWorkspace.vue` | Results pane share in the shared SQL workspace | percent number string; valid 12..80; default 32 |
| `dbx-ai-textarea-height` | `components/editor/AiAssistant.vue` | AI prompt textarea height (px) | number string; min 64, max 50% of panel |

## Theme, locale, appearance

| Key | Source | Stores | Value shape |
|-----|--------|--------|-------------|
| `dbx-theme` | `lib/app/appTheme.ts`, `composables/useTheme.ts` | Theme mode | `"light"` / `"dark"` / `"system"` |
| `dbx-theme-palette` | `lib/app/appTheme.ts` | Selected palette id | `"pearl"`, `"mist"`, `"graphite"`, `"cobalt"`, `"sage"`, `"amber"`, `"blush"`, `"vscode"`, `"idea"`, `"xcode"`, `"jetbrains"`, `"cursor"`, `"claude"`, `"custom"` |
| `dbx-theme-custom-ui` | `lib/app/appTheme.ts` | Custom UI colors, light | JSON `AppCustomUiColors` (color token map) |
| `dbx-theme-custom-ui-dark` | `lib/app/appTheme.ts` | Custom UI colors, dark | JSON `AppCustomUiColors` |
| `dbx-corner-style` | `lib/app/appTheme.ts` | Corner radius style | `"none"` / `"small"` / `"large"` |
| `dbx-locale` | `i18n/index.ts` | UI language | locale code, e.g. `"en"`, `"zh-CN"`; default = detected from OS/browser. Also pushed to the backend (`syncLocaleToBackend`) |

## Editor and application settings

| Key | Source | Stores | Value shape |
|-----|--------|--------|-------------|
| `dbx-editor-settings` | `stores/settingsStore.ts` | LEGACY copy of the whole `EditorSettings` object (about 150 fields: fonts, tab layout, grid options, SQL shortcuts, toolbar, backgrounds, type color schemes ...) | JSON `EditorSettings`. Desktop: `load_editor_settings` / `save_editor_settings`; localStorage is migrated once, then removed |
| `dbx-query-editor-font-size` | `stores/settingsStore.ts` | LEGACY editor font size | integer string; migrated into `EditorSettings.fontSize` then removed |
| `dbx-export-batch-size-default-migrated-v1` | `stores/settingsStore.ts` | One-time migration flag for the export batch size default | `"1"`; removed with legacy settings |
| `dbx-desktop-settings` | `lib/backend/http.ts` | Browser-mode copy of desktop settings (`show_tray_icon`, `icon_theme`, `quit_on_close`, `close_action_prompted`, `debug_logging_enabled`, `metadata_cache_max_memory_mb`, `duckdb_worker_process_isolation`, `duckdb_worker_max_processes`, `saved_sql_sync_dir`, ...) | JSON `DesktopSettings`. Desktop: `load_desktop_settings` / `save_desktop_settings` |
| `dbx-mcp-config-readonly` | `components/editor/EditorSettingsDialog.vue` | LEGACY MCP read-only flag | `"true"`; migrated into the MCP global policy (`updateMcpGlobalPolicy({ readOnly })`) then removed |
| `dbx-mcp-config-scope-connection` | `components/editor/EditorSettingsDialog.vue` | LEGACY MCP connection scope | removed unconditionally after policy load; never read for a value |
| `dbx-snippet-provider` | `components/editor/EditorSettingsDialog.vue` | Settings-sync snippet provider | `"github"` / `"gitee"`; default `"github"` |
| `dbx-snippet-id-<provider>` (prefix `dbx-snippet-id-`) | `components/editor/EditorSettingsDialog.vue` | LEGACY snippet sync id per provider | string; migrated through `saveSnippetSyncId`, then removed |
| `dbx-snippet-remember-token-<provider>` (prefix `dbx-snippet-remember-token-`) | `components/editor/EditorSettingsDialog.vue` | Remember the snippet access token for provider | `"true"` / `"false"` |
| `dbx-webdav-endpoint` | `lib/webdav/webdavAutoUploadConfig.ts` | WebDAV sync endpoint URL | string |
| `dbx-webdav-username` | `lib/webdav/webdavAutoUploadConfig.ts` | WebDAV user name | string |
| `dbx-webdav-remote-path` | `lib/webdav/webdavAutoUploadConfig.ts` | WebDAV remote snapshot path | string; default `DBX/sync/snapshot.json` |
| `dbx-webdav-auto-upload-enabled` | `lib/webdav/webdavAutoUploadConfig.ts` | WebDAV auto upload on | `"true"` / `"false"` |
| `dbx-webdav-auto-upload-interval-minutes` | `lib/webdav/webdavAutoUploadConfig.ts` | WebDAV auto upload interval | integer string clamped 1..1440; default 30 |
| `dbx-webdav-remember-password` | `components/editor/EditorSettingsDialog.vue` | Remember the WebDAV password in the secret store | `"true"` / `"false"` |
| `dbx-debug-logging-enabled` | `lib/backend/debugLog.ts` | Frontend debug log on | `"1"` / `"0"` |
| `dbx-debug-log-entries` | `lib/backend/debugLog.ts` | Ring buffer of debug log lines | JSON array, capped at 1500 entries |
| `dbx-sidebar-layout-monitor` | `lib/sidebar/sidebarLayoutMonitor.ts` | Developer flag that arms the sidebar layout monitor | `"1"`; removed when disabled |

## Tabs, session, connections

| Key | Source | Stores | Value shape |
|-----|--------|--------|-------------|
| `dbx-open-tabs` | `lib/app/openTabsPersistence.ts`, `stores/queryStore.ts` | LEGACY open tabs | JSON `SavedOpenTab[]` / `OpenTabsStatePayload`. Desktop: `load_open_tabs_state` / `save_open_tabs_state`; legacy value migrated then removed |
| `dbx-active-tab` | `lib/app/openTabsPersistence.ts` | LEGACY active tab id | string tab id; same migration as above |
| `dbx-update-restore-tabs` | `lib/app/updatePreparation.ts` | Set before an app update/relaunch so all tabs (incl. drafts) are restored | `"1"`; removed after restore |
| `dbx-active-connection` | `stores/connectionStore.ts` | Last active connection id | string connection id; removed when none |
| `dbx-recent-connection-ids-v1` | `lib/connection/recentConnections.ts` | Recently used connection ids (most recent first) | JSON `string[]`, max 5 |
| `dbx-connection-picker-view` | `lib/connection/connectionPickerViewPreference.ts` | New-connection picker layout | `"icon"` / `"list"`; default `"icon"` |
| `dbx-pinned-tree-nodes` | `stores/connectionStore.ts` | LEGACY pinned sidebar tree node ids (ordered) | JSON `string[]`. Desktop: `load_pinned_tree_node_ids` / `save_pinned_tree_node_ids` |
| `dbx-sidebar-table-name-filters` | `stores/connectionStore.ts` | Sidebar table name include/exclude filters per scope | JSON `Record<scopeKey, { includePatterns: string[]; excludePatterns: string[] }>` |
| `dbx-timeout-inheritance-backup-v1` | `lib/connection/timeoutInheritanceBackup.ts` | Snapshot of per-connection timeouts before they inherit the global timeout | JSON `{ version: 1, globalConnectTimeoutSecs, globalQueryTimeoutSecs, connectSnapshots: Record<id, number>, querySnapshots: Record<id, number> }` |
| `dbx-app-state:` | `lib/backend/browserAppStateStorage.ts` | Browser-mode fallback for `editor_settings`, `open_tabs`, `saved_sql_editor_positions`, `transfer_task_library` when IndexedDB `dbx-app-state` (store `state`) is unavailable. Key is `dbx-app-state:<name>` | JSON of the named state. Not used by the desktop build |

## Saved SQL, files, history

| Key | Source | Stores | Value shape |
|-----|--------|--------|-------------|
| `dbx-saved-sql-library` | `stores/savedSqlStore.ts` | LEGACY saved SQL library | JSON folders+files; migrated through `save_saved_sql_folder` / `save_saved_sql_file`, then removed |
| `dbx-saved-sql-editor-positions` | `lib/app/savedSqlEditorPosition.ts` | LEGACY cursor/scroll position per saved SQL file | JSON `SavedSqlEditorPosition[]` (`savedSqlId`, `selection {anchor, head}`, `viewport {scrollTop, scrollLeft}`, text `anchor {before, after}`, `updatedAt`), max 200. Desktop: `load_saved_sql_editor_positions` / `save_saved_sql_editor_positions` |
| `dbx-external-sql-file-targets-v1` | `lib/sql/externalSqlFileTarget.ts` | Connection/database association for externally opened `.sql` files | JSON array of `{ path, connectionId, database, catalog?, schema?, updatedAt }`, max 200, newest first |
| `dbx-sql-file-folders` | `lib/sqlFile/sqlFileFolders.ts` | Folders shown in the SQL file panel | JSON `string[]` of absolute paths |
| `dbx-sql-file-filter` | `lib/sqlFile/sqlFileFolders.ts` | SQL file panel file name filter (glob or regex) | string; default `*.sql` |
| `dbx-sql-parameter-history` | `lib/sql/sqlParameterHistory.ts` | Remembered values per `:param` name | JSON `{ version: 1, parameters: Record<name, SqlParameterInput[]> }`, 8 per name |
| `dbx-sql-execution-target-groups` | `stores/sqlExecutionTargetGroupStore.ts` | Named multi-database execution target groups | JSON `{ version: 1, groups: { id, name, databaseType, targets[], createdAt, updatedAt, lastUsedAt? }[] }` (legacy: bare array accepted) |
| `dbx:code-snapshot-settings` | `components/codeSnapshot/CodeSnapshotDialog.vue` | Code snapshot dialog options | JSON `{ appearance: "light"\|"dark", showTrafficLights, showLineNumbers }` |
| `dbx:delimited-list-settings` | `components/editor/DelimitedListDialog.vue` | Delimited-list dialog options | JSON `{ columnDelimiter: "\\n", resultDelimiter: ",", quoteChar: "'", wrapColumn: 80, prefixText, suffixText }` |

## Data grid

| Key | Source | Stores | Value shape |
|-----|--------|--------|-------------|
| `dbx-data-grid-column-layout:` | `lib/dataGrid/dataGridColumnLayoutStorage.ts` | Column order and hidden columns per result scope. Key is prefix + scope key (connection, database, schema, table or normalized SQL, column signature) | JSON `{ version, orderKeys: string[], hiddenKeys: string[] }`; legacy `{ version, columnSignature?, order }` still read |
| `dbx-data-grid-table-column-order:` | `lib/dataGrid/dataGridColumnLayoutStorage.ts` | Column order per table (shared by all queries on the table) | JSON `{ version, order: string[] }`; change broadcast by `TABLE_DATA_GRID_COLUMN_ORDER_CHANGED_EVENT` (`dbx:table-data-grid-column-order-changed`) |
| `dbx-data-grid-frozen-columns:` | `lib/dataGrid/dataGridColumnLayoutStorage.ts` | Frozen column count per scope | JSON `{ frozenCount: number, orderBeforeFreeze: string[] \| null }` (legacy: bare number) |
| `dbx-document-grid-column-visibility:v1:` | `lib/document/documentGridColumnVisibilityStorage.ts` | LEGACY hidden columns of document (Mongo) grids, migrated into column layout | JSON `string[]` of hidden column keys |
| `dbx-data-grid-condition-history` | `lib/dataGrid/dataGridConditionHistory.ts` | WHERE / ORDER BY input history per table | JSON `{ version: 1, scopes: Record<"kind\u0001conn\u0001db\u0001schema\u0001table", string[]> }`, 20 per scope |
| `dbx-data-grid-structured-filters` | `lib/dataGrid/dataGridFilterBuilderPersistence.ts` | Filter-builder state per result scope | JSON `{ version: 1, entries }` (each entry: scopeKey, manualWhereInput, rules, appliedWhereInput, serverColumnFilters), max 128 entries |
| `dbx-copy-column-names-separator` | `lib/dataGrid/dataGridColumnNameCopy.ts` | Separator for "copy column names" | `"tab"` / `"comma"` / `"newline"` / `"comma-newline"` |
| `dbx-cell-detail-formatted-json-edit-warning-count` | `components/grid/DataGrid.vue` | How many times the formatted-JSON edit warning was shown | integer string; warning stops at 3 |
| `dbx-filter-builder-value-shortcut-hint-days` | `components/grid/DataGridFilterBuilder.vue` | Days on which the value-shortcut hint was shown | JSON `{ date, count }[]`; max 3 days, 2 per day |
| `dbx-layer-preview-custom-basemap` | `lib/dataGrid/customBasemap.ts` | Custom map basemap for geometry layer preview (sessionStorage) | JSON `{ name, url, overlayUrl, attribution, maxZoom }` |
| `dbx-layer-preview-selected-basemap` | `lib/dataGrid/customBasemap.ts` | Selected basemap id (sessionStorage) | string id |
| `dbx-structure-editor-column-widths` | `components/structure/TableStructureEditor.vue` | Column grid widths per density | JSON `Partial<Record<StructureEditorDensity, number[]>>` |
| `dbx-structure-editor-index-column-widths` | `components/structure/TableStructureEditor.vue` | Index grid widths per density | JSON `Partial<Record<StructureEditorDensity, number[]>>` |
| `dbx-structure-editor-sql-preview-collapsed` | `components/structure/TableStructureEditor.vue` | SQL preview collapsed in table structure editor | `"true"` / `"false"` |

## Diagram and schema diff

| Key | Source | Stores | Value shape |
|-----|--------|--------|-------------|
| `dbx:diagram:<kind>:v1:<connectionId>:<database>:<schema>` | `lib/diagram/draft-storage.ts` | ER diagram state per schema. `kind` is `draft-tables` (`DiagramTable[]`), `layers` (`DiagramLayer[]`), `positions` (`Record<table, {x,y}>`), `live-patches` (`LiveTablePatch[]`) | JSON per kind |
| `dbx:diagram:<kind>:v1:...` (match) | `lib/diagram/match-storage.ts` | Auto relationship matching: `match-confirms` / `match-ignores` (`string[]`), `match-rules` (`MatchRule[]`) | JSON arrays |
| `dbx:diagram:relationships:v1:<connectionId>:<database>:<schema>` | `components/diagram/SchemaDiagramDialog.vue` | User-defined (custom) relationships | JSON array of relationships (with source/target cardinality) |
| `dbx:diagram:match-enabled` | `lib/diagram/match-storage.ts` | Auto relationship matching on | `"true"` / `"false"`; missing = on |
| `dbx-schema-diff-configs` | `composables/useSchemaDiffConfig.ts` | Saved schema diff configurations | JSON `SchemaDiffConfig[]` |
| `dbx-schema-diff-history` | `composables/useSchemaDiffConfig.ts` | Recently used schema diff configs | JSON `SchemaDiffConfig[]`, max 10 |
| `dbx-schema-diff-size` | `components/diff/SchemaDiffDialog.vue` | Schema diff dialog size | JSON `{ width: "NNNpx", height: "NNNpx" }` |
| `dbx-schema-diff-splitpanes-v2` | `components/diff/SchemaDiffDialog.vue` | Schema diff split sizes | JSON array of pane percent sizes |

## Database-specific browsers

| Key | Source | Stores | Value shape |
|-----|--------|--------|-------------|
| `dbx-redis-key-search-history` | `lib/redis/redisKeySearchHistory.ts` | Key search history per connection+db | JSON `{ version: 1, scopes: Record<string, string[]> }`, 20 per scope |
| `dbx-redis-value-format` | `components/redis/RedisValueViewer.vue` | Last chosen value view format | `"utf8"` (default) / `"ascii"` / `"binary"` / `"json"` / `"hex"` / `"base64"`; legacy `"raw"` maps to `"utf8"` |
| `dbx-redis-value-codec` | `components/redis/RedisValueViewer.vue` | Last chosen value codec (decode) | `RedisValueCodec` string; default `"none"` |
| `dbx-redis-json-word-wrap` | `components/redis/RedisValueViewer.vue` | JSON view word wrap | `"true"` / `"false"`; wrap on unless `"false"` |
| `dbx-redis-json-unicode-mode` | `components/redis/RedisValueViewer.vue` | JSON unicode display | `"decoded"` (default) / `"raw"` |
| `dbx-redis-auto-refresh-enabled-v2` | `components/redis/RedisValueViewer.vue` | Value auto-refresh on | `"true"` / `"false"` |
| `dbx-redis-auto-refresh-interval-seconds-v2` | `components/redis/RedisValueViewer.vue` | Value auto-refresh interval | integer seconds string |
| `dbx-kv-browser-split-size` | `components/kv/KvKeyBrowser.vue` | Key list / value split | percent, valid 20..70; default 38 |
| `dbx-hbase-row-limit` | `lib/hbase/hbaseBrowserPreferences.ts` | HBase scan row limit | one of `"50"`,`"100"`,`"200"`,`"500"`; default `"100"` |
| `dbx-nacos-admin-split-size` | `components/nacos/NacosAdminConsole.vue` | Nacos admin split | percent, valid 20..80; default 42 |
| `dbx-nacos-config-page-size` | `components/nacos/NacosAdminConsole.vue` | Nacos config list page size | one of 20,50,100,200,500; default 20 |
| `dbx-nacos-config-list-column-widths` | `composables/useNacosConfigListColumnResize.ts` | Nacos config list column widths | JSON normalized widths object |
| `dbx-nacos-config-list-hidden-columns` | `composables/useNacosConfigListColumnResize.ts` | Nacos config list hidden columns | JSON `string[]` |
| `dbx-mqtt-payload-height` | `components/mqtt/MqttPublishDialog.vue` | MQTT payload editor height (px) | integer string; min 60 |
| `dbx-mqtt-publish-panel-collapsed` | `components/mqtt/MqttAdminConsole.vue` | MQTT publish panel collapsed | `"true"` / `"false"` |
| `dbx:meilisearch:key-columns:v1` | `lib/meilisearch/meilisearchKeyColumns.ts` | Visible columns of the API key table | JSON `{ visible: ("name"\|"key"\|"uid"\|"actions"\|"indexes"\|"expiresAt")[] }` |
| `dbx:meilisearch:task-columns:v1` | `lib/meilisearch/meilisearchTaskColumns.ts` | Visible columns of the task table | JSON `{ version: 1, visible: string[] }` (uid, index, type, status, details, enqueuedAt, startedAt, finishedAt, duration) |
| `dbx:sqlserver-trace:pending-sessions:v1` | `lib/sqlserver/sqlServerActivityTraceRuntime.ts` | SQL Server trace sessions started but not yet stopped (for cleanup after a crash) | JSON array of `{ connectionId, database, sessionName, ... }` |

## Backup

| Key | Source | Stores | Value shape |
|-----|--------|--------|-------------|
| `dbx-database-backup-schedules` | `lib/backup/scheduledDatabaseBackup.ts` | Scheduled database backup definitions | JSON `DatabaseBackupSchedule[]` |
| `dbx-database-backup-runs` | `lib/backup/scheduledDatabaseBackup.ts` | Backup run history | JSON `DatabaseBackupRun[]`, newest first, max 200 |

## Startup and caches (not user data)

| Key | Source | Stores | Value shape |
|-----|--------|--------|-------------|
| `dbx-startup-preload-retry` | `lib/startup/startupPreloadRecovery.ts` | sessionStorage guard so a failed Vite preload reloads the window once | `"1"` |
| `dbx-metadata-cache:` | `lib/metadata/metadataRuntimeCache.ts` | NOT persisted. Prefix of in-memory metadata cache keys (`dbx-metadata-cache:<connection>:...`) | in-memory only |
| `dbx:sidebar-table-search-index-manifest-v1` | `stores/connectionStore.ts` | NOT localStorage. Key for the backend schema cache holding the sidebar table search index manifest | backend `load_schema_cache` / `save_schema_cache` payload |

## Other persistent browser stores (not localStorage)

- IndexedDB `dbx-app-state` store `state` (`lib/backend/browserAppStateStorage.ts`): browser-mode only, see `dbx-app-state:` above.
- IndexedDB `dbx-tab-runtime-cache` (`lib/tabs/tabResultCache.ts`): cached query result sets for restored tabs (object stores `resultSnapshots`, `resultSnapshotMetadata`; referenced by `resultCacheKey` in `SavedOpenTab`).
