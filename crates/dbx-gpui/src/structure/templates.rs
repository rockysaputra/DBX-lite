//! Preset-field column templates (`lib/table/tableColumnTemplates.ts` "TCT"). The line parsing
//! (`parseTableColumnTemplateFieldLines`, merge, `required:` / `nullable:` / `default:` / `comment:`
//! keys) lives in `settings::normalize` and is reused here.

use std::collections::HashSet;

use dbx_core::models::connection::DatabaseType;
use serde_json::Value;

use super::draft::{ColumnDraft, ColumnExtra};
use crate::settings::normalize::{
    parse_table_column_template_fields, TableColumnTemplateField, EMPTY_TABLE_COLUMN_TEMPLATE_DATA_TYPE,
};

/// `PRESET_FIELDS_TEMPLATE_ID` (TCT:28).
pub const PRESET_FIELDS_TEMPLATE_ID: &str = "preset-fields";

/// `configuredFieldDataType` (TCT:179-182): the field's type for this database; `<empty>` means "none".
fn configured_field_data_type<'a>(field: &'a TableColumnTemplateField, db: Option<DatabaseType>) -> Option<&'a str> {
    let key = db?.as_str();
    field
        .data_types
        .iter()
        .find(|(name, _)| name == key)
        .map(|(_, data_type)| data_type.as_str())
        .filter(|data_type| !data_type.is_empty() && *data_type != EMPTY_TABLE_COLUMN_TEMPLATE_DATA_TYPE)
}

/// `isTableColumnTemplateFieldApplicable` (TCT:184-186): the field names this database, even with `<empty>`.
fn is_field_applicable(field: &TableColumnTemplateField, db: Option<DatabaseType>) -> bool {
    db.is_some_and(|db| field.data_types.iter().any(|(name, _)| name == db.as_str()))
}

/// `createTableColumnTemplateDrafts` (TCT:69-73) for `templateId === PRESET_FIELDS_TEMPLATE_ID`,
/// with `templateColumn` (TCT:139-154). Fields without a type for `db` are skipped; an `<empty>`
/// type gives an empty `data_type`; names already in `existing` (case-insensitive) are dropped.
/// Ids are `new:<create_id()>`, called once per applicable field in order, before the name filter.
pub fn create_table_column_template_drafts(
    template_id: &str,
    db: Option<DatabaseType>,
    column_names: &[String],
    existing: &[String],
    create_id: &mut dyn FnMut() -> String,
) -> Vec<ColumnDraft> {
    if template_id != PRESET_FIELDS_TEMPLATE_ID {
        return Vec::new();
    }
    let existing: HashSet<String> = existing.iter().map(|name| name.to_lowercase()).collect();
    let lines: Vec<Value> = column_names.iter().cloned().map(Value::String).collect();
    parse_table_column_template_fields(&lines)
        .iter()
        .filter(|field| is_field_applicable(field, db))
        .map(|field| ColumnDraft {
            id: format!("new:{}", create_id()),
            name: field.name.clone(),
            data_type: configured_field_data_type(field, db).unwrap_or("").to_string(),
            enum_values: Some(Vec::new()),
            is_nullable: field.is_nullable.unwrap_or(false),
            default_value: field.default_value.clone().unwrap_or_default(),
            comment: field.comment.clone().unwrap_or_default(),
            is_primary_key: false,
            extra: ColumnExtra::default(),
            character_set: Some(String::new()),
            collation: Some(String::new()),
            original: None,
            original_position: None,
            marked_for_drop: false,
            rest: Default::default(),
        })
        .filter(|column| !existing.contains(&column.name.to_lowercase()))
        .collect()
}
