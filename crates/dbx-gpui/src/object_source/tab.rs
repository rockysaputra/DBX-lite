//! The `Source - name` query-tab mode, pure part (plan P3.5 Task 6).
//!
//! A query tab opened from an object's source carries `QueryTab.objectSource`
//! (`stores/queryStore.ts` "QS" `:165-173`, `setObjectSource`) in `extra["objectSource"]`, under Vue's
//! camelCase names, so a Tauri-written tab restores with it and Mod+S saves the object instead of a
//! SQL Library file (`App.vue` "APP" `:1919-1922`). The workspace side is
//! `workspace/object_source_tabs.rs`.

use dbx_core::db::ObjectSourceKind;
use dbx_core::models::connection::ConnectionConfig;
use serde::{Deserialize, Serialize};

use super::service::{SaveRequest, SourceOrigin};
use crate::query::executor::QueryTarget;
use crate::tabs::model::{TabId, TabMode, TabRecord};

/// `QueryTab.objectSource` (camelCase JSON in `extra["objectSource"]`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TabObjectSource {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema: Option<String>,
    pub name: String,
    pub object_type: ObjectSourceKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
}

/// The `extra` key of [`TabObjectSource`].
pub const OBJECT_SOURCE_KEY: &str = "objectSource";
/// `QueryTab.sourceView` (`openTabsPersistence.ts:192`): round-trip only; in Vue it only skips a grid
/// preload (`ContentArea.vue:276`).
pub const SOURCE_VIEW_KEY: &str = "sourceView";

/// The tab title of a source tab: `Source - {label}` (`RH:2538`, `APP:2572`).
pub fn source_tab_title(label: &str) -> String {
    format!("Source - {label}")
}

/// What opening a source in a query tab needs: the loaded editable source and where it came from.
/// `object_source` is `None` when the source is read-only (`source_is_editable` false): the tab is
/// then a plain query tab (`RH:2547`, `APP:2574-2583`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceTabRequest {
    pub target: QueryTarget,
    pub title: String,
    pub sql: String,
    pub object_source: Option<TabObjectSource>,
    pub origin: SourceOrigin,
}

/// JS `(value || "")`.
fn or_empty(value: Option<&str>) -> &str {
    value.unwrap_or("")
}

/// JS `a || b` over optional strings: the first non-empty one.
fn first_non_empty<'a>(values: &[Option<&'a str>]) -> Option<&'a str> {
    values.iter().flatten().copied().find(|value| !value.is_empty())
}

/// `openObjectSourceTab`'s lookup (`QS:2563-2574`): a query tab on the same connection, database,
/// schema and catalog (`None == ""`) whose `objectSource` has the same name and type, and the same
/// object schema and signature (`None == ""`). A request without an object source never matches.
pub fn find_object_source_tab(tabs: &[TabRecord], req: &SourceTabRequest) -> Option<TabId> {
    let wanted = req.object_source.as_ref()?;
    tabs.iter()
        .find(|tab| {
            tab.mode == TabMode::Query
                && tab.connection_id == req.target.connection_id
                && tab.database == req.target.database
                && or_empty(tab.schema.as_deref()) == or_empty(req.target.schema.as_deref())
                && or_empty(tab.catalog.as_deref()) == or_empty(req.target.catalog.as_deref())
                && tab.object_source().is_some_and(|source| {
                    source.name == wanted.name
                        && source.object_type == wanted.object_type
                        && or_empty(source.schema.as_deref()) == or_empty(wanted.schema.as_deref())
                        && or_empty(source.signature.as_deref()) == or_empty(wanted.signature.as_deref())
                })
        })
        .map(|tab| tab.id.clone())
}

