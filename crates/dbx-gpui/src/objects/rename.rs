//! The pure half of the rename dialog (P3.2 Task 2): which object types rename, the live SQL preview
//! and the node the pin is replaced with.
//!
//! Vue: `SidebarTreeRuntimeHost.vue` (`RH`) `nodeRenameObjectType` `:2999-3006`,
//! `refreshRenameObjectPreviewSql` `:3074-3117`, `confirmRenameObject` `:3185-3224`;
//! `objectSourceEditor.ts:45-49` `supportsSourceBackedRoutineRename`.

use dbx_core::db::ObjectSourceKind;
use dbx_core::db_admin_sql::DatabaseObjectType;
use dbx_core::object_source_sql::supports_source_backed_routine_rename;

use super::ops::{build_sql, ObjectOp, OpTarget};
use crate::sidebar::node::{NodeType, TreeNode};

/// What the dialog shows under the input.
#[derive(Clone, Debug, PartialEq)]
pub enum RenamePreview {
    /// Nothing: a blank or unchanged name, or SQL that cannot be built (`renameObjectPreviewSql = ""`).
    Empty,
    /// `buildRenameObjectSql`.
    Sql(String),
    /// A routine renamed by recreating it from its source: only the placeholder comment shows.
    SourceBacked(String),
}

impl RenamePreview {
    /// The text to show, `None` when there is nothing to show.
    pub fn text(&self) -> Option<&str> {
        match self {
            RenamePreview::Empty => None,
            RenamePreview::Sql(text) | RenamePreview::SourceBacked(text) => Some(text),
        }
    }
}

/// `nodeRenameObjectType` (`RH:2999-3006`).
pub fn rename_object_type(node_type: &NodeType) -> Option<DatabaseObjectType> {
    match node_type {
        NodeType::Table => Some(DatabaseObjectType::Table),
        NodeType::View => Some(DatabaseObjectType::View),
        NodeType::MaterializedView => Some(DatabaseObjectType::MaterializedView),
        NodeType::Procedure => Some(DatabaseObjectType::Procedure),
        NodeType::Function => Some(DatabaseObjectType::Function),
        _ => None,
    }
}

/// The rename target type -> the source kind a routine rename loads (`PROCEDURE`, `FUNCTION`).
pub fn object_source_kind_for_rename(object_type: DatabaseObjectType) -> Option<ObjectSourceKind> {
    match object_type {
        DatabaseObjectType::Procedure => Some(ObjectSourceKind::Procedure),
        DatabaseObjectType::Function => Some(ObjectSourceKind::Function),
        _ => None,
    }
}

/// `supportsSourceBackedRoutineRename(currentDatabaseType(), objectType)` (`RH:3103`, `:3202`).
pub fn is_source_backed_rename(target: &OpTarget, object_type: DatabaseObjectType) -> bool {
    object_source_kind_for_rename(object_type)
        .is_some_and(|kind| supports_source_backed_routine_rename(Some(target.db_type), kind))
}

/// The `RENAME` op of `node` to `new_name` (`buildRenameObjectSql` options, `RH:3110-3116`):
/// `node.schema`, `node.label`.
pub fn rename_op(node: &TreeNode, new_name: &str) -> Option<ObjectOp> {
    Some(ObjectOp::Rename {
        object_type: rename_object_type(&node.node_type)?,
        schema: node.schema.clone(),
        old_name: node.label.clone(),
        new_name: new_name.to_string(),
    })
}

/// `refreshRenameObjectPreviewSql` for an object (`RH:3074-3117`): empty when the trimmed name is blank
/// or equal to the label, the placeholder for a source-backed routine, else the core SQL.
pub fn rename_preview(target: &OpTarget, node: &TreeNode, new_name: &str) -> RenamePreview {
    let new_name = new_name.trim();
    if new_name.is_empty() || new_name == node.label {
        return RenamePreview::Empty;
    }
    let Some(object_type) = rename_object_type(&node.node_type) else { return RenamePreview::Empty };
    if is_source_backed_rename(target, object_type) {
        let keyword = if object_type == DatabaseObjectType::Procedure { "PROCEDURE" } else { "FUNCTION" };
        return RenamePreview::SourceBacked(format!(
            "-- Recreate {keyword} from source, then drop the original object."
        ));
    }
    let Some(op) = rename_op(node, new_name) else { return RenamePreview::Empty };
    match build_sql(target, &op) {
        Ok(sql) => RenamePreview::Sql(sql),
        Err(_) => RenamePreview::Empty,
    }
}

/// `{ ...node, label: newName, objectName: newName, tableName: newName }` (`RH:3217`).
pub fn renamed_node(node: &TreeNode, new_name: &str) -> TreeNode {
    let mut renamed = node.clone();
    renamed.label = new_name.to_string();
    renamed.object_name = Some(new_name.to_string());
    renamed.table_name = Some(new_name.to_string());
    renamed
}

