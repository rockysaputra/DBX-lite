//! Typed accessors over `tables_generated.rs`, the data `scripts/gpui/sidebar-parity.mjs` reads
//! from the real Vue modules:
//! - folders: `groupDefs` and `buildObjectGroupPlaceholderNodes` (lib/table/tableTree.ts:717-834),
//!   `sidebarObjectKindsForDatabase` and `normalizeSidebarObjectKind`
//!   (lib/database/databaseObjectCapabilities.ts:169-172, 209-226);
//! - tree modes: the manifest trait sets (databaseFeatureSupport.ts), `jdbcDialect.ts:19,104,211`;
//! - `getTableMetadataCapabilities` (lib/table/tableMetadataCapabilities.ts:130),
//!   `connectionSupportsDatabaseUserAdmin` (lib/database/databaseUserAdmin.ts:823);
//! - leaf and pin sets (lib/sidebar/sidebarTreeItemLayout.ts:3-69, 168-184);
//! - the row icon table, TreeItem.vue `getIconInfo` (TI:237-418), with Tailwind v4 colours in sRGB.

use std::collections::HashMap;
use std::sync::OnceLock;

use dbx_core::models::connection::ConnectionConfig;

use super::node::{NodeType, TreeNode};
use super::tables_generated as generated;
use crate::connections::rules;
use crate::icons::IconName;

/// `SIDEBAR_INDENT_DEFAULT_PX` (sidebarTreeItemLayout.ts:73).
pub const SIDEBAR_INDENT_DEFAULT: f32 = generated::SIDEBAR_INDENT_DEFAULT_PX;
/// `SIDEBAR_FONT_SIZE_DEFAULT` (stores/settingsStore.ts:666).
pub const SIDEBAR_FONT_SIZE_DEFAULT: f32 = 14.;
/// `SIDEBAR_TREE_ROW_HEIGHT` (composables/useFlatTree.ts:3).
pub const SIDEBAR_TREE_ROW_HEIGHT: f32 = generated::SIDEBAR_TREE_ROW_HEIGHT_PX;
/// `SCHEMA_TREE_CACHE_TTL_MS` (lib/metadata/schemaTreeCache.ts).
pub const SCHEMA_TREE_CACHE_TTL_MS: u64 = generated::SCHEMA_TREE_CACHE_TTL_MS;

/// One `groupDefs` entry: an object folder under a database or schema.
#[derive(Clone, Debug, PartialEq)]
pub struct FolderDef {
    pub node_type: NodeType,
    /// i18n key of the folder label (`tree.tables`).
    pub label_key: &'static str,
    /// Appended to the parent id after `:` (`__tables`).
    pub id_suffix: &'static str,
    /// Object kinds the folder lists (`TABLE`, `PACKAGE` + `PACKAGE_BODY`, …).
    pub kinds: &'static [&'static str],
    /// Shown only when a driver profile overrides it (Dolt system tables).
    pub profile_only: bool,
}

/// `groupDefs`, in order.
pub fn folder_defs() -> &'static [FolderDef] {
    static DEFS: OnceLock<Vec<FolderDef>> = OnceLock::new();
    DEFS.get_or_init(|| {
        generated::FOLDER_DEFS
            .iter()
            .map(|&(node_type, label_key, id_suffix, kinds, profile_only)| FolderDef {
                node_type: NodeType::parse(node_type),
                label_key,
                id_suffix,
                kinds,
                profile_only,
            })
            .collect()
    })
}

/// `sidebarObjectKindsForDatabase`: the manifest kinds, `ROUTINE_OBJECTS` for a type the manifest
/// does not list, `TABLE_VIEW_OBJECTS` without a type.
pub fn sidebar_object_kinds(db_type: Option<&str>) -> &'static [&'static str] {
    let Some(db_type) = db_type.filter(|t| !t.is_empty()) else {
        return generated::NO_TYPE_OBJECTS;
    };
    generated::DATABASE_TYPE_OBJECTS
        .iter()
        .find(|(t, _)| *t == db_type)
        .map_or(generated::UNKNOWN_TYPE_OBJECTS, |(_, kinds)| kinds)
}

