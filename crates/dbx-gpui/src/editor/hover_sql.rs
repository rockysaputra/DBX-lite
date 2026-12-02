//! The pure half of the editor's table hover (P2.8 Task 7b): ports of `lib/editor/hoverTableSql.ts`
//! (the DDL the tooltip shows), `lib/editor/sqlHoverSearch.ts` (`findHoverSearchMatches`) and
//! `lib/editor/sqlHoverLayout.ts` (`sqlHoverScrollbarMetrics`). [`super::hover`] draws it.
//!
//! Offsets into text are byte offsets, except the search matches, which keep Vue's UTF-16 units
//! so the fixture compares directly (convert with `utf16_ranges_to_bytes`).

use std::collections::HashSet;
use std::sync::OnceLock;

use regex::Regex;

use crate::sql::tokens::{is_js_space, js_slice};

macro_rules! re {
    ($pattern:expr) => {{
        static CELL: OnceLock<Regex> = OnceLock::new();
        CELL.get_or_init(|| Regex::new($pattern).expect("valid regex"))
    }};
}

/// JS `String.length` (UTF-16 units).
fn js_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// `padEnd(width)`.
fn pad_end(text: &str, width: usize) -> String {
    let len = js_len(text);
    let mut out = text.to_string();
    if len < width {
        out.push_str(&" ".repeat(width - len));
    }
    out
}

fn js_trim(text: &str) -> &str {
    text.trim_matches(is_js_space)
}

// ---------------------------------------------------------------------------------------------
// Scope helpers
// ---------------------------------------------------------------------------------------------

/// `HoverTableScope`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HoverScope {
    pub catalog: Option<String>,
    pub database: String,
    pub schema: Option<String>,
}

fn normalized_part(value: Option<&str>) -> Option<String> {
    value.map(|v| js_trim(v).to_lowercase()).filter(|v| !v.is_empty())
}

/// `hoverTableMatchesScope`.
pub fn table_matches_scope(
    catalog: Option<&str>,
    database: Option<&str>,
    schema: Option<&str>,
    scope: &HoverScope,
) -> bool {
    if normalized_part(database) != normalized_part(Some(&scope.database)) {
        return false;
    }
    if normalized_part(scope.catalog.as_deref()).is_some()
        && normalized_part(catalog) != normalized_part(scope.catalog.as_deref())
    {
        return false;
    }
    if normalized_part(scope.schema.as_deref()).is_some()
        && normalized_part(schema) != normalized_part(scope.schema.as_deref())
    {
        return false;
    }
    true
}

// ---------------------------------------------------------------------------------------------
// Column and index input (the fields `buildHoverTableSql` reads)
// ---------------------------------------------------------------------------------------------

/// The fields of `ColumnInfo` the hover DDL reads.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct HoverColumn {
    pub name: String,
    pub data_type: String,
    pub is_nullable: bool,
    pub column_default: Option<String>,
    pub is_primary_key: bool,
    pub extra: Option<String>,
    pub comment: Option<String>,
    pub numeric_precision: Option<i32>,
    pub numeric_scale: Option<i32>,
    pub character_maximum_length: Option<i32>,
}

impl From<&dbx_core::db::ColumnInfo> for HoverColumn {
    fn from(c: &dbx_core::db::ColumnInfo) -> Self {
        HoverColumn {
            name: c.name.clone(),
            data_type: c.data_type.clone(),
            is_nullable: c.is_nullable,
            column_default: c.column_default.clone(),
            is_primary_key: c.is_primary_key,
            extra: c.extra.clone(),
            comment: c.comment.clone(),
            numeric_precision: c.numeric_precision,
            numeric_scale: c.numeric_scale,
            character_maximum_length: c.character_maximum_length,
        }
    }
}

/// The fields of `IndexInfo` the hover DDL reads.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HoverIndex {
    pub name: String,
    pub columns: Vec<String>,
    pub is_unique: bool,
    pub is_primary: bool,
}

impl From<&dbx_core::db::IndexInfo> for HoverIndex {
    fn from(i: &dbx_core::db::IndexInfo) -> Self {
        HoverIndex {
            name: i.name.clone(),
            columns: i.columns.clone(),
            is_unique: i.is_unique,
            is_primary: i.is_primary,
        }
    }
}

/// `formatColumnType`.
fn format_column_type(c: &HoverColumn) -> String {
    let data_type = js_trim(&c.data_type);
    // The backend already reports a parameterized type: trust it.
    if re!(r"\([^()]*\)$").is_match(data_type) {
        return data_type.to_string();
    }
    if let (Some(length), None) = (c.character_maximum_length, c.numeric_scale) {
        // SQL Server reports -1 for (max).
        return if length == -1 { format!("{data_type}(max)") } else { format!("{data_type}({length})") };
    }
    if let (Some(precision), Some(scale)) = (c.numeric_precision, c.numeric_scale) {
        return if scale == 0 {
            format!("{data_type}({precision})")
        } else {
            format!("{data_type}({precision},{scale})")
        };
    }
    data_type.to_string()
}

const SQL_KEYWORDS: &[&str] = &[
    "select",
    "from",
    "where",
    "join",
    "left",
    "right",
    "inner",
    "outer",
    "on",
    "group",
    "by",
    "order",
    "asc",
    "desc",
    "having",
    "limit",
    "offset",
    "insert",
    "into",
    "values",
    "update",
    "set",
    "delete",
    "create",
    "table",
    "view",
    "as",
    "and",
    "or",
    "not",
    "in",
    "is",
    "null",
    "like",
    "distinct",
    "union",
    "all",
    "exists",
    "between",
    "case",
    "when",
    "then",
    "else",
    "end",
    "count",
    "sum",
    "avg",
    "min",
    "max",
    "coalesce",
    "cast",
    "alter",
    "drop",
    "add",
    "column",
    "index",
    "primary",
    "key",
    "foreign",
    "references",
    "constraint",
    "default",
    "check",
    "unique",
    "begin",
    "commit",
    "rollback",
    "truncate",
    "explain",
    "analyze",
    "with",
    "recursive",
    "over",
    "partition",
    "row_number",
    "rank",
    "dense_rank",
    "lag",
    "lead",
    "first_value",
    "last_value",
    "ntile",
    "cross",
    "full",
    "natural",
    "using",
    "lateral",
    "unnest",
    "filter",
    "exclude",
    "replace",
    "qualify",
    "pivot",
    "unpivot",
    "asof",
    "positional",
    "anti",
    "semi",
    "sample",
    "struct",
    "map",
    "list",
    "array",
    "lambda",
    "copy",
    "export",
    "import",
    "describe",
    "show",
    "summarize",
    "pragma",
    "tablesample",
    "read_csv",
    "read_parquet",
    "read_json",
    "list_transform",
];

/// `isSqlKeyword` (`lib/sql/sqlNavigation.ts:632`).
pub fn is_sql_keyword(identifier: &str) -> bool {
    SQL_KEYWORDS.contains(&identifier.to_lowercase().as_str())
}

