//! The SQL of a table-data page.
//!
//! - [`table_select_options`]: the options Vue hands to `buildTableSelectSql` (`buildTableSql`,
//!   `useDataGridActions.ts:105-134`; the open flow, `useSidebarDataOpenRuntime.ts:347-367`). The
//!   Vue wrapper (`lib/table/tableSelectSql.ts:301`) only special-cases VictoriaMetrics, which
//!   dbx-core handles itself, so [`build_page_sql`] calls
//!   `build_table_data_select_sql_with_database` directly.
//! - Keyset paging (owner decision, 2026-11-07): when the table's primary key is known and there
//!   is no custom ORDER BY, pages are ordered by the key and Next / Previous seek from the
//!   last / first key of the page on screen instead of skipping rows with OFFSET. Vue's table
//!   SELECT has no ORDER BY (except InfluxDB and Impala, which never take this path), so keyset
//!   adds `ORDER BY <pk>`: the accepted difference (`docs/gpui/parity-gaps.md`, "Editing").
//!   Every other case is Vue's LIMIT/OFFSET SQL unchanged.
//!
//! Identifiers go through `quote_table_identifier`, values through `format_grid_sql_literal`
//! (dbx-core's dialect helpers); nothing a user typed is concatenated unescaped except the WHERE
//! and ORDER BY inputs, which Vue also passes through as SQL.

use dbx_core::data_grid_sql::{format_grid_sql_literal, DataGridColumnInfo};
use dbx_core::db::ColumnInfo;
use dbx_core::models::connection::DatabaseType;
use dbx_core::sql_dialect::{
    build_table_data_select_sql_with_database, normalize_where_input, quote_table_identifier,
    TableDataSelectSqlOptions, DBX_LARGE_VALUE_BYTES_COLUMN_PREFIX, DBX_NEO4J_ELEMENT_ID_COLUMN, DBX_ROWID_COLUMN,
};
use serde_json::Value;

use super::capabilities::should_include_synthetic_row_id;
use super::meta::TableMeta;

/// `TABLE_DATA_RESULT_MAX_BYTES` (`lib/dataGrid/dataGridLargeValues.ts:4`): sent for MySQL and
/// PostgreSQL data tabs (`QS:6485-6491`).
pub const TABLE_DATA_RESULT_MAX_BYTES: usize = 32 * 1024 * 1024;
const TABLE_DATA_CELL_PREVIEW_MIN_SIZE: usize = 1;
const TABLE_DATA_CELL_PREVIEW_SIZE: usize = 8 * 1024;
const TABLE_DATA_PREVIEW_CONTENT_MAX_BYTES: usize = 24 * 1024 * 1024;
const TABLE_DATA_TEXT_SERIALIZED_BYTES_PER_CHARACTER: usize = 6;

/// Whether the server-side large-value preview (`tableDataLargeValuePreviewOptions`) is sent.
/// Off: the grid has no truncated-cell marker, no lazy full-value load and no edit guard for a
/// truncated cell yet, so a preview would silently show and copy cut values. The options are
/// still computed (and replayed against Vue); see the parity-gaps row "Large value preview".
pub const LARGE_VALUE_PREVIEW_ENABLED: bool = false;

/// The alias of the derived table that flips a backwards keyset page into ascending order.
const KEYSET_PAGE_ALIAS: &str = "dbx_keyset";

/// What a table-data SELECT is built from.
#[derive(Clone, Copy, Debug)]
pub struct TableSelectInput<'a> {
    /// `effectiveDatabaseTypeForConnection`.
    pub db_type: Option<DatabaseType>,
    pub driver_profile: Option<&'a str>,
    /// `connectionStore.connectionIdentifierQuote(connectionId)`.
    pub identifier_quote: Option<&'a str>,
    /// The tab's `tableMeta` (real columns, or none yet).
    pub meta: &'a TableMeta,
    /// `generateSqlIncludeDatabaseName`.
    pub include_database_name: bool,
    /// The WHERE input (`tab.whereInput`).
    pub where_input: Option<&'a str>,
    /// The ORDER BY input (`tab.orderByInput`, or a database sort).
    pub order_by: Option<&'a str>,
}

