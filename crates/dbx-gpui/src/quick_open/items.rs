//! The items Quick Open lists (`QuickOpenItem`, `composables/useQuickOpen.ts:26-40`) and the four
//! sources that produce them: the loaded sidebar tree (`allItems`, `:300-330`), the SQL Library
//! (`sqlLibraryAllItems`, `:252-262`), the external SQL files (`:268-309`) and the remote table
//! search (`remoteTableItem`, `:495-510`).

use crate::sidebar::node::TreeNode;

/// `QuickOpenItem["type"]`, in the order of the ranking tie break (`typeOrder`, `:741-755`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ItemKind {
    Connection,
    Database,
    Schema,
    Table,
    View,
    MaterializedView,
    Procedure,
    Function,
    Sequence,
    Package,
    PackageBody,
    SqlLibraryFile,
    SqlFile,
}

impl ItemKind {
    /// `typeOrder[type]`.
    pub fn order(self) -> u8 {
        self as u8
    }

    /// The i18n key of the type badge (`getTypeLabel`).
    pub fn label_key(self) -> &'static str {
        match self {
            ItemKind::Connection => "common.connection",
            ItemKind::Database => "common.database",
            // Vue asks for `common.schema`, which no Vue locale defines (it shows the raw key); the
            // locales are generated from Vue, so the badge uses Vue's own "Schema" key instead.
            ItemKind::Schema => "objects.schema",
            ItemKind::Table => "common.table",
            ItemKind::View => "common.view",
            ItemKind::MaterializedView => "common.materializedView",
            ItemKind::Procedure => "common.procedure",
            ItemKind::Function => "common.function",
            ItemKind::Sequence => "common.sequence",
            ItemKind::Package => "common.package",
            ItemKind::PackageBody => "common.packageBody",
            ItemKind::SqlFile => "quickOpen.sqlFile",
            ItemKind::SqlLibraryFile => "quickOpen.sqlLibraryFile",
        }
    }

    /// The prefix of the item id (`conn-`, `db-`, `table-`, `mview-`, ...).
    fn id_prefix(self) -> &'static str {
        match self {
            ItemKind::Connection => "conn",
            ItemKind::Database => "db",
            ItemKind::Schema => "schema",
            ItemKind::Table => "table",
            ItemKind::View => "view",
            ItemKind::MaterializedView => "mview",
            ItemKind::Procedure => "proc",
            ItemKind::Function => "func",
            ItemKind::Sequence => "seq",
            ItemKind::Package => "pkg",
            ItemKind::PackageBody => "pkgbody",
            ItemKind::SqlLibraryFile => "sqllib",
            ItemKind::SqlFile => "sqlfile",
        }
    }

    /// The tree node types that become an item of this kind (the object types of `:331-470`).
    fn of_node(node_type: &str) -> Option<ItemKind> {
        Some(match node_type {
            "table" => ItemKind::Table,
            "view" => ItemKind::View,
            "materialized_view" => ItemKind::MaterializedView,
            "procedure" => ItemKind::Procedure,
            "function" => ItemKind::Function,
            "sequence" => ItemKind::Sequence,
            "package" => ItemKind::Package,
            "package-body" => ItemKind::PackageBody,
            _ => return None,
        })
    }
}

#[derive(Clone, PartialEq)]
pub struct QuickOpenItem {
    pub id: String,
    pub kind: ItemKind,
    pub label: String,
    pub description: Option<String>,
    pub connection_id: String,
    pub database: Option<String>,
    pub schema: Option<String>,
    /// Views, routines, sequences and packages.
    pub object_name: Option<String>,
    /// Tables.
    pub table_name: Option<String>,
    pub connection_name: Option<String>,
    /// The text matched when the label does not match (`searchText`).
    pub search_text: String,
    /// An external SQL file.
    pub file_path: Option<String>,
    /// A SQL Library file.
    pub sql_file_id: Option<String>,
    /// The sidebar row of a connection, database or schema (`findTreeNodeById`).
    pub node_id: Option<String>,
    /// The sort key of a SQL Library file in the empty-query list (`openedAt || updatedAt`).
    pub recency: String,
}

impl std::fmt::Debug for QuickOpenItem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Ids and the kind only: a label, a path or a file name is not logged.
        f.debug_struct("QuickOpenItem")
            .field("kind", &self.kind)
            .field("connection_id", &self.connection_id)
            .finish_non_exhaustive()
    }
}