/// `formatDefaultValue`.
fn format_default_value(value: &str) -> String {
    if value.starts_with('\'') || re!(r"^-?[0-9]+(\.[0-9]+)?$").is_match(value) || value.starts_with('(') {
        return value.to_string();
    }
    if is_sql_keyword(value) {
        return value.to_string();
    }
    if re!(r"(?i)^(current_timestamp|current_date|current_time|localtimestamp|localtime|now|getdate|random|gen_random_uuid|uuid)\s*(?:\(.*\))?$")
        .is_match(value)
    {
        return value.to_string();
    }
    format!("'{}'", value.replace('\'', "''"))
}

/// `sanitizeHoverDdl`: CHARACTER SET / COLLATE clauses stripped from a backend DDL.
pub fn sanitize_hover_ddl(ddl: &str) -> String {
    let step = |text: String, pattern: &Regex| pattern.replace_all(&text, "").into_owned();
    let mut out = ddl.to_string();
    out = step(out, re!(r"(?i)\s+DEFAULT\s+CHARSET\s*=\s*[A-Za-z0-9_]+(?:\s+COLLATE\s*=\s*[A-Za-z0-9_]+)?"));
    out = step(out, re!(r"(?i)\s+DEFAULT\s+CHARACTER\s+SET\s+[A-Za-z0-9_]+(?:\s+COLLATE\s+[A-Za-z0-9_]+)?"));
    out = step(out, re!(r"(?i)\s+CHARACTER\s+SET\s+[A-Za-z0-9_]+(?:\s+COLLATE\s+[A-Za-z0-9_]+)?"));
    out = step(out, re!(r"(?i)\s+CHARSET\s*=\s*[A-Za-z0-9_]+"));
    out = step(out, re!(r"(?i)\s+COLLATE(?:\s*=\s*|\s+)[A-Za-z0-9_]+"));
    js_trim(&out).to_string()
}

/// `ddlForHoverPreview`: the structure without PostgreSQL's trailing `ALTER TABLE ... OWNER TO`.
pub fn ddl_for_hover_preview(ddl: &str) -> String {
    match re!(r"(?i)\n\s*ALTER\s+TABLE\s+[^\n;]+\s+OWNER\s+TO\s+[^\n;]+;").find(ddl) {
        Some(found) => ddl[..found.start()].trim_end_matches(is_js_space).to_string(),
        None => ddl.to_string(),
    }
}

/// `ColumnFieldParts`.
struct ColumnFieldParts {
    name: String,
    r#type: String,
    nullable: String,
    default_clause: String,
    extra: String,
    comment_clause: String,
}

