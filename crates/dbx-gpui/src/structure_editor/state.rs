//! The editor's state over P3.3's `StructureDraftState` (pure): what `TableStructureEditor.vue`
//! keeps in refs besides the drafts, applying a `loadStructure` result (`TSE:2069-2245`), the
//! reload and post-save resets, and the inputs of the pending check and `canApply`.
//!
//! Sections: Task 1 owns everything above the "later sections" marker; Task 5 (preview) and Task 6
//! (concurrent) each append their own `impl EditorState` block at the end of the file.

use std::collections::{BTreeMap, HashMap, HashSet};

use dbx_core::models::connection::{ConnectionConfig, DatabaseType};

use crate::grid::columns::{column_order_keys, ordered_indexes};
use crate::query::rules::js_trim;
use crate::structure::capabilities::{
    structure_capabilities, table_metadata_capabilities, AlterStrategy, StructureCaps, TableInfoTab, TableMetadataCaps,
};
use crate::structure::concurrent::ConcurrentInputs;
use crate::structure::data_types::{
    restore_character_length_units_after_save, supports_character_length_units,
    supports_table_structure_extended_properties,
};
use crate::structure::draft::{
    create_column_drafts, create_foreign_key_drafts, create_index_drafts, create_trigger_drafts,
    has_existing_column_type_change, ChangeContext, ColumnDraft, ColumnInfo, PendingContext, RefreshScope,
    StructureDraftState,
};
use crate::structure::metadata::{MetadataFacet, PartitionProbe, SecondaryMetadata, StructureLoad, StructureTarget};
use crate::structure::persist::{self, create_current_draft, RestoredDraft, StructureEditorDraft, StructureViewport};
use crate::structure::preview::{CanApplyInput, DdlEdit, StructureWarning};

/// What the editor knows besides the draft: the props and the capability refs (`TSE:862-1169`).
#[derive(Clone, Debug)]
pub struct EditorContext {
    pub target: StructureTarget,
    /// The saved config (`store.getConfig(props.connectionId)`); its `Debug` is redacted by dbx-core.
    pub config: ConnectionConfig,
    /// `structureCapabilities` (`TSE:877`).
    pub caps: StructureCaps,
    /// `tableMetadataCapabilities` (`TSE:878`), before the DDL hook rule (R2).
    pub meta_caps: TableMetadataCaps,
    /// `showExtendedProperties` (`TSE:962`).
    pub show_extended_properties: bool,
    /// A `DdlTabFactory` was installed when the editor opened (R2).
    pub ddl_available: bool,
}

impl EditorContext {
    pub fn new(target: StructureTarget, config: ConnectionConfig, ddl_available: bool) -> Self {
        let caps = structure_capabilities(target.db_type, target.connection_db_type, target.product_version.as_deref());
        let meta_caps = table_metadata_capabilities(target.db_type);
        let show_extended_properties = supports_table_structure_extended_properties(target.db_type);
        Self { target, config, caps, meta_caps, show_extended_properties, ddl_available }
    }

    /// `isCreateMode` (`TSE:1119`).
    pub fn create_mode(&self) -> bool {
        self.target.is_create_mode()
    }

    /// `databaseType` (`TSE:873`).
    pub fn db(&self) -> Option<DatabaseType> {
        self.target.db_type
    }

    /// `supportsTableOwner` (`TSE:1142`).
    pub fn supports_table_owner(&self) -> bool {
        !self.create_mode() && self.db() == Some(DatabaseType::Postgres)
    }
}

/// `indexesLoading`, `foreignKeysLoading`, `constraintsLoading`, `triggersLoading` (`TSE:1885-1890`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SecondaryLoading {
    pub indexes: bool,
    pub foreign_keys: bool,
    pub constraints: bool,
    pub triggers: bool,
}

impl SecondaryLoading {
    /// `secondaryMetadataLoading` (`TSE:1653`).
    pub fn any(&self) -> bool {
        self.indexes || self.foreign_keys || self.constraints || self.triggers
    }
}

/// The SQL preview refs: `pendingStatements`, `warnings`, `sqliteSchemaRevision`,
/// `sqlPreviewPending`, `sqlPreviewLoading` (`TSE:133-145`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PreviewState {
    pub statements: Vec<String>,
    pub warnings: Vec<StructureWarning>,
    pub sqlite_revision: Option<String>,
    pub pending: bool,
    pub loading: bool,
}

