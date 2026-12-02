//! Rust-owned UI settings: one `ui:<localStorage key>` row per setting in the
//! data dir's `dbx.db` (`state_store`), typed by the key registry that mirrors
//! every key the Vue frontend persists (`docs/gpui/inventory/persisted-keys.md`).

pub mod draft;
pub mod editor;
pub mod fields;
pub mod keys;
pub mod normalize;
pub mod registry;
pub mod reset;
pub mod store;

pub use keys::{Key, SettingValue, ThemeMode};
pub use registry::{
    known_suffixes, spec_for, BoolParse, Disposition, KeySpec, LegacyTarget, Normalized, OutOfRange, Rounding,
    SettingKind, REGISTRY,
};
pub use store::{SettingsStore, IMPORT_KEY, KEY_PREFIX, LEGACY_KEY_PREFIX, SCHEMA_KEY, SCHEMA_VERSION};

#[cfg(test)]
mod tests {
    use std::sync::OnceLock;

    use dbx_core::storage::Storage;
    use serde_json::{json, Value};
    use tokio::runtime::Runtime;

    use super::keys::*;
    use super::*;

    fn rt() -> &'static Runtime {
        static RT: OnceLock<Runtime> = OnceLock::new();
        RT.get_or_init(|| tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap())
    }

    fn storage(dir: &tempfile::TempDir) -> Storage {
        rt().block_on(Storage::open(&dir.path().join("dbx.db"))).unwrap()
    }

    fn put(storage: &Storage, key: &str, value: Value) {
        rt().block_on(storage.save_state(key, value.to_string().as_bytes(), "application/json")).unwrap();
    }

    fn row(storage: &Storage, key: &str) -> Option<(Value, String)> {
        rt().block_on(storage.load_state(key))
            .unwrap()
            .map(|(bytes, content_type)| (serde_json::from_slice(&bytes).unwrap(), content_type))
    }

    /// Backticked keys in the first column of every table row; `<x>` suffixes become prefixes.
    fn inventory_keys() -> Vec<String> {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/gpui/inventory/persisted-keys.md");
        let text = std::fs::read_to_string(path).unwrap();
        let mut keys = Vec::new();
        for line in text.lines().filter(|line| line.starts_with('|')) {
            let first_cell = line.split('|').nth(1).unwrap_or("");
            for (index, token) in first_cell.split('`').enumerate() {
                if index % 2 == 1 && !token.is_empty() {
                    keys.push(token.split('<').next().unwrap().to_string());
                }
            }
        }
        keys
    }

    #[test]
    fn registry_covers_every_inventory_key() {
        let keys = inventory_keys();
        assert!(keys.len() > 80, "inventory parse found only {} keys", keys.len());
        let missing: Vec<_> = keys.iter().filter(|key| spec_for(key).is_none()).collect();
        assert!(missing.is_empty(), "keys without a registry spec: {missing:?}");
    }

    #[test]
    fn spec_for_prefers_exact_then_longest_prefix() {
        assert_eq!(spec_for("dbx:diagram:match-enabled").unwrap().key, "dbx:diagram:match-enabled");
        assert_eq!(spec_for("dbx:diagram:layers:v1:c:db:s").unwrap().key, "dbx:diagram:");
        assert_eq!(spec_for("dbx-snippet-id-github").unwrap().key, "dbx-snippet-id-");
        assert!(spec_for("dbx-sidebar-width-x").is_none());
        assert!(spec_for("some-other-key").is_none());
    }

    #[test]
    fn key_constants_are_registered_settings() {
        for name in [
            SIDEBAR_OPEN.name,
            SIDEBAR_WIDTH.name,
            AI_PANEL_OPEN.name,
            SQL_LIBRARY_OPEN.name,
            SQL_FILE_PANEL_OPEN.name,
            TAB_BAR_WIDTH.name,
            TAB_BAR_COLLAPSED.name,
            RESULTS_PANE_SIZE.name,
            SHARED_RESULTS_PANE_SIZE.name,
            THEME.name,
            THEME_PALETTE.name,
            CORNER_STYLE.name,
            LOCALE.name,
        ] {
            let spec = spec_for(name).unwrap_or_else(|| panic!("{name} not registered"));
            assert!(!spec.prefix && matches!(spec.disposition, Disposition::Setting(_)), "{name} is not a Setting");
        }
    }

    #[test]
    fn defaults_match_vue() {
        let dir = tempfile::tempdir().unwrap();
        let store = SettingsStore::open(storage(&dir), rt()).unwrap();
        assert!(store.get(SIDEBAR_OPEN));
        assert_eq!(store.get(SIDEBAR_WIDTH), 260.0);
        assert_eq!(store.get(SHARED_RESULTS_PANE_SIZE), 32.0);
        assert_eq!(store.get(RESULTS_PANE_SIZE), 68.0);
        assert_eq!(store.get(TAB_BAR_WIDTH), 240.0);
        assert!(!store.get(AI_PANEL_OPEN));
        assert!(!store.get(TAB_BAR_COLLAPSED));
        assert_eq!(store.get(THEME), ThemeMode::Light);
        assert_eq!(store.get(THEME_PALETTE), "pearl");
        assert_eq!(store.get(CORNER_STYLE), "large");
        assert_eq!(store.get(LOCALE), None);
        assert!(!store.is_read_only());
    }

    #[test]
    fn set_persists_and_reopens() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = SettingsStore::open(storage(&dir), rt()).unwrap();
        store.set(SIDEBAR_WIDTH, 300.0);
        store.set(SIDEBAR_WIDTH, 320.0);
        store.set(THEME, ThemeMode::Dark);
        store.set(LOCALE, Some("ja".to_string()));
        store.flush().unwrap();
        drop(store);

        let storage = storage(&dir);
        let (value, content_type) = row(&storage, "ui:dbx-sidebar-width").unwrap();
        assert_eq!(value.as_f64(), Some(320.0));
        assert_eq!(content_type, "application/json");
        assert_eq!(row(&storage, SCHEMA_KEY).unwrap().0, json!(1));

        let store = SettingsStore::open(storage, rt()).unwrap();
        assert_eq!(store.get(SIDEBAR_WIDTH), 320.0);
        assert_eq!(store.get(THEME), ThemeMode::Dark);
        assert_eq!(store.get(LOCALE), Some("ja".to_string()));
    }

    #[test]
    fn out_of_range_number_is_clamped_on_read() {
        let dir = tempfile::tempdir().unwrap();
        let storage = storage(&dir);
        put(&storage, "ui:dbx-sidebar-width", json!(100.0));
        put(&storage, "ui:dbx-results-pane-size", json!(140));
        let store = SettingsStore::open(storage, rt()).unwrap();
        assert_eq!(store.get(SIDEBAR_WIDTH), 180.0);
        assert_eq!(store.get(RESULTS_PANE_SIZE), 100.0);
    }

    /// The `SettingKind` registered for an exact key.
    fn kind(name: &str) -> &'static SettingKind {
        match &spec_for(name).unwrap().disposition {
            Disposition::Setting(kind) => kind,
            other => panic!("{name} is {other:?}"),
        }
    }

    #[test]
    fn out_of_range_falls_back_to_default_where_vue_does() {
        // SqlEditorWorkspace.vue:141-142, KvKeyBrowser.vue:333-334, NacosAdminConsole.vue:300-301.
        let dir = tempfile::tempdir().unwrap();
        let storage = storage(&dir);
        put(&storage, "ui:dbx-shared-results-pane-size", json!(95));
        let store = SettingsStore::open(storage, rt()).unwrap();
        assert_eq!(store.get(SHARED_RESULTS_PANE_SIZE), 32.0);

        let shared = kind("dbx-shared-results-pane-size");
        assert_eq!(shared.parse_local_storage("95"), Normalized::Changed(json!(32.0)));
        assert_eq!(shared.parse_local_storage("5"), Normalized::Changed(json!(32.0)));
        assert_eq!(shared.parse_local_storage("40.5"), Normalized::Exact(json!(40.5)));
        let kv = kind("dbx-kv-browser-split-size");
        assert_eq!(kv.parse_local_storage("95"), Normalized::Changed(json!(38.0)));
        assert_eq!(kv.parse_local_storage("50"), Normalized::Exact(json!(50.0)));
        let nacos = kind("dbx-nacos-admin-split-size");
        assert_eq!(nacos.parse_local_storage("95"), Normalized::Changed(json!(42.0)));
        assert_eq!(nacos.parse_local_storage("80"), Normalized::Exact(json!(80.0)));
    }

    #[test]
    fn rounding_matches_each_vue_reader() {
        // redisAutoRefresh.ts:19 Math.floor.
        let redis = kind("dbx-redis-auto-refresh-interval-seconds-v2");
        assert_eq!(redis.parse_local_storage("2.6"), Normalized::Changed(json!(2.0)));
        assert_eq!(redis.normalize(&json!(2.6)), Normalized::Changed(json!(2.0)));
        assert_eq!(redis.parse_local_storage("0"), Normalized::Changed(json!(1.0)));
        // AiAssistant.vue:4238 and MqttPublishDialog.vue:132 parseInt.
        let ai = kind("dbx-ai-textarea-height");
        assert_eq!(ai.parse_local_storage("70.7"), Normalized::Changed(json!(70.0)));
        assert_eq!(ai.parse_local_storage("70px"), Normalized::Changed(json!(70.0)));
        assert_eq!(ai.parse_local_storage("70"), Normalized::Exact(json!(70.0)));
        assert_eq!(ai.parse_local_storage("10"), Normalized::Changed(json!(64.0)));
        assert!(matches!(ai.parse_local_storage("px"), Normalized::Invalid(_)));
        let mqtt = kind("dbx-mqtt-payload-height");
        assert_eq!(mqtt.parse_local_storage("70.7"), Normalized::Changed(json!(70.0)));
        assert_eq!(mqtt.normalize(&json!(70.7)), Normalized::Changed(json!(70.0)));
        // webdavAutoUploadConfig.ts Math.round.
        let webdav = kind("dbx-webdav-auto-upload-interval-minutes");
        assert_eq!(webdav.parse_local_storage("2.5"), Normalized::Changed(json!(3.0)));
        assert_eq!(webdav.parse_local_storage("5000"), Normalized::Changed(json!(1440.0)));
        // Panel widths keep fractions (`Number(x)`).
        assert_eq!(kind("dbx-sidebar-width").parse_local_storage("300.5"), Normalized::Exact(json!(300.5)));
    }

    #[test]
    fn zero_means_default_where_vue_uses_or_default() {
        // usePanelResize.ts:19-24 and ContentArea.vue:679: `Number(x) || default`.
        let dir = tempfile::tempdir().unwrap();
        let storage = storage(&dir);
        put(&storage, "ui:dbx-sidebar-width", json!(0));
        put(&storage, "ui:dbx-tab-bar-width", json!(0));
        put(&storage, "ui:dbx-results-pane-size", json!(0));
        let store = SettingsStore::open(storage, rt()).unwrap();
        assert_eq!(store.get(SIDEBAR_WIDTH), 260.0);
        assert_eq!(store.get(TAB_BAR_WIDTH), 240.0);
        assert_eq!(store.get(RESULTS_PANE_SIZE), 68.0);

        assert_eq!(kind("dbx-sidebar-width").parse_local_storage("0"), Normalized::Changed(json!(260.0)));
        assert_eq!(kind("dbx-sidebar-width").parse_local_storage(""), Normalized::Changed(json!(260.0)));
        assert_eq!(kind("dbx-ai-panel-width").parse_local_storage("0"), Normalized::Changed(json!(360.0)));
        assert_eq!(kind("dbx-history-width").parse_local_storage("0"), Normalized::Changed(json!(288.0)));
        assert_eq!(kind("dbx-results-pane-size").parse_local_storage("0"), Normalized::Changed(json!(68.0)));
        // A clamped key without `|| default` keeps 0 → min (webdav: Math.max(1, ...)).
        let webdav = kind("dbx-webdav-auto-upload-interval-minutes");
        assert_eq!(webdav.parse_local_storage("0"), Normalized::Changed(json!(1.0)));
    }

    #[test]
    fn bool_parsing_follows_each_vue_reader() {
        // TrueOnly, App.vue:334 `=== "true"`: "1" reads false.
        let ai_open = kind("dbx-ai-panel-open");
        assert_eq!(ai_open.parse_local_storage("true"), Normalized::Exact(json!(true)));
        assert_eq!(ai_open.parse_local_storage("false"), Normalized::Exact(json!(false)));
        assert_eq!(ai_open.parse_local_storage("1"), Normalized::Changed(json!(false)));
        assert_eq!(ai_open.parse_local_storage("yes"), Normalized::Changed(json!(false)));
        // NotFalse, App.vue:351 `!== "false"`: anything but "false" reads true.
        let sidebar_open = kind("dbx-sidebar-open");
        assert_eq!(sidebar_open.parse_local_storage("false"), Normalized::Exact(json!(false)));
        assert_eq!(sidebar_open.parse_local_storage("0"), Normalized::Changed(json!(true)));
        assert_eq!(kind("dbx-redis-json-word-wrap").parse_local_storage(""), Normalized::Changed(json!(true)));
        // OneOnly, debugLog.ts:56 `=== "1"`: "true" reads false.
        let debug = kind("dbx-debug-logging-enabled");
        assert_eq!(debug.parse_local_storage("1"), Normalized::Exact(json!(true)));
        assert_eq!(debug.parse_local_storage("0"), Normalized::Exact(json!(false)));
        assert_eq!(debug.parse_local_storage("true"), Normalized::Changed(json!(false)));
        assert_eq!(kind("dbx-sidebar-layout-monitor").parse_local_storage("true"), Normalized::Changed(json!(false)));

        // The same rules apply to string rows in the store.
        let dir = tempfile::tempdir().unwrap();
        let storage = storage(&dir);
        put(&storage, "ui:dbx-ai-panel-open", json!("1"));
        put(&storage, "ui:dbx-tab-bar-collapsed", json!("true"));
        put(&storage, "ui:dbx-sidebar-open", json!("no"));
        let store = SettingsStore::open(storage, rt()).unwrap();
        assert!(!store.get(AI_PANEL_OPEN));
        assert!(store.get(TAB_BAR_COLLAPSED));
        assert!(store.get(SIDEBAR_OPEN));

        // Each bool's default is what its reader yields for a missing key.
        for spec in REGISTRY {
            if let Disposition::Setting(SettingKind::Bool { default, parse }) = spec.disposition {
                assert_eq!(default, parse == BoolParse::NotFalse, "{}", spec.key);
            }
        }
    }

    #[test]
    fn known_non_setting_rows_load_after_restart() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = SettingsStore::open(storage(&dir), rt()).unwrap();
        let import = json!({ "sourcePath": "/x", "counts": { "imported": 3 } });
        store.set_raw(IMPORT_KEY, import.clone()).unwrap();
        store.set_raw("ui:legacy:dbx-open-tabs", json!("[{\"id\":\"t1\"}]")).unwrap();
        store.set_raw("ui:legacy:dbx-mcp-config-readonly", json!("true")).unwrap();
        store.set_raw("ui:legacy:dbx-snippet-id-gitee", json!("abc123")).unwrap();
        store.set_raw("ui:dbx-snippet-remember-token-github", json!(true)).unwrap();
        store.flush().unwrap();
        drop(store);

        let store = SettingsStore::open(storage(&dir), rt()).unwrap();
        assert_eq!(store.raw(IMPORT_KEY), Some(&import));
        assert_eq!(store.raw("ui:legacy:dbx-open-tabs"), Some(&json!("[{\"id\":\"t1\"}]")));
        assert_eq!(store.raw("ui:legacy:dbx-mcp-config-readonly"), Some(&json!("true")));
        assert_eq!(store.raw("ui:legacy:dbx-snippet-id-gitee"), Some(&json!("abc123")));
        assert_eq!(store.raw("ui:dbx-snippet-remember-token-github"), Some(&json!(true)));
    }

    #[test]
    fn corrupt_row_bytes_fall_back_to_default() {
        let dir = tempfile::tempdir().unwrap();
        let storage = storage(&dir);
        rt().block_on(storage.save_state("ui:dbx-sidebar-width", b"\xff{not json", "application/json")).unwrap();
        rt().block_on(storage.save_state("ui:dbx-theme", b"", "application/json")).unwrap();
        let store = SettingsStore::open(storage, rt()).unwrap();
        assert_eq!(store.get(SIDEBAR_WIDTH), 260.0);
        assert_eq!(store.get(THEME), ThemeMode::Light);
        assert_eq!(store.raw("dbx-sidebar-width"), None);
        assert!(!store.is_read_only());
    }

    #[test]
    fn unparseable_schema_makes_the_store_read_only() {
        let dir = tempfile::tempdir().unwrap();
        let storage = storage(&dir);
        rt().block_on(storage.save_state(SCHEMA_KEY, b"not-a-version", "application/json")).unwrap();
        let mut store = SettingsStore::open(storage.clone(), rt()).unwrap();
        assert!(store.is_read_only());
        store.set(SIDEBAR_WIDTH, 300.0);
        store.flush().unwrap();
        assert_eq!(rt().block_on(storage.load_state(SCHEMA_KEY)).unwrap().unwrap().0, b"not-a-version");
        assert!(row(&storage, "ui:dbx-sidebar-width").is_none());
    }

    #[test]
    fn invalid_and_legacy_values_fall_back() {
        let dir = tempfile::tempdir().unwrap();
        let storage = storage(&dir);
        put(&storage, "ui:dbx-theme", json!("soft-dark"));
        put(&storage, "ui:dbx-sidebar-width", json!("abc"));
        put(&storage, "ui:dbx-theme-palette", json!("neon"));
        put(&storage, "ui:dbx-locale", json!("xx"));
        put(&storage, "ui:dbx-sidebar-open", json!("false"));
        let store = SettingsStore::open(storage, rt()).unwrap();
        assert_eq!(store.get(THEME), ThemeMode::Dark);
        assert_eq!(store.get(SIDEBAR_WIDTH), 260.0);
        assert_eq!(store.get(THEME_PALETTE), "pearl");
        assert_eq!(store.get(LOCALE), None);
        assert!(!store.get(SIDEBAR_OPEN));
    }

    #[test]
    fn set_raw_validates_registered_settings_and_accepts_other_rows() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = SettingsStore::open(storage(&dir), rt()).unwrap();
        assert!(store.set_raw("ui:dbx-theme", json!("sepia")).is_err());
        store.set_raw("ui:dbx-theme", json!("dark")).unwrap();
        store.set_raw("dbx-sidebar-width", json!(5000)).unwrap();
        store.set_raw("ui:legacy:dbx-open-tabs", json!("[]")).unwrap();
        assert_eq!(store.get(THEME), ThemeMode::Dark);
        assert_eq!(store.get(SIDEBAR_WIDTH), 800.0);
        assert_eq!(store.raw("ui:legacy:dbx-open-tabs"), Some(&json!("[]")));
        assert_eq!(store.raw("dbx-theme"), Some(&json!("dark")));
        store.flush().unwrap();
        assert_eq!(row(&storage(&dir), "ui:legacy:dbx-open-tabs").unwrap().0, json!("[]"));
    }

    #[test]
    fn newer_schema_is_read_only_and_unknown_values_fall_back() {
        let dir = tempfile::tempdir().unwrap();
        let storage = storage(&dir);
        put(&storage, SCHEMA_KEY, json!(2));
        put(&storage, "ui:dbx-theme", json!("sepia"));
        put(&storage, "ui:dbx-sidebar-width", json!(410));
        let mut store = SettingsStore::open(storage.clone(), rt()).unwrap();
        assert!(store.is_read_only());
        assert_eq!(store.get(THEME), ThemeMode::Light);
        assert_eq!(store.get(SIDEBAR_WIDTH), 410.0);

        store.set(SIDEBAR_WIDTH, 300.0);
        assert!(store.set_raw("ui:dbx-theme", json!("dark")).is_err());
        store.flush().unwrap();

        assert_eq!(row(&storage, "ui:dbx-sidebar-width").unwrap().0, json!(410));
        assert_eq!(row(&storage, "ui:dbx-theme").unwrap().0, json!("sepia"));
        assert_eq!(row(&storage, SCHEMA_KEY).unwrap().0, json!(2));
    }

    #[test]
    fn local_storage_strings_parse_per_kind() {
        let width = match &spec_for("dbx-sidebar-width").unwrap().disposition {
            Disposition::Setting(kind) => kind,
            _ => unreachable!(),
        };
        assert_eq!(width.parse_local_storage("300"), Normalized::Exact(json!(300.0)));
        assert_eq!(width.parse_local_storage("-5"), Normalized::Changed(json!(180.0)));
        assert!(matches!(width.parse_local_storage("abc"), Normalized::Invalid(_)));
        let theme = match &spec_for("dbx-theme").unwrap().disposition {
            Disposition::Setting(kind) => kind,
            _ => unreachable!(),
        };
        assert_eq!(theme.parse_local_storage("soft-dark"), Normalized::Changed(json!("dark")));
        let debug = match &spec_for("dbx-debug-logging-enabled").unwrap().disposition {
            Disposition::Setting(kind) => kind,
            _ => unreachable!(),
        };
        assert_eq!(debug.parse_local_storage("1"), Normalized::Exact(json!(true)));
        let json_kind = match &spec_for("dbx-schema-diff-configs").unwrap().disposition {
            Disposition::Setting(kind) => kind,
            _ => unreachable!(),
        };
        assert!(matches!(json_kind.parse_local_storage("[{"), Normalized::Invalid(_)));
        assert_eq!(
            kind("dbx-webdav-auto-upload-interval-minutes").parse_local_storage("2.6"),
            Normalized::Changed(json!(3.0))
        );
        assert_eq!(
            kind("dbx-snippet-remember-token-github").parse_local_storage("true"),
            Normalized::Exact(json!(true))
        );
    }
}