impl QuickOpenItem {
    fn blank(id: String, kind: ItemKind, label: String) -> QuickOpenItem {
        QuickOpenItem {
            id,
            kind,
            label,
            description: None,
            connection_id: String::new(),
            database: None,
            schema: None,
            object_name: None,
            table_name: None,
            connection_name: None,
            search_text: String::new(),
            file_path: None,
            sql_file_id: None,
            node_id: None,
            recency: String::new(),
        }
    }

    /// `quickOpenItemKey` (`:322-327`): a relation is one item whatever tree or search produced it.
    pub fn dedupe_key(&self) -> String {
        match self.kind {
            ItemKind::Table | ItemKind::View | ItemKind::MaterializedView => format!(
                "{}:{}:{}:{}",
                self.connection_id,
                self.database.as_deref().unwrap_or(""),
                self.schema.as_deref().unwrap_or(""),
                self.table_name.as_deref().or(self.object_name.as_deref()).unwrap_or(&self.label)
            )
            .to_lowercase(),
            _ => self.id.to_lowercase(),
        }
    }
}

/// A saved connection as Quick Open reads it.
#[derive(Clone, PartialEq)]
pub struct ConnectionRef {
    pub id: String,
    pub name: String,
}

impl std::fmt::Debug for ConnectionRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConnectionRef").field("id", &self.id).finish()
    }
}

/// `description` of an object: `conn / database[ / schema]`.
fn object_description(connection: &str, database: &str, schema: Option<&str>) -> String {
    match schema.filter(|schema| !schema.is_empty()) {
        Some(schema) => format!("{connection} / {database} / {schema}"),
        None => format!("{connection} / {database}"),
    }
}

fn object_item(
    kind: ItemKind,
    connection: &ConnectionRef,
    database: &str,
    schema: Option<&str>,
    label: &str,
) -> QuickOpenItem {
    let schema_text = schema.unwrap_or("");
    let mut item = QuickOpenItem::blank(
        format!("{}-{}-{}-{}-{}", kind.id_prefix(), connection.id, database, schema_text, label),
        kind,
        label.to_string(),
    );
    item.description = Some(object_description(&connection.name, database, schema));
    item.connection_id = connection.id.clone();
    item.database = Some(database.to_string());
    item.schema = schema.filter(|schema| !schema.is_empty()).map(str::to_string);
    if kind == ItemKind::Table {
        item.table_name = Some(label.to_string());
    } else {
        item.object_name = Some(label.to_string());
    }
    item.connection_name = Some(connection.name.clone());
    item.search_text = format!("{} {} {} {}", connection.name, database, schema_text, label);
    item
}

/// `findConnectionTreeNode`: the connection's row, looked up recursively (it may sit under groups).
fn find_connection_node<'a>(nodes: &'a [TreeNode], connection_id: &str) -> Option<&'a TreeNode> {
    for node in nodes {
        if node.node_type.as_str() == "connection" && node.connection_id.as_deref() == Some(connection_id) {
            return Some(node);
        }
        if let Some(found) = node.children.as_deref().and_then(|children| find_connection_node(children, connection_id))
        {
            return Some(found);
        }
    }
    None
}

/// `allItems` (`:300-330`): every connection, then the databases, schemas, relations and routines
/// of each connection's loaded tree.
pub fn tree_items(connections: &[ConnectionRef], roots: &[TreeNode]) -> Vec<QuickOpenItem> {
    let mut items = Vec::new();
    for connection in connections {
        let mut item =
            QuickOpenItem::blank(format!("conn-{}", connection.id), ItemKind::Connection, connection.name.clone());
        item.connection_id = connection.id.clone();
        item.connection_name = Some(connection.name.clone());
        item.search_text = connection.name.clone();
        item.node_id = Some(
            find_connection_node(roots, &connection.id).map_or_else(|| connection.id.clone(), |node| node.id.clone()),
        );
        items.push(item);
    }
    for connection in connections {
        let top_level: Vec<&TreeNode> =
            roots.iter().filter(|node| node.connection_id.as_deref() == Some(connection.id.as_str())).collect();
        let nodes: Vec<&TreeNode> = match find_connection_node(roots, &connection.id) {
            Some(node) => node.children.as_deref().unwrap_or(&[]).iter().collect(),
            None => top_level,
        };
        collect_nodes(&nodes, connection, &mut items);
    }
    items
}