/// `previewSizeForColumnCount` (`dataGridLargeValues.ts:155-158`).
fn preview_size_for_column_count(page_size: Option<usize>, preview_columns: usize) -> usize {
    let budget = TABLE_DATA_PREVIEW_CONTENT_MAX_BYTES
        / page_size.unwrap_or(1).max(1)
        / preview_columns.max(1)
        / TABLE_DATA_TEXT_SERIALIZED_BYTES_PER_CHARACTER;
    budget.clamp(TABLE_DATA_CELL_PREVIEW_MIN_SIZE, TABLE_DATA_CELL_PREVIEW_SIZE)
}

fn normalized_data_type_base(data_type: &str) -> String {
    data_type.trim().split(['(', '[']).next().unwrap_or_default().trim().to_lowercase()
}

/// `/\(\s*(\d+)/`.
fn declared_data_type_length(data_type: &str) -> Option<usize> {
    let after = data_type.split_once('(')?.1.trim_start();
    let digits: String = after.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

fn mysql_column_needs_large_value_preview(column: &ColumnInfo, preview_size: usize) -> bool {
    let base = normalized_data_type_base(&column.data_type);
    if matches!(base.as_str(), "blob" | "mediumblob" | "longblob" | "text" | "mediumtext" | "longtext" | "json") {
        return true;
    }
    if base != "varchar" && base != "varbinary" {
        return false;
    }
    declared_data_type_length(&column.data_type).unwrap_or(0) > preview_size
}

/// `mysqlPreviewBudget` (`dataGridLargeValues.ts:160-171`).
fn mysql_preview_budget(columns: &[ColumnInfo], keys: &[String], page_size: Option<usize>) -> Option<(usize, usize)> {
    let mut count = 1;
    let mut size = preview_size_for_column_count(page_size, count);
    loop {
        let next_count = columns
            .iter()
            .filter(|column| !keys.contains(&column.name.to_lowercase()))
            .filter(|column| mysql_column_needs_large_value_preview(column, size))
            .count();
        if next_count == 0 {
            return None;
        }
        let next_size = preview_size_for_column_count(page_size, next_count);
        if next_count == count && next_size == size {
            return Some((next_count, next_size));
        }
        count = next_count;
        size = next_size;
    }
}

/// `canUseTableDataLargeValuePreview` (`dataGridLargeValues.ts:177-179`).
pub fn can_use_large_value_preview(db: Option<DatabaseType>, columns: &[ColumnInfo], primary_keys: &[String]) -> bool {
    matches!(db, Some(DatabaseType::Mysql | DatabaseType::Postgres))
        && !columns.is_empty()
        && !primary_keys.is_empty()
        && !columns.iter().any(|column| column.name.to_uppercase().starts_with(DBX_LARGE_VALUE_BYTES_COLUMN_PREFIX))
}

/// `tableDataLargeValuePreviewOptions` (`dataGridLargeValues.ts:181-191`): the column types and
/// the preview size, or `None` (Vue's `{}`).
pub fn large_value_preview_options(
    db: Option<DatabaseType>,
    columns: &[ColumnInfo],
    primary_keys: &[String],
    page_size: Option<usize>,
) -> Option<(Vec<String>, usize)> {
    if !can_use_large_value_preview(db, columns, primary_keys) {
        return None;
    }
    let keys: Vec<String> = primary_keys.iter().map(|key| key.to_lowercase()).collect();
    let mysql = (db == Some(DatabaseType::Mysql)).then(|| mysql_preview_budget(columns, &keys, page_size));
    let preview_columns = match mysql {
        Some(budget) => budget.map_or(0, |(count, _)| count),
        None => columns.iter().filter(|column| !keys.contains(&column.name.to_lowercase())).count(),
    };
    if preview_columns == 0 {
        return None;
    }
    let size = match mysql.flatten() {
        Some((_, size)) => size,
        None => preview_size_for_column_count(page_size, preview_columns),
    };
    Some((columns.iter().map(|column| column.data_type.clone()).collect(), size))
}

/// The `buildTableSelectSql` options of one page (`buildTableSql`, `UA:105-134`): the columns only
/// with real metadata (else `SELECT *`), the synthetic row id when the table needs one, the
/// time-series default window, and the page. `large_value_preview` adds the preview options
/// (Vue always does; see [`LARGE_VALUE_PREVIEW_ENABLED`]).
pub fn table_select_options(
    input: &TableSelectInput,
    limit: usize,
    offset: usize,
    large_value_preview: bool,
) -> TableDataSelectSqlOptions {
    let meta = input.meta;
    let primary_keys = meta.primary_keys.clone();
    let columns: Vec<String> = meta.columns.iter().map(|column| column.name.clone()).collect();
    let preview = large_value_preview
        .then(|| large_value_preview_options(input.db_type, &meta.columns, &primary_keys, Some(limit)))
        .flatten();
    let (column_types, large_value_preview_size) = match preview {
        Some((types, size)) => (types, Some(size)),
        None => (Vec::new(), None),
    };
    TableDataSelectSqlOptions {
        database_type: input.db_type,
        driver_profile: input.driver_profile.map(str::to_owned),
        identifier_quote: input.identifier_quote.map(str::to_owned),
        schema: meta.schema.clone(),
        table_name: meta.table_name.clone(),
        catalog: meta.catalog.clone(),
        database: Some(meta.database.clone()),
        table_type: meta.table_type().map(str::to_owned),
        include_row_id: should_include_synthetic_row_id(input.db_type, &primary_keys, meta.table_type()),
        primary_keys,
        columns,
        column_types,
        large_value_preview_size,
        fallback_order_columns: Vec::new(),
        order_by: input.order_by.map(str::to_owned),
        limit: Some(limit),
        offset: Some(offset),
        use_driver_row_offset: false,
        where_input: input.where_input.map(str::to_owned),
        inject_default_time_series_where: true,
    }
}

// ---------------------------------------------------------------------------------------------
// Keyset paging
// ---------------------------------------------------------------------------------------------

/// The primary key a table pages by, with the column metadata its values are rendered with.
#[derive(Clone, Debug)]
pub struct KeysetKey {
    pub columns: Vec<String>,
    pub infos: Vec<DataGridColumnInfo>,
}

/// The databases with a reliable keyset form: a `LIMIT`/`TOP`/`ROWNUM` first page that keeps
/// an `ORDER BY`, and a derived table to flip a backwards page.
fn keyset_dialect(db: Option<DatabaseType>) -> bool {
    matches!(
        db,
        Some(
            DatabaseType::Mysql
                | DatabaseType::Postgres
                | DatabaseType::Sqlite
                | DatabaseType::SqlServer
                | DatabaseType::Oracle
        )
    )
}

/// Whether the dialect compares row values (`(a, b) > (1, 2)`). SQL Server and Oracle do not,
/// so they get the expanded `OR` form.
pub fn supports_row_value_comparison(db: Option<DatabaseType>) -> bool {
    matches!(db, Some(DatabaseType::Mysql | DatabaseType::Postgres | DatabaseType::Sqlite))
}

/// The key a table pages by, or `None` for LIMIT/OFFSET: a dialect in [`keyset_dialect`], no
/// connection identifier quote (the plain dialect quoting must match the SELECT), not a view,
/// not SQL Server's legacy agent cursor, and a primary key that is the table's real one (every
/// column is a declared primary key column; a unique index or a synthetic row id does not count).
pub fn keyset_key(
    db: Option<DatabaseType>,
    driver_profile: Option<&str>,
    identifier_quote: Option<&str>,
    meta: &TableMeta,
) -> Option<KeysetKey> {
    if !keyset_dialect(db) || identifier_quote.is_some() || meta.primary_keys.is_empty() {
        return None;
    }
    if driver_profile.is_some_and(|profile| profile.trim().eq_ignore_ascii_case("sqlserver-legacy")) {
        return None;
    }
    if meta.table_type().is_some_and(|table_type| table_type.to_uppercase().contains("VIEW")) {
        return None;
    }
    let mut infos = Vec::with_capacity(meta.primary_keys.len());
    for key in &meta.primary_keys {
        if key.eq_ignore_ascii_case(DBX_ROWID_COLUMN) || key.eq_ignore_ascii_case(DBX_NEO4J_ELEMENT_ID_COLUMN) {
            return None;
        }
        let column = meta.columns.iter().find(|column| &column.name == key && column.is_primary_key)?;
        // Oracle sorts character keys by `NLS_SORT` but compares them by `NLS_COMP`; with a
        // linguistic sort and binary comparison the seek skips or repeats rows (review A6).
        if db == Some(DatabaseType::Oracle) && !oracle_key_orders_like_it_compares(&column.data_type) {
            return None;
        }
        infos.push(DataGridColumnInfo {
            name: column.name.clone(),
            data_type: column.data_type.clone(),
            is_nullable: column.is_nullable,
            is_primary_key: true,
            column_default: column.column_default.clone(),
            extra: column.extra.clone(),
        });
    }
    // SQLite lets a primary key column hold NULL unless it is the rowid alias (`INTEGER PRIMARY
    // KEY`) or declared NOT NULL; a NULL key breaks the seek (review A6).
    if db == Some(DatabaseType::Sqlite) {
        let rowid_alias = infos.len() == 1 && infos[0].data_type.trim().eq_ignore_ascii_case("INTEGER");
        if !rowid_alias && infos.iter().any(|info| info.is_nullable) {
            return None;
        }
    }
    Some(KeysetKey { columns: meta.primary_keys.clone(), infos })
}

/// Oracle key types whose `ORDER BY` order is the order `<` / `>` compare in, whatever the
/// session's `NLS_SORT` / `NLS_COMP`: numbers and datetimes (not character types).
fn oracle_key_orders_like_it_compares(data_type: &str) -> bool {
    const ORDERED: &[&str] = &[
        "NUMBER",
        "INT",
        "SMALLINT",
        "DEC",
        "NUMERIC",
        "FLOAT",
        "REAL",
        "DOUBLE",
        "BINARY_FLOAT",
        "BINARY_DOUBLE",
        "DATE",
        "TIMESTAMP",
    ];
    let upper = data_type.trim().to_ascii_uppercase();
    ORDERED.iter().any(|prefix| upper.starts_with(prefix))
}

/// Which way a keyset page seeks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SeekDirection {
    /// Rows after the cursor (Next).
    After,
    /// Rows before the cursor (Previous).
    Before,
}

