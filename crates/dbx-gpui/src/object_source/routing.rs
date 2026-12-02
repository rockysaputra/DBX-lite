//! Where an object's source opens and which object it is (plan P3.5 Task 7): the `routineSourceOpenMode`
//! setting, the source kind and target of a sidebar node, and the target of the query editor's
//! context menu.
//!
//! Vue: `lib/sidebar/treeNodeClick.ts` ("TNC") `:77-118`, `SidebarTreeRuntimeHost.vue` ("RH")
//! `:2496-2507`, `ConnectionTree.vue` ("CT") `:2719-2734`, `App.vue` ("APP") `:2541-2551`.

use dbx_core::db::ObjectSourceKind;

use super::service::ObjectSourceTarget;
use crate::editor::context_menu::ObjectTarget;
use crate::settings::editor::EditorSettingsView;
use crate::sidebar::node::{NodeType, TreeNode};

/// `settingsStore.editorSettings.routineSourceOpenMode` (`SST:1543`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceOpenMode {
    QueryTab,
    Dialog,
}

impl SourceOpenMode {
    /// `query-tab` unless the setting says `dialog` (also without any settings).
    pub fn from_settings(view: Option<&EditorSettingsView>) -> Self {
        match view.map(EditorSettingsView::routine_source_open_mode).as_deref() {
            Some("dialog") => SourceOpenMode::Dialog,
            _ => SourceOpenMode::QueryTab,
        }
    }
}

/// `objectSourceKindForTreeNode` (`TNC:77-91`).
pub fn object_source_kind_for_node_type(t: &NodeType) -> Option<ObjectSourceKind> {
    Some(match t.as_str() {
        "view" => ObjectSourceKind::View,
        "materialized_view" => ObjectSourceKind::MaterializedView,
        "procedure" => ObjectSourceKind::Procedure,
        "function" => ObjectSourceKind::Function,
        "trigger" => ObjectSourceKind::Trigger,
        "event" => ObjectSourceKind::Event,
        "sequence" => ObjectSourceKind::Sequence,
        "synonym" => ObjectSourceKind::Synonym,
        "job" => ObjectSourceKind::Job,
        "package" => ObjectSourceKind::Package,
        "package-body" => ObjectSourceKind::PackageBody,
        "type" => ObjectSourceKind::Type,
        "type-body" => ObjectSourceKind::TypeBody,
        _ => return None,
    })
}

/// A JS `a || b` over optional strings: an empty string counts as missing.
fn non_empty(value: Option<&String>) -> Option<String> {
    value.filter(|value| !value.is_empty()).cloned()
}

fn extra_str(node: &TreeNode, key: &str) -> Option<String> {
    non_empty(node.extra.get(key).and_then(|value| value.as_str()).map(str::to_string).as_ref())
}

/// `objectSourceTargetForTreeNode` (`TNC:101-118`) with the guards of `openObjectSourceDialog`
/// (`RH:2498-2507`): `None` without a connection or a database, for a TYPE / TYPE_BODY where the
/// connection's effective type has no type source (only Xugu, `supportsTypeObjectSource`), and for a
/// node that is no source object. A procedure or function of a package opens its package (name
/// `parentName`, schema `parentSchema || schema`). `relation_name` is `node.tableName` (`CT:2726`),
/// the trigger's table.
pub fn source_target_for_node(node: &TreeNode, effective_type: Option<&str>) -> Option<ObjectSourceTarget> {
    let connection_id = non_empty(node.connection_id.as_ref())?;
    let database = non_empty(node.database.as_ref())?;
    if matches!(node.node_type, NodeType::Type | NodeType::TypeBody) && effective_type != Some("xugu") {
        return None;
    }
    let signature = extra_str(node, "signature");
    let (name, schema, object_type) = if matches!(node.node_type, NodeType::Procedure | NodeType::Function)
        && extra_str(node, "parentType").as_deref() == Some("package")
        && extra_str(node, "parentName").is_some()
    {
        (
            extra_str(node, "parentName")?,
            extra_str(node, "parentSchema").or_else(|| non_empty(node.schema.as_ref())),
            ObjectSourceKind::Package,
        )
    } else {
        let object_type = object_source_kind_for_node_type(&node.node_type)?;
        (
            non_empty(node.object_name.as_ref()).unwrap_or_else(|| node.label.clone()),
            non_empty(node.schema.as_ref()),
            object_type,
        )
    };
    Some(ObjectSourceTarget {
        connection_id,
        database,
        catalog: non_empty(node.catalog.as_ref()),
        schema,
        name,
        object_type,
        signature,
        relation_name: non_empty(node.table_name.as_ref()),
    })
}

