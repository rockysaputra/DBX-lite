//! Edit Structure and Create Table (P3.4 Task 9, R8): the sidebar rows hand the node to
//! [`structure_request_for_node`] and open the structure tab (`TR:152-170`, `RH:4473-4483`). Nothing
//! runs against the database here; the tab's editor loads and applies on its own.
//!
//! The query editor's context menu reaches the same tab through [`editor_structure_request`]
//! (`App.vue:2534-2539`) and the View DDL hook through [`editor_ddl_request`] (`App.vue:2527-2532`).

use gpui_kit::{Context, Window};

use crate::editor::context_menu::ObjectTarget;
use crate::objects::sidebar::{structure_request_for_node, ObjectAction};
use crate::query::executor::QueryTarget;
use crate::sidebar::node::TreeNode;
use crate::structure_editor::ddl_hook::ViewDdlRequest;
use crate::structure_editor::tab::StructureTabRequest;
use crate::workspace::Workspace;

impl Workspace {
    /// `openStructureEditor` / `createTable`: a node that maps to no request does nothing.
    pub(super) fn run_structure_action(
        &mut self,
        action: ObjectAction,
        node: TreeNode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(request) = structure_request_for_node(&node, action) {
            self.open_table_structure(request, window, cx);
        }
    }
}

/// `tableTargetFromActiveTab` for a structured target (`App.vue:2452-2466`): the target's database and
/// schema, the tab's where it has none, and the tab's catalog.
fn editor_target(target: &ObjectTarget, tab: &QueryTarget) -> Option<(String, Option<String>, String)> {
    if target.name.is_empty() {
        return None;
    }
    let database = if target.database.is_empty() { tab.database.clone() } else { target.database.clone() };
    let schema = target.schema.clone().filter(|schema| !schema.is_empty()).or_else(|| tab.schema.clone());
    Some((database, schema, target.name.clone()))
}

/// The object kinds `sqlObjectNavigationSourceKind` maps to a source (`sqlNavigation.ts:234-252`): they
/// are not tables.
fn is_source_kind(kind: Option<&str>) -> bool {
    matches!(kind, Some("view" | "materialized_view" | "procedure" | "function" | "package" | "trigger"))
}

/// `onEditTableStructure` (`App.vue:2534-2539`): the structure tab of the table under the pointer.
/// View-like objects stay out of the table editor even if a stale menu dispatches the event.
pub fn editor_structure_request(
    connection_id: &str,
    target: &ObjectTarget,
    tab: &QueryTarget,
) -> Option<StructureTabRequest> {
    if is_source_kind(target.kind.as_deref()) {
        return None;
    }
    let (database, schema, table_name) = editor_target(target, tab)?;
    Some(StructureTabRequest {
        connection_id: connection_id.to_owned(),
        database,
        schema,
        catalog: tab.catalog.clone(),
        table_name,
        initial_tab: None,
        initial_target: None,
    })
}

/// `onViewTableDdl` (`App.vue:2527-2532`): the relation's DDL; routines and triggers are not offered
/// a DDL view by the menu, so they map to nothing.
pub fn editor_ddl_request(connection_id: &str, target: &ObjectTarget, tab: &QueryTarget) -> Option<ViewDdlRequest> {
    let object_type = match target.kind.as_deref() {
        None | Some("table") => "TABLE",
        Some("view") => "VIEW",
        Some("materialized_view") => "MATERIALIZED_VIEW",
        Some(_) => return None,
    };
    let (database, schema, name) = editor_target(target, tab)?;
    Some(ViewDdlRequest {
        connection_id: connection_id.to_owned(),
        database,
        schema,
        catalog: tab.catalog.clone(),
        name,
        object_type: object_type.to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tab() -> QueryTarget {
        QueryTarget {
            connection_id: "c1".into(),
            database: "app".into(),
            schema: Some("public".into()),
            catalog: Some("cat".into()),
        }
    }

    fn target(kind: Option<&str>, schema: Option<&str>) -> ObjectTarget {
        ObjectTarget {
            name: "users".into(),
            database: String::new(),
            schema: schema.map(str::to_owned),
            kind: kind.map(str::to_owned),
        }
    }

    /// `APP:2536`: a view-like object never opens the table editor.
    #[test]
    fn editor_menu_edit_structure_refuses_views() {
        for kind in ["view", "materialized_view", "procedure", "function", "package", "trigger"] {
            assert!(editor_structure_request("c1", &target(Some(kind), None), &tab()).is_none(), "{kind}");
        }
        let request = editor_structure_request("c1", &target(Some("table"), Some("sales")), &tab()).unwrap();
        // The target's schema wins, the tab supplies the database and the catalog.
        assert_eq!(
            (request.database.as_str(), request.schema.as_deref(), request.catalog.as_deref()),
            ("app", Some("sales"), Some("cat"))
        );
        assert_eq!((request.table_name.as_str(), request.connection_id.as_str()), ("users", "c1"));
        let fallback = editor_structure_request("c1", &target(None, None), &tab()).unwrap();
        assert_eq!(fallback.schema.as_deref(), Some("public"));
        let mut blank = target(None, None);
        blank.name.clear();
        assert!(editor_structure_request("c1", &blank, &tab()).is_none());
    }

    #[test]
    fn editor_menu_view_ddl_maps_the_relation_kind() {
        let kinds = [(None, "TABLE"), (Some("view"), "VIEW"), (Some("materialized_view"), "MATERIALIZED_VIEW")];
        for (kind, expected) in kinds {
            assert_eq!(editor_ddl_request("c1", &target(kind, None), &tab()).unwrap().object_type, expected);
        }
        assert!(editor_ddl_request("c1", &target(Some("procedure"), None), &tab()).is_none());
    }
}