/// `ORDER BY` list of the key, every column ascending or descending.
pub fn keyset_order_by(db: Option<DatabaseType>, key: &KeysetKey, descending: bool) -> String {
    let direction = if descending { "DESC" } else { "ASC" };
    key.columns
        .iter()
        .map(|column| format!("{} {direction}", quote_table_identifier(db, column)))
        .collect::<Vec<_>>()
        .join(", ")
}

/// The keyset predicate: `(a, b) > (1, 'x')` where the dialect compares row values, else
/// `((a > 1) OR (a = 1 AND b > 'x'))`. `None` when the cursor has the wrong arity or a NULL
/// (a key column without a value cannot be compared; the caller falls back to OFFSET).
pub fn keyset_predicate(
    db: Option<DatabaseType>,
    key: &KeysetKey,
    values: &[Value],
    direction: SeekDirection,
) -> Option<String> {
    if values.len() != key.columns.len() || values.is_empty() || values.iter().any(Value::is_null) {
        return None;
    }
    let op = match direction {
        SeekDirection::After => ">",
        SeekDirection::Before => "<",
    };
    let idents: Vec<String> = key.columns.iter().map(|column| quote_table_identifier(db, column)).collect();
    let literals: Vec<String> =
        values.iter().zip(&key.infos).map(|(value, info)| format_grid_sql_literal(value, db, Some(info))).collect();
    if idents.len() == 1 {
        return Some(format!("{} {op} {}", idents[0], literals[0]));
    }
    if supports_row_value_comparison(db) {
        return Some(format!("({}) {op} ({})", idents.join(", "), literals.join(", ")));
    }
    let branches: Vec<String> = (0..idents.len())
        .map(|i| {
            let mut parts: Vec<String> = (0..i).map(|j| format!("{} = {}", idents[j], literals[j])).collect();
            parts.push(format!("{} {op} {}", idents[i], literals[i]));
            format!("({})", parts.join(" AND "))
        })
        .collect();
    Some(format!("({})", branches.join(" OR ")))
}

