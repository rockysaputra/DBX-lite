//! The editor-facing formatter pipeline: what `formatCurrentSql` (`QE:3584-3637`), the format on
//! save of `formattedSqlForSave` (`App.vue:1766-1796`) and the Generate SQL DDL path run around
//! the engine. Everything here is pure or returns an engine future, so the callers apply the
//! result only while their [`super::FormatTicket`] is current (Ruling R4).
//!
//! MongoDB shell and Elasticsearch / Meilisearch request texts have formatters of their own in
//! Vue (`formatMongoShellText`, `detectAndFormatElasticsearchRequests`); they belong to P5, so
//! [`handles_text_of`] is false for those database types and the commands leave the text alone
//! (a row in `docs/gpui/parity-gaps.md`).

use serde_json::Value;

use super::{auto_format, format_for_editing, FormatDialect, FormatError, StructuredFormat};

/// What the editor does with a format request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditFormat {
    /// The text to put in place of the source.
    Formatted(String),
    /// Structured-looking but invalid text: toast `toolbar.formatAutoDetectFailed`, keep the text.
    Unsupported,
}

/// Whether the SQL pipeline (JSON / XML detection, then the SQL formatter) is the right one for
/// the database type: false for MongoDB and the REST-request families (P5).
pub fn handles_text_of(db_type: Option<&str>) -> bool {
    !matches!(db_type, Some("mongodb" | "elasticsearch" | "easysearch" | "meilisearch"))
}

/// `settingsStore.editorSettings.sqlFormatter.tabWidth` (the normalised setting; 2 when absent).
pub fn indent_size(settings: &Value) -> usize {
    settings.get("tabWidth").and_then(Value::as_u64).filter(|n| *n > 0).unwrap_or(2) as usize
}

/// `settingsStore.editorSettings.sqlFormatter.useTabs`.
pub fn use_tabs(settings: &Value) -> bool {
    settings.get("useTabs").and_then(Value::as_bool).unwrap_or(false)
}

/// The `formatCurrentSql` body after the ES / Mongo branches (`QE:3610-3623`): structured
/// detection first, then `formatSqlForEditing`.
pub async fn format_for_editor(
    source: String,
    dialect: FormatDialect,
    settings: Value,
) -> Result<EditFormat, FormatError> {
    let structured = auto_format(source.clone(), indent_size(&settings), use_tabs(&settings)).await?;
    match structured {
        StructuredFormat::Json(text) | StructuredFormat::Xml(text) => Ok(EditFormat::Formatted(text)),
        StructuredFormat::Unsupported(_) => Ok(EditFormat::Unsupported),
        StructuredFormat::Sql => Ok(EditFormat::Formatted(format_for_editing(source, dialect, settings).await?)),
    }
}

/// `formatSqlSnapshotForSave` (`lib/sql/sqlFormatOnSave.ts`): what the save writes and whether the
/// tab text is replaced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SaveFormat {
    /// The text the save writes.
    pub text: String,
    /// `Some(formatted)` when the tab content becomes the formatted text (`applyFormatted`).
    pub apply: Option<String>,
}

/// The decision of `formatSqlSnapshotForSave` once `formatted` is known: a tab edited meanwhile
/// writes its current text and keeps it; otherwise the formatted text is written and, when it
/// differs from the snapshot, applied to the tab.
pub fn save_format(snapshot: &str, current: &str, formatted: &str) -> SaveFormat {
    if current != snapshot {
        return SaveFormat { text: current.to_string(), apply: None };
    }
    SaveFormat { text: formatted.to_string(), apply: (formatted != snapshot).then(|| formatted.to_string()) }
}

/// The formatter settings the editor passes along: the applied `sqlFormatter`, or the defaults.
pub fn applied_settings(view: Option<&crate::settings::editor::EditorSettingsView>) -> Value {
    view.and_then(|view| view.get("sqlFormatter").cloned())
        .unwrap_or_else(|| super::SqlFormatterSettings::default().to_value())
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::executor::block_on;

    fn defaults() -> Value {
        super::super::SqlFormatterSettings::default().to_value()
    }

    #[test]
    fn mongo_and_rest_families_keep_their_own_formatters() {
        assert!(!handles_text_of(Some("mongodb")));
        assert!(!handles_text_of(Some("elasticsearch")));
        assert!(handles_text_of(Some("postgres")));
        assert!(handles_text_of(None));
    }

    #[test]
    fn sql_goes_through_format_for_editing() {
        let out = block_on(format_for_editor("select 1".into(), FormatDialect::Mysql, defaults())).unwrap();
        assert_eq!(out, EditFormat::Formatted("SELECT\n  1".into()));
    }

    #[test]
    fn json_is_pretty_printed_with_the_tab_width() {
        let out = block_on(format_for_editor("{\"a\":1}".into(), FormatDialect::Generic, defaults())).unwrap();
        assert_eq!(out, EditFormat::Formatted("{\n  \"a\": 1\n}".into()));
    }

    #[test]
    fn invalid_structured_text_is_unsupported() {
        let out = block_on(format_for_editor("<a><b></a>".into(), FormatDialect::Generic, defaults())).unwrap();
        assert_eq!(out, EditFormat::Unsupported);
    }

    /// Generate SQL > DDL formats each DDL with `formatSqlForDisplay` (`SidebarTreeRuntimeHost.vue:2107`).
    #[test]
    fn generate_ddl_is_formatted() {
        // Past sql-formatter's `expressionWidth` (50): a shorter column list stays on one line.
        let ddl = "create table t (id int primary key, name varchar(20) not null, created_at timestamp not null default now())";
        let out = block_on(super::super::format_for_display(ddl.into(), FormatDialect::Postgres, defaults())).unwrap();
        assert!(out.starts_with("CREATE TABLE t ("), "{out}");
        assert!(out.lines().count() > 2, "one column per line: {out}");
        // A DDL the formatter cannot parse comes back unchanged (never an error).
        let odd = "create table (((";
        let same = block_on(super::super::format_for_display(odd.into(), FormatDialect::Postgres, defaults())).unwrap();
        assert!(!same.is_empty());
    }

    #[test]
    fn save_format_follows_the_snapshot_rules() {
        // Unchanged tab: the formatted text is written and applied.
        let done = save_format("select 1", "select 1", "SELECT\n  1");
        assert_eq!(done, SaveFormat { text: "SELECT\n  1".into(), apply: Some("SELECT\n  1".into()) });
        // Nothing to change: nothing applied.
        assert_eq!(save_format("x", "x", "x").apply, None);
        // Edited while formatting: the current text is written, nothing applied.
        let raced = save_format("select 1", "select 2", "SELECT\n  1");
        assert_eq!(raced, SaveFormat { text: "select 2".into(), apply: None });
    }
}