/// `selectedColumnId`, `selectedColumnIds`, `columnSelectionAnchorId` (`TSE:1190-1196`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ColumnSelection {
    pub active: Option<String>,
    pub ids: Vec<String>,
    pub anchor: Option<String>,
}

impl ColumnSelection {
    /// `clearColumnSelection`.
    pub fn clear(&mut self) {
        *self = ColumnSelection::default();
    }
}

/// The editor state (`TSE` refs) around the drafts.
#[derive(Clone, Debug)]
pub struct EditorState {
    pub draft: StructureDraftState,
    /// `ddlContent` / `ddlDraft`; the DDL tab (P3.5) owns them while it exists.
    pub ddl: DdlEdit,
    pub active_tab: TableInfoTab,
    /// `loadedMetadataFacets`.
    pub loaded: HashSet<MetadataFacet>,
    pub loading: bool,
    pub saving: bool,
    pub post_save_refreshing: bool,
    pub secondary: SecondaryLoading,
    /// `secondaryMetadataErrors` per facet (`TSE:2208`).
    pub secondary_errors: HashMap<MetadataFacet, String>,
    pub error_message: String,
    /// `partitionStatusKnown` / `isPartitionedParent` (`TSE:2165-2167`).
    pub partition: PartitionProbe,
    /// `concurrentAvailabilityInvalidated`.
    pub availability_invalidated: bool,
    pub preview: PreviewState,
    /// `appliedColumnsSignature` of the last load (`TSE:2163`), for the revalidation.
    pub applied_columns_signature: Option<String>,
    /// `draftHydrated` (`TSE:1198`): the draft is synced to the tab only once true.
    pub draft_hydrated: bool,
    /// `hydratingRestoredDraft` (`TSE:1474`).
    pub hydrating: bool,
    /// `lastAppliedInitialTabRequestId` (`TSE:3984`).
    pub last_applied_initial_request: Option<u64>,
    /// `appliedInitialTargetSearchKey` (`TSE:4004`).
    pub applied_target_key: String,
    pub column_search: String,
    pub index_search: String,
    pub column_selection: ColumnSelection,
    /// `structureScrollPositions` (`TSE:1337`), saved per tab with the draft.
    pub scroll: BTreeMap<TableInfoTab, StructureViewport>,
    /// `mysqlTableEngineLoading` / `mysqlTableEngineLoadError` (the header's engine load, Task 2).
    pub engine_loading: bool,
    pub engine_load_error: bool,
    /// `mysqlTableDefaultCollation` (`TSE:2150`), "" until loaded.
    pub table_collation: String,
    /// `canBuildMysqlAutoIncrement` (`TSE:1144`), set by the header's counter load (Task 2).
    pub can_build_mysql_auto_increment: bool,
}

impl Default for EditorState {
    fn default() -> Self {
        Self::new(false)
    }
}

/// `[...loadedMetadataFacets]` is written in this order, so the same set always writes the same JSON.
const FACET_ORDER: [MetadataFacet; 7] = [
    MetadataFacet::Columns,
    MetadataFacet::Indexes,
    MetadataFacet::ForeignKeys,
    MetadataFacet::Constraints,
    MetadataFacet::Triggers,
    MetadataFacet::Comment,
    MetadataFacet::Owner,
];

/// What [`EditorState::apply_load`] needs besides the load (`loadStructure`'s options).
#[derive(Clone, Debug, Default)]
pub struct ApplyLoadOptions {
    pub preserve_draft: bool,
    pub show_errors: bool,
    /// `characterLengthUnitsAfterSave` (`TSE:2158`).
    pub character_length_units_after_save: Option<HashMap<String, String>>,
    /// The stored local column order (`applyStoredLocalColumnOrder`, `TSE:2690`): the order keys, empty
    /// when the dialect reorders physically or nothing is stored.
    pub local_column_order: Vec<String>,
}

/// `applyStoredLocalColumnOrder` (`TSE:2690-2700`) over `uniqueDataGridColumnOrderKeys` /
/// `orderedColumnIndexes`.
fn apply_local_column_order(columns: Vec<ColumnDraft>, ordered_keys: &[String]) -> Vec<ColumnDraft> {
    if ordered_keys.is_empty() {
        return columns;
    }
    let names: Vec<String> = columns.iter().map(|column| column.name.clone()).collect();
    let keys = column_order_keys(&names, &[]);
    let order = ordered_indexes(&keys, ordered_keys);
    let mut slots: Vec<Option<ColumnDraft>> = columns.into_iter().map(Some).collect();
    order.into_iter().filter_map(|index| slots.get_mut(index).and_then(Option::take)).collect()
}

