//! Replays the Vue sidebar helpers recorded by `scripts/gpui/sidebar-parity.mjs`
//! (`tests/fixtures/sidebar-parity.json`) against the Rust port in `dbx_gpui::sidebar`.
//!
//! P2.3 Task 1 replays the folder rules, the `TreeNode` shape of every recorded builder output,
//! the classification tables over those nodes and the copy helpers. Task 3 adds the full builder
//! equality (`buildDatabaseTreeNodes`, `buildTableTreeNodes`, `loadTableGroups`, … against
//! `sidebar/children.rs`) and `store_loads_match_vue`, which replays the real store's recorded
//! loads through the loader's composition functions; Tasks 2, 4, 6, 7 and 9 add their own sections.

use dbx_core::db::{ObjectInfo, TableInfo};
use dbx_core::models::connection::ConnectionConfig;
use dbx_gpui::sidebar::actions::{copy_display_path, copy_name};
use dbx_gpui::sidebar::children::{self, GroupedScope, TableTreeScope};
use dbx_gpui::sidebar::loader::{self, ConnectionData, DatabaseData, DatabaseLevel, FolderData, LoadContext};
use dbx_gpui::sidebar::model::TreeModel;
use dbx_gpui::sidebar::node::{NodeType, TreeNode};
use dbx_gpui::sidebar::tables::{self, TreeIcon};
use serde_json::{json, Value};

const FIXTURE: &str = include_str!("fixtures/sidebar-parity.json");

fn fixture() -> Value {
    serde_json::from_str(FIXTURE).expect("fixture is JSON")
}

fn cases(name: &str) -> Vec<Value> {
    fixture()[name].as_array().unwrap_or_else(|| panic!("fixture lacks {name}")).clone()
}

/// The generator's `config(dbType)`.
fn config(db_type: &str) -> ConnectionConfig {
    serde_json::from_value(json!({
        "id": "c1", "name": "Conn", "db_type": db_type, "host": "db.example.com", "port": 1, "username": "root", "password": "",
    }))
    .expect("config deserializes")
}

/// Drops `null` object members: `TreeNode` reads a JSON `null` in a named field as absent.
fn strip_nulls(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            Value::Object(map.iter().filter(|(_, v)| !v.is_null()).map(|(k, v)| (k.clone(), strip_nulls(v))).collect())
        }
        Value::Array(items) => Value::Array(items.iter().map(strip_nulls).collect()),
        other => other.clone(),
    }
}

/// The recorded store output, comparable with the Rust builders': nulls dropped (`TreeNode` reads
/// `null` as absent), and the `pinned: false` / `isLoading` the store's pin sync and loading flag
/// add (the loader leaves pins to the view).
fn comparable(value: &Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.iter()
                .filter(|(key, v)| {
                    !v.is_null() && !(key.as_str() == "pinned" && **v == json!(false)) && key.as_str() != "isLoading"
                })
                .map(|(key, v)| (key.clone(), comparable(v)))
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(comparable).collect()),
        other => other.clone(),
    }
}

/// The recorded Vue input gives a trigger's `trigger` as `{ timing, event }` only; the Rust
/// `TriggerInfo` is typed and always carries the trigger's `name` (the backend sends it). Fill the
/// name from the object (input) and the node's `objectName` (output `meta`) so both sides decode.
fn with_trigger_names(value: &mut Value) {
    match value {
        Value::Object(map) => {
            let name = map.get("name").or_else(|| map.get("objectName")).and_then(Value::as_str).map(str::to_string);
            for key in ["trigger", "meta"] {
                if let (Some(name), Some(Value::Object(inner))) = (&name, map.get_mut(key)) {
                    if inner.contains_key("timing") && inner.contains_key("event") && !inner.contains_key("name") {
                        inner.insert("name".into(), json!(name));
                    }
                }
            }
            map.values_mut().for_each(with_trigger_names);
        }
        Value::Array(items) => items.iter_mut().for_each(with_trigger_names),
        _ => {}
    }
}

fn nodes_json(nodes: &[TreeNode]) -> Value {
    comparable(&serde_json::to_value(nodes).unwrap())
}

/// Decodes recorded Vue nodes and checks that re-encoding gives the same JSON.
fn decode_nodes(output: &Value) -> Vec<TreeNode> {
    let nodes: Vec<TreeNode> = serde_json::from_value(output.clone()).unwrap_or_else(|e| panic!("{e}: {output}"));
    assert_eq!(strip_nulls(&serde_json::to_value(&nodes).unwrap()), strip_nulls(output));
    nodes
}

fn walk<'a>(nodes: &'a [TreeNode], out: &mut Vec<&'a TreeNode>) {
    for node in nodes {
        out.push(node);
        walk(node.children.as_deref().unwrap_or_default(), out);
    }
}

fn all_nodes(nodes: &[TreeNode]) -> Vec<&TreeNode> {
    let mut out = Vec::new();
    walk(nodes, &mut out);
    out
}

/// Every node type keeps its Vue string and every non-connection row has a bundled TI icon.
fn assert_classified(node: &TreeNode) {
    assert_eq!(NodeType::parse(node.node_type.as_str()), node.node_type);
    if node.node_type != NodeType::Connection {
        assert!(matches!(tables::icon_info(node, false, false, None), TreeIcon::Lucide(_)), "{}", node.id);
    }
}

/// `groupDefs` `childType`, inverted: the object kind a folder child stands for.
fn kind_of_child(node_type: &NodeType) -> &'static str {
    match node_type.as_str() {
        "table" => "TABLE",
        "view" => "VIEW",
        "materialized_view" => "MATERIALIZED_VIEW",
        "procedure" => "PROCEDURE",
        "function" => "FUNCTION",
        "trigger" => "TRIGGER",
        "event" => "EVENT",
        "sequence" => "SEQUENCE",
        "synonym" => "SYNONYM",
        "job" => "JOB",
        "package" => "PACKAGE",
        "package-body" => "PACKAGE_BODY",
        "type" => "TYPE",
        "type-body" => "TYPE_BODY",
        other => panic!("not an object folder child: {other}"),
    }
}