/// `processDatabaseTreeNodes`.
fn collect_nodes(nodes: &[&TreeNode], connection: &ConnectionRef, items: &mut Vec<QuickOpenItem>) {
    for node in nodes {
        let node_type = node.node_type.as_str();
        let database = node.database.as_deref().filter(|database| !database.is_empty());
        if let (true, Some(database)) = (node_type == "database", database) {
            let label = if node.label.is_empty() { database } else { node.label.as_str() };
            let mut item = QuickOpenItem::blank(
                format!("db-{}-{}", connection.id, database),
                ItemKind::Database,
                label.to_string(),
            );
            item.description = Some(connection.name.clone());
            item.connection_id = connection.id.clone();
            item.database = Some(database.to_string());
            item.connection_name = Some(connection.name.clone());
            item.search_text = format!("{} {}", connection.name, database);
            item.node_id = Some(node.id.clone());
            items.push(item);
        }
        if let (true, Some(database), Some(schema)) =
            (node_type == "schema", database, node.schema.as_deref().filter(|schema| !schema.is_empty()))
        {
            let label = if node.label.is_empty() { schema } else { node.label.as_str() };
            let mut item = QuickOpenItem::blank(
                format!("schema-{}-{}-{}", connection.id, database, schema),
                ItemKind::Schema,
                label.to_string(),
            );
            item.description = Some(format!("{} / {}", connection.name, database));
            item.connection_id = connection.id.clone();
            item.database = Some(database.to_string());
            item.schema = Some(schema.to_string());
            item.connection_name = Some(connection.name.clone());
            item.search_text = format!("{} {} {}", connection.name, database, schema);
            item.node_id = Some(node.id.clone());
            items.push(item);
        }
        if let (Some(kind), Some(database)) = (ItemKind::of_node(node_type), database) {
            if !node.label.is_empty() {
                items.push(object_item(kind, connection, database, node.schema.as_deref(), &node.label));
            }
        }
        if let Some(children) = node.children.as_deref() {
            let children: Vec<&TreeNode> = children.iter().collect();
            collect_nodes(&children, connection, items);
        }
    }
}

/// A saved SQL file as the items need it.
#[derive(Clone, PartialEq)]
pub struct LibraryFile {
    pub id: String,
    pub name: String,
    pub connection_id: String,
    pub opened_at: Option<String>,
    pub updated_at: String,
}

impl std::fmt::Debug for LibraryFile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LibraryFile").field("id", &self.id).field("connection_id", &self.connection_id).finish()
    }
}

/// `getConnectionLabel` (`:240-245`): the connection's name, `sqlLibrary.unassociated` for a file
/// without a connection and `sqlLibrary.deletedConnection` for one whose connection is gone (or has
/// no name).
pub fn connection_label(
    connection_id: &str,
    connections: &[ConnectionRef],
    unassociated: &str,
    deleted: &str,
) -> String {
    if connection_id.is_empty() {
        return unassociated.to_string();
    }
    match connections.iter().find(|connection| connection.id == connection_id) {
        Some(connection) if !connection.name.is_empty() => connection.name.clone(),
        _ => deleted.to_string(),
    }
}

/// `sqlLibraryAllItems`.
pub fn library_items(
    files: &[LibraryFile],
    connections: &[ConnectionRef],
    unassociated: &str,
    deleted: &str,
) -> Vec<QuickOpenItem> {
    files
        .iter()
        .map(|file| {
            let label = connection_label(&file.connection_id, connections, unassociated, deleted);
            let mut item =
                QuickOpenItem::blank(format!("sqllib-{}", file.id), ItemKind::SqlLibraryFile, file.name.clone());
            item.description = Some(label.clone());
            item.connection_id = file.connection_id.clone();
            item.connection_name = Some(label.clone());
            item.sql_file_id = Some(file.id.clone());
            item.search_text = format!("{} {}", file.name, label);
            item.recency =
                file.opened_at.clone().filter(|at| !at.is_empty()).unwrap_or_else(|| file.updated_at.clone());
            item
        })
        .collect()
}

/// `folderNameFromPath`: the last non-empty segment of a path, either separator.
pub fn folder_name_from_path(path: &str) -> String {
    let normalized = path.replace('\\', "/");
    normalized.split('/').rfind(|part| !part.is_empty()).map(str::to_string).unwrap_or_else(|| path.to_string())
}

/// One scanned file with the folder it was found under.
#[derive(Clone, PartialEq, Eq)]
pub struct SqlFileHit {
    pub name: String,
    pub path: String,
    /// `folderNameFromPath(folderPath)`.
    pub root_folder: String,
}

impl std::fmt::Debug for SqlFileHit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // A file name or a path is not logged.
        f.debug_struct("SqlFileHit").finish_non_exhaustive()
    }
}

