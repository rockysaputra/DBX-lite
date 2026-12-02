//! `diagram::storage` (plan P4.5 Task 1): the row keys, `effectiveSchemaKey`, the position sanitiser
//! replayed from `tests/fixtures/diagram-parity.json`, and loads and saves over a temp `Storage` and a
//! `SettingsStore` global. Written, not run (runs at Build 4).

use std::collections::BTreeMap;
use std::future::Future;

use dbx_core::storage::Storage;
use dbx_gpui::app_paths::AppPaths;
use dbx_gpui::diagram::model::{Cardinality, DiagramLayer, DiagramPosition, DiagramTable, LayerLayoutMode};
use dbx_gpui::diagram::storage::{
    effective_schema_key, has_usable_persisted_positions, load_custom_relationships, load_layers, load_match_ids,
    load_positions, rewrite_layer_table_names_for_multi_schema, sanitize_positions, save_layers, save_positions,
    storage_key, DiagramScope, MatchKind,
};
use dbx_gpui::services;
use dbx_gpui::settings::SettingsStore;
use gpui_kit::{Task, TestAppContext};
use serde_json::{json, Value};
use tempfile::TempDir;

const FIXTURE: &str = include_str!("fixtures/diagram-parity.json");

fn fixture() -> Value {
    serde_json::from_str(FIXTURE).expect("fixture is JSON")
}

fn scope(connection: &str, database: &str, schema_key: &str) -> DiagramScope {
    DiagramScope { connection_id: connection.into(), database: database.into(), schema_key: schema_key.into() }
}

fn strings(value: &Value) -> Vec<String> {
    value.as_array().expect("array").iter().map(|v| v.as_str().expect("string").to_string()).collect()
}

#[test]
fn storage_key_matches_vue() {
    let scope = scope("c1", "db", "public");
    assert_eq!(storage_key("positions", &scope), "dbx:diagram:positions:v1:c1:db:public");
    assert_eq!(storage_key("match-confirms", &scope), "dbx:diagram:match-confirms:v1:c1:db:public");
    // No encoding: the key is the Vue string as is.
    assert_eq!(storage_key("layers", &self::scope("a:b", "d b", "x,y")), "dbx:diagram:layers:v1:a:b:d b:x,y");
    assert_eq!(storage_key("positions", &scope), fixture()["storage"]["keyExample"].as_str().unwrap());
}

#[test]
fn effective_schema_key_cases() {
    let fixture = fixture();
    let cases = fixture["storage"]["effectiveSchemaKey"].as_array().unwrap();
    assert!(cases.len() >= 10);
    for case in cases {
        let input = &case["input"];
        let got = effective_schema_key(
            input["schemaAware"].as_bool().unwrap(),
            input["database"].as_str().unwrap(),
            input["schema"].as_str().unwrap(),
            &strings(&input["selected"]),
            &strings(&input["allSchemas"]),
        );
        assert_eq!(got, case["result"].as_str().unwrap(), "{input}");
    }
    let names = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    // Single database: the database name; all schemas: `__all__`; two schemas: sorted and joined; none: the schema.
    assert_eq!(effective_schema_key(false, "db", "public", &names(&["a"]), &names(&["a"])), "db");
    assert_eq!(effective_schema_key(true, "db", "public", &names(&["a", "b"]), &names(&["a", "b"])), "__all__");
    assert_eq!(effective_schema_key(true, "db", "public", &names(&["b", "a"]), &names(&["a", "b", "c"])), "a,b");
    assert_eq!(effective_schema_key(true, "db", "public", &[], &names(&["a"])), "public");
}

#[test]
fn positions_sanitised_like_vue() {
    let fixture = fixture();
    let cases = fixture["storage"]["positions"].as_array().unwrap();
    assert!(cases.len() >= 15);
    for case in cases {
        let name = case["name"].as_str().unwrap();
        // `parseJson`: text that is not JSON is the `{}` fallback.
        let parsed = serde_json::from_str::<Value>(case["raw"].as_str().unwrap()).unwrap_or(json!({}));
        let got: BTreeMap<String, (f64, f64)> =
            sanitize_positions(&parsed).into_iter().map(|(k, p)| (k, (p.x, p.y))).collect();
        let want: BTreeMap<String, (f64, f64)> = case["result"]
            .as_object()
            .unwrap()
            .iter()
            .map(|(k, v)| (k.clone(), (v["x"].as_f64().unwrap(), v["y"].as_f64().unwrap())))
            .collect();
        assert_eq!(got, want, "{name}");
    }

    for case in fixture["storage"]["hasUsablePositions"].as_array().unwrap() {
        let saved = sanitize_positions(&case["saved"]);
        let names = strings(&case["names"]);
        assert_eq!(has_usable_persisted_positions(&saved, &names), case["result"].as_bool().unwrap());
    }
}