#[cfg(test)]
mod tests {
    use dbx_core::models::connection::DatabaseType;

    use super::*;

    fn target(db_type: DatabaseType) -> OpTarget {
        OpTarget { db_type, driver_profile: None, identifier_quote: None }
    }

    fn node(node_type: NodeType, label: &str) -> TreeNode {
        let mut node = TreeNode::new(format!("c1:db:{label}"), label, node_type);
        node.connection_id = Some("c1".into());
        node.database = Some("db".into());
        node
    }

    #[test]
    fn preview_is_empty_for_unchanged_or_blank_names() {
        let mysql = target(DatabaseType::Mysql);
        let users = node(NodeType::Table, "users");
        assert_eq!(rename_preview(&mysql, &users, ""), RenamePreview::Empty);
        assert_eq!(rename_preview(&mysql, &users, "   "), RenamePreview::Empty);
        assert_eq!(rename_preview(&mysql, &users, "users"), RenamePreview::Empty);
        assert_eq!(rename_preview(&mysql, &users, " users "), RenamePreview::Empty, "the name is trimmed first");
        // A changed name previews, trimmed.
        let RenamePreview::Sql(sql) = rename_preview(&mysql, &users, " people ") else { panic!("a preview") };
        assert!(sql.contains("people") && !sql.contains(" people "), "{sql}");
        // A node that does not rename has no preview.
        assert_eq!(rename_preview(&mysql, &node(NodeType::Event, "e"), "x"), RenamePreview::Empty);
    }

    #[test]
    fn postgres_function_rename_is_source_backed() {
        let postgres = target(DatabaseType::Postgres);
        let function = node(NodeType::Function, "f");
        assert_eq!(
            rename_preview(&postgres, &function, "g"),
            RenamePreview::SourceBacked("-- Recreate FUNCTION from source, then drop the original object.".into())
        );
        let procedure = node(NodeType::Procedure, "p");
        assert_eq!(
            rename_preview(&postgres, &procedure, "q"),
            RenamePreview::SourceBacked("-- Recreate PROCEDURE from source, then drop the original object.".into())
        );
        // SQL Server renames routines with `sp_rename`, not from source.
        let sql_server = target(DatabaseType::SqlServer);
        assert!(!is_source_backed_rename(&sql_server, DatabaseObjectType::Function));
        assert!(matches!(rename_preview(&sql_server, &function, "g"), RenamePreview::Sql(_)));
        // Tables and views are never source-backed.
        assert!(!is_source_backed_rename(&postgres, DatabaseObjectType::Table));
    }

    #[test]
    fn mysql_view_rename_previews_core_sql() {
        let mysql = target(DatabaseType::Mysql);
        let mut view = node(NodeType::View, "v_old");
        view.schema = Some("shop".into());
        let preview = rename_preview(&mysql, &view, "v_new");
        let expected = build_sql(
            &mysql,
            &ObjectOp::Rename {
                object_type: DatabaseObjectType::View,
                schema: Some("shop".into()),
                old_name: "v_old".into(),
                new_name: "v_new".into(),
            },
        )
        .expect("MySQL renames a view");
        assert!(expected.starts_with("RENAME TABLE"), "{expected}");
        assert_eq!(preview, RenamePreview::Sql(expected));
    }

    #[test]
    fn renamed_node_updates_label_object_name_and_table_name() {
        let mut table = node(NodeType::Table, "users");
        table.table_name = Some("users".into());
        table.schema = Some("public".into());
        let renamed = renamed_node(&table, "people");
        assert_eq!(renamed.label, "people");
        assert_eq!(renamed.object_name.as_deref(), Some("people"));
        assert_eq!(renamed.table_name.as_deref(), Some("people"));
        // Everything else stays, the id included (the pin is keyed by the tree, `replacePinnedTreeNode`).
        assert_eq!((renamed.id.as_str(), renamed.schema.as_deref()), (table.id.as_str(), Some("public")));
    }

    #[test]
    fn rename_types_and_source_kinds_match_vue() {
        assert_eq!(rename_object_type(&NodeType::Table), Some(DatabaseObjectType::Table));
        assert_eq!(rename_object_type(&NodeType::MaterializedView), Some(DatabaseObjectType::MaterializedView));
        assert_eq!(rename_object_type(&NodeType::Event), None);
        assert_eq!(rename_object_type(&NodeType::Database), None);
        assert_eq!(object_source_kind_for_rename(DatabaseObjectType::Procedure), Some(ObjectSourceKind::Procedure));
        assert_eq!(object_source_kind_for_rename(DatabaseObjectType::Function), Some(ObjectSourceKind::Function));
        assert_eq!(object_source_kind_for_rename(DatabaseObjectType::View), None);
    }
}
