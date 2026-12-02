# App shell inventory

Area: `App.vue`, `components/layout`, `components/tabs`, `components/common`, `components/ui`, `components/quick-open`, `components/search`, `components/settings`, `components/config`, `components/auth`, `components/docs`, `components/icons`, plus the standalone documentation viewer (`docs/`, `docs-export/`).

Format: see `README.md`. Paths are relative to `apps/desktop/src/`. "Backend calls" are Tauri command names; where a component reaches the backend only through a store or composable, the store/composable is named and the commands it uses are listed when they were verified.

Cross-cutting facts that several entries refer to:

- **Keyboard shortcuts are user-rebindable.** All defaults live in `lib/editor/shortcutRegistry.ts` (`SHORTCUT_DEFINITIONS`, stored in `EditorSettings.shortcuts`, `Mod` = Cmd on macOS, Ctrl elsewhere). The global (scope `global`) defaults handled by `App.vue` are listed once under `### App.vue` and are not repeated per component.
- **Tab modes** rendered by `ContentArea.vue` (`QueryTab.mode`): `query`, `data`, `structure`, `databases`, `objects`, `users`, `redis`, `redis-dashboard`, `mongo`, `mongo-bucket`, `mongo-gridfs`, `vector`, `hbase`, `meilisearch`, `meilisearch-system`, `mysql-dashboard`, `postgres-dashboard`, `xugu-dashboard`, `processlist`, `sqlserver-trace`, `dameng-users`, `dameng-roles`, `dameng-jobs`, `dolt-version-control`, `consul`, `consul-overview`, `etcd`, `etcd-dashboard`, `etcd-access-control`, `zookeeper`, `mq`, `mqtt`, `nacos`, `nacos-dashboard`, `nacos-access-control`. The modes `consul*`, `etcd*`, `zookeeper`, `mq`, `mqtt`, `nacos*`, `hbase`, `meilisearch*` belong to areas excluded from Lite (see README); the shell must still route to them only if the rewrite keeps them.
- **Desktop vs web build.** `isTauriRuntime()` picks `lib/backend/tauri.ts` (Tauri `invoke`) or `lib/backend/http.ts` (HTTP to a server). The GPUI rewrite is desktop-only; entries mark web-only behaviour as such.
- **Locales:** `az`, `en`, `es`, `it`, `ja`, `ko`, `pt-BR`, `tr`, `zh-CN`, `zh-TW` (`i18n/index.ts`); English is the bundled default, others are lazy-loaded.

---

## Application root