#[test]
fn multi_schema_layer_names_rewritten() {
    let table = |name: &str, schema: Option<&str>| DiagramTable {
        name: name.into(),
        schema: schema.map(str::to_string),
        columns: vec![],
        foreign_keys: vec![],
        indexes: vec![],
    };
    let tables = vec![
        table("users", Some("a")),
        table("orders", Some("a")),
        table("orders", Some("b")),
        table("loose", None),
        table("empty", Some("")),
    ];
    let layer = |names: &[&str]| DiagramLayer {
        id: "l".into(),
        name: "L".into(),
        color: "#3b82f6".into(),
        table_names: names.iter().map(|s| s.to_string()).collect(),
        collapsed: false,
        visible: true,
        layout_mode: LayerLayoutMode::Auto,
        position: None,
        width: None,
        height: None,
    };
    let mut layers = vec![layer(&["users", "orders", "a.orders", "loose", "empty", "ghost"])];
    rewrite_layer_table_names_for_multi_schema(&mut layers, &tables);
    // `users` is unique and has a schema; `orders` is ambiguous; a qualified, schemaless, empty-schema or unknown name stays.
    assert_eq!(layers[0].table_names, ["a.users", "orders", "a.orders", "loose", "empty", "ghost"]);
}

// ---- over a temp Storage and a SettingsStore global --------------------------------------------

struct Rig {
    storage: Storage,
    _dir: TempDir,
}

fn block<T>(future: impl Future<Output = T>) -> T {
    services::runtime().expect("runtime").block_on(future)
}

fn run<T: 'static>(cx: &mut TestAppContext, task: Task<T>) -> T {
    cx.foreground_executor().block_test(task)
}

fn rig(cx: &mut TestAppContext) -> Rig {
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().expect("temp dir");
    let services = services::open(AppPaths::at(dir.path().join("data"))).expect("services");
    let storage = services.storage.clone();
    let settings = SettingsStore::open(services.storage.clone(), services::runtime().unwrap()).expect("settings");
    cx.update(|cx| {
        cx.set_global(services);
        cx.set_global(settings);
    });
    Rig { storage, _dir: dir }
}

impl Rig {
    /// A row as the importer writes it: `ui:` plus the Vue key, the parsed JSON as bytes.
    fn seed(&self, key: &str, value: &Value) {
        block(self.storage.save_state(&format!("ui:{key}"), value.to_string().as_bytes(), "application/json"))
            .expect("seed row");
    }

    fn row(&self, key: &str) -> Option<Vec<u8>> {
        block(self.storage.load_state(&format!("ui:{key}"))).expect("read row").map(|(bytes, _)| bytes)
    }

    fn flush(&self, cx: &mut TestAppContext) {
        cx.update(|cx| cx.global::<SettingsStore>().flush()).expect("flush settings");
    }
}