impl EditorState {
    /// `resetState` (`TSE:1796-1857`).
    pub fn new(create_mode: bool) -> Self {
        Self {
            draft: StructureDraftState { create_mode, ..StructureDraftState::default() },
            ddl: DdlEdit { content: String::new(), draft: None },
            active_tab: TableInfoTab::Columns,
            loaded: HashSet::new(),
            loading: false,
            saving: false,
            post_save_refreshing: false,
            secondary: SecondaryLoading::default(),
            secondary_errors: HashMap::new(),
            error_message: String::new(),
            partition: PartitionProbe { known: true, is_partitioned_parent: false },
            availability_invalidated: false,
            preview: PreviewState::default(),
            applied_columns_signature: None,
            draft_hydrated: false,
            hydrating: false,
            last_applied_initial_request: None,
            applied_target_key: String::new(),
            column_search: String::new(),
            index_search: String::new(),
            column_selection: ColumnSelection::default(),
            scroll: BTreeMap::new(),
            engine_loading: false,
            engine_load_error: false,
            table_collation: String::new(),
            can_build_mysql_auto_increment: false,
        }
    }

    /// The primary half of a load (`TSE:2144-2189`): the column drafts (char-length units restored
    /// after a save, the stored local column order applied), the comment and the partition probe;
    /// facets marked loaded; the selection cleared unless `preserve_draft`. The caller applies only a
    /// current load and then the secondary half ([`Self::apply_secondary`]). Returns whether the
    /// layer-A concurrent normalization (Task 6) must run (`TSE:2172`).
    pub fn apply_load(&mut self, load: StructureLoad, ctx: &EditorContext, opts: ApplyLoadOptions) -> bool {
        let db = ctx.db();
        if let Some(columns) = load.columns.as_deref() {
            let drafts = create_column_drafts(columns, db);
            let drafts = match &opts.character_length_units_after_save {
                Some(units) if supports_character_length_units(db) => {
                    restore_character_length_units_after_save(db, drafts, units)
                }
                _ => drafts,
            };
            self.draft.columns = apply_local_column_order(drafts, &opts.local_column_order);
            self.applied_columns_signature = load.columns_signature.clone();
            if !opts.preserve_draft {
                self.column_selection.clear();
            }
        }
        if let Some(comment) = load.comment {
            self.draft.original_table_comment = comment.clone();
            self.draft.table_comment = comment;
        }
        self.loaded.extend(load.loaded_facets.iter().copied());
        self.partition = load.partition;
        ctx.caps.caps.index_concurrent
    }

    /// `applySecondaryMetadata` (`TSE:2190-2232`) for a current load: a failed facet is logged and, with
    /// `show_errors`, kept per facet; a fulfilled one replaces its drafts and counts as loaded.
    pub fn apply_secondary(&mut self, metadata: SecondaryMetadata, show_errors: bool) {
        let SecondaryMetadata { indexes, foreign_keys, constraints, triggers, .. } = metadata;
        let mut failed = |facet: MetadataFacet, error: String| {
            eprintln!("DBX_GPUI structure-editor {}-metadata-failed", facet.as_str());
            if show_errors {
                self.secondary_errors.insert(facet, error);
            }
        };
        let indexes = indexes.and_then(|result| result.map_err(|error| failed(MetadataFacet::Indexes, error)).ok());
        let foreign_keys =
            foreign_keys.and_then(|result| result.map_err(|error| failed(MetadataFacet::ForeignKeys, error)).ok());
        let constraints =
            constraints.and_then(|result| result.map_err(|error| failed(MetadataFacet::Constraints, error)).ok());
        let triggers = triggers.and_then(|result| result.map_err(|error| failed(MetadataFacet::Triggers, error)).ok());
        if let Some(indexes) = indexes {
            self.draft.indexes = create_index_drafts(&indexes);
            self.loaded.insert(MetadataFacet::Indexes);
        }
        if let Some(foreign_keys) = foreign_keys {
            self.draft.foreign_keys = create_foreign_key_drafts(&foreign_keys);
            self.loaded.insert(MetadataFacet::ForeignKeys);
        }
        if let Some(constraints) = constraints {
            self.draft.constraints = constraints;
            self.draft.constraints_loaded = true;
            self.loaded.insert(MetadataFacet::Constraints);
        }
        if let Some(triggers) = triggers {
            self.draft.triggers = create_trigger_drafts(&triggers);
            self.draft.triggers_loaded = true;
            self.loaded.insert(MetadataFacet::Triggers);
        }
    }

