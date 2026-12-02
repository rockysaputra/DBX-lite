//! The MongoDB rows of the sidebar tree: the databases under a connection and the collections under a
//! database. Mirrors `loadMongoDatabases` (connectionStore.ts:4905-4942), `loadMongoCollections`
//! (:5132-5175, without the GridFS row: owner cut) and `mongoCollectionMutation.ts:64-86`.

use std::collections::HashSet;

use dbx_app::documents::CollectionInfo;
use dbx_core::models::connection::ConnectionConfig;
use serde_json::{json, Value};

use crate::sidebar::children::with_connection_utility_nodes;
use crate::sidebar::node::{NodeType, TreeNode};
use crate::sidebar::ordering::sidebar_collator_cmp;
use crate::sidebar::visible::filter_database_names;

/// `MongoCollectionKind` (`mongoCollectionMutation.ts`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CollectionKind {
    Collection,
    View,
    TimeSeries,
}

impl CollectionKind {
    /// `toMongoCollectionKind` (`MCM:74-79`): lower-cased; `view` and `timeseries`, else a collection.
    pub fn parse(kind: Option<&str>) -> Self {
        let normalized = kind.filter(|kind| !kind.is_empty()).unwrap_or("collection").to_lowercase();
        match normalized.as_str() {
            "view" => CollectionKind::View,
            "timeseries" => CollectionKind::TimeSeries,
            _ => CollectionKind::Collection,
        }
    }

    /// The `node.meta.collectionKind` text.
    pub fn meta_value(self) -> &'static str {
        match self {
            CollectionKind::Collection => "collection",
            CollectionKind::View => "view",
            CollectionKind::TimeSeries => "timeseries",
        }
    }

    /// `mongoCollectionTableTypeFromNode` (`MCM:64-67`).
    pub fn table_type(self) -> &'static str {
        match self {
            CollectionKind::Collection => "TABLE",
            CollectionKind::View => "VIEW",
            CollectionKind::TimeSeries => "TIMESERIES",
        }
    }

    /// Only a view has no indexes (the Indexes group is not built for it).
    pub fn supports_indexes(self) -> bool {
        self != CollectionKind::View
    }
}

/// `mongoCollectionKindFromNode`: `meta.collectionKind`, a plain collection when it is missing.
pub fn collection_kind_of(node: &TreeNode) -> CollectionKind {
    let kind = node.meta.as_ref().and_then(|meta| meta.get("collectionKind")).and_then(Value::as_str);
    CollectionKind::parse(kind)
}

/// `visibleMongoCollections` (`MCM:82-86`): drops GridFS buckets and their `<bucket>.files` /
/// `<bucket>.chunks` collections.
pub fn visible_mongo_collections(infos: Vec<CollectionInfo>) -> Vec<CollectionInfo> {
    let hidden: HashSet<String> = infos
        .iter()
        .filter(|info| info.kind.as_deref() == Some("bucket"))
        .filter_map(|info| info.bucket_name.as_deref().filter(|name| !name.is_empty()))
        .flat_map(|bucket| [format!("{bucket}.files"), format!("{bucket}.chunks")])
        .collect();
    infos.into_iter().filter(|info| info.kind.as_deref() != Some("bucket") && !hidden.contains(&info.name)).collect()
}

/// The rows under a Mongo connection (`loadMongoDatabases`): the visible databases in sidebar order,
/// then the utility rows (the saved-SQL root is dropped; a Mongo connection has no user-admin row).
pub fn mongo_database_nodes(connection_id: &str, config: &ConnectionConfig, names: Vec<String>) -> Vec<TreeNode> {
    let mut visible = filter_database_names(names, config);
    visible.sort_by(|a, b| sidebar_collator_cmp(a, b));
    let nodes = visible
        .into_iter()
        .map(|db| {
            let mut node =
                TreeNode::new(format!("{connection_id}:{db}"), db.clone(), NodeType::Other("mongo-db".into()));
            node.connection_id = Some(connection_id.to_string());
            node.database = Some(db);
            node.is_expanded = Some(false);
            node.children = Some(Vec::new());
            node
        })
        .collect();
    with_connection_utility_nodes(connection_id, config, nodes)
}