/// `onOpenObjectSource` (`APP:2541-2551`, `sqlObjectNavigationSourceKind`): the editor's Edit View and
/// View Source rows are on views and materialized views only. The schema is the object's, else the
/// tab's, else the database (`sqlObjectNavigationSourceSchema(.., target.schema || target.database)`);
/// `target.database` is already the tab's where the menu gave none (the caller fills it). `None` for a
/// blank name or database, or any other kind (R14: no Oracle case normalisation).
pub fn source_target_for_editor(
    target: &ObjectTarget,
    connection_id: &str,
    catalog: Option<&str>,
) -> Option<ObjectSourceTarget> {
    if target.name.is_empty() || target.database.is_empty() {
        return None;
    }
    let object_type = match target.kind.as_deref() {
        Some("view") => ObjectSourceKind::View,
        Some("materialized_view") => ObjectSourceKind::MaterializedView,
        _ => return None,
    };
    Some(ObjectSourceTarget {
        connection_id: connection_id.to_string(),
        database: target.database.clone(),
        catalog: catalog.filter(|catalog| !catalog.is_empty()).map(str::to_string),
        schema: non_empty(target.schema.as_ref()).or_else(|| Some(target.database.clone())),
        name: target.name.clone(),
        object_type,
        signature: None,
        relation_name: None,
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn node(t: &str) -> TreeNode {
        let mut node = TreeNode::new(format!("c1:app:{t}"), "thing", NodeType::parse(t));
        node.connection_id = Some("c1".into());
        node.database = Some("app".into());
        node.schema = Some("public".into());
        node
    }

    /// All 13 rows of `objectSourceKindForTreeNode` (`TNC:77-91`), and `None` for anything else.
    #[test]
    fn node_kinds_match_vue() {
        let rows = [
            ("view", ObjectSourceKind::View),
            ("materialized_view", ObjectSourceKind::MaterializedView),
            ("procedure", ObjectSourceKind::Procedure),
            ("function", ObjectSourceKind::Function),
            ("trigger", ObjectSourceKind::Trigger),
            ("event", ObjectSourceKind::Event),
            ("sequence", ObjectSourceKind::Sequence),
            ("synonym", ObjectSourceKind::Synonym),
            ("job", ObjectSourceKind::Job),
            ("package", ObjectSourceKind::Package),
            ("package-body", ObjectSourceKind::PackageBody),
            ("type", ObjectSourceKind::Type),
            ("type-body", ObjectSourceKind::TypeBody),
        ];
        for (t, kind) in rows {
            assert_eq!(object_source_kind_for_node_type(&NodeType::parse(t)), Some(kind), "{t}");
        }
        for t in ["table", "column", "database", "group-views", "extension"] {
            assert_eq!(object_source_kind_for_node_type(&NodeType::parse(t)), None, "{t}");
        }
    }

    /// `TNC:93-100`: the name is `objectName || label`; an empty `objectName` falls back.
    #[test]
    fn plain_node_targets_itself() {
        let mut view = node("view");
        let target = source_target_for_node(&view, Some("postgres")).unwrap();
        assert_eq!(
            (target.name.as_str(), target.schema.as_deref(), target.object_type.clone()),
            ("thing", Some("public"), ObjectSourceKind::View)
        );
        assert_eq!((target.connection_id.as_str(), target.database.as_str()), ("c1", "app"));
        view.object_name = Some(String::new());
        assert_eq!(source_target_for_node(&view, None).unwrap().name, "thing");
        view.object_name = Some("v_users".into());
        assert_eq!(source_target_for_node(&view, None).unwrap().name, "v_users");
    }

    /// Review Focus 4: a package member opens its package (`TNC:101-108`).
    #[test]
    fn package_member_targets_its_package() {
        let mut member = node("procedure");
        member.extra.insert("parentType".into(), json!("package"));
        member.extra.insert("parentName".into(), json!("payroll"));
        member.extra.insert("parentSchema".into(), json!("hr"));
        member.extra.insert("signature".into(), json!("integer"));
        let target = source_target_for_node(&member, Some("oracle")).unwrap();
        assert_eq!(
            (target.name.as_str(), target.schema.as_deref(), target.object_type.clone(), target.signature.as_deref()),
            ("payroll", Some("hr"), ObjectSourceKind::Package, Some("integer"))
        );
        // `parentSchema || schema`.
        member.extra.insert("parentSchema".into(), json!(""));
        assert_eq!(source_target_for_node(&member, None).unwrap().schema.as_deref(), Some("public"));
        // A member of something that is not a package keeps its own source.
        member.extra.insert("parentType".into(), json!("type"));
        let own = source_target_for_node(&member, None).unwrap();
        assert_eq!((own.name.as_str(), own.object_type), ("thing", ObjectSourceKind::Procedure));
    }

    /// Review Focus 4: TYPE / TYPE_BODY only where the type has a source (`RH:2501-2503`).
    #[test]
    fn type_source_only_where_supported() {
        for t in ["type", "type-body"] {
            assert!(source_target_for_node(&node(t), Some("postgres")).is_none(), "{t}");
            assert!(source_target_for_node(&node(t), None).is_none(), "{t}");
            assert!(source_target_for_node(&node(t), Some("xugu")).is_some(), "{t}");
        }
    }

    #[test]
    fn trigger_target_carries_relation_name() {
        let mut trigger = node("trigger");
        trigger.table_name = Some("orders".into());
        let target = source_target_for_node(&trigger, Some("postgres")).unwrap();
        assert_eq!(target.relation_name.as_deref(), Some("orders"));
        assert_eq!(target.object_type, ObjectSourceKind::Trigger);
    }

    #[test]
    fn node_without_connection_or_database_has_no_target() {
        let mut view = node("view");
        view.database = None;
        assert!(source_target_for_node(&view, None).is_none());
        let mut view = node("view");
        view.connection_id = Some(String::new());
        assert!(source_target_for_node(&view, None).is_none());
        assert!(source_target_for_node(&node("table"), None).is_none());
    }

    #[test]
    fn open_mode_defaults_to_query_tab() {
        assert_eq!(SourceOpenMode::from_settings(None), SourceOpenMode::QueryTab);
        let mut view = EditorSettingsView::defaults();
        assert_eq!(SourceOpenMode::from_settings(Some(&view)), SourceOpenMode::QueryTab);
        view.set_raw("routineSourceOpenMode", json!("dialog"));
        assert_eq!(SourceOpenMode::from_settings(Some(&view)), SourceOpenMode::Dialog);
        view.set_raw("routineSourceOpenMode", json!("bogus"));
        assert_eq!(SourceOpenMode::from_settings(Some(&view)), SourceOpenMode::QueryTab);
    }

    /// `sqlObjectNavigationSourceKind`: views and materialized views only; the schema falls back to the
    /// database.
    #[test]
    fn editor_target_maps_view_kinds_only() {
        let target = |kind: Option<&str>, schema: Option<&str>| ObjectTarget {
            name: "v1".into(),
            database: "app".into(),
            schema: schema.map(str::to_string),
            kind: kind.map(str::to_string),
        };
        let view = source_target_for_editor(&target(Some("view"), Some("sales")), "c1", Some("cat")).unwrap();
        assert_eq!(
            (view.object_type.clone(), view.schema.as_deref(), view.catalog.as_deref(), view.name.as_str()),
            (ObjectSourceKind::View, Some("sales"), Some("cat"), "v1")
        );
        let matview = source_target_for_editor(&target(Some("materialized_view"), None), "c1", None).unwrap();
        assert_eq!((matview.object_type, matview.schema.as_deref()), (ObjectSourceKind::MaterializedView, Some("app")));
        for kind in [None, Some("table"), Some("procedure"), Some("trigger")] {
            assert!(source_target_for_editor(&target(kind, None), "c1", None).is_none(), "{kind:?}");
        }
        let mut blank = target(Some("view"), None);
        blank.name.clear();
        assert!(source_target_for_editor(&blank, "c1", None).is_none());
    }
}