#[test]
fn node_types_match_vue() {
    for name in cases("nodeTypes") {
        let name = name.as_str().unwrap();
        let node_type = NodeType::parse(name);
        assert_eq!(node_type.as_str(), name);
        let decoded: NodeType = serde_json::from_value(json!(name)).unwrap();
        assert_eq!(decoded, node_type);
        assert_eq!(serde_json::to_value(&node_type).unwrap(), json!(name));
    }
    assert_eq!(NodeType::parse("group-tables"), NodeType::GroupTables);
    assert_eq!(NodeType::parse("materialized_view"), NodeType::MaterializedView);
    assert_eq!(NodeType::parse("mongo-db"), NodeType::Other("mongo-db".into()));
}

#[test]
fn folders_match_vue() {
    let cases = cases("folders");
    assert_eq!(cases.len(), cases_len("liteTypes") + 1);
    for case in cases {
        let db_type = case["dbType"].as_str();
        let name = db_type.unwrap_or("");
        let kinds = tables::sidebar_object_kinds(db_type);
        assert_eq!(json!(kinds), case["kinds"], "{name}");

        let schema = db_type.filter(|t| tables::uses_tree_schema_mode(t)).map(|_| "public");
        let placeholders = tables::folder_placeholders("c1:db", "c1", "db", schema, kinds);
        assert_eq!(serde_json::to_value(&placeholders).unwrap(), case["placeholders"], "{name}");

        assert_eq!(json!(tables::uses_tree_schema_mode(name)), case["usesTreeSchemaMode"], "{name}");
        assert_eq!(json!(tables::uses_connection_root_schemas(name)), case["usesConnectionRootSchemas"], "{name}");
        assert_eq!(json!(tables::is_schema_aware(name)), case["isSchemaAware"], "{name}");
        assert_eq!(json!(tables::is_single_database(name)), case["isSingleDatabase"], "{name}");
        let caps = tables::table_metadata_capabilities(name);
        assert_eq!(
            json!({
                "columns": caps.columns, "indexes": caps.indexes, "foreignKeys": caps.foreign_keys,
                "constraints": caps.constraints, "triggers": caps.triggers, "ddl": caps.ddl,
            }),
            case["tableMetadataCapabilities"],
            "{name}"
        );
        match db_type {
            Some(db_type) => {
                let config = config(db_type);
                assert_eq!(
                    json!(tables::uses_database_object_tree_mode(&config)),
                    case["usesDatabaseObjectTreeMode"],
                    "{name}"
                );
                assert_eq!(
                    json!(dbx_gpui::connections::rules::connection_uses_connection_root_schema_mode(&config)),
                    case["usesConnectionRootSchemas"],
                    "{name}"
                );
                assert_eq!(json!(tables::supports_user_admin(&config)), case["supportsUserAdmin"], "{name}");
            }
            // Vue's helpers take `undefined` and answer false.
            None => {
                assert_eq!(case["usesDatabaseObjectTreeMode"], json!(false));
                assert_eq!(case["supportsUserAdmin"], json!(false));
            }
        }
    }
}

fn cases_len(name: &str) -> usize {
    cases(name).len()
}

#[test]
fn database_nodes_match_vue() {
    for case in cases("databaseNodes") {
        let nodes = decode_nodes(&case["output"]);
        match case["fn"].as_str().unwrap() {
            "buildDatabaseTreeNodes" => {
                let db_type = case["dbType"].as_str().unwrap();
                let names: Vec<&str> =
                    case["databases"].as_array().unwrap().iter().map(|d| d["name"].as_str().unwrap()).collect();
                // CS:4532.
                let include_default = tables::uses_tree_schema_mode(db_type)
                    || tables::should_include_default_database_node(db_type, &names);
                assert_eq!(json!(include_default), case["includeDefaultWhenEmpty"], "{case}");
                let owned: Vec<String> = names.iter().map(|name| name.to_string()).collect();
                let built = children::database_nodes("c1", &owned, include_default, None);
                assert_eq!(nodes_json(&built), comparable(&case["output"]), "{case}");
                for node in &nodes {
                    assert_eq!(node.node_type, NodeType::Database);
                    let database = node.database.as_deref().unwrap();
                    let path = (!database.is_empty()).then(|| format!("Conn.{database}"));
                    assert_eq!(copy_display_path(node, "Conn"), path);
                }
            }
            "buildSqlServerDatabaseTreeNodes" => {
                let schemas = strings(&case["schemas"]);
                let built = children::sql_server_schema_nodes("c1", case["database"].as_str().unwrap(), &schemas);
                assert_eq!(nodes_json(&built), comparable(&case["output"]), "{case}");
                for node in &nodes {
                    assert_eq!(node.node_type, NodeType::Schema);
                    assert_eq!(copy_name(node), node.label);
                }
            }
            other => panic!("unknown fn {other}"),
        }
        for node in all_nodes(&nodes) {
            assert_classified(node);
            assert!(tables::is_pinnable(&node.node_type) && !tables::is_leaf_type(&node.node_type));
        }
    }
}

