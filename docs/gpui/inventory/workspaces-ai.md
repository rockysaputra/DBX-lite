# Non-SQL workspaces and AI inventory

Area: `components/redis`, `components/document`, `components/kv`, `components/vector`, `components/ai`, plus the AI assistant panel and its attachment card, which physically live in `components/editor/` (`AiAssistant.vue`, `AiAttachmentCard.vue`).

Format: see `README.md`. Paths are relative to `apps/desktop/src/`. "Backend calls" are Tauri command names (snake_case from `invoke("...")` in `lib/backend/tauri.ts`); the Vue code reaches them through `lib/backend/api.ts` wrappers (`api.redisScanKeysBatch` is `redis_scan_keys_batch`). Visible labels are the English strings from `i18n/locales/en.ts`.

## Where each Lite database type's UI lives

| Lite type | Tab mode / entry | Components |
|-----------|------------------|------------|
| Redis | `redis` tab (one per connection + db index), `redis-dashboard` tab | `redis/RedisKeyBrowser.vue` (key list + right-hand tabs Key detail / Command line / Pub/Sub / Slow Log) with `RedisValueViewer`, `RedisPubSubPanel`, `RedisSlowlogPanel`, `RedisGroupedKeyList`, `RedisKeyGroupingDialog`; `redis/RedisDashboard.vue`. A `MONITOR` command typed in the command line turns on `tab.redisMonitorActive` (banner "MONITOR listening" with a "Stop listening" button in `layout/ContentArea.vue`; helper `lib/redis/redisMonitor.ts`, 1000-row cap). Database list, flush DB (event `dbx-redis-db-flushed`), key counts and node menus are in the sidebar (`sidebar/*`, covered by the SQL workflow inventory). |
| MongoDB | tab mode `mongo` -> `document/DocumentBrowser.vue` (document view / table view); `mongo-gridfs` -> `MongoGridFsBrowser.vue`; `mongo-bucket` -> `MongoBucketBrowser.vue`; import wizard `MongoImportDialog.vue` (opened from the sidebar context menu "Import Data", `contextMenu.importData`, via `AppDialogs`). Shell-style query editor is `editor/QueryEditor.vue` with `lib/mongo/*` (mongo shell parser, completion, formatter); out of scope here. |
| DynamoDB | Same `document/DocumentBrowser.vue` (`documentStoreProviderFor("dynamodb")`): table scan/query, optional index selector, key-attribute aware editing. No separate component. |
| Elasticsearch (and EasySearch compatible) | `document/DocumentBrowser.vue` for index document browsing (bool-clause filter builder). The REST console is `editor/QueryEditor.vue`; JSON response and profile panels are `common/ElasticsearchJsonResponsePanel.vue`, `ElasticsearchProfilePanel.vue`, `ElasticsearchProfileNodeRow.vue`; index metadata is `objects/ElasticsearchIndexMetadataDialog.vue` (all other inventories). |
| Cassandra | No dedicated component. Behaves as a SQL-like (CQL) connection: ConnectionDialog options, `lib/editor/codemirrorSqlDialect.ts`, sidebar tree, `grid/DataGrid.vue`, `objects/ObjectBrowser.vue`. See the SQL workflow inventory. |
| VictoriaMetrics | No dedicated component. A SQL-like path: metrics appear as "tables" (`objects.series` label instead of rows), the editor uses `databaseType === "victoriametrics"` branches (no semantic diagnostics, no WHERE search in `DataGrid`, many table actions disabled in `SidebarTreeRuntimeHost`), chart rendering is `chart/QueryChart.vue` / `MetricLineChart.vue`; settings type `types/victoriametrics.ts` (`apiPath`, `lookback`). See the SQL workflow inventory. |
| (not reachable in Lite) | `kv/*` is only used by the excluded etcd / zookeeper / consul key browsers. `vector/VectorBrowser.vue` serves qdrant / milvus / weaviate / chromadb (category `graph_ai`, not in the Lite allow-list). Both are documented for completeness; the rewrite may drop them. |

Facts shared by the entries below:

- Redis, document and vector tabs persist UI state per tab through `useTabUiState` (`lib/tabs/tabUiState.ts`, namespaced, debounced 100 ms, 64 KiB cap per tab page) and the per-tab caches `lib/tabs/documentBrowserStateCache.ts` / `restoreRedisKeyBrowserState(stateKey)`. These are saved with the open-tabs session, not in browser storage keys.
- `ContentArea` keys these components by tab (`:key="${activeTab.id}:..."`), so they are unmounted on every tab switch and must restore from the caches above.
- Dangerous actions (delete key, delete document, flush) go through `editor/DangerConfirmDialog.vue` when `editorSettings.confirmDangerousSqlExecution` is on; the message texts are `dangerDialog.*` keys.

---

## components/redis

