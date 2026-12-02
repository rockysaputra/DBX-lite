//! The `mongo` tab record (P5.5 Task 3), pure: what `openMongoTreeData` stores (`RH:1515-1553`), how an
//! open tab is found again (`RH:1539`) and how a restored record names its collection.

use serde_json::json;

use super::sidebar::{collection_kind_of, CollectionKind};
use crate::sidebar::node::TreeNode;
use crate::tabs::model::{TabId, TabMode, TabRecord};

/// The tab mode of a collection browser (`createTab(.., "mongo")`).
pub const MONGO_TAB_MODE: &str = "mongo";

/// The collection a `mongo` tab shows.
#[derive(Clone, PartialEq, Eq)]
pub struct DocumentTarget {
    pub connection_id: String,
    pub database: String,
    pub collection: String,
    pub kind: CollectionKind,
}

/// The connection id and the kind only: never the database or collection name (Global Constraints).
impl std::fmt::Debug for DocumentTarget {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DocumentTarget").field("connection_id", &self.connection_id).field("kind", &self.kind).finish()
    }
}

impl DocumentTarget {
    /// A `mongo-collection` row: needs the connection and the database (`RH:1516`); the collection is the
    /// row's label.
    pub fn from_node(node: &TreeNode) -> Option<Self> {
        let connection_id = node.connection_id.clone().filter(|id| !id.is_empty())?;
        let database = node.database.clone().filter(|database| !database.is_empty())?;
        Some(Self { connection_id, database, collection: node.label.clone(), kind: collection_kind_of(node) })
    }

    /// `${node.database}.${node.label}` (`RH:1521`).
    pub fn title(&self) -> String {
        format!("{}.{}", self.database, self.collection)
    }
}

fn mongo_mode() -> TabMode {
    TabMode::Other(MONGO_TAB_MODE.into())
}

/// `createTab(.., title, "mongo")` + `updateSql(tab, label)` + `setTableMeta` (`RH:1544-1552`).
pub fn document_tab_record(id: TabId, now_ms: i64, target: &DocumentTarget) -> TabRecord {
    let mut record = TabRecord::blank(id, now_ms, &target.connection_id, &target.database, mongo_mode());
    record.title = target.title();
    record.sql = target.collection.clone();
    record.table_name = Some(target.collection.clone());
    record.extra.insert(
        "tableMeta".into(),
        json!({
            "database": target.database,
            "tableName": target.collection,
            "tableType": target.kind.table_type(),
            "columns": [],
            "primaryKeys": [],
        }),
    );
    record
}

/// `tabs.find(mode === "mongo" && connectionId && database && tableMeta?.tableName === label)`
/// (`RH:1539`). The title is not part of it: a renamed tab is still found.
pub fn find_document_tab(tabs: &[TabRecord], target: &DocumentTarget) -> Option<TabId> {
    tabs.iter()
        .find(|tab| {
            tab.mode == mongo_mode()
                && tab.connection_id == target.connection_id
                && tab.database == target.database
                && tab.table_name.as_deref() == Some(target.collection.as_str())
        })
        .map(|tab| tab.id.clone())
}

/// The target of a restored record: the collection is `sql` (`updateSql(tab, label)`), else the table name;
/// the kind comes from `tableMeta.tableType`.
pub fn target_of_record(record: &TabRecord) -> Option<DocumentTarget> {
    if record.mode != mongo_mode() || record.connection_id.is_empty() || record.database.is_empty() {
        return None;
    }
    let collection = Some(record.sql.as_str())
        .filter(|sql| !sql.is_empty())
        .or(record.table_name.as_deref().filter(|name| !name.is_empty()))?
        .to_string();
    let kind = match record.table_type() {
        Some("VIEW") => CollectionKind::View,
        Some("TIMESERIES") => CollectionKind::TimeSeries,
        _ => CollectionKind::Collection,
    };
    Some(DocumentTarget {
        connection_id: record.connection_id.clone(),
        database: record.database.clone(),
        collection,
        kind,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tabs::model::new_tab_id;

    fn target(database: &str, kind: CollectionKind) -> DocumentTarget {
        DocumentTarget { connection_id: "c1".into(), database: database.into(), collection: "users".into(), kind }
    }

    #[test]
    fn tab_title_is_database_dot_collection() {
        assert_eq!(target("app", CollectionKind::Collection).title(), "app.users");
    }

    #[test]
    fn tab_record_shape_matches_vue() {
        let record = document_tab_record(new_tab_id(), 5, &target("app", CollectionKind::Collection));
        assert_eq!(record.mode.as_str(), "mongo");
        assert_eq!(record.sql, "users");
        assert_eq!(record.title, "app.users");
        assert_eq!(
            record.extra["tableMeta"],
            json!({ "database": "app", "tableName": "users", "tableType": "TABLE", "columns": [], "primaryKeys": [] })
        );
    }

    #[test]
    fn view_collection_has_table_type_view() {
        let record = document_tab_record(new_tab_id(), 5, &target("app", CollectionKind::View));
        assert_eq!(record.extra["tableMeta"]["tableType"], "VIEW");
        assert_eq!(target_of_record(&record).unwrap().kind, CollectionKind::View);
    }

    #[test]
    fn record_round_trips_to_its_target() {
        let wanted = target("app", CollectionKind::TimeSeries);
        let record = document_tab_record(new_tab_id(), 5, &wanted);
        assert_eq!(target_of_record(&record), Some(wanted));
    }

    #[test]
    fn target_falls_back_to_the_table_name_and_needs_identity() {
        let mut record = document_tab_record(new_tab_id(), 5, &target("app", CollectionKind::Collection));
        record.sql.clear();
        assert_eq!(target_of_record(&record).unwrap().collection, "users");
        record.table_name = None;
        assert_eq!(target_of_record(&record), None);
    }

    #[test]
    fn dedupe_ignores_the_title_and_separates_databases() {
        let a = target("app", CollectionKind::Collection);
        let mut renamed = document_tab_record("t1".into(), 1, &a);
        renamed.title = "my tab".into();
        let tabs = vec![renamed];
        assert_eq!(find_document_tab(&tabs, &a), Some("t1".into()));
        assert_eq!(find_document_tab(&tabs, &target("other", CollectionKind::Collection)), None);
    }

    #[test]
    fn dedupe_ignores_other_modes() {
        let a = target("app", CollectionKind::Collection);
        let mut data = document_tab_record("t1".into(), 1, &a);
        data.mode = TabMode::Data;
        assert_eq!(find_document_tab(&[data], &a), None);
    }
}