/// A WHERE input combined with an extra predicate (the keyset seek): both parenthesised and
/// joined by `AND`. The input is normalised first (`normalizeWhereInput`: a leading `WHERE` and
/// trailing `;` go). Either side may be absent.
pub fn combine_where(where_input: Option<&str>, extra: Option<&str>) -> Option<String> {
    let user = normalize_where_input(where_input);
    let extra = extra.map(str::trim).filter(|extra| !extra.is_empty());
    match (user.is_empty(), extra) {
        (true, None) => None,
        (true, Some(extra)) => Some(extra.to_owned()),
        (false, None) => Some(user),
        (false, Some(extra)) => Some(format!("({user}) AND ({extra})")),
    }
}

/// The cursor a page is fetched with.
#[derive(Clone, Debug, PartialEq)]
pub enum PageCursor {
    /// Skip `offset` rows (page 1, a jump, the last page, a page-size change).
    Offset,
    /// The rows after this key (Next).
    After(Vec<Value>),
    /// The rows before this key (Previous).
    Before(Vec<Value>),
}

/// One page request: its logical offset (what the footer shows) and how it is fetched.
#[derive(Clone, Debug, PartialEq)]
pub struct PageRequest {
    pub offset: usize,
    pub limit: usize,
    pub cursor: PageCursor,
}

