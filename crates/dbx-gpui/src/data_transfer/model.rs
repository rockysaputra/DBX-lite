//! The pure transfer model: object families, database option encoding, catalogs, strategies, the form
//! with its scope rules, the request builder, review texts and the submission state machine.
//!
//! Ports (Vue paths relative to `apps/desktop/src`): `lib/database/transferObjectKinds.ts` (`TOK`),
//! `dataTransferSelection.ts` (`DSEL`), `defaultDatabase.ts` (`DDB`), `components/transfer/transferStrategy.ts`
//! (`TS`), `transferSelections.ts` (`TSEL`), `taskLoadTracker.ts` (`TLT`) and the pure parts of
//! `DataTransferDialog.vue` (`DTD`). Nothing here touches GPUI, I/O or secrets.

use std::cell::Cell;
use std::collections::HashSet;

use dbx_app::transfer::{TransferOwnershipPreview, TransferRequest};
use dbx_core::db::CatalogInfo;
use dbx_core::models::connection::ConnectionConfig;
use dbx_core::transfer::{
    TransferContent, TransferMode, TransferObjectKind, TransferObjectSelection, TransferOwnershipPolicy,
    TransferTableNameCase,
};
use futures::future::LocalBoxFuture;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::library::{TaskObjects, TransferTaskConfig};
use crate::connections::rules::effective_database_type;
use crate::sidebar::tables::{supports_data_transfer, uses_tree_schema_mode};

// ---------------------------------------------------------------------------------------------
// Transfer capability and object families (TOK, DFS, JD:98-102)
// ---------------------------------------------------------------------------------------------

/// `transferDatabaseTypeForConnection` (JD:98-102, R9): the effective type, except that a Doris or
/// StarRocks connection keeps its raw `db_type` (the standalone manifest entries are not transfer
/// capable; the backend routes those connections through the MySQL family).
pub fn transfer_database_type(config: &ConnectionConfig) -> String {
    let effective = effective_database_type(config);
    if effective == "doris" || effective == "starrocks" {
        config.db_type.as_str().to_string()
    } else {
        effective.to_string()
    }
}

/// `supportsTransfer` (DFS:217): the manifest's `dataTransfer` capability (R9).
pub fn supports_transfer(db_type: &str) -> bool {
    supports_data_transfer(db_type)
}

fn supports_transfer_opt(db_type: Option<&str>) -> bool {
    db_type.is_some_and(supports_transfer)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransferFamily {
    Mysql,
    Postgres,
    Oracle,
    SqlServer,
}

/// `transferObjectFamily` (TOK:22-38).
pub fn transfer_object_family(db_type: Option<&str>) -> Option<TransferFamily> {
    match db_type? {
        "mysql" | "gbase" => Some(TransferFamily::Mysql),
        "postgres" | "kingbase" | "gaussdb" | "kwdb" | "opengauss" => Some(TransferFamily::Postgres),
        "oracle" | "dameng" | "oceanbase-oracle" => Some(TransferFamily::Oracle),
        "sqlserver" => Some(TransferFamily::SqlServer),
        _ => None,
    }
}

/// `isSameTransferFamily`.
pub fn is_same_transfer_family(a: Option<&str>, b: Option<&str>) -> bool {
    match (transfer_object_family(a), transfer_object_family(b)) {
        (Some(fa), Some(fb)) => fa == fb,
        _ => false,
    }
}

/// `transferObjectKindsForDatabase` (TOK:46-59): the family's kinds, `[Table]` for any other
/// transfer-capable type, nothing without transfer support.
pub fn transfer_object_kinds_for_database(db_type: Option<&str>) -> Vec<TransferObjectKind> {
    use TransferObjectKind::*;
    match transfer_object_family(db_type) {
        Some(TransferFamily::Mysql) => vec![Table, View, Procedure, Function, Trigger, Event],
        Some(TransferFamily::Postgres) | Some(TransferFamily::Oracle) => {
            vec![Table, View, MaterializedView, Procedure, Function, Trigger, Sequence]
        }
        Some(TransferFamily::SqlServer) => vec![Table, View, Procedure, Function, Trigger, Sequence],
        None if supports_transfer_opt(db_type) => vec![Table],
        None => Vec::new(),
    }
}

/// `crossFamilyTransferableKinds` (TOK:70-98): inside one family every kind of the source; across
/// families sequences only, and only between the MySQL, SQL Server and Oracle families.
pub fn cross_family_transferable_kinds(a: Option<&str>, b: Option<&str>) -> Vec<TransferObjectKind> {
    if is_same_transfer_family(a, b) {
        return transfer_object_kinds_for_database(a);
    }
    let supported = |family: Option<TransferFamily>| {
        matches!(family, Some(TransferFamily::Mysql | TransferFamily::SqlServer | TransferFamily::Oracle))
    };
    if !supported(transfer_object_family(a)) || !supported(transfer_object_family(b)) {
        return Vec::new();
    }
    let has_sequence =
        |db: Option<&str>| transfer_object_kinds_for_database(db).contains(&TransferObjectKind::Sequence);
    if has_sequence(a) && has_sequence(b) {
        vec![TransferObjectKind::Sequence]
    } else {
        Vec::new()
    }
}

/// `OBJECT_KIND_LABEL_KEY` (DTD:86-95): the i18n key of a kind's group label.
pub fn object_kind_label_key(kind: TransferObjectKind) -> &'static str {
    match kind {
        TransferObjectKind::Table => "transfer.objectTypeTable",
        TransferObjectKind::View => "transfer.objectTypeView",
        TransferObjectKind::MaterializedView => "transfer.objectTypeMaterializedView",
        TransferObjectKind::Procedure => "transfer.objectTypeProcedure",
        TransferObjectKind::Function => "transfer.objectTypeFunction",
        TransferObjectKind::Trigger => "transfer.objectTypeTrigger",
        TransferObjectKind::Sequence => "transfer.objectTypeSequence",
        TransferObjectKind::Event => "transfer.objectTypeEvent",
    }
}

// ---------------------------------------------------------------------------------------------
// Database options and catalogs (DDB:5-29, DSEL:1-33, DFS:24-45)
// ---------------------------------------------------------------------------------------------

pub const TREE_SCHEMA_DEFAULT_DATABASE_SELECT_VALUE: &str = "__dbx_tree_schema_default_database__";
pub const EMPTY_DATABASE_SELECT_VALUE: &str = "__dbx_empty_database__";

/// `encodeSelectableDatabaseValue` (DDB:19-22) through `encodeTransferDatabaseOptions`: the empty
/// database of a tree-schema engine is its own "default database" option; any other empty database is
/// the "no database" option. Both are non-empty strings, so an empty option means nothing selected.
pub fn encode_transfer_database_option(db_type: Option<&str>, database: &str) -> String {
    if database.is_empty() {
        if db_type.is_some_and(uses_tree_schema_mode) {
            return TREE_SCHEMA_DEFAULT_DATABASE_SELECT_VALUE.to_string();
        }
        return EMPTY_DATABASE_SELECT_VALUE.to_string();
    }
    database.to_string()
}

/// `decodeSelectableDatabaseValue` (DDB:24-28).
pub fn decode_transfer_database_option(db_type: Option<&str>, option: &str) -> String {
    if option == TREE_SCHEMA_DEFAULT_DATABASE_SELECT_VALUE && db_type.is_some_and(uses_tree_schema_mode) {
        return String::new();
    }
    if option == EMPTY_DATABASE_SELECT_VALUE {
        return String::new();
    }
    option.to_string()
}

/// `isTransferDatabaseSelected` (DSEL:17).
pub fn is_transfer_database_selected(option: &str) -> bool {
    !option.is_empty()
}

/// `isInternalDorisCatalog` (DFS:39-43): the type column wins (case-insensitive); without one the
/// canonical Doris name `internal` decides.
pub fn is_internal_doris_catalog(catalog_type: Option<&str>, name: Option<&str>) -> bool {
    let kind = catalog_type.unwrap_or("").trim().to_lowercase();
    if !kind.is_empty() {
        return kind == "internal";
    }
    name.unwrap_or("").trim() == "internal"
}

/// `isDorisFamilyCatalogCapable` over a connection (DFS:24-27, 29-32; the profile compare is exact).
pub fn is_doris_family_catalog_capable(config: &ConnectionConfig) -> bool {
    let db_type = config.db_type.as_str();
    if db_type == "doris" || db_type == "starrocks" {
        return true;
    }
    matches!(config.driver_profile.as_deref(), Some("doris" | "selectdb" | "starrocks"))
}

/// `normalizeTransferCatalog` (DSEL:19-24): an internal catalog is the connection's default (empty).
pub fn normalize_transfer_catalog(catalog: &str, catalogs: &[CatalogInfo]) -> String {
    let trimmed = catalog.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let info = catalogs.iter().find(|item| item.name.trim() == trimmed);
    if is_internal_doris_catalog(info.map(|item| item.catalog_type.as_str()), Some(trimmed)) {
        String::new()
    } else {
        trimmed.to_string()
    }
}

pub struct TransferDatabaseSelection<'a> {
    pub connection_id: &'a str,
    pub catalog: &'a str,
    pub catalogs: &'a [CatalogInfo],
    pub database: &'a str,
}

/// `isSameTransferDatabase` (DSEL:26-28): fields compared one by one, never concatenated.
pub fn is_same_transfer_database(a: &TransferDatabaseSelection, b: &TransferDatabaseSelection) -> bool {
    a.connection_id == b.connection_id
        && a.database == b.database
        && normalize_transfer_catalog(a.catalog, a.catalogs) == normalize_transfer_catalog(b.catalog, b.catalogs)
}

// ---------------------------------------------------------------------------------------------
// Strategies (TS:1-25)
// ---------------------------------------------------------------------------------------------