/// `alignColumnRows`: every field padded to the widest in its column.
fn align_column_rows(rows: &[ColumnFieldParts]) -> Vec<String> {
    let max = |f: &dyn Fn(&ColumnFieldParts) -> usize, floor: usize| rows.iter().map(f).max().unwrap_or(0).max(floor);
    let max_name = max(&|r| js_len(&r.name), 0);
    let max_type = max(&|r| js_len(&r.r#type), 4);
    let has_extra = rows.iter().any(|r| !r.extra.is_empty());
    let has_default = rows.iter().any(|r| !r.default_clause.is_empty());
    let has_comment = rows.iter().any(|r| !r.comment_clause.is_empty());
    let max_nullable = max(&|r| js_len(&r.nullable), 0);
    let max_extra = max(&|r| js_len(&r.extra), 0);
    let max_default = max(&|r| js_len(&r.default_clause), 0);
    rows.iter()
        .map(|r| {
            let mut line = String::new();
            line.push_str(&pad_end(&r.name, max_name));
            line.push(' ');
            line.push_str(&pad_end(&r.r#type, max_type));
            if has_extra {
                line.push(' ');
                line.push_str(&pad_end(&r.extra, max_extra));
            }
            if has_default {
                line.push(' ');
                line.push_str(&pad_end(&r.default_clause, max_default));
            }
            line.push(' ');
            line.push_str(&pad_end(&r.nullable, max_nullable));
            if has_comment {
                line.push(' ');
                line.push_str(&r.comment_clause);
            }
            line.trim_end_matches(is_js_space).to_string()
        })
        .collect()
}

/// `normalizeAlignedSqlWhitespace`: the alignment padding collapsed outside literals and comments,
/// each line's indentation kept (what the copy button puts on the clipboard).
pub fn normalize_aligned_sql_whitespace(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut result = String::with_capacity(text.len());
    let mut index = 0;
    let mut line_start = true;
    let mut block_comment = false;
    let mut dollar_end = String::new();
    let is_word = |b: u8| b.is_ascii_alphanumeric() || b == b'_' || b == b'$';

    while index < bytes.len() {
        if block_comment {
            match text[index..].find("*/") {
                None => {
                    result.push_str(&text[index..]);
                    return result;
                }
                Some(offset) => {
                    let end = index + offset;
                    result.push_str(&text[index..end + 2]);
                    line_start = bytes.get(end + 1) == Some(&b'\n');
                    index = end + 2;
                    block_comment = false;
                    continue;
                }
            }
        }
        if !dollar_end.is_empty() {
            match text[index..].find(dollar_end.as_str()) {
                None => {
                    result.push_str(&text[index..]);
                    return result;
                }
                Some(offset) => {
                    let end = index + offset + dollar_end.len();
                    result.push_str(&text[index..end]);
                    line_start = false;
                    index = end;
                    dollar_end.clear();
                    continue;
                }
            }
        }

        let ch = bytes[index];
        let next = bytes.get(index + 1).copied();

        if ch == b'\n' || ch == b'\r' {
            result.push(ch as char);
            index += 1;
            line_start = true;
            continue;
        }
        if line_start && (ch == b' ' || ch == b'\t') {
            result.push(ch as char);
            index += 1;
            continue;
        }
        line_start = false;

        if ch == b'-' && next == Some(b'-') {
            match text[index..].find('\n') {
                None => {
                    result.push_str(&text[index..]);
                    return result;
                }
                Some(offset) => {
                    result.push_str(&text[index..index + offset]);
                    index += offset;
                    continue;
                }
            }
        }
        if ch == b'/' && next == Some(b'*') {
            result.push_str("/*");
            index += 2;
            block_comment = true;
            continue;
        }
        if ch == b'$' && (index == 0 || !is_word(bytes[index - 1])) {
            if let Some(tag) = dollar_tag_at(text, index) {
                result.push_str(tag);
                index += tag.len();
                dollar_end = tag.to_string();
                continue;
            }
        }
        if ch == b'\'' || ch == b'"' || ch == b'`' {
            let start = index;
            index += 1;
            while index < bytes.len() {
                if bytes[index] == ch {
                    if bytes.get(index + 1) == Some(&ch) {
                        index += 2;
                    } else {
                        index += 1;
                        break;
                    }
                } else if bytes[index] == b'\\' && index + 1 < bytes.len() {
                    index += 1;
                    index += next_char_len(text, index);
                } else {
                    index += 1;
                }
            }
            result.push_str(&text[start..index.min(text.len())]);
            index = index.min(text.len());
            continue;
        }
        if ch == b'[' {
            let start = index;
            index += 1;
            while index < bytes.len() {
                if bytes[index] == b']' {
                    if bytes.get(index + 1) == Some(&b']') {
                        index += 2;
                    } else {
                        index += 1;
                        break;
                    }
                } else {
                    index += 1;
                }
            }
            result.push_str(&text[start..index.min(text.len())]);
            index = index.min(text.len());
            continue;
        }
        if ch == b' ' {
            let mut end = index + 1;
            while bytes.get(end) == Some(&b' ') {
                end += 1;
            }
            result.push(' ');
            index = end;
            continue;
        }

        let len = next_char_len(text, index);
        result.push_str(&text[index..index + len]);
        index += len;
    }
    result
}

fn next_char_len(text: &str, index: usize) -> usize {
    text.get(index..).and_then(|rest| rest.chars().next()).map_or(1, char::len_utf8)
}

/// `/^\$[A-Za-z_][A-Za-z0-9_]*\$|^\$\$/` at `index`.
fn dollar_tag_at(text: &str, index: usize) -> Option<&str> {
    let rest = &text[index..];
    let bytes = rest.as_bytes();
    if bytes.get(1) == Some(&b'$') {
        return Some(&rest[..2]);
    }
    if !bytes.get(1).is_some_and(|b| b.is_ascii_alphabetic() || *b == b'_') {
        return None;
    }
    let mut end = 2;
    while bytes.get(end).is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_') {
        end += 1;
    }
    (bytes.get(end) == Some(&b'$')).then(|| &rest[..=end])
}

/// `quoteIdentifier`.
pub fn quote_identifier(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// `quoteQualifiedName`.
pub fn quote_qualified_name(qualified: &str) -> String {
    qualified
        .split('.')
        .map(|segment| if segment.starts_with('"') { segment.to_string() } else { quote_identifier(segment) })
        .collect::<Vec<_>>()
        .join(".")
}

/// `buildHoverTableSql`: the fallback DDL built from the table's columns and indexes.
pub fn build_hover_table_sql(
    qualified_name: &str,
    columns: &[HoverColumn],
    indexes: &[HoverIndex],
    table_comment: Option<&str>,
) -> String {
    let primary = indexes.iter().find(|index| index.is_primary);
    let pk_columns: Vec<String> = match primary {
        Some(index) if !index.columns.is_empty() => index.columns.clone(),
        _ => columns.iter().filter(|c| c.is_primary_key).map(|c| c.name.clone()).collect(),
    };
    let rows: Vec<ColumnFieldParts> = columns
        .iter()
        .map(|c| ColumnFieldParts {
            name: format!("    {}", quote_identifier(&c.name)),
            r#type: format_column_type(c),
            nullable: if c.is_nullable { "null" } else { "not null" }.to_string(),
            default_clause: c
                .column_default
                .as_deref()
                .map(|value| format!("default {}", format_default_value(value)))
                .unwrap_or_default(),
            extra: c.extra.clone().unwrap_or_default(),
            comment_clause: c
                .comment
                .as_deref()
                .filter(|comment| !comment.is_empty())
                .map(|comment| format!("comment '{}'", comment.replace('\'', "''")))
                .unwrap_or_default(),
        })
        .collect();
    let mut column_defs = align_column_rows(&rows);
    if !pk_columns.is_empty() {
        column_defs.push(format!(
            "  primary key ({})",
            pk_columns.iter().map(|c| quote_identifier(c)).collect::<Vec<_>>().join(", ")
        ));
    }
    let close_suffix = match table_comment.filter(|c| !js_trim(c).is_empty()) {
        Some(comment) => format!(" comment '{}';", comment.replace('\'', "''")),
        None => ";".to_string(),
    };
    let ddl = format!("create table {qualified_name} (\n{}\n){close_suffix}", column_defs.join(",\n"));

    let non_primary: Vec<&HoverIndex> = indexes.iter().filter(|index| !index.is_primary).collect();
    if non_primary.is_empty() {
        return ddl;
    }
    let mut index_lines = vec![String::new()];
    for index in non_primary {
        let unique = if index.is_unique { "unique " } else { "" };
        index_lines.push(format!("create {unique}index {}", quote_identifier(&index.name)));
        index_lines.push(format!(
            "  on {qualified_name} ({});",
            index.columns.iter().map(|c| quote_identifier(c)).collect::<Vec<_>>().join(", ")
        ));
    }
    format!("{ddl}\n{}", index_lines.join("\n"))
}

// ---------------------------------------------------------------------------------------------
// Raw backend DDL parsing and realignment
// ---------------------------------------------------------------------------------------------

/// `scanDelimited`: past a string literal or quoted identifier.
fn scan_delimited(text: &str, start: usize, close: u8) -> usize {
    let bytes = text.as_bytes();
    let mut i = start + 1;
    let backslash_escapes = close == b'\'';
    while i < bytes.len() {
        let ch = bytes[i];
        if backslash_escapes && ch == b'\\' {
            i += 2;
            continue;
        }
        if ch == close {
            if bytes.get(i + 1) == Some(&close) {
                i += 2;
                continue;
            }
            return i + 1;
        }
        i += 1;
    }
    text.len()
}

/// `scanGroup`: past a balanced parenthesized group, quotes respected.
fn scan_group(text: &str, start: usize) -> usize {
    let bytes = text.as_bytes();
    let mut depth = 0i32;
    let mut i = start;
    while i < bytes.len() {
        match bytes[i] {
            quote @ (b'\'' | b'"' | b'`') => {
                i = scan_delimited(text, i, quote);
                continue;
            }
            b'[' => {
                i = scan_delimited(text, i, b']');
                continue;
            }
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return i + 1;
                }
            }
            _ => {}
        }
        i += 1;
    }
    text.len()
}

/// `splitTopLevel`.
fn split_top_level(text: &str, separator: u8) -> Vec<&str> {
    let bytes = text.as_bytes();
    let mut parts = Vec::new();
    let mut start = 0;
    let mut i = 0;
    while i < bytes.len() {
        let ch = bytes[i];
        match ch {
            b'\'' | b'"' | b'`' => {
                i = scan_delimited(text, i, ch);
                continue;
            }
            b'[' => {
                i = scan_delimited(text, i, b']');
                continue;
            }
            b'(' => {
                i = scan_group(text, i);
                continue;
            }
            _ => {}
        }
        if ch == separator {
            parts.push(&text[start..i]);
            start = i + 1;
        }
        i += 1;
    }
    parts.push(&text[start.min(text.len())..]);
    parts
}

#[derive(Debug, Clone)]
struct DdlToken {
    text: String,
    start: usize,
    end: usize,
}

/// `tokenizeDdl`: words, quoted identifiers, string literals and whole parenthesized groups.
fn tokenize_ddl(text: &str) -> Vec<DdlToken> {
    let bytes = text.as_bytes();
    let mut tokens = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let Some(ch) = text.get(i..).and_then(|rest| rest.chars().next()) else {
            i += 1;
            continue;
        };
        if is_js_space(ch) {
            i += ch.len_utf8();
            continue;
        }
        let end = match ch {
            '\'' | '"' | '`' => scan_delimited(text, i, ch as u8),
            '[' => scan_delimited(text, i, b']'),
            '(' => scan_group(text, i),
            _ => {
                let run: usize = text[i..]
                    .chars()
                    .take_while(|c| !is_js_space(*c) && !matches!(c, '\'' | '"' | '`' | '(' | ')' | '[' | ']' | ','))
                    .map(char::len_utf8)
                    .sum();
                i + if run == 0 { ch.len_utf8() } else { run }
            }
        };
        tokens.push(DdlToken { text: text[i..end].to_string(), start: i, end });
        i = end;
    }
    tokens
}

/// `unquoteIdentifier`.
fn unquote_identifier(raw: &str) -> String {
    let t = js_trim(raw);
    let inner = || js_slice(t, 1, -1);
    if t.starts_with('`') && t.ends_with('`') {
        return inner().replace("``", "`");
    }
    if t.starts_with('"') && t.ends_with('"') {
        return inner().replace("\"\"", "\"");
    }
    if t.starts_with('[') && t.ends_with(']') {
        return inner().replace("]]", "]");
    }
    t.to_string()
}

/// `unquoteSqlString`.
fn unquote_sql_string(raw: &str) -> String {
    let t = js_trim(raw);
    if t.starts_with('\'') && t.ends_with('\'') {
        return js_slice(t, 1, -1).replace("''", "'").replace("\\'", "'");
    }
    t.to_string()
}

/// `quoteKeyColumn`: expressions (functional indexes) stay as written.
fn quote_key_column(column: &str) -> String {
    if re!(r"^[A-Za-z0-9_$#]+$").is_match(column) {
        quote_identifier(column)
    } else {
        column.to_string()
    }
}

#[derive(Debug, Clone, Default)]
struct ParsedColumn {
    name: String,
    r#type: String,
    nullable: String,
    default_clause: String,
    extra: String,
    comment: String,
}

#[derive(Debug, Clone)]
struct ParsedIndex {
    name: String,
    columns: Vec<String>,
    unique: bool,
}

#[derive(Debug, Default)]
struct ParsedCreateTable {
    qualified_name: String,
    columns: Vec<ParsedColumn>,
    pk_columns: Vec<String>,
    constraint_lines: Vec<String>,
    indexes: Vec<ParsedIndex>,
    table_comment: Option<String>,
}

const COLUMN_CLAUSE_BOUNDARIES: &[&str] = &[
    "not",
    "null",
    "default",
    "auto_increment",
    "comment",
    "generated",
    "primary",
    "unique",
    "references",
    "check",
    "on",
    "constraint",
    "identity",
    "stored",
    "virtual",
    "invisible",
    "visible",
    "collate",
];

const CONSTRAINT_LINE_KEYWORDS: &[&str] = &[
    "primary",
    "unique",
    "key",
    "index",
    "constraint",
    "foreign",
    "check",
    "fulltext",
    "spatial",
    "exclude",
    "period",
    "like",
];

fn is_boundary(token: &str) -> bool {
    COLUMN_CLAUSE_BOUNDARIES.contains(&token)
}

/// `parseKeyColumns`: prefix lengths and ASC / DESC dropped.
fn parse_key_columns(group: &str) -> Vec<String> {
    split_top_level(group, b',')
        .into_iter()
        .map(|part| {
            let p = js_trim(part).to_string();
            let p = re!(r"(?i)\s+(asc|desc)$").replace(&p, "").into_owned();
            let p = re!(r"\([0-9]+\)$").replace(&p, "").into_owned();
            unquote_identifier(js_trim(&p))
        })
        .filter(|column| !column.is_empty())
        .collect()
}

/// `parseColumnLine`.
fn parse_column_line(line: &str) -> Option<(ParsedColumn, bool)> {
    let tokens = tokenize_ddl(line);
    if tokens.len() < 2 {
        return None;
    }
    let name = unquote_identifier(&tokens[0].text);
    let at = |i: usize| tokens.get(i).map(|t| t.text.to_lowercase());
    let boundary = (1..tokens.len()).find(|&i| is_boundary(&at(i).unwrap_or_default())).unwrap_or(tokens.len());
    if boundary <= 1 {
        return None;
    }
    let ty = line[tokens[1].start..tokens[boundary - 1].end].to_string();

    let mut nullable = "null".to_string();
    let mut default_clause = String::new();
    let mut comment = String::new();
    let mut inline_pk = false;
    let mut extras: Vec<String> = Vec::new();

    let mut k = boundary;
    while k < tokens.len() {
        let t = at(k).unwrap_or_default();
        if t == "not" && at(k + 1).as_deref() == Some("null") {
            nullable = "not null".into();
            k += 2;
            continue;
        }
        if t == "null" {
            nullable = "null".into();
            k += 1;
            continue;
        }
        if t == "default" && k + 1 < tokens.len() {
            // The first value token always belongs to the expression (DEFAULT NULL).
            let mut end = k + 2;
            while end < tokens.len() && !is_boundary(&at(end).unwrap_or_default()) {
                end += 1;
            }
            default_clause = format!("default {}", &line[tokens[k + 1].start..tokens[end - 1].end]);
            k = end;
            continue;
        }
        if t == "comment" && k + 1 < tokens.len() {
            comment = unquote_sql_string(&tokens[k + 1].text);
            k += 2;
            continue;
        }
        if t == "primary" && at(k + 1).as_deref() == Some("key") {
            inline_pk = true;
            k += 2;
            continue;
        }
        if t == "unique" {
            extras.push("unique".into());
            k += if at(k + 1).as_deref() == Some("key") { 2 } else { 1 };
            continue;
        }
        // Any other clause keeps its keyword and the following non-keyword tokens verbatim.
        let mut end = k + 1;
        while end < tokens.len() && !is_boundary(&at(end).unwrap_or_default()) {
            end += 1;
        }
        extras.push(line[tokens[k].start..tokens[end - 1].end].to_string());
        k = end;
    }

    Some((ParsedColumn { name, r#type: ty, nullable, default_clause, extra: extras.join(" "), comment }, inline_pk))
}

/// `parseConstraintLine`.
fn parse_constraint_line(line: &str, parsed: &mut ParsedCreateTable) {
    let mut rest = js_trim(line);
    if let Some(named) =
        re!(r#"(?i)^constraint\s+(?:`(?:``|[^`])*`|"(?:""|[^"])*"|\[(?:\]\]|[^\]])*\]|\S+)\s+"#).find(rest)
    {
        rest = &rest[named.end()..];
    }
    let tokens = tokenize_ddl(rest);
    let at = |i: usize| tokens.get(i).map(|t| t.text.to_lowercase());
    let group_idx = tokens.iter().position(|tok| tok.text.starts_with('('));
    let group_columns = group_idx.map(|i| parse_key_columns(js_slice(&tokens[i].text, 1, -1))).unwrap_or_default();

    if at(0).as_deref() == Some("primary") && at(1).as_deref() == Some("key") && !group_columns.is_empty() {
        parsed.pk_columns.extend(group_columns);
        return;
    }
    if let Some(group) = group_idx {
        if at(0).as_deref() == Some("unique")
            && matches!(at(1).as_deref(), Some("key" | "index"))
            && group >= 2
            && !group_columns.is_empty()
        {
            parsed.indexes.push(ParsedIndex {
                name: unquote_identifier(&tokens[group - 1].text),
                columns: group_columns,
                unique: true,
            });
            return;
        }
        if matches!(at(0).as_deref(), Some("key" | "index")) && group >= 2 && !group_columns.is_empty() {
            parsed.indexes.push(ParsedIndex {
                name: unquote_identifier(&tokens[group - 1].text),
                columns: group_columns,
                unique: false,
            });
            return;
        }
    }
    // FOREIGN KEY / CHECK / EXCLUDE / unnamed UNIQUE / FULLTEXT ...: kept verbatim.
    parsed.constraint_lines.push(js_trim(line).to_string());
}

const CREATE_TABLE_HEADER: &str = r"(?i)^\s*create\s+(?:or\s+replace\s+)?(?:global\s+|local\s+|temporary\s+|temp\s+|unlogged\s+|external\s+)*table\s+(?:if\s+not\s+exists\s+)?";

/// `parseCreateTableStatement`.
fn parse_create_table_statement(statement: &str) -> Option<ParsedCreateTable> {
    let header = re!(CREATE_TABLE_HEADER).find(statement)?;
    let rest = &statement[header.end()..];
    let tokens = tokenize_ddl(rest);
    let body_idx = tokens.iter().position(|tok| tok.text.starts_with('('))?;
    if body_idx == 0 {
        return None;
    }
    let raw_name = &rest[tokens[0].start..tokens[body_idx - 1].end];
    let qualified_name = split_top_level(raw_name, b'.')
        .into_iter()
        .map(|segment| quote_identifier(&unquote_identifier(js_trim(segment))))
        .collect::<Vec<_>>()
        .join(".");

    let mut parsed = ParsedCreateTable { qualified_name, ..Default::default() };
    let body = js_slice(&tokens[body_idx].text, 1, -1);
    for raw_line in split_top_level(body, b',') {
        let line = js_trim(raw_line);
        if line.is_empty() {
            continue;
        }
        let first_word = re!(r"^[A-Za-z_]+").find(line).map(|m| m.as_str().to_lowercase());
        if first_word.as_deref().is_some_and(|word| CONSTRAINT_LINE_KEYWORDS.contains(&word)) {
            parse_constraint_line(line, &mut parsed);
            continue;
        }
        // An unparseable column line makes the whole reconstruction unsafe.
        let (column, inline_pk) = parse_column_line(line)?;
        if inline_pk {
            parsed.pk_columns.push(column.name.clone());
        }
        parsed.columns.push(column);
    }

    let options = &rest[tokens[body_idx].end..];
    if let Some(found) = re!(r"(?i)comment\s*=?\s*('(?:\\'|''|[^'])*')").captures(options) {
        parsed.table_comment = Some(unquote_sql_string(&found[1]));
    }
    Some(parsed)
}

/// `parseCreateIndexStatement`.
fn parse_create_index_statement(statement: &str) -> Option<ParsedIndex> {
    let header = re!(r"(?i)^\s*create\s+(unique\s+)?index\s+(?:concurrently\s+)?(?:if\s+not\s+exists\s+)?")
        .captures(statement)?;
    let whole = header.get(0)?;
    let rest = &statement[whole.end()..];
    let tokens = tokenize_ddl(rest);
    if tokens.len() < 3 || tokens[1].text.to_lowercase() != "on" {
        return None;
    }
    let group_idx = tokens.iter().position(|tok| tok.text.starts_with('('))?;
    if group_idx < 2 {
        return None;
    }
    let columns = parse_key_columns(js_slice(&tokens[group_idx].text, 1, -1));
    if columns.is_empty() {
        return None;
    }
    Some(ParsedIndex { name: unquote_identifier(&tokens[0].text), columns, unique: header.get(1).is_some() })
}

/// `renderParsedCreateTable`.
fn render_parsed_create_table(
    parsed: &ParsedCreateTable,
    qualified_name_override: Option<&str>,
    passthrough: &[String],
) -> String {
    let display_name = qualified_name_override.unwrap_or(&parsed.qualified_name);
    let rows: Vec<ColumnFieldParts> = parsed
        .columns
        .iter()
        .map(|c| ColumnFieldParts {
            name: format!("    {}", quote_identifier(&c.name)),
            r#type: c.r#type.clone(),
            nullable: c.nullable.clone(),
            default_clause: c.default_clause.clone(),
            extra: c.extra.clone(),
            comment_clause: if c.comment.is_empty() {
                String::new()
            } else {
                format!("comment '{}'", c.comment.replace('\'', "''"))
            },
        })
        .collect();
    let mut column_defs = align_column_rows(&rows);
    if !parsed.pk_columns.is_empty() {
        column_defs.push(format!(
            "  primary key ({})",
            parsed.pk_columns.iter().map(|c| quote_key_column(c)).collect::<Vec<_>>().join(", ")
        ));
    }
    for line in &parsed.constraint_lines {
        column_defs.push(format!("  {line}"));
    }
    let close_suffix = match parsed.table_comment.as_deref().filter(|c| !js_trim(c).is_empty()) {
        Some(comment) => format!(" comment '{}';", comment.replace('\'', "''")),
        None => ";".to_string(),
    };
    let mut ddl = format!("create table {display_name} (\n{}\n){close_suffix}", column_defs.join(",\n"));
    if !parsed.indexes.is_empty() {
        let mut lines = vec![String::new()];
        for index in &parsed.indexes {
            let unique = if index.unique { "unique " } else { "" };
            lines.push(format!("create {unique}index {}", quote_identifier(&index.name)));
            lines.push(format!(
                "  on {display_name} ({});",
                index.columns.iter().map(|c| quote_key_column(c)).collect::<Vec<_>>().join(", ")
            ));
        }
        ddl.push('\n');
        ddl.push_str(&lines.join("\n"));
    }
    if !passthrough.is_empty() {
        ddl.push_str("\n\n");
        ddl.push_str(&passthrough.join("\n"));
    }
    ddl
}

/// `reformatHoverDdl`: the backend DDL laid out like [`build_hover_table_sql`]; anything it cannot
/// parse with confidence comes back sanitized but unchanged.
pub fn reformat_hover_ddl(raw_ddl: &str, qualified_name: Option<&str>) -> String {
    let sanitized = sanitize_hover_ddl(raw_ddl);
    let statements: Vec<String> = split_top_level(&sanitized, b';')
        .into_iter()
        .map(|s| js_trim(s).to_string())
        .filter(|s| !s.is_empty())
        .collect();
    // Companion statements can carry semantics this formatter cannot reproduce (PostgreSQL
    // USING / INCLUDE / WHERE index clauses): keep the sanitized backend DDL.
    if statements.len() != 1 {
        return sanitized;
    }
    let create_regex = re!(
        r"(?i)^\s*create\s+(?:or\s+replace\s+)?(?:global\s+|local\s+|temporary\s+|temp\s+|unlogged\s+|external\s+)*table(?-u:\b)"
    );
    let Some(create_idx) = statements.iter().position(|s| create_regex.is_match(s)) else { return sanitized };
    let Some(mut parsed) = parse_create_table_statement(&statements[create_idx]) else { return sanitized };
    if parsed.columns.is_empty() {
        return sanitized;
    }

    // Table suffixes (PARTITION BY, ENGINE, TABLESPACE, ...) are backend-specific: only a bare
    // suffix or a lone COMMENT is rebuilt.
    let create = &statements[create_idx];
    let rest = re!(CREATE_TABLE_HEADER).find(create).map(|h| &create[h.end()..]).unwrap_or("");
    let suffix = tokenize_ddl(rest)
        .into_iter()
        .find(|token| token.text.starts_with('('))
        .map(|token| js_trim(&rest[token.end..]).to_string())
        .unwrap_or_default();
    let without_comment = re!(r"(?i)^comment\s*=?\s*('(?:\\'|''|[^'])*')\s*$").replace(&suffix, "").into_owned();
    if !js_trim(&without_comment).is_empty() {
        return sanitized;
    }

    let mut passthrough = Vec::new();
    for (i, statement) in statements.iter().enumerate() {
        if i == create_idx {
            continue;
        }
        if let Some(found) =
            re!(r"(?is)^comment\s+on\s+table\s+.+?\s+is\s+('(?:\\'|''|[^'])*')\s*$").captures(statement)
        {
            if parsed.table_comment.is_none() {
                parsed.table_comment = Some(unquote_sql_string(&found[1]));
            }
            continue;
        }
        if let Some(found) =
            re!(r"(?is)^comment\s+on\s+column\s+(\S+)\s+is\s+('(?:\\'|''|[^'])*')\s*$").captures(statement)
        {
            let segments = split_top_level(&found[1], b'.');
            let column_name = unquote_identifier(segments.last().copied().unwrap_or(""));
            if let Some(column) =
                parsed.columns.iter_mut().find(|c| c.name.to_lowercase() == column_name.to_lowercase())
            {
                if column.comment.is_empty() {
                    column.comment = unquote_sql_string(&found[2]);
                }
                continue;
            }
        }
        if let Some(index) = parse_create_index_statement(statement) {
            parsed.indexes.push(index);
            continue;
        }
        passthrough.push(format!("{statement};"));
    }
    render_parsed_create_table(&parsed, qualified_name, &passthrough)
}

// ---------------------------------------------------------------------------------------------
// Search and layout (`sqlHoverSearch.ts`, `sqlHoverLayout.ts`)
// ---------------------------------------------------------------------------------------------

/// `HoverSearchMatch`, in UTF-16 units.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HoverSearchMatch {
    pub start: usize,
    pub end: usize,
}

/// `findHoverSearchMatches`: case-insensitive, non-overlapping, literal (a blank query has none).
pub fn find_hover_search_matches(text: &str, query: &str) -> Vec<HoverSearchMatch> {
    let needle = js_trim(query).to_lowercase();
    if needle.is_empty() {
        return Vec::new();
    }
    let haystack = text.to_lowercase();
    let needle_len = js_len(&needle);
    haystack
        .match_indices(&needle)
        .map(|(byte, _)| {
            let start = js_len(&haystack[..byte]);
            HoverSearchMatch { start, end: start + needle_len }
        })
        .collect()
}

/// `SQL_HOVER_SCROLLBAR_MIN_THUMB_WIDTH`.
pub const SCROLLBAR_MIN_THUMB_WIDTH: f32 = 36.;

/// `sqlHoverScrollbarMetrics`' result.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScrollbarMetrics {
    pub max_scroll: f32,
    pub max_thumb_left: f32,
    pub thumb_left: f32,
    pub thumb_width: f32,
}

/// `sqlHoverScrollbarMetrics`.
pub fn scrollbar_metrics(client_width: f32, scroll_width: f32, scroll_left: f32, track_width: f32) -> ScrollbarMetrics {
    let max_scroll = (scroll_width - client_width).max(0.);
    let thumb_width = if max_scroll > 0. {
        SCROLLBAR_MIN_THUMB_WIDTH.max(track_width * (client_width / scroll_width))
    } else {
        track_width
    };
    let max_thumb_left = (track_width - thumb_width).max(0.);
    let thumb_left =
        if max_scroll > 0. { (scroll_left.max(0.).min(max_scroll) / max_scroll) * max_thumb_left } else { 0. };
    ScrollbarMetrics { max_scroll, max_thumb_left, thumb_left, thumb_width }
}

/// The table names a hover cannot resolve twice: the keys already tried (`matchTable` order).
pub fn dedupe_lookups(lookups: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    lookups.iter().filter(|name| seen.insert(name.to_lowercase())).cloned().collect()
}

// ---------------------------------------------------------------------------------------------
// Identifier at a position (`sqlNavigation.ts`, QE:2590 `identifierRangeAt`)
// ---------------------------------------------------------------------------------------------

/// `IdentifierPart`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdentifierPart {
    pub value: String,
    pub start: usize,
    pub end: usize,
    pub quoted: bool,
}

fn is_identifier_char(c: Option<char>) -> bool {
    c.is_some_and(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
}

/// `readQuotedPart`.
fn read_quoted_part(text: &str, start: usize) -> Option<IdentifierPart> {
    let open = crate::sql::tokens::char_at(text, start)?;
    let close = match open {
        '[' => ']',
        '`' | '"' => open,
        _ => return None,
    };
    let mut value = String::new();
    let mut chars = text[start + 1..].char_indices().peekable();
    while let Some((offset, c)) = chars.next() {
        if c == close {
            if chars.peek().is_some_and(|(_, next)| *next == close) {
                value.push(close);
                chars.next();
                continue;
            }
            return Some(IdentifierPart { value, start, end: start + 1 + offset + c.len_utf8(), quoted: true });
        }
        value.push(c);
    }
    None
}

/// `readUnquotedPart`.
fn read_unquoted_part(text: &str, start: usize) -> Option<IdentifierPart> {
    if !is_identifier_char(crate::sql::tokens::char_at(text, start)) {
        return None;
    }
    let end = text[start..].find(|c: char| !is_identifier_char(Some(c))).map_or(text.len(), |at| start + at);
    Some(IdentifierPart { value: text[start..end].to_string(), start, end, quoted: false })
}

fn read_identifier_part(text: &str, start: usize) -> Option<IdentifierPart> {
    read_quoted_part(text, start).or_else(|| read_unquoted_part(text, start))
}

/// `parseQualifiedIdentifier`.
fn parse_qualified_identifier(text: &str, start: usize) -> Option<(Vec<IdentifierPart>, usize, usize)> {
    let first = read_identifier_part(text, start)?;
    let mut end = first.end;
    let mut parts = vec![first];
    while text.as_bytes().get(end) == Some(&b'.') {
        let Some(next) = read_identifier_part(text, end + 1) else { break };
        end = next.end;
        parts.push(next);
    }
    Some((parts, start, end))
}

/// `extractQualifiedIdentifierAt`: the qualified identifier covering `pos` on its line.
pub fn extract_qualified_identifier_at(doc: &str, pos: usize) -> Option<(Vec<IdentifierPart>, usize, usize)> {
    if pos > doc.len() {
        return None;
    }
    let click = if pos == doc.len() {
        let mut p = pos.checked_sub(1)?;
        while !doc.is_char_boundary(p) {
            p -= 1;
        }
        p
    } else {
        pos
    };
    let mut from = click;
    while from > 0 && !matches!(doc.as_bytes()[from - 1], b'\n' | b'\r') {
        from -= 1;
    }
    let mut to = click;
    while to < doc.len() && !matches!(doc.as_bytes()[to], b'\n' | b'\r') {
        to += 1;
    }
    let mut index = from;
    while index < to {
        if doc.is_char_boundary(index) {
            if let Some((parts, start, end)) = parse_qualified_identifier(doc, index) {
                if click >= start && click < end {
                    return Some((parts, start, end));
                }
                index = end.max(index + 1);
                continue;
            }
        }
        index += 1;
    }
    None
}

/// QE `identifierRangeAt`'s result: every part re-quoted so it round-trips through
/// [`split_qualified_identifier`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdentifierRange {
    pub from: usize,
    pub to: usize,
    pub text: String,
}

/// QE:2590 `identifierRangeAt`.
pub fn identifier_range_at(sql: &str, pos: usize) -> Option<IdentifierRange> {
    let (parts, start, end) = extract_qualified_identifier_at(sql, pos)?;
    if parts.len() == 1 && !parts[0].quoted && is_sql_keyword(&parts[0].value) {
        return None;
    }
    let text = parts.iter().map(|part| quote_identifier(&part.value)).collect::<Vec<_>>().join(".");
    (!text.is_empty()).then_some(IdentifierRange { from: start, to: end, text })
}

/// `splitQualifiedIdentifier`.
pub fn split_qualified_identifier(identifier: &str) -> Vec<String> {
    let trimmed = js_trim(identifier);
    if trimmed.is_empty() {
        return Vec::new();
    }
    match parse_qualified_identifier(trimmed, 0) {
        Some((parts, _, end)) if end == trimmed.len() => parts.into_iter().map(|p| p.value).collect(),
        _ => vec![trimmed.to_string()],
    }
}

/// `matchTable`: by name, else by `schema.name` (and database) of the last parts.
pub fn match_table(identifier: &str, tables: &[crate::sql::completion::Table]) -> Option<usize> {
    let parts = split_qualified_identifier(identifier);
    let normalized = if parts.is_empty() { identifier.to_lowercase() } else { parts.join(".").to_lowercase() };
    if let Some(found) = tables.iter().position(|t| t.name.to_lowercase() == normalized) {
        return Some(found);
    }
    if parts.len() >= 2 {
        let qualifier = parts[parts.len() - 2].to_lowercase();
        let name = parts[parts.len() - 1].to_lowercase();
        let database = (parts.len() >= 3).then(|| parts[parts.len() - 3].to_lowercase());
        return tables.iter().position(|t| {
            t.name.to_lowercase() == name
                && t.schema.as_deref().map(str::to_lowercase).as_deref() == Some(qualifier.as_str())
                && database
                    .as_ref()
                    .is_none_or(|database| t.database.as_deref().is_none_or(|d| d.to_lowercase() == *database))
        });
    }
    None
}

/// `sqlObjectHoverDetail` for a table or view row.
pub fn object_hover_detail(kind: HoverObjectKind, schema: Option<&str>) -> String {
    let object = match kind {
        HoverObjectKind::Table => "table",
        HoverObjectKind::View => "view",
        HoverObjectKind::MaterializedView => "materialized view",
    };
    match schema.filter(|s| !s.is_empty()) {
        Some(schema) => format!("{object} in {schema}"),
        None => object.to_string(),
    }
}

/// What a hovered table row is (`sqlObjectNavigationSourceKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HoverObjectKind {
    Table,
    View,
    MaterializedView,
}

impl HoverObjectKind {
    /// From the completion row's `type` / `tableType`.
    pub fn of(table: &crate::sql::completion::Table) -> Self {
        let upper = table.table_type.as_deref().unwrap_or_default().to_uppercase();
        if upper.contains("MATERIALIZED") || table.kind.as_deref() == Some("materialized_view") {
            HoverObjectKind::MaterializedView
        } else if table.kind.as_deref() == Some("view") || upper == "VIEW" {
            HoverObjectKind::View
        } else {
            HoverObjectKind::Table
        }
    }
}

// ---------------------------------------------------------------------------------------------
// `omitDdlIdentifierQuotes` (`lib/sql/ddlDisplay.ts`)
// ---------------------------------------------------------------------------------------------

fn can_render_unquoted(identifier: &str, dialect: &str) -> bool {
    use crate::sql::completion::quoting::{requires_mysql_quote, requires_postgres_quote};
    match dialect {
        "mysql" | "clickhouse" => !requires_mysql_quote(identifier, None),
        "postgres" | "sqlite" | "duckdb" | "generic" => !requires_postgres_quote(identifier, None),
        "sqlserver" => {
            re!(r"^[A-Za-z_][A-Za-z0-9_]*$").is_match(identifier)
                && !requires_mysql_quote(&identifier.to_lowercase(), None)
        }
        "dameng" => !crate::sql::identifier_rules::requires_dameng_quote(identifier),
        "oracle" => !crate::sql::identifier_rules::requires_oracle_quote(identifier),
        _ => false,
    }
}

/// `omitDdlIdentifierQuotes`: dialect quotes removed from safe names, strings and comments kept.
pub fn omit_ddl_identifier_quotes(sql: &str, dialect: &str) -> String {
    use crate::sql::tokens::{tokenize, unquote_identifier as unquote_token, TokenKind, TokenizeOptions};
    let tokens = tokenize(sql, dialect, TokenizeOptions::default());
    let mut result = sql.to_string();
    let replacements: Vec<(usize, usize, String)> = tokens
        .iter()
        .filter(|t| t.kind == TokenKind::QuotedIdentifier)
        .filter_map(|t| {
            let identifier = unquote_token(t);
            can_render_unquoted(&identifier, dialect).then_some((t.span.start, t.span.end, identifier))
        })
        .collect();
    for (start, end, value) in replacements.into_iter().rev() {
        result.replace_range(start..end, &value);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn column(name: &str, data_type: &str) -> HoverColumn {
        HoverColumn { name: name.into(), data_type: data_type.into(), is_nullable: true, ..Default::default() }
    }

    #[test]
    fn sanitize_drops_charset_and_collate() {
        let ddl = "CREATE TABLE `t` (\n  `a` varchar(20) CHARACTER SET utf8mb4 COLLATE utf8mb4_bin\n) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_general_ci;";
        assert_eq!(sanitize_hover_ddl(ddl), "CREATE TABLE `t` (\n  `a` varchar(20)\n) ENGINE=InnoDB;");
    }

    #[test]
    fn owner_tail_is_cut() {
        let ddl = "CREATE TABLE a (x int);\nALTER TABLE public.a OWNER TO me;";
        assert_eq!(ddl_for_hover_preview(ddl), "CREATE TABLE a (x int);");
        assert_eq!(ddl_for_hover_preview("CREATE TABLE a (x int);"), "CREATE TABLE a (x int);");
    }

    #[test]
    fn built_ddl_aligns_columns_and_adds_keys() {
        let mut id = column("id", "bigint");
        id.is_nullable = false;
        id.is_primary_key = true;
        let mut name = column("name", "varchar");
        name.character_maximum_length = Some(40);
        name.column_default = Some("x".into());
        let indexes = vec![HoverIndex {
            name: "idx_name".into(),
            columns: vec!["name".into()],
            is_unique: true,
            is_primary: false,
        }];
        let sql = build_hover_table_sql("\"public\".\"t\"", &[id, name], &indexes, Some("T's"));
        assert_eq!(
            sql,
            // The default column is padded on every row, also where it is empty.
            "create table \"public\".\"t\" (\n    \"id\"   bigint                  not null,\n    \"name\" varchar(40) default 'x' null,\n  primary key (\"id\")\n) comment 'T''s';\n\ncreate unique index \"idx_name\"\n  on \"public\".\"t\" (\"name\");"
        );
    }

    #[test]
    fn default_values_are_quoted_unless_literal() {
        assert_eq!(format_default_value("'a'"), "'a'");
        assert_eq!(format_default_value("12.5"), "12.5");
        assert_eq!(format_default_value("NULL"), "NULL");
        assert_eq!(format_default_value("now()"), "now()");
        assert_eq!(format_default_value("open"), "'open'");
    }

    #[test]
    fn reformat_realigns_a_mysql_table() {
        let ddl = "CREATE TABLE `orders` (\n  `id` bigint NOT NULL AUTO_INCREMENT,\n  `status` varchar(20) DEFAULT NULL,\n  PRIMARY KEY (`id`)\n) ENGINE=InnoDB AUTO_INCREMENT=42 DEFAULT CHARSET=utf8mb4;";
        let out = reformat_hover_ddl(ddl, None);
        // ENGINE is a backend-specific suffix: the sanitized raw DDL comes back.
        assert_eq!(
            out,
            "CREATE TABLE `orders` (\n  `id` bigint NOT NULL AUTO_INCREMENT,\n  `status` varchar(20) DEFAULT NULL,\n  PRIMARY KEY (`id`)\n) ENGINE=InnoDB AUTO_INCREMENT=42;"
        );
        let plain = "create table t (a int not null primary key, b text comment 'hi')";
        let out = reformat_hover_ddl(plain, Some("\"t\""));
        assert!(out.starts_with("create table \"t\" (\n    \"a\" int  not null,"));
        assert!(out.contains("primary key (\"a\")"));
    }

    #[test]
    fn copying_collapses_alignment_padding_only() {
        let text = "create table t (\n    \"id\"   bigint       not null,\n    'a   b' x\n);";
        assert_eq!(
            normalize_aligned_sql_whitespace(text),
            "create table t (\n    \"id\" bigint not null,\n    'a   b' x\n);"
        );
    }

    #[test]
    fn qualified_names_are_quoted_per_segment() {
        assert_eq!(quote_qualified_name("public.orders"), "\"public\".\"orders\"");
        assert_eq!(quote_qualified_name("\"a b\".c"), "\"a b\".\"c\"");
        assert_eq!(quote_identifier("a\"b"), "\"a\"\"b\"");
    }

    #[test]
    fn search_is_literal_case_insensitive_and_non_overlapping() {
        let found = find_hover_search_matches("aaa", "aa");
        assert_eq!(found, vec![HoverSearchMatch { start: 0, end: 2 }]);
        assert!(find_hover_search_matches("x", "  ").is_empty());
        assert_eq!(find_hover_search_matches("多字节 文本 多", "多").len(), 2);
        assert_eq!(find_hover_search_matches("a(b)", "(b)").len(), 1);
    }

    #[test]
    fn scrollbar_thumb_follows_the_scroll() {
        let none = scrollbar_metrics(400., 400., 0., 300.);
        assert_eq!((none.max_scroll, none.thumb_left, none.thumb_width), (0., 0., 300.));
        let half = scrollbar_metrics(400., 800., 200., 300.);
        assert_eq!((half.thumb_width, half.thumb_left), (150., 75.));
        let tiny = scrollbar_metrics(100., 10_000., 0., 300.);
        assert_eq!(tiny.thumb_width, SCROLLBAR_MIN_THUMB_WIDTH);
    }

    #[test]
    fn scope_matching_ignores_case_and_blank_parts() {
        let scope = HoverScope { catalog: None, database: "App".into(), schema: Some("public".into()) };
        assert!(table_matches_scope(None, Some("app"), Some("PUBLIC"), &scope));
        assert!(!table_matches_scope(None, Some("other"), Some("public"), &scope));
        assert!(!table_matches_scope(None, Some("app"), Some("sales"), &scope));
    }

    #[test]
    fn identifiers_are_found_with_quotes_and_qualifiers() {
        let sql = "select * from public.\"my table\" t";
        let at = sql.find("my").unwrap();
        let found = identifier_range_at(sql, at).expect("identifier");
        assert_eq!(found.text, "\"public\".\"my table\"");
        assert_eq!(&sql[found.from..found.to], "public.\"my table\"");
        assert_eq!(split_qualified_identifier(&found.text), vec!["public".to_string(), "my table".to_string()]);
        // A keyword on its own is no identifier; neither is whitespace.
        assert!(identifier_range_at("select 1", 2).is_none());
        assert!(identifier_range_at("a  b", 2).is_none());
    }

    #[test]
    fn tables_match_by_name_or_schema_and_name() {
        use crate::sql::completion::Table;
        let tables = vec![
            Table { name: "Orders".into(), schema: Some("sales".into()), ..Default::default() },
            Table { name: "users".into(), ..Default::default() },
        ];
        assert_eq!(match_table("users", &tables), Some(1));
        assert_eq!(match_table("sales.orders", &tables), Some(0));
        assert_eq!(match_table("hr.orders", &tables), None);
        assert_eq!(match_table("db.sales.ORDERS", &tables), Some(0));
    }

    #[test]
    fn safe_identifier_quotes_are_dropped_from_ddl() {
        let ddl = "create table \"orders\" (\"id\" int, \"Order Id\" int, 'x' text);";
        assert_eq!(
            omit_ddl_identifier_quotes(ddl, "postgres"),
            "create table orders (id int, \"Order Id\" int, 'x' text);"
        );
        let mysql = "create table `t` (`select` int, `a` int);";
        assert_eq!(omit_ddl_identifier_quotes(mysql, "mysql"), "create table t (`select` int, a int);");
        // Oracle / Dameng: uppercase ordinary names lose their quotes, reserved and lowercase keep them.
        assert_eq!(
            omit_ddl_identifier_quotes(
                "CREATE TABLE \"APP\".\"ORDERS\" (\"ID\" NUMBER, \"LEVEL\" NUMBER, \"note\" CLOB)",
                "oracle"
            ),
            "CREATE TABLE APP.ORDERS (ID NUMBER, \"LEVEL\" NUMBER, \"note\" CLOB)"
        );
        assert_eq!(
            omit_ddl_identifier_quotes("CREATE TABLE \"T_1\" (\"SELECT\" INT)", "dameng"),
            "CREATE TABLE T_1 (\"SELECT\" INT)"
        );
    }

    #[test]
    fn hover_detail_names_the_object_and_schema() {
        assert_eq!(object_hover_detail(HoverObjectKind::View, Some("public")), "view in public");
        assert_eq!(object_hover_detail(HoverObjectKind::Table, None), "table");
        assert_eq!(object_hover_detail(HoverObjectKind::MaterializedView, Some("")), "materialized view");
    }
}