### components/redis/RedisKeyBrowser.vue
- Purpose: Redis workspace tab. Left pane is the key list (search, tree/list/custom-group views, multi-select, create key); right pane has four tabs: Key detail (`RedisValueViewer`), Command line (console with history and completion), Pub/Sub and Slow Log.
- User actions: Search keys by pattern (placeholder "pattern (e.g. user:*)"), by plain text ("key contains..." when Fuzzy is on), or by value ("value contains..."); search scope switch Key / Value / All ("key or value contains..."); toggle Fuzzy ("Fuzzy match: search keys by plain text contains"); toggle "No expiry only" (filters loaded keys without TTL); Load more keys; Fetch all (progress "{loaded} of {total} keys loaded", Stop button, scan count 50000 per call, 8 iterations per batch, publish chunk 25000); infinite scroll (auto-load budget 50 scan iterations); search history dropdown ("Search history", "No history yet", "Remove from history", 20 entries per connection+db scope); key template suggestions ("Key templates", from connection `redis_key_templates` or `editorSettings.redisKeyTemplates`); toggle "Custom groups" and open "Grouping rules" (`RedisKeyGroupingDialog`); expand/collapse tree groups (separator from connection `redis_key_separator`, default `:`; page size from `redis_scan_page_size`); select key (shows detail); checkbox multi-select, "Select all" / "Clear" / "Select loaded matches" / "Select N loaded keys in this folder"; "Set expiry" batch dialog "Batch expiration" (No expiry / TTL (seconds) / Expiration time (local), Apply); delete selected keys or a group ("Delete loaded keys", "Delete group") with confirm; "Create key" dialog (name, type string / hash / list / set / zset / stream / json, field / member / score / value, TTL (seconds), "Raw input" toggle, Stream "Entry ID" + "Entries" + "Add entry", Create); Command line: run command (Enter), history navigation (ArrowUp/ArrowDown), completion menu (max 12 items, Tab accept, Escape dismiss, Ctrl/Cmd+Space force), "Clear command history" button (in-memory only); `executeCommand` / `insertCommand` exposed for AI (`AiAssistant` emits `insertRedisCommand` / `executeRedisCommand`).
- Shortcuts: Ctrl/Cmd+A in the key pane (when focus is not in an input) selects all loaded keys / clears; Enter in search runs the scan; Escape clears the pattern when `isCancelSearchShortcut`; ArrowUp/ArrowDown/Enter/Escape navigate the search-history menu and the key-template menu (Tab also in the template menu); Enter submits Batch expiration and Create key; in the command line Ctrl/Cmd+Space, Tab, Escape, ArrowUp/ArrowDown, Enter as above; `Mod+F` (global `focusSearch` action routed via `ContentArea`) focuses the key search, or the value viewer search when the Key detail tab is active.
- Context menu: Group node: "Create key" (prefilled with the group path + separator), "Copy key path", "Delete loaded keys" (destructive, hidden for fuzzy hierarchy views, disabled while a selection operation runs). Leaf key: "Copy key name". No other items.
- Backend calls: `redis_scan_keys_batch`, `redis_scan_values` (value / all search), `redis_delete_keys`, `redis_execute_command` (command line; the 4th argument allows dangerous commands when `blockDangerousRedisCommands` is off, otherwise the safety classifier `lib/redis/redisCommandSafety.ts` blocks with "This Redis command is blocked for safety"), `redis_get_value` (after create), `redis_set_string`, `redis_json_set` (after `redis_check_json_module`, error "ReJSON module is not loaded on this Redis server"), `redis_hash_set`, `redis_list_push`, `redis_set_add`, `redis_zadd`, `redis_stream_add`, `redis_set_ttl`, `redis_set_expire_at`, `redis_set_keys_ttl`, `redis_set_keys_expire_at` (batch expiry transport), `save_history` (each command is stored as an activity entry with `activity_kind: "redis_command"`; `load_history` with that kind feeds command history). Window event listened: `dbx-redis-db-flushed` (detail `{ connectionId, db }`) resets the loaded keys.
- Persisted keys: `dbx-redis-key-search-history` (via `lib/redis/redisKeySearchHistory.ts`). Search pattern/mode and local filters are kept in the per-tab state cache.
- Notes: About 3870 lines; behavior summarized from the script and template, grouping/virtual list internals (`lib/redis/redisKeyGroupIndex.ts`, `redisKeyTree.ts`, `redisKeyInfiniteScroll.ts`, `redisStickyHeaders.ts`) not described line by line. Rows are 30 px high in a `RecycleScroller` with sticky group headers (`RedisGroupHeader`). Fuzzy matches above the tree resource limit are shown as a flat list ("N fuzzy matches are shown as a flat list ..."). Cluster mode (`redis_connection_mode === "cluster"`) is respected by scan/dashboard/slowlog. Pane layout is a resizable splitter; the right (workspace) pane defaults to 64% with a 36% minimum. Exposed methods: `focusSearch`, `insertCommand`, `executeCommand`.

### components/redis/RedisValueViewer.vue
- Purpose: Key detail pane. Shows and edits the selected key for every Redis type (string, hash, list, set, zset, stream, ReJSON), TTL, decoding and search.
- User actions: Refresh; auto-refresh countdown menu (Off, 1, 3, 5, 10 seconds); Rename Key (dialog "Key name", Enter confirms); delete key (confirm); edit TTL inline (No expiry / TTL (seconds) / Expiration time (local), Enter saves, Escape cancels); view format selector (UTF-8, ASCII, Binary, JSON, Unicode JSON, YAML, XML, Hex, Base64; label "View"); codec selector (label "Decode"; None, Gzip, Zlib, Deflate, Base64, MessagePack, Pickle, PHP serialize, Java serialize, Protobuf; "Retry as DEFLATE" for failed decompress; limit 50 MiB; gzip badge shortcut "Gzip compressed - click to view decompressed content"); JSON view Raw / Decoded; word-wrap toggle ("Word wrap"); Hex Viewer ("Hex Viewer", "{count} bytes"); Copy Value; Copy Insert Statement; Save / Discard for edited string and JSON values; large strings load only a prefix and are read-only (hint "This value is large..."); collection types: search box ("Search items", "Search members", "Search fields and values"), Load more entries, per-row edit/delete/copy menus (hash: "Copy field", "Copy Value", "Copy field + value"; "Copy options"; set/list/zset: "Copy member", "View full value" -> "Member detail" dialog, "Edit"), add rows (hash field+value, list push, set member, zset member+score, "Score" validation), hash field TTL edit, zset inline score edit; Stream: tabs "Stream Data" and "Consumer Groups" (columns Group, Consumers, Pending, Last Delivered ID, Entries Read, Lag; drill-down "Consumers" with Idle / Inactive and "Pending Entries" with Entry ID / Consumer / Last Delivered / Deliveries; "Load more pending entries"; Retry on load failures).
- Shortcuts: `Mod+F` focuses the in-viewer find ("Find") instead of the editor's built-in find; Save shortcut handled by `RedisJsonEditor` (`isSaveShortcut`); Enter / Escape in the TTL, rename, member edit, hash-field TTL and add-row inputs; Arrow keys via `onCollectionSearchKeydown` in collection search boxes.
- Context menu: Per-row "..." dropdown menus on hash rows (Copy field / Copy Value / Copy field + value) and member rows (Copy member / View full value / Edit); no right-click menus.
- Backend calls: `redis_get_value`, `redis_load_more` (page size 200, optional filter and zset sort direction), `redis_set_string`, `redis_json_set`, `redis_delete_key`, `redis_rename_key`, `redis_set_ttl`, `redis_set_expire_at`, `redis_hash_set`, `redis_hash_del`, `redis_hash_field_update`, `redis_hash_field_set_ttl`, `redis_hash_field_set_expire_at`, `redis_list_push`, `redis_list_set`, `redis_list_remove`, `redis_set_add`, `redis_set_remove`, `redis_zadd`, `redis_zrem`, `redis_zset_update` (falls back with a warning "saved using ACL compatibility mode" when concurrent score checks are unavailable), `redis_get_stream_entries`, `redis_get_stream_groups`, `redis_get_stream_consumers`, `redis_get_stream_pending`.
- Persisted keys: `dbx-redis-value-format`, `dbx-redis-value-codec`, `dbx-redis-json-word-wrap`, `dbx-redis-json-unicode-mode`, `dbx-redis-auto-refresh-enabled-v2`, `dbx-redis-auto-refresh-interval-seconds-v2` (default is manual refresh).
- Notes: Largest component of the area (about 3770 lines); summarized by user-visible behavior. Codecs live in `lib/redis/codec/*` (base64, compression, msgpack, pickle, php serialize, java serialized, protobuf). Binary strings are shown as escaped text in read-only mode ("Binary string values are shown as escaped text..."). Emits `deleted(keyRaw)`, `loaded(value)`, `renamed(old, new, display)`. Unsaved edits block app updates ("Save or discard unsaved changes before updating."). Row heights: collections 32 px, stream rows at least 96 px. Key values may be raw bytes (`keyRaw` base64) so GPUI must keep byte-exact keys.

