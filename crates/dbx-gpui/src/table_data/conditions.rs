//! The WHERE / ORDER BY condition inputs of the table-data topbar, without any UI:
//! - the condition history (`lib/dataGrid/dataGridConditionHistory.ts:1-78`), kept in the
//!   `dbx-data-grid-condition-history` setting, per (kind, connection, database, schema, table),
//!   at most 20 entries;
//! - `normalizeWhereInput` (`lib/table/tableSelectSql.ts:296-299`) and `combineWhereInputs`
//!   (`lib/dataGrid/dataGridColumnFilter.ts:167-172`).
//!
//! The fixture `edit-parity.json` (`conditionHistory`, `combineWhere`, `normalizeWhere`) replays
//! them in `tests/edit_parity.rs`.

use std::collections::BTreeMap;

use dbx_core::models::connection::DatabaseType;
use serde_json::{json, Value};

/// `STORAGE_KEY`.
pub const STORAGE_KEY: &str = "dbx-data-grid-condition-history";
/// `MAX_HISTORY_PER_SCOPE`.
pub const MAX_HISTORY_PER_SCOPE: usize = 20;

/// `DataGridConditionHistoryKind`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConditionKind {
    Where,
    OrderBy,
}

impl ConditionKind {
    /// The kind as Vue spells it in the scope key.
    pub fn as_str(self) -> &'static str {
        match self {
            ConditionKind::Where => "where",
            ConditionKind::OrderBy => "orderBy",
        }
    }
}

/// `DataGridConditionHistoryScope`; an empty string stands for Vue's `undefined`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ConditionScope<'a> {
    pub connection_id: &'a str,
    pub database: &'a str,
    pub schema: &'a str,
    pub table: &'a str,
}

/// An owned [`ConditionScope`], for the grid to keep.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OwnedConditionScope {
    pub connection_id: String,
    pub database: String,
    pub schema: String,
    pub table: String,
}

impl OwnedConditionScope {
    pub fn as_scope(&self) -> ConditionScope<'_> {
        ConditionScope {
            connection_id: &self.connection_id,
            database: &self.database,
            schema: &self.schema,
            table: &self.table,
        }
    }
}

/// `dataGridConditionHistoryScopeKey`: the parts joined with `U+0001`.
pub fn history_key(kind: ConditionKind, s: &ConditionScope) -> String {
    [kind.as_str(), s.connection_id, s.database, s.schema, s.table].join("\u{1}")
}

/// JS `String.prototype.trim` (`WhiteSpace` + `LineTerminator`, including the BOM).
fn js_trim(text: &str) -> &str {
    text.trim_matches(|ch: char| ch.is_whitespace() || ch == '\u{FEFF}')
}

/// `normalizeConditionInput`: `(value ?? "").trim().replace(/;+$/, "").trim()`.
pub fn normalize_condition_input(value: &str) -> String {
    js_trim(js_trim(value).trim_end_matches(';')).to_owned()
}

/// `remember`'s list update: the value first, any case-insensitive copy removed, 20 at most.
/// An empty value leaves the list as it is.
pub fn remember(history: &[String], value: &str) -> Vec<String> {
    let normalized = normalize_condition_input(value);
    if normalized.is_empty() {
        return history.to_vec();
    }
    let lower = normalized.to_lowercase();
    let mut next = vec![normalized];
    next.extend(history.iter().filter(|entry| entry.to_lowercase() != lower).cloned());
    next.truncate(MAX_HISTORY_PER_SCOPE);
    next
}

/// The stored history: `{ version: 1, scopes: { <key>: [entries] } }`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ConditionHistory {
    scopes: BTreeMap<String, Vec<String>>,
}

impl ConditionHistory {
    /// `readHistory` over the raw stored text: anything that is not version 1 with a `scopes`
    /// object is an empty history.
    pub fn from_raw(raw: Option<&str>) -> Self {
        match raw.filter(|raw| !raw.is_empty()).map(serde_json::from_str::<Value>) {
            Some(Ok(value)) => Self::from_value(&value),
            _ => Self::default(),
        }
    }

    /// [`Self::from_raw`] over the parsed value (the settings store keeps JSON settings parsed).
    pub fn from_value(value: &Value) -> Self {
        let Some(scopes) = value.get("scopes").and_then(Value::as_object) else { return Self::default() };
        if value.get("version").and_then(Value::as_u64) != Some(1) {
            return Self::default();
        }
        let scopes = scopes
            .iter()
            .map(|(key, entries)| {
                let entries = entries
                    .as_array()
                    .map(|list| list.iter().filter_map(|entry| entry.as_str().map(str::to_owned)).collect())
                    .unwrap_or_default();
                (key.clone(), entries)
            })
            .collect();
        Self { scopes }
    }

    /// `writeHistory`'s value.
    pub fn to_value(&self) -> Value {
        json!({ "version": 1, "scopes": self.scopes })
    }

