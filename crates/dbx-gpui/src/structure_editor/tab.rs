//! The structure tab model (pure): the open request, the dedupe key, the title, the record, the
//! initial-tab replay and the post-save matching (`queryStore.ts` `openTableStructure`,
//! `applyTableStructureInitialTab`, `tableStructureKey`; `useNavigationTargets.ts`
//! `onStructureEditorSaved`; `TableStructureEditor.vue:3966-4057`).

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::structure::capabilities::{
    first_structure_metadata_tab, is_structure_metadata_tab_supported, TableInfoTab, TableMetadataCaps,
};
use crate::tabs::model::{TabId, TabMode, TabRecord};

/// `tab.structureTableName` (`QS:3184`): "" opens create mode.
pub const STRUCTURE_TABLE_NAME_KEY: &str = "structureTableName";
/// `tab.structureDraft` (the editor's `update:draft`, `CA:2600`).
pub const STRUCTURE_DRAFT_KEY: &str = crate::structure::persist::STRUCTURE_DRAFT_KEY;

/// Vue `TableStructureEditorTarget.kind` (`DBT:1089`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StructureTargetKind {
    Column,
    Index,
}

impl StructureTargetKind {
    pub fn as_str(self) -> &'static str {
        match self {
            StructureTargetKind::Column => "column",
            StructureTargetKind::Index => "index",
        }
    }
}

/// Vue `TableStructureEditorTarget` (`DBT:1089`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StructureEditorTarget {
    pub kind: StructureTargetKind,
    pub name: String,
}

/// `structureInitialTab` / `structureInitialTarget` / `structureInitialTabRequestId` of a tab
/// (`QS:3180-3187`). Not persisted (`QS:2326`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InitialTabRequest {
    pub tab: Option<TableInfoTab>,
    pub target: Option<StructureEditorTarget>,
    pub request_id: Option<u64>,
}

/// `initialTarget?.name ? initialTarget : undefined`: a target with an empty name is none.
fn named(target: Option<StructureEditorTarget>) -> Option<StructureEditorTarget> {
    target.filter(|target| !target.name.is_empty())
}

impl InitialTabRequest {
    /// A new tab's request (`QS:3185-3187`): id 1 only with a tab or a named target.
    pub fn for_new_tab(tab: Option<TableInfoTab>, target: Option<StructureEditorTarget>) -> Self {
        let target = named(target);
        let request_id = (tab.is_some() || target.is_some()).then_some(1);
        Self { tab, target, request_id }
    }

    /// `applyTableStructureInitialTab` (`QS:3152-3157`) on a reopen: nothing without a tab or a named
    /// target; a missing tab keeps the old one; the target is replaced (cleared when unnamed); the id
    /// goes up by one.
    pub fn bump(&mut self, tab: Option<TableInfoTab>, target: Option<StructureEditorTarget>) {
        let target = named(target);
        if tab.is_none() && target.is_none() {
            return;
        }
        if tab.is_some() {
            self.tab = tab;
        }
        self.target = target;
        self.request_id = Some(self.request_id.unwrap_or(0) + 1);
    }
}

/// `openTableStructure(connectionId, database, schema, tableName, initialTab, initialTarget, catalog)`
/// (`QS:3159`); `table_name == ""` is create mode.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StructureTabRequest {
    pub connection_id: String,
    pub database: String,
    pub schema: Option<String>,
    pub catalog: Option<String>,
    pub table_name: String,
    pub initial_tab: Option<TableInfoTab>,
    pub initial_target: Option<StructureEditorTarget>,
}

/// `tab.structureTableName || ""`.
pub fn structure_table_name(tab: &TabRecord) -> &str {
    tab.extra.get(STRUCTURE_TABLE_NAME_KEY).and_then(Value::as_str).unwrap_or("")
}

/// The existing tab `openTableStructure` reuses (`QS:3162`): a structure tab of the same
/// connection, database, catalog, schema (`None == ""`) and table. Create mode never reuses.
pub fn find_structure_tab(tabs: &[TabRecord], req: &StructureTabRequest) -> Option<TabId> {
    if req.table_name.is_empty() {
        return None;
    }
    let text = |value: &Option<String>| value.clone().unwrap_or_default();
    tabs.iter()
        .find(|tab| {
            tab.mode == TabMode::Structure
                && tab.connection_id == req.connection_id
                && tab.database == req.database
                && text(&tab.catalog) == text(&req.catalog)
                && text(&tab.schema) == text(&req.schema)
                && structure_table_name(tab) == req.table_name
        })
        .map(|tab| tab.id.clone())
}