#[gpui_kit::test]
fn load_reads_imported_rows(cx: &mut TestAppContext) {
    let rig = rig(cx);
    let scope = scope("c1", "db", "public");
    rig.seed(
        &storage_key("positions", &scope),
        &json!({"users": {"x": 10, "y": 20.5}, "": {"x": 1, "y": 1}, "bad": {"x": null, "y": 1}, "arr": [1, 2]}),
    );
    // A Vue layer written before `layoutMode` existed, one with `null`, one with it and a position.
    rig.seed(
        &storage_key("layers", &scope),
        &json!([
            {"id": "l1", "name": "Core", "color": "#3b82f6", "tableNames": ["users"], "collapsed": false, "visible": true},
            {"id": "l2", "name": "Extra", "color": "#10b981", "tableNames": [], "collapsed": true, "visible": false, "layoutMode": null},
            {"id": "l3", "name": "Free", "color": "#f59e0b", "tableNames": ["a"], "collapsed": false, "visible": true,
             "layoutMode": "free", "position": {"x": 5, "y": 6}, "width": 300, "height": 200.5}
        ]),
    );
    rig.seed(
        &storage_key("relationships", &scope),
        &json!([
            {"id": "r1", "name": "n", "sourceTable": "a", "sourceColumn": "x", "targetTable": "b", "targetColumn": "y",
             "sourceCardinality": "N", "targetCardinality": "1"},
            {"id": "r2", "name": "n", "sourceTable": "a", "sourceColumn": "x", "targetTable": "b", "targetColumn": "y",
             "sourceCardinality": "many", "targetCardinality": "1"},
            {"id": 3, "name": "n"},
            "junk"
        ]),
    );
    rig.seed(&storage_key("match-confirms", &scope), &json!(["m1", "m2"]));
    rig.seed(&storage_key("match-ignores", &scope), &json!({"not": "an array"}));

    let positions = cx.update(|cx| load_positions(&scope, cx));
    assert_eq!(run(cx, positions), BTreeMap::from([("users".to_string(), DiagramPosition { x: 10.0, y: 20.5 })]));

    let layers = cx.update(|cx| load_layers(&scope, cx));
    let layers = run(cx, layers);
    assert_eq!(layers.len(), 3);
    assert_eq!(layers[0].layout_mode, LayerLayoutMode::Auto, "missing layoutMode loads as auto");
    assert_eq!(layers[1].layout_mode, LayerLayoutMode::Auto, "null layoutMode loads as auto");
    assert!(layers[0].visible && !layers[1].visible && layers[1].collapsed);
    assert_eq!(layers[2].layout_mode, LayerLayoutMode::Free);
    assert_eq!(layers[2].position, Some(DiagramPosition { x: 5.0, y: 6.0 }));
    assert_eq!((layers[2].width, layers[2].height), (Some(300.0), Some(200.5)));

    let custom = cx.update(|cx| load_custom_relationships(&scope, cx));
    let custom = run(cx, custom);
    assert_eq!(custom.len(), 1, "entries failing isStoredRelationship are dropped");
    assert_eq!(
        (custom[0].id.as_str(), custom[0].source_cardinality, custom[0].target_cardinality),
        ("r1", Cardinality::Many, Cardinality::One)
    );

    let confirms = cx.update(|cx| load_match_ids(MatchKind::Confirms, &scope, cx));
    assert_eq!(run(cx, confirms), ["m1", "m2"]);
    let ignores = cx.update(|cx| load_match_ids(MatchKind::Ignores, &scope, cx));
    assert!(run(cx, ignores).is_empty(), "a non-array is []");

    // A scope with no rows, and a row that does not parse as layers.
    let other = self::scope("c1", "db", "other");
    let missing = cx.update(|cx| load_layers(&other, cx));
    assert!(run(cx, missing).is_empty());
    rig.seed(&storage_key("layers", &other), &json!({"id": "not a list"}));
    let broken = cx.update(|cx| load_layers(&other, cx));
    assert!(run(cx, broken).is_empty());
}

#[gpui_kit::test]
fn save_only_touches_positions_and_layers(cx: &mut TestAppContext) {
    let rig = rig(cx);
    let scope = scope("c1", "db", "public");
    let others: Vec<(String, Value)> =
        ["draft-tables", "live-patches", "relationships", "match-confirms", "match-ignores", "match-rules"]
            .into_iter()
            .map(|kind| (storage_key(kind, &scope), json!([{"kind": kind, "keep": true}])))
            .chain([("dbx:diagram:match-enabled".to_string(), json!(false))])
            .collect();
    for (key, value) in &others {
        rig.seed(key, value);
    }
    let before: Vec<Option<Vec<u8>>> = others.iter().map(|(key, _)| rig.row(key)).collect();
    assert!(before.iter().all(Option::is_some));

    let positions = BTreeMap::from([
        ("users".to_string(), DiagramPosition { x: 40.0, y: 40.0 }),
        ("orders".to_string(), DiagramPosition { x: 356.0, y: 40.5 }),
        ("".to_string(), DiagramPosition { x: 1.0, y: 1.0 }),
        ("nan".to_string(), DiagramPosition { x: f64::NAN, y: 1.0 }),
    ]);
    let layer = DiagramLayer {
        id: "l1".into(),
        name: "Core".into(),
        color: "#3b82f6".into(),
        table_names: vec!["users".into()],
        collapsed: false,
        visible: true,
        layout_mode: LayerLayoutMode::Free,
        position: None,
        width: Some(300.0),
        height: None,
    };
    cx.update(|cx| {
        save_positions(&scope, &positions, cx);
        save_layers(&scope, std::slice::from_ref(&layer), cx);
    });
    rig.flush(cx);

    // The two rows hold the sanitised positions and the layers, in Vue's shape.
    let saved: Value =
        serde_json::from_slice(&rig.row(&storage_key("positions", &scope)).expect("positions row")).unwrap();
    assert_eq!(saved, json!({"users": {"x": 40.0, "y": 40.0}, "orders": {"x": 356.0, "y": 40.5}}));
    let saved: Value = serde_json::from_slice(&rig.row(&storage_key("layers", &scope)).expect("layers row")).unwrap();
    assert_eq!(
        saved,
        json!([{"id": "l1", "name": "Core", "color": "#3b82f6", "tableNames": ["users"], "collapsed": false, "visible": true,
                "layoutMode": "free", "width": 300.0}])
    );

    // Everything else is byte for byte what the importer wrote.
    let after: Vec<Option<Vec<u8>>> = others.iter().map(|(key, _)| rig.row(key)).collect();
    assert_eq!(after, before);

    // And the saved rows read back.
    let loaded = cx.update(|cx| load_layers(&scope, cx));
    assert_eq!(run(cx, loaded), vec![layer]);
}