/// `TransferStrategy = TransferMode | "rebuild"`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TransferStrategy {
    #[default]
    Append,
    Overwrite,
    Upsert,
    Rebuild,
}

/// `resolveTransferStrategy`: the legacy rebuild flag wins over every mode; no mode is append.
pub fn resolve_transfer_strategy(mode: Option<TransferMode>, drop_target_before_create: bool) -> TransferStrategy {
    if drop_target_before_create {
        return TransferStrategy::Rebuild;
    }
    match mode {
        None | Some(TransferMode::Append) => TransferStrategy::Append,
        Some(TransferMode::Overwrite) => TransferStrategy::Overwrite,
        Some(TransferMode::Upsert) => TransferStrategy::Upsert,
    }
}

/// `transferStrategyOptions`: the one backend `(mode, dropTargetBeforeCreate)` pair of a strategy.
pub fn transfer_strategy_options(strategy: TransferStrategy) -> (TransferMode, bool) {
    match strategy {
        TransferStrategy::Append => (TransferMode::Append, false),
        TransferStrategy::Overwrite => (TransferMode::Overwrite, false),
        TransferStrategy::Upsert => (TransferMode::Upsert, false),
        TransferStrategy::Rebuild => (TransferMode::Append, true),
    }
}

/// `REBUILD_TARGET_TYPES` (TS:16).
pub const REBUILD_TARGET_TYPES: [&str; 11] = [
    "mysql",
    "postgres",
    "sqlserver",
    "kingbase",
    "gaussdb",
    "opengauss",
    "kwdb",
    "goldendb",
    "sqlite",
    "duckdb",
    "cloudflare-d1",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RebuildUnavailable {
    DataOnly,
    Unsupported,
}

/// `rebuildUnavailableReason` (TS:18-21).
pub fn rebuild_unavailable_reason(content: TransferContent, target_type: Option<&str>) -> Option<RebuildUnavailable> {
    if content == TransferContent::DataOnly {
        return Some(RebuildUnavailable::DataOnly);
    }
    match target_type {
        Some(target) if REBUILD_TARGET_TYPES.contains(&target) => None,
        _ => Some(RebuildUnavailable::Unsupported),
    }
}

// ---------------------------------------------------------------------------------------------
// Selections (TSEL:1-22) and request texts (DTD:1039-1068)
// ---------------------------------------------------------------------------------------------

/// `buildTransferObjectSelections`: the `objects` payload, in selection order. TABLE travels in
/// `tables`; a disabled kind is dropped even when a stale selection remains.
pub fn build_transfer_object_selections(
    selected: &[(TransferObjectKind, Vec<String>)],
    disabled: &[TransferObjectKind],
) -> Vec<TransferObjectSelection> {
    selected
        .iter()
        .filter(|(kind, _)| *kind != TransferObjectKind::Table && !disabled.contains(kind))
        .map(|(kind, names)| TransferObjectSelection { object_type: *kind, names: names.clone() })
        .collect()
}

/// `transferStrategyLabel` (DTD:1039-1044): the i18n key of the strategy line in the review.
pub fn transfer_strategy_label_key(request: &TransferRequest) -> &'static str {
    if request.content == TransferContent::StructureOnly {
        return if request.drop_target_before_create {
            "transfer.modeRebuildStructure"
        } else {
            "transfer.modeKeepExisting"
        };
    }
    match resolve_transfer_strategy(Some(request.mode.clone()), request.drop_target_before_create) {
        TransferStrategy::Append => "transfer.modeAppend",
        TransferStrategy::Overwrite => "transfer.modeOverwrite",
        TransferStrategy::Upsert => "transfer.modeUpsert",
        TransferStrategy::Rebuild => "transfer.modeRebuild",
    }
}

/// `request.tables.length + sum(objects names)` (the `count` of `transfer.startConfirmMessage`).
pub fn transfer_object_count(request: &TransferRequest) -> usize {
    request.tables.len() + request.objects.iter().map(|selection| selection.names.len()).sum::<usize>()
}

/// The translated texts the review is assembled from (DTD:1046-1068); the caller fills them from i18n.
pub struct ReviewLabels {
    /// `transfer.startConfirmMessage` with source, target and count.
    pub summary: String,
    /// The translated strategy label (see [`transfer_strategy_label_key`]).
    pub strategy: String,
    /// `transfer.rebuildSummary` with the rebuild table count.
    pub rebuild_summary: String,
    /// `transfer.rebuildMissingTargets`.
    pub missing_targets: String,
    /// `transfer.targetTableHandling`.
    pub target_table_handling: String,
}

/// `rebuildConfirmationDetails` (DTD:1056-1061): empty without a rebuild plan.
pub fn rebuild_confirmation_details(preview: &TransferOwnershipPreview, labels: &ReviewLabels) -> String {
    let Some(rebuild) = &preview.rebuild else {
        return String::new();
    };
    let missing_targets = rebuild.tables.iter().any(|table| table.backup_table.is_none());
    [
        labels.summary.as_str(),
        labels.rebuild_summary.as_str(),
        if missing_targets { labels.missing_targets.as_str() } else { "" },
    ]
    .into_iter()
    .filter(|part| !part.is_empty())
    .collect::<Vec<_>>()
    .join("\n")
}

/// The review text of the confirmation (DTD:1064-1068): the rebuild plan, or the summary with the
/// target table handling and the selected object names.
pub fn transfer_review_text(
    request: &TransferRequest,
    preview: &TransferOwnershipPreview,
    labels: &ReviewLabels,
) -> String {
    if let Some(rebuild) = &preview.rebuild {
        return [labels.strategy.clone(), rebuild_confirmation_details(preview, labels), rebuild.sql.clone()]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n");
    }
    let mut lines = vec![labels.summary.clone(), format!("{}: {}", labels.target_table_handling, labels.strategy)];
    lines.extend(request.objects.iter().map(|selection| selection.names.join(", ")));
    lines.join("\n")
}

// ---------------------------------------------------------------------------------------------
// The form (DTD:71-159, 163-171, 248-257, 393-417, 650-682, 688-764, 766-795, 853-889)
// ---------------------------------------------------------------------------------------------

/// One side of the form (DTD:71-77, 152-159).
#[derive(Clone, Debug, Default)]
pub struct TransferSide {
    pub connection_id: String,
    /// The connection's raw `db_type` (`connectionType(id)`): option encoding, rebuild and quote rules.
    pub db_type: Option<String>,
    /// [`transfer_database_type`] of the connection: the family and kind rules. `None` without a connection.
    pub transfer_type: Option<String>,
    pub catalog: String,
    pub catalogs: Vec<CatalogInfo>,
    /// The encoded option; empty means none selected.
    pub database: String,
    pub databases: Vec<String>,
    pub schema: String,
    pub schemas: Vec<String>,
    /// `pendingSourceSchemaPrefill` / `pendingTargetSchemaPrefill`.
    pub pending_schema: String,
}

impl PartialEq for TransferSide {
    fn eq(&self, other: &Self) -> bool {
        let catalogs = |side: &Self| {
            side.catalogs.iter().map(|c| (c.name.clone(), c.catalog_type.clone(), c.is_current)).collect::<Vec<_>>()
        };
        self.connection_id == other.connection_id
            && self.db_type == other.db_type
            && self.transfer_type == other.transfer_type
            && self.catalog == other.catalog
            && catalogs(self) == catalogs(other)
            && self.database == other.database
            && self.databases == other.databases
            && self.schema == other.schema
            && self.schemas == other.schemas
            && self.pending_schema == other.pending_schema
    }
}

impl TransferSide {
    /// `sourceDatabaseName` / `targetDatabaseName`: the decoded database.
    pub fn database_name(&self) -> String {
        decode_transfer_database_option(self.db_type.as_deref(), &self.database)
    }

    /// `schema || databaseName` (DTD:249-250, 773-774).
    pub fn effective_schema(&self) -> String {
        if self.schema.is_empty() {
            self.database_name()
        } else {
            self.schema.clone()
        }
    }
}

#[derive(Clone, Debug)]
pub struct TransferForm {
    pub source: TransferSide,
    pub target: TransferSide,
    /// `objectGroups`: the source's objects per kind, in load order.
    pub object_groups: Vec<(TransferObjectKind, Vec<String>)>,
    /// `selectedObjects`: only kinds with a selection.
    pub selected: Vec<(TransferObjectKind, Vec<String>)>,
    pub object_search: String,
    pub loading_objects: bool,
    pub content: TransferContent,
    pub selected_strategy: TransferStrategy,
    pub name_case: TransferTableNameCase,
    pub quote_target_column_names: bool,
    pub batch_size: usize,
    /// `pendingSelectedTablesPrefill`.
    pub pending_tables: Option<Vec<String>>,
    /// `pendingSelectedObjectsPrefill`.
    pub pending_objects: Option<Vec<(TransferObjectKind, Vec<String>)>>,
    pub active_task_id: Option<String>,
    /// `savedConfigSnapshot`.
    pub saved_snapshot: String,
}

/// The `resetState` values (DTD:650-682).
impl Default for TransferForm {
    fn default() -> Self {
        Self {
            source: TransferSide::default(),
            target: TransferSide::default(),
            object_groups: Vec::new(),
            selected: Vec::new(),
            object_search: String::new(),
            loading_objects: false,
            content: TransferContent::StructureAndData,
            selected_strategy: TransferStrategy::Append,
            name_case: TransferTableNameCase::Preserve,
            quote_target_column_names: true,
            batch_size: 1000,
            pending_tables: None,
            pending_objects: None,
            active_task_id: None,
            saved_snapshot: String::new(),
        }
    }
}

