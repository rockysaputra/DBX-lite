//! `TableStructureEditorDraft` read, write and restore (`types/database.ts:1090-1123`,
//! `TableStructureEditor.vue:1375-1472`). P3.3 Task 7.
//!
//! The draft lives in `tab.extra["structureDraft"]`; the tab store persists the whole tab record, so
//! this module only converts between the raw JSON and the typed draft (R3). Drafts written by the
//! Tauri app read back and write out without loss (R4): optional fields skip `None`, and keys this
//! build does not know are kept in `rest` at the draft level and, through `draft.rs`, in every
//! column, index, foreign key and trigger.

use std::collections::{BTreeMap, HashSet};

use serde::{Deserialize, Serialize, Serializer};
use serde_json::{Map, Value};

use super::capabilities::TableInfoTab;
use super::draft::{
    null_as_default, ColumnDraft, ConstraintInfo, ForeignKeyDraft, IndexDraft, StructureDraftState, TriggerDraft,
};
use super::metadata::{visible_refresh_scope, MetadataFacet};

/// Key of the draft inside `tab.extra`.
pub const STRUCTURE_DRAFT_KEY: &str = "structureDraft";

/// Vue `TableStructureEditorViewport` (`DBT:1119`). Vue rounds both to whole pixels
/// (`TSE:1360`), so a whole number is written as an integer: `120`, not `120.0`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StructureViewport {
    #[serde(serialize_with = "whole_as_integer")]
    pub scroll_top: f64,
    #[serde(serialize_with = "whole_as_integer")]
    pub scroll_left: f64,
}

fn whole_as_integer<S: Serializer>(value: &f64, serializer: S) -> Result<S::Ok, S::Error> {
    if value.is_finite() && value.fract() == 0.0 && value.abs() < 9_007_199_254_740_992.0 {
        serializer.serialize_i64(*value as i64)
    } else {
        serializer.serialize_f64(*value)
    }
}

/// A tab or facet string this build knows, or the raw JSON value of one it does not. A newer build
/// may write a tab or facet this one lacks: the read must not fail, and the value is written back
/// unchanged (R4, fix item (c)).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum KnownOrRaw<T> {
    Known(T),
    Raw(Value),
}

impl<T: Copy> KnownOrRaw<T> {
    pub fn known(&self) -> Option<T> {
        match self {
            KnownOrRaw::Known(value) => Some(*value),
            KnownOrRaw::Raw(_) => None,
        }
    }
}

impl<T> From<T> for KnownOrRaw<T> {
    fn from(value: T) -> Self {
        KnownOrRaw::Known(value)
    }
}

fn default_tab() -> KnownOrRaw<TableInfoTab> {
    KnownOrRaw::Known(TableInfoTab::Columns)
}

