//! Field lineage analysis (`lib/diagram/fieldLineage.ts`, `FL`) and the dialog's pure helpers
//! (`FieldLineageDialog.vue`, `FLD`): which foreign keys, views, history statements and same-name
//! columns relate to one field, and how the dialog ranks, filters and labels them.
//!
//! Pure: no GPUI types. Text is compared the way JavaScript does (`toLowerCase`, UTF-16 indexes), so
//! the output replays `tests/fixtures/lineage-parity.json` byte for byte.

use dbx_core::types::ForeignKeyInfo;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Confidence {
    Certain,
    Likely,
    Possible,
}

impl Confidence {
    pub const ALL: [Confidence; 3] = [Confidence::Certain, Confidence::Likely, Confidence::Possible];

    /// The i18n key of its name (`lineage.certain`, ...), also the badge text.
    pub fn label_key(self) -> &'static str {
        match self {
            Confidence::Certain => "lineage.certain",
            Confidence::Likely => "lineage.likely",
            Confidence::Possible => "lineage.possible",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineageKind {
    ForeignKey,
    ViewReference,
    HistoryReference,
    SameName,
}

impl LineageKind {
    /// `t(`lineage.kind.${item.kind}`)` (`FLD:222-224`).
    pub fn label_key(self) -> &'static str {
        match self {
            LineageKind::ForeignKey => "lineage.kind.foreignKey",
            LineageKind::ViewReference => "lineage.kind.viewReference",
            LineageKind::HistoryReference => "lineage.kind.historyReference",
            LineageKind::SameName => "lineage.kind.sameName",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Incoming,
    Outgoing,
    Reference,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LineageTarget {
    pub schema: Option<String>,
    pub table: String,
    pub column: String,
}

#[derive(Clone, Debug)]
pub struct LineageTable {
    pub schema: Option<String>,
    pub name: String,
    pub columns: Vec<String>,
    pub foreign_keys: Vec<ForeignKeyInfo>,
}

#[derive(Clone, Debug)]
pub struct LineageView {
    pub schema: Option<String>,
    pub name: String,
    pub ddl: String,
}

#[derive(Clone, Debug)]
pub struct LineageHistory {
    pub id: String,
    pub sql: String,
    pub executed_at: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct LineageItem {
    pub id: String,
    pub kind: LineageKind,
    pub confidence: Confidence,
    pub direction: Direction,
    pub title: String,
    pub description: String,
    pub schema: Option<String>,
    pub table: Option<String>,
    pub column: Option<String>,
    pub sql_snippet: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct LineageResult {
    pub target: LineageTarget,
    pub items: Vec<LineageItem>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LineageCounts {
    pub certain: usize,
    pub likely: usize,
    pub possible: usize,
}

/// Matching histories kept (`FL:131`).
const HISTORY_LIMIT: usize = 20;
/// Same-name items kept (`FL:165`).
const SAME_NAME_LIMIT: usize = 40;

/// `analyzeFieldLineage` (`FL:50-55`): foreign keys, views, histories, then same-name columns.
pub fn analyze_field_lineage(
    target: &LineageTarget,
    tables: &[LineageTable],
    views: &[LineageView],
    histories: &[LineageHistory],
) -> LineageResult {
    let mut items = foreign_key_lineage(target, tables);
    items.extend(view_lineage(target, views));
    items.extend(history_lineage(target, histories));
    items.extend(same_name_lineage(target, tables));
    LineageResult { target: target.clone(), items }
}

/// `summarizeLineageCounts` (`FL:57-63`).
pub fn summarize_lineage_counts(items: &[LineageItem]) -> LineageCounts {
    let count = |confidence| items.iter().filter(|item| item.confidence == confidence).count();
    LineageCounts {
        certain: count(Confidence::Certain),
        likely: count(Confidence::Likely),
        possible: count(Confidence::Possible),
    }
}

/// JavaScript `\w` or `$`: ASCII letters and digits, `_` and `$`.
fn is_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '$'
}

fn contains_chars(haystack: &[char], needle: &[char]) -> bool {
    needle.is_empty() || haystack.windows(needle.len()).any(|window| window == needle)
}

/// `identifierInSql` (`FL:65-70`): the case-insensitive regex
/// `"id"|`id`|\[id\]|(?:^|[^\w$])id(?![\w$])`, scanned by hand (no lookahead in the regex crate).
/// The identifier is literal text, not a pattern.
pub fn identifier_in_sql(sql: &str, identifier: &str) -> bool {
    let sql: Vec<char> = sql.to_lowercase().chars().collect();
    let id: Vec<char> = identifier.to_lowercase().chars().collect();
    for (open, close) in [('"', '"'), ('`', '`'), ('[', ']')] {
        let mut quoted = Vec::with_capacity(id.len() + 2);
        quoted.push(open);
        quoted.extend_from_slice(&id);
        quoted.push(close);
        if contains_chars(&sql, &quoted) {
            return true;
        }
    }
    let n = id.len();
    (0..=sql.len().saturating_sub(n)).any(|start| {
        start + n <= sql.len()
            && sql[start..start + n] == id[..]
            && (start == 0 || !is_word(sql[start - 1]))
            && (start + n == sql.len() || !is_word(sql[start + n]))
    })
}

/// `snippetAround` (`FL:188-196`), over UTF-16 units as JavaScript indexes. The index comes from the
/// lower-cased text and slices the original (as Vue does, which only matters where lower-casing
/// changes the length). A slice that splits a surrogate pair is converted back lossy.
pub fn snippet_around(sql: &str, needle: &str) -> String {
    let units: Vec<u16> = sql.encode_utf16().collect();
    let lowered: Vec<u16> = sql.to_lowercase().encode_utf16().collect();
    let needle_units: Vec<u16> = needle.encode_utf16().collect();
    let needle_lowered: Vec<u16> = needle.to_lowercase().encode_utf16().collect();
    let index = if needle_lowered.is_empty() {
        Some(0)
    } else {
        lowered.windows(needle_lowered.len()).position(|window| window == needle_lowered.as_slice())
    };
    let Some(index) = index else {
        return String::from_utf16_lossy(&units[..units.len().min(180)]);
    };
    let start = index.saturating_sub(80);
    let end = units.len().min(index + needle_units.len() + 80);
    let start = start.min(end);
    let prefix = if start > 0 { "..." } else { "" };
    let suffix = if end < units.len() { "..." } else { "" };
    format!("{prefix}{}{suffix}", String::from_utf16_lossy(&units[start..end]))
}

/// `normalizeIdentifier` (`FL:184-186`): `replace(/^[`"[]|[`"\]]$/g, "")` strips one leading and one
/// trailing quote character, then lower-cases.
fn normalize_identifier(value: Option<&str>) -> String {
    let chars: Vec<char> = value.unwrap_or("").chars().collect();
    let mut from = 0;
    if chars.first().is_some_and(|c| matches!(c, '`' | '"' | '[')) {
        from = 1;
    }
    let mut to = chars.len();
    // With the global flag the trailing match can only start after the leading one.
    if to > from && chars.last().is_some_and(|c| matches!(c, '`' | '"' | ']')) {
        to -= 1;
    }
    chars[from..to].iter().collect::<String>().to_lowercase()
}

fn same_identifier(left: Option<&str>, right: Option<&str>) -> bool {
    normalize_identifier(left) == normalize_identifier(right)
}

fn foreign_key_lineage(target: &LineageTarget, tables: &[LineageTable]) -> Vec<LineageItem> {
    let mut items = Vec::new();
    for table in tables {
        let schema = table.schema.as_deref().unwrap_or("");
        for fk in &table.foreign_keys {
            let table_matches = same_identifier(Some(&table.name), Some(&target.table))
                && same_identifier(table.schema.as_deref(), target.schema.as_deref());
            if table_matches && same_identifier(Some(&fk.column), Some(&target.column)) {
                items.push(LineageItem {
                    id: format!("fk-out:{schema}:{}:{}:{}", table.name, fk.name, fk.column),
                    kind: LineageKind::ForeignKey,
                    confidence: Confidence::Certain,
                    direction: Direction::Outgoing,
                    title: format!("{}.{} -> {}.{}", table.name, fk.column, fk.ref_table, fk.ref_column),
                    description: format!("Foreign key {} references {}.{}.", fk.name, fk.ref_table, fk.ref_column),
                    schema: table.schema.clone(),
                    table: Some(fk.ref_table.clone()),
                    column: Some(fk.ref_column.clone()),
                    sql_snippet: None,
                });
            }
            if same_identifier(Some(&fk.ref_table), Some(&target.table))
                && same_identifier(Some(&fk.ref_column), Some(&target.column))
            {
                items.push(LineageItem {
                    id: format!("fk-in:{schema}:{}:{}:{}", table.name, fk.name, fk.column),
                    kind: LineageKind::ForeignKey,
                    confidence: Confidence::Certain,
                    direction: Direction::Incoming,
                    title: format!("{}.{} -> {}.{}", table.name, fk.column, target.table, target.column),
                    description: format!("Foreign key {} points to this field.", fk.name),
                    schema: table.schema.clone(),
                    table: Some(table.name.clone()),
                    column: Some(fk.column.clone()),
                    sql_snippet: None,
                });
            }
        }
    }
    items
}

fn view_lineage(target: &LineageTarget, views: &[LineageView]) -> Vec<LineageItem> {
    views
        .iter()
        .filter(|view| identifier_in_sql(&view.ddl, &target.column))
        .map(|view| {
            let likely = identifier_in_sql(&view.ddl, &target.table);
            LineageItem {
                id: format!("view:{}:{}", view.schema.as_deref().unwrap_or(""), view.name),
                kind: LineageKind::ViewReference,
                confidence: if likely { Confidence::Likely } else { Confidence::Possible },
                direction: Direction::Reference,
                title: format!("{} references {}", view.name, target.column),
                description: if likely {
                    format!("View definition mentions both {} and {}.", target.table, target.column)
                } else {
                    format!("View definition mentions {}.", target.column)
                },
                schema: view.schema.clone(),
                table: Some(view.name.clone()),
                column: None,
                sql_snippet: Some(snippet_around(&view.ddl, &target.column)),
            }
        })
        .collect()
}

fn history_lineage(target: &LineageTarget, histories: &[LineageHistory]) -> Vec<LineageItem> {
    histories
        .iter()
        .filter(|entry| identifier_in_sql(&entry.sql, &target.column))
        .take(HISTORY_LIMIT)
        .map(|entry| {
            let likely = identifier_in_sql(&entry.sql, &target.table);
            LineageItem {
                id: format!("history:{}", entry.id),
                kind: LineageKind::HistoryReference,
                confidence: if likely { Confidence::Likely } else { Confidence::Possible },
                direction: Direction::Reference,
                title: if likely {
                    "Query history references table and field"
                } else {
                    "Query history references field"
                }
                .to_string(),
                // JavaScript truthiness: an empty `executed_at` is the fallback text too.
                description: match entry.executed_at.as_deref().filter(|at| !at.is_empty()) {
                    Some(at) => format!("Executed at {at}."),
                    None => "Found in query history.".to_string(),
                },
                schema: None,
                table: None,
                column: None,
                sql_snippet: Some(snippet_around(&entry.sql, &target.column)),
            }
        })
        .collect()
}

fn same_name_lineage(target: &LineageTarget, tables: &[LineageTable]) -> Vec<LineageItem> {
    let mut items = Vec::new();
    for table in tables {
        if same_identifier(Some(&table.name), Some(&target.table))
            && same_identifier(table.schema.as_deref(), target.schema.as_deref())
        {
            continue;
        }
        for column in &table.columns {
            if !same_identifier(Some(column), Some(&target.column)) {
                continue;
            }
            items.push(LineageItem {
                id: format!("same:{}:{}:{column}", table.schema.as_deref().unwrap_or(""), table.name),
                kind: LineageKind::SameName,
                confidence: Confidence::Possible,
                direction: Direction::Reference,
                title: format!("{}.{column}", table.name),
                description: "Another field has the same name. This is a possible semantic relationship, not a verified dependency."
                    .to_string(),
                schema: table.schema.clone(),
                table: Some(table.name.clone()),
                column: Some(column.clone()),
                sql_snippet: None,
            });
        }
    }
    items.truncate(SAME_NAME_LIMIT);
    items
}

// ---------------------------------------------------------------------------------------------
// The dialog's helpers
// ---------------------------------------------------------------------------------------------

/// `itemRank` (`FLD:216-220`): the confidence tier (0, 10, 20) plus the kind (0..3).
pub fn item_rank(item: &LineageItem) -> u32 {
    let confidence = match item.confidence {
        Confidence::Certain => 0,
        Confidence::Likely => 10,
        Confidence::Possible => 20,
    };
    let kind = match item.kind {
        LineageKind::ForeignKey => 0,
        LineageKind::ViewReference => 1,
        LineageKind::HistoryReference => 2,
        LineageKind::SameName => 3,
    };
    confidence + kind
}

/// The `filteredItems` computed (`FLD:77-90`): the confidence filter, the case-insensitive search over
/// the title, schema, table, column, snippet, kind label and description, then a stable sort by rank.
/// `query` is trimmed here, as `searchText.value.trim()`.
pub fn filter_items(
    items: &[LineageItem],
    filter: Option<Confidence>,
    query: &str,
    kind_label: &dyn Fn(LineageKind) -> String,
    description: &dyn Fn(&LineageItem) -> String,
) -> Vec<LineageItem> {
    let query = query.trim().to_lowercase();
    let mut shown: Vec<LineageItem> = items
        .iter()
        .filter(|item| filter.is_none_or(|filter| item.confidence == filter))
        .filter(|item| {
            if query.is_empty() {
                return true;
            }
            let fields = [
                Some(item.title.clone()),
                item.schema.clone(),
                item.table.clone(),
                item.column.clone(),
                item.sql_snippet.clone(),
                Some(kind_label(item.kind)),
                Some(description(item)),
            ];
            fields.iter().flatten().any(|value| value.to_lowercase().contains(&query))
        })
        .cloned()
        .collect();
    shown.sort_by_key(item_rank);
    shown
}

/// `itemPrimaryLabel` (`FLD:226-231`): "Query History" for a history item, else `table.column`,
/// `table.<field>`, or the title. An empty string is falsy, as in JavaScript.
pub fn primary_label(item: &LineageItem, prefill_column: &str, query_history_label: &str) -> String {
    if item.kind == LineageKind::HistoryReference {
        return query_history_label.to_string();
    }
    let table = item.table.as_deref().filter(|table| !table.is_empty());
    let column = item.column.as_deref().filter(|column| !column.is_empty());
    match (table, column) {
        (Some(table), Some(column)) => format!("{table}.{column}"),
        (Some(table), None) => format!("{table}.{prefill_column}"),
        _ => item.title.clone(),
    }
}

/// `itemDescription` (`FLD:233-249`): the i18n key and, for a foreign key, the `{target}` argument
/// (`table.column`; JavaScript prints a missing part as `undefined`).
pub fn description_key(item: &LineageItem) -> (&'static str, Option<String>) {
    match item.kind {
        LineageKind::ForeignKey => {
            let target = format!(
                "{}.{}",
                item.table.as_deref().unwrap_or("undefined"),
                item.column.as_deref().unwrap_or("undefined")
            );
            let key = if item.direction == Direction::Incoming {
                "lineage.description.foreignKeyIncoming"
            } else {
                "lineage.description.foreignKeyOutgoing"
            };
            (key, Some(target))
        }
        LineageKind::ViewReference => (
            if item.confidence == Confidence::Likely {
                "lineage.description.viewLikely"
            } else {
                "lineage.description.viewPossible"
            },
            None,
        ),
        LineageKind::HistoryReference => (
            if item.confidence == Confidence::Likely {
                "lineage.description.historyLikely"
            } else {
                "lineage.description.historyPossible"
            },
            None,
        ),
        LineageKind::SameName => ("lineage.description.sameName", None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(kind: LineageKind, confidence: Confidence) -> LineageItem {
        LineageItem {
            id: format!("{kind:?}{confidence:?}"),
            kind,
            confidence,
            direction: Direction::Reference,
            title: "t".into(),
            description: String::new(),
            schema: None,
            table: None,
            column: None,
            sql_snippet: None,
        }
    }

    /// `fieldLineage.spec.ts`.
    #[test]
    fn identifier_in_sql_spec_cases() {
        for sql in ["customer_id = 1", "SELECT account.customer_id", "SELECT (CUSTOMER_ID)"] {
            assert!(identifier_in_sql(sql, "customer_id"), "{sql}");
        }
        for sql in [
            "SELECT customer_identifier",
            "SELECT archived_customer_id",
            "SELECT customer_id_v2",
            "SELECT $customer_id",
        ] {
            assert!(!identifier_in_sql(sql, "customer_id"), "{sql}");
        }
        for sql in ["SELECT \"customer_id\"", "SELECT `customer_id`", "SELECT [customer_id]"] {
            assert!(identifier_in_sql(sql, "customer_id"), "{sql}");
        }
    }

    #[test]
    fn identifier_is_literal_text() {
        assert!(identifier_in_sql("SELECT a.b FROM t", "a.b"));
        assert!(!identifier_in_sql("SELECT axb FROM t", "a.b"));
        assert!(identifier_in_sql("x (a+b) y", "a+b"));
        assert!(identifier_in_sql("SELECT x\"customer_id\"y", "customer_id"));
    }

    /// `snippetAround`: a window of 80 units each side, `...` only where text was cut.
    #[test]
    fn snippet_windows() {
        assert_eq!(snippet_around("customer_id FROM orders", "customer_id"), "customer_id FROM orders");
        let sql = format!("{}customer_id{}", "x".repeat(81), "y".repeat(81));
        let out = snippet_around(&sql, "customer_id");
        assert!(out.starts_with("...") && out.ends_with("..."));
        assert_eq!(out.len(), 3 + 80 + 11 + 80 + 3);
        assert_eq!(snippet_around(&"x".repeat(300), "customer_id").len(), 180);
        assert_eq!(snippet_around("naïve 😀 customer_id", "customer_id"), "naïve 😀 customer_id");
    }

    #[test]
    fn normalize_strips_one_quote_each_side() {
        assert_eq!(normalize_identifier(Some("\"Public\"")), "public");
        assert_eq!(normalize_identifier(Some("[Id]")), "id");
        assert_eq!(normalize_identifier(Some("`a`b`")), "a`b");
        assert_eq!(normalize_identifier(Some("\"")), "");
        assert_eq!(normalize_identifier(Some("]")), "");
        assert_eq!(normalize_identifier(None), "");
    }

    #[test]
    fn rank_orders_certain_foreign_key_first_and_possible_same_name_last() {
        let first = item(LineageKind::ForeignKey, Confidence::Certain);
        let last = item(LineageKind::SameName, Confidence::Possible);
        assert_eq!((item_rank(&first), item_rank(&last)), (0, 23));
        assert_eq!(item_rank(&item(LineageKind::HistoryReference, Confidence::Likely)), 12);
    }

    #[test]
    fn primary_label_falls_back_like_vue() {
        let mut it = item(LineageKind::SameName, Confidence::Possible);
        assert_eq!(primary_label(&it, "id", "Query History"), "t");
        it.table = Some("orders".into());
        assert_eq!(primary_label(&it, "id", "Query History"), "orders.id");
        it.column = Some("customer_id".into());
        assert_eq!(primary_label(&it, "id", "Query History"), "orders.customer_id");
        it.kind = LineageKind::HistoryReference;
        assert_eq!(primary_label(&it, "id", "Query History"), "Query History");
    }
}