### components/redis/RedisGroupedKeyList.vue
- Purpose: Virtualized list of custom-grouped keys (rule-based groups, "Unmatched" bucket) shown when "Custom groups" is on.
- User actions: Expand/collapse a group; select a key; per-row buttons "Copy key name" and "Delete key"; messages "Groups show loaded matches only; expand does not scan Redis.", "Updating loaded groups...", fuzzy-tree limit notice with "Use List" action.
- Shortcuts: Enter / Space on a group header toggle it (via `RedisGroupHeader`).
- Context menu: -
- Backend calls: - (emits to `RedisKeyBrowser`, which performs deletes via `redis_delete_keys`).
- Persisted keys: -
- Notes: Empty key name is displayed as "(empty key)". Group counts count loaded keys only.

### components/redis/RedisGroupHeader.vue
- Purpose: Group row (and sticky navigation row) in the grouped key list: chevron, label and loaded-key count.
- User actions: Toggle expand (`toggle`); in sticky navigation mode, a second button `navigate` scrolls to the group; hover shows the full group path tooltip.
- Shortcuts: Enter / Space toggle.
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Row height 30 px, indent `8 + depth * 10` px; count text is `redisGrouping.count`; `omitted` prefixes an ellipsis for collapsed sticky ancestors.

### components/redis/RedisKeyGroupingDialog.vue
- Purpose: Edit connection-wide custom key grouping rules.
- User actions: "Add rule", "Add Redisson example", per rule: enable checkbox ("Enable rule"), "Group name", "Include patterns" and "Exclude patterns" (one Redis glob per line, case-sensitive: `*`, `?`, `[a-z]`, backslash escape), "Move up", "Move down", "Remove"; "Save", "Cancel". Validation text "Enter unique rule IDs, a name and at least one pattern per rule (maximum 64 rules, 64 patterns per list, ...)".
- Shortcuts: -
- Context menu: -
- Backend calls: - (emits `save(RedisKeyGrouping)`; the browser persists it into the connection config field `redis_key_grouping` through `connectionStore` -> `save_connections`).
- Persisted keys: -
- Notes: First matching rule wins; limit 64 rules.

### components/redis/RedisHorizontalScrollbar.vue
- Purpose: Custom horizontal scrollbar synchronized with the virtualized key list.
- User actions: Drag the thumb / click the track to scroll horizontally.
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Pure presentation (184 lines); a native GPUI scroll view replaces it.

### components/redis/RedisJsonEditor.vue
- Purpose: CodeMirror JSON editor used for Redis JSON/string values, hash JSON members and document previews in `DocumentBrowser`.
- User actions: Edit JSON text with folding, optional line numbers, word wrap, read-only viewer presentation (`presentation: "viewer"`), built-in find unless the parent disables it.
- Shortcuts: Save shortcut (`isSaveShortcut`) emits `save` even when `saveDisabled` is true (consumed so global handlers cannot act); `Mod+F` is left to the parent when `enableBuiltinFind` is false.
- Context menu: -
- Backend calls: -
- Persisted keys: - (reads `EditorSettings` font and theme via `settingsStore` / `useTheme`)
- Notes: Emits `update:modelValue`, `save`. Built on `composables/useCellDetailEditor.ts`. Props `lineNumbers`, `readOnly`, `wordWrap`, `presentation`.

### components/redis/RedisPubSubPanel.vue
- Purpose: Subscribe to channels / patterns and publish messages.
- User actions: Connect / Disconnect (status Connected / Connecting... / Disconnected); add channel ("Channel name", Subscribe) and pattern ("Pattern (e.g. news:*)", PSubscribe); Messages list with Clear ("No messages yet. Subscribe to a channel to receive messages."); Publish form (Channel, Message, Send).
- Shortcuts: Enter in the channel, pattern and publish inputs.
- Context menu: -
- Backend calls: `redis_pubsub_server_port` (via `api.redisPubSubConnect`, returns an authenticated local WebSocket; the panel sends JSON `{type: "subscribe", channels}` / `{type: "psubscribe", patterns}` and receives `{channel, pattern, payload}` or `{error}`), `redis_pubsub_publish`.
- Persisted keys: -
- Notes: Keeps at most 500 messages (oldest dropped), auto-scrolls to bottom, resubscribes existing channels on reconnect. Toasts "WebSocket connection failed: {error}" and "Publish failed: {error}". The WebSocket is a desktop transport detail; a native client can subscribe directly.