/// Vue `TableStructureEditorDraft` (`DBT:1092`, R3, R4): optional fields skip `None`, unknown keys
/// are kept in `rest`. Fields Vue types as required still read as empty when a legacy draft lacks
/// them or holds `null`, because `restoreDraft` applies `|| ""` / `|| []` (`TSE:1417-1446`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StructureEditorDraft {
    /// Missing in drafts written before the flag existed: such a draft is dirty (`QS:3195`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dirty: Option<bool>,
    /// Read through [`StructureEditorDraft::active_tab`]; an unknown tab string is kept raw.
    #[serde(default = "default_tab")]
    pub active_tab: KnownOrRaw<TableInfoTab>,
    /// DDL as loaded from the database, the baseline `ddl_draft` is compared against.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ddl_content: Option<String>,
    /// Edited DDL script; `None` (Vue `null`/`undefined`) when the DDL tab was left untouched.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ddl_draft: Option<String>,
    #[serde(default, deserialize_with = "null_as_default")]
    pub new_table_name: String,
    #[serde(default, deserialize_with = "null_as_default")]
    pub table_comment: String,
    #[serde(default, deserialize_with = "null_as_default")]
    pub original_table_comment: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mysql_auto_increment_value: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original_mysql_auto_increment_value: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mysql_table_engine: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original_mysql_table_engine: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub table_owner: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original_table_owner: Option<String>,
    #[serde(default, deserialize_with = "null_as_default")]
    pub columns: Vec<ColumnDraft>,
    #[serde(default, deserialize_with = "null_as_default")]
    pub indexes: Vec<IndexDraft>,
    #[serde(default, deserialize_with = "null_as_default")]
    pub foreign_keys: Vec<ForeignKeyDraft>,
    /// Kept as raw JSON so constraint keys this build does not know survive.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub constraints: Option<Vec<Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub constraints_loaded: Option<bool>,
    #[serde(default, deserialize_with = "null_as_default")]
    pub triggers: Vec<TriggerDraft>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub triggers_loaded: Option<bool>,
    /// Facet strings this build does not know are kept raw, in their written order.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loaded_metadata_facets: Option<Vec<KnownOrRaw<MetadataFacet>>>,
    /// Vue `Partial<Record<TableInfoTab, Viewport>>`, kept as raw JSON so an entry for a tab this
    /// build does not know survives; [`StructureEditorDraft::scroll_positions`] reads the known ones.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scroll_positions: Option<Map<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub applied_initial_tab_request_id: Option<u64>,
    #[serde(default, deserialize_with = "null_as_default")]
    pub initialized: bool,
    #[serde(flatten)]
    pub rest: Map<String, Value>,
}

impl StructureEditorDraft {
    /// Vue `draft.activeTab || "columns"` (`TSE:1418`); an unknown tab falls back to Columns.
    pub fn active_tab(&self) -> TableInfoTab {
        self.active_tab.known().unwrap_or(TableInfoTab::Columns)
    }

    /// The known facets of `loadedMetadataFacets`, or `None` when the draft has no list.
    pub fn loaded_facets(&self) -> Option<Vec<MetadataFacet>> {
        self.loaded_metadata_facets.as_ref().map(|list| list.iter().filter_map(KnownOrRaw::known).collect())
    }

    /// The scroll positions of the tabs this build knows; an unreadable entry is skipped.
    pub fn scroll_positions(&self) -> BTreeMap<TableInfoTab, StructureViewport> {
        self.scroll_positions
            .iter()
            .flatten()
            .filter_map(|(tab, viewport)| {
                let tab = serde_json::from_value(Value::String(tab.clone())).ok()?;
                let viewport = serde_json::from_value(viewport.clone()).ok()?;
                Some((tab, viewport))
            })
            .collect()
    }
}

/// `scrollPositions` as written by `createCurrentDraft`.
fn scroll_positions_json(scroll: &BTreeMap<TableInfoTab, StructureViewport>) -> Map<String, Value> {
    scroll
        .iter()
        .filter_map(|(tab, viewport)| {
            let Value::String(key) = serde_json::to_value(tab).ok()? else {
                return None;
            };
            Some((key, serde_json::to_value(viewport).ok()?))
        })
        .collect()
}

/// A saved constraint row as the core `ConstraintInfo`. Null reads as missing (R4) and a missing
/// required string reads as empty, so a row from an older or hand-edited draft is not dropped.
fn constraint_from_draft(value: &Value) -> Option<ConstraintInfo> {
    let Value::Object(map) = value else {
        return None;
    };
    let mut map: Map<String, Value> =
        map.iter().filter(|(_, v)| !v.is_null()).map(|(k, v)| (k.clone(), v.clone())).collect();
    for key in ["name", "constraint_type", "definition"] {
        map.entry(key.to_string()).or_insert_with(|| Value::String(String::new()));
    }
    serde_json::from_value(Value::Object(map)).ok()
}

/// The DDL tab's edit state: `ddlContent` and `ddlDraft` (`TSE:176`, `:188`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DdlEdit {
    pub content: String,
    pub draft: Option<String>,
}