#[test]
fn table_nodes_match_vue() {
    for case in cases("tableNodes") {
        let name = case["name"].as_str().unwrap_or_default();
        match case["fn"].as_str().unwrap() {
            "normalizeSidebarObjectKind" => {
                assert_eq!(
                    tables::normalize_sidebar_object_kind(case["input"].as_str().unwrap()),
                    case["output"],
                    "{case}"
                );
            }
            "buildTableTreeNodes" => {
                let nodes = decode_nodes(&case["output"]);
                let input = &case["input"];
                let tables: Vec<TableInfo> = serde_json::from_value(input["tables"].clone()).unwrap();
                let built = children::build_table_tree_nodes(
                    &TableTreeScope {
                        node_id: input["nodeId"].as_str().unwrap(),
                        connection_id: input["connectionId"].as_str().unwrap(),
                        database: input["database"].as_str().unwrap(),
                        schema: input["schema"].as_str(),
                        catalog: input["catalog"].as_str(),
                    },
                    &tables,
                );
                assert_eq!(nodes_json(&built), comparable(&case["output"]), "{name}");
                for node in all_nodes(&nodes) {
                    assert_classified(node);
                    // makeTableTreeEntry: the row type follows `normalizeSidebarObjectKind(table_type)`.
                    if let Some(table_type) = node.table_type.as_deref() {
                        let expected = match tables::normalize_sidebar_object_kind(table_type) {
                            "VIEW" => NodeType::View,
                            "MATERIALIZED_VIEW" => NodeType::MaterializedView,
                            _ => NodeType::Table,
                        };
                        assert_eq!(node.node_type, expected, "{name}: {}", node.id);
                    }
                }
            }
            "buildGroupedObjectTreeNodes" => {
                let mut case = case.clone();
                with_trigger_names(&mut case);
                let nodes = decode_nodes(&case["output"]);
                let input = &case["input"];
                let objects: Vec<ObjectInfo> = serde_json::from_value(input["objects"].clone()).unwrap();
                let group_type = input["groupNodeType"].as_str().map(NodeType::parse);
                let built = children::build_grouped_object_nodes(
                    &GroupedScope {
                        node_id: input["nodeId"].as_str().unwrap(),
                        connection_id: input["connectionId"].as_str().unwrap(),
                        database: input["database"].as_str().unwrap(),
                        schema: input["schema"].as_str(),
                        group_node_type: group_type.as_ref(),
                    },
                    &objects,
                );
                assert_eq!(nodes_json(&built), comparable(&case["output"]), "{name}");
                let parent = case["input"]["nodeId"].as_str().unwrap();
                let defs = tables::folder_defs();
                let positions: Vec<usize> = nodes
                    .iter()
                    .map(|folder| {
                        let at = defs
                            .iter()
                            .position(|def| def.node_type == folder.node_type)
                            .unwrap_or_else(|| panic!("{name}: {}", folder.id));
                        let def = &defs[at];
                        assert_eq!(folder.id, format!("{parent}:{}", def.id_suffix), "{name}");
                        assert_eq!(folder.label, def.label_key, "{name}");
                        for child in folder.children.as_deref().unwrap_or_default() {
                            assert!(def.kinds.contains(&kind_of_child(&child.node_type)), "{name}: {}", child.id);
                        }
                        at
                    })
                    .collect();
                assert!(positions.windows(2).all(|w| w[0] < w[1]), "{name}: folders follow groupDefs order");
                for node in all_nodes(&nodes) {
                    assert_classified(node);
                }
            }
            other => panic!("unknown fn {other}"),
        }
    }
}

#[test]
fn table_child_groups_match_vue() {
    for case in cases("tableChildGroups") {
        let db_type = case["dbType"].as_str().unwrap();
        let table: TreeNode = serde_json::from_value(case["node"].clone()).unwrap();
        let groups = decode_nodes(&case["output"]);
        assert!(!groups.is_empty(), "{case}");
        let built = children::table_child_groups(&table, &config(db_type));
        assert_eq!(nodes_json(&built), comparable(&case["output"]), "{case}");
        let caps = tables::table_metadata_capabilities(db_type);
        for group in &groups {
            assert_classified(group);
            assert!(!tables::is_leaf_type(&group.node_type));
            // The child groups name their table, so Copy Name gives the table name.
            assert_eq!(copy_name(group), table.label);
            let allowed = match group.node_type {
                NodeType::GroupColumns => caps.columns,
                NodeType::GroupIndexes => caps.indexes,
                NodeType::GroupFkeys => caps.foreign_keys,
                NodeType::GroupTriggers => caps.triggers,
                NodeType::GroupConstraints => caps.constraints,
                NodeType::GroupPartitions => true,
                ref other => panic!("{db_type}: unexpected child group {other:?}"),
            };
            assert!(allowed, "{db_type}: {:?} shown without the capability", group.node_type);
        }
    }
}

#[test]
fn copy_name_matches_vue() {
    for case in cases("copyName") {
        let node: TreeNode = serde_json::from_value(case["node"].clone()).unwrap();
        assert_eq!(copy_name(&node), case["output"].as_str().unwrap(), "{case}");
        let connection = case["connectionName"].as_str().unwrap_or("Conn");
        assert_eq!(json!(copy_display_path(&node, connection)), case["displayPath"], "{case}");
    }
}

// ---- P2.3 Task 2: layout, pins, ordering, flattening ----

fn strings(value: &Value) -> Vec<String> {
    value
        .as_array()
        .unwrap_or_else(|| panic!("not an array: {value}"))
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect()
}

fn ids_of(nodes: &[TreeNode]) -> Vec<String> {
    nodes.iter().map(|node| node.id.clone()).collect()
}