    /// The revalidation's fresh columns (`TSE:2303-2305`): new drafts in the stored local order.
    pub fn replace_columns(&mut self, columns: &[ColumnInfo], ctx: &EditorContext, local_column_order: &[String]) {
        self.draft.columns = apply_local_column_order(create_column_drafts(columns, ctx.db()), local_column_order);
    }

    /// `setSecondaryMetadataLoading` (`TSE:1885-1890`): only the facets the capabilities load.
    pub fn set_secondary_loading(&mut self, scope: &RefreshScope, caps: &TableMetadataCaps, value: bool) {
        if scope.indexes && caps.indexes {
            self.secondary.indexes = value;
        }
        if scope.foreign_keys && caps.foreign_keys {
            self.secondary.foreign_keys = value;
        }
        if scope.constraints && caps.constraints {
            self.secondary.constraints = value;
        }
        if scope.triggers && caps.triggers {
            self.secondary.triggers = value;
        }
    }

    /// `TSE:4141-4148` / `:1862-1869`: triggers and constraints are dropped unless their tab is active.
    pub fn reset_for_reload(&mut self) {
        if self.active_tab != TableInfoTab::Triggers {
            self.draft.triggers.clear();
            self.draft.triggers_loaded = false;
        }
        if self.active_tab != TableInfoTab::Constraints {
            self.draft.constraints.clear();
            self.draft.constraints_loaded = false;
        }
    }

    pub fn change_context(&self, ctx: &EditorContext) -> ChangeContext {
        ChangeContext {
            db: ctx.target.db_type,
            connection_db: ctx.target.connection_db_type,
            show_extended_properties: ctx.show_extended_properties,
        }
    }

    pub fn pending_context(&self, ctx: &EditorContext) -> PendingContext {
        PendingContext {
            change: self.change_context(ctx),
            can_build_mysql_auto_increment: self.can_build_mysql_auto_increment,
            supports_table_owner: ctx.supports_table_owner(),
        }
    }

    /// `hasPendingStructureChanges` (`TSE:1514`).
    pub fn has_pending_changes(&self, ctx: &EditorContext) -> bool {
        self.draft.has_pending_changes(&self.pending_context(ctx))
    }

    /// `hasSqliteTypeChange` (`TSE:1120-1121`).
    pub fn sqlite_type_change(&self, ctx: &EditorContext) -> bool {
        !ctx.create_mode()
            && ctx.caps.caps.alter_strategy == AlterStrategy::SqliteRebuild
            && has_existing_column_type_change(&self.draft.columns)
    }

    /// The concurrent-availability inputs (`TSE:394`, `:3452`).
    pub fn concurrent_inputs(&self) -> ConcurrentInputs {
        ConcurrentInputs {
            partition_status_known: self.partition.known,
            is_partitioned_parent: self.partition.is_partitioned_parent,
            indexes_loading: self.secondary.indexes,
            availability_invalidated: self.availability_invalidated,
        }
    }

    /// What `canApply` reads (`TSE:1774-1789`).
    pub fn can_apply_input(&self, ctx: &EditorContext, preview_pending: bool) -> CanApplyInput {
        CanApplyInput {
            loading: self.loading,
            saving: self.saving,
            post_save_refreshing: self.post_save_refreshing,
            secondary_loading: self.secondary.any(),
            engine_loading: self.engine_loading,
            preview_loading: self.preview.loading,
            preview_pending,
            statements: self.preview.statements.len(),
            warnings: self.preview.warnings.len(),
            availability_invalidated: self.availability_invalidated,
            sqlite_type_change: self.sqlite_type_change(ctx),
            sqlite_revision: self.preview.sqlite_revision.as_deref().is_some_and(|revision| !revision.is_empty()),
            connection_id: !ctx.target.connection_id.is_empty(),
            create_mode: ctx.create_mode(),
            new_table_name: !js_trim(&self.draft.new_table_name).is_empty(),
            table_name: !ctx.target.table_name.is_empty(),
        }
    }

    /// `TSE:3744-3758` after a successful apply: the preview is cleared, the DDL reset and, in edit
    /// mode, the loaded facets forgotten.
    pub fn after_saved(&mut self, create_mode: bool) {
        self.preview = PreviewState::default();
        self.ddl = DdlEdit { content: String::new(), draft: None };
        if !create_mode {
            self.loaded.clear();
        }
    }

