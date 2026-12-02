//! What a table card says, as plain text (`TableNode.vue`, "TN"), so tests need no rasteriser. The
//! drawing in `canvas.rs` uses exactly these values.

use std::collections::HashSet;

use super::model::{Cardinality, DiagramRelationship, DiagramTable};

/// `COLUMN_TYPE_WIDTH` (DC:12): the fixed width of the data-type cell, in scene units.
pub const COLUMN_TYPE_WIDTH: f32 = 112.;
/// `COLUMN_NAME_MAX_CHARS` (DC:14).
pub const COLUMN_NAME_MAX_CHARS: usize = 36;
/// `COLUMN_TYPE_MAX_CHARS` (DC:15).
pub const COLUMN_TYPE_MAX_CHARS: usize = 22;
/// `TABLE_NAME_MAX_CHARS` (DC:16).
pub const TABLE_NAME_MAX_CHARS: usize = 40;

/// `truncateLabel` (TN:49-52): a string whose UTF-16 length is at most `max_chars` is kept; a longer one
/// keeps its first `max(1, max_chars - 1)` UTF-16 units and ends in `…`. JS can cut an astral character
/// in half; a Rust string cannot hold half of one, so the whole character is dropped.
pub fn truncate_label(value: &str, max_chars: usize) -> String {
    let length: usize = value.chars().map(char::len_utf16).sum();
    if length <= max_chars {
        return value.to_string();
    }
    let keep = max_chars.saturating_sub(1).max(1);
    let mut units = 0;
    let mut out = String::new();
    for c in value.chars() {
        units += c.len_utf16();
        if units > keep {
            break;
        }
        out.push(c);
    }
    out.push('…');
    out
}

/// The icon in front of a column name (TN:84-86).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowIcon {
    /// `KeyRound`, amber.
    Pk,
    /// `Link2`, primary.
    Fk,
    /// `Link2`, muted: the column is in a relationship but is neither key.
    Relationship,
    /// An empty 12 px slot.
    None,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RowText {
    /// Truncated at 36.
    pub name: String,
    /// Truncated at 22.
    pub data_type: String,
    pub icon: RowIcon,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CardText {
    /// The schema, only for a multi-schema diagram and a table that has one (TN:77).
    pub schema_line: Option<String>,
    /// The table name truncated at 40.
    pub title: String,
    /// `visibleColumns(table).length`: every column (dropped columns are a P4.6 matter).
    pub count: usize,
    pub rows: Vec<RowText>,
}

/// The columns of `table` that some relationship names (`isRelationshipColumn`, TN:35-41): the table is
/// matched by its id (`schema.name` in a multi-schema diagram) or by its bare name.
fn relationship_columns<'a>(
    table: &DiagramTable,
    relationships: &'a [DiagramRelationship],
    multi_schema: bool,
) -> HashSet<&'a str> {
    let table_id = table.id(multi_schema);
    let mut columns = HashSet::new();
    for rel in relationships {
        if rel.source_table == table_id || rel.source_table == table.name {
            columns.insert(rel.source_column.as_str());
        }
        if rel.target_table == table_id || rel.target_table == table.name {
            columns.insert(rel.target_column.as_str());
        }
    }
    columns
}

/// The text of one card (TN:60-102).
pub fn card_text(table: &DiagramTable, relationships: &[DiagramRelationship], multi_schema: bool) -> CardText {
    let in_relationship = relationship_columns(table, relationships, multi_schema);
    let rows = table
        .columns
        .iter()
        .map(|column| {
            let icon = if column.is_primary_key {
                RowIcon::Pk
            } else if table.foreign_keys.iter().any(|fk| fk.column == column.name) {
                RowIcon::Fk
            } else if in_relationship.contains(column.name.as_str()) {
                RowIcon::Relationship
            } else {
                RowIcon::None
            };
            RowText {
                name: truncate_label(&column.name, COLUMN_NAME_MAX_CHARS),
                data_type: truncate_label(&column.data_type, COLUMN_TYPE_MAX_CHARS),
                icon,
            }
        })
        .collect::<Vec<_>>();
    let schema_line = table.schema.as_deref().filter(|schema| multi_schema && !schema.is_empty()).map(str::to_string);
    CardText { schema_line, title: truncate_label(&table.name, TABLE_NAME_MAX_CHARS), count: rows.len(), rows }
}

/// The two cardinality badges of an edge (RE:134-142): source then target. Vue falls back to `N` and
/// `1` for a relationship without them; every [`DiagramRelationship`] has both.
pub fn badge_text(rel: &DiagramRelationship) -> (Cardinality, Cardinality) {
    (rel.source_cardinality, rel.target_cardinality)
}

/// `1` or `N`, as the badge shows it.
pub fn cardinality_label(cardinality: Cardinality) -> &'static str {
    match cardinality {
        Cardinality::One => "1",
        Cardinality::Many => "N",
    }
}