impl DdlEdit {
    /// `ddlDirty` (`TSE:196`): an edited script that differs from the baseline after trimming.
    pub fn is_dirty(&self) -> bool {
        self.draft.as_deref().is_some_and(|draft| js_trim(draft) != js_trim(&self.content))
    }
}

fn js_trim(value: &str) -> &str {
    super::draft::js_trim(value)
}

/// `tab.extra["structureDraft"]`: missing or null gives `Ok(None)`.
///
/// Parsed from the JSON text, not `from_value`: with `arbitrary_precision`, a `Value` hands an
/// integer past u64 to `visit_u128`, which the `#[serde(flatten)]` buffer rejects, while the text
/// parser hands every number over as a `Number` map that `rest` keeps verbatim.
pub fn read_structure_draft(value: Option<&Value>) -> Result<Option<StructureEditorDraft>, String> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(value) => serde_json::from_str(&value.to_string())
            .map(Some)
            .map_err(|error| format!("structure draft is not readable: {error}")),
    }
}

/// The JSON stored in `tab.extra["structureDraft"]`.
pub fn write_structure_draft(draft: &StructureEditorDraft) -> Value {
    serde_json::to_value(draft).unwrap_or(Value::Null)
}

/// `createCurrentDraft` (`TSE:1375`): dirty = pending changes or an edited DDL; `ddlContent` is
/// carried only alongside a `ddlDraft` (`TSE:1382`).
#[allow(clippy::too_many_arguments)]
pub fn create_current_draft(
    state: &StructureDraftState,
    pending: bool,
    ddl: &DdlEdit,
    active_tab: TableInfoTab,
    loaded: &[MetadataFacet],
    scroll: &BTreeMap<TableInfoTab, StructureViewport>,
    applied_initial_tab_request_id: Option<u64>,
    initialized: bool,
) -> StructureEditorDraft {
    StructureEditorDraft {
        dirty: Some(pending || ddl.is_dirty()),
        active_tab: KnownOrRaw::Known(active_tab),
        ddl_content: ddl.draft.as_ref().map(|_| ddl.content.clone()),
        ddl_draft: ddl.draft.clone(),
        new_table_name: state.new_table_name.clone(),
        table_comment: state.table_comment.clone(),
        original_table_comment: state.original_table_comment.clone(),
        mysql_auto_increment_value: state.mysql_auto_increment_value.clone(),
        original_mysql_auto_increment_value: state.original_mysql_auto_increment_value.clone(),
        mysql_table_engine: Some(state.mysql_table_engine.clone()),
        original_mysql_table_engine: Some(state.original_mysql_table_engine.clone()),
        table_owner: Some(state.table_owner.clone()),
        original_table_owner: Some(state.original_table_owner.clone()),
        columns: state.columns.clone(),
        indexes: state.indexes.clone(),
        foreign_keys: state.foreign_keys.clone(),
        constraints: Some(state.constraints.iter().filter_map(|c| serde_json::to_value(c).ok()).collect()),
        constraints_loaded: Some(state.constraints_loaded),
        triggers: state.triggers.clone(),
        triggers_loaded: Some(state.triggers_loaded),
        loaded_metadata_facets: Some(loaded.iter().copied().map(KnownOrRaw::Known).collect()),
        scroll_positions: Some(scroll_positions_json(scroll)),
        applied_initial_tab_request_id,
        initialized,
        rest: Map::new(),
    }
}

/// What `restoreDraft` puts back into the editor (`TSE:1414-1472`).
#[derive(Clone, Debug)]
pub struct RestoredDraft {
    pub state: StructureDraftState,
    /// `content` is only set when the draft carried a non-empty `ddlContent` (`TSE:1421`); an empty
    /// one means the caller keeps its own baseline and refetches.
    pub ddl: DdlEdit,
    pub active_tab: TableInfoTab,
    pub loaded_facets: HashSet<MetadataFacet>,
    pub scroll: BTreeMap<TableInfoTab, StructureViewport>,
    pub applied_initial_tab_request_id: Option<u64>,
    /// `needsColumnDraftMetadataHydration()` on the restored columns (`TSE:1470`).
    pub needs_column_hydration: bool,
}