    /// `TSE:2165-2171` after the normalization: a known, non-partitioned probe on a dialect with
    /// concurrent builds lifts an invalidated availability. True when the preview must refresh.
    pub fn finish_partition_probe(&mut self, ctx: &EditorContext) -> bool {
        let caps = &ctx.caps.caps;
        if self.partition.known
            && !self.partition.is_partitioned_parent
            && caps.index_concurrent
            && caps.create_index
            && self.availability_invalidated
        {
            self.availability_invalidated = false;
            return true;
        }
        false
    }

    /// `[...loadedMetadataFacets]` in a fixed order.
    pub fn loaded_facets_ordered(&self) -> Vec<MetadataFacet> {
        FACET_ORDER.iter().copied().filter(|facet| self.loaded.contains(facet)).collect()
    }

    /// `createCurrentDraft` (`TSE:1375-1404`).
    pub fn current_draft(&self, ctx: &EditorContext) -> StructureEditorDraft {
        let ddl = persist::DdlEdit { content: self.ddl.content.clone(), draft: self.ddl.draft.clone() };
        create_current_draft(
            &self.draft,
            self.has_pending_changes(ctx),
            &ddl,
            self.active_tab,
            &self.loaded_facets_ordered(),
            &self.scroll,
            self.last_applied_initial_request,
            true,
        )
    }

    /// `restoreDraft` (`TSE:1414-1472`) from P3.3's [`persist::restore_draft`]; the DDL baseline is kept
    /// unless the draft carried one. Returns whether the columns need the metadata hydration.
    pub fn restore(&mut self, restored: RestoredDraft) -> bool {
        self.last_applied_initial_request = restored.applied_initial_tab_request_id;
        self.active_tab = restored.active_tab;
        if !restored.ddl.content.is_empty() {
            self.ddl.content = restored.ddl.content;
        }
        self.ddl.draft = restored.ddl.draft;
        self.draft = restored.state;
        self.loaded = restored.loaded_facets;
        self.scroll = restored.scroll;
        self.draft_hydrated = !restored.needs_column_hydration;
        restored.needs_column_hydration
    }
}

// ---------------------------------------------------------------------------------------------
// Later sections (Task 5: preview, Task 6: concurrent) are appended below, one `impl` block each.
// ---------------------------------------------------------------------------------------------

// ---- Task 5: the SQL preview, Copy Fields and the preset fields ----

impl EditorState {
    /// `sqlPreviewPending || sqlPreviewLoading`: the preview is not settled.
    pub fn preview_busy(&self) -> bool {
        self.preview.pending || self.preview.loading
    }

    /// The tail of `applyCopiedColumns` and `applyColumnTemplate` (`TSE:2559-2568`, `:2607-2621`):
    /// `columns` go in after the selected row (`resolveInsertColumnIndex`), and the last one becomes
    /// the single selection. False when there was nothing to insert.
    pub fn insert_columns_after_selected(&mut self, columns: Vec<ColumnDraft>) -> bool {
        let Some(last) = columns.last().map(|column| column.id.clone()) else { return false };
        let at = crate::structure::draft::resolve_insert_column_index(
            &self.draft.columns,
            self.column_selection.active.as_deref(),
        );
        self.draft.columns.splice(at..at, columns);
        self.column_selection =
            ColumnSelection { active: Some(last.clone()), ids: vec![last.clone()], anchor: Some(last) };
        true
    }
}

// ---- Task 6: the PostgreSQL concurrent index flow ----
//
// `concurrent_inputs` (`TSE:394`, `:3452`) and the probe recovery (`TSE:2185-2188`,
// `finish_partition_probe`) are Task 1's, above.