impl PageRequest {
    pub fn offset(offset: usize, limit: usize) -> Self {
        Self { offset, limit, cursor: PageCursor::Offset }
    }
}

/// Whether the page is fetched with keyset ordering: a key is known and no custom ORDER BY is set.
pub fn uses_keyset(key: Option<&KeysetKey>, order_by: Option<&str>) -> bool {
    key.is_some() && order_by.is_none_or(|order| order.trim().is_empty())
}

/// The SQL of one page.
///
/// - No key, or a custom ORDER BY: Vue's SQL (`buildTableSelectSql` with the input's WHERE and
///   ORDER BY, `limit`, `offset`).
/// - Keyset, [`PageCursor::Offset`]: the same with `ORDER BY <pk> ASC`.
/// - Keyset, [`PageCursor::After`]: `WHERE (<input>) AND (<pk> > <last>)`, `ORDER BY <pk> ASC`, no offset.
/// - Keyset, [`PageCursor::Before`]: `WHERE (<input>) AND (<pk> < <first>)`, `ORDER BY <pk> DESC`,
///   no offset, wrapped as `SELECT * FROM (<page>) dbx_keyset ORDER BY <pk> ASC` so the rows come
///   back ascending. A cursor that cannot be compared falls back to the offset form.
pub fn build_page_sql(input: &TableSelectInput, key: Option<&KeysetKey>, request: &PageRequest) -> String {
    let include_database_name = input.include_database_name;
    let build = |options| build_table_data_select_sql_with_database(options, include_database_name);
    let preview = LARGE_VALUE_PREVIEW_ENABLED;
    let Some(key) = key.filter(|_| uses_keyset(key, input.order_by)) else {
        return build(table_select_options(input, request.limit, request.offset, preview));
    };
    let db = input.db_type;
    let ascending = keyset_order_by(db, key, false);
    let seek =
        match &request.cursor {
            PageCursor::Offset => None,
            PageCursor::After(values) => keyset_predicate(db, key, values, SeekDirection::After)
                .map(|predicate| (predicate, SeekDirection::After)),
            PageCursor::Before(values) => keyset_predicate(db, key, values, SeekDirection::Before)
                .map(|predicate| (predicate, SeekDirection::Before)),
        };
    let Some((predicate, direction)) = seek else {
        let mut options = table_select_options(input, request.limit, request.offset, preview);
        options.order_by = Some(ascending);
        return build(options);
    };
    let mut options = table_select_options(input, request.limit, 0, preview);
    options.where_input = combine_where(input.where_input, Some(&predicate));
    options.order_by = Some(keyset_order_by(db, key, direction == SeekDirection::Before));
    let page = build(options);
    if direction == SeekDirection::After {
        return page;
    }
    let trimmed = page.trim_end();
    let (inner, terminator) = match trimmed.strip_suffix(';') {
        Some(inner) => (inner.trim_end(), ";"),
        None => (trimmed, ""),
    };
    format!("SELECT * FROM ({inner}) {KEYSET_PAGE_ALIAS} ORDER BY {ascending}{terminator}")
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn column(name: &str, data_type: &str, pk: bool) -> ColumnInfo {
        ColumnInfo {
            name: name.into(),
            data_type: data_type.into(),
            is_nullable: !pk,
            is_primary_key: pk,
            ..Default::default()
        }
    }

    fn meta(schema: Option<&str>, table: &str, keys: &[&str]) -> TableMeta {
        let mut columns: Vec<ColumnInfo> = keys.iter().map(|key| column(key, "int", true)).collect();
        columns.push(column("name", "varchar(20)", false));
        TableMeta {
            catalog: None,
            database: "app".into(),
            schema: schema.map(str::to_owned),
            table_name: table.into(),
            table_type: "TABLE".into(),
            columns,
            indexes: Vec::new(),
            primary_keys: keys.iter().map(|key| key.to_string()).collect(),
        }
    }

    fn input<'a>(db: DatabaseType, meta: &'a TableMeta, where_input: Option<&'a str>) -> TableSelectInput<'a> {
        TableSelectInput {
            db_type: Some(db),
            driver_profile: None,
            identifier_quote: None,
            meta,
            include_database_name: false,
            where_input,
            order_by: None,
        }
    }

    fn sql(db: DatabaseType, meta: &TableMeta, where_input: Option<&str>, request: PageRequest) -> String {
        let input = input(db, meta, where_input);
        let key = keyset_key(Some(db), None, None, meta);
        build_page_sql(&input, key.as_ref(), &request)
    }

    fn after(values: Vec<Value>) -> PageRequest {
        PageRequest { offset: 100, limit: 100, cursor: PageCursor::After(values) }
    }

    fn before(values: Vec<Value>) -> PageRequest {
        PageRequest { offset: 100, limit: 100, cursor: PageCursor::Before(values) }
    }

    #[test]
    fn pg_keyset_pages() {
        let meta = meta(Some("public"), "users", &["id"]);
        assert_eq!(
            sql(DatabaseType::Postgres, &meta, None, PageRequest::offset(0, 100)),
            r#"SELECT * FROM "public"."users" ORDER BY "id" ASC LIMIT 100;"#
        );
        assert_eq!(
            sql(DatabaseType::Postgres, &meta, None, after(vec![json!(100)])),
            r#"SELECT * FROM "public"."users" WHERE ("id" > 100) ORDER BY "id" ASC LIMIT 100;"#
        );
        assert_eq!(
            sql(DatabaseType::Postgres, &meta, Some("name like 'a%'"), before(vec![json!(201)])),
            r#"SELECT * FROM (SELECT * FROM "public"."users" WHERE ((name like 'a%') AND ("id" < 201)) ORDER BY "id" DESC LIMIT 100) dbx_keyset ORDER BY "id" ASC;"#
        );
        assert_eq!(
            sql(DatabaseType::Postgres, &meta, None, PageRequest::offset(300, 100)),
            r#"SELECT * FROM "public"."users" ORDER BY "id" ASC LIMIT 100 OFFSET 300;"#
        );
    }

    #[test]
    fn mysql_composite_key_uses_row_values() {
        let meta = meta(None, "orders", &["a", "b"]);
        assert_eq!(
            sql(DatabaseType::Mysql, &meta, None, after(vec![json!(1), json!("x'y")])),
            "SELECT * FROM `orders` WHERE ((`a`, `b`) > (1, 'x''y')) ORDER BY `a` ASC, `b` ASC LIMIT 100;"
        );
    }

    #[test]
    fn sqlite_keyset_pages() {
        let items = meta(None, "items", &["id"]);
        assert_eq!(
            sql(DatabaseType::Sqlite, &items, None, after(vec![json!(5)])),
            r#"SELECT * FROM "items" WHERE ("id" > 5) ORDER BY "id" ASC LIMIT 100;"#
        );
        let composite = meta(None, "pairs", &["a", "b"]);
        assert!(sql(DatabaseType::Sqlite, &composite, None, before(vec![json!(1), json!(2)]))
            .contains(r#"WHERE (("a", "b") < (1, 2)) ORDER BY "a" DESC, "b" DESC"#));
    }

    /// Review A6: SQLite seeks only on a key that cannot hold NULL (the rowid alias or NOT NULL
    /// columns); Oracle only on numeric / datetime keys (a character key sorts by `NLS_SORT`).
    #[test]
    fn keyset_needs_a_null_free_binary_ordered_key() {
        let mut nullable = meta(None, "pairs", &["a", "b"]);
        nullable.columns.iter_mut().for_each(|column| column.is_nullable = true);
        assert!(keyset_key(Some(DatabaseType::Sqlite), None, None, &nullable).is_none());
        let mut rowid = meta(None, "items", &["id"]);
        rowid.columns[0].data_type = "integer".into();
        rowid.columns[0].is_nullable = true;
        assert!(keyset_key(Some(DatabaseType::Sqlite), None, None, &rowid).is_some(), "INTEGER PRIMARY KEY");
        let mut text_key = meta(None, "tags", &["code"]);
        text_key.columns[0].data_type = "text".into();
        text_key.columns[0].is_nullable = true;
        assert!(keyset_key(Some(DatabaseType::Sqlite), None, None, &text_key).is_none());
        text_key.columns[0].is_nullable = false;
        assert!(keyset_key(Some(DatabaseType::Sqlite), None, None, &text_key).is_some(), "NOT NULL");

        let mut oracle = meta(Some("HR"), "EMP", &["CODE"]);
        oracle.columns[0].data_type = "VARCHAR2(20)".into();
        assert!(keyset_key(Some(DatabaseType::Oracle), None, None, &oracle).is_none());
        for data_type in ["NUMBER(10)", "DATE", "TIMESTAMP(6)", "INTEGER"] {
            oracle.columns[0].data_type = data_type.into();
            assert!(keyset_key(Some(DatabaseType::Oracle), None, None, &oracle).is_some(), "{data_type}");
        }
    }

    #[test]
    fn mssql_composite_key_expands_or() {
        let meta = meta(Some("dbo"), "Orders", &["a", "b"]);
        assert_eq!(
            sql(DatabaseType::SqlServer, &meta, None, after(vec![json!(1), json!("x")])),
            "SELECT TOP (100) [a], [b], [name] FROM [dbo].[Orders] WHERE ((([a] > 1) OR ([a] = 1 AND [b] > N'x'))) ORDER BY [a] ASC, [b] ASC"
        );
        assert_eq!(
            sql(DatabaseType::SqlServer, &meta, None, before(vec![json!(1), json!("x")])),
            "SELECT * FROM (SELECT TOP (100) [a], [b], [name] FROM [dbo].[Orders] WHERE ((([a] < 1) OR ([a] = 1 AND [b] < N'x'))) ORDER BY [a] DESC, [b] DESC) dbx_keyset ORDER BY [a] ASC, [b] ASC"
        );
    }

    #[test]
    fn oracle_keyset_uses_rownum_and_expanded_or() {
        let meta = meta(Some("HR"), "EMP", &["A", "B"]);
        let next = sql(DatabaseType::Oracle, &meta, None, after(vec![json!(1), json!(2)]));
        assert!(next.contains(r#"WHERE ((("A" > 1) OR ("A" = 1 AND "B" > 2))) ORDER BY "A" ASC, "B" ASC"#), "{next}");
        assert!(next.contains("WHERE ROWNUM <= 100"), "{next}");
        let previous = sql(DatabaseType::Oracle, &meta, None, before(vec![json!(1), json!(2)]));
        assert!(previous.starts_with("SELECT * FROM (SELECT "), "{previous}");
        assert!(previous.ends_with(r#") dbx_keyset ORDER BY "A" ASC, "B" ASC"#), "{previous}");
    }

    #[test]
    fn custom_order_or_unknown_key_keeps_vue_offset_sql() {
        let meta = meta(Some("public"), "users", &["id"]);
        let mut with_order = input(DatabaseType::Postgres, &meta, None);
        with_order.order_by = Some(r#""name" DESC"#);
        let key = keyset_key(Some(DatabaseType::Postgres), None, None, &meta);
        assert!(!uses_keyset(key.as_ref(), with_order.order_by));
        assert_eq!(
            build_page_sql(&with_order, key.as_ref(), &after(vec![json!(1)])),
            r#"SELECT * FROM "public"."users" ORDER BY "name" DESC LIMIT 100 OFFSET 100;"#
        );
        let mut keyless = meta.clone();
        keyless.primary_keys.clear();
        assert!(keyset_key(Some(DatabaseType::Postgres), None, None, &keyless).is_none());
        assert!(keyset_key(Some(DatabaseType::ClickHouse), None, None, &meta).is_none());
        assert!(keyset_key(Some(DatabaseType::Postgres), None, Some("\""), &meta).is_none());
        assert!(keyset_key(Some(DatabaseType::SqlServer), Some("sqlserver-legacy"), None, &meta).is_none());
        let mut unique_only = meta.clone();
        unique_only.columns[0].is_primary_key = false;
        assert!(keyset_key(Some(DatabaseType::Postgres), None, None, &unique_only).is_none());
    }

    #[test]
    fn null_cursor_falls_back_to_offset() {
        let meta = meta(Some("public"), "users", &["id"]);
        assert_eq!(
            sql(DatabaseType::Postgres, &meta, None, after(vec![Value::Null])),
            r#"SELECT * FROM "public"."users" ORDER BY "id" ASC LIMIT 100 OFFSET 100;"#
        );
    }

    #[test]
    fn combine_where_parenthesises_both_sides() {
        assert_eq!(combine_where(Some("WHERE a = 1;"), Some("id > 3")).as_deref(), Some("(a = 1) AND (id > 3)"));
        assert_eq!(combine_where(Some("  "), Some("id > 3")).as_deref(), Some("id > 3"));
        assert_eq!(combine_where(Some("a = 1"), None).as_deref(), Some("a = 1"));
        assert_eq!(combine_where(None, None), None);
    }
}
