//! `connectionStore.connectionIdentifierQuote` (`connectionStore.ts:783-802`): the identifier
//! quote every locally built statement of a connection uses (table SELECT, count, filters, grid
//! saves, exports).
//!
//! - A GaussDB connection with a configured quote style (`external_config.gaussdbIdentifierQuoteStyle`
//!   `double` / `backtick`) uses it without asking the server (`gaussdbIdentifierQuoteOverride`).
//! - Kingbase, Spanner, GBase 8s, auto-style GaussDB and some JDBC connections ask the server once
//!   the connection is open (`connectionShouldLoadIdentifierQuote`, `jdbcDialect.ts:109-124`). Vue
//!   awaits that answer inside `connect` (`connectionStore.ts:3924`, `:4181`), before any tab
//!   builds SQL; a failed fetch leaves the quote unknown, and the builders use the dialect default.
//! - Every other connection has no quote (the dialect default).
//!
//! GPUI fetches the answer right before a data tab builds its first page and before a query
//! result becomes editable, and keeps the latest one per connection for synchronous readers.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use dbx_core::models::connection::ConnectionConfig;

use crate::connections::rules::infer_jdbc_dialect;
use crate::services::Services;

/// `GAUSSDB_IDENTIFIER_QUOTE_STYLE_KEY` (`jdbcDialect.ts:12`).
pub const GAUSSDB_IDENTIFIER_QUOTE_STYLE_KEY: &str = "gaussdbIdentifierQuoteStyle";

/// `gaussdbIdentifierQuoteStyle` (`jdbcDialect.ts:130-134`): `double`, `backtick`, else `auto`.
pub fn gaussdb_identifier_quote_style(config: &ConnectionConfig) -> &str {
    let style = config
        .external_config
        .as_ref()
        .and_then(|external| external.as_object())
        .and_then(|external| external.get(GAUSSDB_IDENTIFIER_QUOTE_STYLE_KEY))
        .and_then(|style| style.as_str());
    match style {
        Some("double") => "double",
        Some("backtick") => "backtick",
        _ => "auto",
    }
}

/// `gaussdbIdentifierQuoteOverride` (`jdbcDialect.ts:136-141`).
pub fn gaussdb_identifier_quote_override(config: &ConnectionConfig) -> Option<&'static str> {
    match gaussdb_identifier_quote_style(config) {
        "double" => Some("\""),
        "backtick" => Some("`"),
        _ => None,
    }
}

/// `connectionShouldLoadIdentifierQuote` (`jdbcDialect.ts:109-124`).
pub fn should_load_identifier_quote(config: &ConnectionConfig) -> bool {
    let db_type = config.db_type.as_str();
    if db_type == "gbase" && config.driver_profile.as_deref() == Some("gbase8s") {
        return true;
    }
    if matches!(db_type, "kingbase" | "spanner") {
        return true;
    }
    if gaussdb_identifier_quote_style(config) != "auto" {
        return false;
    }
    if db_type == "gaussdb" {
        return true;
    }
    if db_type != "jdbc" {
        return false;
    }
    // `"jdbc"` is the Phoenix matcher; an unrecognised driver (`undefined`) does not qualify.
    matches!(infer_jdbc_dialect(config), Some("jdbc" | "gaussdb" | "opengauss" | "postgres"))
}

/// The last quote fetched per connection id (`identifierQuotes`).
fn fetched() -> &'static Mutex<HashMap<String, Option<String>>> {
    static FETCHED: OnceLock<Mutex<HashMap<String, Option<String>>>> = OnceLock::new();
    FETCHED.get_or_init(Default::default)
}

/// `connectionIdentifierQuote(connectionId)` (`connectionStore.ts:783-788`), read synchronously:
/// the configured GaussDB style, else the quote fetched for this connection, else none.
pub fn connection_identifier_quote(config: Option<&ConnectionConfig>) -> Option<String> {
    let config = config?;
    if let Some(quote) = gaussdb_identifier_quote_override(config) {
        return Some(quote.to_owned());
    }
    if !should_load_identifier_quote(config) {
        return None;
    }
    fetched().lock().unwrap_or_else(|poisoned| poisoned.into_inner()).get(&config.id).cloned().flatten()
}

/// Records a fetched answer (`refreshConnectionIdentifierQuote`); `None` clears it.
pub fn remember_identifier_quote(connection_id: &str, quote: Option<String>) {
    let mut map = fetched().lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    match quote {
        Some(quote) => {
            map.insert(connection_id.to_owned(), Some(quote));
        }
        None => {
            map.remove(connection_id);
        }
    }
}