impl EditorState {
    /// Layer A, `normalizeConcurrentIndexDraftsForCurrentAvailability` (`TSE:3478-3492`): a no-op on
    /// dialects without concurrent builds. Flagged drafts that are no longer available are cleared,
    /// except on an unknown partition status, which keeps the flag for a later probe. When any draft
    /// was invalidated the availability is marked invalidated, the preview empties and the warning
    /// becomes the blocks-save key; the caller sets the translated `error_message`
    /// (`TSE:3491`). True when something was invalidated.
    pub fn normalize_concurrent(&mut self, ctx: &EditorContext) -> bool {
        let caps = &ctx.caps.caps;
        if !caps.index_concurrent {
            return false;
        }
        let inputs = self.concurrent_inputs();
        let indexes = std::mem::take(&mut self.draft.indexes);
        let (normalized, invalidated) =
            crate::structure::concurrent::normalize_unsupported_concurrent_indexes(indexes, caps, &inputs);
        self.draft.indexes = normalized;
        if invalidated.is_empty() {
            return false;
        }
        self.availability_invalidated = true;
        self.preview.statements.clear();
        self.preview.warnings = vec![StructureWarning::Key(crate::structure::preview::CONCURRENT_UNAVAILABLE_KEY)];
        self.preview.loading = false;
        self.preview.pending = false;
        true
    }

    /// `indexesLoading` (`TSE:1886`).
    pub fn indexes_loading(&self) -> bool {
        self.secondary.indexes
    }
}

#[cfg(test)]
mod tests {
    use dbx_core::schema::TablePartitionStatus;
    use dbx_core::types::{ColumnInfo, QueryResult, TableInfo, TriggerInfo};
    use futures::future::LocalBoxFuture;
    use serde_json::json;

    use super::*;
    use crate::structure::draft::{ConstraintInfo, ForeignKeyInfo, IndexInfo};
    use crate::structure::metadata::{load_structure, FacetCache, Sequencer, StructureMetadataBackend};

    fn config(db: &str) -> ConnectionConfig {
        serde_json::from_value(json!({
            "id": "c1", "name": "One", "db_type": db, "host": "localhost", "port": 0,
            "username": "", "password": "",
        }))
        .expect("config")
    }

    fn ctx(db: &str, table: &str) -> EditorContext {
        let config = config(db);
        let target = StructureTarget::from_config(&config, "app", None, None, table);
        EditorContext::new(target, config, false)
    }

    fn column(name: &str, data_type: &str) -> ColumnInfo {
        serde_json::from_value(json!({
            "name": name, "data_type": data_type, "is_nullable": true, "column_default": null,
            "is_primary_key": false, "extra": null, "comment": null, "numeric_precision": null,
            "numeric_scale": null, "character_maximum_length": null,
        }))
        .expect("column")
    }

    /// Answers every call at once: the given columns, comment "people", empty secondary facets.
    struct Fake(Vec<ColumnInfo>);

    fn ok<T: 'static>(value: T) -> LocalBoxFuture<'static, Result<T, String>> {
        Box::pin(async move { Ok(value) })
    }