#[test]
fn layout_ops_match_vue() {
    use dbx_gpui::connections::{append_connection_to_layout, group_options};
    use dbx_gpui::sidebar::layout::{
        build_tree_nodes_from_layout, connection_search_aliases, DropPosition, SidebarLayout,
    };

    let all = cases("layoutOps");
    assert_eq!(all.len(), 57);
    for case in all {
        let args = &case["args"];
        let output = &case["output"];
        let mut layout = SidebarLayout::from_value(Some(&case["layout"]));
        let arg = |name: &str| args[name].as_str();
        match case["op"].as_str().unwrap() {
            "reconcileLayout" => {
                let reconciled = layout.reconcile(&strings(&args["connectionIds"]));
                assert_eq!(&reconciled.to_value(), output, "{case}");
            }
            "moveConnectionToGroup" => {
                layout.move_connections_to_group(&[arg("connectionId").unwrap().to_string()], arg("groupId"));
                assert_eq!(&layout.to_value(), output, "{case}");
            }
            "reorderEntries" => {
                let position = DropPosition::parse(arg("position").unwrap()).unwrap();
                let preserve = args["preserveSameGroupOrder"].as_bool().unwrap_or(false);
                layout.reorder_entries(&strings(&args["draggedIds"]), arg("targetId").unwrap(), position, preserve);
                assert_eq!(&layout.to_value(), output, "{case}");
            }
            "createGroup" => {
                let mut next = 0;
                let mut new_id = || {
                    next += 1;
                    format!("uuid-{next}")
                };
                let id = layout.create_group(arg("name").unwrap(), arg("parentGroupId"), &mut new_id);
                assert_eq!(json!({ "groupId": id, "layout": layout.to_value() }), *output, "{case}");
            }
            "renameGroup" => {
                layout.rename_group(arg("groupId").unwrap(), arg("name").unwrap());
                assert_eq!(&layout.to_value(), output, "{case}");
            }
            "deleteGroups" => {
                let groups = strings(&args["groupIds"]);
                let connection_ids = layout.connection_ids_in_groups(&groups);
                let mut deleting = layout.clone();
                assert!(layout.delete_groups(&groups, false).is_empty());
                assert_eq!(json!({ "connectionIds": connection_ids, "layout": layout.to_value() }), *output, "{case}");
                // With connection deletion, the same ids come back and leave the layout.
                assert_eq!(deleting.delete_groups(&groups, true), connection_ids, "{case}");
                assert!(deleting.connection_ids().iter().all(|id| !connection_ids.contains(id)), "{case}");
            }
            "toggleGroupCollapsed" => {
                layout.toggle_group_collapsed(arg("groupId").unwrap());
                assert_eq!(&layout.to_value(), output, "{case}");
            }
            "collapseAllGroups" => {
                layout.collapse_all_groups();
                assert_eq!(&layout.to_value(), output, "{case}");
            }
            "appendConnectionToLayout" => {
                let id = arg("connectionId").unwrap();
                assert_eq!(&append_connection_to_layout(case["layout"].clone(), id, arg("groupId")), output, "{case}");
                layout.append_connection(id, arg("groupId"));
                assert_eq!(&layout.to_value(), output, "{case}");
            }
            "connectionGroupDestinationRows" => {
                assert_eq!(&serde_json::to_value(layout.group_destination_rows()).unwrap(), output, "{case}");
                let options: Vec<Value> = output
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|row| json!([row["id"], strings(&row["path"]).join(" / ")]))
                    .collect();
                assert_eq!(json!(group_options(Some(&case["layout"]))), json!(options), "{case}");
            }
            "buildTreeNodesFromLayout" => {
                let configs: Vec<ConnectionConfig> = serde_json::from_value(args["connections"].clone()).unwrap();
                let pinned: std::collections::HashSet<String> = strings(&args["pinnedIds"]).into_iter().collect();
                let nodes = build_tree_nodes_from_layout(&layout, &configs, &pinned);
                assert_eq!(strip_nulls(&serde_json::to_value(&nodes).unwrap()), strip_nulls(output), "{case}");
            }
            "connectionSidebarSearchAliases" => {
                assert_eq!(
                    json!(connection_search_aliases(arg("host").unwrap(), arg("username").unwrap())),
                    *output,
                    "{case}"
                );
            }
            op => panic!("unhandled layoutOps op {op}"),
        }
    }
}

#[test]
fn ordering_matches_vue() {
    use dbx_gpui::sidebar::layout::{sort_connection_list, ConnectionSortMode};
    use dbx_gpui::sidebar::ordering::{sidebar_collator_cmp, sort_children_for_parent};

    let all = cases("ordering");
    assert_eq!(all.len(), 29);
    for case in all {
        let output = &case["output"];
        match case["fn"].as_str().unwrap() {
            "sortSidebarTreeChildrenForParent" => {
                let children: Vec<TreeNode> = serde_json::from_value(case["children"].clone()).unwrap();
                let parent = NodeType::parse(case["parentType"].as_str().unwrap());
                let sorted = sort_children_for_parent(&parent, children, case["dbType"].as_str());
                assert_eq!(&serde_json::to_value(&sorted).unwrap(), output, "{case}");
            }
            "compareSidebarNames" => {
                let ordering = sidebar_collator_cmp(case["left"].as_str().unwrap(), case["right"].as_str().unwrap());
                assert_eq!(json!(ordering as i8), *output, "{case}");
            }
            "sortConnectionListForDisplay" => {
                let nodes: Vec<TreeNode> = serde_json::from_value(case["nodes"].clone()).unwrap();
                let sorted =
                    sort_connection_list(nodes, ConnectionSortMode::from_setting(case["mode"].as_str().unwrap()));
                assert_eq!(&serde_json::to_value(&sorted).unwrap(), output, "{case}");
            }
            other => panic!("unhandled ordering fn {other}"),
        }
    }
}

#[test]
fn flatten_matches_vue() {
    use dbx_gpui::sidebar::model::{TreeModel, TreeState};

    let all = cases("flatten");
    assert_eq!(all.len(), 2);
    for case in all {
        let tree: Vec<TreeNode> = serde_json::from_value(case["tree"].clone()).unwrap();
        let mut state = TreeState::default();
        state.expand_flagged(&tree);
        let mut model = TreeModel::default();
        model.set_roots(tree);
        let rows: Vec<Value> =
            model.flat_rows(&state).iter().map(|row| json!({ "id": row.id, "depth": row.depth })).collect();
        assert_eq!(json!(rows), case["output"], "{}", case["name"]);
    }
}

#[test]
fn pins_match_vue() {
    use dbx_gpui::sidebar::layout::DropPosition;
    use dbx_gpui::sidebar::pins::{order_pinned, pin_key, reorder_pinned};

    let all = cases("pins");
    assert_eq!(all.len(), 18);
    for case in all {
        let output = &case["output"];
        match case["fn"].as_str().unwrap() {
            "treeNodePinKey" => {
                let node: TreeNode = serde_json::from_value(case["node"].clone()).unwrap();
                assert_eq!(json!(pin_key(&node)), *output, "{case}");
            }
            "orderPinnedTreeNodes" => {
                let nodes: Vec<TreeNode> = serde_json::from_value(case["nodes"].clone()).unwrap();
                let ordered = order_pinned(nodes, &strings(&case["pinnedOrder"]));
                assert_eq!(json!(ids_of(&ordered)), *output, "{case}");
            }
            "reorderPinnedTreeNodeOrder" => {
                let position = DropPosition::parse(case["position"].as_str().unwrap()).unwrap();
                let next = reorder_pinned(
                    &strings(&case["order"]),
                    case["dragged"].as_str().unwrap(),
                    case["target"].as_str().unwrap(),
                    position,
                );
                assert_eq!(json!(next), *output, "{case}");
            }
            other => panic!("unhandled pins fn {other}"),
        }
    }
}