    /// `loadDataGridConditionHistory`: the entries, filtered by a case-insensitive substring of
    /// the normalised query.
    pub fn load(&self, kind: ConditionKind, scope: &ConditionScope, query: &str) -> Vec<String> {
        let entries = self.scopes.get(&history_key(kind, scope)).map(Vec::as_slice).unwrap_or_default();
        let query = normalize_condition_input(query).to_lowercase();
        entries
            .iter()
            .filter(|entry| query.is_empty() || entry.to_lowercase().contains(&query))
            .take(MAX_HISTORY_PER_SCOPE)
            .cloned()
            .collect()
    }

    /// `rememberDataGridConditionHistory`. Returns the scope's list, and whether anything changed
    /// (an empty value writes nothing).
    pub fn remember(&mut self, kind: ConditionKind, scope: &ConditionScope, value: &str) -> (Vec<String>, bool) {
        if normalize_condition_input(value).is_empty() {
            return (self.load(kind, scope, ""), false);
        }
        let key = history_key(kind, scope);
        let next = remember(self.scopes.get(&key).map(Vec::as_slice).unwrap_or_default(), value);
        self.scopes.insert(key, next.clone());
        (next, true)
    }

    /// `forgetDataGridConditionHistory`: drops the case-insensitive match; an emptied scope is
    /// removed. Returns the scope's list and whether the store was written.
    pub fn forget(&mut self, kind: ConditionKind, scope: &ConditionScope, value: &str) -> (Vec<String>, bool) {
        let normalized = normalize_condition_input(value);
        if normalized.is_empty() {
            return (self.load(kind, scope, ""), false);
        }
        let key = history_key(kind, scope);
        let lower = normalized.to_lowercase();
        let kept: Vec<String> = self
            .scopes
            .get(&key)
            .map(|entries| entries.iter().filter(|entry| entry.to_lowercase() != lower).cloned().collect())
            .unwrap_or_default();
        if kept.is_empty() {
            self.scopes.remove(&key);
        } else {
            self.scopes.insert(key, kept);
        }
        (self.load(kind, scope, ""), true)
    }
}

/// `quoteTableDataIdentifier` (`lib/table/tableSelectSql.ts:95-106`).
///
/// The Postgres-family branch with a connection identifier quote (`quoteGaussDbJdbcIdentifier`)
/// keeps plain lower-case, non-reserved names bare; its reserved-word lists are private to
/// dbx-core, so GPUI quotes every name with the connection's quote there. Same identifier, more
/// quotes in the text (parity-gaps.md); never the dialect's other quote character.
pub fn quote_table_data_identifier(db: Option<DatabaseType>, name: &str, identifier_quote: Option<&str>) -> String {
    let own_quote = matches!(db, Some(DatabaseType::Jdbc))
        || (matches!(
            db,
            Some(
                DatabaseType::Kingbase
                    | DatabaseType::Informix
                    | DatabaseType::Spanner
                    | DatabaseType::Gaussdb
                    | DatabaseType::OpenGauss
                    | DatabaseType::Postgres
            )
        ) && identifier_quote.is_some());
    match identifier_quote {
        Some(quote) if own_quote => {
            if quote.is_empty() {
                name.to_owned()
            } else {
                format!("{quote}{}{quote}", name.replace(quote, &format!("{quote}{quote}")))
            }
        }
        _ => dbx_core::sql_dialect::quote_table_identifier(db, name),
    }
}

/// The ORDER BY clause a database sort puts into the input (`onSort`, `useDataGridActions.ts:
/// 521-524`): `<quoted column> ASC|DESC`, with Neo4j's `n.` prefix. `None` clears it.
pub fn database_sort_order_by(
    db: Option<DatabaseType>,
    column: &str,
    direction: Option<crate::grid::SortDir>,
    identifier_quote: Option<&str>,
) -> Option<String> {
    let direction = direction?;
    let quoted = quote_table_data_identifier(db, column, identifier_quote);
    let column = if db == Some(DatabaseType::Neo4j) { format!("n.{quoted}") } else { quoted };
    let keyword = match direction {
        crate::grid::SortDir::Asc => "ASC",
        crate::grid::SortDir::Desc => "DESC",
    };
    Some(format!("{column} {keyword}"))
}

/// The history in the settings store (`dbx-data-grid-condition-history`).
pub fn stored_history(cx: &gpui_kit::App) -> ConditionHistory {
    cx.try_global::<crate::settings::SettingsStore>()
        .and_then(|store| store.raw(STORAGE_KEY))
        .map(ConditionHistory::from_value)
        .unwrap_or_default()
}

/// `writeHistory`.
pub fn store_history(history: &ConditionHistory, cx: &mut gpui_kit::App) {
    use gpui_kit::BorrowAppContext as _;
    if !cx.has_global::<crate::settings::SettingsStore>() {
        return;
    }
    let value = history.to_value();
    if let Err(error) =
        cx.update_global::<crate::settings::SettingsStore, _>(|store, _| store.set_raw(STORAGE_KEY, value))
    {
        eprintln!("DBX_GPUI condition-history:save {error}");
    }
}