/// `normalizeSidebarObjectKind` (databaseObjectCapabilities.ts:209-226).
pub fn normalize_sidebar_object_kind(value: &str) -> &'static str {
    let upper = value.to_uppercase();
    let mut normalized = String::with_capacity(upper.len());
    let mut in_run = false;
    for c in upper.chars() {
        // `/[\s-]+/g` → `_`
        if c == '-' || crate::connections::js::is_js_whitespace(c) {
            if !in_run {
                normalized.push('_');
            }
            in_run = true;
        } else {
            normalized.push(c);
            in_run = false;
        }
    }
    for (needle, kind) in [
        ("PACKAGE_BODY", "PACKAGE_BODY"),
        ("TYPE_BODY", "TYPE_BODY"),
        ("PACKAGE", "PACKAGE"),
        ("TRIGGER", "TRIGGER"),
        ("EVENT", "EVENT"),
        ("TYPE", "TYPE"),
        ("MATERIALIZED_VIEW", "MATERIALIZED_VIEW"),
    ] {
        if normalized.contains(needle) {
            return kind;
        }
    }
    for (needle, kind) in [
        ("VIEW", "VIEW"),
        ("SEQ", "SEQUENCE"),
        ("SYNONYM", "SYNONYM"),
        ("JOB", "JOB"),
        ("PROC", "PROCEDURE"),
        ("FUNC", "FUNCTION"),
    ] {
        if upper.contains(needle) {
            return kind;
        }
    }
    "TABLE"
}

/// `buildObjectGroupPlaceholderNodes` without `groupOverrides`: one folder per `groupDefs` entry
/// that lists one of `kinds`, profile-only folders left out.
pub fn folder_placeholders(
    parent_id: &str,
    connection_id: &str,
    database: &str,
    schema: Option<&str>,
    kinds: &[&str],
) -> Vec<TreeNode> {
    folder_defs()
        .iter()
        .filter(|def| !def.profile_only && def.kinds.iter().any(|kind| kinds.contains(kind)))
        .map(|def| TreeNode {
            connection_id: Some(connection_id.to_string()),
            database: Some(database.to_string()),
            schema: schema.map(str::to_string),
            is_expanded: Some(false),
            children: Some(Vec::new()),
            ..TreeNode::new(format!("{parent_id}:{}", def.id_suffix), def.label_key, def.node_type.clone())
        })
        .collect()
}

/// `shouldIncludeDefaultDatabaseNode` (lib/database/databaseTree.ts:6-8): a MySQL server that
/// reports a blank database name still gets the default database row.
pub fn should_include_default_database_node(db_type: &str, database_names: &[&str]) -> bool {
    db_type == "mysql" && database_names.iter().any(|name| crate::connections::js::trim(name).is_empty())
}

pub fn trait_set(name: &str) -> &'static [&'static str] {
    generated::TRAIT_SETS
        .iter()
        .find(|(set, _)| *set == name)
        .map(|(_, types)| *types)
        .unwrap_or_else(|| panic!("trait set {name}"))
}

/// `isSchemaAware`.
pub fn is_schema_aware(db_type: &str) -> bool {
    trait_set("SCHEMA_AWARE_TYPES").contains(&db_type)
}

/// `isSingleDatabase`.
pub fn is_single_database(db_type: &str) -> bool {
    trait_set("SINGLE_DATABASE_TYPES").contains(&db_type)
}

/// `supportsDatabaseSchemaQualifier` (databaseFeatureSupport.ts:11): `database.schema.table` names.
pub fn supports_database_schema_qualifier(db_type: &str) -> bool {
    trait_set("DATABASE_SCHEMA_QUALIFIED_TYPES").contains(&db_type)
}

/// `usesDatabaseObjectTreeMode(dbType)` (databaseFeatureSupport.ts:67) on a raw db type.
pub fn uses_database_object_tree_type(db_type: &str) -> bool {
    trait_set("DATABASE_OBJECT_TREE_TYPES").contains(&db_type)
}