#[gpui_kit::test]
fn empty_connection_or_database_is_noop(cx: &mut TestAppContext) {
    let rig = rig(cx);
    let positions = BTreeMap::from([("users".to_string(), DiagramPosition { x: 1.0, y: 2.0 })]);
    let layer = DiagramLayer {
        id: "l1".into(),
        name: "Core".into(),
        color: "#3b82f6".into(),
        table_names: vec![],
        collapsed: false,
        visible: true,
        layout_mode: LayerLayoutMode::Auto,
        position: None,
        width: None,
        height: None,
    };
    for scope in [scope("", "db", "public"), scope("c1", "", "public")] {
        // A row seeded under the empty-slot key must not be read either.
        rig.seed(&storage_key("positions", &scope), &json!({"users": {"x": 9, "y": 9}}));
        rig.seed(&storage_key("layers", &scope), &json!([{"id": "x", "name": "x", "color": "#000000"}]));
        let before = (rig.row(&storage_key("positions", &scope)), rig.row(&storage_key("layers", &scope)));
        cx.update(|cx| {
            save_positions(&scope, &positions, cx);
            save_layers(&scope, std::slice::from_ref(&layer), cx);
        });
        rig.flush(cx);
        let after = (rig.row(&storage_key("positions", &scope)), rig.row(&storage_key("layers", &scope)));
        assert_eq!(before, after, "no write for {scope:?}");

        let loaded = cx.update(|cx| load_positions(&scope, cx));
        assert!(run(cx, loaded).is_empty());
        let loaded = cx.update(|cx| load_layers(&scope, cx));
        assert!(run(cx, loaded).is_empty());
        let loaded = cx.update(|cx| load_custom_relationships(&scope, cx));
        assert!(run(cx, loaded).is_empty());
        let loaded = cx.update(|cx| load_match_ids(MatchKind::Confirms, &scope, cx));
        assert!(run(cx, loaded).is_empty());
    }
}

/// Review A5: one malformed layer entry no longer drops every layer (Vue's `loadPersistedLayers` is a bare
/// `JSON.parse`), so the next persist cannot overwrite the good ones with `[]`.
#[test]
fn load_keeps_good_layers_when_one_is_malformed() {
    use dbx_gpui::diagram::storage::parse_layers;
    let good = |id: &str| json!({"id": id, "name": id, "color": "#111", "tableNames": ["a"], "collapsed": false});
    let raw = json!([
        good("one"),
        {"id": "bad", "name": "n", "color": "#000", "position": {"x": null, "y": 1}, "collapsed": null,
         "tableNames": null, "layoutMode": "weird", "width": null},
        "junk",
        {"name": "no id"},
        good("two"),
    ]);
    let layers = parse_layers(&raw);
    let ids: Vec<&str> = layers.iter().map(|layer| layer.id.as_str()).collect();
    assert_eq!(ids, ["one", "bad", "two"], "entries without an id or that are not objects are dropped alone");
    let bad = &layers[1];
    assert_eq!(bad.position, None, "a null coordinate reads as no position");
    assert!(!bad.collapsed && bad.visible && bad.table_names.is_empty());
    assert_eq!(bad.layout_mode, LayerLayoutMode::Auto);
    assert_eq!(bad.width, None);
    assert!(parse_layers(&json!({"id": "not a list"})).is_empty());
    assert!(parse_layers(&json!(null)).is_empty());
}