/// `refreshConnectionIdentifierQuote` (`connectionStore.ts:797-802`) for an open connection, then
/// [`connection_identifier_quote`]. The server is asked on `services::runtime()` only when the
/// connection needs it; a failure leaves the quote unknown (`.catch(() => undefined)`).
pub async fn resolve_identifier_quote(services: Services, config: Option<ConnectionConfig>) -> Option<String> {
    let config = config?;
    if gaussdb_identifier_quote_override(&config).is_some() || !should_load_identifier_quote(&config) {
        return connection_identifier_quote(Some(&config));
    }
    let state: Arc<dbx_core::connection::AppState> = services.state.clone();
    let id = config.id.clone();
    let answer = match crate::services::runtime() {
        Ok(runtime) => runtime
            .spawn(async move { state.connection_identifier_quote(&id, None).await })
            .await
            .ok()
            .and_then(Result::ok)
            .flatten(),
        Err(_) => None,
    };
    remember_identifier_quote(&config.id, answer);
    connection_identifier_quote(Some(&config))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn config(fields: serde_json::Value) -> ConnectionConfig {
        let mut base =
            json!({ "id": "q1", "name": "n", "host": "127.0.0.1", "port": 1, "username": "u", "password": "" });
        for (key, value) in fields.as_object().unwrap() {
            base[key] = value.clone();
        }
        serde_json::from_value(base).expect("config")
    }

    /// `jdbcDialect.ts:109-141`.
    #[test]
    fn quote_rules_follow_vue() {
        let double =
            config(json!({ "db_type": "gaussdb", "external_config": { "gaussdbIdentifierQuoteStyle": "double" } }));
        let backtick =
            config(json!({ "db_type": "gaussdb", "external_config": { "gaussdbIdentifierQuoteStyle": "backtick" } }));
        let auto = config(json!({ "db_type": "gaussdb" }));
        assert_eq!(gaussdb_identifier_quote_override(&double), Some("\""));
        assert_eq!(gaussdb_identifier_quote_override(&backtick), Some("`"));
        assert_eq!(gaussdb_identifier_quote_override(&auto), None);
        assert!(!should_load_identifier_quote(&double) && !should_load_identifier_quote(&backtick));
        assert!(should_load_identifier_quote(&auto));
        for db_type in ["kingbase", "spanner"] {
            assert!(should_load_identifier_quote(&config(json!({ "db_type": db_type }))), "{db_type}");
        }
        assert!(should_load_identifier_quote(&config(json!({ "db_type": "gbase", "driver_profile": "gbase8s" }))));
        assert!(!should_load_identifier_quote(&config(json!({ "db_type": "gbase" }))));
        for db_type in ["mysql", "postgres", "sqlite", "oracle", "sqlserver"] {
            assert!(!should_load_identifier_quote(&config(json!({ "db_type": db_type }))), "{db_type}");
        }
        let pg_jdbc = config(json!({ "db_type": "jdbc", "connection_string": "jdbc:postgresql://h/db" }));
        assert!(should_load_identifier_quote(&pg_jdbc));
    }

    /// The configured GaussDB style wins over a fetched answer; a connection that needs no fetch
    /// has no quote; a fetched answer is read back until cleared.
    #[test]
    fn synchronous_read_follows_connection_store() {
        let double = config(json!({ "id": "q-double", "db_type": "gaussdb",
            "external_config": { "gaussdbIdentifierQuoteStyle": "double" } }));
        remember_identifier_quote("q-double", Some("`".into()));
        assert_eq!(connection_identifier_quote(Some(&double)).as_deref(), Some("\""));
        let spanner = config(json!({ "id": "q-spanner", "db_type": "spanner" }));
        assert_eq!(connection_identifier_quote(Some(&spanner)), None, "unknown until fetched");
        remember_identifier_quote("q-spanner", Some("\"".into()));
        assert_eq!(connection_identifier_quote(Some(&spanner)).as_deref(), Some("\""));
        remember_identifier_quote("q-spanner", None);
        assert_eq!(connection_identifier_quote(Some(&spanner)), None);
        let mysql = config(json!({ "id": "q-mysql-sync", "db_type": "mysql" }));
        remember_identifier_quote("q-mysql-sync", Some("\"".into()));
        assert_eq!(connection_identifier_quote(Some(&mysql)), None, "MySQL never uses a fetched quote");
        assert_eq!(connection_identifier_quote(None), None);
    }

    // ---- review A4: the builders a data tab uses get the connection's quote ----

    fn table() -> crate::table_data::TableMeta {
        let column = |name: &str, primary: bool| -> dbx_core::db::ColumnInfo {
            serde_json::from_value(json!({
                "name": name, "data_type": "text", "is_nullable": !primary, "column_default": null,
                "is_primary_key": primary, "extra": null, "comment": null, "numeric_precision": null,
                "numeric_scale": null, "character_maximum_length": null,
            }))
            .expect("column")
        };
        crate::table_data::TableMeta {
            catalog: None,
            database: "app".into(),
            schema: Some("Sales".into()),
            table_name: "Items".into(),
            table_type: "TABLE".into(),
            columns: vec![column("ID", true), column("Name", false)],
            indexes: Vec::new(),
            primary_keys: vec!["ID".into()],
        }
    }

    /// The save statements, the page SELECT and the count of a data tab on `config`, built with
    /// `connection_identifier_quote` as the surface does.
    fn statements(config: &ConnectionConfig) -> (String, String, String) {
        use crate::grid::edit::pending::{PendingChanges, RowRef};
        use crate::grid::edit::save_options::build_save_options;
        use crate::table_data::sql::{build_page_sql, PageRequest, TableSelectInput};
        let quote = connection_identifier_quote(Some(config));
        let db = crate::workspace::query_tabs::effective_type(config);
        let meta = table();
        let result: dbx_core::db::QueryResult = serde_json::from_value(json!({
            "columns": ["ID", "Name"], "column_types": ["text", "text"], "rows": [["a", "old"]],
            "affected_rows": 0, "execution_time_ms": 1,
        }))
        .expect("result");
        let result = crate::grid::CompactResult::from(result);
        let mut pending = PendingChanges::default();
        pending.set_cell(RowRef::Source(0), 1, json!("new"), &json!("old"));
        let options = build_save_options(&meta, db, quote.as_deref(), &result, None, &pending);
        let prepared = dbx_core::data_grid_sql::prepare_data_grid_save_for_driver_profile(
            options,
            config.driver_profile.as_deref(),
        );
        assert_eq!(prepared.validation_error, None);
        let save = prepared.statements.join("\n");
        let input = TableSelectInput {
            db_type: db,
            driver_profile: config.driver_profile.as_deref(),
            identifier_quote: quote.as_deref(),
            meta: &meta,
            include_database_name: false,
            where_input: None,
            order_by: None,
        };
        let page = build_page_sql(&input, None, &PageRequest::offset(0, 100));
        let count =
            dbx_core::data_grid_sql::build_data_grid_count_sql(dbx_core::data_grid_sql::DataGridCountSqlOptions {
                database_type: db,
                identifier_quote: quote.clone(),
                catalog: None,
                database: Some(meta.database.clone()),
                schema: meta.schema.clone(),
                table_name: meta.table_name.clone(),
                where_input: None,
                count_hint: None,
            });
        (save, page, count)
    }

    fn assert_quoted(config: &ConnectionConfig, quote: char, wrong: char) {
        let (save, page, count) = statements(config);
        let name = format!("{quote}Name{quote}");
        let items = format!("{quote}Items{quote}");
        let wrong_items = format!("{wrong}Items{wrong}");
        assert!(save.contains(&name) && save.contains(&items), "{}: {save}", config.db_type.as_str());
        assert!(save.contains(&format!("{quote}ID{quote}")), "the WHERE key: {save}");
        assert!(!save.contains(&wrong_items) && !save.contains(&format!("{wrong}Name{wrong}")), "{save}");
        assert!(page.contains(&items) && !page.contains(&wrong_items), "{}: {page}", config.db_type.as_str());
        assert!(count.contains(&items) && !count.contains(&wrong_items), "{}: {count}", config.db_type.as_str());
    }

    /// GaussDB with a configured style: no fetch, the style's quote everywhere.
    #[test]
    fn gaussdb_configured_style_quotes_saves() {
        let backtick = config(json!({ "id": "a4-gauss-b", "db_type": "gaussdb",
            "external_config": { "gaussdbIdentifierQuoteStyle": "backtick" } }));
        assert_quoted(&backtick, '`', '"');
        let double = config(json!({ "id": "a4-gauss-d", "db_type": "gaussdb",
            "external_config": { "gaussdbIdentifierQuoteStyle": "double" } }));
        assert_quoted(&double, '"', '`');
    }

    /// Spanner on a PostgreSQL-dialect database: the fetched `"` replaces GoogleSQL's backticks.
    #[test]
    fn spanner_fetched_quote_quotes_saves() {
        let spanner = config(json!({ "id": "a4-spanner", "db_type": "spanner" }));
        remember_identifier_quote("a4-spanner", Some("\"".into()));
        assert_quoted(&spanner, '"', '`');
    }

    /// Kingbase (MySQL-compatible mode reports a backtick), GBase 8s and a PostgreSQL JDBC
    /// connection: the fetched quote.
    #[test]
    fn fetched_quote_profiles_quote_saves() {
        let kingbase = config(json!({ "id": "a4-kingbase", "db_type": "kingbase" }));
        remember_identifier_quote("a4-kingbase", Some("`".into()));
        assert_quoted(&kingbase, '`', '"');
        let gbase8s = config(json!({ "id": "a4-gbase8s", "db_type": "gbase", "driver_profile": "gbase8s" }));
        remember_identifier_quote("a4-gbase8s", Some("\"".into()));
        assert_quoted(&gbase8s, '"', '`');
        let jdbc = config(json!({ "id": "a4-jdbc", "db_type": "jdbc", "connection_string": "jdbc:postgresql://h/db" }));
        remember_identifier_quote("a4-jdbc", Some("`".into()));
        assert_quoted(&jdbc, '`', '"');
    }
}
