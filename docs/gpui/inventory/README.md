# GPUI rewrite: feature inventory

The inventory is the parity checklist for the native GPUI rewrite of DBX Lite (the feature-parity checklist for the GPUI rewrite of the Vue frontend). It documents every reachable Vue component of `apps/desktop/src` and every persisted browser-storage key, derived from reading the source.

Run the completeness check from the repository root:

```bash
node scripts/gpui/check-inventory.mjs                       # exit 0 when complete, prints what is missing otherwise
node scripts/gpui/check-inventory.mjs --src <dir> --inventory <dir>   # defaults: apps/desktop/src, docs/gpui/inventory
node --test scripts/gpui/check-inventory.test.mjs           # checker tests
```

## Files

| File | Area |
|------|------|
| `shell.md` | `App.vue`, `components/layout`, `components/tabs`, `components/common`, `components/ui`, `components/quick-open`, `components/search`, `components/settings`, `components/config`, `components/auth`, `components/docs`, `components/icons`, standalone `docs/` and `docs-export/` apps |
| `persisted-keys.md` | every `localStorage` / `sessionStorage` key and key prefix |
| other area files | one file per remaining area, created by the later inventory tasks (2a, 2b, 2c) using exactly this format |

The checker reads every `*.md` in this directory, so an area can live in any file name.

## Component entry format

Each component is a level-3 heading whose text is its path relative to `apps/desktop/src/`, followed by exactly these bullets in this order. Use `-` when there is nothing to say.

```markdown
### components/example/Foo.vue
- Purpose: one sentence on what the component is for.
- User actions: every thing a user can do, by visible label (use the English locale text) or real emitted action name.
- Shortcuts: real shortcut action ids and default bindings (see `lib/editor/shortcutRegistry.ts`, `Mod` = Cmd on macOS / Ctrl elsewhere), plus fixed keys such as Enter / Escape / Arrow keys.
- Context menu: the exact menu items per target (panel, folder, file, ...).
- Backend calls: Tauri command names (snake_case from `invoke("...")` in `lib/backend/tauri.ts`, not the JS wrapper name) and Tauri event names. Name the store or composable when the component only reaches the backend indirectly and list the commands verified there.
- Persisted keys: storage keys from `persisted-keys.md` that this component reads or writes.
- Notes: anything else a re-implementer needs: limits, defaults, platform differences, orphan status, state that lives in `EditorSettings`.
```

Rules:

1. The heading must match the regex `^### (\S+\.vue)$` exactly, with the path relative to `apps/desktop/src/` (for example `App.vue`, `components/ui/button/Button.vue`, `docs/DocsApp.vue`).
2. Entries are derived from source, never guessed. If something could not be verified, say so in Notes instead of inventing it.
3. Use concrete names: the real emit / handler names, real command names, real shortcut ids, real storage keys.
4. A component that is not imported anywhere is still listed, with `NOT IMPORTED anywhere` in Notes (so the owner can decide to drop it).
5. Section headings (`##`) and prose may be added freely; only `###` headings ending in `.vue` count as entries.
6. `.ts` / `.css` / `*.spec.ts` helper files are not entries. Mention the important ones in Notes.

## What the checker verifies

- **Components:** every `*.vue` under `apps/desktop/src` (including `docs/` and `docs-export/`) except files under `__tests__`, `node_modules`, `fixtures` and the excluded directories below must have a `###` heading in some inventory file.
- **Persisted keys:** every string key found in source must appear verbatim in `persisted-keys.md`. Detected forms:
  - literals passed to `localStorage.getItem/setItem/removeItem` and `sessionStorage.*`;
  - literals passed to `safeLocalStorageGet/Set/Remove` (`lib/backend/safeStorage.ts`);
  - constants named `*STORAGE_KEY*` assigned a string;
  - constants named `*KEY*`, `*Key*`, `*PREFIX*` or `*Prefix*` assigned a string that starts with `dbx-` or `dbx:`.
  A template-literal key is reported by its static prefix (`` `dbx-snippet-id-${provider}` `` becomes `dbx-snippet-id-`). Keys built from a joined array (for example the `dbx:diagram:<kind>:v1:...` keys) cannot be detected automatically and are documented by hand in `persisted-keys.md`.

## Excluded component directories (not reachable in Lite)

Excluded from the check: `mq`, `mqtt`, `nacos`, `consul`, `zookeeper`, `etcd`, `hbase`, `meilisearch` (all under `components/`).

Verification performed (against `apps/desktop/src/lib/connection/liteConnectionOptions.ts` and `apps/desktop/src/types/generated/connectionProfiles.ts`):

- `filterLiteConnectionOptions` keeps a new-connection option only if its category is `sql`, or its value is listed for a specialty category: `analytics` (`clickhouse`, `snowflake`, `databricks`), `lightweight` (`sqlite`), `document` (`redis`, `mongodb`, `dynamodb`, `elasticsearch`, `cassandra`), `timeseries` (`victoriametrics`). `ConnectionDialog.vue` applies it when `VITE_DBX_LITE === "true"`.
- `etcd`, `zookeeper`, `nacos`, `consul` are category `registry_config`; `mq` (Pulsar), `kafka`, `rocketmq`, `rabbitmq`, `mqtt` are category `mq`; none is in the allow-list.
- `hbase` and `meilisearch` are category `document` but are not in the `document` allow-list (`redis`, `mongodb`, `dynamodb`, `elasticsearch`, `cassandra`).
- Result: none of the eight directories is reachable by creating a new connection in Lite, so the list stays as given. (Existing saved connections of these types remain loadable because "existing connection/driver models stay compatible"; `ContentArea.vue` still routes their tab modes, which is noted in `shell.md`.)

Not excluded, but flagged for the owner (the checker still requires them to be documented):

- `components/kv` is imported only by the `etcd`, `zookeeper` and `consul` key browsers, so it is effectively unreachable in Lite too.
- `components/vector` serves `qdrant`, `milvus`, `weaviate`, `chromadb` (category `graph_ai`, not in the Lite allow-list).
- `components/admin` Dameng / Xugu panels serve category `domestic`, which is not in the allow-list; the other admin panels (MySQL, PostgreSQL, SQL Server, process list, database users) are reachable.
- Dead code: `components/config/ConfigDriftPanel.vue`, `ConfigHotReloadIndicator.vue`, `TagManagementPanel.vue` are not imported anywhere.

## Conventions shared by all area files

- Shortcuts are rebindable actions. Defaults live in `lib/editor/shortcutRegistry.ts` (`SHORTCUT_DEFINITIONS`), user overrides in `EditorSettings.shortcuts`. Name the action id (for example `closeTab`) and its default binding.
- Locale text: use the English strings from `i18n/locales/en.ts` for visible labels (10 locales exist: az, en, es, it, ja, ko, pt-BR, tr, zh-CN, zh-TW).
- Desktop persistence goes through Tauri commands; browser `localStorage` keys are often legacy copies migrated once. `persisted-keys.md` says which.