### App.vue
- Purpose: Root component. Boots the app (`initApp`: editor settings, connections from disk, open tabs, AI configs, desktop settings, updater, prompt templates, saved SQL, saved SQL editor positions), lays out toolbar / sidebar / tab bar / editor workspace / right-side panels, hosts global dialogs, global keyboard handling, toasts, UI zoom, background image, zen mode, detached windows, file drop, deep links and update checks.
- User actions: New query; new connection; toggle sidebar; toggle right panels (AI, history, SQL library, SQL file panel; optionally mutually exclusive via `toolbarItems.exclusiveRightSidebarPanels`); open settings page / driver store page as tabs; open Quick Open; switch tabs (by index, adjacent, history back/forward, MRU switcher); close tab / close other tabs (asks to save unsaved SQL tabs); save SQL to library (dialog with name + folder picker, or "Save to file" on desktop); execute / execute in new result tab / explain; send selection to AI; fix error with AI; UI zoom in/out/reset; zen mode for `data` and `nacos` tabs; detach a tab to its own window and return it; drag-and-drop files (SQL files open in editor tabs, CSV/Parquet/JSON data files open as one-shot DuckDB preview connection `[Preview] <name>`, `.db` files open as connections); open connection/AI-config deep links; check for / download / install updates; quit with unsaved-tab and running-AI-run prompts; close action prompt (minimize to tray vs quit).
- Shortcuts: Defaults from `shortcutRegistry.ts`, all handled in `handleKeydown`: `Mod+T` new query; `Mod+,` open settings; `Mod+W` close tab (settings page / driver store page / active tab; first clears query results if any); `Alt+Mod+W` (macOS) / `Shift+Alt+W` (others) close other tabs; `Mod+F` focus search (result grid or sidebar); `Mod+P` quick open; `Ctrl+Mod+I` (macOS) / `Ctrl+Alt+I` (others) toggle AI panel; `Mod+B` toggle sidebar; `Shift+Mod+F12` toggle zen mode; `F5` refresh data; toggle results pane (no default); `Ctrl+Tab` tab switcher (hold-and-release MRU switcher, handled in capture phase); `Shift+Mod+[` / `Shift+Mod+]` previous / next tab; `Mod+1`..`Mod+9` switch to tab N; `Ctrl+Alt+ArrowLeft/Right` (macOS) / `Mod+Alt+ArrowLeft/Right` (others) tab history back/forward; `Mod+S` save SQL to library (query tabs); `Mod+Enter` execute and `Mod+\` execute in new result tab (only inside `[data-query-editor-root]`, fallback for IME); `Mod+Shift+A` send selection to AI; `Mod+R` handled by active surface (`handleModRTarget`); `Mod+=` / `Mod+-` / `Mod+0` UI zoom in/out/reset (desktop, also NumpadAdd/NumpadSubtract/Numpad0 with Mod); go-to-column (grid scope, no default); browser reload shortcuts are swallowed on desktop. Select-all is handled natively in the capture phase (`handleNativeSelectAll`).
- Context menu: Global `contextmenu` listener (desktop only) suppresses the native webview menu except inside inputs/textareas/contenteditable and elements marked `[data-reka-collection-item]`, `[data-radix-vue-collection-item]` or `[data-context-menu]`. macOS Ctrl+click is stopped from acting as a click.
- Backend calls: `load_detached_tab_handoff`, `save_detached_tab_handoff`, `delete_detached_tab_handoff`, `approve_detached_window_close`, `list_installed_agents`, `read_external_sql_file`, `write_external_sql_file`, `save_external_sql_file`, `pending_open_sql_files`, `pending_open_db_files`, `pending_open_connection_links`, `pending_open_ai_config_links`, `get_object_source`, `list_schemas`; via `composables/useTauriEvents.ts` events `mcp-open-table`, `mcp-reload-connections`, `mcp-execute-query`, `dbx-open-sql-files`, `dbx-open-db-files`, `dbx-open-connection-links`, `dbx-open-ai-config-links`; via `useCloseActionPrompt.ts` event `dbx-app-close-requested`; via `useAppUpdater.ts` event `update-download-progress`; via `lib/app/updatePreparation.ts` events `dbx:update-prepare`, `dbx:update-prepared`, `dbx:update-release`; drag-drop through `getCurrentWebview().onDragDropEvent` (re-dispatched as DOM event `dbx:tauri-file-drop`, panels may cancel it); detached-window events `dbx:detached-tab-ready`, `dbx:detached-tab-return-requested`, `dbx:detached-tab-dragging`, `dbx:detached-tab-dropped`, `dbx:detached-tab-lost`, `dbx:detached-tab-close-requested`, `dbx:detached-tab-return-complete`. Web build: `GET /api/auth/check`.
- Persisted keys: `dbx-sidebar-open`, `dbx-ai-panel-open`, `dbx-sql-library-open`, `dbx-sql-file-panel-open` (plus width keys via `usePanelResize`: `dbx-sidebar-width`, `dbx-ai-panel-width`, `dbx-history-width`, `dbx-sql-library-width`, `dbx-sql-file-panel-width`, `dbx-tab-bar-width`, `dbx-tab-bar-collapsed`).
- Notes: Window events on `window`: `dbx-open-driver-store`, `dbx:activate-query-surface`, `dbx-mcp-status-changed`, `dbx:ai-run-notify`, `dbx:ui-scale-applied`, `dbx:before-tab-switch`. Update notification checks run 10 s after start, then every `UPDATE_CHECK_INTERVAL_MS`, only when `updateNotificationsEnabled`. Detached window context (`isDetachedWindowContext`) shows only `DetachedTabHeader` plus the single tab's workspace (no toolbar, sidebar or tab bar). Minimum window size is 760x600 (CSS min width/height). Frameless window frame drawn on Linux (`shouldDrawDesktopWindowFrame`). Application background image support (`appBackgroundObjectUrl`). Mounts components from other areas: `DriverStorePage` (= `components/config/DriverStoreDialog.vue`), `EditorSettingsPage` (= `components/editor/EditorSettingsDialog.vue`, variant "page"), `AiAssistant`, `QueryHistory`, `MultiDbExecuteDialog`, `ExternalSqlFileChangeDialog`, `QueryEditorDdlViewDialog`, `QueryEditorObjectSourceDialog`.

---

## components/layout

### components/layout/AppDialogs.vue
- Purpose: Single host that mounts the app-level dialogs on demand and re-emits their events to `App.vue` (connection dialog, danger confirm, SQL parameters, import/export of connections, transfer, SQL file execution, schema diff, data compare, diagram, lineage, database search, export, import, data generate, Mongo import, docs, SSH host key prompt, connection password prompt, config passphrase and connection pick).
- User actions: Hosts: new/edit connection (`ConnectionDialog`), dangerous-SQL confirm with "do not ask again" (`DangerConfirmDialog`), SQL parameter prompt (`SqlParameterDialog`), connection config export/import selection and passphrase (`ConfigConnectionSelectDialog`, `ConfigPassphraseDialog`), data transfer, SQL file execution, schema diff, data compare, schema diagram, field lineage, database-wide search, table/database export, table import, data generation, Mongo import, database docs, SSH host key trust prompt, connection password prompt.
- Shortcuts: -
- Context menu: -
- Backend calls: - (each hosted dialog calls its own commands; see their inventories)
- Persisted keys: -
- Notes: Emits `connectStarted/Succeeded/Failed`, `openDriverStore`, `openTunnelProfileSettings`, `openConnectionSettings(connectionId, "advanced")`, `openDiagramTarget`, `openLineageTarget`, `openDatabaseSearchTarget`, `dangerConfirm`, `sqlParametersConfirm(sql)`. State sources are in `composables/useDialogSources.ts`.

### components/layout/AppToolbar.vue
- Purpose: Top toolbar (40 px, also the window drag region) with primary actions, right-side panel toggles, theme cycle and update indicator. Items collapse into overflow menus as the window narrows.
- User actions: New Connection; New Query; Data Transfer (disabled without connections); Driver Manager (with updatable driver count badge); overflow "More" menu: Execute SQL File, Compare Schemas, Compare Data; Check for updates / download progress / "Update installed, restart" indicator (`ToolbarUpdateIcon`); background tasks popover (`ExportProgressPopover`); toggle SQL Library; toggle SQL Files; toggle History; toggle AI (badge with active AI run count, turns amber for runs awaiting write confirmation); cycle theme (Light, Dark, Follow System, with a toast); open GitHub; open Settings (opens the `mcp` tab when an MCP update is available, else `appearance`); expand sidebar when it is collapsed; double-click empty toolbar area toggles maximize (web build only). Each item is individually hidden by `EditorSettings.toolbarItems` (`dataTransfer`, `driverManager`, `sqlFile`, `schemaDiff`, `dataCompare`, `checkUpdates`, `sqlLibrary`, `sqlFileTree`, `history`, `ai`, `theme`, `github`, plus `exclusiveRightSidebarPanels`).
- Shortcuts: tooltips show the user's bound shortcuts; actions themselves are handled in `App.vue`.
- Context menu: -
- Backend calls: - (emits `new-connection`, `new-query`, `expand-sidebar`, `set-theme-mode`, `toggle-ai`, `toggle-history`, `toggle-sql-library`, `toggle-sql-file-panel`, `open-github`, `open-settings`, `open-driver-store`, `check-updates`, `open-transfer`, `open-sql-file`, `open-schema-diff`, `open-data-compare`)
- Persisted keys: - (toolbar item visibility is in `EditorSettings.toolbarItems`)
- Notes: macOS reserves an inset for the traffic lights (`MAC_TRAFFIC_LIGHT_X = 16`, reserved inset 70 px scaled by UI scale); Windows/Linux render `WindowControls`. Overflow measured with a `ResizeObserver` (`scheduleToolbarLayout`). Hidden in detached windows.

### components/layout/AppSidebar.vue
- Purpose: Left sidebar panel: connections header, connection tree (`components/sidebar/ConnectionTree.vue`), multi-select toolbar and import/export menu.
- User actions: Collapse sidebar; refresh tree; collapse all tree nodes; New Group; import connections (DBX config, Navicat NCX, DBeaver, DataGrip) and Export Connections via an Import / Export dropdown; connection multi-select mode (select all / deselect all, "Selected N", Move to Group (including Ungrouped), Delete Selected N Connections with confirmation, Exit selection); create group from selection (name prompt); resize by dragging the right edge (`startResize`); focus the tree search box (`focusSearch`, used by `Mod+F`); add tree nodes to AI (`add-to-ai`).
- Shortcuts: `Mod+F` focus search (via App); exit multi-select via `isExitConnectionMultiSelectionShortcut` (Escape, ignored when focus is in an editable target).
- Context menu: - (tree context menus live in `components/sidebar/TreeItem.vue`)
- Backend calls: none directly; via `connectionStore` (`load_connections`, `save_connections`, `connect_db`)
- Persisted keys: `dbx-sidebar-width` (set by parent)
- Notes: Emits `import(source)`, `export`, `startResize`, `collapse`, `open-settings(initialTab)`, `add-to-ai`. `classicLayout` prop switches panel chrome (no rounded border) for `isClassicLayout`.

### components/layout/AppTabBar.vue
- Purpose: Wrapper that hosts the tab bar area for the main window: the driver store page and settings page (which are tab-like pages), and the unsaved-changes confirmation popovers for closing tabs or quitting.
- User actions: Activate / close the Settings page tab; activate / close the Driver Store page tab; save tab; unsaved-changes prompt when closing one tab ("Save", "Discard") or when closing several / quitting ("Save all", "Discard all", "Cancel", with a hover list of the unsaved tabs "View N tabs"); detach tab to new window (desktop); highlight drop zone while dragging a detached window back (`detachedDropTarget`).
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: `dbx-tab-bar-width`, `dbx-tab-bar-collapsed` (props from `usePanelResize`)
- Notes: Exposes `closeOtherActiveTabs()` for `closeOtherTabs` shortcut. Emits `discard-tab-close`, `save-all-tab-close`, `discard-all-tab-close`, `cancel-tab-close`. Styles in `appTabBar.css`. Content slot holds `DriverStorePage` and `EditorSettingsPage`.

### components/layout/CloseActionPromptDialog.vue
- Purpose: First-time prompt when the user clicks the window close button on desktop.
- User actions: "Minimize to tray" or "Quit DBX" (description says the choice can be changed in settings).
- Shortcuts: -
- Context menu: -
- Backend calls: via `useCloseActionPrompt` (event `dbx-app-close-requested`; saves `close_action_prompted` / `quit_on_close` through `save_desktop_settings`)
- Persisted keys: - (stored in desktop settings)
- Notes: Shown only when `isDesktop && showCloseActionPrompt`.

### components/layout/AiRunsClosePromptDialog.vue
- Purpose: Warns that quitting will interrupt running or queued AI tasks.
- User actions: Cancel; "Quit and interrupt".
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Count comes from `blockingDesktopAiRunsForQuit` (`lib/ai/desktopAiRunRegistry.ts`).

### components/layout/ContentArea.vue
- Purpose: Renders the active tab's content by `activeTab.mode` and owns the SQL result area: production-session strip, result views (table data, messages, summary, chart, explain/profile), result run tabs, data-grid view options and the editor/result split.
- User actions: Result run tabs (list or tiled display): select run, remove run, pin/unpin, auto-keep results toggle, close current result, "Result sets" navigator; result views Table Data / Messages / Summary / Chart (`QueryResultViewSwitcher`) plus Explain Plan, Profile and "Save Results" archive (`QueryResultToolbarActions`); grid view options popover: result run display (List / Tiled), render mode (Canvas / DOM), column width density, table font size +/-, search mode (Filter / Highlight), transpose single/multi-row, numeric column align (Left / Right), boolean display (Dropdown / Check), data type colors, hide NULL columns; batch execution recovery for multi-statement scripts (Retry, Skip, Skip all, dismiss) and execution summary (preview / focus failed statement, copy error); Edit table structure, View DDL, generate data, import table from the data toolbar; Redis MONITOR panel with stop; "Reload" for unavailable data tabs; show/hide results pane; per-tab editor/result split with draggable divider.
- Shortcuts: `Mod+R` (empty-state hint; routed to the surface via `handleModRTarget`); result run tabs support ArrowLeft/ArrowRight/Home/End; ResultSet navigator Enter/ArrowUp/ArrowDown; empty editor hints show "press Cmd/Ctrl+Enter to execute" and "Cmd/Ctrl+S to save SQL". Exposed to `App.vue`: `focusSearch`, `openGoToColumn`, `refreshData`, `toggleResultsPane`, `requestQueryEditorExecute`, `requestQueryEditorExecuteInNewResultTab`, `requestQueryEditorPreviewChanges`, `shouldBlockQueryEditorExecutionShortcut`, `pasteClipboardAsSqlInCondition`, `applyTableStructureChanges`, `insertRedisCommand`, `executeRedisCommand`, `previewStatementRange`, `focusStatementRange`, `refreshQueryEditorCompletionCache`.
- Context menu: Result run tab menu (`resultRunContextMenuItems`): Unpin all result tabs, Close other result tabs, Close result tabs to the left / right, remove.
- Backend calls: `mongoUpdateDocument` (Mongo inline edit); everything else flows through `queryStore` (execute, page, sort, cancel), `connectionStore` and the child components of each tab mode.
- Persisted keys: `dbx-results-pane-size`
- Notes: Default results pane size 68 %. Production connections show a red "Production environment" strip (`ProductionContextBadge`). Listens to `dbx:ui-scale-applied` and `dbx-refresh-active-kv-browser`. Element Search (Elasticsearch/Easysearch) results use `ElasticsearchJsonResponsePanel` / `ElasticsearchProfilePanel` from `components/common`. Lazy-loads the per-mode components (admin consoles, Redis, Mongo, vector, HBase, Meilisearch, Consul, etcd, ZooKeeper, MQ, MQTT, Nacos, Dolt, SQL Server trace ...).

### components/layout/DetachedTabHeader.vue
- Purpose: Title bar of a detached (separate window) tab: drag handle, title with dirty marker, window buttons.
- User actions: Return to main window; minimize; maximize / restore; close window; drag the handle back over the main window to re-dock (emits `drag-start`, `dragging`, `drag-end` with screen position).
- Shortcuts: -
- Context menu: -
- Backend calls: window minimize/maximize/close through Tauri window API; return/close handled in `App.vue` (`requestDetachedReturn`, `approve_detached_window_close`)
- Persisted keys: -
- Notes: Tooltips: "Drag this handle to the main window", "Return to main window".

### components/layout/EditorGroup.vue
- Purpose: One editor group (a pane that owns its own tab strip, toolbar and active surface). The workspace can hold several groups (split right / split down).
- User actions: Focus the group on click; shows "No open tabs" when empty; forwards tab events (`activate-tab`, `locate-tab`, `toggle-zen-mode`, `start-resize`, `toggle-collapse`, `detach-tab`) and all content-surface events (`ContentAreaSurfaceEmits`: `execute`, `executeInNewResultTab`, `cancel`, `explain`, `editorUpdate`, `reload`, `paginate`, `sort`, `executeSql`, `clickTable`, `viewTableData`, `fixWithAi`, `sendSelectionToAi`, `saveSql` ...).
- Shortcuts: exposes `shouldBlockQueryEditorExecutionShortcut`
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Composes `EditorGroupTabBar`, `EditorToolbar`, `QueryEditorSurface`, `ContentArea`. Toolbar actions injected through `EDITOR_TOOLBAR_ACTIONS` (`editorToolbarActions.ts`); preview tabs via `isPreviewTab`.

### components/layout/EditorGroupTabBar.vue
- Purpose: The tab strip for an editor group: horizontal (top/bottom) or vertical (left/right) placement, grouping, sorting, pinning, renaming, overflow list, drag reorder and split controls.
- User actions: Click to activate a tab; double-click a `data` tab toggles zen mode, double-click another tab starts rename (`handleTabDoubleClick`); close tab (button); pin / unpin tab; rename tab inline (Enter commits, Escape cancels); search open tabs ("Search open tabs..." in the overflow popover, "No matching tabs"); tab organization popover: Tab bar position (Top, Bottom, Left side, Right side), Group by (No grouping, database type, database, connection), Sort by (Manual order, Creation time, Tab name); collapse / expand all groups; edit tab group (name up to 80 chars, color: default / custom, Reset, Save); close tab group; show full vs shortened tab titles; Settings page and Driver Store page pseudo-tabs (activate with Enter/Space, close); locate tab in sidebar; toggle zen mode; resize vertical tab bar by dragging; collapse vertical tab bar; "Open in new window" (detach).
- Shortcuts: Enter / Space on the settings and driver store pseudo-tabs; Enter / Escape in rename and group-name inputs.
- Context menu: Tab menu: Rename Tab, Pin Tab / Unpin Tab, Copy Name, Open in new window, Split Right, Split Down, Change Split Direction, Unsplit, Close Tab, Close Other Tabs, Close Tabs to the Left, Close Tabs to the Right, Close All Tabs; tab-group header menu: Edit Tab Group, Reset Tab Group, Collapse All, Expand All, Close Tab Group; special-page tab menu (Settings / Driver Store): Show Full Tab Titles / Shorten Tab Titles, Close Tab, Close Other Tabs, Close All Tabs.
- Backend calls: via `queryStore` (`togglePinnedTab`, `closeTab`, rename) and `settingsStore` (saves tab layout settings; failure toast "Could not save tab settings")
- Persisted keys: - (tab placement, grouping, sort, compact titles are in `EditorSettings`: `tabLayout`, `tabPlacement`, `tabGroupMode`, `tabSortMode`)
- Notes: Dispatches window event `dbx:before-tab-switch`. 1789 lines; contains the per-mode tab icon chain mirrored by `TabModeIcon.vue`. Portal for the group tab bar in `groupTabBarPortal.ts`.

### components/layout/EditorToolbar.vue
- Purpose: Toolbar above the SQL editor: run controls, connection / catalog / database / schema pickers, transaction controls and editor helpers.
- User actions: Execute (selection or query) / Stop query (`toolbarExecute`, `executePointerDown`, `cancel`); Preview changes; Explain plan (modes explain / autotrace, "EXPLAIN ANALYZE", "Actual execution plan (SET STATISTICS XML)", Stop explain); Format SQL; Compress SQL; toggle upper / lower keyword case; toggle SQL semantic diagnostics; toggle INSERT column hints; Save to SQL Library (`saveSql(tabId)`) or "Save to Original File" for external files; Open SQL file; Import Result Archive; ExPaste (paste clipboard as IN condition); Multi-db execute; "Block dangerous commands" toggle for Redis; connection picker (searchable); catalog / database / schema pickers (searchable, "Set Default", "Clear database"); transaction mode Auto Commit vs Manual Transaction, Commit, Rollback, notice "Transaction auto-rolled back after 5 minutes of inactivity"; "More actions" overflow.
- Shortcuts: Execute tooltip shows the bound `executeSql` shortcut (default `Mod+Enter`).
- Context menu: -
- Backend calls: - (emits to `App.vue`/`queryStore`; catalog and schema lists via `connectionStore`)
- Persisted keys: -
- Notes: Shows `ProductionContextBadge` on production connections. Emits `changeConnection`, `changeCatalog`, `changeDatabase`, `changeSchema`, `commit`, `rollback`, `dismissTxnRolledBack`, `update:explainMode`.

### components/layout/QueryEditorSurface.vue
- Purpose: Thin surface wrapper that mounts `ContentArea` in "editor" role (SQL editor part) for a tab and forwards surface events.
- User actions: -
- Shortcuts: exposes `shouldBlockQueryEditorExecutionShortcut`
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Pair of `QueryResultSurface.vue`; both defined by `querySurfaces.ts` (`ContentAreaSurfaceEmits`).

### components/layout/QueryMessagesView.vue
- Purpose: Renders the "Messages" result view (server notices / PRINT output) with optional message code.
- User actions: -
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Empty state "No messages"; code shown as "Code: {code}".

### components/layout/QueryResultSurface.vue
- Purpose: Surface wrapper that mounts `ContentArea` in "result only" role for a tab (used when the result pane is split from the editor into the shared workspace).
- User actions: -
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Counterpart of `QueryEditorSurface.vue`.

### components/layout/QueryResultToolbarActions.vue
- Purpose: Result toolbar buttons next to the view switcher.
- User actions: Explain Plan view; Profile view; Save Results (export result archive).
- Shortcuts: -
- Context menu: -
- Backend calls: - (emits `selectExplain`, `selectProfile`, `exportArchive`; archive file written by `lib/query/queryResultArchiveFile`)
- Persisted keys: -
- Notes: -

### components/layout/QueryResultViewSwitcher.vue
- Purpose: Segmented switcher for the primary result view.
- User actions: Select Table Data, Summary, Chart or Messages (`selectView('result' | 'summary' | 'chart' | 'messages')`).
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Active view stored per tab in `QueryTab.uiState.activeOutputView`.

### components/layout/ResultSetNavigator.vue
- Purpose: Searchable popover list of all result sets of the active run ("All results (N)").
- User actions: Search by number, name or SQL ("Search number, name or SQL"); pick a result (`select(item)`).
- Shortcuts: ArrowDown / ArrowUp / Home / End move between items, Enter in the search box picks the first match.
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Empty state "No matching results".

### components/layout/SqlEditorWorkspace.vue
- Purpose: The main editor workspace: one or more `EditorGroup`s plus a shared result pane, split with `splitpanes`; handles split-right / split-down and the shared result surface.
- User actions: Drag the editor/result divider; show results ("Show results") when collapsed; split groups; forwards all `ContentAreaSurfaceEmits` plus `locate-tab`, `toggle-zen-mode`, `start-resize`, `toggle-collapse`, `detach-tab`.
- Shortcuts: exposes `shouldBlockQueryEditorExecutionShortcut`, `toggleResultsPane`
- Context menu: -
- Backend calls: -
- Persisted keys: `dbx-shared-results-pane-size`
- Notes: Shared result pane size valid range 12..80 %, default 32 %. Styles in `sqlEditorWorkspace.css`; group tab-bar portal in `groupTabBarPortal.ts`.

### components/layout/SqlFilePanel.vue
- Purpose: Right-side panel listing SQL files from user-chosen folders (desktop only).
- User actions: Open Folder (folder picker); Refresh all; Refresh folder; Remove folder; Expand all / Collapse all; New SQL file (name prompt, `.sql` appended); open file in editor; Execute SQL file (streaming executor for large files); Rename; Delete file (confirm "Delete {name}? This cannot be undone."); Reveal in file manager; Copy path; File name filter (glob such as `*.sql` or `*.sh`, or regular expression; invalid pattern keeps the previous one); close panel.
- Shortcuts: Enter confirms the filter, create and rename dialogs.
- Context menu: Panel: Open Folder, Refresh all (only when folders are open). Folder header: New SQL file, Reveal in file manager, Copy path, Expand all, Collapse all, Refresh folder, Remove folder. Sub-directory: New SQL file, Reveal in file manager, Copy path, Expand all, Collapse all. File: Open, Execute SQL file (only for SQL files), Reveal in file manager, Copy path, Rename, Delete file.
- Backend calls: `list_sql_files_in_folder`, `read_external_sql_file`, `create_sql_file_in_folder`, `rename_sql_file_in_folder`, `delete_sql_file_in_folder`, `reveal_path_in_file_manager`
- Persisted keys: `dbx-sql-file-folders`, `dbx-sql-file-filter`, `dbx-sql-file-panel-width`, `dbx-sql-file-panel-open`
- Notes: Shows toast "This feature is only available on desktop" on web. Files larger than the editor limit open the SQL File Execution dialog instead.

### components/layout/SqlLibraryPanel.vue
- Purpose: Right-side panel for the saved SQL library: folders and files stored in app data, with optional local sync directory.
- User actions: New Query; New SQL Folder / New Subfolder; open SQL; Open in Current Database; rename file / folder (Enter confirms, Escape cancels); delete file / folder with confirmation; multi-select with Batch Delete and "Move N SQL to Folder..."; drag and drop files into folders; export SQL, Export Folder, Export SQL Library; Import Local Folder / Import Into Folder (imports `.sql` files); Set Local Sync Directory / Disable Local Sync Directory; Open SQL Storage Directory; sort by Date Modified or by Folder Structure; Collapse all; search; Clear Selection; close panel.
- Shortcuts: Enter / Escape in rename inputs; Shift / Ctrl / Cmd modifiers for range / toggle selection.
- Context menu: Panel: New SQL Folder, New Query, Import Local Folder, Export SQL Library, Set Local Sync Directory, Disable Local Sync Directory, Open SQL Storage Directory. File: Open SQL, Open in Current Database (disabled without a current execution target), Move to Folder..., Export SQL, Rename SQL, Delete SQL. Folder: New Subfolder, New Query, Import Into Folder, Export Folder, Rename Folder, Delete Folder. Multi-selection: Move N SQL to Folder..., Batch Delete, Clear Selection.
- Backend calls: `open_saved_sql_storage_dir`, `list_sql_files_in_folder`, `read_external_sql_file`; library persistence via `savedSqlStore` (`load_saved_sql_library`, `save_saved_sql_folder`, `delete_saved_sql_folder`, `save_saved_sql_file`, `delete_saved_sql_file`, `saved_sql_storage_dir`, `sync_saved_sql_directory`)
- Persisted keys: `dbx-sql-library-width`, `dbx-sql-library-open`
- Notes: Files show their associated connection ("Unassociated" or "Connection deleted"). Drag label id `dbx-sql-library-drag-label`. Desktop-only features show "This feature is only available on desktop" on web.

### components/layout/TabExecutionStatus.vue
- Purpose: Spinner in a tab showing that the tab is executing (blue) or cancelling (amber).
- User actions: -
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Accessible label from `queryExecutionLabelKey(tab)`.

### components/layout/TabModeIcon.vue
- Purpose: Per-mode tab icon (Database, Table, KeyRound, Gauge, ShieldCheck, Network, TableProperties, UsersRound, PencilRuler, CalendarClock, Activity, or the `DatabaseIcon` of the connection type).
- User actions: -
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Mirrors the icon chain in `EditorGroupTabBar.vue`; mapping: `redis` Database; `data`/`mongo`/`hbase` Table; `etcd`/`zookeeper`/`consul` KeyRound; `*-dashboard`/`consul-overview` Gauge; `etcd-access-control` ShieldCheck; `nacos` Network; `databases` Database; `objects`/`vector` TableProperties; `users` UsersRound; `structure` PencilRuler; `dameng-jobs` CalendarClock; `processlist`/`sqlserver-trace` Activity; `dolt-version-control` Gauge.

### components/layout/ToolbarUpdateIcon.vue
- Purpose: Tiny icon in the toolbar update button (idle / available / downloading states).
- User actions: -
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Pure presentational (11 lines).

### components/layout/UpdateDialog.vue
- Purpose: Application update dialog.
- User actions: Show "Update available" with release notes link; Open Release; change Update source (Official source or CNB, `change-download-source`); download in background (progress "Downloading N%"), Cancel Download, Retry Download, install downloaded update (Restart & Update / Exit & Restart); Ignore this version; Cancel. Variants: "DBX is up to date", checking state, Docker users note ("run ... to update"), portable build ("download signed portable ZIP, replace only DBX.exe"), Windows 7 manual WebView2 109 notice, blocked while tasks are running ("N task(s) are still running").
- Shortcuts: -
- Context menu: -
- Backend calls: via `composables/useAppUpdater.ts` (event `update-download-progress`; updater plugin commands)
- Persisted keys: - (ignored version and download source are in `EditorSettings.ignoredUpdateVersion` / `EditorSettings.updateDownloadSource`)
- Notes: Spec file `UpdateDialog.spec.ts` documents behaviour.

### components/layout/WelcomeScreen.vue
- Purpose: Empty-state home shown when no tabs are open.
- User actions: Open a recent connection's query (`open-connection-query`); New Connection; New Query; show History; Import Connections; open a recently opened SQL Library item (`open-saved-sql`, shows "Opened N times"); AI Agent Integration card (open MCP guide, "Learn more"); open GitHub. Shows counts (Connections, Connected, Database Types), "Quick Start", a "Shortcuts" card of quick-action buttons (New Connection, New Query, History, Import Connections) and a tip about right-clicking databases.
- Shortcuts: - (the "Shortcuts" card is a column of clickable quick actions, not key bindings)
- Context menu: -
- Backend calls: -
- Persisted keys: - (recent connections from `dbx-recent-connection-ids-v1` via parent)
- Notes: Props: `connectionStats`, `recentConnections`, `savedSqlHistoryItems`, `appVersion`, `hasConnections`.

### components/layout/WindowControls.vue
- Purpose: Custom minimize / maximize / close buttons (Windows and Linux frameless windows).
- User actions: Minimize; toggle maximize; close.
- Shortcuts: -
- Context menu: -
- Backend calls: Tauri window API (`minimize`, `toggleMaximize`, `close`) via `composables/useWindowControls.ts`
- Persisted keys: -
- Notes: Not shown on macOS (native traffic lights, `shouldShowWindowControls`).

---

## components/tabs

### components/tabs/TabSwitcherDialog.vue
- Purpose: MRU tab switcher overlay ("Switch Tab"; hint "keep pressing to move, release to switch").
- User actions: Hold the modifier and press the switch key repeatedly to move through tabs; release the modifier to switch; click a row to select it; Escape or clicking the backdrop closes. Each row shows the connection's `DatabaseIcon`, tab title and connection.
- Shortcuts: `Ctrl+Tab` forward, `Shift+Ctrl+Tab` backward (action `tabSwitcher`, rebindable; direction from `tabSwitcherDirectionFromShortcut`). Commit on key-up (`handleKeyup`, capture phase) or when the window loses focus / becomes hidden (`handleTabSwitcherWindowBlur`, `handleTabSwitcherVisibilityChange`). Shows the bound shortcut as a `kbd` hint.
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Emits `update:open`, `update:selectedIndex`, `select(tabId)`. State machine in `App.vue` (`tabSwitcherKeyboard`).

---

## components/quick-open

### components/quick-open/QuickOpenDialog.vue
- Purpose: Command-palette style global search ("Search connections, databases, tables, SQL files, and other objects...").
- User actions: Type to search; navigate results; select to open (handled by `App.vue` `handleQuickOpenSelect`): SQL file from the SQL file panel folders (opens as external SQL file with its remembered connection target); SQL Library file (opens saved SQL and records usage); otherwise the connection is made active and connected (`ensureConnected`), then connection / database / schema nodes are expanded in the sidebar tree (loading databases, Redis databases, Mongo databases, vector collections and so on by `db_type`), table / view / materialized view opens a data tab (`openTableTarget`), procedure / function / trigger / event / sequence / package / package body / type opens an object source tab titled `Source - <name>`. Rows carry type labels; footer hints "Navigate", "Select", "Close"; empty states "Start typing to search" and "No results found"; result count.
- Shortcuts: `Mod+P` opens (action `quickOpen`); ArrowDown / ArrowUp move; Enter selects; Escape closes.
- Context menu: -
- Backend calls: none directly; `composables/useQuickOpen.ts` uses `connectionStore.listCompletionTables` (remote object search; debounce 180 ms, min query length 2, up to 8 requests with concurrency 2, 25 results per request, 100 total; skipped for `redis`, `mongodb`, `elasticsearch`, `easysearch`, `meilisearch`, `qdrant`, `milvus`, `weaviate`, `chromadb`, `neo4j`, `influxdb`, `victoriametrics`, `etcd`, `zookeeper`, `mq`, `nacos`, `consul`), `list_sql_files_in_folder` for SQL files, and `savedSqlStore` for the library
- Persisted keys: -
- Notes: Recent SQL Library files are ranked by `openedAt`/`updatedAt`. Emits `select(QuickOpenItem)`; `App.vue` `handleQuickOpenSelect` performs the navigation.

---

## components/search

### components/search/DatabaseSearchDialog.vue
- Purpose: "Search Database": scan table data for a keyword across the tables of the current database or schema.
- User actions: Enter keyword (placeholder "Enter a user ID, email, order number..."); set "Per table" limit (default 20); Search (Enter or button) / Stop; progress "Scanned N/M tables"; "Scan next N" and "Scan remaining N" for large databases; results list with "N matches"; Open result (opens the table data tab filtered with the matching `whereInput`); shows tables that failed ("Some tables failed").
- Shortcuts: Enter starts the search.
- Context menu: -
- Backend calls: `list_schemas`, `list_tables`, `get_columns`, `execute_query`, `cancel_query`
- Persisted keys: -
- Notes: Skips system schemas (`information_schema`, `pg_catalog`, `sys`, `system`, `mysql`, `performance_schema`, `xdb`, `outln`, `dbsnmp`) and binary columns; scans regular tables only. Emits `open-target`.

---

## components/auth

### components/auth/LoginPage.vue
- Purpose: Password gate for the web (server) build: first-run "Set up access password" and later "Login".
- User actions: Enter new password + confirm (setup), or access password (login); submit ("Set Password" / "Login"); errors: "Incorrect password", "Passwords do not match", "Connection failed".
- Shortcuts: Enter submits (form).
- Context menu: -
- Backend calls: HTTP `POST /api/auth/setup`, `POST /api/auth/login` (via `apiUrl`); App.vue checks `GET /api/auth/check`. Not a Tauri command.
- Persisted keys: -
- Notes: Web build only; never shown in the desktop app (`App.vue` skips auth when `isDesktop`). A native GPUI app does not need it.

---

## components/docs

### components/docs/DatabaseDocsDialog.vue
- Purpose: In-app database documentation viewer / editor for a connection, database and schema: collects a schema snapshot and lets the user annotate it, then exports HTML.
- User actions: Browse the generated wiki (embedded `docs/DocsApp.vue`); edit table / column notes and table groups (autosaves; indicator "Saving..." / "Saved"; `docsAutosave.ts`); Open schema diagram; Export HTML (file dialog; "Exporting..."); close.
- Shortcuts: `Mod+K` search overlay inside the embedded viewer (`docs/components/DocsSearch.vue`)
- Context menu: -
- Backend calls: `docs_collect_snapshot`, `docs_load_annotations`, `docs_apply_annotations`, `docs_save_annotations`, `docs_export_html`
- Persisted keys: -
- Notes: Annotations are stored by the backend (not localStorage). Errors: "Could not save notes", "Could not export".

---

## components/settings

### components/settings/ChangelogPanel.vue
- Purpose: Changelog page in Settings: list of releases with expandable notes.
- User actions: Check for updates; View on website (opens external URL for the current language); Retry on failure; expand / collapse a release; open GitHub Release; Load more; "NEW" badge on releases newer than the current version; Markdown links open externally.
- Shortcuts: -
- Context menu: -
- Backend calls: `fetch_changelog` (via `lib/app/changelog.ts`, cached per language); external URLs via `openExternalUrl`
- Persisted keys: -
- Notes: Emits `check-updates`. Empty state "No changelog entries yet.".

### components/settings/McpAuthorizationStepper.vue
- Purpose: Four-step wizard frame for MCP authorization in Settings: 1 Default permissions, 2 Groups and connections, 3 Database scope, 4 Summary and review.
- User actions: Select a step; Previous; Next ("Step N of 4").
- Shortcuts: Arrow keys move between step headers (roving focus).
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Pure layout; step content comes from the three pickers below and `EditorSettingsDialog.vue`.

### components/settings/McpConnectionScopePicker.vue
- Purpose: Choose which connections MCP may access ("All connections" vs "Specific connections").
- User actions: Switch scope mode; search connections ("Search name, type, address, database, or connection ID"); two panes Available / Allowed with per-page selector and paging; add / remove single connections; add / remove all visible; remove an unavailable (deleted) connection id from the allowlist.
- Shortcuts: ArrowLeft/Right/Up/Down/Home/End switch the scope radio.
- Context menu: -
- Backend calls: - (emits `update:allowedConnectionIds`; the MCP policy is saved by the Settings page through `load_mcp_global_policy` / `save_mcp_global_policy`)
- Persisted keys: -
- Notes: `null` allowedConnectionIds = all connections. Announces changes for screen readers.

### components/settings/McpDatabaseScopePicker.vue
- Purpose: Per allowed connection, limit which databases MCP may access and set per-database execution mode.
- User actions: Select a connection; scope All databases / Selected databases only / No access; "Load resource list" (fetches databases) or add a database name manually; filter loaded databases; per-database permission (Inherit global, Read only, Allow safe writes, Allow high-risk operations); paging.
- Shortcuts: Arrow keys / Home / End switch scope radios; Enter adds a manual database.
- Context menu: -
- Backend calls: `list_databases`, `mongo_list_databases`, `redis_list_databases` ("Load resource list"); emits `update:connectionPolicies`, `set:database-policy` (saved by the Settings page via `save_mcp_global_policy`)
- Persisted keys: -
- Notes: Changing a database scope clears that database's permission exceptions (warning text).

### components/settings/McpResourceScopePicker.vue
- Purpose: Tree of connection groups and connections visible to MCP with per-node execution mode.
- User actions: Scope mode All connections vs Custom scope; search groups or connections; expand / collapse groups; select a group (dynamic: covers current and future descendants) or individual connections; per-group and per-connection permission (Inherit, Read only, Allow safe writes, Allow high-risk operations); confirmation when switching back to "all" ("removes the current custom group and connection rules").
- Shortcuts: -
- Context menu: -
- Backend calls: - (emits `update:scope`, `set:group-policy`, `set:connection-policy`; saved by the Settings page via `save_mcp_global_policy`)
- Persisted keys: -
- Notes: Tags: Dynamic, Partially allowed, Direct, "From {group}".

### components/settings/SettingsTransferPanel.vue
- Purpose: Import & export app settings as a JSON file.
- User actions: Export (if there are unapplied changes, choose "Export saved settings" or "Apply and export"); Import (file picker, max 5 MiB, format version 1), then confirmation dialog listing source app version, included categories and categories whose unapplied changes will be replaced, "Load settings" (loaded into the draft; the user must click Apply to save).
- Shortcuts: -
- Context menu: -
- Backend calls: no custom command; export uses `@tauri-apps/plugin-dialog` `save` + `@tauri-apps/plugin-fs` `writeTextFile`; import reads a hidden `<input type="file" accept=".json">`
- Persisted keys: -
- Notes: Categories: `appearance`, `editor`, `formatter`, `navigation`, `data`, `shortcuts`, `snippets`, `other` (`lib/settings/settingsTransfer.ts`). Exported file name `dbx-settings-YYYY-MM-DD.json`.

---

## components/config

### components/config/AgentOfflineExportDialog.vue
- Purpose: Choose which installed DBX-managed Agent drivers to include in an offline package.
- User actions: Select all / Clear; toggle drivers (shows artifact type Java JAR or Native and platform); "N of M selected"; "N managed JRE(s) will be included automatically"; Cancel; Export N driver(s).
- Shortcuts: -
- Context menu: -
- Backend calls: - (emits `confirm(driverKeys)`; `DriverStoreDialog` calls `preview_agent_offline_export` and `export_agents_offline`)
- Persisted keys: -
- Notes: Only used by `DriverStoreDialog.vue`.

### components/config/ConfigConnectionSelectDialog.vue
- Purpose: Pick connections for config export or import.
- User actions: Select all / Deselect all; toggle connections; Next (export) / "Import N" (import).
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Title "Select connections to export" or "Select connections to import".

### components/config/ConfigDriftPanel.vue
- Purpose: List of configuration drift alerts with acknowledge and refresh.
- User actions: Refresh; expand an alert; acknowledge alert.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: NOT IMPORTED anywhere in `apps/desktop/src` (orphan component, no references found by `grep`). Candidate to drop from the rewrite unless the owner confirms it is planned.

### components/config/ConfigHotReloadIndicator.vue
- Purpose: Indicator offering to apply or dismiss a hot-reloaded config change.
- User actions: Apply; Dismiss.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: NOT IMPORTED anywhere in `apps/desktop/src` (orphan).

### components/config/ConfigPassphraseDialog.vue
- Purpose: Passphrase prompt for encrypted connection config export / import.
- User actions: Export: enter passphrase + confirm (min 4 chars, "Passphrases do not match") then "Export encrypted", or "Export without encryption" (excludes passwords); Import: enter passphrase and "Decrypt".
- Shortcuts: Enter in the passphrase fields confirms.
- Context menu: -
- Backend calls: - (emits `confirm(passphrase)`, `requestUnencrypted`; encryption in `lib/backend/configCrypto.ts` / backend)
- Persisted keys: -
- Notes: Uses `PasswordInput` with show/hide toggle.

### components/config/DriverInstallProgressCircle.vue
- Purpose: Small circular progress indicator for driver / JRE installs.
- User actions: -
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: 19 lines, presentational.

### components/config/DriverStoreDialog.vue
- Purpose: Driver Manager page (opened as a tab by `App.vue`): install and manage Agent drivers, JDBC plugin and drivers, storage locations and driver runtimes.
- User actions: Tabs `agent` (Built-in Drivers), `jdbc` (JDBC Drivers), `storage`, `runtime` (v-model `activeTab`). Agent: filter by category (All Drivers or a category), install / cancel install / uninstall a driver, upgrade all drivers (cancellable), import a driver file, Export offline package (`AgentOfflineExportDialog`), Import offline package (zip), refresh (force), update download source (Official / CNB), open the offline driver download page, Java runtime mode (managed or custom path with file picker, Save), reinstall / uninstall managed JRE. JDBC: install JDBC plugin (download or local zip), uninstall plugin, import driver JAR by path or via file picker, install from Maven coordinates (repository default or custom), delete JDBC driver / Maven bundle / local bundle. Storage: change JDBC plugin directory and Agent / JRE directory (migrates data, restarts the app), reset to default, usage breakdown (Total, Managed JRE, Built-in driver agents, Download cache, JDBC plugin, JDBC driver JARs), clear download cache. Runtime: list running driver runtimes (Plugin / Agent, source Connection or Daemon, running state, memory, health), refresh, stop, restart (connection-owned runtimes must be closed by closing the connection).
- Shortcuts: Enter in the JDBC path and Maven coordinate inputs.
- Context menu: -
- Backend calls: `get_driver_store_path`, `set_plugin_store_dir`, `set_agent_store_dir`, `list_installed_agents`, `list_installed_agents_local`, `invalidate_agent_registry_cache`, `get_agent_java_runtime_config`, `set_agent_java_runtime_config`, `check_agent_update_blockers`, `install_agent`, `upgrade_all_agents`, `cancel_agent_install`, `cancel_agent_upgrade_all`, `uninstall_agent`, `preview_agent_offline_export`, `export_agents_offline`, `import_agents_from_zip`, `import_agent_driver_cmd`, `reinstall_jre`, `uninstall_jre`, `get_driver_runtime_summary`, `stop_driver_runtime`, `restart_driver_runtime`, `list_jdbc_drivers`, `list_jdbc_maven_bundles`, `list_jdbc_local_bundles`, `get_driver_store_usage`, `clear_driver_download_cache`, `jdbc_plugin_status`, `install_jdbc_plugin`, `install_jdbc_plugin_local`, `uninstall_jdbc_plugin`, `import_jdbc_drivers`, `install_jdbc_driver_from_maven`, `delete_jdbc_driver`, `delete_jdbc_maven_bundle`, `delete_jdbc_local_bundle`; event `agent-install-progress`
- Persisted keys: - (offline export default file name `dbx-agents-offline-<platform>.zip`)
- Notes: Emits `update-count-change` (updatable driver count shown on the toolbar and tab). Update blockers: drivers cannot update while connections that use them are open ("Close these database connections before updating drivers"). Runtime helpers in `driverRuntimeDisplay.ts`.

### components/config/TagManagementPanel.vue
- Purpose: Manage business tags (key, value, description) and a whitelist of tag keys; JSON import / export.
- User actions: Add / edit / delete tag; export tags; import tags from JSON with preview; add / remove whitelist key.
- Shortcuts: Enter adds a whitelist key.
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: NOT IMPORTED anywhere in `apps/desktop/src` (orphan). Emits `save`, `delete`, `import`, `updateWhitelist`.

---

## components/common

### components/common/ElasticsearchJsonResponsePanel.vue
- Purpose: Response viewer for Elasticsearch REST results (status + body) with Raw / JSON tree / Document views.
- User actions: Switch view (Raw content, JSON view, Document View); select a document in document view; Copy JSON; back to Table Data (`showTable`); in-panel find.
- Shortcuts: Enter / Shift+Enter / Escape inside the find bar (`TextContentSearchBar`); no global shortcut
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Used by `ContentArea.vue` for Elasticsearch / Easysearch query tabs. Uses `JsonTree.vue` virtualized.

### components/common/ElasticsearchProfileNodeRow.vue
- Purpose: One node row in the Elasticsearch `profile` tree with self / total time bars.
- User actions: Expand / collapse node; global expand / collapse override with `manual` event when toggled by hand.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Shows "Critical path" tag and phase "Breakdown".

### components/common/ElasticsearchProfilePanel.vue
- Purpose: Profile viewer for an Elasticsearch `_search` response containing `profile`.
- User actions: Expand all / Collapse all; per-shard sections; messages when profile is absent ("Add \"profile\": true") or empty; large profiles start collapsed.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: -

### components/common/JsonTree.vue
- Purpose: Expandable, optionally virtualized JSON tree used by Redis, Meilisearch and Elasticsearch views.
- User actions: Expand / collapse nodes (`toggleNode`); word wrap option; initial expanded depth; custom JSON highlighter slot.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Pure logic in `lib/common/jsonTree.ts`.

### components/common/MetricCard.vue
- Purpose: Dashboard metric tile (label, value, sub text, icon).
- User actions: -
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Used by MySQL / PostgreSQL / Nacos dashboards.

### components/common/ProductionContextBadge.vue
- Purpose: Red "Production environment" badge shown for connections or databases flagged as production.
- User actions: -
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Used by `TreeItem.vue`, `EditorToolbar.vue`, `AiAssistant.vue`, Nacos console; `compact` variant.

### components/common/QueryErrorActions.vue
- Purpose: Action buttons shown under a query error.
- User actions: Change connection timeout (shown only for connection-timeout errors); Change query timeout (shown only for query-timeout errors when not a connection timeout); Fix with AI (always shown). The timeout buttons need a `connectionId`.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Props `errorMessage`, `backendError`, `connectionId`; emits `changeConnectionTimeout`, `changeQueryTimeout`, `fixWithAi(errorMessage)`.

### components/common/QueryLoadingState.vue
- Purpose: Loading state with elapsed seconds and a Cancel button.
- User actions: Cancel (can show "cancelling" and disabled states).
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: -

### components/common/SideBySideTextDiff.vue
- Purpose: Two-pane text diff with synchronized scrolling and per-side copy.
- User actions: Copy before / after text.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Used by schema diff, grid value diff and Dolt cell diff dialogs; uses `VirtualScrollArea`.

### components/common/TextContentSearchBar.vue
- Purpose: Inline find bar for text views (Find, previous / next match, close).
- User actions: Type query; previous / next match; close.
- Shortcuts: Enter next, `Shift+Enter` previous, Escape close (tooltips "Next (Enter)", "Previous (Shift+Enter)", "Close (Esc)").
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: -

### components/common/VirtualScrollArea.vue
- Purpose: Generic virtual scroll container with scroll / resize events.
- User actions: Scrolling.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: -

---

## components/icons

### components/icons/AiProviderLogo.vue
- Purpose: Logo for an AI provider (by `iconSlug` / `iconPath`).
- User actions: -
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Used by `AiAssistant.vue` and `EditorSettingsDialog.vue`.

### components/icons/AppLogo.vue
- Purpose: DBX application logo.
- User actions: -
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Used on the login page and in settings (About).

### components/icons/DatabaseIcon.vue
- Purpose: Icon per database type (`dbType`) used in the sidebar, tabs, pickers, quick open.
- User actions: -
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Spec: `DatabaseIcon.spec.ts`. The GPUI app needs one icon asset per supported `db_type` / `driver_profile`.

---

## docs/ and docs-export/ (standalone documentation app)

The database documentation viewer is a separate Vue app that is embedded in `DatabaseDocsDialog.vue` (editable) and also built as a self-contained read-only HTML file by `vite.docs-export.config.ts` (`docs-export/main.ts`, rendered by `ExportApp.vue`). The GPUI rewrite must reproduce the in-app viewer and keep producing the HTML export (backend `docs_export_html`).

### docs/DocsApp.vue
- Purpose: Documentation shell: sidebar index, search, table / enum pages, schema overview diagram, warnings.
- User actions: Navigate (route `update:route`, hash-based via `docsRoute.ts`); open a table; open the schema diagram; switch index mode Schema vs Group; edit notes and groups (emits `edit`).
- Shortcuts: `Mod+K` search (see `DocsSearch.vue`)
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Props `snapshot`, `annotations`, `readonly`, `translate`.

### docs/components/ColumnTable.vue
- Purpose: Column table of a documented table with editable column notes.
- User actions: Edit a column note (emits `edit`).
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Read-only in HTML export.

### docs/components/DocsSearch.vue
- Purpose: Search over tables and enums in the snapshot.
- User actions: Type to search; choose a hit (`select` table, `selectEnum`).
- Shortcuts: `Mod+K` (Cmd or Ctrl) toggles the search overlay (window-level keydown listener); Escape closes it
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Ranking in `docsSearch.ts`.

### docs/components/DocsSidebar.vue
- Purpose: Left index: sections per schema or group.
- User actions: Home; select a table; switch Schema / Group mode.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: -

### docs/components/EnumPage.vue
- Purpose: Page for an enum type with values and the tables/columns that use it.
- User actions: Select a using table.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: -

### docs/components/GroupEditor.vue
- Purpose: Edit a table group (name, color hue).
- User actions: Rename; recolour (hue); delete group.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Emits `update:group`, `delete`.

### docs/components/GroupPicker.vue
- Purpose: Choose or create the group of a table.
- User actions: Pick a group / none; create a new group.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: -

### docs/components/NoteEditor.vue
- Purpose: Markdown note shown rendered; click to edit source.
- User actions: Click the rendered note to edit its markdown source in a textarea; blur commits; Escape cancels.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: In readonly (HTML export) it never becomes a textarea. `renderNote.ts` is the HTML sanitiser (notes can come from database `COMMENT ON` values, so their HTML is escaped).

### docs/components/RelationshipList.vue
- Purpose: Foreign-key relationships of the current table.
- User actions: Navigate to the related table.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: -

### docs/components/SchemaDiagram.vue
- Purpose: Overview diagram of tables as cards (geometry in `diagramGeometry.ts`).
- User actions: Click a card to open the table.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: -

### docs/components/TablePage.vue
- Purpose: Table documentation page: description note, group, columns, relationships.
- User actions: Edit note, assign group, create group (`createGroup`), edit column notes, navigate relationships.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: -

### docs/components/WarningBanner.vue
- Purpose: Banner for snapshot warnings (partial metadata collection errors).
- User actions: -
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: -

### docs/components/WikiIndex.vue
- Purpose: Index page listing all tables by section.
- User actions: Select a table.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: -

### docs-export/ExportApp.vue
- Purpose: Root of the exported standalone HTML: renders `DocsApp` read-only from an embedded `ExportPayload`.
- User actions: Same navigation as `DocsApp` without editing.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Payload shape in `exportPayload.ts`; translations in `exportTranslate.ts`; built by `vite.docs-export.config.ts` into a single file.

---

## components/ui

Design-system primitives. Most are thin styled wrappers around Reka UI parts (the primitive set a GPUI component library must replace); the custom ones (`CustomContextMenu`, `Light*`, `SearchableSelect`, `DateTimePicker`, `ColorSpectrumPicker`, ...) carry real behaviour and are described in detail. Related non-Vue files: `customContextMenuRegistry.ts` (single open menu), button/badge variant definitions in each folder's `index.ts`.

### components/ui/ColorSpectrumPicker.vue
- Purpose: HSV spectrum colour picker popover with live hex readout; used by the theme customizer and data grid type colour schemes.
- User actions: Drag in the spectrum and hue slider; read the hex value; props `modelValue` (hex string), `disabled`, `label`.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Floating panel placement via `lib/common/floatingPanelPlacement`; colour maths in `lib/common/color` (`hexToHsv`, `hsvToHex`).

### components/ui/CustomContextMenu.vue
- Purpose: The single context menu implementation used app-wide (native menu is suppressed). Wraps a trigger area and renders a floating menu at the pointer.
- User actions: Right-click (or Ctrl+click on macOS) opens the menu; click an item runs `action`; items may be disabled, separators, checked, destructive (`variant: "destructive"`), have icons, indentation, a raw shortcut string shown via `shortcutDisplayKeys`, and `children` that open a hover submenu; clicking outside (primary-button `pointerdown`) closes; opening one menu closes any other (global registration in `customContextMenuRegistry.ts`).
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Item shape `ContextMenuItem { label, action?, disabled?, separator?, icon?, iconClass?, title?, indentLevel?, checked?, shortcut?, variant?, visible?, children? }`; `items` may be a function evaluated on open; slot exposes `onContextMenu` and `isOpen`; emits `open`, `close`; exposes `close()`. Scrollable menu roots carry `data-dbx-context-menu` so wheel scroll inside them is not blocked. Elements marked `data-context-menu` keep their own menu (see `App.vue`).

### components/ui/ErrorBanner.vue
- Purpose: Error message block with copy and optional dismiss.
- User actions: Copy the message (icon or labelled button via `copyMode`); dismiss when `dismissible` (emits `dismiss`).
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Variants `banner`, `centered`, `card`; title defaults to the i18n string `grid.queryError`.

### components/ui/LightDropdown.vue
- Purpose: Lightweight single-select dropdown (no Reka portal) used in toolbars.
- User actions: Open the list, pick an item (`modelValue` string), Escape closes; optional trigger icon and label; check mark position `left` / `right` / `none`.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Props `items: LightDropdownItem[]`, `ariaLabel`, `triggerClass`, `contentClass`, `showTriggerLabel`, `showChevron`, `disabled`.

### components/ui/LightDropdownMenu.vue
- Purpose: Lightweight action menu (no Reka portal): single or multi selection state, used for overflow and option menus.
- User actions: Open the menu, ArrowDown / ArrowUp move focus, Escape closes, pick an item (emits `select(value, item)`); supports `selectedValue` / `selectedValues`, a header `label`, controlled `open`.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Used where WKWebView portals misbehave.

### components/ui/LightTooltip.vue
- Purpose: Lightweight tooltip used app-wide for icon buttons.
- User actions: Hover (or focus when `openOnFocus`) shows text after `delay`, hides after `closeDelay`.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Props `text`, `side` (`top`/`right`/`bottom`/`left`), `sideOffset`, `nowrap`, `surface` (`foreground` / `popover`), `disabled` (boolean or function).

### components/ui/PasswordInput.vue
- Purpose: Text input that masks the value with a show / hide toggle.
- User actions: Type; toggle visibility (labels `showLabel` / `hideLabel`, `toggleTabIndex` can remove the toggle from the tab order); `showToggle`.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Used by connection, config passphrase, auth and AI key fields.

### components/ui/ToolbarOverflowMenu.vue
- Purpose: Shared "..." overflow trigger for measured-condensation toolbars (`useToolbarOverflow`).
- User actions: Open the dropdown of collapsed toolbar items; `align` start / center / end.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Deliberately a single-layer `DropdownMenuTrigger` without a tooltip (a tooltip breaks the pointer chain in WKWebView; see `EditorToolbar`).

### components/ui/TruncatedTextTooltip.vue
- Purpose: Text that truncates with ellipsis and shows the full text in a tooltip only when truncated.
- User actions: Hover or focus to see the full text.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Props `text`, `side`, `sideOffset`, `delay`, `openOnFocus`, `class`, `tooltipClass`.

### components/ui/badge/Badge.vue
- Purpose: Badge / chip primitive.
- User actions: -
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Variants `default`, `secondary`, `destructive`, `outline`, `ghost`, `link`.

### components/ui/button/Button.vue
- Purpose: Button primitive (shadcn style, class-variance-authority).
- User actions: Click.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Variants `default`, `outline`, `secondary`, `ghost`, `destructive`, `link`; sizes `default` (h-8), `xs`, `sm`, `lg`, `icon`, `icon-xs`, `icon-sm`, `icon-lg`; `as` / `asChild` via Reka `Primitive`.

### components/ui/context-menu/ContextMenu.vue
- Purpose: Reka `ContextMenu` primitive wrapper (right-click menus built from Reka parts; app code mostly uses `CustomContextMenu` instead): `ContextMenu` part.
- User actions: Right-click opens; arrow keys navigate; Enter selects; Escape closes.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Pass-through wrapper (`useForwardPropsEmits`) adding project classes via `cn()`.

### components/ui/context-menu/ContextMenuCheckboxItem.vue
- Purpose: Reka `ContextMenu` primitive wrapper (right-click menus built from Reka parts; app code mostly uses `CustomContextMenu` instead): `ContextMenuCheckboxItem` part.
- User actions: Right-click opens; arrow keys navigate; Enter selects; Escape closes.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Pass-through wrapper (`useForwardPropsEmits`) adding project classes via `cn()`.

### components/ui/context-menu/ContextMenuContent.vue
- Purpose: Reka `ContextMenu` primitive wrapper (right-click menus built from Reka parts; app code mostly uses `CustomContextMenu` instead): `ContextMenuContent` part.
- User actions: -
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Pass-through wrapper (`useForwardPropsEmits`) adding project classes via `cn()`.

### components/ui/context-menu/ContextMenuGroup.vue
- Purpose: Reka `ContextMenu` primitive wrapper (right-click menus built from Reka parts; app code mostly uses `CustomContextMenu` instead): `ContextMenuGroup` part.
- User actions: Right-click opens; arrow keys navigate; Enter selects; Escape closes.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Pass-through wrapper (`useForwardPropsEmits`) adding project classes via `cn()`.

### components/ui/context-menu/ContextMenuItem.vue
- Purpose: Reka `ContextMenu` primitive wrapper (right-click menus built from Reka parts; app code mostly uses `CustomContextMenu` instead): `ContextMenuItem` part.
- User actions: Right-click opens; arrow keys navigate; Enter selects; Escape closes.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Pass-through wrapper (`useForwardPropsEmits`) adding project classes via `cn()`.

### components/ui/context-menu/ContextMenuLabel.vue
- Purpose: Reka `ContextMenu` primitive wrapper (right-click menus built from Reka parts; app code mostly uses `CustomContextMenu` instead): `ContextMenuLabel` part.
- User actions: Right-click opens; arrow keys navigate; Enter selects; Escape closes.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Pass-through wrapper (`useForwardPropsEmits`) adding project classes via `cn()`.

### components/ui/context-menu/ContextMenuPortal.vue
- Purpose: Reka `ContextMenu` primitive wrapper (right-click menus built from Reka parts; app code mostly uses `CustomContextMenu` instead): `ContextMenuPortal` part.
- User actions: -
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Pass-through wrapper (`useForwardPropsEmits`) adding project classes via `cn()`.

### components/ui/context-menu/ContextMenuRadioGroup.vue
- Purpose: Reka `ContextMenu` primitive wrapper (right-click menus built from Reka parts; app code mostly uses `CustomContextMenu` instead): `ContextMenuRadioGroup` part.
- User actions: Right-click opens; arrow keys navigate; Enter selects; Escape closes.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Pass-through wrapper (`useForwardPropsEmits`) adding project classes via `cn()`.

### components/ui/context-menu/ContextMenuRadioItem.vue
- Purpose: Reka `ContextMenu` primitive wrapper (right-click menus built from Reka parts; app code mostly uses `CustomContextMenu` instead): `ContextMenuRadioItem` part.
- User actions: Right-click opens; arrow keys navigate; Enter selects; Escape closes.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Pass-through wrapper (`useForwardPropsEmits`) adding project classes via `cn()`.

### components/ui/context-menu/ContextMenuSeparator.vue
- Purpose: Reka `ContextMenu` primitive wrapper (right-click menus built from Reka parts; app code mostly uses `CustomContextMenu` instead): `ContextMenuSeparator` part.
- User actions: Right-click opens; arrow keys navigate; Enter selects; Escape closes.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Pass-through wrapper (`useForwardPropsEmits`) adding project classes via `cn()`.

### components/ui/context-menu/ContextMenuShortcut.vue
- Purpose: Reka `ContextMenu` primitive wrapper (right-click menus built from Reka parts; app code mostly uses `CustomContextMenu` instead): `ContextMenuShortcut` part.
- User actions: Right-click opens; arrow keys navigate; Enter selects; Escape closes.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Pass-through wrapper (`useForwardPropsEmits`) adding project classes via `cn()`.

### components/ui/context-menu/ContextMenuSub.vue
- Purpose: Reka `ContextMenu` primitive wrapper (right-click menus built from Reka parts; app code mostly uses `CustomContextMenu` instead): `ContextMenuSub` part.
- User actions: Right-click opens; arrow keys navigate; Enter selects; Escape closes.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Pass-through wrapper (`useForwardPropsEmits`) adding project classes via `cn()`.

### components/ui/context-menu/ContextMenuSubContent.vue
- Purpose: Reka `ContextMenu` primitive wrapper (right-click menus built from Reka parts; app code mostly uses `CustomContextMenu` instead): `ContextMenuSubContent` part.
- User actions: -
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Pass-through wrapper (`useForwardPropsEmits`) adding project classes via `cn()`.

### components/ui/context-menu/ContextMenuSubTrigger.vue
- Purpose: Reka `ContextMenu` primitive wrapper (right-click menus built from Reka parts; app code mostly uses `CustomContextMenu` instead): `ContextMenuSubTrigger` part.
- User actions: Right-click opens; arrow keys navigate; Enter selects; Escape closes.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Pass-through wrapper (`useForwardPropsEmits`) adding project classes via `cn()`.

### components/ui/context-menu/ContextMenuTrigger.vue
- Purpose: Reka `ContextMenu` primitive wrapper (right-click menus built from Reka parts; app code mostly uses `CustomContextMenu` instead): `ContextMenuTrigger` part.
- User actions: Right-click opens; arrow keys navigate; Enter selects; Escape closes.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Pass-through wrapper (`useForwardPropsEmits`) adding project classes via `cn()`.

### components/ui/date-time-picker/DateTimePicker.vue
- Purpose: Calendar + time picker popover bound to `CalendarDateTime` values.
- User actions: Pick a date, hour, minute, second; Apply / Cancel; month navigation; `min` / `max`, `compact`, `fullWidth`, `disabled`, `locale`, custom `labels`.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Emits `update:modelValue`, `update:open`, `apply`, `cancel`. Used by the temporal cell editor in the data grid.

### components/ui/dialog/Dialog.vue
- Purpose: Reka `Dialog` primitive wrapper (modal): `Dialog` part.
- User actions: Open / close; Escape or overlay click closes; focus is trapped.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Pass-through wrapper (`useForwardPropsEmits`) adding project classes via `cn()`.

### components/ui/dialog/DialogClose.vue
- Purpose: Reka `Dialog` primitive wrapper (modal): `DialogClose` part.
- User actions: Open / close; Escape or overlay click closes; focus is trapped.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Pass-through wrapper (`useForwardPropsEmits`) adding project classes via `cn()`.

### components/ui/dialog/DialogContent.vue
- Purpose: Reka `Dialog` primitive wrapper (modal): `DialogContent` part.
- User actions: -
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Pass-through wrapper (`useForwardPropsEmits`) adding project classes via `cn()`.

### components/ui/dialog/DialogDescription.vue
- Purpose: Reka `Dialog` primitive wrapper (modal): `DialogDescription` part.
- User actions: Open / close; Escape or overlay click closes; focus is trapped.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Pass-through wrapper (`useForwardPropsEmits`) adding project classes via `cn()`.

### components/ui/dialog/DialogFooter.vue
- Purpose: Reka `Dialog` primitive wrapper (modal): `DialogFooter` part.
- User actions: Open / close; Escape or overlay click closes; focus is trapped.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Pass-through wrapper (`useForwardPropsEmits`) adding project classes via `cn()`.

### components/ui/dialog/DialogHeader.vue
- Purpose: Reka `Dialog` primitive wrapper (modal): `DialogHeader` part.
- User actions: Open / close; Escape or overlay click closes; focus is trapped.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Pass-through wrapper (`useForwardPropsEmits`) adding project classes via `cn()`.

### components/ui/dialog/DialogOverlay.vue
- Purpose: Reka `Dialog` primitive wrapper (modal): `DialogOverlay` part.
- User actions: -
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Pass-through wrapper (`useForwardPropsEmits`) adding project classes via `cn()`.

### components/ui/dialog/DialogScrollContent.vue
- Purpose: Reka `Dialog` primitive wrapper (modal): `DialogScrollContent` part.
- User actions: -
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Pass-through wrapper (`useForwardPropsEmits`) adding project classes via `cn()`.

### components/ui/dialog/DialogTitle.vue
- Purpose: Reka `Dialog` primitive wrapper (modal): `DialogTitle` part.
- User actions: Open / close; Escape or overlay click closes; focus is trapped.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Pass-through wrapper (`useForwardPropsEmits`) adding project classes via `cn()`.

### components/ui/dialog/DialogTrigger.vue
- Purpose: Reka `Dialog` primitive wrapper (modal): `DialogTrigger` part.
- User actions: Open / close; Escape or overlay click closes; focus is trapped.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Pass-through wrapper (`useForwardPropsEmits`) adding project classes via `cn()`.

### components/ui/dropdown-menu/DropdownMenu.vue
- Purpose: Reka `DropdownMenu` primitive wrapper: `DropdownMenu` part.
- User actions: Click trigger opens; arrow keys navigate; Enter selects; Escape closes.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Pass-through wrapper (`useForwardPropsEmits`) adding project classes via `cn()`.

### components/ui/dropdown-menu/DropdownMenuCheckboxItem.vue
- Purpose: Reka `DropdownMenu` primitive wrapper: `DropdownMenuCheckboxItem` part.
- User actions: Click trigger opens; arrow keys navigate; Enter selects; Escape closes.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Pass-through wrapper (`useForwardPropsEmits`) adding project classes via `cn()`.

### components/ui/dropdown-menu/DropdownMenuContent.vue
- Purpose: Reka `DropdownMenu` primitive wrapper: `DropdownMenuContent` part.
- User actions: -
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Pass-through wrapper (`useForwardPropsEmits`) adding project classes via `cn()`.

### components/ui/dropdown-menu/DropdownMenuGroup.vue
- Purpose: Reka `DropdownMenu` primitive wrapper: `DropdownMenuGroup` part.
- User actions: Click trigger opens; arrow keys navigate; Enter selects; Escape closes.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Pass-through wrapper (`useForwardPropsEmits`) adding project classes via `cn()`.

### components/ui/dropdown-menu/DropdownMenuItem.vue
- Purpose: Reka `DropdownMenu` primitive wrapper: `DropdownMenuItem` part.
- User actions: Click trigger opens; arrow keys navigate; Enter selects; Escape closes.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Pass-through wrapper (`useForwardPropsEmits`) adding project classes via `cn()`.

### components/ui/dropdown-menu/DropdownMenuLabel.vue
- Purpose: Reka `DropdownMenu` primitive wrapper: `DropdownMenuLabel` part.
- User actions: Click trigger opens; arrow keys navigate; Enter selects; Escape closes.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Pass-through wrapper (`useForwardPropsEmits`) adding project classes via `cn()`.

### components/ui/dropdown-menu/DropdownMenuRadioGroup.vue
- Purpose: Reka `DropdownMenu` primitive wrapper: `DropdownMenuRadioGroup` part.
- User actions: Click trigger opens; arrow keys navigate; Enter selects; Escape closes.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Pass-through wrapper (`useForwardPropsEmits`) adding project classes via `cn()`.

### components/ui/dropdown-menu/DropdownMenuRadioItem.vue
- Purpose: Reka `DropdownMenu` primitive wrapper: `DropdownMenuRadioItem` part.
- User actions: Click trigger opens; arrow keys navigate; Enter selects; Escape closes.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Pass-through wrapper (`useForwardPropsEmits`) adding project classes via `cn()`.

### components/ui/dropdown-menu/DropdownMenuSeparator.vue
- Purpose: Reka `DropdownMenu` primitive wrapper: `DropdownMenuSeparator` part.
- User actions: Click trigger opens; arrow keys navigate; Enter selects; Escape closes.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Pass-through wrapper (`useForwardPropsEmits`) adding project classes via `cn()`.

### components/ui/dropdown-menu/DropdownMenuShortcut.vue
- Purpose: Reka `DropdownMenu` primitive wrapper: `DropdownMenuShortcut` part.
- User actions: Click trigger opens; arrow keys navigate; Enter selects; Escape closes.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Pass-through wrapper (`useForwardPropsEmits`) adding project classes via `cn()`.

### components/ui/dropdown-menu/DropdownMenuSub.vue
- Purpose: Reka `DropdownMenu` primitive wrapper: `DropdownMenuSub` part.
- User actions: Click trigger opens; arrow keys navigate; Enter selects; Escape closes.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Pass-through wrapper (`useForwardPropsEmits`) adding project classes via `cn()`.

### components/ui/dropdown-menu/DropdownMenuSubContent.vue
- Purpose: Reka `DropdownMenu` primitive wrapper: `DropdownMenuSubContent` part.
- User actions: -
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Pass-through wrapper (`useForwardPropsEmits`) adding project classes via `cn()`.

### components/ui/dropdown-menu/DropdownMenuSubTrigger.vue
- Purpose: Reka `DropdownMenu` primitive wrapper: `DropdownMenuSubTrigger` part.
- User actions: Click trigger opens; arrow keys navigate; Enter selects; Escape closes.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Pass-through wrapper (`useForwardPropsEmits`) adding project classes via `cn()`.

### components/ui/dropdown-menu/DropdownMenuTrigger.vue
- Purpose: Reka `DropdownMenu` primitive wrapper: `DropdownMenuTrigger` part.
- User actions: Click trigger opens; arrow keys navigate; Enter selects; Escape closes.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Pass-through wrapper (`useForwardPropsEmits`) adding project classes via `cn()`.

### components/ui/input/Input.vue
- Purpose: Single-line text input primitive with v-model.
- User actions: Type.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Standard input attributes forwarded.

### components/ui/label/Label.vue
- Purpose: Form label primitive (Reka `Label`).
- User actions: -
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: -

### components/ui/option-help-panel/OptionHelpPanel.vue
- Purpose: Side help panel that shows descriptive text for the hovered option (used in option lists such as export / transfer settings).
- User actions: Read-only text panel (`content`, `offsetTop`).
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: -

### components/ui/popover/Popover.vue
- Purpose: Reka `Popover` primitive wrapper: `Popover` part.
- User actions: Click trigger toggles; outside click or Escape closes.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Pass-through wrapper (`useForwardPropsEmits`) adding project classes via `cn()`.

### components/ui/popover/PopoverAnchor.vue
- Purpose: Reka `Popover` primitive wrapper: `PopoverAnchor` part.
- User actions: Click trigger toggles; outside click or Escape closes.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Pass-through wrapper (`useForwardPropsEmits`) adding project classes via `cn()`.

### components/ui/popover/PopoverContent.vue
- Purpose: Reka `Popover` primitive wrapper: `PopoverContent` part.
- User actions: -
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Pass-through wrapper (`useForwardPropsEmits`) adding project classes via `cn()`.

### components/ui/popover/PopoverDescription.vue
- Purpose: Reka `Popover` primitive wrapper: `PopoverDescription` part.
- User actions: Click trigger toggles; outside click or Escape closes.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Pass-through wrapper (`useForwardPropsEmits`) adding project classes via `cn()`.

### components/ui/popover/PopoverHeader.vue
- Purpose: Reka `Popover` primitive wrapper: `PopoverHeader` part.
- User actions: Click trigger toggles; outside click or Escape closes.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Pass-through wrapper (`useForwardPropsEmits`) adding project classes via `cn()`.

### components/ui/popover/PopoverTitle.vue
- Purpose: Reka `Popover` primitive wrapper: `PopoverTitle` part.
- User actions: Click trigger toggles; outside click or Escape closes.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Pass-through wrapper (`useForwardPropsEmits`) adding project classes via `cn()`.

### components/ui/popover/PopoverTrigger.vue
- Purpose: Reka `Popover` primitive wrapper: `PopoverTrigger` part.
- User actions: Click trigger toggles; outside click or Escape closes.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Pass-through wrapper (`useForwardPropsEmits`) adding project classes via `cn()`.

### components/ui/scroll-area/ScrollArea.vue
- Purpose: Scroll container with custom scrollbars (Reka `ScrollAreaRoot`).
- User actions: Scroll.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Pairs with `ScrollBar.vue`.

### components/ui/scroll-area/ScrollBar.vue
- Purpose: Custom scrollbar for `ScrollArea` (vertical / horizontal).
- User actions: Drag thumb.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: -

### components/ui/searchable-select/SearchableSelect.vue
- Purpose: Select with a search box for string options, with optional custom value entry.
- User actions: Open, type to filter, ArrowDown / ArrowUp, Enter picks, Escape closes; `allowCustom` accepts a typed value; `loading` state; hover / highlight events (`option-hover`, `option-highlight`); slots `trigger-label`, `option-label`, `custom-option-label`.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Props `options: string[]`, `placeholder`, `searchPlaceholder`, `emptyText`, `loadingText`, `triggerVariant`, `disabled`; emits `update:modelValue`, `update:open`.

### components/ui/select/Select.vue
- Purpose: Reka `Select` primitive wrapper: `Select` part.
- User actions: Click trigger opens; arrow keys / typeahead navigate; Enter selects; Escape closes.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Pass-through wrapper (`useForwardPropsEmits`) adding project classes via `cn()`.

### components/ui/select/SelectContent.vue
- Purpose: Reka `Select` primitive wrapper: `SelectContent` part.
- User actions: -
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Pass-through wrapper (`useForwardPropsEmits`) adding project classes via `cn()`.

### components/ui/select/SelectGroup.vue
- Purpose: Reka `Select` primitive wrapper: `SelectGroup` part.
- User actions: Click trigger opens; arrow keys / typeahead navigate; Enter selects; Escape closes.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Pass-through wrapper (`useForwardPropsEmits`) adding project classes via `cn()`.

### components/ui/select/SelectItem.vue
- Purpose: Reka `Select` primitive wrapper: `SelectItem` part.
- User actions: Click trigger opens; arrow keys / typeahead navigate; Enter selects; Escape closes.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Pass-through wrapper (`useForwardPropsEmits`) adding project classes via `cn()`.

### components/ui/select/SelectItemText.vue
- Purpose: Reka `Select` primitive wrapper: `SelectItemText` part.
- User actions: Click trigger opens; arrow keys / typeahead navigate; Enter selects; Escape closes.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Pass-through wrapper (`useForwardPropsEmits`) adding project classes via `cn()`.

### components/ui/select/SelectLabel.vue
- Purpose: Reka `Select` primitive wrapper: `SelectLabel` part.
- User actions: Click trigger opens; arrow keys / typeahead navigate; Enter selects; Escape closes.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Pass-through wrapper (`useForwardPropsEmits`) adding project classes via `cn()`.

### components/ui/select/SelectScrollDownButton.vue
- Purpose: Reka `Select` primitive wrapper: `SelectScrollDownButton` part.
- User actions: Click trigger opens; arrow keys / typeahead navigate; Enter selects; Escape closes.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Pass-through wrapper (`useForwardPropsEmits`) adding project classes via `cn()`.

### components/ui/select/SelectScrollUpButton.vue
- Purpose: Reka `Select` primitive wrapper: `SelectScrollUpButton` part.
- User actions: Click trigger opens; arrow keys / typeahead navigate; Enter selects; Escape closes.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Pass-through wrapper (`useForwardPropsEmits`) adding project classes via `cn()`.

### components/ui/select/SelectSeparator.vue
- Purpose: Reka `Select` primitive wrapper: `SelectSeparator` part.
- User actions: Click trigger opens; arrow keys / typeahead navigate; Enter selects; Escape closes.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Pass-through wrapper (`useForwardPropsEmits`) adding project classes via `cn()`.

### components/ui/select/SelectTrigger.vue
- Purpose: Reka `Select` primitive wrapper: `SelectTrigger` part.
- User actions: Click trigger opens; arrow keys / typeahead navigate; Enter selects; Escape closes.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Pass-through wrapper (`useForwardPropsEmits`) adding project classes via `cn()`.

### components/ui/select/SelectValue.vue
- Purpose: Reka `Select` primitive wrapper: `SelectValue` part.
- User actions: Click trigger opens; arrow keys / typeahead navigate; Enter selects; Escape closes.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Pass-through wrapper (`useForwardPropsEmits`) adding project classes via `cn()`.

### components/ui/separator/Separator.vue
- Purpose: Separator primitive (Reka).
- User actions: -
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Horizontal / vertical.

### components/ui/sheet/Sheet.vue
- Purpose: Reka `Dialog`-based side sheet wrapper: `Sheet` part.
- User actions: Open / close; Escape or overlay click closes.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Pass-through wrapper (`useForwardPropsEmits`) adding project classes via `cn()`.

### components/ui/sheet/SheetClose.vue
- Purpose: Reka `Dialog`-based side sheet wrapper: `SheetClose` part.
- User actions: Open / close; Escape or overlay click closes.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Pass-through wrapper (`useForwardPropsEmits`) adding project classes via `cn()`.

### components/ui/sheet/SheetContent.vue
- Purpose: Reka `Dialog`-based side sheet wrapper: `SheetContent` part.
- User actions: -
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Pass-through wrapper (`useForwardPropsEmits`) adding project classes via `cn()`.

### components/ui/sheet/SheetDescription.vue
- Purpose: Reka `Dialog`-based side sheet wrapper: `SheetDescription` part.
- User actions: Open / close; Escape or overlay click closes.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Pass-through wrapper (`useForwardPropsEmits`) adding project classes via `cn()`.

### components/ui/sheet/SheetFooter.vue
- Purpose: Reka `Dialog`-based side sheet wrapper: `SheetFooter` part.
- User actions: Open / close; Escape or overlay click closes.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Pass-through wrapper (`useForwardPropsEmits`) adding project classes via `cn()`.

### components/ui/sheet/SheetHeader.vue
- Purpose: Reka `Dialog`-based side sheet wrapper: `SheetHeader` part.
- User actions: Open / close; Escape or overlay click closes.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Pass-through wrapper (`useForwardPropsEmits`) adding project classes via `cn()`.

### components/ui/sheet/SheetOverlay.vue
- Purpose: Reka `Dialog`-based side sheet wrapper: `SheetOverlay` part.
- User actions: -
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Pass-through wrapper (`useForwardPropsEmits`) adding project classes via `cn()`.

### components/ui/sheet/SheetTitle.vue
- Purpose: Reka `Dialog`-based side sheet wrapper: `SheetTitle` part.
- User actions: Open / close; Escape or overlay click closes.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Pass-through wrapper (`useForwardPropsEmits`) adding project classes via `cn()`.

### components/ui/sheet/SheetTrigger.vue
- Purpose: Reka `Dialog`-based side sheet wrapper: `SheetTrigger` part.
- User actions: Open / close; Escape or overlay click closes.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Pass-through wrapper (`useForwardPropsEmits`) adding project classes via `cn()`.

### components/ui/switch/Switch.vue
- Purpose: Toggle switch primitive (Reka `SwitchRoot`).
- User actions: Click or Space toggles.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: v-model:checked style `modelValue`.

### components/ui/tabs/Tabs.vue
- Purpose: Reka `Tabs` primitive wrapper: `Tabs` part.
- User actions: Click or arrow keys switch tabs.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Pass-through wrapper (`useForwardPropsEmits`) adding project classes via `cn()`.

### components/ui/tabs/TabsContent.vue
- Purpose: Reka `Tabs` primitive wrapper: `TabsContent` part.
- User actions: -
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Pass-through wrapper (`useForwardPropsEmits`) adding project classes via `cn()`.

### components/ui/tabs/TabsList.vue
- Purpose: Reka `Tabs` primitive wrapper: `TabsList` part.
- User actions: Click or arrow keys switch tabs.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Pass-through wrapper (`useForwardPropsEmits`) adding project classes via `cn()`.

### components/ui/tabs/TabsTrigger.vue
- Purpose: Reka `Tabs` primitive wrapper: `TabsTrigger` part.
- User actions: Click or arrow keys switch tabs.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Pass-through wrapper (`useForwardPropsEmits`) adding project classes via `cn()`.

### components/ui/tooltip/HelpTooltip.vue
- Purpose: Small help icon button that shows a tooltip with explanatory text.
- User actions: Hover or focus to read help.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Wraps `LightTooltip`; props `label`, `side`.

### components/ui/tooltip/Tooltip.vue
- Purpose: Reka `Tooltip` primitive wrapper: `Tooltip` part.
- User actions: Hover / focus shows.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Pass-through wrapper (`useForwardPropsEmits`) adding project classes via `cn()`.

### components/ui/tooltip/TooltipContent.vue
- Purpose: Reka `Tooltip` primitive wrapper: `TooltipContent` part.
- User actions: -
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Pass-through wrapper (`useForwardPropsEmits`) adding project classes via `cn()`.

### components/ui/tooltip/TooltipProvider.vue
- Purpose: Reka `Tooltip` primitive wrapper: `TooltipProvider` part.
- User actions: Hover / focus shows.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Pass-through wrapper (`useForwardPropsEmits`) adding project classes via `cn()`.

### components/ui/tooltip/TooltipTrigger.vue
- Purpose: Reka `Tooltip` primitive wrapper: `TooltipTrigger` part.
- User actions: Hover / focus shows.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Pass-through wrapper (`useForwardPropsEmits`) adding project classes via `cn()`.