    impl StructureMetadataBackend for Fake {
        fn ensure_connected(&self, _: &str) -> LocalBoxFuture<'static, Result<(), String>> {
            ok(())
        }
        fn columns(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<ColumnInfo>, String>> {
            ok(self.0.clone())
        }
        fn indexes(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<IndexInfo>, String>> {
            ok(Vec::new())
        }
        fn foreign_keys(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<ForeignKeyInfo>, String>> {
            ok(Vec::new())
        }
        fn constraints(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<ConstraintInfo>, String>> {
            ok(Vec::new())
        }
        fn triggers(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<TriggerInfo>, String>> {
            ok(Vec::new())
        }
        fn table_comment(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Option<String>, String>> {
            ok(Some("people".to_string()))
        }
        fn list_tables(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<TableInfo>, String>> {
            ok(Vec::new())
        }
        fn table_owner(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Option<String>, String>> {
            ok(None)
        }
        fn partition_status(
            &self,
            _: &StructureTarget,
        ) -> LocalBoxFuture<'static, Result<TablePartitionStatus, String>> {
            Box::pin(async { Err("no probe".to_string()) })
        }
        fn mysql_auto_increment(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Option<String>, String>> {
            ok(None)
        }
        fn data_types(&self, _: &str, _: &str) -> LocalBoxFuture<'static, Result<Vec<String>, String>> {
            ok(Vec::new())
        }
        fn query(
            &self,
            _: &str,
            _: &str,
            _: String,
            _: Option<usize>,
        ) -> LocalBoxFuture<'static, Result<QueryResult, String>> {
            Box::pin(async { Err("no query".to_string()) })
        }
    }

    /// A columns + comment load of `columns` for `ctx`.
    fn load(ctx: &EditorContext, columns: Vec<ColumnInfo>) -> StructureLoad {
        let scope = RefreshScope { columns: true, table_comment: true, ..RefreshScope::default() };
        let (cache, seq) = (FacetCache::default(), Sequencer::default());
        futures::executor::block_on(load_structure(
            &Fake(columns),
            &cache,
            &seq,
            &ctx.target,
            &ctx.caps,
            &ctx.meta_caps,
            scope,
            false,
        ))
        .expect("load")
    }

    fn names(state: &EditorState) -> Vec<&str> {
        state.draft.columns.iter().map(|column| column.name.as_str()).collect()
    }

    #[test]
    fn apply_load_builds_drafts_and_marks_facets() {
        let ctx = ctx("mysql", "users");
        let mut state = EditorState::new(false);
        let normalize = state.apply_load(
            load(&ctx, vec![column("id", "int"), column("name", "varchar(20)")]),
            &ctx,
            ApplyLoadOptions::default(),
        );
        assert!(!normalize, "mysql has no concurrent index builds");
        assert_eq!(names(&state), ["id", "name"]);
        assert!(state.draft.columns.iter().all(|column| column.original.is_some()));
        assert!(state.loaded.contains(&MetadataFacet::Columns));
        assert!(state.loaded.contains(&MetadataFacet::Comment));
        assert_eq!(state.draft.table_comment, "people");
        assert_eq!(state.draft.original_table_comment, "people");
        assert!(state.applied_columns_signature.is_some());
        assert!(!state.has_pending_changes(&ctx), "a fresh load is clean");
        assert_eq!(state.loaded_facets_ordered(), [MetadataFacet::Columns, MetadataFacet::Comment]);
    }

    #[test]
    fn apply_load_restores_character_units_after_save() {
        let ctx = ctx("oracle", "users");
        let saved = HashMap::from([("name".to_string(), "VARCHAR2(64 CHAR)".to_string())]);
        let mut state = EditorState::new(false);
        state.apply_load(
            load(&ctx, vec![column("NAME", "VARCHAR2(64)")]),
            &ctx,
            ApplyLoadOptions { character_length_units_after_save: Some(saved.clone()), ..ApplyLoadOptions::default() },
        );
        assert_eq!(state.draft.columns[0].data_type, "VARCHAR2(64 CHAR)");
        let mut plain = EditorState::new(false);
        plain.apply_load(load(&ctx, vec![column("NAME", "VARCHAR2(64)")]), &ctx, ApplyLoadOptions::default());
        assert_eq!(plain.draft.columns[0].data_type, "VARCHAR2(64)", "nothing to restore without a save");
        let mysql = super::tests::ctx("mysql", "users");
        let mut other = EditorState::new(false);
        other.apply_load(
            load(&mysql, vec![column("name", "varchar(64)")]),
            &mysql,
            ApplyLoadOptions { character_length_units_after_save: Some(saved), ..ApplyLoadOptions::default() },
        );
        assert_eq!(other.draft.columns[0].data_type, "varchar(64)", "only oracle and dameng keep units");
    }

    #[test]
    fn apply_load_applies_local_column_order() {
        let ctx = ctx("postgres", "users");
        let mut state = EditorState::new(false);
        let order = vec!["email\u{0}0".to_string(), "id\u{0}0".to_string(), "gone\u{0}0".to_string()];
        state.apply_load(
            load(&ctx, vec![column("id", "int"), column("name", "text"), column("email", "text")]),
            &ctx,
            ApplyLoadOptions { local_column_order: order, ..ApplyLoadOptions::default() },
        );
        assert_eq!(names(&state), ["email", "id", "name"], "stored keys first, the rest in metadata order");
        assert_eq!(state.draft.columns[0].original_position, Some(2), "the metadata position is kept");
    }

    #[test]
    fn apply_load_keeps_selection_when_preserving() {
        let ctx = ctx("mysql", "users");
        let selected = ColumnSelection { active: Some("c".into()), ids: vec!["c".into()], anchor: Some("c".into()) };
        let mut state = EditorState::new(false);
        state.column_selection = selected.clone();
        state.apply_load(
            load(&ctx, vec![column("id", "int")]),
            &ctx,
            ApplyLoadOptions { preserve_draft: true, ..ApplyLoadOptions::default() },
        );
        assert_eq!(state.column_selection, selected);
        state.apply_load(load(&ctx, vec![column("id", "int")]), &ctx, ApplyLoadOptions::default());
        assert_eq!(state.column_selection, ColumnSelection::default());
    }

    /// `TSE:2189-2200`.
    #[test]
    fn secondary_errors_only_with_show_errors() {
        let failed = || SecondaryMetadata {
            request_id: 1,
            indexes: Some(Err("index boom".into())),
            foreign_keys: Some(Ok(Vec::new())),
            constraints: None,
            triggers: Some(Ok(Vec::new())),
            loaded_facets: vec![MetadataFacet::ForeignKeys, MetadataFacet::Triggers],
        };
        let mut quiet = EditorState::new(false);
        quiet.apply_secondary(failed(), false);
        assert!(quiet.secondary_errors.is_empty());
        assert!(quiet.loaded.contains(&MetadataFacet::ForeignKeys));
        assert!(quiet.loaded.contains(&MetadataFacet::Triggers));
        assert!(quiet.draft.triggers_loaded);
        assert!(!quiet.loaded.contains(&MetadataFacet::Indexes));
        assert!(!quiet.loaded.contains(&MetadataFacet::Constraints), "out of scope stays unloaded");
        let mut shown = EditorState::new(false);
        shown.apply_secondary(failed(), true);
        assert_eq!(shown.secondary_errors.get(&MetadataFacet::Indexes).map(String::as_str), Some("index boom"));
        assert_eq!(shown.secondary_errors.len(), 1);
    }

    /// `TSE:4141-4148`.
    #[test]
    fn reset_for_reload_keeps_active_triggers_and_constraints() {
        let loaded = |tab: TableInfoTab| {
            let mut state = EditorState::new(false);
            state.active_tab = tab;
            state.apply_secondary(
                SecondaryMetadata {
                    constraints: Some(Ok(vec![serde_json::from_value(
                        json!({ "name": "ck", "constraint_type": "CHECK", "definition": "a > 0" }),
                    )
                    .expect("constraint")])),
                    triggers: Some(Ok(vec![serde_json::from_value(
                        json!({ "name": "tr", "event": "INSERT", "timing": "BEFORE" }),
                    )
                    .expect("trigger")])),
                    ..SecondaryMetadata::default()
                },
                true,
            );
            state.reset_for_reload();
            state
        };
        let columns = loaded(TableInfoTab::Columns);
        assert!(columns.draft.triggers.is_empty() && !columns.draft.triggers_loaded);
        assert!(columns.draft.constraints.is_empty() && !columns.draft.constraints_loaded);
        let triggers = loaded(TableInfoTab::Triggers);
        assert_eq!(triggers.draft.triggers.len(), 1);
        assert!(triggers.draft.triggers_loaded);
        assert!(triggers.draft.constraints.is_empty());
        let constraints = loaded(TableInfoTab::Constraints);
        assert_eq!(constraints.draft.constraints.len(), 1);
        assert!(constraints.draft.triggers.is_empty());
    }

    #[test]
    fn after_saved_clears_preview_ddl_and_edit_mode_facets() {
        let mut state = EditorState::new(false);
        state.preview.statements = vec!["ALTER TABLE t ADD c int".into()];
        state.preview.pending = true;
        state.ddl = DdlEdit { content: "CREATE TABLE t ()".into(), draft: Some("x".into()) };
        state.loaded.insert(MetadataFacet::Columns);
        state.after_saved(false);
        assert_eq!(state.preview, PreviewState::default());
        assert_eq!(state.ddl, DdlEdit { content: String::new(), draft: None });
        assert!(state.loaded.is_empty());
        let mut create = EditorState::new(true);
        create.loaded.insert(MetadataFacet::Columns);
        create.after_saved(true);
        assert!(create.loaded.contains(&MetadataFacet::Columns), "create mode keeps them");
    }

    #[test]
    fn current_draft_round_trips_through_restore() {
        let ctx = ctx("mysql", "users");
        let mut state = EditorState::new(false);
        state.apply_load(load(&ctx, vec![column("id", "int")]), &ctx, ApplyLoadOptions::default());
        state.active_tab = TableInfoTab::Indexes;
        state.last_applied_initial_request = Some(3);
        let draft = state.current_draft(&ctx);
        assert_eq!(draft.dirty, Some(false));
        let mut restored = EditorState::new(false);
        let needs = restored.restore(persist::restore_draft(&draft, false));
        assert!(!needs);
        assert!(restored.draft_hydrated);
        assert_eq!(restored.active_tab, TableInfoTab::Indexes);
        assert_eq!(restored.last_applied_initial_request, Some(3));
        assert_eq!(
            persist::write_structure_draft(&restored.current_draft(&ctx)),
            persist::write_structure_draft(&draft)
        );
    }
}
