//! The saved transfer-task library, pure: `stores/transferTaskStore.ts` (`TTS`) and `types/database.ts`
//! `TransferTask*` (`TTS:17-134` normalisation, `TTS:172-424` operations).
//!
//! Every operation maps a library to a new library and never touches I/O, the clock or the id source:
//! the caller passes a [`Stamp`]. An `Option` result mirrors a Vue early `return` that persists nothing.
//! The persisted JSON is camelCase, `version: 1`, with absent optional fields omitted (what
//! `JSON.stringify` drops for `undefined`). Order indexes stay `f64`, as JS numbers.

use std::cmp::Ordering;
use std::collections::HashSet;
use std::fmt;

use dbx_core::transfer::{TransferContent, TransferMode, TransferObjectKind, TransferTableNameCase};
use serde::de::Deserializer;
use serde::ser::{SerializeMap, Serializer};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::library_raw::{batch_of, capture, config_to_json, content_of, name_case_of, quote_of};
use super::model::{resolve_transfer_strategy, transfer_strategy_options};
use crate::saved_sql::rules::natural_cmp;

// ---------------------------------------------------------------------------------------------
// Types
// ---------------------------------------------------------------------------------------------

/// `TransferObjectKind` as the persisted key (`"MATERIALIZED_VIEW"`).
pub fn kind_name(kind: TransferObjectKind) -> &'static str {
    match kind {
        TransferObjectKind::Table => "TABLE",
        TransferObjectKind::View => "VIEW",
        TransferObjectKind::MaterializedView => "MATERIALIZED_VIEW",
        TransferObjectKind::Procedure => "PROCEDURE",
        TransferObjectKind::Function => "FUNCTION",
        TransferObjectKind::Trigger => "TRIGGER",
        TransferObjectKind::Sequence => "SEQUENCE",
        TransferObjectKind::Event => "EVENT",
    }
}

pub(super) fn parse_kind(name: &str) -> Option<TransferObjectKind> {
    [
        TransferObjectKind::Table,
        TransferObjectKind::View,
        TransferObjectKind::MaterializedView,
        TransferObjectKind::Procedure,
        TransferObjectKind::Function,
        TransferObjectKind::Trigger,
        TransferObjectKind::Sequence,
        TransferObjectKind::Event,
    ]
    .into_iter()
    .find(|kind| kind_name(*kind) == name)
}

/// `TransferTaskConfig.objects`: the selected names per kind, a JSON object in insertion order.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TaskObjects(pub Vec<(TransferObjectKind, Vec<String>)>);

impl TaskObjects {
    pub fn get(&self, kind: TransferObjectKind) -> Option<&Vec<String>> {
        self.0.iter().find(|(existing, _)| *existing == kind).map(|(_, names)| names)
    }

    /// `config.objects` read leniently: a non-array entry and non-string names are dropped, and so is a
    /// key that is not a transfer object kind (kept in `ConfigRaw::unknown_objects` for the write-back).
    fn from_value(value: &Value) -> Self {
        let mut entries: Vec<(TransferObjectKind, Vec<String>)> = Vec::new();
        if let Value::Object(map) = value {
            for (key, names) in map {
                let (Some(kind), Value::Array(items)) = (parse_kind(key), names) else {
                    continue;
                };
                let names = items.iter().filter_map(|item| item.as_str().map(str::to_string)).collect();
                entries.push((kind, names));
            }
        }
        Self(entries)
    }
}

impl Serialize for TaskObjects {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(self.0.len()))?;
        for (kind, names) in &self.0 {
            map.serialize_entry(kind_name(*kind), names)?;
        }
        map.end()
    }
}