/// `usesTreeSchemaMode` (databaseFeatureSupport.ts:57): schemas sit under each database.
pub fn uses_tree_schema_mode(db_type: &str) -> bool {
    trait_set("TREE_SCHEMA_TYPES").contains(&db_type)
}

/// `connectionUsesDatabaseObjectTreeMode` (jdbcDialect.ts:211-223): object folders sit directly
/// under each database (generic JDBC without a schema-tree dialect).
pub fn uses_database_object_tree_mode(config: &ConnectionConfig) -> bool {
    let object_tree = |db_type: &str| trait_set("DATABASE_OBJECT_TREE_TYPES").contains(&db_type);
    if config.db_type.as_str() != "jdbc" {
        return object_tree(rules::effective_database_type(config));
    }
    if rules::connection_uses_connection_root_schema_mode(config) {
        return false;
    }
    match rules::infer_jdbc_dialect(config) {
        None => true,
        Some("hive" | "trino" | "tdengine") => false,
        Some("databend") => true,
        Some(dialect) => !uses_tree_schema_mode(dialect),
    }
}

/// `CONNECTION_ROOT_SCHEMA_TYPES` (jdbcDialect.ts:19): schemas sit directly under the connection,
/// with no database level. For a saved connection use
/// [`rules::connection_uses_connection_root_schema_mode`], which also infers generic JDBC.
pub fn uses_connection_root_schemas(db_type: &str) -> bool {
    generated::CONNECTION_ROOT_SCHEMA_TYPES.contains(&db_type)
}

/// `TableMetadataCapabilities`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TableMetadataCapabilities {
    pub columns: bool,
    pub indexes: bool,
    pub foreign_keys: bool,
    pub constraints: bool,
    pub triggers: bool,
    pub ddl: bool,
}

/// `getTableMetadataCapabilities`: the per-type overrides over the defaults.
pub fn table_metadata_capabilities(db_type: &str) -> TableMetadataCapabilities {
    let [columns, indexes, foreign_keys, constraints, triggers, ddl] = generated::TABLE_METADATA_CAPABILITIES
        .iter()
        .find(|(t, _)| *t == db_type)
        .map_or(generated::DEFAULT_TABLE_METADATA_CAPABILITIES, |(_, caps)| *caps);
    TableMetadataCapabilities { columns, indexes, foreign_keys, constraints, triggers, ddl }
}

/// `connectionSupportsDatabaseUserAdmin`: whether the connection gets a `user-admin` node
/// (CS:1746-1758). Decided on the effective type (GBase 8a → mysql, MySQL + Doris profile → doris).
pub fn supports_user_admin(config: &ConnectionConfig) -> bool {
    generated::USER_ADMIN_TYPES.contains(&rules::effective_database_type(config))
}

/// One context-menu gate of `tables_generated::MENU_CAPS`: whether the Vue predicate named `flag`
/// (`eff.*` by effective db type, `raw.*` by `config.db_type`) holds for `db_type`.
pub fn menu_cap(flag: &str, db_type: &str) -> bool {
    generated::MENU_CAPS.iter().any(|(name, types)| *name == flag && types.contains(&db_type))
}

/// `supportsTransfer(db_type)` (databaseFeatureSupport.ts:217-219, the manifest's `dataTransfer`): the
/// table clipboard's transfer gate on both sides (RH:1263) and P3.9's transfer type filter. Keyed by
/// `config.db_type`.
pub fn supports_data_transfer(db_type: &str) -> bool {
    menu_cap("raw.dataTransfer", db_type)
}

/// `!canTreeNodeExpand`.
pub fn is_leaf_type(t: &NodeType) -> bool {
    generated::LEAF_TYPES.contains(&t.as_str())
}

/// `canTreeNodePin`.
pub fn is_pinnable(t: &NodeType) -> bool {
    generated::PINNABLE_TYPES.contains(&t.as_str())
}

/// An sRGB colour.
pub type Rgb8 = [u8; 3];