/// The files of a scan tree, directories skipped (`collectSqlFileEntries`).
pub fn collect_sql_files(entries: &[dbx_app::sql_files::SqlFileEntry], root_folder: &str, out: &mut Vec<SqlFileHit>) {
    for entry in entries {
        if entry.is_dir {
            collect_sql_files(&entry.children, root_folder, out);
        } else {
            out.push(SqlFileHit {
                name: entry.name.clone(),
                path: entry.path.clone(),
                root_folder: root_folder.to_string(),
            });
        }
    }
}

/// External SQL file items (`:268-309`): the description is the top-level folder, with the parent
/// directory after a slash when it is another one.
pub fn sql_file_items(hits: &[SqlFileHit]) -> Vec<QuickOpenItem> {
    hits.iter()
        .map(|hit| {
            let normalized = hit.path.replace('\\', "/");
            let parent_dir = normalized.rsplit_once('/').map(|(parent, _)| parent.to_string()).unwrap_or_default();
            let parent_name = folder_name_from_path(if parent_dir.is_empty() { &hit.path } else { &parent_dir });
            let description = if parent_name == hit.root_folder {
                hit.root_folder.clone()
            } else {
                format!("{} / {}", hit.root_folder, parent_name)
            };
            let mut item = QuickOpenItem::blank(format!("sqlfile-{}", hit.path), ItemKind::SqlFile, hit.name.clone());
            item.description = Some(description);
            item.file_path = Some(hit.path.clone());
            item.search_text = format!("{} {} {}", hit.name, hit.root_folder, parent_name);
            item
        })
        .collect()
}

/// A table the remote search found.
#[derive(Clone, PartialEq, Eq)]
pub struct RemoteTable {
    pub name: String,
    pub schema: Option<String>,
    /// `view`, `materialized_view` or anything else (a table).
    pub table_type: String,
}

impl std::fmt::Debug for RemoteTable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // An object name is not logged.
        f.debug_struct("RemoteTable").field("table_type", &self.table_type).finish_non_exhaustive()
    }
}