impl<'de> Deserialize<'de> for TaskObjects {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(Self::from_value(&Value::deserialize(deserializer)?))
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TransferTaskConfig {
    pub source_connection_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_catalog: Option<String>,
    pub source_database: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_schema: Option<String>,
    pub target_connection_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_catalog: Option<String>,
    pub target_database: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_schema: Option<String>,
    pub objects: TaskObjects,
    pub content: TransferContent,
    pub mode: TransferMode,
    pub target_table_name_case: TransferTableNameCase,
    pub quote_target_column_names: bool,
    pub batch_size: usize,
    /// Legacy-compatible rebuild flag; `true` takes precedence over the saved mode.
    #[serde(default)]
    pub drop_target_before_create: bool,
    /// Legacy field: a saved confirmation is always ignored and reset to `false`.
    #[serde(default)]
    pub drop_target_confirmed: bool,
    /// What the file held beyond the typed fields (end-fix (a)); written back by [`library_to_json`].
    #[serde(skip)]
    pub raw: super::library_raw::ConfigRaw,
}

/// An order index as a JS number prints: an integral value as an integer.
fn serialize_order<S: Serializer>(value: &f64, serializer: S) -> Result<S::Ok, S::Error> {
    if value.fract() == 0.0 && value.abs() < 9.0e15 {
        serializer.serialize_i64(*value as i64)
    } else {
        serializer.serialize_f64(*value)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TransferTask {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder_id: Option<String>,
    pub name: String,
    #[serde(serialize_with = "serialize_order")]
    pub order_index: f64,
    pub config: TransferTaskConfig,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TransferTaskFolder {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_folder_id: Option<String>,
    pub name: String,
    #[serde(serialize_with = "serialize_order")]
    pub order_index: f64,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct TransferTaskLibrary {
    pub folders: Vec<TransferTaskFolder>,
    pub tasks: Vec<TransferTask>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum LibraryError {
    /// `TransferTaskNameConflictError`: the entry name is empty or taken in that location.
    NameConflict(String),
    /// An unreadable or unsupported persisted library.
    Invalid(String),
    /// Loading or saving failed.
    Persist(String),
}

impl fmt::Display for LibraryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NameConflict(name) => write!(f, "\"{name}\" already exists in this location."),
            Self::Invalid(message) | Self::Persist(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for LibraryError {}

// ---------------------------------------------------------------------------------------------
// Normalisation (TTS:57-134)
// ---------------------------------------------------------------------------------------------

/// JS truthiness of a JSON value (`!candidate.id`).
fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) | Some(Value::Bool(false)) => false,
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Number(number)) => number.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
        Some(_) => true,
    }
}

/// `String(value)` of a truthy JSON value.
fn js_string(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

/// `value || undefined` read as a string.
fn optional_string(value: Option<&Value>) -> Option<String> {
    truthy(value).then(|| js_string(value.expect("truthy value")))
}

fn text_or(value: Option<&Value>, fallback: &str) -> String {
    optional_string(value).unwrap_or_else(|| fallback.to_string())
}

fn order_of(value: Option<&Value>) -> f64 {
    value.and_then(Value::as_f64).unwrap_or(0.0)
}

fn normalize_folder(raw: &Value, now: &str) -> Option<TransferTaskFolder> {
    let candidate = raw.as_object()?;
    if !truthy(candidate.get("id")) || !truthy(candidate.get("name")) {
        return None;
    }
    Some(TransferTaskFolder {
        id: js_string(&candidate["id"]),
        parent_folder_id: optional_string(candidate.get("parentFolderId")),
        name: js_string(&candidate["name"]),
        order_index: order_of(candidate.get("orderIndex")),
        created_at: text_or(candidate.get("createdAt"), now),
        updated_at: text_or(candidate.get("updatedAt"), now),
    })
}

fn normalize_task(raw: &Value, now: &str) -> Option<TransferTask> {
    let candidate = raw.as_object()?;
    let config = candidate.get("config").and_then(Value::as_object)?;
    if !truthy(candidate.get("id")) || !truthy(candidate.get("name")) {
        return None;
    }
    let required = |key: &str| truthy(config.get(key)).then(|| js_string(&config[key]));
    let (source_connection_id, source_database) = (required("sourceConnectionId")?, required("sourceDatabase")?);
    let (target_connection_id, target_database) = (required("targetConnectionId")?, required("targetDatabase")?);
    let mode = match config.get("mode").and_then(Value::as_str) {
        Some("overwrite") => TransferMode::Overwrite,
        Some("upsert") => TransferMode::Upsert,
        _ => TransferMode::Append,
    };
    let (mode, drop_target_before_create) =
        transfer_strategy_options(resolve_transfer_strategy(Some(mode), truthy(config.get("dropTargetBeforeCreate"))));
    let content = content_of(config.get("content").and_then(Value::as_str));
    let target_table_name_case = name_case_of(config.get("targetTableNameCase").and_then(Value::as_str));
    let batch_size = batch_of(config.get("batchSize"));
    Some(TransferTask {
        id: js_string(&candidate["id"]),
        folder_id: optional_string(candidate.get("folderId")),
        name: js_string(&candidate["name"]),
        order_index: order_of(candidate.get("orderIndex")),
        config: TransferTaskConfig {
            source_connection_id,
            source_catalog: optional_string(config.get("sourceCatalog")),
            source_database,
            source_schema: optional_string(config.get("sourceSchema")),
            target_connection_id,
            target_catalog: optional_string(config.get("targetCatalog")),
            target_database,
            target_schema: optional_string(config.get("targetSchema")),
            objects: config.get("objects").map(TaskObjects::from_value).unwrap_or_default(),
            content,
            mode,
            target_table_name_case,
            quote_target_column_names: quote_of(config.get("quoteTargetColumnNames")),
            batch_size,
            drop_target_before_create,
            drop_target_confirmed: false,
            raw: capture(config),
        },
        created_at: text_or(candidate.get("createdAt"), now),
        updated_at: text_or(candidate.get("updatedAt"), now),
    })
}

/// `normalizeLibrary` (TTS:102-134). `None` and JSON `null` are an empty library; anything else that is
/// not an object, an unknown `version` or a bad entry is an error, and the caller must not overwrite it.
pub fn normalize_library(raw: Option<&Value>, now: &str) -> Result<TransferTaskLibrary, LibraryError> {
    let invalid = |message: &str| LibraryError::Invalid(message.to_string());
    let raw = match raw {
        None | Some(Value::Null) => return Ok(TransferTaskLibrary::default()),
        Some(raw) => raw,
    };
    let Some(candidate) = raw.as_object() else {
        return Err(invalid("Invalid transfer task library"));
    };
    if let Some(version) = candidate.get("version") {
        if version.as_f64() != Some(1.0) {
            return Err(LibraryError::Invalid(format!(
                "Unsupported transfer task library version: {}",
                js_string(version)
            )));
        }
    }
    let (Some(Value::Array(folders)), Some(Value::Array(tasks))) = (candidate.get("folders"), candidate.get("tasks"))
    else {
        return Err(invalid("Invalid transfer task library"));
    };
    let folders: Option<Vec<_>> = folders.iter().map(|folder| normalize_folder(folder, now)).collect();
    let tasks: Option<Vec<_>> = tasks.iter().map(|task| normalize_task(task, now)).collect();
    match (folders, tasks) {
        (Some(folders), Some(tasks)) => Ok(TransferTaskLibrary { folders, tasks }),
        _ => Err(invalid("Invalid transfer task library entry")),
    }
}

/// The persisted shape (`JSON.parse(JSON.stringify({ version: 1, folders, tasks }))`).
pub fn library_to_json(lib: &TransferTaskLibrary) -> Value {
    let tasks: Vec<Value> = lib
        .tasks
        .iter()
        .map(|task| {
            let mut value = serde_json::to_value(task).unwrap_or(Value::Null);
            if let Value::Object(map) = &mut value {
                map.insert("config".into(), config_to_json(&task.config));
            }
            value
        })
        .collect();
    json!({
        "version": 1,
        "folders": serde_json::to_value(&lib.folders).unwrap_or(Value::Null),
        "tasks": tasks,
    })
}

/// `nextTransferTaskCopyName` (TTS:136-142): `name_copy1`, `name_copy2`, ...; a `_copyN` suffix is
/// replaced rather than stacked, and the taken names compare case-insensitively.
pub fn next_transfer_task_copy_name(source: &str, taken: &HashSet<String>) -> String {
    let without_digits = source.trim_end_matches(|c: char| c.is_ascii_digit());
    let stripped = (without_digits.len() < source.len() && without_digits.len() >= 5)
        .then(|| without_digits.split_at(without_digits.len() - 5))
        .filter(|(_, suffix)| suffix.eq_ignore_ascii_case("_copy"))
        .map(|(base, _)| base);
    let base = match stripped {
        Some(base) if !base.is_empty() => base,
        _ => source,
    };
    let taken: HashSet<String> = taken.iter().map(|name| name.to_lowercase()).collect();
    let mut index = 1;
    while taken.contains(&format!("{base}_copy{index}").to_lowercase()) {
        index += 1;
    }
    format!("{base}_copy{index}")
}

// ---------------------------------------------------------------------------------------------
// Operations (TTS:172-424)
// ---------------------------------------------------------------------------------------------

/// What an operation needs from outside: the timestamp and the id source.
pub struct Stamp<'a> {
    pub now: &'a str,
    pub new_id: &'a dyn Fn() -> String,
}

pub struct SaveTaskInput {
    pub id: Option<String>,
    /// `None`: keep the existing task's folder; `Some(None)`: the root; `Some(Some(id))`: that folder.
    pub folder_id: Option<Option<String>>,
    pub name: String,
    pub config: TransferTaskConfig,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DropPosition {
    Before,
    After,
}

fn key(value: &Option<String>) -> &str {
    value.as_deref().unwrap_or("")
}

fn order_cmp(a_order: f64, a_name: &str, b_order: f64, b_name: &str) -> Ordering {
    let diff = a_order - b_order;
    if diff != 0.0 && !diff.is_nan() {
        return if diff < 0.0 { Ordering::Less } else { Ordering::Greater };
    }
    natural_cmp(a_name, b_name)
}

/// `sortFoldersByOrder`.
fn sort_folders(mut items: Vec<TransferTaskFolder>) -> Vec<TransferTaskFolder> {
    items.sort_by(|a, b| order_cmp(a.order_index, &a.name, b.order_index, &b.name));
    items
}

/// `sortTasksByOrder`.
fn sort_tasks(mut items: Vec<TransferTask>) -> Vec<TransferTask> {
    items.sort_by(|a, b| order_cmp(a.order_index, &a.name, b.order_index, &b.name));
    items
}

/// `reindexFolders`: positions only.
fn reindex_folders(items: Vec<TransferTaskFolder>) -> Vec<TransferTaskFolder> {
    items
        .into_iter()
        .enumerate()
        .map(|(index, folder)| TransferTaskFolder { order_index: index as f64, ..folder })
        .collect()
}

/// `reindexTasks`: the folder and the position.
fn reindex_tasks(items: Vec<TransferTask>, folder_id: Option<&str>) -> Vec<TransferTask> {
    items
        .into_iter()
        .enumerate()
        .map(|(index, task)| TransferTask {
            folder_id: folder_id.map(str::to_string),
            order_index: index as f64,
            ..task
        })
        .collect()
}

fn stamp_folders(items: Vec<TransferTaskFolder>, now: &str) -> Vec<TransferTaskFolder> {
    items.into_iter().map(|folder| TransferTaskFolder { updated_at: now.to_string(), ..folder }).collect()
}

fn stamp_tasks(items: Vec<TransferTask>, now: &str) -> Vec<TransferTask> {
    items.into_iter().map(|task| TransferTask { updated_at: now.to_string(), ..task }).collect()
}

/// `maxOrderIndex`: -1 for an empty group.
fn max_order(values: impl Iterator<Item = f64>) -> f64 {
    values.fold(-1.0, f64::max)
}

fn non_empty(value: Option<&str>) -> Option<&str> {
    value.filter(|text| !text.is_empty())
}

impl TransferTaskLibrary {
    /// `listChildFolders`: the folders directly under `parent`, in display order.
    pub fn child_folders(&self, parent: Option<&str>) -> Vec<&TransferTaskFolder> {
        let wanted = parent.unwrap_or("");
        let mut items: Vec<&TransferTaskFolder> =
            self.folders.iter().filter(|folder| key(&folder.parent_folder_id) == wanted).collect();
        items.sort_by(|a, b| order_cmp(a.order_index, &a.name, b.order_index, &b.name));
        items
    }

    /// `allFolders`: every folder, flat, by order index then name (`sortFoldersByOrder`).
    pub fn all_folders(&self) -> Vec<&TransferTaskFolder> {
        let mut items: Vec<&TransferTaskFolder> = self.folders.iter().collect();
        items.sort_by(|a, b| order_cmp(a.order_index, &a.name, b.order_index, &b.name));
        items
    }

    /// `listTasks`: the tasks directly in `folder`, in display order.
    pub fn tasks_in(&self, folder: Option<&str>) -> Vec<&TransferTask> {
        let wanted = folder.unwrap_or("");
        let mut items: Vec<&TransferTask> = self.tasks.iter().filter(|task| key(&task.folder_id) == wanted).collect();
        items.sort_by(|a, b| order_cmp(a.order_index, &a.name, b.order_index, &b.name));
        items
    }

    /// `getTask`.
    pub fn task(&self, id: &str) -> Option<&TransferTask> {
        self.tasks.iter().find(|task| task.id == id)
    }

    fn folder(&self, id: &str) -> Option<&TransferTaskFolder> {
        self.folders.iter().find(|folder| folder.id == id)
    }

    /// `descendantFolderIds`: the folder itself and everything below it.
    pub fn descendant_folder_ids(&self, id: &str) -> HashSet<String> {
        let mut ids = HashSet::from([id.to_string()]);
        let mut changed = true;
        while changed {
            changed = false;
            for folder in &self.folders {
                if folder.parent_folder_id.as_ref().is_some_and(|parent| ids.contains(parent))
                    && !ids.contains(&folder.id)
                {
                    ids.insert(folder.id.clone());
                    changed = true;
                }
            }
        }
        ids
    }

    /// `ensureFolderNameAvailable`: names compare trimmed and case-insensitively inside one parent.
    fn ensure_folder_name_available(
        &self,
        name: &str,
        parent: Option<&str>,
        exclude: Option<&str>,
    ) -> Result<(), LibraryError> {
        let wanted = name.trim().to_lowercase();
        let conflict = self.folders.iter().any(|folder| {
            Some(folder.id.as_str()) != exclude
                && key(&folder.parent_folder_id) == parent.unwrap_or("")
                && folder.name.trim().to_lowercase() == wanted
        });
        if conflict {
            Err(LibraryError::NameConflict(name.to_string()))
        } else {
            Ok(())
        }
    }

    /// `ensureTaskNameAvailable`.
    fn ensure_task_name_available(
        &self,
        name: &str,
        folder: Option<&str>,
        exclude: Option<&str>,
    ) -> Result<(), LibraryError> {
        let wanted = name.trim().to_lowercase();
        let conflict = self.tasks.iter().any(|task| {
            Some(task.id.as_str()) != exclude
                && key(&task.folder_id) == folder.unwrap_or("")
                && task.name.trim().to_lowercase() == wanted
        });
        if conflict {
            Err(LibraryError::NameConflict(name.to_string()))
        } else {
            Ok(())
        }
    }

    /// `createFolder` (TTS:172-185).
    pub fn create_folder(
        &self,
        name: &str,
        parent: Option<&str>,
        s: &Stamp,
    ) -> Result<(Self, TransferTaskFolder), LibraryError> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err(LibraryError::NameConflict(name.to_string()));
        }
        let parent = non_empty(parent);
        self.ensure_folder_name_available(trimmed, parent, None)?;
        let siblings = self.folders.iter().filter(|folder| key(&folder.parent_folder_id) == parent.unwrap_or(""));
        let folder = TransferTaskFolder {
            id: (s.new_id)(),
            parent_folder_id: parent.map(str::to_string),
            name: trimmed.to_string(),
            order_index: max_order(siblings.map(|folder| folder.order_index)) + 1.0,
            created_at: s.now.to_string(),
            updated_at: s.now.to_string(),
        };
        let mut next = self.clone();
        next.folders.push(folder.clone());
        Ok((next, folder))
    }

    /// `renameFolder` (TTS:187-200). `Ok(None)`: unknown folder, empty or unchanged name.
    pub fn rename_folder(&self, id: &str, name: &str, s: &Stamp) -> Result<Option<Self>, LibraryError> {
        let Some(existing) = self.folder(id) else {
            return Ok(None);
        };
        let trimmed = name.trim();
        if trimmed.is_empty() || trimmed == existing.name {
            return Ok(None);
        }
        self.ensure_folder_name_available(trimmed, existing.parent_folder_id.as_deref(), Some(id))?;
        let mut next = self.clone();
        for folder in next.folders.iter_mut().filter(|folder| folder.id == id) {
            folder.name = trimmed.to_string();
            folder.updated_at = s.now.to_string();
        }
        Ok(Some(next))
    }

    /// `deleteFolder` (TTS:203-209): the folder, its descendants and every task inside them.
    pub fn delete_folder(&self, id: &str) -> Self {
        let removed = self.descendant_folder_ids(id);
        Self {
            folders: self.folders.iter().filter(|folder| !removed.contains(&folder.id)).cloned().collect(),
            tasks: self
                .tasks
                .iter()
                .filter(|task| task.folder_id.as_ref().is_none_or(|folder| !removed.contains(folder)))
                .cloned()
                .collect(),
        }
    }

    /// `saveTask` (TTS:211-233): the config's strategy is normalised and its confirmation cleared.
    pub fn save_task(&self, input: SaveTaskInput, s: &Stamp) -> Result<(Self, TransferTask), LibraryError> {
        let trimmed = input.name.trim();
        if trimmed.is_empty() {
            return Err(LibraryError::NameConflict(input.name));
        }
        let existing = input.id.as_deref().and_then(|id| self.task(id));
        let folder_id: Option<String> = match &input.folder_id {
            Some(explicit) => non_empty(explicit.as_deref()).map(str::to_string),
            None => existing.and_then(|task| task.folder_id.clone()),
        };
        self.ensure_task_name_available(trimmed, folder_id.as_deref(), input.id.as_deref())?;
        let mut config = input.config.clone();
        let (mode, drop_target_before_create) = transfer_strategy_options(resolve_transfer_strategy(
            Some(input.config.mode.clone()),
            input.config.drop_target_before_create,
        ));
        config.mode = mode;
        config.drop_target_before_create = drop_target_before_create;
        config.drop_target_confirmed = false;
        // Saving over a task keeps the raw values its file held (end-fix (a)); the write-back only uses
        // one while the typed field still matches it.
        if let Some(existing) = existing {
            config.raw = existing.config.raw.clone();
        }
        let task = match existing {
            Some(existing) => TransferTask {
                folder_id: folder_id.clone(),
                name: trimmed.to_string(),
                config,
                updated_at: s.now.to_string(),
                ..existing.clone()
            },
            None => TransferTask {
                id: (s.new_id)(),
                folder_id: folder_id.clone(),
                name: trimmed.to_string(),
                order_index: max_order(
                    self.tasks
                        .iter()
                        .filter(|item| key(&item.folder_id) == key(&folder_id))
                        .map(|item| item.order_index),
                ) + 1.0,
                config,
                created_at: s.now.to_string(),
                updated_at: s.now.to_string(),
            },
        };
        let mut next = self.clone();
        next.tasks.retain(|item| item.id != task.id);
        next.tasks.push(task.clone());
        Ok((next, task))
    }

    /// `renameTask` (TTS:235-245). `Ok(None)`: unknown task, empty or unchanged name.
    pub fn rename_task(&self, id: &str, name: &str, s: &Stamp) -> Result<Option<Self>, LibraryError> {
        let Some(existing) = self.task(id) else {
            return Ok(None);
        };
        let trimmed = name.trim();
        if trimmed.is_empty() || trimmed == existing.name {
            return Ok(None);
        }
        self.ensure_task_name_available(trimmed, existing.folder_id.as_deref(), Some(id))?;
        let mut next = self.clone();
        for task in next.tasks.iter_mut().filter(|task| task.id == id) {
            task.name = trimmed.to_string();
            task.updated_at = s.now.to_string();
        }
        Ok(Some(next))
    }

    /// `duplicateTask` (TTS:247-261): a copy next to its source, named `name_copyN`.
    pub fn duplicate_task(&self, id: &str, s: &Stamp) -> Option<(Self, TransferTask)> {
        let source = self.task(id)?;
        let siblings = || self.tasks.iter().filter(|task| key(&task.folder_id) == key(&source.folder_id));
        let taken: HashSet<String> = siblings().map(|task| task.name.clone()).collect();
        let copy = TransferTask {
            id: (s.new_id)(),
            name: next_transfer_task_copy_name(&source.name, &taken),
            order_index: max_order(siblings().map(|task| task.order_index)) + 1.0,
            created_at: s.now.to_string(),
            updated_at: s.now.to_string(),
            ..source.clone()
        };
        let mut next = self.clone();
        next.tasks.push(copy.clone());
        Some((next, copy))
    }

    /// `deleteTask` (TTS:263-268).
    pub fn delete_task(&self, id: &str) -> Self {
        Self { folders: self.folders.clone(), tasks: self.tasks.iter().filter(|task| task.id != id).cloned().collect() }
    }

    /// `moveTaskToFolder` (TTS:270-285). `None`: unknown task or already there.
    pub fn move_task_to_folder(&self, task: &str, folder: Option<&str>, s: &Stamp) -> Option<Self> {
        let target = self.task(task)?.clone();
        let destination = non_empty(folder).map(str::to_string);
        if target.folder_id == destination {
            return None;
        }
        let (from, to) = (key(&target.folder_id).to_string(), key(&destination).to_string());
        let group = |wanted: &str| {
            sort_tasks(
                self.tasks.iter().filter(|item| item.id != task && key(&item.folder_id) == wanted).cloned().collect(),
            )
        };
        let moved = TransferTask { folder_id: destination.clone(), updated_at: s.now.to_string(), ..target.clone() };
        let next_source = stamp_tasks(reindex_tasks(group(&from), target.folder_id.as_deref()), s.now);
        let mut destination_group = group(&to);
        destination_group.push(moved);
        let next_destination = stamp_tasks(reindex_tasks(destination_group, destination.as_deref()), s.now);
        let untouched = self
            .tasks
            .iter()
            .filter(|item| item.id != task && key(&item.folder_id) != from && key(&item.folder_id) != to)
            .cloned();
        Some(Self {
            folders: self.folders.clone(),
            tasks: untouched.chain(next_source).chain(next_destination).collect(),
        })
    }

    /// `moveFolderToFolder` (TTS:287-305). `None`: unknown folder, already there, or into its own subtree.
    pub fn move_folder_to_folder(&self, folder: &str, parent: Option<&str>, s: &Stamp) -> Option<Self> {
        let target = self.folder(folder)?.clone();
        let next_parent = non_empty(parent).map(str::to_string);
        if target.parent_folder_id == next_parent {
            return None;
        }
        if next_parent.as_ref().is_some_and(|next| self.descendant_folder_ids(folder).contains(next)) {
            return None;
        }
        let (from, to) = (key(&target.parent_folder_id).to_string(), key(&next_parent).to_string());
        let group = |wanted: &str| {
            sort_folders(
                self.folders
                    .iter()
                    .filter(|item| item.id != folder && key(&item.parent_folder_id) == wanted)
                    .cloned()
                    .collect(),
            )
        };
        let source_group = stamp_folders(reindex_folders(group(&from)), s.now);
        let mut destination = group(&to);
        destination.push(TransferTaskFolder {
            parent_folder_id: next_parent.clone(),
            updated_at: s.now.to_string(),
            ..target
        });
        let destination_group: Vec<TransferTaskFolder> = stamp_folders(reindex_folders(destination), s.now)
            .into_iter()
            .map(|item| TransferTaskFolder { parent_folder_id: next_parent.clone(), ..item })
            .collect();
        let untouched = self
            .folders
            .iter()
            .filter(|item| {
                item.id != folder && key(&item.parent_folder_id) != from && key(&item.parent_folder_id) != to
            })
            .cloned();
        Some(Self {
            folders: untouched.chain(source_group).chain(destination_group).collect(),
            tasks: self.tasks.clone(),
        })
    }

    /// `reorderFolders` (TTS:307-338): the dragged folder goes before or after the target, in the
    /// target's parent. `None`: unknown ids, the same folder, or a target inside the dragged subtree.
    pub fn reorder_folders(&self, dragged: &str, target: &str, pos: DropPosition, s: &Stamp) -> Option<Self> {
        let dragged_folder = self.folder(dragged)?.clone();
        let target_folder = self.folder(target)?.clone();
        if dragged_folder.id == target_folder.id || self.descendant_folder_ids(dragged).contains(target) {
            return None;
        }
        let target_parent = target_folder.parent_folder_id.clone();
        let previous_parent = dragged_folder.parent_folder_id.clone();
        let (to, from) = (key(&target_parent).to_string(), key(&previous_parent).to_string());
        let ordered =
            sort_folders(self.folders.iter().filter(|item| key(&item.parent_folder_id) == to).cloned().collect());
        let mut remaining: Vec<TransferTaskFolder> = ordered.into_iter().filter(|item| item.id != dragged).collect();
        let target_index = remaining.iter().position(|item| item.id == target)?;
        let insert_at = if pos == DropPosition::Before { target_index } else { target_index + 1 };
        remaining.insert(
            insert_at,
            TransferTaskFolder {
                parent_folder_id: target_parent.clone(),
                updated_at: s.now.to_string(),
                ..dragged_folder
            },
        );
        let target_group: Vec<TransferTaskFolder> = stamp_folders(reindex_folders(remaining), s.now)
            .into_iter()
            .map(|item| TransferTaskFolder { parent_folder_id: target_parent.clone(), ..item })
            .collect();
        let source_group = if from == to {
            Vec::new()
        } else {
            let siblings = self
                .folders
                .iter()
                .filter(|item| item.id != dragged && key(&item.parent_folder_id) == from)
                .cloned()
                .collect();
            stamp_folders(reindex_folders(sort_folders(siblings)), s.now)
        };
        let untouched = self
            .folders
            .iter()
            .filter(|item| {
                item.id != dragged && key(&item.parent_folder_id) != to && key(&item.parent_folder_id) != from
            })
            .cloned();
        Some(Self { folders: untouched.chain(source_group).chain(target_group).collect(), tasks: self.tasks.clone() })
    }

    /// `reorderTasks` (TTS:340-364): the dragged task goes before or after the target, in the target's
    /// folder, with one shared timestamp. `None`: unknown ids or the same task.
    pub fn reorder_tasks(&self, dragged: &str, target: &str, pos: DropPosition, s: &Stamp) -> Option<Self> {
        let dragged_task = self.task(dragged)?.clone();
        let target_task = self.task(target)?.clone();
        if dragged_task.id == target_task.id {
            return None;
        }
        let target_folder = target_task.folder_id.clone();
        let previous_folder = dragged_task.folder_id.clone();
        let (to, from) = (key(&target_folder).to_string(), key(&previous_folder).to_string());
        let group = sort_tasks(self.tasks.iter().filter(|item| key(&item.folder_id) == to).cloned().collect());
        let mut remaining: Vec<TransferTask> = group.into_iter().filter(|item| item.id != dragged).collect();
        let target_index = remaining.iter().position(|item| item.id == target)?;
        let insert_at = if pos == DropPosition::Before { target_index } else { target_index + 1 };
        remaining.insert(
            insert_at,
            TransferTask { folder_id: target_folder.clone(), updated_at: s.now.to_string(), ..dragged_task },
        );
        let updated_group = stamp_tasks(reindex_tasks(remaining, target_folder.as_deref()), s.now);
        let source_group = if from == to {
            Vec::new()
        } else {
            let siblings =
                self.tasks.iter().filter(|item| item.id != dragged && key(&item.folder_id) == from).cloned().collect();
            stamp_tasks(reindex_tasks(sort_tasks(siblings), previous_folder.as_deref()), s.now)
        };
        let untouched = self
            .tasks
            .iter()
            .filter(|item| item.id != dragged && key(&item.folder_id) != to && key(&item.folder_id) != from)
            .cloned();
        Some(Self {
            folders: self.folders.clone(),
            tasks: untouched.chain(source_group).chain(updated_group).collect(),
        })
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    const T0: &str = "2026-01-01T00:00:00.000Z";
    const T1: &str = "2026-02-02T00:00:00.000Z";

    fn config() -> TransferTaskConfig {
        TransferTaskConfig {
            source_connection_id: "conn-a".into(),
            source_catalog: None,
            source_database: "app_db".into(),
            source_schema: Some("public".into()),
            target_connection_id: "conn-b".into(),
            target_catalog: None,
            target_database: "warehouse".into(),
            target_schema: Some("public".into()),
            objects: TaskObjects(vec![(TransferObjectKind::Table, vec!["users".into(), "orders".into()])]),
            content: TransferContent::StructureAndData,
            mode: TransferMode::Append,
            target_table_name_case: TransferTableNameCase::Preserve,
            quote_target_column_names: true,
            batch_size: 1000,
            drop_target_before_create: false,
            drop_target_confirmed: false,
            raw: Default::default(),
        }
    }

    fn config_json() -> Value {
        json!({
            "sourceConnectionId": "conn-a", "sourceDatabase": "app_db", "sourceSchema": "public",
            "targetConnectionId": "conn-b", "targetDatabase": "warehouse", "targetSchema": "public",
            "objects": { "TABLE": ["users", "orders"] }, "content": "structureAndData", "mode": "append",
            "targetTableNameCase": "preserve", "quoteTargetColumnNames": true, "batchSize": 1000,
        })
    }

    /// Runs `f` with a stamp whose ids count up from `id-1`.
    fn with_stamp<R>(now: &str, f: impl FnOnce(&Stamp) -> R) -> R {
        thread_local!(static NEXT: Cell<u32> = const { Cell::new(0) });
        let new_id = || {
            NEXT.with(|next| {
                next.set(next.get() + 1);
                format!("id-{}", next.get())
            })
        };
        f(&Stamp { now, new_id: &new_id })
    }

    fn input(name: &str, folder: Option<Option<&str>>) -> SaveTaskInput {
        SaveTaskInput {
            id: None,
            folder_id: folder.map(|f| f.map(str::to_string)),
            name: name.into(),
            config: config(),
        }
    }

    fn add_task(lib: &TransferTaskLibrary, name: &str, folder: Option<&str>) -> (TransferTaskLibrary, TransferTask) {
        with_stamp(T0, |s| lib.save_task(input(name, Some(folder)), s)).expect("task saved")
    }

    fn add_folder(
        lib: &TransferTaskLibrary,
        name: &str,
        parent: Option<&str>,
    ) -> (TransferTaskLibrary, TransferTaskFolder) {
        with_stamp(T0, |s| lib.create_folder(name, parent, s)).expect("folder created")
    }

    fn task_names(lib: &TransferTaskLibrary, folder: Option<&str>) -> Vec<String> {
        lib.tasks_in(folder).into_iter().map(|task| task.name.clone()).collect()
    }

    fn orders(lib: &TransferTaskLibrary, folder: Option<&str>) -> Vec<f64> {
        lib.tasks_in(folder).into_iter().map(|task| task.order_index).collect()
    }

    // ----- Normalisation -----

    #[test]
    fn loads_and_normalizes_the_persisted_library() {
        let raw = json!({
            "version": 1,
            "folders": [{ "id": "folder-1", "name": "ETL", "orderIndex": 0, "createdAt": T0, "updatedAt": T0 }],
            "tasks": [{ "id": "task-1", "folderId": "folder-1", "name": "daily sync", "orderIndex": 0, "config": config_json(), "createdAt": T0, "updatedAt": T0 }],
        });
        let lib = normalize_library(Some(&raw), T1).expect("loads");
        assert_eq!((lib.folders.len(), lib.tasks.len()), (1, 1));
        let ids: Vec<&str> = lib.tasks_in(Some("folder-1")).iter().map(|task| task.id.as_str()).collect();
        assert_eq!(ids, ["task-1"]);
        assert_eq!(lib.tasks[0].config, config());
        assert_eq!(lib.tasks[0].created_at, T0);
        assert_eq!(normalize_library(None, T1), Ok(TransferTaskLibrary::default()));
        assert_eq!(normalize_library(Some(&Value::Null), T1), Ok(TransferTaskLibrary::default()));
    }

    /// End-fix (a): Tauri keeps unknown values, so a library rewrite must not lose them.
    #[test]
    fn unknown_values_survive_a_rewrite_of_the_library() {
        let mut odd = config_json();
        odd["content"] = json!("futureContent");
        odd["targetTableNameCase"] = json!("snake");
        odd["quoteTargetColumnNames"] = json!("yes");
        odd["batchSize"] = json!(2.5);
        odd["objects"] = json!({ "TABLE": ["users"], "DOMAIN": ["d1", 7] });
        let raw = json!({ "version": 1, "folders": [], "tasks": [{ "id": "t", "name": "t", "config": odd, "createdAt": T0, "updatedAt": T0 }] });
        let lib = normalize_library(Some(&raw), T1).expect("loads");
        let config = &lib.tasks[0].config;
        assert_eq!(
            (config.content, config.batch_size, config.quote_target_column_names),
            (TransferContent::StructureAndData, 2, true)
        );
        let written = library_to_json(&lib);
        let saved = &written["tasks"][0]["config"];
        assert_eq!(saved["content"], json!("futureContent"));
        assert_eq!(saved["targetTableNameCase"], json!("snake"));
        assert_eq!(saved["quoteTargetColumnNames"], json!("yes"));
        assert_eq!(saved["batchSize"], json!(2.5));
        assert_eq!(saved["objects"], json!({ "TABLE": ["users"], "DOMAIN": ["d1"] }));

        // A field the user changed since the load is written as the typed value.
        let mut changed = lib.clone();
        changed.tasks[0].config.content = TransferContent::DataOnly;
        changed.tasks[0].config.batch_size = 500;
        let saved = &library_to_json(&changed)["tasks"][0]["config"];
        assert_eq!((saved["content"].clone(), saved["batchSize"].clone()), (json!("dataOnly"), json!(500)));
        assert_eq!(saved["targetTableNameCase"], json!("snake"), "the untouched field keeps its raw value");
    }

    /// Saving a loaded task over itself, with the form's config (no raw values), keeps what the file held.
    #[test]
    fn saving_over_a_task_keeps_its_raw_values() {
        let mut odd = config_json();
        odd["targetTableNameCase"] = json!("snake");
        let raw = json!({ "version": 1, "folders": [], "tasks": [{ "id": "t", "name": "t", "config": odd, "createdAt": T0, "updatedAt": T0 }] });
        let lib = normalize_library(Some(&raw), T1).expect("loads");
        let mut form_config = lib.tasks[0].config.clone();
        form_config.raw = Default::default();
        let input = SaveTaskInput { id: Some("t".into()), folder_id: None, name: "t".into(), config: form_config };
        let (saved, _) = with_stamp(T0, |s| lib_save(&lib, input, s));
        assert_eq!(library_to_json(&saved)["tasks"][0]["config"]["targetTableNameCase"], json!("snake"));
    }

    #[test]
    fn missing_quote_option_defaults_to_true() {
        let mut legacy = config_json();
        legacy.as_object_mut().expect("object").remove("quoteTargetColumnNames");
        let raw = json!({ "version": 1, "folders": [], "tasks": [{ "id": "legacy", "name": "legacy", "config": legacy, "createdAt": T0, "updatedAt": T0 }] });
        let lib = normalize_library(Some(&raw), T1).expect("loads");
        assert!(lib.tasks[0].config.quote_target_column_names);
    }

    #[test]
    fn missing_dates_take_the_load_time_and_bad_batch_sizes_the_default() {
        let mut odd = config_json();
        odd["batchSize"] = json!(-5);
        odd["sourceCatalog"] = json!("");
        let raw = json!({ "folders": [{ "id": "f", "name": "F", "parentFolderId": "" }], "tasks": [{ "id": "t", "name": "t", "folderId": "", "config": odd }] });
        let lib = normalize_library(Some(&raw), T1).expect("loads");
        assert_eq!((lib.tasks[0].created_at.as_str(), lib.folders[0].updated_at.as_str()), (T1, T1));
        assert_eq!(lib.tasks[0].config.batch_size, 1000);
        assert_eq!(
            (
                lib.tasks[0].config.source_catalog.clone(),
                lib.tasks[0].folder_id.clone(),
                lib.folders[0].parent_folder_id.clone()
            ),
            (None, None, None)
        );
        assert_eq!((lib.tasks[0].order_index, lib.folders[0].order_index), (0.0, 0.0));
    }

    #[test]
    fn legacy_rebuild_task_loads_as_append_without_confirmation() {
        let mut legacy = config_json();
        legacy["mode"] = json!("upsert");
        legacy["dropTargetBeforeCreate"] = json!(true);
        legacy["dropTargetConfirmed"] = json!(true);
        let raw = json!({ "version": 1, "folders": [], "tasks": [{ "id": "legacy-rebuild", "name": "legacy rebuild", "config": legacy }] });
        let lib = normalize_library(Some(&raw), T1).expect("loads");
        let loaded = &lib.task("legacy-rebuild").expect("task").config;
        assert_eq!(loaded.mode, TransferMode::Append);
        assert!(loaded.drop_target_before_create);
        assert!(!loaded.drop_target_confirmed);
    }

    #[test]
    fn saves_exclusive_rebuild_options_without_confirmation() {
        let rebuild = TransferTaskConfig {
            mode: TransferMode::Overwrite,
            drop_target_before_create: true,
            drop_target_confirmed: true,
            ..config()
        };
        let (lib, task) = with_stamp(T0, |s| {
            lib_save(&TransferTaskLibrary::default(), SaveTaskInput { config: rebuild, ..input("rebuild", None) }, s)
        });
        assert_eq!(
            (task.config.mode.clone(), task.config.drop_target_before_create, task.config.drop_target_confirmed),
            (TransferMode::Append, true, false)
        );
        let persisted = library_to_json(&lib);
        assert_eq!(persisted["tasks"][0]["config"]["mode"], "append");
        assert_eq!(persisted["tasks"][0]["config"]["dropTargetBeforeCreate"], true);
        assert_eq!(persisted["tasks"][0]["config"]["dropTargetConfirmed"], false);
        // Ordinary modes stay unchanged; only the stale confirmation is dropped.
        for mode in [TransferMode::Append, TransferMode::Overwrite, TransferMode::Upsert] {
            let ordinary = TransferTaskConfig { mode: mode.clone(), drop_target_confirmed: true, ..config() };
            let (_, task) = with_stamp(T0, |s| {
                lib_save(&TransferTaskLibrary::default(), SaveTaskInput { config: ordinary, ..input("o", None) }, s)
            });
            assert_eq!(
                (task.config.mode.clone(), task.config.drop_target_before_create, task.config.drop_target_confirmed),
                (mode, false, false)
            );
        }
    }

    fn lib_save(lib: &TransferTaskLibrary, input: SaveTaskInput, s: &Stamp) -> (TransferTaskLibrary, TransferTask) {
        lib.save_task(input, s).expect("saved")
    }

    #[test]
    fn refuses_invalid_entries() {
        let raw = json!({ "version": 1, "folders": [{ "id": "folder-1", "name": "ETL" }, { "name": "missing id" }], "tasks": [{ "id": "task-1", "name": "ok", "config": config_json() }] });
        assert_eq!(
            normalize_library(Some(&raw), T1),
            Err(LibraryError::Invalid("Invalid transfer task library entry".into()))
        );
        let missing_connection = json!({ "version": 1, "folders": [], "tasks": [{ "id": "t", "name": "n", "config": { "sourceDatabase": "d" } }] });
        assert!(matches!(normalize_library(Some(&missing_connection), T1), Err(LibraryError::Invalid(_))));
        for bad in [
            json!([]),
            json!("text"),
            json!(3),
            json!({ "version": 1, "folders": {}, "tasks": [] }),
            json!({ "version": 1, "tasks": [] }),
        ] {
            assert_eq!(
                normalize_library(Some(&bad), T1),
                Err(LibraryError::Invalid("Invalid transfer task library".into())),
                "{bad}"
            );
        }
    }

    #[test]
    fn refuses_unknown_versions() {
        let raw = json!({ "version": 2, "folders": [], "tasks": [] });
        assert_eq!(
            normalize_library(Some(&raw), T1),
            Err(LibraryError::Invalid("Unsupported transfer task library version: 2".into()))
        );
        let text = json!({ "version": "x", "folders": [], "tasks": [] });
        assert_eq!(
            normalize_library(Some(&text), T1),
            Err(LibraryError::Invalid("Unsupported transfer task library version: x".into()))
        );
    }

    #[test]
    fn loads_legacy_unversioned_shape() {
        let raw =
            json!({ "folders": [{ "id": "folder-1", "name": "ETL", "createdAt": T0, "updatedAt": T0 }], "tasks": [] });
        let lib = normalize_library(Some(&raw), T1).expect("loads");
        let (next, _) = add_folder(&lib, "reporting", None);
        let saved = library_to_json(&next);
        assert_eq!(saved["version"], 1, "the next save migrates the shape");
        let names: Vec<&str> =
            saved["folders"].as_array().expect("folders").iter().map(|f| f["name"].as_str().expect("name")).collect();
        assert_eq!(names, ["ETL", "reporting"]);
    }

    #[test]
    fn persisted_json_matches_what_js_writes() {
        let (lib, folder) = add_folder(&TransferTaskLibrary::default(), "ETL", None);
        let (lib, _) = add_task(&lib, "sync", Some(&folder.id));
        let saved = library_to_json(&lib);
        assert_eq!(saved["folders"][0]["orderIndex"], json!(0), "integral order indexes are integers");
        assert!(saved["folders"][0].get("parentFolderId").is_none(), "an absent parent is omitted");
        assert_eq!(saved["tasks"][0]["folderId"], json!(folder.id));
        assert!(saved["tasks"][0]["config"].get("sourceCatalog").is_none());
        assert_eq!(saved["tasks"][0]["config"]["objects"], json!({ "TABLE": ["users", "orders"] }));
        assert_eq!(normalize_library(Some(&saved), T1), Ok(lib), "a save loads back unchanged");
        let (lib, _) = add_task(&TransferTaskLibrary::default(), "fraction", None);
        let mut fractional = lib.clone();
        fractional.tasks[0].order_index = 1.5;
        assert_eq!(library_to_json(&fractional)["tasks"][0]["orderIndex"], json!(1.5));
    }

    // ----- Folders -----

    #[test]
    fn creates_folders_and_rejects_duplicates_in_same_parent() {
        let (lib, etl) = add_folder(&TransferTaskLibrary::default(), "ETL", None);
        let duplicate = with_stamp(T0, |s| lib.create_folder("etl", None, s));
        assert_eq!(duplicate.err(), Some(LibraryError::NameConflict("etl".into())));
        let blank = with_stamp(T0, |s| lib.create_folder("  ", None, s));
        assert_eq!(blank.err(), Some(LibraryError::NameConflict("  ".into())));
        let (lib, child) = add_folder(&lib, "etl", Some(&etl.id));
        assert_eq!(child.parent_folder_id.as_deref(), Some(etl.id.as_str()));
        assert_eq!(lib.child_folders(Some(&etl.id)).len(), 1);
        let (lib, second) = add_folder(&lib, "Second", None);
        assert_eq!((etl.order_index, second.order_index), (0.0, 1.0), "the order index follows the last sibling");
        assert_eq!(lib.child_folders(None).len(), 2);
    }

    #[test]
    fn renames_folders_with_the_same_conflict_rules() {
        let (lib, a) = add_folder(&TransferTaskLibrary::default(), "a", None);
        let (lib, _) = add_folder(&lib, "b", None);
        let renamed = with_stamp(T1, |s| lib.rename_folder(&a.id, " c ", s)).expect("renames").expect("changed");
        assert_eq!(renamed.folder(&a.id).map(|f| (f.name.as_str(), f.updated_at.as_str())), Some(("c", T1)));
        assert_eq!(
            with_stamp(T1, |s| lib.rename_folder(&a.id, "a", s)),
            Ok(None),
            "an unchanged name persists nothing"
        );
        assert_eq!(with_stamp(T1, |s| lib.rename_folder("nope", "x", s)), Ok(None));
        assert_eq!(with_stamp(T1, |s| lib.rename_folder(&a.id, "B", s)), Err(LibraryError::NameConflict("B".into())));
    }

    #[test]
    fn folder_delete_cascades() {
        let (lib, parent) = add_folder(&TransferTaskLibrary::default(), "parent", None);
        let (lib, child) = add_folder(&lib, "child", Some(&parent.id));
        let (lib, _) = add_task(&lib, "in-parent", Some(&parent.id));
        let (lib, _) = add_task(&lib, "in-child", Some(&child.id));
        let (lib, _) = add_task(&lib, "root-task", None);
        let lib = lib.delete_folder(&parent.id);
        assert!(lib.folders.is_empty());
        assert_eq!(lib.tasks.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["root-task"]);
    }

    #[test]
    fn moves_folder_and_prevents_cycles() {
        let (lib, parent) = add_folder(&TransferTaskLibrary::default(), "parent", None);
        let (lib, child) = add_folder(&lib, "child", Some(&parent.id));
        let parent_of = |lib: &TransferTaskLibrary, id: &str| lib.folder(id).and_then(|f| f.parent_folder_id.clone());
        // Into its own descendant: rejected.
        assert_eq!(with_stamp(T1, |s| lib.move_folder_to_folder(&parent.id, Some(&child.id), s)), None);
        assert_eq!(parent_of(&lib, &parent.id), None);
        // Already there: nothing to do.
        assert_eq!(with_stamp(T1, |s| lib.move_folder_to_folder(&parent.id, None, s)), None);
        let moved = with_stamp(T1, |s| lib.move_folder_to_folder(&child.id, None, s)).expect("moves to the root");
        assert_eq!(parent_of(&moved, &child.id), None);
        assert_eq!(moved.child_folders(None).iter().map(|f| f.order_index).collect::<Vec<_>>(), [0.0, 1.0]);
        assert_eq!(moved.folder(&child.id).map(|f| f.updated_at.as_str()), Some(T1));
        let back = with_stamp(T1, |s| moved.move_folder_to_folder(&child.id, Some(&parent.id), s)).expect("moves in");
        assert_eq!(parent_of(&back, &child.id).as_deref(), Some(parent.id.as_str()));
    }

    #[test]
    fn reorders_folders_across_parents() {
        let (lib, a) = add_folder(&TransferTaskLibrary::default(), "a", None);
        let (lib, b) = add_folder(&lib, "b", None);
        let (lib, c) = add_folder(&lib, "c", Some(&a.id));
        let names = |lib: &TransferTaskLibrary, parent: Option<&str>| {
            lib.child_folders(parent).iter().map(|f| f.name.clone()).collect::<Vec<_>>()
        };
        let lib = with_stamp(T1, |s| lib.reorder_folders(&b.id, &a.id, DropPosition::Before, s)).expect("reorders");
        assert_eq!(names(&lib, None), ["b", "a"]);
        let lib = with_stamp(T1, |s| lib.reorder_folders(&c.id, &b.id, DropPosition::After, s)).expect("reparents");
        assert_eq!(names(&lib, None), ["b", "c", "a"]);
        assert_eq!(lib.folder(&c.id).and_then(|f| f.parent_folder_id.clone()), None);
        assert!(lib.child_folders(Some(&a.id)).is_empty());
        // A target inside the dragged subtree, and the same folder, are refused.
        assert_eq!(with_stamp(T1, |s| lib.reorder_folders(&b.id, &b.id, DropPosition::Before, s)), None);
    }

    // ----- Tasks -----

    #[test]
    fn config_only_update_keeps_folder() {
        let (lib, folder) = add_folder(&TransferTaskLibrary::default(), "ETL", None);
        let (lib, task) = add_task(&lib, "sync", Some(&folder.id));
        let update = SaveTaskInput {
            id: Some(task.id.clone()),
            folder_id: None,
            name: "sync".into(),
            config: TransferTaskConfig { mode: TransferMode::Overwrite, ..config() },
        };
        let (lib, updated) = with_stamp(T1, |s| lib.save_task(update, s)).expect("updates");
        assert_eq!(updated.folder_id.as_deref(), Some(folder.id.as_str()));
        assert_eq!(updated.config.mode, TransferMode::Overwrite);
        assert_eq!((updated.created_at.as_str(), updated.updated_at.as_str()), (T0, T1));
        assert_eq!((lib.tasks.len(), updated.id.clone()), (1, task.id.clone()));
        // `Some(None)` moves the task to the root.
        let to_root = SaveTaskInput {
            id: Some(updated.id.clone()),
            folder_id: Some(None),
            name: "sync".into(),
            config: config(),
        };
        let (_, rooted) = with_stamp(T1, |s| lib.save_task(to_root, s)).expect("moves");
        assert_eq!(rooted.folder_id, None);
    }

    #[test]
    fn rejects_duplicate_task_names_in_same_folder() {
        let (lib, _) = add_task(&TransferTaskLibrary::default(), "sync", None);
        let duplicate = with_stamp(T0, |s| lib.save_task(input("SYNC", Some(None)), s));
        assert_eq!(duplicate.err(), Some(LibraryError::NameConflict("SYNC".into())));
        let blank = with_stamp(T0, |s| lib.save_task(input(" ", Some(None)), s));
        assert!(matches!(blank, Err(LibraryError::NameConflict(_))));
        let (lib, folder) = add_folder(&lib, "ETL", None);
        assert!(with_stamp(T0, |s| lib.save_task(input("sync", Some(Some(&folder.id))), s)).is_ok());
    }

    #[test]
    fn renames_tasks() {
        let (lib, a) = add_task(&TransferTaskLibrary::default(), "a", None);
        let (lib, _) = add_task(&lib, "b", None);
        let renamed = with_stamp(T1, |s| lib.rename_task(&a.id, "c", s)).expect("renames").expect("changed");
        assert_eq!(renamed.task(&a.id).map(|t| (t.name.as_str(), t.updated_at.as_str())), Some(("c", T1)));
        assert_eq!(with_stamp(T1, |s| lib.rename_task(&a.id, "a", s)), Ok(None));
        assert_eq!(with_stamp(T1, |s| lib.rename_task("nope", "x", s)), Ok(None));
        assert_eq!(with_stamp(T1, |s| lib.rename_task(&a.id, "B", s)), Err(LibraryError::NameConflict("B".into())));
    }

    #[test]
    fn duplicates_with_incrementing_copy_name() {
        let (lib, task) = add_task(&TransferTaskLibrary::default(), "sync", None);
        let (lib, first) = with_stamp(T1, |s| lib.duplicate_task(&task.id, s)).expect("copies");
        let (lib, second) = with_stamp(T1, |s| lib.duplicate_task(&task.id, s)).expect("copies again");
        assert_eq!((first.name.as_str(), second.name.as_str()), ("sync_copy1", "sync_copy2"));
        assert_eq!(first.config, task.config);
        assert_ne!(first.id, task.id);
        assert_eq!((first.created_at.as_str(), first.order_index, second.order_index), (T1, 1.0, 2.0));
        assert_eq!(lib.tasks.len(), 3);
        assert_eq!(with_stamp(T1, |s| lib.duplicate_task("nope", s)), None);
    }

    #[test]
    fn move_task_reindexes_both_groups() {
        let (lib, folder) = add_folder(&TransferTaskLibrary::default(), "ETL", None);
        let (lib, first) = add_task(&lib, "first", None);
        let (lib, second) = add_task(&lib, "second", None);
        let moved = with_stamp(T1, |s| lib.move_task_to_folder(&first.id, Some(&folder.id), s)).expect("moves");
        assert_eq!(moved.task(&first.id).and_then(|t| t.folder_id.clone()).as_deref(), Some(folder.id.as_str()));
        assert_eq!(task_names(&moved, None), ["second"]);
        assert_eq!(task_names(&moved, Some(&folder.id)), ["first"]);
        assert_eq!(orders(&moved, None), [0.0], "the source group is reindexed");
        assert_eq!(
            moved.task(&second.id).map(|t| t.updated_at.as_str()),
            Some(T1),
            "one timestamp for every touched task"
        );
        assert_eq!(second.folder_id, None);
        assert_eq!(
            with_stamp(T1, |s| moved.move_task_to_folder(&first.id, Some(&folder.id), s)),
            None,
            "already there"
        );
        assert_eq!(with_stamp(T1, |s| moved.move_task_to_folder("nope", None, s)), None);
        // An unrelated folder's tasks are untouched.
        let (lib, other) = add_folder(&moved, "Other", None);
        let (lib, kept) = add_task(&lib, "kept", Some(&other.id));
        let again = with_stamp(T1, |s| lib.move_task_to_folder(&first.id, None, s)).expect("moves back");
        assert_eq!(again.task(&kept.id).map(|t| t.updated_at.as_str()), Some(T0));
    }

    #[test]
    fn reorders_tasks_within_folder() {
        let (lib, first) = add_task(&TransferTaskLibrary::default(), "first", None);
        let (lib, _) = add_task(&lib, "second", None);
        let (lib, third) = add_task(&lib, "third", None);
        let lib =
            with_stamp(T1, |s| lib.reorder_tasks(&third.id, &first.id, DropPosition::Before, s)).expect("reorders");
        assert_eq!(task_names(&lib, None), ["third", "first", "second"]);
        assert_eq!(orders(&lib, None), [0.0, 1.0, 2.0]);
        let lib = with_stamp(T1, |s| lib.reorder_tasks(&third.id, &first.id, DropPosition::After, s)).expect("after");
        assert_eq!(task_names(&lib, None), ["first", "third", "second"]);
        assert_eq!(with_stamp(T1, |s| lib.reorder_tasks(&first.id, &first.id, DropPosition::Before, s)), None);
    }

    #[test]
    fn reorder_across_folders_reindexes_the_source_group() {
        let (lib, folder) = add_folder(&TransferTaskLibrary::default(), "ETL", None);
        let (lib, a) = add_task(&lib, "a", None);
        let (lib, b) = add_task(&lib, "b", None);
        let (lib, c) = add_task(&lib, "c", Some(&folder.id));
        let lib = with_stamp(T1, |s| lib.reorder_tasks(&a.id, &c.id, DropPosition::After, s)).expect("moves across");
        assert_eq!(task_names(&lib, Some(&folder.id)), ["c", "a"]);
        assert_eq!(task_names(&lib, None), ["b"]);
        assert_eq!(orders(&lib, None), [0.0]);
        assert_eq!(lib.task(&b.id).map(|t| t.updated_at.as_str()), Some(T1));
        assert_eq!(lib.task(&a.id).and_then(|t| t.folder_id.clone()).as_deref(), Some(folder.id.as_str()));
    }

    #[test]
    fn ordering_uses_index_then_natural_name() {
        let mut lib = TransferTaskLibrary::default();
        for name in ["task10", "Task2", "task1"] {
            lib = add_task(&lib, name, None).0;
        }
        for task in lib.tasks.iter_mut() {
            task.order_index = 0.0;
        }
        assert_eq!(task_names(&lib, None), ["task1", "Task2", "task10"]);
        lib.tasks[0].order_index = -1.0;
        assert_eq!(task_names(&lib, None)[0], "task10");
    }

    #[test]
    fn next_copy_name_increments_and_strips_copy_suffix() {
        let taken = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<HashSet<_>>();
        assert_eq!(next_transfer_task_copy_name("sync", &taken(&[])), "sync_copy1");
        assert_eq!(next_transfer_task_copy_name("sync", &taken(&["sync_copy1"])), "sync_copy2");
        assert_eq!(next_transfer_task_copy_name("sync_copy1", &taken(&["sync_copy1"])), "sync_copy2");
        assert_eq!(
            next_transfer_task_copy_name("sync", &taken(&["SYNC_COPY1"])),
            "sync_copy2",
            "taken names compare case-insensitively"
        );
        assert_eq!(next_transfer_task_copy_name("sync_COPY12", &taken(&[])), "sync_copy1");
        assert_eq!(
            next_transfer_task_copy_name("_copy3", &taken(&[])),
            "_copy3_copy1",
            "an empty base keeps the source"
        );
        assert_eq!(next_transfer_task_copy_name("a_copy", &taken(&[])), "a_copy_copy1", "no digits, no strip");
    }
}