/// `structureEditor.editTabTitle` with `{tableName}`, or `structureEditor.createTitle` (`QS:3170`).
pub fn structure_tab_title(table_name: &str, t: &dyn Fn(&str, &[(&str, &str)]) -> String) -> String {
    if table_name.is_empty() {
        t("structureEditor.createTitle", &[])
    } else {
        t("structureEditor.editTabTitle", &[("tableName", table_name)])
    }
}

/// The new tab of `openTableStructure` (`QS:3171-3188`): mode `structure`, empty SQL, the target and
/// `structureTableName`.
pub fn structure_tab_record(id: TabId, now_ms: i64, req: &StructureTabRequest, title: String) -> TabRecord {
    let mut record = TabRecord::blank(id, now_ms, &req.connection_id, &req.database, TabMode::Structure);
    record.title = title;
    record.schema = req.schema.clone();
    record.catalog = req.catalog.clone();
    record.extra.insert(STRUCTURE_TABLE_NAME_KEY.into(), Value::String(req.table_name.clone()));
    record
}

/// `tableStructureKey` (`QS:1237-1239`): the four parts lowercased, joined by NUL.
pub fn structure_refresh_key(connection_id: &str, database: &str, schema: Option<&str>, table: &str) -> String {
    [connection_id, database, schema.unwrap_or(""), table].map(str::to_lowercase).join("\u{0}")
}

/// The `onStructureEditorSaved` context (`APP:3737-3750`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StructureSavedContext {
    pub connection_id: String,
    pub database: String,
    pub schema: Option<String>,
    pub catalog: Option<String>,
    pub table_name: String,
}

impl StructureSavedContext {
    /// The structure tab's own context (`tab.structureTableName || ""`).
    pub fn of_tab(tab: &TabRecord) -> Self {
        Self {
            connection_id: tab.connection_id.clone(),
            database: tab.database.clone(),
            schema: tab.schema.clone(),
            catalog: tab.catalog.clone(),
            table_name: structure_table_name(tab).to_string(),
        }
    }

    /// [`structure_refresh_key`] of this table.
    pub fn refresh_key(&self) -> String {
        structure_refresh_key(&self.connection_id, &self.database, self.schema.as_deref(), &self.table_name)
    }
}

/// `NT:389`: a data tab of the same connection and database whose `tableMeta.tableName` is the table
/// and whose `tab.schema || tableMeta.schema || ""` equals `schema || ""`.
pub fn saved_context_matches_data_tab(tab: &TabRecord, ctx: &StructureSavedContext) -> bool {
    if tab.mode != TabMode::Data || tab.connection_id != ctx.connection_id || tab.database != ctx.database {
        return false;
    }
    let meta = tab.extra.get("tableMeta").and_then(Value::as_object);
    let Some(meta) = meta else { return false };
    if meta.get("tableName").and_then(Value::as_str) != Some(ctx.table_name.as_str()) {
        return false;
    }
    let tab_schema = tab
        .schema
        .as_deref()
        .filter(|schema| !schema.is_empty())
        .or_else(|| meta.get("schema").and_then(Value::as_str))
        .unwrap_or("");
    tab_schema == ctx.schema.as_deref().unwrap_or("")
}

/// The metadata capabilities with the DDL tab off while no `DdlTabFactory` is installed (R2).
fn effective_caps(caps: &TableMetadataCaps, ddl_available: bool) -> TableMetadataCaps {
    TableMetadataCaps { ddl: caps.ddl && ddl_available, ..*caps }
}

/// `resolveStructureMetadataTab` (`TSE:3974-3977`): the tab when it is supported, else the first
/// supported one. Without the DDL hook (R2) `Ddl` is unsupported.
pub fn resolve_structure_tab(
    tab: Option<TableInfoTab>,
    caps: &TableMetadataCaps,
    create_mode: bool,
    ddl_available: bool,
) -> TableInfoTab {
    let caps = effective_caps(caps, ddl_available);
    match tab.filter(|tab| is_structure_metadata_tab_supported(*tab, &caps, create_mode)) {
        Some(tab) => tab,
        None => first_structure_metadata_tab(&caps, create_mode),
    }
}