impl TransferForm {
    /// `resetState` (DTD:650-682). The task load and a pending submission are cancelled by the caller
    /// ([`TaskLoadTracker::cancel`], [`TransferSubmission::cancel`]).
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// `selectedTables`.
    pub fn selected_tables(&self) -> Vec<String> {
        self.selected
            .iter()
            .find(|(kind, _)| *kind == TransferObjectKind::Table)
            .map(|(_, names)| names.clone())
            .unwrap_or_default()
    }

    fn set_selected(&mut self, kind: TransferObjectKind, names: Vec<String>) {
        match self.selected.iter_mut().find(|(existing, _)| *existing == kind) {
            Some((_, current)) => *current = names,
            None => self.selected.push((kind, names)),
        }
    }

    /// `targetTableStrategy` (DTD:163-168): structure-only shows append unless rebuild is chosen.
    pub fn effective_strategy(&self) -> TransferStrategy {
        if self.content == TransferContent::StructureOnly && self.selected_strategy != TransferStrategy::Rebuild {
            TransferStrategy::Append
        } else {
            self.selected_strategy
        }
    }

    /// `treeDisabledGroups` (DTD:116-127).
    pub fn disabled_groups(&self) -> Vec<TransferObjectKind> {
        let present = self.object_groups.iter().map(|(kind, _)| *kind);
        if self.content == TransferContent::DataOnly {
            return present.filter(|kind| *kind != TransferObjectKind::Table).collect();
        }
        let allowed =
            cross_family_transferable_kinds(self.source.transfer_type.as_deref(), self.target.transfer_type.as_deref());
        present.filter(|kind| *kind != TransferObjectKind::Table && !allowed.contains(kind)).collect()
    }

    /// `treeDisabledHints` (DTD:129-136): the one hint every disabled group shows.
    pub fn disabled_hint_key(&self) -> &'static str {
        if self.content == TransferContent::DataOnly {
            "transfer.objectDataOnlyDisabled"
        } else {
            "transfer.objectCrossFamilyDisabled"
        }
    }

    /// `showCrossFamilyViewHint` (DTD:138-144).
    pub fn show_cross_family_view_hint(&self) -> bool {
        if self.content == TransferContent::DataOnly {
            return false;
        }
        let (Some(source), Some(target)) = (self.source.transfer_type.as_deref(), self.target.transfer_type.as_deref())
        else {
            return false;
        };
        let allowed = cross_family_transferable_kinds(Some(source), Some(target));
        if !allowed.contains(&TransferObjectKind::View) {
            return false;
        }
        let views = self
            .selected
            .iter()
            .find(|(kind, _)| *kind == TransferObjectKind::View)
            .map_or(0, |(_, names)| names.len());
        !is_same_transfer_family(Some(source), Some(target)) && views > 0
    }

    /// `showTargetColumnQuoteOption` (DTD:208): GaussDB and openGauss targets only (raw type).
    pub fn show_target_column_quote_option(&self) -> bool {
        matches!(self.target.db_type.as_deref(), Some("gaussdb" | "opengauss"))
    }

    /// `rebuildDisabledReason` (DTD:210).
    pub fn rebuild_unavailable(&self) -> Option<RebuildUnavailable> {
        rebuild_unavailable_reason(self.content, self.target.db_type.as_deref())
    }

    /// `canStart` (DTD:240-259).
    pub fn can_start(&self) -> bool {
        let same_database = is_same_transfer_database(
            &TransferDatabaseSelection {
                connection_id: &self.source.connection_id,
                catalog: &self.source.catalog,
                catalogs: &self.source.catalogs,
                database: &self.source.database_name(),
            },
            &TransferDatabaseSelection {
                connection_id: &self.target.connection_id,
                catalog: &self.target.catalog,
                catalogs: &self.target.catalogs,
                database: &self.target.database_name(),
            },
        );
        let same_source_and_target = same_database && self.source.effective_schema() == self.target.effective_schema();
        let anything_selected = self.selected.iter().any(|(_, names)| !names.is_empty());
        !self.source.connection_id.is_empty()
            && is_transfer_database_selected(&self.source.database)
            && !self.target.connection_id.is_empty()
            && is_transfer_database_selected(&self.target.database)
            && (self.source.catalogs.len() <= 1 || !self.source.catalog.is_empty())
            && (self.target.catalogs.len() <= 1 || !self.target.catalog.is_empty())
            && anything_selected
            && (self.effective_strategy() != TransferStrategy::Rebuild || self.rebuild_unavailable().is_none())
            && !same_source_and_target
    }

    /// `swapSourceAndTarget` (DTD:688-764): the sides trade places whole, the object tree (which belongs
    /// to the source) is cleared and every prefill is dropped. `false`: identical sides, nothing changed
    /// (the caller cancels a running task load and reloads the objects only on `true`).
    pub fn swap(&mut self) -> bool {
        let same = self.source.connection_id == self.target.connection_id
            && self.source.catalog == self.target.catalog
            && self.source.database == self.target.database
            && self.source.schema == self.target.schema;
        if same {
            return false;
        }
        std::mem::swap(&mut self.source, &mut self.target);
        self.source.pending_schema.clear();
        self.target.pending_schema.clear();
        self.pending_tables = None;
        self.pending_objects = None;
        self.object_groups.clear();
        self.selected.clear();
        self.object_search.clear();
        true
    }

    /// `applyPendingTableSelection` (DTD:393-403): keeps the listed tables that the source has.
    pub fn apply_pending_tables(&mut self) {
        if let Some(pending) = self.pending_tables.take() {
            let tables = self
                .object_groups
                .iter()
                .find(|(kind, _)| *kind == TransferObjectKind::Table)
                .map(|(_, tables)| tables.clone())
                .unwrap_or_default();
            let chosen: Vec<String> = tables.into_iter().filter(|table| pending.contains(table)).collect();
            if !chosen.is_empty() {
                self.set_selected(TransferObjectKind::Table, chosen);
            }
        }
    }

    /// `applyPendingObjectSelection` (DTD:406-417): a saved task's selection, minus objects the source lost.
    pub fn apply_pending_objects(&mut self) {
        let Some(pending) = self.pending_objects.take() else {
            return;
        };
        for (kind, names) in pending {
            let available = self
                .object_groups
                .iter()
                .find(|(group, _)| *group == kind)
                .map(|(_, items)| items.clone())
                .unwrap_or_default();
            let wanted: HashSet<&String> = names.iter().collect();
            let chosen: Vec<String> = available.into_iter().filter(|name| wanted.contains(name)).collect();
            if !chosen.is_empty() {
                self.set_selected(kind, chosen);
            }
        }
    }

    /// The request of `requestStartTransfer` (DTD:766-795).
    pub fn build_request(&self, transfer_id: String) -> TransferRequest {
        let (mode, drop_target_before_create) = transfer_strategy_options(self.effective_strategy());
        let non_empty = |value: String| if value.is_empty() { None } else { Some(value) };
        TransferRequest {
            transfer_id,
            source_connection_id: self.source.connection_id.clone(),
            source_database: self.source.database_name(),
            source_schema: self.source.effective_schema(),
            source_catalog: non_empty(normalize_transfer_catalog(&self.source.catalog, &self.source.catalogs)),
            target_connection_id: self.target.connection_id.clone(),
            target_database: self.target.database_name(),
            target_schema: self.target.effective_schema(),
            target_catalog: non_empty(normalize_transfer_catalog(&self.target.catalog, &self.target.catalogs)),
            tables: self.selected_tables(),
            create_table: self.content != TransferContent::DataOnly,
            content: self.content,
            objects: build_transfer_object_selections(&self.selected, &self.disabled_groups()),
            mode,
            target_table_name_case: self.name_case.clone(),
            quote_target_column_names: self.quote_target_column_names,
            ownership_policy: TransferOwnershipPolicy::Preserve,
            batch_size: self.batch_size,
            drop_target_before_create,
            drop_target_confirmed: false,
        }
    }

    /// `currentConfig` (DTD:853-874): the serializable form state (disabled kinds are not filtered here).
    pub fn current_config(&self) -> TransferTaskConfig {
        let (mode, drop_target_before_create) = transfer_strategy_options(self.effective_strategy());
        let non_empty = |value: &str| if value.is_empty() { None } else { Some(value.to_string()) };
        TransferTaskConfig {
            source_connection_id: self.source.connection_id.clone(),
            source_catalog: non_empty(&normalize_transfer_catalog(&self.source.catalog, &self.source.catalogs)),
            source_database: self.source.database_name(),
            source_schema: non_empty(&self.source.schema),
            target_connection_id: self.target.connection_id.clone(),
            target_catalog: non_empty(&normalize_transfer_catalog(&self.target.catalog, &self.target.catalogs)),
            target_database: self.target.database_name(),
            target_schema: non_empty(&self.target.schema),
            objects: TaskObjects(self.selected.iter().filter(|(_, names)| !names.is_empty()).cloned().collect()),
            content: self.content,
            mode,
            target_table_name_case: self.name_case.clone(),
            quote_target_column_names: self.quote_target_column_names,
            batch_size: self.batch_size,
            drop_target_before_create,
            drop_target_confirmed: false,
            raw: Default::default(),
        }
    }

    /// `isConfigDirty` (DTD:884).
    pub fn is_dirty(&self) -> bool {
        self.active_task_id.is_some() && config_snapshot(&self.current_config()) != self.saved_snapshot
    }

    /// `needsDiscardConfirm` (DTD:883-885): a dirty saved task, or an unsaved form with content.
    pub fn needs_discard_confirm(&self) -> bool {
        let form_has_content = !self.source.connection_id.is_empty() || !self.target.connection_id.is_empty();
        self.is_dirty() || (self.active_task_id.is_none() && form_has_content)
    }

    /// `canSaveConfig` (DTD:889).
    pub fn can_save_config(&self) -> bool {
        !self.source.connection_id.is_empty()
            && is_transfer_database_selected(&self.source.database)
            && !self.target.connection_id.is_empty()
            && is_transfer_database_selected(&self.target.database)
    }
}