### components/redis/RedisSlowlogPanel.vue
- Purpose: Query `SLOWLOG GET` entries.
- User actions: Choose node in cluster mode ("Node", "Select a node"), "Query" button ("Click Query to fetch slow log entries"), table columns ID, Timestamp, Duration (μs), Command, Client, Client Name, "{count} entries", row click opens detail dialog "Slow Log Entry #{id}".
- Shortcuts: -
- Context menu: -
- Backend calls: `redis_cluster_master_nodes`, `redis_slowlog_get`.
- Persisted keys: -
- Notes: Error toast "Failed to fetch slow log: {error}"; "Please select a node first" when cluster mode has no node chosen.

### components/redis/RedisDashboard.vue
- Purpose: Server dashboard tab (`redis-dashboard`) built from `INFO ALL`.
- User actions: Refresh; auto-refresh interval select (Off, 5, 10, 30, 60 s); node selector in cluster mode; stat cards Total Memory, Used Memory, Operations (`total_commands_processed`), Hit Ratio (hits / (hits + misses)), Key Count (sum of `keys=` in Keyspace), Clients (`connected_clients`); "Search indicators..." filter over INFO keys ("No matching indicators", "No data available"); collapsible INFO sections (Server, Clients, Memory, Persistence, Stats, Replication, CPU, Modules, Commandstats, Errorstats, Latencystats, Cluster, Keyspace; all collapsed on first load); copy a value ("Copy" -> "Copied").
- Shortcuts: -
- Context menu: -
- Backend calls: `redis_cluster_master_nodes`, `redis_execute_command` (`INFO ALL`, db 0; in cluster mode the result is a list of `[addr, infoText]` pairs). Uses `connectionStore.ensureConnected`.
- Persisted keys: - (per-tab UI state `RedisDashboard`: `selectedNodeAddress`, `searchQuery`, `collapsedSections`, `autoRefreshInterval`)
- Notes: Section titles map through `redis.dashboard.sections.*`.

---

## components/document