// ---------------------------------------------------------------------------------------------
// P2.3 Task 3: the loader's composition, replayed over the real store's recorded loads
// ---------------------------------------------------------------------------------------------

/// The recorded canned columns / indexes are partial; the Rust `meta` is the whole backend struct.
/// Keeps only the keys of `meta` that the recording has, so the rest of the row compares exactly.
fn align_meta(actual: &mut Value, expected: &Value) {
    match (actual, expected) {
        (Value::Array(actual), Value::Array(expected)) => {
            for (actual, expected) in actual.iter_mut().zip(expected) {
                align_meta(actual, expected);
            }
        }
        (Value::Object(actual), Value::Object(expected)) => {
            if let (Some(Value::Object(actual_meta)), Some(Value::Object(expected_meta))) =
                (actual.get_mut("meta"), expected.get("meta"))
            {
                actual_meta.retain(|key, _| expected_meta.contains_key(key));
            }
            if let (Some(actual_children), Some(expected_children)) =
                (actual.get_mut("children"), expected.get("children"))
            {
                align_meta(actual_children, expected_children);
            }
        }
        _ => {}
    }
}

/// The store's `syncPinnedTreeState` after `setChildren`: at every level the connection's default
/// database or schema (`isFixedPriorityTreeNode`) comes before the other rows. The view applies it
/// (`SidebarTree::is_fixed_priority`); the loader returns rows in backend order.
fn with_fixed_priority_first(nodes: Vec<TreeNode>, config: &ConnectionConfig) -> Vec<TreeNode> {
    let is_fixed = |node: &TreeNode| match node.node_type.as_str() {
        "database" | "redis-db" | "mongo-db" => node.database.as_deref().is_some_and(|database| {
            if config.db_type.as_str() == "cloudflare-d1" {
                database == "main"
            } else {
                config.database.as_deref() == Some(database) && !database.is_empty()
            }
        }),
        "schema" => {
            node.schema.as_deref().is_some_and(|s| !s.is_empty() && config.default_schema.as_deref() == Some(s))
        }
        _ => false,
    };
    let nodes = nodes
        .into_iter()
        .map(|mut node| {
            if let Some(children) = node.children.take() {
                node.children = Some(with_fixed_priority_first(children, config));
            }
            node
        })
        .collect();
    dbx_gpui::sidebar::pins::order_pinned_with(nodes, &[], &is_fixed)
}

fn invoke<'a>(step: &'a Value, cmd: &str) -> Option<&'a Value> {
    step["invokes"].as_array().unwrap().iter().find(|call| call["cmd"] == cmd)
}

fn schema_entries(response: &Value) -> Vec<children::SchemaEntry> {
    response
        .as_array()
        .unwrap()
        .iter()
        .map(|info| children::SchemaEntry {
            name: info["name"].as_str().unwrap().to_string(),
            comment: info["comment"].as_str().map(str::to_string),
        })
        .collect()
}

/// What the loader asks the backend for a folder page, as the store recorded it.
fn assert_page_request(ctx: &LoadContext, folder: &TreeNode, call: &Value, offset: usize) {
    let args = &call["args"];
    let database = folder.database.as_deref().unwrap_or_default();
    assert_eq!(args["database"], json!(database), "{call}");
    assert_eq!(
        args["schema"],
        json!(children::object_tree_query_schema(&ctx.config, database, folder.schema.as_deref())),
        "{call}"
    );
    assert_eq!(args["limit"], json!(ctx.page_size + 1), "{call}");
    assert_eq!(args["offset"], json!(offset), "{call}");
    let kinds = children::object_kinds_for_group(&folder.node_type).unwrap();
    assert_eq!(args["objectTypes"], json!(kinds), "{call}");
}

fn page_data(folder: &TreeNode, call: &Value) -> FolderData {
    let response = call["response"].clone();
    if loader::folder_lists_tables(folder) {
        FolderData::Tables(serde_json::from_value(response).unwrap())
    } else {
        FolderData::Objects(serde_json::from_value(response).unwrap())
    }
}