/// The rows under a `mongo-db` row (`loadMongoCollections`). R10: a collection row is a leaf
/// (`children: None`) until P5.8 T2 gives it the Columns and Indexes groups. No GridFS row.
pub fn mongo_collection_nodes(connection_id: &str, database: &str, infos: Vec<CollectionInfo>) -> Vec<TreeNode> {
    let mut infos = visible_mongo_collections(infos);
    infos.sort_by(|a, b| sidebar_collator_cmp(&a.name, &b.name));
    infos
        .into_iter()
        .map(|info| {
            let mut node = TreeNode::new(
                format!("{connection_id}:{database}:{}", info.name),
                info.name.clone(),
                NodeType::Other("mongo-collection".into()),
            );
            node.connection_id = Some(connection_id.to_string());
            node.database = Some(database.to_string());
            node.meta = Some(json!({ "collectionKind": CollectionKind::parse(info.kind.as_deref()).meta_value() }));
            node.is_expanded = Some(false);
            node.children = None;
            node
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(extra: Value) -> ConnectionConfig {
        let mut base = json!({
            "id": "c1", "name": "M", "db_type": "mongodb", "host": "127.0.0.1", "port": 27017,
            "username": "", "password": "",
        });
        base.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        serde_json::from_value(base).expect("config")
    }

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|name| name.to_string()).collect()
    }

    fn info(name: &str, kind: Option<&str>, bucket: Option<&str>) -> CollectionInfo {
        CollectionInfo {
            name: name.into(),
            kind: kind.map(str::to_string),
            bucket_name: bucket.map(str::to_string),
            ..Default::default()
        }
    }

    fn labels(nodes: &[TreeNode]) -> Vec<&str> {
        nodes.iter().map(|node| node.label.as_str()).collect()
    }

    #[test]
    fn database_nodes_are_filtered_sorted_and_typed() {
        let nodes = mongo_database_nodes("c1", &config(json!({})), names(&["zeta", "admin", "Alpha", "beta", "local"]));
        assert_eq!(labels(&nodes), ["Alpha", "beta", "zeta"]);
        assert!(nodes.iter().all(|node| node.node_type == NodeType::Other("mongo-db".into())));
    }

    #[test]
    fn system_databases_are_hidden() {
        let nodes = mongo_database_nodes("c1", &config(json!({})), names(&["admin", "config", "local", "app"]));
        assert_eq!(labels(&nodes), ["app"]);
    }

    #[test]
    fn visible_databases_filter_overrides_the_system_list() {
        let config = config(json!({ "visible_databases": ["admin", "app"] }));
        let nodes = mongo_database_nodes("c1", &config, names(&["admin", "app", "other", "local"]));
        assert_eq!(labels(&nodes), ["admin", "app"]);
    }

    #[test]
    fn database_row_ids_and_flags() {
        let nodes = mongo_database_nodes("c1", &config(json!({})), names(&["app"]));
        let node = &nodes[0];
        assert_eq!(node.id, "c1:app");
        assert_eq!(node.connection_id.as_deref(), Some("c1"));
        assert_eq!(node.database.as_deref(), Some("app"));
        assert_eq!(node.is_expanded, Some(false));
        assert_eq!(node.children, Some(Vec::new()));
    }

    #[test]
    fn connection_children_drop_saved_sql_root_and_add_no_user_admin() {
        let nodes = mongo_database_nodes("c1", &config(json!({})), names(&["app"]));
        assert_eq!(nodes.len(), 1);
        assert!(nodes.iter().all(|node| node.node_type != NodeType::UserAdmin));
        assert!(nodes.iter().all(|node| node.node_type.as_str() != "saved-sql-root"));
    }

    #[test]
    fn collection_kinds_from_core() {
        assert_eq!(CollectionKind::parse(Some("collection")), CollectionKind::Collection);
        assert_eq!(CollectionKind::parse(Some("view")), CollectionKind::View);
        assert_eq!(CollectionKind::parse(Some("timeseries")), CollectionKind::TimeSeries);
        assert_eq!(CollectionKind::parse(Some("VIEW")), CollectionKind::View);
        assert_eq!(CollectionKind::parse(Some("TimeSeries")), CollectionKind::TimeSeries);
        assert_eq!(CollectionKind::parse(Some("something")), CollectionKind::Collection);
        assert_eq!(CollectionKind::parse(Some("")), CollectionKind::Collection);
        assert_eq!(CollectionKind::parse(None), CollectionKind::Collection);
        assert!(!CollectionKind::View.supports_indexes());
        assert!(CollectionKind::TimeSeries.supports_indexes() && CollectionKind::Collection.supports_indexes());
    }

    #[test]
    fn table_type_per_kind() {
        let node = |meta: Option<Value>| {
            let mut node = TreeNode::new("c1:app:x", "x", NodeType::Other("mongo-collection".into()));
            node.meta = meta;
            node
        };
        assert_eq!(collection_kind_of(&node(None)).table_type(), "TABLE");
        assert_eq!(collection_kind_of(&node(Some(json!({ "collectionKind": "view" })))).table_type(), "VIEW");
        assert_eq!(
            collection_kind_of(&node(Some(json!({ "collectionKind": "timeseries" })))).table_type(),
            "TIMESERIES"
        );
        assert_eq!(collection_kind_of(&node(Some(json!({})))).meta_value(), "collection");
    }

    #[test]
    fn bucket_infos_and_their_files_chunks_are_hidden() {
        let infos = vec![
            info("fs", Some("bucket"), Some("fs")),
            info("fs.files", None, None),
            info("fs.chunks", None, None),
            info("people", Some("collection"), None),
            info("fs.other", None, None),
            info("orphan", Some("bucket"), None),
        ];
        let visible = visible_mongo_collections(infos);
        let kept: Vec<&str> = visible.iter().map(|info| info.name.as_str()).collect();
        assert_eq!(kept, ["people", "fs.other"]);
    }

    #[test]
    fn collection_rows_carry_kind_meta_and_sort_like_vue() {
        let infos =
            vec![info("zoo", Some("view"), None), info("Alpha", None, None), info("beta", Some("timeseries"), None)];
        let nodes = mongo_collection_nodes("c1", "app", infos);
        assert_eq!(labels(&nodes), ["Alpha", "beta", "zoo"]);
        let kinds: Vec<&str> = nodes.iter().map(|node| collection_kind_of(node).meta_value()).collect();
        assert_eq!(kinds, ["collection", "timeseries", "view"]);
        assert_eq!(nodes[0].id, "c1:app:Alpha");
        assert_eq!(nodes[0].node_type, NodeType::Other("mongo-collection".into()));
        assert_eq!(nodes[0].connection_id.as_deref(), Some("c1"));
        assert_eq!(nodes[0].database.as_deref(), Some("app"));
        assert_eq!(nodes[0].meta, Some(json!({ "collectionKind": "collection" })));
        assert_eq!(nodes[0].is_expanded, Some(false));
    }

    /// Temporary (R10): P5.8 T2 replaces this with the Columns and Indexes groups.
    #[test]
    fn collection_rows_are_leaves_without_an_expander() {
        let nodes =
            mongo_collection_nodes("c1", "app", vec![info("people", None, None), info("v", Some("view"), None)]);
        assert!(nodes.iter().all(|node| node.children.is_none()));
        assert!(nodes.iter().all(|node| !crate::sidebar::view::can_show_expander(node)));
    }

    #[test]
    fn no_gridfs_row_is_added() {
        let nodes = mongo_collection_nodes("c1", "app", vec![info("people", None, None)]);
        assert_eq!(nodes.len(), 1);
        assert!(nodes.iter().all(|node| node.node_type.as_str() != "mongo-gridfs" && !node.id.ends_with("__gridfs")));
        assert!(mongo_collection_nodes("c1", "app", Vec::new()).is_empty());
    }
}