### components/document/DocumentBrowser.vue
- Purpose: Document store browser used for MongoDB collections, DynamoDB tables and Elasticsearch indices (Meilisearch also routes here but is excluded from Lite). Offers Document View (list + JSON/field editor) and Table View (the shared `grid/DataGrid.vue` in canvas or DOM mode).
- User actions: Switch Document View / Table View; Refresh; New document (+) and Edit / Discard / Save of a document in JSON or Fields mode ("Add Field", per-field Delete Field with confirm, nested object/array editing via `JsonEditNode`); Copy document ("Copy"); delete document from the list row (destructive, confirm); previous/next page, page size, infinite scroll (`editorSettings.infiniteScroll`); filter textarea (Mongo `find`, other stores `filter`) and sort textarea (`sort`, DynamoDB `sort key`), each with a "Format JSON" button; structured filter builder ("Filter" popover: Add rule, Reset rules, Apply Filter, Clear Filter, per rule field picker with nested path tree and search "Search columns...", operator select (equals, not equals, contains, not contains, greater / less than (or equal), is null, is not null), Mongo value type (auto, string, number, boolean, ObjectId, date, int32, int64, decimal128, json), AND/OR conjunction, Elasticsearch bool clause (filter / must / should / must_not) and query type (term, terms, match, match_phrase, wildcard, range_gt/gte/lt/lte, exists)); local column value filters ("N local value filters", "Clear local"); sort by clicking a grid column header; DynamoDB index selector (base table or GSI/LSI, shows "Partition key: ...; sort key: ..."); table-view tools: column layout popover, View options popover (Render Mode canvas/DOM, Column Width compact/standard/comfortable, font, Table font size +/-, Multi-row transpose, Numeric Column Align, Data type colors, Hide NULL, copy format, data extractor config); cancel a running load; grid cell edits, new rows and deletes saved as a batch with a preview of operations (`previewDocumentChanges`) and a danger confirm; export of all documents (DynamoDB capped at 10,000 items by default, `DYNAMODB_DEFAULT_EXPORT_ROW_LIMIT`; "DynamoDB export stopped at {count} items..."); drag the split between filter and results (`startTableSearchSplitResize`, double-click resets).
- Shortcuts: Enter, Ctrl+Enter, Cmd+Enter in filter/sort/builder value inputs apply the filter (IME composition ignored); `Mod+F` focus search via exposed `focusSearch()`; double-click the JSON viewer to start editing.
- Context menu: - (row actions are inline buttons; the grid's own cell menus belong to `grid/DataGrid.vue`).
- Backend calls: `document_find_documents`, `document_insert_document`, `document_update_document`, `document_delete_document`, `document_count_documents`, `mongo_count_documents`, `elasticsearch_count_documents` (exact count started in the background), `dynamodb_describe_table` (key schema and indexes), `get_columns` (Elasticsearch mapping fields), `close_query_session` (Elasticsearch scroll/PIT cursor), `cancel_query`, `document_save_meilisearch_batch` (Meilisearch only).
- Persisted keys: `dbx-document-grid-column-visibility:v1:` (legacy hidden columns, migrated into column layout). Query conditions, filter rules, page and (for skip-based stores) loaded rows are cached per tab (`lib/tabs/documentBrowserStateCache.ts`).
- Notes: About 3060 lines; summarized by behavior. Provider differences come from `lib/app/documentStoreProvider.ts` (`documentStoreProviderFor`): Mongo uses `find` / `sort`, skip paging and shell-style query preview `db.getCollection(...).find(...)`; DynamoDB uses cursor paging, `QUERY / SCAN` preview, read-only when an index projection is partial ("This {projection} index does not contain the complete item. Editing is disabled ...") and requires key attributes ("DynamoDB items require the key attribute {key}"); Elasticsearch uses `POST /<index>/_search` preview, document `_id` plus routing/type metadata, partial updates, exact counts that load asynchronously and "Documents" label. Mongo JSON saves replace the whole document; changing `_id` creates a new document and deletes the old one ("JSON save replaces the whole document. Changing _id creates a new document and deletes the old one."). Errors: "Document JSON must be an object", "JSON contains a number outside MongoDB int64 range", "Duplicate JSON key", "A valid _id is required when changing document identity." Mongo counts are estimated and prefixed with "≈" when not exact; DynamoDB with "≥". The Mongo shell console, collection/database management, index management, stats and the sidebar context menus live elsewhere (sidebar, structure, editor inventories).

### components/document/JsonEditNode.vue
- Purpose: Recursive node editor for the Fields mode of a document (object, array and scalar values).
- User actions: Edit field name ("Field name") and value text; choose a value kind (String, Number, Boolean, NULL) and for new array items Object / String / Number / Boolean / null / Array; "Add Field" inside objects/arrays; "Delete Field" with confirmation (details "Field: {field}" / "Array item index: {index}"); `_id` is read-only ("_id is read-only").
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Emits `remove`. Recursive component; keeps `parentKind`; read-only keys/values are disabled (`readonlyKey`, `readonlyValue`). Child key width is computed from the longest sibling key.

### components/document/MongoGridFsBrowser.vue
- Purpose: List of GridFS buckets for a MongoDB database (tab mode `mongo-gridfs`).
- User actions: "New Bucket" (dialog "Create GridFS Bucket", field "Bucket Name", placeholder `example_bucket`, Create / Cancel, Enter submits); "Open Bucket" (opens `mongo-bucket` tab); "Delete Bucket" with confirm ("Delete the selected GridFS bucket and all files inside it?"); Refresh; Filter popover (Name contains, Apply Filter, Clear Filter, Reset rules); sort ("Sort"); select a bucket row to see details ("Select a GridFS bucket to inspect or open it.", Size, file count); empty state "No GridFS buckets found. Create one to start storing files.".
- Shortcuts: Enter applies the bucket name filter and submits the create dialog.
- Context menu: -
- Backend calls: `document_list_gridfs_buckets`, `document_create_gridfs_bucket`, `document_delete_gridfs_bucket`.
- Persisted keys: -
- Notes: Toasts "Bucket {bucket} created." / "Bucket {bucket} deleted.". Props `connectionId`, `database`, `stateKey` (per-tab state).

### components/document/MongoBucketBrowser.vue
- Purpose: Files of one GridFS bucket (tab mode `mongo-bucket`).
- User actions: "Upload File" (Tauri dialog `open({ multiple: false })`, toast "Uploaded {fileName}."); "Download File" / "Download Selected" (checked files, else the selected row; binary save through `lib/dataGrid/binaryCellDownload.ts`); "Delete File" with confirm ("Delete the selected file from this GridFS bucket?", toast "Deleted {fileName}."); Refresh; Filter builder (Column, Value, Add rule, Reset rules, Apply Filter, Clear Filter); pagination with rows-per-page menu (persisted via `editorSettings.pageSize`); multi-select ("{count} selected"); details panel (Size, Chunk Size, Upload Date, Content Type, Metadata; "Select a GridFS file to inspect or manage it."); empty state "This bucket has no files yet. Upload one to get started.".
- Shortcuts: Enter applies the filter / query inputs.
- Context menu: -
- Backend calls: `document_list_gridfs_files`, `document_download_gridfs_file`, `document_upload_gridfs_file`, `document_delete_gridfs_file`.
- Persisted keys: - (page size is `EditorSettings.pageSize`)
- Notes: Paging is client-side over the loaded file list (`lib/document/gridfsPagination.ts`, `gridFsBrowser.ts`, `gridfsFiles.ts`). Download exports use the toast "Exported".

### components/document/MongoImportDialog.vue
- Purpose: Three-step wizard (source, confirm, execution) to import CSV / TSV / JSON / NDJSON files into a Mongo collection.
- User actions: "Select File" / "Change File" (extensions csv, json, ndjson, jsonl, tsv; format auto-detected from name); source format (CSV, JSON, NDJSON), Encoding (Auto-detect, UTF-8, GBK / GB18030, UTF-16 LE, UTF-16 BE), Delimiter, "First row is header", "Trim values", "Empty cells as null", "Treat 24-character hex as ObjectId", "Skip error rows", Type mode (All strings, Auto detect, Extended JSON), Batch size, "Target collection"; live preview ("Refreshing preview...", "{count} documents estimated"); Back / Next / "Start Import"; progress counters (Rows read, Rows inserted, Rows failed, Batches committed); Cancel while running ("Import is still running. Use Cancel to stop new batches."); Close. Read-only connections are blocked ("This connection is read-only. Unlock writes before importing.") through the read-only unlock flow.
- Shortcuts: -
- Context menu: -
- Backend calls: `preview_mongodb_import_file`, `import_mongodb_file`, `cancel_mongodb_import`; Tauri event `mongo-import-progress` (payload `MongoImportProgress` with `phase`). `releaseMongodbImportSource` is a no-op wrapper in the desktop build (returns false, no command).
- Persisted keys: -
- Notes: Append-only ("Documents will be appended. Existing documents are not truncated or upserted."); duplicate `_id` stops the import and committed batches are not rolled back. Emits `completed`; toast "Imported {count} documents". Opened from the sidebar collection context menu "Import Data". Export counterpart commands: `export_mongodb_query` and event `mongo-export-progress` (used by the grid export, other inventory).

---

## components/kv

### components/kv/KvKeyBrowser.vue
- Purpose: Generic key/value tree browser, edit dialog and metadata panel shared by the etcd, ZooKeeper and Consul key browsers. Behavior is configured by props: `labels`, `api` (`listPrefix`, `get`, `getMetadata`, `put`, `deleteKey`, `exportScope`, `copy`, `rename`, `history`), capability flags (`supportsTtl`, `supportsLeaseBinding`, `supportsCreateModes`, `supportsFlags`, `safeWrite`, `readOnly`, `enableNodeActions`, `enableMultiSelect`, `lazyHierarchy`), `maxValueBytes`, export format.
- User actions: Browse keys as a hierarchy by prefix with lazy loading; prefix filter box; select key and view value / metadata badges (ModifyIndex / rev / ver / lease / TTL / size); create (Add / New key), Edit, Clone, Copy key, Rename, History, Export (default format `dbx-kv-bundle`), Delete / Delete prefix; value format selector (Text, Blob (Base64), JSON, YAML, XML, SQL, Properties, Shell, Dockerfile, Nginx, Kubernetes) with `KvValueEditor`; expiry mode (Permanent, Time to live (TTL), Bind lease); Save / Cancel; Refresh; multi-select emitting `selectionChange`; read-only badge ("Read Only").
- Shortcuts: ArrowDown / ArrowUp / Tab / Escape in the prefix box (`onPrefixKeydown`, completion list).
- Context menu: Key/group node: Add (or New key), Edit, Clone, Copy key, Rename, History, Export, Delete prefix (groups), Delete (keys). Labels come from the `labels` prop of the host browser.
- Backend calls: none directly (host-provided `api`; the etcd / consul / zookeeper wrappers call their own commands, owned by the excluded areas).
- Persisted keys: `dbx-kv-browser-split-size`.
- Notes: NOT reachable in Lite: imported only by `etcd/EtcdKeyBrowser.vue`, `zookeeper/ZooKeeperKeyBrowser.vue`, `consul/ConsulKeyBrowser.vue` (excluded directories). Kept for completeness. Per-tab UI state (`KvTabUiState`: prefix, expanded groups, selected key, edit dialog draft) is tracked through `useTabUiState`. Helpers in `lib/kv/*` (key tree, TTL, value format, metadata refresh, export scope).

### components/kv/KvValueEditor.vue
- Purpose: CodeMirror editor for KV values with per-format highlighting.
- User actions: Edit text; read-only mode; word wrap follows `editorSettings.wordWrap`.
- Shortcuts: CodeMirror `basicSetup` defaults.
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: NOT reachable in Lite (only used by `KvKeyBrowser`). Formats: json, yaml/kubernetes (yaml), xml, sql, properties, shell, dockerfile, nginx; others plain. Emits `update:modelValue`.

---

## components/vector

### components/vector/VectorBrowser.vue
- Purpose: Vector database collection browser (Qdrant, Milvus, Weaviate, ChromaDB) with a request editor and result grid.
- User actions: Operation mode Browse / Search / Upsert / Delete; request editor ("Vector request editor") with Reset and Refresh; Run (Browse), Search, Apply (Upsert/Delete) with cancel and elapsed seconds; Search mode vector input ("Vector") and top-k; message "Operation completed. The collection preview has been refreshed." after a write; Weaviate requires an explicit vector when the dimension is unknown ("Collection dimensions are not available yet. ..."); Milvus loads the collection schema (vector field dimension).
- Shortcuts: -
- Context menu: -
- Backend calls: `execute_multi` (request text executed through the generic query pipeline), `cancel_query`, `vector_collection_detail` (Milvus schema/dimension).
- Persisted keys: - (per-tab UI state `VectorBrowser`: `operationMode`, `requestText`, `requestIsDefault`, `searchVector`, `searchTopK`)
- Notes: NOT reachable in Lite: tab mode `vector` serves qdrant / milvus / weaviate / chromadb (category `graph_ai`). Props `connectionId`, `database`, `collection`, `collectionLabel`, `databaseType`, `dimension`, `tenant`, `result`; emits `update:result`. Related commands outside this component: `vector_drop_collection`, `vector_drop_database`, `vector_rename_collection` (sidebar).

---

## components/ai and the assistant panel

AI cross-cutting facts:

- Logic lives in `lib/ai/*` (prompt building `ai.ts`, message rendering `aiMessageRender.ts`, Markdown `aiMarkdown.ts`, proposal detection `aiProposalDetect.ts`, SQL execution policy `aiSqlExecutionPolicy.ts`, attachments `aiAttachments.ts`, mentions `aiTableMentions.ts`, skills `aiSkills.ts`, conversation lifecycle/search, run registry `desktopAiRunRegistry.ts`) and `composables/useAiModelCatalog.ts`.
- Providers (`types/ai.ts` `AiProvider`): claude, openai, gemini, deepseek, kimi, qwen, zhipu, minimax, ollama, anthropic-compatible, openai-compatible, custom, and CLI agents claude-code-cli, pi-agent-cli, codex-cli, opencode-cli, cursor-cli, grok-cli, codebuddy-cli, qoder-cli. API styles `completions`, `responses`, `anthropic-messages`; auth `api-key` / `bearer`; effort levels low / medium / high / xhigh / max.
- Backend commands (all in `lib/backend/tauri.ts`): `ai_complete`, `ai_stream` (event `ai-stream-chunk`), `ai_agent_stream` (event `ai-agent-event`, payload carries `session_id`; ends on `agent_end` or `error`), `ai_cancel_stream`, `ai_test_connection`, `ai_list_models`, `ai_resolve_model_effort`, `save_ai_config`, `save_ai_provider_config`, `load_ai_provider_configs`, `load_ai_config`, `save_ai_configs`, `load_ai_configs`, `save_ai_config_item`, `delete_ai_config`, `set_default_ai_config`, `save_ai_chat_selection`, `load_ai_chat_selection`, `save_ai_conversation`, `load_ai_conversations`, `delete_ai_conversation`, `save_ai_run`, `save_ai_run_state`, `load_ai_runs`, `load_prompt_templates`, `save_prompt_template`, `delete_prompt_template`, `get_ai_global_custom_instructions`, `set_ai_global_custom_instructions`, `load_max_agent_turns`, `save_max_agent_turns` (default 30, min 5, max 500, mirrors `crates/dbx-core/src/agent_loop.rs`), `pending_open_ai_config_links`.
- Agent mode: the Rust loop executes tools (for example `get_columns`, `list_schemas`, `list_tables`, query execution) and enforces `allowWriteSql` / confirmed-SQL arguments; production databases are never written by AI (`ai.productionWriteBlocked`). Ask mode only produces SQL and never auto-runs it.
- MCP (external tool server, not the AI panel): managed from the settings dialog (`editor/EditorSettingsDialog.vue`, MCP tab, plus `components/settings/Mcp*Picker.vue`/`McpAuthorizationStepper.vue` documented in `shell.md`). Commands: `load_mcp_global_policy`, `save_mcp_global_policy`, `load_mcp_http_server_settings`, `save_mcp_http_server_settings`, `mcp_http_server_status`, `rotate_mcp_http_server_token`, `check_mcp_server_status`, `install_mcp_server`, `uninstall_mcp_server`; helpers `lib/mcp/mcpConfigTemplates.ts`, `mcpPolicySelection.ts`, `mcpUpdateStatus.ts`, `composables/useMcpUpdateBadge.ts`. MCP-driven UI actions arrive as events `mcp-open-table`, `mcp-reload-connections`, `mcp-execute-query` (handled in `App.vue`, see `shell.md`).
- AI provider configuration, prompt template management and the global custom instructions are edited in `editor/EditorSettingsDialog.vue` (not in this area); `AiAssistant` only consumes them.

### components/editor/AiAssistant.vue
- Purpose: Right-side AI chat panel bound to the active query tab and connection. Two modes (Ask, Agent), streaming replies with Markdown, code blocks, SQL proposals, charts and sandboxed HTML previews, durable conversations and background runs.
- User actions: New Chat; conversation history popover ("History", "Search conversations...", "No history yet", per-row status Running / Completed / Cancelled / Interrupted / Awaiting confirmation / Pending input, unread dot, Stop generating, Retry this round, Delete conversation with the active-task prompt "Cancel task and delete conversation" / "Keep conversation"); Clear Chat; Maximize / Restore; Close; Export conversation (Export as Markdown, Export as HTML); mode switch Ask / Agent; action menu by typing `/` or the action buttons (Ask: General, Generate SQL, Explain SQL, Optimize SQL, Fix Error, Convert Dialect, Sample Data; Agent: General, Query Data, Inspect Schema, Run & Explain, Generate (no run)); `@` mention tables or SQL files for context ("Type @ to mention tables or SQL files for context", up to 50 candidates, SQL file context cut at 12,000 chars); context chips removable; drag tables from the object browser / drop files; attach image or text file (up to 4 images, 5 MB each and 12 MB total; up to 8 text files, 32,000 characters total, 48 KiB read per file; PNG/JPEG/GIF/WebP; text encoding menu Auto-detect, UTF-8, GBK / GB18030, UTF-16 LE/BE; preview and Remove per attachment via `AiAttachmentCard`; "Drop files to add attachments"); prompt templates selector ("Templates: ...", multi-select with Deselect All and total content limit, default template star per db type); model selector (providers/configs, "Search models", "Enter model ID manually", "Loading models...", Retry); reasoning effort selector (Provider default / Disabled / Enabled / custom value, "This model does not support configurable effort"); send, Stop generating, "Queue send" while a task is running (queued message can be edited, sent now or removed; a draft queued before restart is recovered: "A request that was queued before restart was recovered"); edit a previous user message and Resend; copy a message; copy / apply code blocks: Copy SQL / Copy Code, "Apply to Editor" (append SQL to the editor), "Execute SQL", "Run without modifying editor" (temp run), Explain Plan, "Snapshot Code" (opens code snapshot dialog); for Redis connections the code-block buttons are "Execute SQL" (emits `executeRedisCommand`) and "Apply to Editor" (emits `insertRedisCommand`) and "Run without modifying editor" is hidden; write-SQL confirmation card ("Execute this SQL once?" Yes / No replies) and proposal confirmation ("Action confirmation required"); thinking process foldout ("Thinking process", chars); agent step rows (SQL generated, Safety passed, Needs confirmation, Blocked, Ready to run, Calling tool..., Tool completed, Tool error, Context compressed); long-run hint ("This is taking longer than expected. You can keep waiting or stop."); scroll helpers ("Back to bottom", "Jump to latest", divider "Updates while you were away"); resizable prompt textarea; connection / database / schema pickers inside the panel when the tab has none ("Select connection", "Select database", "Select schema").
- Shortcuts: Enter sends, Shift+Enter newline (IME composition ignored via `isAiPromptImeCompositionEvent`); ArrowUp/ArrowDown in the prompt walk prompt history when the cursor is at the start (only when no menu is open); in the `/` command menu and `@` mention menu: ArrowUp/ArrowDown, Enter or Tab to accept, Escape to close; Escape cancels message editing, Enter resends in the edit box. Global: `Ctrl+Mod+I` (macOS) / `Ctrl+Alt+I` (others) toggles the panel, `Mod+Shift+A` sends the selection to AI (see `shell.md` `App.vue`).
- Context menu: - (no custom context menu; message actions are inline buttons).
- Backend calls: `ai_stream` / `ai_agent_stream` / `ai_complete` (through `lib/ai/ai.ts`), `ai_cancel_stream`, `ai_list_models`, `ai_resolve_model_effort` (via `useAiModelCatalog`), `save_ai_conversation`, `load_ai_conversations`, `delete_ai_conversation`, `save_ai_run`, `save_ai_run_state`, `load_ai_runs`, `list_schemas`, `list_tables`, schema context loading (columns, indexes, foreign keys) through `lib/ai/ai.ts`, `save_ai_chat_selection` / `load_ai_chat_selection`, prompt template commands via `promptTemplateStore`. Events: Tauri `ai-stream-chunk`, `ai-agent-event`; window events `dbx:ai-run-notify` (run completion notify to the app badge), `dbx:tauri-file-drop` (file drop forwarded from the webview).
- Persisted keys: `dbx-ai-textarea-height` (min 64 px, max 50% of panel). Conversations, runs, chat selection and templates are persisted by the backend, not browser storage.
- Notes: About 5700 lines; summarized by behavior. Props `tab`, `connection`, `maximized`; emits `appendSql`, `executeSql`, `tempRunSql`, `requestAutoExecuteSql`, `insertRedisCommand`, `executeRedisCommand`, `openExplainPlan`, `toggleMaximize`, `close`; exposes `triggerAction`, `setPrompt`, `addTableMention`, `clearContextReferences`, `selectConversationById` (used by the editor "ask AI" actions, object browser "add to AI" and Fix-error flow). Desktop runs live outside the component in `lib/ai/desktopAiRunRegistry.ts`: global concurrency limit 3 runs, FIFO queue, runs survive panel close, snapshots persisted every 2 s, restart recovery marks interrupted runs and recovers queued input as an editable draft, cancellation waits up to 5 s (`STOP_FORCE_ABANDON_MS`) then force-abandons. Stream render throttled to 33 ms. Write SQL policy (`aiSqlExecutionPolicy.ts`) classifies statements read / low_risk_write / write / schema_change / dangerous, decides auto_execute / confirm / block, and reads connection environment (production / non-production / unknown) from the connection name and host. `ai.noConfig` ("AI is not configured. Please set up your AI provider in Settings > AI.") appears when no config exists. Web build uses HTTP equivalents and no run registry. The close/quit prompt for running AI runs is `layout/AiRunsClosePromptDialog.vue` (`shell.md`).

### components/editor/AiAttachmentCard.vue
- Purpose: Compact card for an AI attachment (image thumbnail or text file) in the prompt composer and sent messages.
- User actions: Click the thumbnail to preview (`preview`); remove (`remove`, shown when `removable`); change text encoding via a select (`encodingChange`, options from `encodingOptions`); status badges Ready, Truncated, unsupported, unavailable ("Content unavailable after reload; it will not be sent again").
- Shortcuts: -
- Context menu: -
- Backend calls: -
- Persisted keys: -
- Notes: Props `kind` (`image` / `text`), `name`, `detail`, `previewUrl`, `status`, `removable`, `removeLabel`, `previewLabel`, `encoding`, `encodingLabel`, `encodingOptions`. Card height 48 px.

### components/ai/rich/AiHtmlPreview.vue
- Purpose: Render an AI-produced ```html fenced block as a sandboxed preview inside the chat.
- User actions: "Open larger preview" (dialog "AI-generated HTML preview" with hint "This preview runs fully sandboxed - scripts and network access are blocked."); "Copy source" (first copy shows an inline risk strip "This HTML was AI-generated. Opening it outside DBX may execute scripts and access the network." with checkbox "Don't ask again this session", Cancel and "Copy anyway"; later copies show toast "Copied. This AI-generated HTML may execute scripts or access the network when opened outside DBX."); "Save Safe HTML" (native save dialog, default file name `dbx-ai-html-preview.html`, filter HTML; failure toast "Failed to save HTML file").
- Shortcuts: -
- Context menu: -
- Backend calls: - (file save through `lib/export/saveTextFile.ts`, Tauri dialog + fs plugins; clipboard through `lib/common/clipboard.ts`).
- Persisted keys: - (the copy-risk acknowledgement is an in-memory module flag, resets on restart: `acknowledgeAiHtmlCopyRisk`)
- Notes: Security contract that GPUI must preserve: preview is an `<iframe sandbox="">` with the strictest sandbox (no scripts, no same-origin, no forms, no popups) and `srcdoc` equal to the saved document, a standalone page wrapped with CSP `default-src 'none'; base-uri 'none'; form-action 'none'; img-src data: blob:; style-src 'unsafe-inline'; font-src data:` (`lib/ai/richContent/aiHtmlPreview.ts`). Only blocks up to 512 KiB (`AI_HTML_MAX_CONTENT_CHARS`) and closed fences are rendered; streaming blocks stay plain code. Raw HTML is never handed to the OS browser. Registry: `lib/ai/richContent/aiRichContent.ts` (fence tags `html`, `chart-json`; SQL/shell fences never enter it). A native GPUI client has no webview for free; it needs either a sandboxed web view with the same CSP or a deliberate decision to show source only.

### components/ai/rich/AiChartRenderer.vue
- Purpose: Render an AI-produced ```chart-json fenced block as an ECharts line, bar or pie chart.
- User actions: Copy chart JSON (button title "Copy Code" / "Copied"); "Download PNG" (opaque theme-matching background composed first; desktop uses the save dialog, default file name `dbx-ai-chart.png`, failure toast "Failed to download chart image"); expand "Chart data" details (pretty-printed JSON).
- Shortcuts: -
- Context menu: -
- Backend calls: - (Tauri `plugin-dialog` save and `plugin-fs` writeFile on desktop; browser download fallback on web).
- Persisted keys: -
- Notes: Spec validation in `lib/ai/richContent/aiChartSpec.ts` (version 1; type `line` | `bar` | `pie`; limits 256 KiB JSON, 8 series, 5000 points per array, 10,000 total points, 256-char category strings; invalid specs fall back to plain code with a reason), option building in `aiChartOption.ts` (theme aware: dark/light, DataZoom, legend, tooltip, aria). Card min height 240 px, `clamp(15rem, 35vw, 20rem)`, autoresize. Uses the shared ECharts renderer set also used by `chart/QueryChart.vue`.
