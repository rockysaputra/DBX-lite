//! The sidebar tree node (`TreeNodeType` and `TreeNode`, types/database.ts:905-1061).
//!
//! The serde shape is the Vue `TreeNode` JSON, so schema-cache rows written by Tauri (an imported
//! dbx.db) decode here, and rows GPUI writes stay readable by the same code. Fields this struct
//! does not name are kept verbatim in `extra`.

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value};

/// `TreeNodeType`. The variants are the types the native tree acts on. Every other Vue type
/// (`mongo-db`, `group-dolt-system-tables`, …) is `Other` and round-trips unchanged.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum NodeType {
    Connection,
    ConnectionGroup,
    Database,
    Schema,
    GroupTables,
    GroupViews,
    GroupMaterializedViews,
    GroupProcedures,
    GroupFunctions,
    GroupTriggers,
    GroupEvents,
    GroupSequences,
    GroupJobs,
    GroupSynonyms,
    GroupPackages,
    GroupTypes,
    GroupExtensions,
    GroupColumns,
    GroupIndexes,
    GroupFkeys,
    GroupConstraints,
    GroupPartitions,
    Table,
    View,
    MaterializedView,
    Column,
    Index,
    Fkey,
    Trigger,
    Constraint,
    Procedure,
    Function,
    Event,
    Sequence,
    Synonym,
    Package,
    PackageBody,
    Type,
    TypeBody,
    Extension,
    LoadMore,
    ObjectBrowser,
    LinkedServerRoot,
    LinkedServer,
    UserAdmin,
    Other(String),
}

/// (variant, Vue string) for every named variant.
const NAMED: &[(NodeType, &str)] = &[
    (NodeType::Connection, "connection"),
    (NodeType::ConnectionGroup, "connection-group"),
    (NodeType::Database, "database"),
    (NodeType::Schema, "schema"),
    (NodeType::GroupTables, "group-tables"),
    (NodeType::GroupViews, "group-views"),
    (NodeType::GroupMaterializedViews, "group-materialized-views"),
    (NodeType::GroupProcedures, "group-procedures"),
    (NodeType::GroupFunctions, "group-functions"),
    (NodeType::GroupTriggers, "group-triggers"),
    (NodeType::GroupEvents, "group-events"),
    (NodeType::GroupSequences, "group-sequences"),
    (NodeType::GroupJobs, "group-jobs"),
    (NodeType::GroupSynonyms, "group-synonyms"),
    (NodeType::GroupPackages, "group-packages"),
    (NodeType::GroupTypes, "group-types"),
    (NodeType::GroupExtensions, "group-extensions"),
    (NodeType::GroupColumns, "group-columns"),
    (NodeType::GroupIndexes, "group-indexes"),
    (NodeType::GroupFkeys, "group-fkeys"),
    (NodeType::GroupConstraints, "group-constraints"),
    (NodeType::GroupPartitions, "group-partitions"),
    (NodeType::Table, "table"),
    (NodeType::View, "view"),
    (NodeType::MaterializedView, "materialized_view"),
    (NodeType::Column, "column"),
    (NodeType::Index, "index"),
    (NodeType::Fkey, "fkey"),
    (NodeType::Trigger, "trigger"),
    (NodeType::Constraint, "constraint"),
    (NodeType::Procedure, "procedure"),
    (NodeType::Function, "function"),
    (NodeType::Event, "event"),
    (NodeType::Sequence, "sequence"),
    (NodeType::Synonym, "synonym"),
    (NodeType::Package, "package"),
    (NodeType::PackageBody, "package-body"),
    (NodeType::Type, "type"),
    (NodeType::TypeBody, "type-body"),
    (NodeType::Extension, "extension"),
    (NodeType::LoadMore, "load-more"),
    (NodeType::ObjectBrowser, "object-browser"),
    (NodeType::LinkedServerRoot, "linked-server-root"),
    (NodeType::LinkedServer, "linked-server"),
    (NodeType::UserAdmin, "user-admin"),
];

impl NodeType {
    /// The Vue string. A named variant never comes back as `Other`.
    pub fn parse(value: &str) -> NodeType {
        NAMED
            .iter()
            .find(|(_, name)| *name == value)
            .map(|(variant, _)| variant.clone())
            .unwrap_or_else(|| NodeType::Other(value.to_string()))
    }