/// `remoteTableItem` (`:495-510`): relation kinds only; every other type is a table.
pub fn remote_item(table: &RemoteTable, connection: &ConnectionRef, database: &str) -> QuickOpenItem {
    let kind = match table.table_type.as_str() {
        "view" => ItemKind::View,
        "materialized_view" => ItemKind::MaterializedView,
        _ => ItemKind::Table,
    };
    object_item(kind, connection, database, table.schema.as_deref(), &table.name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sidebar::node::NodeType;

    fn node(node_type: &str, label: &str) -> TreeNode {
        TreeNode::new(format!("{node_type}:{label}"), label, NodeType::parse(node_type))
    }

    fn connection(id: &str, name: &str) -> ConnectionRef {
        ConnectionRef { id: id.into(), name: name.into() }
    }

    /// `useQuickOpen.spec.ts:336-390`: a connection under a group is found recursively, and schemas
    /// and tables below databases are listed.
    #[test]
    fn indexes_objects_under_groups_databases_and_schemas() {
        let mut table = node("table", "users");
        table.database = Some("postgres".into());
        table.schema = Some("public".into());
        table.connection_id = Some("conn1".into());
        let mut schema = node("schema", "public");
        schema.database = Some("postgres".into());
        schema.schema = Some("public".into());
        schema.children = Some(vec![table]);
        let mut database = node("database", "postgres");
        database.database = Some("postgres".into());
        database.children = Some(vec![schema]);
        let mut conn = node("connection", "Grouped PG");
        conn.connection_id = Some("conn1".into());
        conn.children = Some(vec![database]);
        let mut group = node("connection-group", "Production");
        group.children = Some(vec![conn]);

        let items = tree_items(&[connection("conn1", "Grouped PG")], &[group]);
        let labels: Vec<_> = items.iter().map(|item| (item.kind, item.label.as_str())).collect();
        assert_eq!(
            labels,
            [
                (ItemKind::Connection, "Grouped PG"),
                (ItemKind::Database, "postgres"),
                (ItemKind::Schema, "public"),
                (ItemKind::Table, "users")
            ]
        );
        let users = &items[3];
        assert_eq!(users.description.as_deref(), Some("Grouped PG / postgres / public"));
        assert_eq!(users.id, "table-conn1-postgres-public-users");
        assert_eq!(users.search_text, "Grouped PG postgres public users");
        assert_eq!(items[2].description.as_deref(), Some("Grouped PG / postgres"));
    }

    /// Without a connection row, the top-level nodes of that connection are used.
    #[test]
    fn falls_back_to_top_level_nodes_of_the_connection() {
        let mut database = node("database", "UserDB");
        database.database = Some("UserDB".into());
        database.connection_id = Some("conn1".into());
        let items = tree_items(&[connection("conn1", "Prod")], &[database]);
        assert_eq!(items.len(), 2);
        assert_eq!(items[1].kind, ItemKind::Database);
        assert_eq!(items[1].description.as_deref(), Some("Prod"));
        assert_eq!(items[1].search_text, "Prod UserDB");
    }

    #[test]
    fn routines_views_and_sequences_carry_object_names() {
        let mut roots = Vec::new();
        for kind in ["view", "materialized_view", "procedure", "function", "sequence", "package", "package-body"] {
            let mut n = node(kind, "thing");
            n.connection_id = Some("c".into());
            n.database = Some("db".into());
            roots.push(n);
        }
        let items = tree_items(&[connection("c", "C")], &roots);
        let kinds: Vec<_> = items[1..].iter().map(|item| item.kind).collect();
        assert_eq!(
            kinds,
            [
                ItemKind::View,
                ItemKind::MaterializedView,
                ItemKind::Procedure,
                ItemKind::Function,
                ItemKind::Sequence,
                ItemKind::Package,
                ItemKind::PackageBody
            ]
        );
        assert!(items[1..]
            .iter()
            .all(|item| item.object_name.as_deref() == Some("thing") && item.table_name.is_none()));
        assert_eq!(items[2].id, "mview-c-db--thing");
        // A node without a database is not an object item.
        let mut orphan = node("table", "x");
        orphan.connection_id = Some("c".into());
        assert_eq!(tree_items(&[connection("c", "C")], &[orphan]).len(), 1);
    }

    /// `quickOpenItemKey`: a tree table and a remote one are the same relation.
    #[test]
    fn relations_dedupe_by_name_and_other_items_by_id() {
        let c = connection("c", "C");
        let remote =
            remote_item(&RemoteTable { name: "Users".into(), schema: None, table_type: "table".into() }, &c, "db");
        let mut table = node("table", "users");
        table.connection_id = Some("c".into());
        table.database = Some("db".into());
        let tree = tree_items(&[c], &[table]);
        assert_eq!(tree[1].dedupe_key(), remote.dedupe_key());
        assert_ne!(tree[0].dedupe_key(), tree[1].dedupe_key());
    }

    #[test]
    fn remote_types_other_than_views_are_tables() {
        let c = connection("c", "C");
        let kind = |ty: &str| {
            remote_item(&RemoteTable { name: "t".into(), schema: Some("s".into()), table_type: ty.into() }, &c, "db")
                .kind
        };
        assert_eq!(kind("view"), ItemKind::View);
        assert_eq!(kind("materialized_view"), ItemKind::MaterializedView);
        assert_eq!(kind("procedure"), ItemKind::Table);
        assert_eq!(kind("table"), ItemKind::Table);
    }

    /// `useQuickOpen.spec.ts:878-909`: deleted and unassociated libraries.
    #[test]
    fn library_files_label_their_connection() {
        let file = |id: &str, connection_id: &str| LibraryFile {
            id: id.into(),
            name: format!("{id}.sql"),
            connection_id: connection_id.into(),
            opened_at: None,
            updated_at: "2026-01-01".into(),
        };
        let items = library_items(
            &[file("a", "c1"), file("b", "gone"), file("c", "")],
            &[connection("c1", "Main")],
            "Unassociated",
            "Deleted",
        );
        let labels: Vec<_> = items.iter().map(|item| item.description.clone().unwrap()).collect();
        assert_eq!(labels, ["Main", "Deleted", "Unassociated"]);
        assert_eq!(items[0].search_text, "a.sql Main");
        assert_eq!(items[0].recency, "2026-01-01");
    }

    #[test]
    fn sql_files_describe_their_folder() {
        let hits = [
            SqlFileHit { name: "a.sql".into(), path: "/work/queries/a.sql".into(), root_folder: "queries".into() },
            SqlFileHit { name: "b.sql".into(), path: "/work/queries/old/b.sql".into(), root_folder: "queries".into() },
            SqlFileHit { name: "c.sql".into(), path: "C:\\work\\queries\\c.sql".into(), root_folder: "queries".into() },
        ];
        let items = sql_file_items(&hits);
        assert_eq!(items[0].description.as_deref(), Some("queries"));
        assert_eq!(items[1].description.as_deref(), Some("queries / old"));
        assert_eq!(items[2].description.as_deref(), Some("queries"));
        assert_eq!(items[0].search_text, "a.sql queries queries");
        assert_eq!(items[0].id, "sqlfile-/work/queries/a.sql");
        assert_eq!(folder_name_from_path("/a/b/"), "b");
        assert_eq!(folder_name_from_path("/"), "/");
    }
}