/// `configSnapshot` (DTD:877-882): the config as JSON with the kinds and names sorted, so the dirty
/// comparison ignores selection order.
pub fn config_snapshot(config: &TransferTaskConfig) -> String {
    let utf16 = |text: &String| text.encode_utf16().collect::<Vec<u16>>();
    let mut ordered: Vec<(String, Vec<String>)> = config
        .objects
        .0
        .iter()
        .map(|(kind, names)| {
            let mut names = names.clone();
            names.sort_by_key(utf16);
            (super::library::kind_name(*kind).to_string(), names)
        })
        .collect();
    ordered.sort_by(|a, b| a.0.cmp(&b.0));
    let objects: serde_json::Map<String, Value> =
        ordered.into_iter().map(|(kind, names)| (kind, json!(names))).collect();
    let mut value = serde_json::to_value(config).unwrap_or(Value::Null);
    if let Value::Object(map) = &mut value {
        map.insert("objects".to_string(), Value::Object(objects));
    }
    value.to_string()
}

// ---------------------------------------------------------------------------------------------
// Submission (TS:23-87)
// ---------------------------------------------------------------------------------------------

/// What the submission asks of the dialog and the backend (`TransferSubmissionOptions`). The futures own
/// what they need: a port clones the request it is given.
pub trait SubmissionPorts {
    /// The target unlock (`ensureReadOnlyWriteAccess`).
    fn ensure_writable(&self, request: &TransferRequest) -> LocalBoxFuture<'static, bool>;
    /// `previewTransferOwnership`.
    fn preview(&self, request: &TransferRequest) -> LocalBoxFuture<'static, Result<TransferOwnershipPreview, String>>;
    /// The ownership prompt: the chosen policy, `None` when dismissed.
    fn confirm_ownership(
        &self,
        preview: &TransferOwnershipPreview,
    ) -> LocalBoxFuture<'static, Option<TransferOwnershipPolicy>>;
    /// The review (the production prompt or the transfer confirm).
    fn confirm(&self, request: &TransferRequest, preview: &TransferOwnershipPreview) -> LocalBoxFuture<'static, bool>;
    fn execute(&self, request: TransferRequest);
}

/// The error of a rebuild whose preview carries no plan (TS:76).
pub const REBUILD_PREVIEW_UNAVAILABLE: &str = "TRANSFER_REBUILD_PREVIEW_UNAVAILABLE";

/// `freezeTransferRequest` (TS:23-39): the request as reviewed, with the strategy normalised to its one
/// backend pair and the rebuild confirmation cleared. The caller's value is a snapshot already (owned).
pub fn freeze_transfer_request(input: &TransferRequest) -> TransferRequest {
    let (mode, drop_target_before_create) =
        transfer_strategy_options(resolve_transfer_strategy(Some(input.mode.clone()), input.drop_target_before_create));
    let mut request = input.clone();
    request.mode = mode;
    request.drop_target_before_create = drop_target_before_create;
    request.drop_target_confirmed = false;
    request
}

/// `createTransferSubmission` (TS:46-87). Invalidating it ([`cancel`](Self::cancel) or a newer
/// [`start`](Self::start)) stops every later await from opening a prompt or starting the transfer.
#[derive(Default)]
pub struct TransferSubmission {
    generation: Cell<u64>,
}

impl TransferSubmission {
    pub fn cancel(&self) {
        self.generation.set(self.generation.get() + 1);
    }

    /// `true`: executed. `false`: dismissed, refused or superseded. A stale step returns `Ok(false)` and
    /// swallows its error.
    pub async fn start(&self, input: TransferRequest, ports: &dyn SubmissionPorts) -> Result<bool, String> {
        let token = self.begin();
        self.start_with(token, input, ports).await
    }

    /// Takes the next token synchronously. An `async fn`'s body only runs at its first poll, so a caller
    /// that spawns the submission takes the token here, before the spawn, and a cancel that lands before
    /// that first poll still invalidates it.
    pub fn begin(&self) -> u64 {
        let token = self.generation.get() + 1;
        self.generation.set(token);
        token
    }

    /// [`start`](Self::start) with a token from [`begin`](Self::begin).
    pub async fn start_with(
        &self,
        token: u64,
        input: TransferRequest,
        ports: &dyn SubmissionPorts,
    ) -> Result<bool, String> {
        match self.run(token, input, ports).await {
            Err(_) if self.generation.get() != token => Ok(false),
            other => other,
        }
    }

    async fn run(&self, token: u64, input: TransferRequest, ports: &dyn SubmissionPorts) -> Result<bool, String> {
        let current = || self.generation.get() == token;
        let mut request = freeze_transfer_request(&input);
        if !current() {
            return Ok(false);
        }
        if !ports.ensure_writable(&request).await || !current() {
            return Ok(false);
        }
        let mut preview = if request.content == TransferContent::DataOnly {
            TransferOwnershipPreview { missing_owners: Vec::new(), target_owner: String::new(), rebuild: None }
        } else {
            ports.preview(&request).await?
        };
        if !current() {
            return Ok(false);
        }
        if !preview.missing_owners.is_empty() {
            let Some(policy) = ports.confirm_ownership(&preview).await else {
                return Ok(false);
            };
            if !current() {
                return Ok(false);
            }
            if policy != request.ownership_policy {
                let mut changed = request.clone();
                changed.ownership_policy = policy;
                request = freeze_transfer_request(&changed);
                preview = ports.preview(&request).await?;
                if !current() {
                    return Ok(false);
                }
            }
        }
        if request.drop_target_before_create && preview.rebuild.is_none() {
            return Err(REBUILD_PREVIEW_UNAVAILABLE.to_string());
        }
        if !ports.confirm(&request, &preview).await || !current() {
            return Ok(false);
        }
        let mut execution = request.clone();
        execution.drop_target_confirmed = request.drop_target_before_create;
        ports.execute(execution);
        Ok(true)
    }
}

// ---------------------------------------------------------------------------------------------
// Saved-task load tracking (TLT)
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskLoadToken {
    pub generation: u64,
    pub task_id: String,
}

/// `createTaskLoadTracker`: a later task selection or a cancel invalidates an earlier load.
#[derive(Default)]
pub struct TaskLoadTracker {
    generation: Cell<u64>,
}

impl TaskLoadTracker {
    pub fn begin(&self, task_id: &str) -> TaskLoadToken {
        self.generation.set(self.generation.get() + 1);
        TaskLoadToken { generation: self.generation.get(), task_id: task_id.to_string() }
    }

    pub fn cancel(&self) {
        self.generation.set(self.generation.get() + 1);
    }