/// `applyPendingInitialStructureTab` (`TSE:3993-3997`): the initial tab to apply over a restored
/// draft, unless this request id was already applied (#8419). The caller resolves it.
pub fn pending_initial_tab(req: &InitialTabRequest, last_applied: Option<u64>) -> Option<TableInfoTab> {
    let tab = req.tab?;
    if req.request_id.is_some() && req.request_id == last_applied {
        return None;
    }
    Some(tab)
}

/// `applyInitialStructureTarget` (`TSE:3999-4016`): a column target selects Columns, an index target
/// Indexes, with the trimmed name as the search text. The key is `{request_id}:{kind}:{name}`
/// (`initialTargetKey`, `TSE:3999`); the caller applies the search once per key and resolves the tab.
pub fn initial_target_search(req: &InitialTabRequest) -> Option<(TableInfoTab, String, String)> {
    let target = req.target.as_ref()?;
    let search = crate::query::rules::js_trim(&target.name);
    if search.is_empty() {
        return None;
    }
    let tab = match target.kind {
        StructureTargetKind::Column => TableInfoTab::Columns,
        StructureTargetKind::Index => TableInfoTab::Indexes,
    };
    let key = format!("{}:{}:{}", req.request_id.unwrap_or(0), target.kind.as_str(), target.name);
    Some((tab, search.to_string(), key))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::structure::capabilities::table_metadata_capabilities;
    use dbx_core::models::connection::DatabaseType;

    fn request(table: &str) -> StructureTabRequest {
        StructureTabRequest {
            connection_id: "c1".into(),
            database: "app".into(),
            schema: None,
            catalog: None,
            table_name: table.into(),
            initial_tab: None,
            initial_target: None,
        }
    }

    fn structure_tab(id: &str, schema: Option<&str>, catalog: Option<&str>, table: &str) -> TabRecord {
        let mut req = request(table);
        req.schema = schema.map(str::to_string);
        req.catalog = catalog.map(str::to_string);
        structure_tab_record(id.into(), 0, &req, table.into())
    }

    fn target(kind: StructureTargetKind, name: &str) -> Option<StructureEditorTarget> {
        Some(StructureEditorTarget { kind, name: name.into() })
    }

    /// Review Focus 1 (`QS:3162`).
    #[test]
    fn open_dedupes_on_the_five_part_key() {
        let tabs = vec![structure_tab("empty-schema", Some(""), None, "users")];
        assert_eq!(find_structure_tab(&tabs, &request("users")), Some("empty-schema".into()), "schema \"\" == None");
        let mut other_schema = request("users");
        other_schema.schema = Some("audit".into());
        assert_eq!(find_structure_tab(&tabs, &other_schema), None);
        let mut other_catalog = request("users");
        other_catalog.catalog = Some("cat".into());
        assert_eq!(find_structure_tab(&tabs, &other_catalog), None);
        assert_eq!(find_structure_tab(&tabs, &request("orders")), None);
        let mut other_database = request("users");
        other_database.database = "archive".into();
        assert_eq!(find_structure_tab(&tabs, &other_database), None);

        let mut data = TabRecord::blank("data".into(), 0, "c1", "app", TabMode::Data);
        data.extra.insert(STRUCTURE_TABLE_NAME_KEY.into(), json!("users"));
        data.extra.insert("tableMeta".into(), json!({ "tableName": "users" }));
        assert_eq!(find_structure_tab(&[data], &request("users")), None, "a data tab of the table is not reused");
    }

    /// Review Focus 1 (`QS:3161`).
    #[test]
    fn create_mode_never_dedupes() {
        let tabs = vec![structure_tab("create", None, None, "")];
        assert_eq!(find_structure_tab(&tabs, &request("")), None);
        assert_eq!(structure_table_name(&tabs[0]), "");
    }

    /// `QS:3152-3157`.
    #[test]
    fn reopen_bumps_request_id_and_replaces_target() {
        let mut req =
            InitialTabRequest::for_new_tab(Some(TableInfoTab::Indexes), target(StructureTargetKind::Index, "idx"));
        assert_eq!(req.request_id, Some(1));
        req.bump(None, target(StructureTargetKind::Column, "id"));
        assert_eq!(req.tab, Some(TableInfoTab::Indexes), "a bump without a tab keeps the old one");
        assert_eq!(req.target, target(StructureTargetKind::Column, "id"));
        assert_eq!(req.request_id, Some(2));
        req.bump(Some(TableInfoTab::Triggers), target(StructureTargetKind::Column, ""));
        assert_eq!(req.tab, Some(TableInfoTab::Triggers));
        assert_eq!(req.target, None, "a target without a name clears it");
        assert_eq!(req.request_id, Some(3));
        let before = req.clone();
        req.bump(None, target(StructureTargetKind::Index, ""));
        assert_eq!(req, before, "no tab and no named target: nothing changes");
    }

    /// `QS:3186`.
    #[test]
    fn new_tab_request_id_is_one_only_with_tab_or_target() {
        assert_eq!(InitialTabRequest::for_new_tab(None, None).request_id, None);
        assert_eq!(InitialTabRequest::for_new_tab(None, target(StructureTargetKind::Column, "")).request_id, None);
        assert_eq!(InitialTabRequest::for_new_tab(None, target(StructureTargetKind::Column, "")).target, None);
        assert_eq!(InitialTabRequest::for_new_tab(Some(TableInfoTab::Ddl), None).request_id, Some(1));
        assert_eq!(InitialTabRequest::for_new_tab(None, target(StructureTargetKind::Index, "i")).request_id, Some(1));
    }

    #[test]
    fn title_uses_edit_or_create_key() {
        let t = |key: &str, args: &[(&str, &str)]| {
            format!("{key}{}", args.iter().map(|(k, v)| format!("|{k}={v}")).collect::<String>())
        };
        assert_eq!(structure_tab_title("users", &t), "structureEditor.editTabTitle|tableName=users");
        assert_eq!(structure_tab_title("", &t), "structureEditor.createTitle");
        let record = structure_tab_record("s".into(), 5, &request("users"), "Edit: users".into());
        assert_eq!(record.mode, TabMode::Structure);
        assert_eq!(record.title, "Edit: users");
        assert_eq!(record.sql, "");
        assert_eq!(structure_table_name(&record), "users");
    }

    /// Review Focus 1 (`initialTab.spec.ts:373`, `:387`).
    #[test]
    fn initial_tab_applies_once_per_request_id() {
        let req = InitialTabRequest::for_new_tab(Some(TableInfoTab::ForeignKeys), None);
        assert_eq!(pending_initial_tab(&req, None), Some(TableInfoTab::ForeignKeys));
        assert_eq!(pending_initial_tab(&req, Some(1)), None, "the same request id applies once");
        let mut bumped = req.clone();
        bumped.bump(Some(TableInfoTab::Indexes), None);
        assert_eq!(pending_initial_tab(&bumped, Some(1)), Some(TableInfoTab::Indexes));
        assert_eq!(pending_initial_tab(&InitialTabRequest::default(), None), None);
    }

    /// Review Focus 1 (`initialTab.spec.ts:397`, #8419).
    #[test]
    fn restored_draft_keeps_its_tab_until_request_bumps() {
        // The draft recorded request 1 as applied; the tab still carries request 1.
        let req = InitialTabRequest::for_new_tab(Some(TableInfoTab::ForeignKeys), None);
        assert_eq!(pending_initial_tab(&req, Some(1)), None, "the restored draft keeps its own tab");
        // A restored tab has no request at all (not persisted): the draft's tab stays.
        assert_eq!(pending_initial_tab(&InitialTabRequest::default(), Some(1)), None);
        let mut navigated = req;
        navigated.bump(Some(TableInfoTab::Triggers), None);
        assert_eq!(pending_initial_tab(&navigated, Some(1)), Some(TableInfoTab::Triggers));
    }

    #[test]
    fn initial_target_selects_tab_and_search() {
        let mut req = InitialTabRequest::for_new_tab(None, target(StructureTargetKind::Column, "id"));
        req.bump(None, target(StructureTargetKind::Column, "id"));
        assert_eq!(
            initial_target_search(&req),
            Some((TableInfoTab::Columns, "id".to_string(), "2:column:id".to_string()))
        );
        let index = InitialTabRequest::for_new_tab(None, target(StructureTargetKind::Index, " idx_a "));
        let (tab, search, key) = initial_target_search(&index).expect("an index target");
        assert_eq!((tab, search.as_str(), key.as_str()), (TableInfoTab::Indexes, "idx_a", "1:index: idx_a "));
        let blank =
            InitialTabRequest { target: target(StructureTargetKind::Column, "   "), ..InitialTabRequest::default() };
        assert_eq!(initial_target_search(&blank), None);
    }

    /// R2: without the hook DDL is unsupported.
    #[test]
    fn ddl_resolves_to_first_tab_without_hook() {
        let caps = table_metadata_capabilities(Some(DatabaseType::Postgres));
        assert_eq!(resolve_structure_tab(Some(TableInfoTab::Ddl), &caps, false, false), TableInfoTab::Columns);
        assert_eq!(resolve_structure_tab(Some(TableInfoTab::Ddl), &caps, false, true), TableInfoTab::Ddl);
        assert_eq!(resolve_structure_tab(None, &caps, false, true), TableInfoTab::Columns);
        let ddl_only = TableMetadataCaps {
            columns: false,
            indexes: false,
            foreign_keys: false,
            constraints: false,
            triggers: false,
            ddl: true,
        };
        assert_eq!(resolve_structure_tab(Some(TableInfoTab::Ddl), &ddl_only, false, true), TableInfoTab::Ddl);
        assert_eq!(resolve_structure_tab(Some(TableInfoTab::Ddl), &ddl_only, false, false), TableInfoTab::Columns);
        let clickhouse = table_metadata_capabilities(Some(DatabaseType::ClickHouse));
        assert_eq!(
            resolve_structure_tab(Some(TableInfoTab::Triggers), &clickhouse, false, true),
            TableInfoTab::Columns
        );
    }

    /// `TMC:146`.
    #[test]
    fn ddl_unsupported_in_create_mode() {
        let caps = table_metadata_capabilities(Some(DatabaseType::Mysql));
        assert_eq!(resolve_structure_tab(Some(TableInfoTab::Ddl), &caps, true, true), TableInfoTab::Columns);
        assert_eq!(resolve_structure_tab(Some(TableInfoTab::Indexes), &caps, true, true), TableInfoTab::Indexes);
    }

    /// `NT:389`.
    #[test]
    fn saved_context_matches_data_tab_with_schema_fallback() {
        let ctx = StructureSavedContext {
            connection_id: "c1".into(),
            database: "app".into(),
            schema: Some("public".into()),
            catalog: None,
            table_name: "users".into(),
        };
        let data = |table: &str, schema: Option<&str>, meta_schema: &str| {
            let mut tab = TabRecord::blank("d".into(), 0, "c1", "app", TabMode::Data);
            tab.schema = schema.map(str::to_string);
            tab.extra.insert("tableMeta".into(), json!({ "tableName": table, "schema": meta_schema }));
            tab
        };
        assert!(saved_context_matches_data_tab(&data("users", Some(""), "public"), &ctx), "tableMeta.schema fallback");
        assert!(saved_context_matches_data_tab(&data("users", None, "public"), &ctx));
        assert!(saved_context_matches_data_tab(&data("users", Some("public"), "other"), &ctx), "tab.schema first");
        assert!(!saved_context_matches_data_tab(&data("orders", Some("public"), "public"), &ctx));
        assert!(!saved_context_matches_data_tab(&data("users", Some("audit"), "public"), &ctx));
        let mut structure = data("users", Some("public"), "public");
        structure.mode = TabMode::Structure;
        assert!(!saved_context_matches_data_tab(&structure, &ctx));
        let no_schema = StructureSavedContext { schema: None, ..ctx.clone() };
        assert!(saved_context_matches_data_tab(&data("users", None, ""), &no_schema));
    }

    #[test]
    fn refresh_key_lowercases_and_joins() {
        assert_eq!(structure_refresh_key("C1", "App", None, "Users"), "c1\u{0}app\u{0}\u{0}users");
        assert_eq!(structure_refresh_key("c1", "app", Some("Public"), "users"), "c1\u{0}app\u{0}public\u{0}users");
    }
}