#[test]
fn store_loads_match_vue() {
    let scenarios = cases("storeLoads");
    assert_eq!(scenarios.len(), 10);
    for scenario in scenarios {
        let name = scenario["name"].as_str().unwrap();
        let config: ConnectionConfig = serde_json::from_value(scenario["config"].clone()).unwrap();
        let ctx = LoadContext {
            config: config.clone(),
            page_size: scenario["pageSize"].as_u64().unwrap_or(1000) as usize,
            show_system_schemas: config.show_system_schemas,
            search_filter: None,
            table_name_filters: Default::default(),
            simple_display: false,
        };
        let mut model = TreeModel::default();
        model.set_roots(vec![children::connection_node("c1", &config)]);

        for (at, step) in scenario["steps"].as_array().unwrap().iter().enumerate() {
            let label = format!("{name} step {at} ({} {})", step["action"], step["nodeId"]);
            let node_id = step["nodeId"].as_str().unwrap();
            let node = model.node(node_id).unwrap_or_else(|| panic!("{label}: no such row")).clone();
            assert_eq!(node.node_type.as_str(), step["nodeType"].as_str().unwrap(), "{label}");
            let rows: Vec<TreeNode> = match step["action"].as_str().unwrap() {
                "loadTreeNodeChildren" => match &node.node_type {
                    NodeType::Connection => {
                        let data = if loader::connection_lists_root_schemas(&config) {
                            ConnectionData::RootSchemas(strings(&invoke(step, "list_schemas").unwrap()["response"]))
                        } else {
                            let names = invoke(step, "list_databases").unwrap()["response"]
                                .as_array()
                                .unwrap()
                                .iter()
                                .map(|database| database["name"].as_str().unwrap().to_string())
                                .collect();
                            let linked_servers = invoke(step, "list_sqlserver_linked_servers")
                                .map(|call| serde_json::from_value(call["response"].clone()).unwrap())
                                .unwrap_or_default();
                            ConnectionData::Databases { names, linked_servers }
                        };
                        loader::connection_children_from(&ctx, "c1", data)
                    }
                    NodeType::Database => {
                        let data = match loader::database_level(&config) {
                            DatabaseLevel::SqlServerSchemas => DatabaseData::SqlServerSchemas(strings(
                                &invoke(step, "list_schemas").unwrap()["response"],
                            )),
                            DatabaseLevel::Schemas => DatabaseData::Schemas(schema_entries(
                                &invoke(step, "list_schema_infos").unwrap()["response"],
                            )),
                            DatabaseLevel::Folders => DatabaseData::Folders,
                        };
                        loader::database_children_from(&ctx, &node, data)
                    }
                    NodeType::Schema => loader::schema_children_from(&ctx, &node),
                    NodeType::LinkedServerRoot => {
                        let servers: Vec<dbx_core::db::LinkedServerInfo> = serde_json::from_value(
                            invoke(step, "list_sqlserver_linked_servers").unwrap()["response"].clone(),
                        )
                        .unwrap();
                        children::linked_server_nodes("c1", &children::linked_runtime_database(&config), &servers)
                    }
                    NodeType::GroupExtensions => {
                        let extensions: Vec<dbx_core::db::ExtensionInfo> =
                            serde_json::from_value(invoke(step, "list_extensions").unwrap()["response"].clone())
                                .unwrap();
                        children::extension_nodes(&node, &extensions)
                    }
                    // A table's own Triggers group also has object kinds; it loads through the table-leaf arm.
                    folder if children::object_kinds_for_group(folder).is_some() && node.table_name.is_none() => {
                        let call = invoke(
                            step,
                            if loader::folder_lists_tables(&node) { "list_tables" } else { "list_objects" },
                        )
                        .unwrap_or_else(|| panic!("{label}: no folder page call"));
                        assert_page_request(&ctx, &node, call, 0);
                        let page = loader::folder_page_from(&ctx, &node, 0, page_data(&node, call)).unwrap();
                        loader::first_page_rows(&ctx, &node, page)
                    }
                    NodeType::Table | NodeType::View | NodeType::MaterializedView => {
                        children::table_child_groups(&node, &config)
                    }
                    leaf_group @ (NodeType::GroupColumns
                    | NodeType::GroupIndexes
                    | NodeType::GroupFkeys
                    | NodeType::GroupTriggers)
                        if node.table_name.is_some() =>
                    {
                        let (cmd, build): (&str, fn(&TreeNode, Value) -> Vec<TreeNode>) = match leaf_group {
                            NodeType::GroupColumns => ("get_columns", |group, v| {
                                children::column_nodes(group, &serde_json::from_value::<Vec<_>>(v).unwrap())
                            }),
                            NodeType::GroupIndexes => ("list_indexes", |group, v| {
                                children::index_nodes(group, &serde_json::from_value::<Vec<_>>(v).unwrap())
                            }),
                            NodeType::GroupFkeys => ("list_foreign_keys", |group, v| {
                                children::foreign_key_nodes(group, &serde_json::from_value::<Vec<_>>(v).unwrap())
                            }),
                            _ => ("list_triggers", |group, v| {
                                children::trigger_nodes(group, &serde_json::from_value::<Vec<_>>(v).unwrap())
                            }),
                        };
                        let call = invoke(step, cmd).unwrap_or_else(|| panic!("{label}: no {cmd}"));
                        let database = node.database.as_deref().unwrap();
                        assert_eq!(call["args"]["database"], json!(database), "{label}");
                        assert_eq!(
                            call["args"]["schema"],
                            json!(children::object_tree_query_schema(&config, database, node.schema.as_deref())),
                            "{label}"
                        );
                        assert_eq!(call["args"]["table"], json!(node.table_name.as_deref().unwrap()), "{label}");
                        build(&node, call["response"].clone())
                    }
                    // A leaf row (sequence, …): the store loads nothing for it.
                    _ if step["children"].is_null() => continue,
                    other => panic!("{label}: unhandled {other:?}"),
                },
                "loadMoreObjectGroupChildren" => {
                    let target = model.node(step["targetId"].as_str().unwrap()).unwrap();
                    let (offset, _) = children::load_more_target(target).unwrap();
                    let call = invoke(step, "list_tables").or_else(|| invoke(step, "list_objects")).unwrap();
                    assert_page_request(&ctx, &node, call, offset);
                    let page = loader::folder_page_from(&ctx, &node, offset, page_data(&node, call)).unwrap();
                    loader::next_page_rows(&ctx, &node, page)
                }
                "loadAllObjectGroupChildren" => {
                    let mut current = node.clone();
                    let calls: Vec<&Value> = step["invokes"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .filter(|call| call["cmd"] == "list_tables" || call["cmd"] == "list_objects")
                        .collect();
                    for call in calls {
                        let (offset, _) = current
                            .children
                            .iter()
                            .flatten()
                            .find_map(children::load_more_target)
                            .expect("a page to load");
                        assert_page_request(&ctx, &current, call, offset);
                        let page = loader::folder_page_from(&ctx, &current, offset, page_data(&current, call)).unwrap();
                        current.children = Some(loader::next_page_rows(&ctx, &current, page));
                    }
                    assert!(
                        current.children.iter().flatten().all(|child| child.node_type != NodeType::LoadMore),
                        "{label}: no load-more left"
                    );
                    current.children.unwrap()
                }
                other => panic!("{label}: unhandled action {other}"),
            };
            let expected = comparable(&step["children"]);
            let rows = with_fixed_priority_first(rows, &config);
            let mut actual = nodes_json(&rows);
            align_meta(&mut actual, &expected);
            assert_eq!(actual, expected, "{label}");
            model.set_children(node_id, rows);
        }
    }
}

#[test]
fn database_without_names_falls_back_to_the_default_node() {
    // CS:4532: a schema-tree type, or MySQL with a blank name, still shows one default database row.
    let ctx = |db_type: &str| LoadContext {
        config: config(db_type),
        page_size: 1000,
        show_system_schemas: false,
        search_filter: None,
        table_name_filters: Default::default(),
        simple_display: false,
    };
    for db_type in ["postgres", "sqlserver"] {
        let rows = loader::connection_children_from(
            &ctx(db_type),
            "c1",
            ConnectionData::Databases { names: vec![], linked_servers: vec![] },
        );
        let database =
            rows.iter().find(|row| row.node_type == NodeType::Database).unwrap_or_else(|| panic!("{db_type}"));
        assert_eq!((database.id.as_str(), database.database.as_deref()), ("c1:", Some("")));
        assert_eq!(database.label, "tree.defaultDatabase");
    }
    let rows = loader::connection_children_from(
        &ctx("mysql"),
        "c1",
        ConnectionData::Databases { names: vec![" ".into()], linked_servers: vec![] },
    );
    assert!(rows.iter().any(|row| row.id == "c1:"));
    let rows = loader::connection_children_from(
        &ctx("sqlite"),
        "c1",
        ConnectionData::Databases { names: vec![], linked_servers: vec![] },
    );
    assert!(rows.iter().all(|row| row.node_type != NodeType::Database));
}

// ------------------------------------------------------------------ Task 6: click policy, keys

mod click_policy {
    use std::cell::RefCell;

    use dbx_gpui::sidebar::actions::{
        arrow_target, double_click_action, handle_delete_shortcut, row_action, should_run_row_action,
        type_search_next_query, Activation, ArrowKey, ArrowResult, DoubleClickAction, KeyInput, RowAction,
    };
    use dbx_gpui::sidebar::model::{TreeModel, TreeState};

    use super::*;

    fn activation(case: &Value) -> Activation {
        match case["activation"].as_str().unwrap() {
            "double" => Activation::Double,
            "single" => Activation::Single,
            other => panic!("activation {other}"),
        }
    }

    fn row_action_named(name: &str) -> RowAction {
        [
            RowAction::None,
            RowAction::Toggle,
            RowAction::OpenData,
            RowAction::OpenSource,
            RowAction::OpenObjectBrowser,
            RowAction::OpenObjectBrowserAndExpand,
            RowAction::OpenExtensionDetails,
            RowAction::OpenSavedSql,
            RowAction::OpenDocument,
        ]
        .into_iter()
        .find(|action| action.as_str() == name)
        .unwrap_or_else(|| panic!("unknown row action {name}"))
    }

    #[test]
    fn row_action_matches_vue() {
        let all = cases("rowAction");
        assert_eq!(all.len(), 1504);
        for case in &all {
            let node_type = NodeType::parse(case["type"].as_str().unwrap());
            let got = row_action(
                &node_type,
                case["canExpand"].as_bool().unwrap(),
                activation(case),
                case["dbType"].as_str(),
                case["browse"].as_bool().unwrap(),
                case["objectBrowser"].as_bool().unwrap(),
            );
            assert_eq!(got.as_str(), host_output(case), "{case}");
        }
    }

    /// Vue's pure function answers `toggle` for a `mongo-collection`; the host (`RH:1091`, `:1483`) turns
    /// that into `openMongoTreeData`, which GPUI folds into the action (`open-document`, P5.5 T2).
    fn host_output(case: &Value) -> &str {
        match (case["type"].as_str().unwrap(), case["output"].as_str().unwrap()) {
            ("mongo-collection", "toggle") => "open-document",
            (_, output) => output,
        }
    }

    #[test]
    fn double_click_action_matches_vue() {
        let all = cases("doubleClickAction");
        assert_eq!(all.len(), 3008);
        for case in &all {
            let node_type = NodeType::parse(case["type"].as_str().unwrap());
            let got: DoubleClickAction = double_click_action(
                &node_type,
                case["objectBrowser"].as_bool().unwrap(),
                activation(case),
                case["canExpand"].as_bool().unwrap(),
                case["dbType"].as_str(),
                case["databaseBrowser"].as_bool().unwrap(),
                case["browse"].as_bool().unwrap(),
            );
            assert_eq!(got.as_str(), host_output(case), "{case}");
        }
    }

    #[test]
    fn should_run_row_action_matches_vue() {
        let all = cases("shouldRunRowAction");
        assert_eq!(all.len(), 18);
        for case in &all {
            let got = should_run_row_action(
                row_action_named(case["action"].as_str().unwrap()),
                case["clickDetail"].as_u64().unwrap() as usize,
                case["allowRepeatedToggle"].as_bool().unwrap(),
            );
            assert_eq!(json!(got), case["output"], "{case}");
        }
    }

    #[test]
    fn arrow_nav_matches_vue() {
        let trees = cases("arrowNav");
        assert_eq!(trees.len(), 2);
        let mut checked = 0;
        for tree in &trees {
            let nodes: Vec<TreeNode> = serde_json::from_value(tree["tree"].clone()).unwrap();
            let mut state = TreeState::default();
            state.expand_flagged(&nodes);
            let mut model = TreeModel::default();
            model.set_roots(nodes);
            let rows = model.flat_rows(&state).to_vec();
            let recorded: Vec<Value> = tree["rows"].as_array().unwrap().clone();
            let ours: Vec<Value> = rows.iter().map(|row| json!({ "id": row.id, "depth": row.depth })).collect();
            assert_eq!(ours, recorded, "the visible rows");
            let database_type = tree["databaseType"].as_str();
            for case in tree["cases"].as_array().unwrap() {
                let key = match case["key"].as_str().unwrap() {
                    "ArrowUp" => Some(ArrowKey::Up),
                    "ArrowDown" => Some(ArrowKey::Down),
                    "ArrowLeft" => Some(ArrowKey::Left),
                    "ArrowRight" => Some(ArrowKey::Right),
                    _ => None,
                };
                let got = match key {
                    Some(key) => arrow_target(&rows, &model, &state, case["row"].as_str().unwrap(), key, database_type),
                    None => ArrowResult::None,
                };
                let output = &case["output"];
                let expected = match output["kind"].as_str().unwrap() {
                    "none" => ArrowResult::None,
                    "select" => ArrowResult::Select(output["nodeId"].as_str().unwrap().to_string()),
                    "toggle" if output["expanded"] == json!(true) => {
                        ArrowResult::Expand(output["nodeId"].as_str().unwrap().to_string())
                    }
                    "toggle" => ArrowResult::Collapse(output["nodeId"].as_str().unwrap().to_string()),
                    other => panic!("arrow kind {other}"),
                };
                assert_eq!(got, expected, "{} {} (db {:?})", case["row"], case["key"], database_type);
                checked += 1;
            }
        }
        assert_eq!(checked, 206);
    }

    fn key_input(event: &Value) -> KeyInput {
        let flag = |name: &str| event[name].as_bool().unwrap_or(false);
        KeyInput {
            key: event["key"].as_str().unwrap().to_string(),
            ctrl: flag("ctrlKey"),
            meta: flag("metaKey"),
            alt: flag("altKey"),
            shift: flag("shiftKey"),
            composing: flag("isComposing"),
        }
    }

    #[test]
    fn type_search_matches_vue() {
        let all = cases("typeSearch");
        assert_eq!(all.len(), 39);
        for case in &all {
            let got = type_search_next_query(case["currentQuery"].as_str().unwrap(), &key_input(&case["event"]));
            assert_eq!(got.as_deref(), case["output"].as_str(), "{case}");
        }
    }

    #[test]
    fn delete_shortcut_matches_vue() {
        let all = cases("deleteShortcut");
        assert_eq!(all.len(), 126);
        for case in &all {
            let active = &case["activeNode"];
            let hbase_table = active["type"] == json!("table") && case["dbType"] == json!("hbase");
            let selected: Vec<&str> =
                case["selectedIds"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
            let multi = selected.len() > 1 && selected.contains(&active["id"].as_str().unwrap());
            let result = case["requestResult"].as_bool().unwrap();
            let calls = RefCell::new(Vec::new());
            let handled = handle_delete_shortcut(
                &key_input(&case["event"]),
                hbase_table,
                multi,
                || {
                    calls.borrow_mut().push("hbase");
                    result
                },
                || {
                    calls.borrow_mut().push("default");
                    result
                },
            );
            let output = &case["output"];
            assert_eq!(json!(handled), output["handled"], "{case}");
            // The event is prevented and stopped exactly when it was handled.
            assert_eq!(output["prevented"], output["handled"], "{case}");
            assert_eq!(output["stopped"], output["handled"], "{case}");
            assert_eq!(json!(calls.into_inner()), output["calls"], "{case}");
        }
    }
}

/// `encodeSchemaTreeCache` / `decodeSchemaTreeCache` (lib/metadata/schemaTreeCache.ts) replayed over
/// the recorded cases: version 3 out, versions 2 and 3 and a bare array in, the TTL edge, a bad
/// `cachedAt`, and the optional table search index.
#[test]
fn cache_envelope_matches_vue() {
    use dbx_gpui::sidebar::cache;

    let all = cases("cacheEnvelope");
    assert!(all.len() >= 18, "{} cases", all.len());
    for case in &all {
        let now_ms = case["nowMs"].as_i64().expect("nowMs");
        match case["fn"].as_str().unwrap() {
            "encodeSchemaTreeCache" => {
                let children: Vec<TreeNode> = serde_json::from_value(case["children"].clone()).expect("children");
                assert_eq!(cache::encode(&children, now_ms), case["output"], "encode at {now_ms}");
            }
            "decodeSchemaTreeCache" => {
                let name = case["name"].as_str().unwrap();
                let decoded = cache::decode(&case["payload"], now_ms);
                let output = &case["output"];
                if output.is_null() {
                    assert!(decoded.is_none(), "{name}: expected a miss, got {decoded:?}");
                    continue;
                }
                let decoded = decoded.unwrap_or_else(|| panic!("{name}: expected a hit"));
                assert_eq!(serde_json::to_value(&decoded.children).unwrap(), output["children"], "{name}: children");
                assert_eq!(decoded.stale, output["isStale"].as_bool().unwrap(), "{name}: isStale");
                assert_eq!(
                    decoded.table_search_index.as_ref(),
                    output.get("tableSearchIndex"),
                    "{name}: tableSearchIndex"
                );
            }
            other => panic!("unknown cacheEnvelope fn {other}"),
        }
    }
    assert_eq!(cache::SCHEMA_TREE_CACHE_TTL.as_millis() as u64, dbx_gpui::sidebar::tables::SCHEMA_TREE_CACHE_TTL_MS);
}

// ------------------------------------------------------------------ Task 9: context menus

/// `menus.rs` is a hand port of the five `buildXxxSidebarMenu` factories: the recorded hashes of
/// their source must equal the ones the port was reviewed against.
#[test]
fn menu_factories_match_the_reviewed_vue_source() {
    let recorded = &fixture()["sfcSourceHashes"];
    for (name, hash) in dbx_gpui::sidebar::menus::VUE_FACTORY_HASHES {
        assert_eq!(
            recorded[name].as_str(),
            Some(hash),
            "{name} changed in Vue: re-review sidebar/menus.rs, then update the hash"
        );
    }
    assert_eq!(recorded.as_object().map(|o| o.len()), Some(5));
}

/// Spot checks of the generated gates against what the Vue modules answer.
#[test]
fn menu_gates_come_from_the_generated_caps() {
    // Spot checks of `MENU_CAPS` against the Vue modules it was evaluated with.
    assert!(tables::menu_cap("eff.diagram", "postgres"));
    assert!(!tables::menu_cap("eff.diagram", "redis"));
    assert!(tables::menu_cap("raw.mysqlAutoIncrement", "mysql"));
    assert!(!tables::menu_cap("raw.mysqlAutoIncrement", "postgres"));
    assert!(tables::menu_cap("eff.truncate", "mysql"));
    assert!(!tables::menu_cap("eff.truncate", "sqlite"));
    assert!(tables::menu_cap("raw.namespaceAttach", "sqlite"));
    assert!(tables::menu_cap("raw.processList", "mysql"));
    assert!(!tables::menu_cap("raw.processList", "sqlserver"));
    assert!(!tables::menu_cap("eff.no-such-flag", "mysql"));
}