    /// The Vue string (`"group-tables"`, `"materialized_view"`, …).
    pub fn as_str(&self) -> &str {
        match self {
            NodeType::Other(value) => value,
            named => NAMED.iter().find(|(variant, _)| variant == named).map(|(_, name)| *name).expect("named variant"),
        }
    }
}

impl Serialize for NodeType {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for NodeType {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        Ok(NodeType::parse(&value))
    }
}

/// `TreeNode`. A JSON `null` in a named field decodes as `None` and is not written back (Vue reads
/// `null` and absent alike); `extra` keeps every other field, nulls included.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TreeNode {
    pub id: String,
    pub label: String,
    #[serde(rename = "type")]
    pub node_type: NodeType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub children: Option<Vec<TreeNode>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_expanded: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinned: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connection_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub database: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catalog: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub linked_server: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub linked_catalog: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub linked_schema: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub table_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub object_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub table_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valid: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub object_count: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub search_aliases: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub meta: Option<Value>,
    /// Vue's transient `isLoading`: read so it does not land in `extra`, never written.
    #[serde(default, skip_serializing)]
    pub is_loading: Option<bool>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl TreeNode {
    pub fn new(id: impl Into<String>, label: impl Into<String>, node_type: NodeType) -> Self {
        TreeNode {
            id: id.into(),
            label: label.into(),
            node_type,
            children: None,
            is_expanded: None,
            pinned: None,
            connection_id: None,
            database: None,
            catalog: None,
            schema: None,
            linked_server: None,
            linked_catalog: None,
            linked_schema: None,
            table_name: None,
            object_name: None,
            table_type: None,
            comment: None,
            valid: None,
            object_count: None,
            search_aliases: None,
            meta: None,
            is_loading: None,
            extra: Map::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn named_types_parse_to_their_variant() {
        for (variant, name) in NAMED {
            assert_eq!(&NodeType::parse(name), variant);
            assert_eq!(variant.as_str(), *name);
        }
        assert_eq!(NodeType::parse("mongo-db"), NodeType::Other("mongo-db".into()));
        assert_eq!(NodeType::Other("mongo-db".into()).as_str(), "mongo-db");
    }

    #[test]
    fn unknown_fields_round_trip_and_is_loading_is_dropped() {
        let input = json!({
            "id": "c1:db", "label": "db", "type": "database", "connectionId": "c1", "database": "db",
            "isExpanded": false, "children": [], "isLoading": true, "xuguPackageBodyAvailable": true,
            "meta": { "comment": "x" }, "partitionParentName": null,
        });
        let node: TreeNode = serde_json::from_value(input.clone()).unwrap();
        assert_eq!(node.node_type, NodeType::Database);
        assert_eq!(node.is_loading, Some(true));
        let mut expected = input;
        expected.as_object_mut().unwrap().remove("isLoading");
        assert_eq!(serde_json::to_value(&node).unwrap(), expected);
    }

    #[test]
    fn node_serde_matches_vue_shape() {
        let input = json!({
            "id": "c1:db:__packages:p", "label": "p", "type": "package", "connectionId": "c1", "database": "db",
            "schema": "S", "objectName": "p", "valid": false, "isLoading": false, "xuguPackageBodyAvailable": true,
            "meta": { "owner": "S" }, "searchAliases": ["a"], "objectCount": 3,
            "children": [{ "id": "m", "label": "m", "type": "mongo-db", "isLoading": true, "hasMembers": true }],
        });
        let node: TreeNode = serde_json::from_value(input.clone()).unwrap();
        assert_eq!(node.node_type, NodeType::Package);
        assert_eq!(node.extra.get("xuguPackageBodyAvailable"), Some(&json!(true)));
        let child = &node.children.as_ref().unwrap()[0];
        assert_eq!(child.node_type, NodeType::Other("mongo-db".into()));
        let encoded = serde_json::to_value(&node).unwrap();
        assert_eq!(encoded["children"][0]["type"], json!("mongo-db"));
        assert!(encoded.get("isLoading").is_none());
        assert!(encoded["children"][0].get("isLoading").is_none());
        let mut expected = input;
        expected.as_object_mut().unwrap().remove("isLoading");
        expected["children"][0].as_object_mut().unwrap().remove("isLoading");
        assert_eq!(encoded, expected);
    }
}
