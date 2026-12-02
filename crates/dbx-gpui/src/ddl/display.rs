//! How a DDL text is shown (plan P3.5 Task 2): formatted for display, identifier quotes omitted
//! unless `generateSqlQuoteIdentifiers` is on. The View DDL dialog, the Generate SQL > DDL tab and
//! the object-source dialog share it.

use dbx_core::models::connection::DatabaseType;
use gpui_kit::App;
use serde_json::Value;

use crate::editor::hover_sql::omit_ddl_identifier_quotes;
use crate::settings::editor::EditorSettingsView;
use crate::sql_format::{dialect_for, editing::applied_settings, format_for_display};

/// The two settings a DDL display reads, copied at the start of a load so the load does not touch
/// the app.
#[derive(Clone)]
pub struct DdlDisplaySettings {
    /// `editorSettings.sqlFormatter`: `sql_format::editing::applied_settings(view)`.
    pub formatter: Value,
    /// `editorSettings.generateSqlQuoteIdentifiers`, `true` by default.
    pub quote_identifiers: bool,
}

impl DdlDisplaySettings {
    pub fn read(cx: &App) -> Self {
        let view = cx.try_global::<EditorSettingsView>();
        Self {
            formatter: applied_settings(view),
            quote_identifiers: view
                .and_then(|view| view.get("generateSqlQuoteIdentifiers"))
                .and_then(Value::as_bool)
                .unwrap_or(true),
        }
    }
}

/// The formatter's answer, or `sql` itself when it failed (`formatSqlForDisplay` returns its input on
/// any formatter error, `SF:928`).
pub fn formatted_or_input(result: Result<String, crate::sql_format::FormatError>, sql: String) -> String {
    result.unwrap_or(sql)
}

/// `formatSqlForDisplay(sql, sqlFormatDialectForDbType(db))` (`TSE:349`, `OSD:104`): a formatter
/// failure keeps the input.
pub async fn format_ddl(sql: String, db_type: Option<DatabaseType>, formatter: Value) -> String {
    let result = format_for_display(sql.clone(), dialect_for(db_type), formatter).await;
    formatted_or_input(result, sql)
}

/// `DVD:129-131`: [`format_ddl`], then `omitDdlIdentifierQuotes(formatted, formatDialect)` unless
/// quoting is on.
pub async fn ddl_for_display(ddl: String, db_type: Option<DatabaseType>, settings: DdlDisplaySettings) -> String {
    let formatted = format_ddl(ddl, db_type, settings.formatter).await;
    if settings.quote_identifiers {
        formatted
    } else {
        omit_ddl_identifier_quotes(&formatted, dialect_for(db_type).as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sql_format::FormatError;
    use futures::executor::block_on;

    fn settings(quote_identifiers: bool) -> DdlDisplaySettings {
        DdlDisplaySettings {
            formatter: crate::sql_format::SqlFormatterSettings::default().to_value(),
            quote_identifiers,
        }
    }

    const DDL: &str = "CREATE TABLE \"users\" (\"id\" integer NOT NULL)";

    /// `DVD:131`: the quotes go unless the setting keeps them.
    #[test]
    fn quotes_omitted_unless_setting() {
        let without = block_on(ddl_for_display(DDL.to_string(), Some(DatabaseType::Postgres), settings(false)));
        assert!(!without.contains("\"users\""), "{without}");
        assert!(without.contains("users"), "{without}");
        let with = block_on(ddl_for_display(DDL.to_string(), Some(DatabaseType::Postgres), settings(true)));
        assert!(with.contains("\"users\""), "{with}");
    }

    /// `formatSqlForDisplay` swallows a formatter error: the DDL is shown as it came.
    #[test]
    fn formatter_failure_keeps_ddl() {
        for error in [
            FormatError::TooLarge,
            FormatError::UnsupportedStructured("xml".into()),
            FormatError::Engine("Parse error".into()),
        ] {
            assert_eq!(formatted_or_input(Err(error), DDL.to_string()), DDL);
        }
        assert_eq!(formatted_or_input(Ok("formatted".into()), DDL.to_string()), "formatted");
    }
}