    pub fn is_current(&self, token: &TaskLoadToken, active: Option<&str>) -> bool {
        token.generation == self.generation.get() && Some(token.task_id.as_str()) == active
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use dbx_core::transfer::{TransferRebuildPreview, TransferRebuildPreviewTable};
    use futures::channel::oneshot;
    use futures::executor::block_on;
    use futures::task::LocalSpawnExt as _;
    use futures::FutureExt as _;

    use super::*;

    fn kinds(db: Option<&str>) -> Vec<TransferObjectKind> {
        transfer_object_kinds_for_database(db)
    }

    fn catalog(name: &str, catalog_type: &str) -> CatalogInfo {
        CatalogInfo { name: name.into(), catalog_type: catalog_type.into(), is_current: false, comment: None }
    }

    fn config(db_type: &str, extra: Value) -> ConnectionConfig {
        let mut value = json!({ "id": "c1", "name": "Conn", "db_type": db_type, "host": "h", "port": 1, "username": "u", "password": "" });
        if let (Value::Object(base), Value::Object(more)) = (&mut value, extra) {
            base.extend(more);
        }
        serde_json::from_value(value).expect("config deserializes")
    }

    // ----- TOK -----

    #[test]
    fn groups_databases_into_families() {
        for (db, family) in [
            ("mysql", TransferFamily::Mysql),
            ("gbase", TransferFamily::Mysql),
            ("postgres", TransferFamily::Postgres),
            ("kingbase", TransferFamily::Postgres),
            ("gaussdb", TransferFamily::Postgres),
            ("kwdb", TransferFamily::Postgres),
            ("opengauss", TransferFamily::Postgres),
            ("oracle", TransferFamily::Oracle),
            ("dameng", TransferFamily::Oracle),
            ("oceanbase-oracle", TransferFamily::Oracle),
            ("sqlserver", TransferFamily::SqlServer),
        ] {
            assert_eq!(transfer_object_family(Some(db)), Some(family), "{db}");
        }
        assert_eq!(transfer_object_family(Some("sqlite")), None);
        assert_eq!(transfer_object_family(None), None);
    }

    #[test]
    fn returns_per_family_kinds() {
        use TransferObjectKind::*;
        assert_eq!(kinds(Some("mysql")), [Table, View, Procedure, Function, Trigger, Event]);
        assert_eq!(kinds(Some("postgres")), [Table, View, MaterializedView, Procedure, Function, Trigger, Sequence]);
        assert_eq!(kinds(Some("dameng")), [Table, View, MaterializedView, Procedure, Function, Trigger, Sequence]);
        assert_eq!(kinds(Some("sqlserver")), [Table, View, Procedure, Function, Trigger, Sequence]);
    }

    #[test]
    fn covers_every_transfer_capable_database() {
        // The full manifest sweep is `tests/transfer_parity.rs`; this pins the rule on a sample.
        for db in [
            "sqlite",
            "duckdb",
            "mongodb",
            "clickhouse",
            "cloudflare-d1",
            "goldendb",
            "doris",
            "starrocks",
            "redis",
            "jdbc",
        ] {
            let expected = if supports_transfer(db) { vec![TransferObjectKind::Table] } else { Vec::new() };
            assert_eq!(kinds(Some(db)), expected, "{db}");
        }
        assert!(supports_transfer("sqlite") && supports_transfer("mysql"));
    }

    #[test]
    fn no_objects_without_transfer_support() {
        assert!(kinds(None).is_empty());
        assert!(kinds(Some("redis")).is_empty());
        assert!(kinds(Some("not-a-database")).is_empty());
    }

    #[test]
    fn detects_same_family() {
        assert!(is_same_transfer_family(Some("mysql"), Some("gbase")));
        assert!(is_same_transfer_family(Some("postgres"), Some("kingbase")));
        assert!(!is_same_transfer_family(Some("mysql"), Some("postgres")));
        assert!(!is_same_transfer_family(Some("sqlite"), Some("sqlite")));
        assert!(!is_same_transfer_family(None, None));
    }

    #[test]
    fn cross_family_is_sequences_only() {
        use TransferObjectKind::*;
        assert_eq!(cross_family_transferable_kinds(Some("sqlserver"), Some("oracle")), [Sequence]);
        assert_eq!(cross_family_transferable_kinds(Some("oracle"), Some("sqlserver")), [Sequence]);
        assert!(cross_family_transferable_kinds(Some("mysql"), Some("sqlserver")).is_empty());
        assert!(cross_family_transferable_kinds(Some("postgres"), Some("mysql")).is_empty());
        assert!(cross_family_transferable_kinds(Some("sqlite"), Some("mysql")).is_empty());
        assert_eq!(cross_family_transferable_kinds(Some("mysql"), Some("gbase")), kinds(Some("mysql")));
        assert_eq!(cross_family_transferable_kinds(Some("kingbase"), Some("postgres")), kinds(Some("kingbase")));
    }

    #[test]
    fn transfer_type_keeps_the_raw_type_for_doris_family_connections() {
        assert_eq!(transfer_database_type(&config("mysql", json!({ "driver_profile": "starrocks" }))), "mysql");
        assert_eq!(transfer_database_type(&config("mysql", json!({ "driver_profile": "selectdb" }))), "mysql");
        assert_eq!(transfer_database_type(&config("gbase", json!({}))), "mysql");
        assert_eq!(transfer_database_type(&config("gbase", json!({ "driver_profile": "gbase8s" }))), "informix");
        assert_eq!(transfer_database_type(&config("postgres", json!({}))), "postgres");
        assert_eq!(
            transfer_database_type(&config("jdbc", json!({ "connection_string": "jdbc:starrocks://h" }))),
            "jdbc"
        );
        assert_eq!(
            transfer_database_type(&config("jdbc", json!({ "connection_string": "jdbc:oracle:thin:@h" }))),
            "oracle"
        );
    }

    // ----- DSEL -----

    #[test]
    fn kingbase_default_database_distinct_from_none() {
        let option = encode_transfer_database_option(Some("kingbase"), "");
        assert_eq!(option, TREE_SCHEMA_DEFAULT_DATABASE_SELECT_VALUE);
        assert!(is_transfer_database_selected(&option));
        assert!(!is_transfer_database_selected(""));
        assert_eq!(decode_transfer_database_option(Some("kingbase"), &option), "");
    }

    #[test]
    fn postgres_tree_schema_default_contract() {
        let option = encode_transfer_database_option(Some("postgres"), "");
        assert_eq!(option, TREE_SCHEMA_DEFAULT_DATABASE_SELECT_VALUE);
        assert_eq!(decode_transfer_database_option(Some("postgres"), &option), "");
        // A non-tree-schema engine's empty database is the "no database" option, and a tree-schema
        // value is not decoded for an engine without that mode.
        assert_eq!(encode_transfer_database_option(Some("mysql"), ""), EMPTY_DATABASE_SELECT_VALUE);
        assert_eq!(decode_transfer_database_option(Some("mysql"), EMPTY_DATABASE_SELECT_VALUE), "");
        assert_eq!(
            decode_transfer_database_option(Some("mysql"), TREE_SCHEMA_DEFAULT_DATABASE_SELECT_VALUE),
            TREE_SCHEMA_DEFAULT_DATABASE_SELECT_VALUE
        );
        for db in ["kingbase", "dameng", "mysql", "mongodb", "starrocks"] {
            assert_eq!(encode_transfer_database_option(Some(db), "app"), "app");
            assert_eq!(decode_transfer_database_option(Some(db), "analytics"), "analytics");
        }
    }

    #[test]
    fn normalizes_empty_internal_and_starrocks_default_catalogs() {
        assert_eq!(normalize_transfer_catalog("", &[]), "");
        assert_eq!(normalize_transfer_catalog("  ", &[]), "");
        assert_eq!(normalize_transfer_catalog("internal", &[]), "");
        assert_eq!(normalize_transfer_catalog("default_catalog", &[catalog("default_catalog", "Internal")]), "");
        assert_eq!(normalize_transfer_catalog(" hive ", &[catalog("hive", "Hive")]), "hive");
    }

    fn selection<'a>(
        connection_id: &'a str,
        catalog: &'a str,
        catalogs: &'a [CatalogInfo],
        database: &'a str,
    ) -> TransferDatabaseSelection<'a> {
        TransferDatabaseSelection { connection_id, catalog, catalogs, database }
    }

    #[test]
    fn internal_catalog_aliases_are_the_same_database() {
        let internal = [catalog("internal", "internal")];
        let default_catalog = [catalog("default_catalog", "Internal")];
        let base = selection("connection-1", "", &[], "sales");
        assert!(is_same_transfer_database(&base, &selection("connection-1", "internal", &internal, "sales")));
        assert!(is_same_transfer_database(
            &base,
            &selection("connection-1", "default_catalog", &default_catalog, "sales")
        ));
    }

    #[test]
    fn external_catalogs_stay_distinct() {
        let iceberg = [catalog("iceberg", "Iceberg")];
        let hive = [catalog("hive", "Hive")];
        assert!(!is_same_transfer_database(
            &selection("connection-1", "iceberg", &iceberg, "sales"),
            &selection("connection-1", "hive", &hive, "sales")
        ));
    }

    #[test]
    fn no_concatenation_collisions() {
        // `a:b` / `c` against `a` / `b:c` style splits: fields compare one by one.
        assert!(!is_same_transfer_database(&selection("ab", "", &[], "c"), &selection("a", "", &[], "bc")));
        assert!(!is_same_transfer_database(&selection("a:b", "", &[], "c"), &selection("a", "", &[], "b:c")));
    }

    #[test]
    fn doris_family_and_internal_catalog_rules() {
        assert!(is_internal_doris_catalog(Some("INTERNAL"), Some("x")));
        assert!(!is_internal_doris_catalog(Some("hive"), Some("internal")));
        assert!(is_internal_doris_catalog(None, Some(" internal ")));
        assert!(is_internal_doris_catalog(Some("  "), Some("internal")));
        assert!(is_doris_family_catalog_capable(&config("doris", json!({}))));
        assert!(is_doris_family_catalog_capable(&config("mysql", json!({ "driver_profile": "starrocks" }))));
        assert!(is_doris_family_catalog_capable(&config("mysql", json!({ "driver_profile": "selectdb" }))));
        assert!(!is_doris_family_catalog_capable(&config("mysql", json!({ "driver_profile": "manticore" }))));
        assert!(!is_doris_family_catalog_capable(&config("mysql", json!({}))));
    }

    // ----- TSEL, TLT -----

    fn names(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn serializes_non_table_selections_in_request_order() {
        use TransferObjectKind::*;
        let selected = vec![(View, names(&["v1", "v2"])), (Sequence, names(&["s1"])), (Table, names(&["t1"]))];
        let result = build_transfer_object_selections(&selected, &[]);
        assert_eq!(result.len(), 2);
        assert_eq!((result[0].object_type, result[0].names.clone()), (View, names(&["v1", "v2"])));
        assert_eq!((result[1].object_type, result[1].names.clone()), (Sequence, names(&["s1"])));
        assert!(build_transfer_object_selections(&[(Table, names(&["t1", "t2"]))], &[]).is_empty());
        assert!(build_transfer_object_selections(&[], &[]).is_empty());
    }

    #[test]
    fn filters_disabled_object_types_even_when_stale_selections_remain() {
        use TransferObjectKind::*;
        let selected = vec![(View, names(&["v1"])), (Sequence, names(&["s1"])), (Procedure, names(&["p1"]))];
        let result = build_transfer_object_selections(&selected, &[View, Sequence]);
        assert_eq!(result.len(), 1);
        assert_eq!((result[0].object_type, result[0].names.clone()), (Procedure, names(&["p1"])));
    }

    #[test]
    fn keeps_task_b_active_when_task_a_resolves_after_it() {
        let tracker = TaskLoadTracker::default();
        let a = tracker.begin("a");
        let b = tracker.begin("b");
        assert!(!tracker.is_current(&a, Some("b")));
        assert!(!tracker.is_current(&a, Some("a")), "an older token is stale even for its own task");
        assert!(tracker.is_current(&b, Some("b")));
        assert!(!tracker.is_current(&b, Some("a")), "the active task moved on");
        assert!(!tracker.is_current(&b, None));
        tracker.cancel();
        assert!(!tracker.is_current(&b, Some("b")));
    }

    // ----- TSS strategies -----

    #[test]
    fn legacy_rebuild_flag_wins_for_every_mode() {
        for mode in [TransferMode::Append, TransferMode::Overwrite, TransferMode::Upsert] {
            assert_eq!(resolve_transfer_strategy(Some(mode), true), TransferStrategy::Rebuild);
        }
    }

    #[test]
    fn maps_each_strategy_to_one_backend_pair() {
        for (strategy, pair) in [
            (TransferStrategy::Append, (TransferMode::Append, false)),
            (TransferStrategy::Overwrite, (TransferMode::Overwrite, false)),
            (TransferStrategy::Upsert, (TransferMode::Upsert, false)),
            (TransferStrategy::Rebuild, (TransferMode::Append, true)),
        ] {
            assert_eq!(transfer_strategy_options(strategy), pair);
            assert_eq!(resolve_transfer_strategy(Some(pair.0), pair.1), strategy);
        }
    }

    #[test]
    fn legacy_tasks_default_to_append() {
        assert_eq!(resolve_transfer_strategy(None, false), TransferStrategy::Append);
    }

    #[test]
    fn explains_rebuild_availability() {
        use RebuildUnavailable::*;
        for (content, target, reason) in [
            (TransferContent::DataOnly, Some("postgres"), Some(DataOnly)),
            (TransferContent::StructureAndData, Some("mongodb"), Some(Unsupported)),
            (TransferContent::StructureOnly, Some("postgres"), None),
            (TransferContent::StructureAndData, Some("sqlite"), None),
            (TransferContent::StructureAndData, None, Some(Unsupported)),
        ] {
            assert_eq!(rebuild_unavailable_reason(content, target), reason, "{content:?} {target:?}");
        }
        assert_eq!(REBUILD_TARGET_TYPES.len(), 11);
    }

    // ----- TSS submission -----

    fn request() -> TransferRequest {
        TransferRequest {
            transfer_id: "transfer-1".into(),
            source_connection_id: "source".into(),
            source_database: "app".into(),
            source_schema: "public".into(),
            source_catalog: None,
            target_connection_id: "target".into(),
            target_database: "warehouse".into(),
            target_schema: "reporting".into(),
            target_catalog: None,
            tables: names(&["Orders"]),
            create_table: true,
            content: TransferContent::StructureAndData,
            objects: vec![TransferObjectSelection {
                object_type: TransferObjectKind::Table,
                names: names(&["Orders"]),
            }],
            mode: TransferMode::Append,
            target_table_name_case: TransferTableNameCase::Preserve,
            quote_target_column_names: true,
            ownership_policy: TransferOwnershipPolicy::Preserve,
            batch_size: 1000,
            drop_target_before_create: true,
            drop_target_confirmed: false,
        }
    }

    fn preview(missing_owners: &[&str], with_plan: bool, sql: &str) -> TransferOwnershipPreview {
        TransferOwnershipPreview {
            missing_owners: names(missing_owners),
            target_owner: "owner".into(),
            rebuild: with_plan.then(|| TransferRebuildPreview {
                sql: sql.into(),
                tables: vec![TransferRebuildPreviewTable {
                    source_table: "Orders".into(),
                    target_table: "orders".into(),
                    backup_table: Some("orders__dbx_bak_123".into()),
                }],
            }),
        }
    }

    type Gate<T> = Rc<RefCell<Option<oneshot::Receiver<T>>>>;

    /// A port set with scripted answers; `preview_gate` / `confirm_gate` hold the answer until the test sends it.
    struct Ports {
        previews: RefCell<Vec<(String, TransferOwnershipPolicy, bool)>>,
        reviewed: RefCell<Vec<(TransferRequest, Option<String>)>>,
        executions: RefCell<Vec<TransferRequest>>,
        confirmations: Cell<usize>,
        policy: Option<TransferOwnershipPolicy>,
        missing_owners: Vec<&'static str>,
        with_plan: bool,
        preview_gate: Gate<Result<TransferOwnershipPreview, String>>,
        confirm_gate: Gate<bool>,
        confirm_gate_for: Option<&'static str>,
        fail_preview: bool,
    }

    impl Ports {
        fn new() -> Rc<Self> {
            Rc::new(Self {
                previews: RefCell::default(),
                reviewed: RefCell::default(),
                executions: RefCell::default(),
                confirmations: Cell::new(0),
                policy: Some(TransferOwnershipPolicy::Preserve),
                missing_owners: Vec::new(),
                with_plan: true,
                preview_gate: Rc::default(),
                confirm_gate: Rc::default(),
                confirm_gate_for: None,
                fail_preview: false,
            })
        }

        fn with(configure: impl FnOnce(&mut Self)) -> Rc<Self> {
            let mut ports = Rc::try_unwrap(Self::new()).ok().expect("fresh ports");
            configure(&mut ports);
            Rc::new(ports)
        }
    }

    impl SubmissionPorts for Rc<Ports> {
        fn ensure_writable(&self, _request: &TransferRequest) -> LocalBoxFuture<'static, bool> {
            async { true }.boxed_local()
        }

        fn preview(
            &self,
            request: &TransferRequest,
        ) -> LocalBoxFuture<'static, Result<TransferOwnershipPreview, String>> {
            self.previews.borrow_mut().push((
                request.transfer_id.clone(),
                request.ownership_policy.clone(),
                request.drop_target_confirmed,
            ));
            let gate = self.preview_gate.borrow_mut().take();
            let missing = self.missing_owners.clone();
            let with_plan = self.with_plan;
            let sql = if request.ownership_policy == TransferOwnershipPolicy::ReassignMissing {
                "REASSIGNED PLAN"
            } else {
                "ORIGINAL PLAN"
            };
            let fail = self.fail_preview;
            async move {
                if let Some(gate) = gate {
                    return gate.await.map_err(|_| "gate dropped".to_string())?;
                }
                if fail {
                    return Err("Data-only must not load DDL preview".into());
                }
                Ok(preview(&missing, with_plan, sql))
            }
            .boxed_local()
        }

        fn confirm_ownership(
            &self,
            _preview: &TransferOwnershipPreview,
        ) -> LocalBoxFuture<'static, Option<TransferOwnershipPolicy>> {
            let policy = self.policy.clone();
            async move { policy }.boxed_local()
        }

        fn confirm(
            &self,
            request: &TransferRequest,
            preview: &TransferOwnershipPreview,
        ) -> LocalBoxFuture<'static, bool> {
            self.confirmations.set(self.confirmations.get() + 1);
            self.reviewed.borrow_mut().push((request.clone(), preview.rebuild.as_ref().map(|plan| plan.sql.clone())));
            let gated = self.confirm_gate_for.is_none_or(|id| id == request.transfer_id);
            let gate = if gated { self.confirm_gate.borrow_mut().take() } else { None };
            async move {
                match gate {
                    Some(gate) => gate.await.unwrap_or(false),
                    None => true,
                }
            }
            .boxed_local()
        }

        fn execute(&self, request: TransferRequest) {
            self.executions.borrow_mut().push(request);
        }
    }

    /// Runs `future` on a local pool, polling it to its first pending point.
    fn poll_once<T>(
        pool: &mut futures::executor::LocalPool,
        future: impl std::future::Future<Output = T> + 'static,
    ) -> Rc<RefCell<Option<T>>>
    where
        T: 'static,
    {
        let slot = Rc::new(RefCell::new(None));
        let out = slot.clone();
        pool.spawner()
            .spawn_local(async move {
                let value = future.await;
                *out.borrow_mut() = Some(value);
            })
            .expect("spawn");
        pool.run_until_stalled();
        slot
    }

    #[test]
    fn reviews_backend_sql_and_executes_frozen_request_after_confirmation() {
        let (decision, receive) = oneshot::channel();
        let ports = Ports::with(|p| *p.confirm_gate.borrow_mut() = Some(receive));
        let submission = Rc::new(TransferSubmission::default());
        let mut pool = futures::executor::LocalPool::new();
        let mut input = request();
        input.mode = TransferMode::Upsert;
        input.drop_target_confirmed = true;
        let result = poll_once(&mut pool, {
            let (submission, ports) = (submission.clone(), ports.clone());
            async move { submission.start(input, &ports).await }
        });
        assert_eq!(ports.reviewed.borrow().len(), 1);
        let previews = ports.previews.borrow();
        assert_eq!(previews.len(), 1);
        assert_eq!(previews[0].2, false, "the preview sees drop_target_confirmed == false");
        let (reviewed, sql) = ports.reviewed.borrow()[0].clone();
        assert_eq!(reviewed.mode, TransferMode::Append, "legacy upsert + rebuild reviews as append");
        assert!(reviewed.drop_target_before_create && !reviewed.drop_target_confirmed);
        assert_eq!(sql.as_deref(), Some("ORIGINAL PLAN"));
        assert!(ports.executions.borrow().is_empty());
        decision.send(true).expect("decision");
        pool.run_until_stalled();
        assert_eq!(result.borrow().clone(), Some(Ok(true)));
        let executions = ports.executions.borrow();
        assert_eq!(executions.len(), 1);
        assert!(executions[0].drop_target_confirmed, "the executed request carries the rebuild confirmation");
        assert_eq!(executions[0].mode, TransferMode::Append);
        assert_eq!(executions[0].tables, reviewed.tables);
        assert_eq!(executions[0].transfer_id, reviewed.transfer_id);
    }

    #[test]
    fn discards_a_preview_after_cancel() {
        let (backend, receive) = oneshot::channel();
        let ports = Ports::with(|p| *p.preview_gate.borrow_mut() = Some(receive));
        let submission = Rc::new(TransferSubmission::default());
        let mut pool = futures::executor::LocalPool::new();
        let result = poll_once(&mut pool, {
            let (submission, ports) = (submission.clone(), ports.clone());
            async move { submission.start(request(), &ports).await }
        });
        submission.cancel();
        backend.send(Ok(preview(&["old_owner"], true, "PLAN"))).ok();
        pool.run_until_stalled();
        assert_eq!(result.borrow().clone(), Some(Ok(false)));
        assert!(ports.reviewed.borrow().is_empty());
        assert!(ports.executions.borrow().is_empty());
    }

    #[test]
    fn older_confirmation_never_executes_after_newer_start() {
        let (decision, receive) = oneshot::channel();
        let ports = Ports::with(|p| {
            *p.confirm_gate.borrow_mut() = Some(receive);
            p.confirm_gate_for = Some("old");
        });
        let submission = Rc::new(TransferSubmission::default());
        let mut pool = futures::executor::LocalPool::new();
        let mut old_request = request();
        old_request.transfer_id = "old".into();
        let old = poll_once(&mut pool, {
            let (submission, ports) = (submission.clone(), ports.clone());
            async move { submission.start(old_request, &ports).await }
        });
        assert_eq!(ports.confirmations.get(), 1);
        let mut new_request = request();
        new_request.transfer_id = "new".into();
        let new = poll_once(&mut pool, {
            let (submission, ports) = (submission.clone(), ports.clone());
            async move { submission.start(new_request, &ports).await }
        });
        assert_eq!(new.borrow().clone(), Some(Ok(true)));
        decision.send(true).ok();
        pool.run_until_stalled();
        assert_eq!(old.borrow().clone(), Some(Ok(false)));
        let ids: Vec<String> = ports.executions.borrow().iter().map(|r| r.transfer_id.clone()).collect();
        assert_eq!(ids, ["new"]);
    }

    #[test]
    fn re_previews_changed_ownership_policy_with_same_id() {
        let ports = Ports::with(|p| {
            p.missing_owners = vec!["old_owner"];
            p.policy = Some(TransferOwnershipPolicy::ReassignMissing);
        });
        let submission = TransferSubmission::default();
        let result = block_on(submission.start(request(), &ports));
        assert_eq!(result, Ok(true));
        let previews = ports.previews.borrow();
        assert_eq!(
            *previews,
            [
                ("transfer-1".to_string(), TransferOwnershipPolicy::Preserve, false),
                ("transfer-1".to_string(), TransferOwnershipPolicy::ReassignMissing, false),
            ]
        );
        let reviewed: Vec<Option<String>> = ports.reviewed.borrow().iter().map(|(_, sql)| sql.clone()).collect();
        assert_eq!(reviewed, [Some("REASSIGNED PLAN".to_string())]);
        assert_eq!(ports.executions.borrow()[0].ownership_policy, TransferOwnershipPolicy::ReassignMissing);
    }

    #[test]
    fn dismissed_ownership_prompt_starts_nothing() {
        let ports = Ports::with(|p| {
            p.missing_owners = vec!["old_owner"];
            p.policy = None;
        });
        assert_eq!(block_on(TransferSubmission::default().start(request(), &ports)), Ok(false));
        assert!(ports.reviewed.borrow().is_empty() && ports.executions.borrow().is_empty());
    }

    #[test]
    fn refuses_rebuild_without_plan() {
        let ports = Ports::with(|p| p.with_plan = false);
        let result = block_on(TransferSubmission::default().start(request(), &ports));
        assert_eq!(result, Err(REBUILD_PREVIEW_UNAVAILABLE.to_string()));
        assert!(ports.executions.borrow().is_empty());
    }

    #[test]
    fn cancelled_preview_errors_are_swallowed() {
        let (backend, receive) = oneshot::channel();
        let ports = Ports::with(|p| *p.preview_gate.borrow_mut() = Some(receive));
        let submission = Rc::new(TransferSubmission::default());
        let mut pool = futures::executor::LocalPool::new();
        let result = poll_once(&mut pool, {
            let (submission, ports) = (submission.clone(), ports.clone());
            async move { submission.start(request(), &ports).await }
        });
        submission.cancel();
        backend.send(Err("old connection failed".into())).ok();
        pool.run_until_stalled();
        assert_eq!(result.borrow().clone(), Some(Ok(false)));
    }

    #[test]
    fn data_only_requests_skip_preview_and_rebuild_authorization() {
        for mode in [TransferMode::Append, TransferMode::Overwrite, TransferMode::Upsert] {
            let ports = Ports::with(|p| p.fail_preview = true);
            let mut input = request();
            input.content = TransferContent::DataOnly;
            input.create_table = false;
            input.mode = mode.clone();
            input.drop_target_before_create = false;
            input.drop_target_confirmed = true;
            assert_eq!(block_on(TransferSubmission::default().start(input, &ports)), Ok(true));
            assert!(ports.previews.borrow().is_empty(), "data-only never loads a preview");
            let executions = ports.executions.borrow();
            assert_eq!(executions[0].mode, mode);
            assert_eq!(executions[0].content, TransferContent::DataOnly);
            assert!(
                !executions[0].create_table
                    && !executions[0].drop_target_before_create
                    && !executions[0].drop_target_confirmed
            );
        }
    }

    // ----- Form -----

    fn side(id: &str, db_type: &str, database: &str) -> TransferSide {
        TransferSide {
            connection_id: id.into(),
            db_type: Some(db_type.into()),
            transfer_type: Some(db_type.into()),
            database: database.into(),
            ..TransferSide::default()
        }
    }

    fn form() -> TransferForm {
        use TransferObjectKind::*;
        let mut form = TransferForm::default();
        form.source = side("src", "mysql", "app");
        form.target = side("dst", "postgres", "warehouse");
        form.object_groups = vec![(Table, names(&["users", "orders"])), (View, names(&["v1"]))];
        form.selected = vec![(Table, names(&["users"]))];
        form
    }

    #[test]
    fn can_start_rules() {
        assert!(form().can_start());
        let with = |change: &dyn Fn(&mut TransferForm)| {
            let mut f = form();
            change(&mut f);
            f.can_start()
        };
        assert!(!with(&|f| f.source.connection_id.clear()), "1 source connection");
        assert!(!with(&|f| f.source.database.clear()), "2 source database");
        assert!(!with(&|f| f.target.connection_id.clear()), "3 target connection");
        assert!(!with(&|f| f.target.database.clear()), "4 target database");
        assert!(!with(&|f| f.source.catalogs = vec![catalog("a", "x"), catalog("b", "y")]), "5 source catalog");
        assert!(with(&|f| {
            f.source.catalogs = vec![catalog("a", "x"), catalog("b", "y")];
            f.source.catalog = "a".into();
        }));
        assert!(!with(&|f| f.target.catalogs = vec![catalog("a", "x"), catalog("b", "y")]), "6 target catalog");
        assert!(!with(&|f| f.selected.clear()), "7 selection");
        assert!(!with(&|f| f.selected = vec![(TransferObjectKind::Table, Vec::new())]), "7 empty selection");
        assert!(
            with(&|f| f.selected = vec![(TransferObjectKind::View, names(&["v1"]))]),
            "a view alone is a selection"
        );
        assert!(
            !with(&|f| {
                f.selected_strategy = TransferStrategy::Rebuild;
                f.target.db_type = Some("mongodb".into());
            }),
            "8 rebuild unavailable"
        );
        assert!(with(&|f| f.selected_strategy = TransferStrategy::Rebuild), "rebuild available");
        // 9 same database and schema.
        assert!(!with(&|f| f.target = side("src", "mysql", "app")), "9 same source and target");
        assert!(
            with(&|f| {
                f.target = side("src", "mysql", "app");
                f.target.schema = "other".into();
            }),
            "the same database in another schema is allowed (DTDS:97)"
        );
    }

    #[test]
    fn structure_only_shows_append_unless_rebuild() {
        let mut f = form();
        f.content = TransferContent::StructureOnly;
        f.selected_strategy = TransferStrategy::Overwrite;
        assert_eq!(f.effective_strategy(), TransferStrategy::Append);
        f.selected_strategy = TransferStrategy::Rebuild;
        assert_eq!(f.effective_strategy(), TransferStrategy::Rebuild);
        f.content = TransferContent::StructureAndData;
        f.selected_strategy = TransferStrategy::Upsert;
        assert_eq!(f.effective_strategy(), TransferStrategy::Upsert);
    }

    #[test]
    fn data_only_disables_every_non_table_group_with_data_only_hint() {
        let mut f = form();
        f.source = side("src", "postgres", "app");
        f.content = TransferContent::DataOnly;
        assert_eq!(f.disabled_groups(), [TransferObjectKind::View]);
        assert_eq!(f.disabled_hint_key(), "transfer.objectDataOnlyDisabled");
        assert_eq!(f.rebuild_unavailable(), Some(RebuildUnavailable::DataOnly));
        f.content = TransferContent::StructureAndData;
        assert!(f.disabled_groups().is_empty(), "same family keeps every kind");
    }

    #[test]
    fn cross_family_disables_groups_with_cross_family_hint() {
        let f = form();
        assert_eq!(f.disabled_groups(), [TransferObjectKind::View]);
        assert_eq!(f.disabled_hint_key(), "transfer.objectCrossFamilyDisabled");
        let mut sequences = form();
        sequences.source = side("src", "sqlserver", "app");
        sequences.target = side("dst", "oracle", "w");
        sequences.object_groups = vec![
            (TransferObjectKind::Table, names(&["t"])),
            (TransferObjectKind::Sequence, names(&["s"])),
            (TransferObjectKind::View, names(&["v"])),
        ];
        assert_eq!(sequences.disabled_groups(), [TransferObjectKind::View]);
        assert!(!sequences.show_cross_family_view_hint(), "views are never allowed across families");
        let mut missing = form();
        missing.target = TransferSide::default();
        assert!(missing.disabled_groups().contains(&TransferObjectKind::View), "no target type allows nothing");
    }

    #[test]
    fn quote_option_follows_the_raw_target_type() {
        let mut f = form();
        assert!(!f.show_target_column_quote_option());
        f.target.db_type = Some("gaussdb".into());
        assert!(f.show_target_column_quote_option());
        f.target.db_type = Some("opengauss".into());
        assert!(f.show_target_column_quote_option());
    }

    #[test]
    fn swap_exchanges_sides_and_clears_objects() {
        let mut f = form();
        f.source.schema = "s1".into();
        f.source.pending_schema = "p".into();
        f.pending_tables = Some(names(&["users"]));
        f.object_search = "us".into();
        let (source, target) = (f.source.clone(), f.target.clone());
        assert!(f.swap());
        assert_eq!(f.target.connection_id, source.connection_id);
        assert_eq!(f.target.schema, "s1");
        assert_eq!(f.source.connection_id, target.connection_id);
        assert_eq!(f.source.db_type, target.db_type, "the type travels with the connection");
        assert!(f.object_groups.is_empty() && f.selected.is_empty() && f.object_search.is_empty());
        assert!(f.pending_tables.is_none() && f.pending_objects.is_none());
        assert!(f.source.pending_schema.is_empty() && f.target.pending_schema.is_empty());
        assert_eq!(f.content, TransferContent::StructureAndData, "options are kept");
    }

    #[test]
    fn swap_of_identical_sides_is_a_no_op() {
        let mut f = form();
        f.target = f.source.clone();
        f.pending_tables = Some(names(&["users"]));
        let before = f.clone();
        assert!(!f.swap());
        assert_eq!(f.source, before.source);
        assert_eq!(f.selected, before.selected);
        assert!(f.pending_tables.is_some(), "nothing was cleared");
        let mut empty = TransferForm::default();
        assert!(!empty.swap(), "both sides unselected");
    }

    #[test]
    fn pending_tables_keep_only_listed_tables() {
        let mut f = form();
        f.selected.clear();
        f.pending_tables = Some(names(&["orders", "missing"]));
        f.apply_pending_tables();
        assert_eq!(f.selected_tables(), ["orders"]);
        assert!(f.pending_tables.is_none());
        // Nothing listed exists: no selection, and the prefill is consumed all the same.
        let mut none = form();
        none.selected.clear();
        none.pending_tables = Some(names(&["missing"]));
        none.apply_pending_tables();
        assert!(none.selected.is_empty() && none.pending_tables.is_none());
    }

    #[test]
    fn pending_objects_drop_objects_missing_from_the_source() {
        use TransferObjectKind::*;
        let mut f = form();
        f.selected = vec![(Table, names(&["users"]))];
        f.pending_objects =
            Some(vec![(Table, names(&["orders", "gone"])), (View, names(&["v1"])), (Sequence, names(&["s"]))]);
        f.apply_pending_objects();
        assert_eq!(f.selected, [(Table, names(&["orders"])), (View, names(&["v1"]))]);
        assert!(f.pending_objects.is_none());
    }

    #[test]
    fn request_matches_vue_shape() {
        use TransferObjectKind::*;
        let mut f = form();
        f.source.catalogs = vec![catalog("internal", "internal")];
        f.source.catalog = "internal".into();
        f.target.catalogs = vec![catalog("hive", "Hive")];
        f.target.catalog = "hive".into();
        f.target.schema = "reporting".into();
        f.object_groups.push((Procedure, names(&["p1"])));
        f.selected = vec![(Table, names(&["users"])), (View, names(&["v1"])), (Procedure, names(&["p1"]))];
        let request = f.build_request("t-1".into());
        assert_eq!(request.transfer_id, "t-1");
        assert_eq!(request.source_catalog, None, "an internal catalog normalises away");
        assert_eq!(request.target_catalog.as_deref(), Some("hive"));
        assert_eq!(request.source_schema, "app", "the database stands in for an empty schema");
        assert_eq!(request.target_schema, "reporting");
        assert_eq!(request.tables, ["users"]);
        assert_eq!(request.ownership_policy, TransferOwnershipPolicy::Preserve);
        assert!(request.create_table && !request.drop_target_confirmed);
        assert_eq!((request.mode.clone(), request.drop_target_before_create), (TransferMode::Append, false));
        // mysql -> postgres is cross family: views and procedures are disabled and dropped.
        assert!(request.objects.is_empty());
        f.target = side("dst", "mysql", "w");
        let same_family = f.build_request("t-2".into());
        let kinds: Vec<_> = same_family.objects.iter().map(|o| o.object_type).collect();
        assert_eq!(kinds, [View, Procedure]);
        f.content = TransferContent::DataOnly;
        f.selected_strategy = TransferStrategy::Upsert;
        let data_only = f.build_request("t-3".into());
        assert!(!data_only.create_table && data_only.objects.is_empty());
        assert_eq!(data_only.mode, TransferMode::Upsert);
        f.content = TransferContent::StructureAndData;
        f.selected_strategy = TransferStrategy::Rebuild;
        let rebuild = f.build_request("t-4".into());
        assert_eq!(
            (rebuild.mode, rebuild.drop_target_before_create, rebuild.drop_target_confirmed),
            (TransferMode::Append, true, false)
        );
    }

    #[test]
    fn database_options_decode_in_requests() {
        let mut f = form();
        f.source = side("src", "postgres", &encode_transfer_database_option(Some("postgres"), ""));
        assert_eq!(f.source.database_name(), "");
        assert_eq!(f.source.effective_schema(), "");
        assert!(is_transfer_database_selected(&f.source.database));
        assert!(f.can_start(), "the default database counts as selected");
        assert_eq!(f.build_request("t".into()).source_database, "");
    }

    #[test]
    fn config_snapshot_ignores_selection_order() {
        use TransferObjectKind::*;
        let mut a = form();
        a.selected = vec![(Table, names(&["b", "a"])), (View, names(&["z", "y"]))];
        let mut b = form();
        b.selected = vec![(View, names(&["y", "z"])), (Table, names(&["a", "b"]))];
        assert_eq!(config_snapshot(&a.current_config()), config_snapshot(&b.current_config()));
        b.selected = vec![(View, names(&["y"])), (Table, names(&["a", "b"]))];
        assert_ne!(config_snapshot(&a.current_config()), config_snapshot(&b.current_config()));
    }

    #[test]
    fn dirty_and_discard_rules() {
        let mut f = TransferForm::default();
        assert!(!f.needs_discard_confirm(), "an empty form closes freely");
        f.source.connection_id = "src".into();
        assert!(f.needs_discard_confirm(), "an unsaved form with content asks");
        let mut f = form();
        f.active_task_id = Some("task".into());
        f.saved_snapshot = config_snapshot(&f.current_config());
        assert!(!f.is_dirty() && !f.needs_discard_confirm());
        f.batch_size = 500;
        assert!(f.is_dirty() && f.needs_discard_confirm());
        f.active_task_id = None;
        assert!(!f.is_dirty());
        assert!(f.needs_discard_confirm(), "no active task: content decides");
        assert!(form().can_save_config());
        let mut empty = form();
        empty.target.database.clear();
        assert!(!empty.can_save_config());
    }

    #[test]
    fn reset_restores_the_vue_defaults() {
        let mut f = form();
        f.content = TransferContent::DataOnly;
        f.batch_size = 5;
        f.quote_target_column_names = false;
        f.active_task_id = Some("t".into());
        f.reset();
        assert_eq!(
            (f.content, f.batch_size, f.quote_target_column_names),
            (TransferContent::StructureAndData, 1000, true)
        );
        assert!(f.source == TransferSide::default() && f.active_task_id.is_none() && f.selected.is_empty());
        assert_eq!(f.selected_strategy, TransferStrategy::Append);
    }

    #[test]
    fn review_text_for_rebuild_and_plain() {
        let labels = ReviewLabels {
            summary: "SUMMARY".into(),
            strategy: "STRATEGY".into(),
            rebuild_summary: "REBUILD 1".into(),
            missing_targets: "MISSING".into(),
            target_table_handling: "HANDLING".into(),
        };
        let mut req = request();
        req.objects = vec![
            TransferObjectSelection { object_type: TransferObjectKind::View, names: names(&["v1", "v2"]) },
            TransferObjectSelection { object_type: TransferObjectKind::Sequence, names: names(&["s1"]) },
        ];
        // A plain review (no rebuild plan).
        let plain = preview(&[], false, "");
        assert_eq!(rebuild_confirmation_details(&plain, &labels), "");
        assert_eq!(transfer_review_text(&req, &plain, &labels), "SUMMARY\nHANDLING: STRATEGY\nv1, v2\ns1");
        // A rebuild plan with every backup known, then with a missing target.
        let plan = preview(&[], true, "ALTER TABLE x;");
        assert_eq!(rebuild_confirmation_details(&plan, &labels), "SUMMARY\nREBUILD 1");
        assert_eq!(transfer_review_text(&req, &plan, &labels), "STRATEGY\n\nSUMMARY\nREBUILD 1\n\nALTER TABLE x;");
        let mut missing = preview(&[], true, "SQL");
        missing.rebuild.as_mut().expect("plan").tables[0].backup_table = None;
        assert_eq!(rebuild_confirmation_details(&missing, &labels), "SUMMARY\nREBUILD 1\nMISSING");
        assert_eq!(transfer_object_count(&req), 1 + 3);
    }

    #[test]
    fn strategy_label_keys() {
        let mut req = request();
        req.drop_target_before_create = false;
        for (mode, key) in [
            (TransferMode::Append, "transfer.modeAppend"),
            (TransferMode::Overwrite, "transfer.modeOverwrite"),
            (TransferMode::Upsert, "transfer.modeUpsert"),
        ] {
            req.mode = mode;
            assert_eq!(transfer_strategy_label_key(&req), key);
        }
        req.drop_target_before_create = true;
        assert_eq!(transfer_strategy_label_key(&req), "transfer.modeRebuild");
        req.content = TransferContent::StructureOnly;
        assert_eq!(transfer_strategy_label_key(&req), "transfer.modeRebuildStructure");
        req.drop_target_before_create = false;
        assert_eq!(transfer_strategy_label_key(&req), "transfer.modeKeepExisting");
        assert_eq!(object_kind_label_key(TransferObjectKind::MaterializedView), "transfer.objectTypeMaterializedView");
    }
}