/// `normalizeWhereInput`: trim, drop trailing `;`, trim, drop a leading `WHERE` word, trim.
pub fn normalize_where_input(input: &str) -> String {
    let text = js_trim(js_trim(input).trim_end_matches(';'));
    let mut head = text.chars();
    let word: String = head.by_ref().take(5).collect();
    let boundary = head.next().is_none_or(|ch| !(ch.is_ascii_alphanumeric() || ch == '_'));
    if word.eq_ignore_ascii_case("where") && boundary {
        js_trim(head_rest(text, 5)).to_owned()
    } else {
        text.to_owned()
    }
}

/// `text` without its first `chars` characters.
fn head_rest(text: &str, chars: usize) -> &str {
    text.char_indices().nth(chars).map_or("", |(index, _)| &text[index..])
}

/// `combineWhereInputs`: `(manual) AND (structured)` when both are present, else the one that is.
/// `None` is Vue's `undefined`.
pub fn combine_where_inputs(manual: &str, structured: &str) -> Option<String> {
    let (manual, structured) = (normalize_where_input(manual), normalize_where_input(structured));
    match (manual.is_empty(), structured.is_empty()) {
        (false, false) => Some(format!("({manual}) AND ({structured})")),
        (false, true) => Some(manual),
        (true, false) => Some(structured),
        (true, true) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCOPE: ConditionScope<'static> =
        ConditionScope { connection_id: "c1", database: "app", schema: "public", table: "users" };

    /// Review A4: a database sort quotes with the connection's quote (`useDataGridActions.ts:73`),
    /// never the dialect's other quote: a backtick-style GaussDB gets backticks.
    #[test]
    fn database_sort_uses_the_connection_quote() {
        use crate::grid::SortDir;
        assert_eq!(
            database_sort_order_by(Some(DatabaseType::Gaussdb), "Name", Some(SortDir::Asc), Some("`")).as_deref(),
            Some("`Name` ASC")
        );
        assert_eq!(
            database_sort_order_by(Some(DatabaseType::Spanner), "Name", Some(SortDir::Desc), Some("\"")).as_deref(),
            Some("\"Name\" DESC")
        );
        assert_eq!(
            database_sort_order_by(Some(DatabaseType::Kingbase), "Name", Some(SortDir::Desc), None).as_deref(),
            Some(dbx_core::sql_dialect::quote_table_identifier(Some(DatabaseType::Kingbase), "Name") + " DESC")
                .as_deref()
        );
    }

    #[test]
    fn key_joins_with_u0001() {
        assert_eq!(history_key(ConditionKind::Where, &SCOPE), "where\u{1}c1\u{1}app\u{1}public\u{1}users");
        assert_eq!(history_key(ConditionKind::OrderBy, &ConditionScope::default()), "orderBy\u{1}\u{1}\u{1}\u{1}");
    }

    #[test]
    fn remember_dedupes_newest_first_and_caps() {
        let list: Vec<String> = (0..20).map(|i| format!("c{i}")).collect();
        let next = remember(&list, "  C5;; ");
        assert_eq!(next[0], "C5");
        assert_eq!(next.len(), 20, "the copy of c5 left, so nothing was cut");
        assert!(!next.contains(&"c5".to_string()));
        let next = remember(&list, "new");
        assert_eq!((next.len(), next[0].as_str(), next.last().map(String::as_str)), (20, "new", Some("c18")));
        assert_eq!(remember(&list, " ; "), list);
    }

    #[test]
    fn where_prefix_needs_a_word_boundary() {
        assert_eq!(normalize_where_input("WHERE  id = 1;"), "id = 1");
        assert_eq!(normalize_where_input("wherever = 1"), "wherever = 1");
        assert_eq!(normalize_where_input("where"), "");
        assert_eq!(normalize_where_input("where(a)"), "(a)");
        // JS `\b` knows ASCII word characters only.
        assert_eq!(normalize_where_input("whereé = 1"), "é = 1");
    }

    #[test]
    fn combine_parenthesises_both() {
        assert_eq!(combine_where_inputs("a = 1", "b = 2").as_deref(), Some("(a = 1) AND (b = 2)"));
        assert_eq!(combine_where_inputs("", "WHERE b = 2;").as_deref(), Some("b = 2"));
        assert_eq!(combine_where_inputs("  ", ""), None);
    }

    #[test]
    fn forget_removes_an_emptied_scope() {
        let mut history = ConditionHistory::default();
        history.remember(ConditionKind::Where, &SCOPE, "id = 1");
        let (left, written) = history.forget(ConditionKind::Where, &SCOPE, "ID = 1");
        assert!(left.is_empty() && written);
        assert_eq!(history.to_value(), json!({ "version": 1, "scopes": {} }));
    }

    #[test]
    fn wrong_version_or_garbage_is_empty() {
        assert_eq!(ConditionHistory::from_raw(Some("{not json")), ConditionHistory::default());
        assert_eq!(ConditionHistory::from_raw(Some("{\"version\":2,\"scopes\":{}}")), ConditionHistory::default());
        assert_eq!(ConditionHistory::from_raw(None), ConditionHistory::default());
    }
}