/// A row icon colour: a Tailwind palette colour, or a theme token resolved at render time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IconColor {
    Rgb(Rgb8),
    /// `text-muted-foreground`
    MutedForeground,
    /// `text-primary`
    Primary,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IconInfo {
    /// The icon for the requested expanded state.
    pub icon: IconName,
    pub color: IconColor,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TreeIcon {
    /// A connection row: the connection's `DatabaseIcon` (TI:1551,
    /// `database_icon::connection_icon_type(db_type, driver_profile)`).
    Database,
    Lucide(IconInfo),
}

/// A Tailwind v4 palette colour by name (`amber-500`).
pub fn palette(name: &str) -> Option<Rgb8> {
    generated::PALETTE.iter().find(|(n, _)| *n == name).map(|(_, rgb)| *rgb)
}

/// A bundled Lucide icon by its file name (`folder-open`).
pub fn icon_by_name(name: &str) -> Option<IconName> {
    static BY_NAME: OnceLock<HashMap<&'static str, IconName>> = OnceLock::new();
    BY_NAME
        .get_or_init(|| {
            IconName::ALL
                .iter()
                .map(|icon| (icon.path().trim_start_matches("icons/lucide/").trim_end_matches(".svg"), *icon))
                .collect()
        })
        .get(name)
        .copied()
}

/// A TI colour class (`text-amber-500`, `text-muted-foreground`, `text-primary`).
pub fn icon_color(class: &str) -> Option<IconColor> {
    match class.strip_prefix("text-")? {
        "muted-foreground" => Some(IconColor::MutedForeground),
        "primary" => Some(IconColor::Primary),
        name => palette(name).map(IconColor::Rgb),
    }
}

/// `XUGU_PUBLIC_SYNONYM_SCOPE` / `XUGU_SCHEDULER_JOB_SCOPE` (lib/sidebar/xuguPublicSynonyms.ts).
pub const XUGU_PUBLIC_SYNONYM_SCOPE: &str = "\u{0}DBX_XUGU_PUBLIC_SYNONYMS";
pub const XUGU_SCHEDULER_JOB_SCOPE: &str = "\u{0}DBX_XUGU_SCHEDULER_JOBS";

/// `isXuguSyntheticScope` (lib/sidebar/xuguPublicSynonyms.ts:43-45).
pub fn is_xugu_synthetic_scope(schema: &str) -> bool {
    schema == XUGU_PUBLIC_SYNONYM_SCOPE || schema == XUGU_SCHEDULER_JOB_SCOPE
}

struct IconRow {
    closed: IconName,
    open: IconName,
    color: IconColor,
}

fn icon_rows() -> &'static HashMap<&'static str, IconRow> {
    static ROWS: OnceLock<HashMap<&'static str, IconRow>> = OnceLock::new();
    ROWS.get_or_init(|| {
        let icon = |name: &str| icon_by_name(name).unwrap_or_else(|| panic!("Lucide icon {name} is not bundled"));
        generated::ICON_TABLE
            .iter()
            .map(|&(node_type, closed, open, class)| {
                let color = icon_color(class).unwrap_or_else(|| panic!("unknown colour class {class}"));
                (node_type, IconRow { closed: icon(closed), open: icon(open), color })
            })
            .collect()
    })
}

/// TI `getIconInfo` for a row. `db_type` is the connection's effective type (the Xugu synthetic
/// schemas get their own icon, TI:256-261); `expanded` picks the open folder icon.
pub fn icon_info(node: &TreeNode, expanded: bool, is_primary_key_column: bool, db_type: Option<&str>) -> TreeIcon {
    let lucide = |icon: &str, class: &str| {
        TreeIcon::Lucide(IconInfo {
            icon: icon_by_name(icon).expect("bundled"),
            color: icon_color(class).expect("known colour"),
        })
    };
    match node.node_type {
        NodeType::Connection => return TreeIcon::Database,
        NodeType::Schema if db_type == Some("xugu") => match node.schema.as_deref() {
            Some(XUGU_PUBLIC_SYNONYM_SCOPE) => return lucide("link-2", "text-sky-500"),
            Some(XUGU_SCHEDULER_JOB_SCOPE) => return lucide("calendar-clock", "text-primary"),
            _ => {}
        },
        _ => {}
    }
    let key = match &node.node_type {
        NodeType::Column if is_primary_key_column => "column:pk",
        other => other.as_str(),
    };
    let rows = icon_rows();
    let row = rows.get(key).unwrap_or_else(|| &rows["*"]);
    TreeIcon::Lucide(IconInfo { icon: if expanded { row.open } else { row.closed }, color: row.color })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assets::Assets;
    use crate::i18n::{I18n, Locale};
    use gpui_kit::AssetSource;
    use serde_json::Value;

    const FIXTURE: &str = include_str!("../../tests/fixtures/sidebar-parity.json");

    fn fixture() -> Value {
        serde_json::from_str(FIXTURE).expect("fixture is JSON")
    }

    /// The generated `raw.dataTransfer` row is what `supports_data_transfer` reads.
    #[test]
    fn supports_data_transfer_reads_raw_row() {
        let (_, types) =
            generated::MENU_CAPS.iter().find(|(name, _)| *name == "raw.dataTransfer").expect("generated row");
        for db_type in ["mysql", "postgres", "sqlite", "sqlserver", "oracle", "redis", "victoriametrics", "hbase"] {
            assert_eq!(supports_data_transfer(db_type), types.contains(&db_type), "{db_type}");
        }
        assert!(
            supports_data_transfer("mysql") && supports_data_transfer("postgres") && supports_data_transfer("sqlite")
        );
        assert!(!supports_data_transfer("redis") && !supports_data_transfer("victoriametrics"));
        assert!(!supports_data_transfer(""));
    }

    fn folder_labels(db_type: Option<&str>) -> Vec<String> {
        let schema = db_type.filter(|t| uses_tree_schema_mode(t)).map(|_| "public");
        let i18n = I18n::new(Locale::En);
        folder_placeholders("c1:db", "c1", "db", schema, sidebar_object_kinds(db_type))
            .iter()
            .map(|node| i18n.translate(&node.label, &[]))
            .collect()
    }

    #[test]
    fn oracle_has_no_database_level() {
        assert!(uses_connection_root_schemas("oracle"));
        assert!(uses_connection_root_schemas("dameng"));
        assert!(!uses_connection_root_schemas("postgres"));
    }

    // r3 §1.4.
    #[test]
    fn mysql_folders() {
        assert_eq!(folder_labels(Some("mysql")), ["Tables", "Views", "Procedures", "Functions", "Triggers", "Events"]);
    }

    #[test]
    fn postgres_folders() {
        assert_eq!(
            folder_labels(Some("postgres")),
            ["Tables", "Views", "Materialized Views", "Procedures", "Functions", "Sequences", "Types"]
        );
    }

    #[test]
    fn sqlserver_folders() {
        assert_eq!(folder_labels(Some("sqlserver")), ["Tables", "Views", "Procedures", "Functions"]);
    }

    #[test]
    fn sqlite_folders() {
        assert_eq!(folder_labels(Some("sqlite")), ["Tables", "Views"]);
    }

    #[test]
    fn unknown_type_falls_back() {
        assert_eq!(sidebar_object_kinds(Some("not-a-db")), ["TABLE", "VIEW", "PROCEDURE", "FUNCTION"]);
        assert_eq!(sidebar_object_kinds(None), ["TABLE", "VIEW"]);
        assert_eq!(table_metadata_capabilities("not-a-db"), table_metadata_capabilities(""));
    }

    fn node(node_type: &str) -> TreeNode {
        TreeNode {
            connection_id: Some("c1".into()),
            schema: Some("public".into()),
            ..TreeNode::new("n", "n", NodeType::parse(node_type))
        }
    }

    fn lucide(info: TreeIcon) -> IconInfo {
        match info {
            TreeIcon::Lucide(info) => info,
            TreeIcon::Database => panic!("expected a Lucide icon"),
        }
    }

    fn rgb(name: &str) -> IconColor {
        IconColor::Rgb(palette(name).unwrap())
    }

    // TI:237-418, not lib/sidebar/treeNodeIcon.ts.
    #[test]
    fn icon_table_matches_ti() {
        for expanded in [false, true] {
            let schema = lucide(icon_info(&node("schema"), expanded, false, Some("postgres")));
            assert_eq!(schema, IconInfo { icon: IconName::FolderOpen, color: rgb("amber-500") });
        }
        assert_eq!(lucide(icon_info(&node("index"), false, false, None)).color, rgb("amber-400"));
        assert_eq!(lucide(icon_info(&node("column"), false, true, None)).color, rgb("orange-400"));
        assert_eq!(lucide(icon_info(&node("column"), false, false, None)).color, IconColor::MutedForeground);
        assert_eq!(
            lucide(icon_info(&node("group-columns"), false, false, None)),
            IconInfo { icon: IconName::ListTree, color: rgb("green-400") }
        );
        assert_eq!(lucide(icon_info(&node("connection-group"), true, false, None)).icon, IconName::FolderOpen);
        assert_eq!(lucide(icon_info(&node("connection-group"), false, false, None)).icon, IconName::FolderClosed);
        assert_eq!(icon_info(&node("connection"), false, false, Some("mysql")), TreeIcon::Database);
        assert_eq!(palette("green-500"), Some([0, 201, 80]));

        let xugu = |schema: &str| TreeNode { schema: Some(schema.into()), ..node("schema") };
        assert_eq!(
            lucide(icon_info(&xugu(XUGU_PUBLIC_SYNONYM_SCOPE), false, false, Some("xugu"))),
            IconInfo { icon: IconName::Link2, color: rgb("sky-500") }
        );
        assert_eq!(
            lucide(icon_info(&xugu(XUGU_SCHEDULER_JOB_SCOPE), false, false, Some("xugu"))),
            IconInfo { icon: IconName::CalendarClock, color: IconColor::Primary }
        );
        assert_eq!(
            lucide(icon_info(&xugu(XUGU_SCHEDULER_JOB_SCOPE), false, false, Some("oracle"))).icon,
            IconName::FolderOpen
        );

        // Every recorded `getIconInfo` result (every node type × expanded, PK columns, unknown types).
        for case in fixture()["iconTable"].as_array().unwrap() {
            let mut node = node(case["type"].as_str().unwrap());
            if let Some(schema) = case["schema"].as_str() {
                node.schema = Some(schema.into());
            }
            let expanded = case["isExpanded"].as_bool().unwrap();
            let actual =
                icon_info(&node, expanded, case["isPrimaryKey"].as_bool().unwrap_or(false), case["dbType"].as_str());
            let expected = match &case["output"] {
                Value::Null => TreeIcon::Database,
                output => TreeIcon::Lucide(IconInfo {
                    icon: icon_by_name(output["icon"].as_str().unwrap()).unwrap(),
                    color: icon_color(output["colorClass"].as_str().unwrap()).unwrap(),
                }),
            };
            assert_eq!(actual, expected, "{case}");
        }
    }

    #[test]
    fn every_icon_is_bundled() {
        let fixture = fixture();
        let mut names: Vec<&str> = fixture["icons"]
            .as_object()
            .unwrap()
            .values()
            .flat_map(|list| list.as_array().unwrap())
            .map(|v| v.as_str().unwrap())
            .collect();
        names.extend(generated::ICON_TABLE.iter().flat_map(|(_, closed, open, _)| [*closed, *open]));
        for name in names {
            let icon =
                icon_by_name(name).unwrap_or_else(|| panic!("Lucide icon {name} is not in assets/icons/lucide.json"));
            assert!(Assets.load(icon.path()).unwrap().is_some(), "{name}");
        }
        for (_, _, _, class) in generated::ICON_TABLE {
            assert!(icon_color(class).is_some(), "{class}");
        }
    }
}