/// `saveActiveObjectSource`'s request (`APP:1952-1974`): the builder schema is
/// `source.schema || tab.schema || tab.database`, the execution schema `source.schema || tab.schema`;
/// the source is the tab's SQL.
pub fn save_request_for_tab(tab: &TabRecord, src: &TabObjectSource, config: &ConnectionConfig) -> SaveRequest {
    let build_schema = first_non_empty(&[src.schema.as_deref(), tab.schema.as_deref(), Some(tab.database.as_str())])
        .unwrap_or("")
        .to_string();
    let exec_schema = first_non_empty(&[src.schema.as_deref(), tab.schema.as_deref()]).map(str::to_string);
    SaveRequest {
        config: config.clone(),
        database: tab.database.clone(),
        catalog: tab.catalog.clone(),
        build_schema,
        exec_schema,
        name: src.name.clone(),
        object_type: src.object_type.clone(),
        source: tab.sql.clone(),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn target(schema: Option<&str>, catalog: Option<&str>) -> QueryTarget {
        QueryTarget {
            connection_id: "c1".into(),
            database: "app".into(),
            schema: schema.map(str::to_string),
            catalog: catalog.map(str::to_string),
        }
    }

    fn source(schema: Option<&str>, kind: ObjectSourceKind, signature: Option<&str>) -> TabObjectSource {
        TabObjectSource {
            schema: schema.map(str::to_string),
            name: "v".into(),
            object_type: kind,
            signature: signature.map(str::to_string),
        }
    }

    fn tab(id: &str, mode: TabMode, target: &QueryTarget, source: Option<&TabObjectSource>) -> TabRecord {
        let mut tab = TabRecord::blank(id.into(), 0, &target.connection_id, &target.database, mode);
        tab.schema = target.schema.clone();
        tab.catalog = target.catalog.clone();
        if let Some(source) = source {
            tab.extra.insert(OBJECT_SOURCE_KEY.into(), serde_json::to_value(source).unwrap());
        }
        tab
    }

    fn request(target: QueryTarget, source: TabObjectSource) -> SourceTabRequest {
        SourceTabRequest {
            target,
            title: source_tab_title("v"),
            sql: "select 1".into(),
            object_source: Some(source),
            origin: SourceOrigin::Sidebar,
        }
    }

    fn config() -> ConnectionConfig {
        serde_json::from_value(json!({
            "id": "c1", "name": "c1", "db_type": "postgres", "host": "localhost", "port": 5432,
            "username": "u", "password": "",
        }))
        .unwrap()
    }

    /// Review Focus 4: `QS:2564-2574`.
    #[test]
    fn source_tab_dedupe_key_matches_vue() {
        let view = source(None, ObjectSourceKind::View, None);
        // Tab schema and object schema / signature `None` match `Some("")`.
        let open = tab("a", TabMode::Query, &target(None, None), Some(&view));
        let req = request(target(Some(""), Some("")), source(Some(""), ObjectSourceKind::View, Some("")));
        assert_eq!(find_object_source_tab(std::slice::from_ref(&open), &req), Some("a".to_string()));

        // Another signature, type or catalog does not match.
        let other_signature = request(target(None, None), source(None, ObjectSourceKind::View, Some("(int)")));
        assert_eq!(find_object_source_tab(std::slice::from_ref(&open), &other_signature), None);
        let other_type = request(target(None, None), source(None, ObjectSourceKind::MaterializedView, None));
        assert_eq!(find_object_source_tab(std::slice::from_ref(&open), &other_type), None);
        let other_catalog = request(target(None, Some("cat")), view.clone());
        assert_eq!(find_object_source_tab(std::slice::from_ref(&open), &other_catalog), None);
        let other_object_schema = request(target(None, None), source(Some("s"), ObjectSourceKind::View, None));
        assert_eq!(find_object_source_tab(std::slice::from_ref(&open), &other_object_schema), None);

        // A data tab never matches, nor does a query tab without an object source.
        let data = tab("d", TabMode::Data, &target(None, None), Some(&view));
        let plain = tab("p", TabMode::Query, &target(None, None), None);
        assert_eq!(find_object_source_tab(&[data, plain], &request(target(None, None), view.clone())), None);

        // A request without an object source never looks.
        let mut read_only = request(target(None, None), view);
        read_only.object_source = None;
        assert_eq!(find_object_source_tab(&[open], &read_only), None);
    }

    #[test]
    fn tab_object_source_round_trips_vue_json() {
        let text = r#"{"schema":"public","name":"v","objectType":"VIEW"}"#;
        let parsed: TabObjectSource = serde_json::from_str(text).unwrap();
        assert_eq!(parsed, source(Some("public"), ObjectSourceKind::View, None));
        assert_eq!(serde_json::to_string(&parsed).unwrap(), text);

        // Through a tab's `extra`, as the restore reads it.
        let mut record = TabRecord::blank("t".into(), 0, "c1", "app", TabMode::Query);
        record.extra.insert(OBJECT_SOURCE_KEY.into(), serde_json::from_str(text).unwrap());
        assert_eq!(record.object_source(), Some(parsed));

        // A signature round-trips; a package body keeps its Vue name.
        let text = r#"{"name":"p","objectType":"PACKAGE_BODY","signature":"(a int)"}"#;
        let parsed: TabObjectSource = serde_json::from_str(text).unwrap();
        assert_eq!(parsed.object_type, ObjectSourceKind::PackageBody);
        assert_eq!(serde_json::to_string(&parsed).unwrap(), text);
    }

    #[test]
    fn save_request_schema_fallbacks() {
        let config = config();
        let mut record = tab("t", TabMode::Query, &target(Some("tab_schema"), Some("cat")), None);
        record.sql = "create view v as select 1".into();

        // The object schema wins for both.
        let req = save_request_for_tab(&record, &source(Some("obj"), ObjectSourceKind::View, None), &config);
        assert_eq!(req.build_schema, "obj");
        assert_eq!(req.exec_schema.as_deref(), Some("obj"));
        assert_eq!(req.database, "app");
        assert_eq!(req.catalog.as_deref(), Some("cat"));
        assert_eq!(req.name, "v");
        assert_eq!(req.object_type, ObjectSourceKind::View);
        assert_eq!(req.source, "create view v as select 1");

        // Else the tab schema (an empty object schema counts as none).
        let req = save_request_for_tab(&record, &source(Some(""), ObjectSourceKind::View, None), &config);
        assert_eq!(req.build_schema, "tab_schema");
        assert_eq!(req.exec_schema.as_deref(), Some("tab_schema"));

        // Else the database for the builder, and no execution schema.
        record.schema = None;
        let req = save_request_for_tab(&record, &source(None, ObjectSourceKind::View, None), &config);
        assert_eq!(req.build_schema, "app");
        assert_eq!(req.exec_schema, None);
        record.schema = Some(String::new());
        let req = save_request_for_tab(&record, &source(None, ObjectSourceKind::View, None), &config);
        assert_eq!(req.build_schema, "app");
        assert_eq!(req.exec_schema, None);
    }

    #[test]
    fn title_is_source_dash_label() {
        assert_eq!(source_tab_title("orders_v"), "Source - orders_v");
        assert_eq!(source_tab_title(""), "Source - ");
    }
}