/// `restoreDraft` (`TSE:1414-1472`). Existing indexes lose `concurrently` (`TSE:1436-1439`);
/// `constraintsLoaded` defaults to false and `triggersLoaded` to true (`TSE:1447`, `:1451`). The
/// caller then runs the concurrent-availability normalization (`TSE:1444`).
pub fn restore_draft(draft: &StructureEditorDraft, create_mode: bool) -> RestoredDraft {
    let indexes = draft
        .indexes
        .iter()
        .cloned()
        .map(|mut index| {
            if index.original.is_some() {
                index.concurrently = Some(false);
            }
            index
        })
        .collect::<Vec<_>>();
    let constraints: Vec<ConstraintInfo> =
        draft.constraints.iter().flatten().filter_map(constraint_from_draft).collect();
    let constraints_loaded = draft.constraints_loaded.unwrap_or(false);
    let triggers_loaded = draft.triggers_loaded.unwrap_or(true);
    let active_tab = draft.active_tab();

    let loaded_facets: HashSet<MetadataFacet> = match draft.loaded_facets() {
        Some(list) => list.into_iter().collect(),
        None => {
            let scope = visible_refresh_scope(active_tab);
            let mut set = HashSet::new();
            if scope.columns {
                set.insert(MetadataFacet::Columns);
            }
            if scope.indexes || !draft.indexes.is_empty() {
                set.insert(MetadataFacet::Indexes);
            }
            if scope.foreign_keys || !draft.foreign_keys.is_empty() {
                set.insert(MetadataFacet::ForeignKeys);
            }
            if scope.constraints || constraints_loaded {
                set.insert(MetadataFacet::Constraints);
            }
            if scope.triggers || triggers_loaded {
                set.insert(MetadataFacet::Triggers);
            }
            if scope.table_comment {
                set.insert(MetadataFacet::Comment);
            }
            set
        }
    };

    let state = StructureDraftState {
        create_mode,
        new_table_name: draft.new_table_name.clone(),
        table_comment: draft.table_comment.clone(),
        original_table_comment: draft.original_table_comment.clone(),
        mysql_table_engine: draft.mysql_table_engine.clone().unwrap_or_default(),
        original_mysql_table_engine: draft.original_mysql_table_engine.clone().unwrap_or_default(),
        mysql_auto_increment_value: draft.mysql_auto_increment_value.clone(),
        original_mysql_auto_increment_value: draft.original_mysql_auto_increment_value.clone(),
        table_owner: draft.table_owner.clone().unwrap_or_default(),
        original_table_owner: draft.original_table_owner.clone().unwrap_or_default(),
        columns: draft.columns.clone(),
        indexes,
        foreign_keys: draft.foreign_keys.clone(),
        constraints,
        constraints_loaded,
        triggers: draft.triggers.clone(),
        triggers_loaded,
    };
    let needs_column_hydration = needs_column_draft_metadata_hydration(&state.columns, create_mode);
    RestoredDraft {
        state,
        ddl: DdlEdit {
            content: draft.ddl_content.clone().filter(|content| !content.is_empty()).unwrap_or_default(),
            draft: draft.ddl_draft.clone(),
        },
        active_tab,
        loaded_facets,
        scroll: draft.scroll_positions(),
        applied_initial_tab_request_id: draft.applied_initial_tab_request_id,
        needs_column_hydration,
    }
}

/// `needsColumnDraftMetadataHydration` (`TSE:1470`): a restored column that has a name and no
/// `original` and is not a `new:` column came from an older draft that lacked the metadata.
pub fn needs_column_draft_metadata_hydration(columns: &[ColumnDraft], create_mode: bool) -> bool {
    !create_mode
        && columns.iter().any(|column| {
            column.original.is_none() && !column.id.starts_with("new:") && !js_trim(&column.name).is_empty()
        })
}
