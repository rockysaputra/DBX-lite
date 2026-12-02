//! SQL template parameters: a port of `lib/sql/sqlParameters.ts` (`SP`).
//!
//! Five placeholder syntaxes are recognised (`SP:10`): positional `?`, named `:name`, shell
//! `${name}`, MyBatis `#{name}` (with `<foreach>` and `<where>`) and SQL Server `@name`. Strings,
//! comments, dollar quotes, PostgreSQL `?` operators and slices, DuckDB struct literals, Doris
//! complex types, Oracle / Dameng trigger pseudo-records, MySQL routine labels and native SQL
//! Server variables are skipped exactly as Vue skips them.
//!
//! Vue indexes strings by UTF-16 code unit, so the scanner works on `u16` units: a lone surrogate
//! never matches `\p{L}`, as in JS. Results are plain Rust strings.

use std::collections::HashSet;
use std::sync::OnceLock;

use dbx_core::models::connection::DatabaseType;
use regex::Regex;

use crate::query::rules::is_js_ws;

// ---------------------------------------------------------------------------------------------
// Public types
// ---------------------------------------------------------------------------------------------

/// `SqlParameterSyntax`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ParamSyntax {
    Positional,
    Named,
    Shell,
    Mybatis,
    Sqlserver,
}

impl ParamSyntax {
    /// `PARAMETER_SYNTAX_KEYS` order (`sqlVariableSyntax.ts:48`).
    pub const ALL: [ParamSyntax; 5] =
        [ParamSyntax::Positional, ParamSyntax::Named, ParamSyntax::Shell, ParamSyntax::Mybatis, ParamSyntax::Sqlserver];

    pub fn as_str(self) -> &'static str {
        match self {
            ParamSyntax::Positional => "positional",
            ParamSyntax::Named => "named",
            ParamSyntax::Shell => "shell",
            ParamSyntax::Mybatis => "mybatis",
            ParamSyntax::Sqlserver => "sqlserver",
        }
    }

    pub fn parse(name: &str) -> Option<ParamSyntax> {
        ParamSyntax::ALL.into_iter().find(|syntax| syntax.as_str() == name)
    }

    /// `syntaxLabels` of `SqlParameterDialog.vue:42` (code symbols, not translated).
    pub fn label(self) -> &'static str {
        match self {
            ParamSyntax::Positional => "?",
            ParamSyntax::Named => ":name",
            ParamSyntax::Shell => "${name}",
            ParamSyntax::Mybatis => "#{name}",
            ParamSyntax::Sqlserver => "@name",
        }
    }
}

/// `SqlParameterValueKind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ParamKind {
    String,
    Number,
    Boolean,
    Null,
    Raw,
}

impl ParamKind {
    /// `parameterKinds` (`SqlParameterDialog.vue:40`).
    pub const ALL: [ParamKind; 5] =
        [ParamKind::String, ParamKind::Number, ParamKind::Boolean, ParamKind::Null, ParamKind::Raw];

    pub fn as_str(self) -> &'static str {
        match self {
            ParamKind::String => "string",
            ParamKind::Number => "number",
            ParamKind::Boolean => "boolean",
            ParamKind::Null => "null",
            ParamKind::Raw => "raw",
        }
    }

    pub fn parse(name: &str) -> Option<ParamKind> {
        ParamKind::ALL.into_iter().find(|kind| kind.as_str() == name)
    }
}

/// `SqlParameterInput`: the kind and the text the user typed. A boolean keeps its text (Vue
/// renders `yes`, `t`, `1` ... as `TRUE` and anything else as a quoted string).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ParamValue {
    pub kind: ParamKind,
    pub value: String,
}

impl ParamValue {
    pub fn new(kind: ParamKind, value: impl Into<String>) -> Self {
        ParamValue { kind, value: value.into() }
    }

    /// `{ kind: "string", value: "" }`, the dialog's default.
    pub fn empty() -> Self {
        ParamValue::new(ParamKind::String, "")
    }
}

/// `SqlParameterDescriptor`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParamDescriptor {
    pub key: String,
    pub name: String,
    pub syntax: ParamSyntax,
    pub token: String,
    /// A MyBatis `<foreach>` collection.
    pub collection: bool,
}

/// `SqlParameterOptions`: `enabled: None` recognises every syntax; `Some(&[])` none.
#[derive(Debug, Clone, Copy, Default)]
pub struct ParamOptions<'a> {
    pub db: Option<DatabaseType>,
    pub enabled: Option<&'a [ParamSyntax]>,
}

impl<'a> ParamOptions<'a> {
    pub fn new(db: Option<DatabaseType>, enabled: Option<&'a [ParamSyntax]>) -> Self {
        ParamOptions { db, enabled }
    }

    fn db_name(&self) -> Option<&'static str> {
        self.db.map(DatabaseType::as_str)
    }

    fn enabled(&self, syntax: ParamSyntax) -> bool {
        self.enabled.is_none_or(|list| list.contains(&syntax))
    }
}

// ---------------------------------------------------------------------------------------------
// Public API
// ---------------------------------------------------------------------------------------------

/// `extractSqlParameterDescriptors` (`SP:169`).
pub fn extract_parameters(
    sql: &str,
    db: Option<DatabaseType>,
    enabled: Option<&[ParamSyntax]>,
) -> Vec<ParamDescriptor> {
    let units: Vec<u16> = sql.encode_utf16().collect();
    extract_units(&units, &ParamOptions::new(db, enabled))
}

/// `substituteSqlParameters` (`SP:204`). A key missing from `values` is an empty string; when a
/// key is listed twice the last entry wins (a JS object).
pub fn substitute_parameters(
    sql: &str,
    values: &[(String, ParamValue)],
    db: Option<DatabaseType>,
    enabled: Option<&[ParamSyntax]>,
) -> String {
    let units: Vec<u16> = sql.encode_utf16().collect();
    String::from_utf16_lossy(&substitute_units(&units, values, &ParamOptions::new(db, enabled)))
}

/// `sqlParameterLiteral` (`SP:366`).
pub fn parameter_literal(input: &ParamValue) -> String {
    match input.kind {
        ParamKind::Null => "NULL".into(),
        ParamKind::Raw | ParamKind::Number => {
            let trimmed = js_trim(&input.value);
            if trimmed.is_empty() {
                "NULL".into()
            } else {
                trimmed.to_string()
            }
        }
        ParamKind::Boolean => normalize_boolean_literal(&input.value),
        ParamKind::String => quote_sql_string(&input.value),
    }
}

/// `readSqlBracedParameterAt` (`SP:152`) with `start` and the returned range in UTF-16 units.
pub fn read_braced_parameter_at(
    sql: &str,
    start: usize,
    enabled: Option<&[ParamSyntax]>,
) -> Option<(ParamDescriptor, std::ops::Range<usize>)> {
    let units: Vec<u16> = sql.encode_utf16().collect();
    let options = ParamOptions::new(None, enabled);
    read_braced_at(&units, start, &options).map(|occ| {
        let range = occ.start..occ.end;
        (occ.descriptor(), range)
    })
}

/// `supportsSqlTemplateParameters` (`useSqlExecution.ts:809`) over the connection's raw `db_type`.
pub fn supports_template_parameters(db_type: Option<&str>, sql: &str) -> bool {
    let Some(db_type) = db_type else { return false };
    match db_type {
        "meilisearch" => false,
        "elasticsearch" | "easysearch" => crate::query::rules::parse_es_rest_request_target(sql).is_none(),
        _ => !matches!(db_type, "redis" | "mongodb" | "victoriametrics"),
    }
}

// ---------------------------------------------------------------------------------------------
// Character classes (JS regexes over one code unit)
// ---------------------------------------------------------------------------------------------

/// Out of range (`sql[i]` is `undefined`).
const NONE: u16 = 0xFFFF;

fn c(s: &[u16], i: usize) -> u16 {
    s.get(i).copied().unwrap_or(NONE)
}

fn prev(s: &[u16], i: usize) -> u16 {
    if i == 0 {
        NONE
    } else {
        c(s, i - 1)
    }
}

fn letter_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^\p{L}$").expect("letter class"))
}

pub(crate) fn is_letter_char(ch: char) -> bool {
    if ch.is_ascii() {
        ch.is_ascii_alphabetic()
    } else {
        let mut buf = [0u8; 4];
        letter_re().is_match(ch.encode_utf8(&mut buf))
    }
}

/// `[\p{L}_]` (`PARAMETER_NAME_START_RE`).
pub(crate) fn is_name_start_char(ch: char) -> bool {
    ch == '_' || is_letter_char(ch)
}

/// `[\p{L}\p{N}_]` (`PARAMETER_NAME_CHAR_RE`).
pub(crate) fn is_name_char_char(ch: char) -> bool {
    ch == '_' || ch.is_numeric() || is_letter_char(ch)
}

fn unit_char(u: u16) -> Option<char> {
    if u == NONE {
        return None;
    }
    char::from_u32(u32::from(u))
}

pub(crate) fn is_name_start(u: u16) -> bool {
    unit_char(u).is_some_and(is_name_start_char)
}

pub(crate) fn is_name_char(u: u16) -> bool {
    unit_char(u).is_some_and(is_name_char_char)
}

pub(crate) fn is_space(u: u16) -> bool {
    u != NONE && is_js_ws(u)
}

const fn ch(b: u8) -> u16 {
    b as u16
}

/// `str.trim()` with JS white space.
pub fn js_trim(text: &str) -> &str {
    text.trim_matches(|ch: char| (ch as u32) <= 0xFFFF && is_js_ws(ch as u32 as u16))
}

/// `PARAMETER_NAME_RE` (`SP:62`): dotted segments of `[\p{L}_][\p{L}\p{N}_]*`.
pub(crate) fn is_parameter_name(name: &str) -> bool {
    !name.is_empty()
        && name.split('.').all(|segment| {
            let mut chars = segment.chars();
            chars.next().is_some_and(is_name_start_char) && chars.all(is_name_char_char)
        })
}

// ---------------------------------------------------------------------------------------------
// Unit helpers
// ---------------------------------------------------------------------------------------------

fn text(s: &[u16], from: usize, to: usize) -> String {
    let len = s.len();
    let (from, to) = (from.min(len), to.min(len));
    if from >= to {
        return String::new();
    }
    String::from_utf16_lossy(&s[from..to])
}

fn units(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

/// `sql.indexOf(needle, from)`.
fn index_of(s: &[u16], needle: &[u16], from: usize) -> Option<usize> {
    if needle.is_empty() {
        return Some(from.min(s.len()));
    }
    if from >= s.len() || needle.len() > s.len() {
        return None;
    }
    (from..=s.len() - needle.len()).find(|&i| &s[i..i + needle.len()] == needle)
}

fn index_of_unit(s: &[u16], unit: u16, from: usize) -> Option<usize> {
    s.get(from..)?.iter().position(|&u| u == unit).map(|p| p + from)
}

/// `sql.lastIndexOf(needle, from)`: the last match starting at or before `from`.
fn last_index_of(s: &[u16], needle: &[u16], from: usize) -> Option<usize> {
    if needle.len() > s.len() {
        return None;
    }
    let last_start = from.min(s.len() - needle.len());
    (0..=last_start).rev().find(|&i| &s[i..i + needle.len()] == needle)
}

fn starts_with_at(s: &[u16], at: usize, needle: &str) -> bool {
    let needle = units(needle);
    s.get(at..at + needle.len()).is_some_and(|slice| slice == needle.as_slice())
}

/// `sql.slice(start, start + word.length).toLowerCase() === word` for an ASCII lowercase `word`.
fn slice_lower_eq(s: &[u16], start: usize, word: &str) -> bool {
    let first = c(s, start);
    let w0 = u16::from(word.as_bytes()[0]);
    if first < 128 && (first as u8).to_ascii_lowercase() as u16 != w0 {
        return false;
    }
    let end = (start + word.encode_utf16().count()).min(s.len());
    if start >= end {
        return false;
    }
    let slice = &s[start..end];
    if slice.iter().all(|&u| u < 128) {
        return slice.len() == word.len()
            && slice.iter().zip(word.bytes()).all(|(&u, b)| (u as u8).to_ascii_lowercase() == b);
    }
    String::from_utf16_lossy(slice).to_lowercase() == word
}

// ---------------------------------------------------------------------------------------------
// Occurrences
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Replacement {
    StringFragment,
    QuotedString,
    MybatisForeach,
    MybatisWhere,
}

#[derive(Debug, Clone)]
struct Foreach {
    item: String,
    index: Option<String>,
    open: String,
    separator: String,
    close: String,
    body: Vec<u16>,
}

#[derive(Debug, Clone)]
struct Occurrence {
    key: String,
    name: String,
    syntax: ParamSyntax,
    token: String,
    collection: bool,
    start: usize,
    end: usize,
    replacement: Option<Replacement>,
    foreach: Option<Foreach>,
    where_body: Option<Vec<u16>>,
}

impl Occurrence {
    fn simple(key: String, syntax: ParamSyntax, token: String, start: usize, end: usize) -> Self {
        Occurrence {
            name: key.clone(),
            key,
            syntax,
            token,
            collection: false,
            start,
            end,
            replacement: None,
            foreach: None,
            where_body: None,
        }
    }

    fn descriptor(&self) -> ParamDescriptor {
        ParamDescriptor {
            key: self.key.clone(),
            name: self.name.clone(),
            syntax: self.syntax,
            token: self.token.clone(),
            collection: self.collection,
        }
    }
}

fn read_braced_at(s: &[u16], start: usize, options: &ParamOptions) -> Option<Occurrence> {
    let syntax = match (c(s, start), c(s, start + 1)) {
        (b, o) if b == ch(b'$') && o == ch(b'{') => ParamSyntax::Shell,
        (b, o) if b == ch(b'#') && o == ch(b'{') => ParamSyntax::Mybatis,
        _ => return None,
    };
    if !options.enabled(syntax) {
        return None;
    }
    let close = index_of_unit(s, ch(b'}'), start + 2)?;
    let raw = text(s, start + 2, close);
    let name = js_trim(&raw).to_string();
    if !is_parameter_name(&name) {
        return None;
    }
    Some(Occurrence::simple(name, syntax, text(s, start, close + 1), start, close + 1))
}

fn extract_units(s: &[u16], options: &ParamOptions) -> Vec<ParamDescriptor> {
    let mut names: HashSet<String> = HashSet::new();
    let mut descriptors: Vec<ParamDescriptor> = Vec::new();
    fn append(names: &mut HashSet<String>, descriptors: &mut Vec<ParamDescriptor>, descriptor: ParamDescriptor) {
        if names.contains(&descriptor.key) {
            if descriptor.collection {
                if let Some(existing) = descriptors.iter_mut().find(|item| item.key == descriptor.key) {
                    existing.token = descriptor.token;
                    existing.collection = true;
                }
            }
            return;
        }
        names.insert(descriptor.key.clone());
        descriptors.push(descriptor);
    }
    for occurrence in find_occurrences(s, options) {
        if occurrence.replacement == Some(Replacement::MybatisWhere) {
            if let Some(body) = &occurrence.where_body {
                for nested in extract_units(body, options) {
                    append(&mut names, &mut descriptors, nested);
                }
                continue;
            }
        }
        append(&mut names, &mut descriptors, occurrence.descriptor());
        if occurrence.replacement == Some(Replacement::MybatisForeach) {
            if let Some(foreach) = &occurrence.foreach {
                for nested in extract_units(&foreach.body, options) {
                    if nested.key != foreach.item && Some(&nested.key) != foreach.index.as_ref() {
                        append(&mut names, &mut descriptors, nested);
                    }
                }
            }
        }
    }
    descriptors
}

fn lookup<'v>(values: &'v [(String, ParamValue)], key: &str) -> Option<&'v ParamValue> {
    values.iter().rev().find(|(name, _)| name == key).map(|(_, value)| value)
}

fn substitute_units(s: &[u16], values: &[(String, ParamValue)], options: &ParamOptions) -> Vec<u16> {
    let occurrences = find_occurrences(s, options);
    if occurrences.is_empty() {
        return s.to_vec();
    }
    let decode = occurrences.iter().any(|o| o.syntax == ParamSyntax::Mybatis);
    let mut result: Vec<u16> = Vec::with_capacity(s.len());
    let mut cursor = 0;
    for occurrence in &occurrences {
        result.extend_from_slice(&s[cursor.min(s.len())..occurrence.start.min(s.len()).max(cursor.min(s.len()))]);
        if occurrence.replacement == Some(Replacement::MybatisWhere) {
            if let Some(body) = &occurrence.where_body {
                result.extend(render_where(body, values, options));
                cursor = occurrence.end;
                continue;
            }
        }
        let input = lookup(values, &occurrence.key).cloned().unwrap_or_else(ParamValue::empty);
        if occurrence.replacement == Some(Replacement::MybatisForeach) {
            if let Some(foreach) = &occurrence.foreach {
                result.extend(render_foreach(foreach, &input, values, options));
                cursor = occurrence.end;
                continue;
            }
        }
        // An empty Raw SQL value leaves the placeholder unresolved.
        if input.kind == ParamKind::Raw && js_trim(&input.value).is_empty() {
            result.extend(units(&occurrence.token));
            cursor = occurrence.end;
            continue;
        }
        let rendered = match occurrence.replacement {
            Some(Replacement::StringFragment) => input.value.replace('\'', "''"),
            Some(Replacement::QuotedString) => quoted_string(&input),
            _ => parameter_literal(&input),
        };
        result.extend(units(&rendered));
        cursor = occurrence.end;
    }
    if cursor < s.len() {
        result.extend_from_slice(&s[cursor..]);
    }
    if decode {
        decode_xml_comparison_entities(&result, options.db_name())
    } else {
        result
    }
}

fn render_where(body: &[u16], values: &[(String, ParamValue)], options: &ParamOptions) -> Vec<u16> {
    let substituted = String::from_utf16_lossy(&substitute_units(body, values, options));
    let body = js_trim(&substituted);
    if body.is_empty() {
        return Vec::new();
    }
    static LEADING: OnceLock<Regex> = OnceLock::new();
    let leading = LEADING.get_or_init(|| Regex::new(r"(?i)^(?:AND|OR)\s+").expect("where conjunction"));
    units(&format!("WHERE {}", leading.replace(body, "")))
}

fn render_foreach(
    foreach: &Foreach,
    input: &ParamValue,
    values: &[(String, ParamValue)],
    options: &ParamOptions,
) -> Vec<u16> {
    let items = parse_parameter_list(&input.value);
    if items.is_empty() {
        return units(&format!("{}NULL{}", foreach.open, foreach.close));
    }
    let rendered: Vec<String> = items
        .into_iter()
        .enumerate()
        .map(|(index, item)| {
            let item_input = match item {
                None => ParamValue::new(ParamKind::Null, "NULL"),
                Some(text) => ParamValue::new(input.kind, text),
            };
            let mut iteration = values.to_vec();
            iteration.push((foreach.item.clone(), item_input));
            if let Some(index_name) = &foreach.index {
                iteration.push((index_name.clone(), ParamValue::new(ParamKind::Number, index.to_string())));
            }
            String::from_utf16_lossy(&substitute_units(&foreach.body, &iteration, options))
        })
        .collect();
    units(&format!("{}{}{}", foreach.open, rendered.join(&foreach.separator), foreach.close))
}

/// `parseSqlParameterList`: each item as `String(item)`, `None` for a JSON `null`.
fn parse_parameter_list(raw: &str) -> Vec<Option<String>> {
    let value = js_trim(raw);
    if value.is_empty() {
        return Vec::new();
    }
    if value.starts_with('[') {
        let Ok(serde_json::Value::Array(items)) = serde_json::from_str::<serde_json::Value>(value) else {
            return Vec::new();
        };
        let mut out = Vec::with_capacity(items.len());
        for item in items {
            match item {
                serde_json::Value::Null => out.push(None),
                serde_json::Value::String(text) => out.push(Some(text)),
                serde_json::Value::Bool(flag) => out.push(Some(flag.to_string())),
                serde_json::Value::Number(number) => out.push(Some(js_number_text(&number))),
                _ => return Vec::new(),
            }
        }
        return out;
    }
    split_comma_separated(value).into_iter().map(|item| Some(unquote_list_value(&item))).collect()
}

/// `String(number)` for a parsed JSON number.
fn js_number_text(number: &serde_json::Number) -> String {
    match number.as_i64() {
        Some(int) if int.unsigned_abs() <= 9_007_199_254_740_992 => int.to_string(),
        _ => crate::grid::edit::coercion::js_number_string(number.as_f64().unwrap_or(f64::NAN)),
    }
}

fn split_comma_separated(value: &str) -> Vec<String> {
    let s = units(value);
    let mut items = Vec::new();
    let mut start = 0;
    let mut quote: u16 = 0;
    let mut i = 0;
    while i < s.len() {
        let u = s[i];
        if quote != 0 {
            if u == ch(b'\\') && quote == ch(b'"') && i + 1 < s.len() {
                i += 1;
            } else if u == quote {
                if c(&s, i + 1) == quote {
                    i += 1;
                } else {
                    quote = 0;
                }
            }
            i += 1;
            continue;
        }
        if u == ch(b'\'') || u == ch(b'"') {
            quote = u;
        } else if u == ch(b',') {
            items.push(js_trim(&text(&s, start, i)).to_string());
            start = i + 1;
        }
        i += 1;
    }
    items.push(js_trim(&text(&s, start, s.len())).to_string());
    items
}

fn unquote_list_value(value: &str) -> String {
    let s = units(value);
    if s.len() < 2 || s[0] != s[s.len() - 1] || (s[0] != ch(b'\'') && s[0] != ch(b'"')) {
        return value.to_string();
    }
    let inner = text(&s, 1, s.len() - 1);
    if s[0] == ch(b'\'') {
        return inner.replace("''", "'");
    }
    match serde_json::from_str::<String>(value) {
        Ok(parsed) => parsed,
        Err(_) => inner.replace("\"\"", "\""),
    }
}

fn decode_xml_comparison_entities(s: &[u16], db: Option<&str>) -> Vec<u16> {
    let mut result: Vec<u16> = Vec::with_capacity(s.len());
    let mut cursor = 0;
    let mut i = 0;
    while i < s.len() {
        let u = s[i];
        let next = c(s, i + 1);
        if u == ch(b'\'') || u == ch(b'"') || u == ch(b'`') {
            i = skip_quoted(s, i, u);
            continue;
        }
        if u == ch(b'[') {
            i = skip_bracket_identifier(s, i, db);
            continue;
        }
        if u == ch(b'-') && next == ch(b'-') {
            i = skip_line(s, i + 2);
            continue;
        }
        if u == ch(b'/') && next == ch(b'*') {
            i = skip_block_comment(s, i + 2);
            continue;
        }
        if is_hash_line_comment(s, i) {
            i = skip_line(s, i + 1);
            continue;
        }
        if u == ch(b'$') {
            if let Some(marker) = read_dollar_quote_marker(s, i) {
                i = index_of(s, &marker, i + marker.len()).map_or(s.len(), |end| end + marker.len());
                continue;
            }
        }
        let replacement = if starts_with_at(s, i, "&lt;") {
            Some(ch(b'<'))
        } else if starts_with_at(s, i, "&gt;") {
            Some(ch(b'>'))
        } else {
            None
        };
        if let Some(replacement) = replacement {
            result.extend_from_slice(&s[cursor..i]);
            result.push(replacement);
            i += 4;
            cursor = i;
            continue;
        }
        i += 1;
    }
    if cursor < s.len() {
        result.extend_from_slice(&s[cursor..]);
    }
    result
}

// ---------------------------------------------------------------------------------------------
// The scanner (`findSqlParameterOccurrences`, SP:375)
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct PgBracket {
    constructor: bool,
    parenthesis_depth: usize,
}

fn find_occurrences(s: &[u16], options: &ParamOptions) -> Vec<Occurrence> {
    let mut occurrences: Vec<Occurrence> = Vec::new();
    let db = options.db_name();
    let native = collect_native_sqlserver_parameters(s, db);
    let supports_named = db != Some("saphana");
    let named_on = supports_named && options.enabled(ParamSyntax::Named);
    let complex_separators = if named_on { collect_complex_type_field_separators(s, db) } else { HashSet::new() };
    let duckdb_separators =
        if named_on && db == Some("duckdb") { collect_duckdb_struct_field_separators(s) } else { HashSet::new() };
    let trigger_starts = if named_on { collect_trigger_pseudo_record_field_starts(s, db) } else { HashSet::new() };
    let mut i = 0;
    let mut dollar_end: Option<Vec<u16>> = None;
    let mut positional_index = 0;
    let mut paren_depth: usize = 0;
    let mut pg_brackets: Vec<PgBracket> = Vec::new();
    let postgres = db == Some("postgres");

    while i < s.len() {
        if let Some(marker) = dollar_end.take() {
            match index_of(s, &marker, i) {
                None => break,
                Some(end) => {
                    i = end + marker.len();
                    continue;
                }
            }
        }
        let u = s[i];
        let next = c(s, i + 1);

        if u == ch(b'<') && options.enabled(ParamSyntax::Mybatis) {
            if let Some((collection, foreach, end)) = read_mybatis_foreach_at(s, i, db) {
                occurrences.push(Occurrence {
                    key: collection.clone(),
                    name: collection,
                    syntax: ParamSyntax::Mybatis,
                    token: "<foreach>".into(),
                    collection: true,
                    start: i,
                    end,
                    replacement: Some(Replacement::MybatisForeach),
                    foreach: Some(foreach),
                    where_body: None,
                });
                i = end;
                continue;
            }
            if let Some((body, end)) = read_mybatis_where_at(s, i) {
                occurrences.push(Occurrence {
                    key: String::new(),
                    name: String::new(),
                    syntax: ParamSyntax::Mybatis,
                    token: "<where>".into(),
                    collection: false,
                    start: i,
                    end,
                    replacement: Some(Replacement::MybatisWhere),
                    foreach: None,
                    where_body: Some(body),
                });
                i = end;
                continue;
            }
        }

        if u == ch(b'\'') || u == ch(b'"') {
            if let Some(quoted) = try_read_quoted_braced(s, i, u, options) {
                i = quoted.end;
                occurrences.push(quoted);
                continue;
            }
            let quoted_end = skip_quoted(s, i, u);
            // Double quotes can delimit identifiers: only plain single-quoted values interpolate.
            if u == ch(b'\'') && !has_string_literal_prefix(s, i) {
                occurrences.extend(collect_embedded_quoted_braced(s, i + 1, quoted_end, options));
            }
            i = quoted_end;
            continue;
        }
        if u == ch(b'`') {
            i = skip_quoted(s, i, u);
            continue;
        }
        if postgres && u == ch(b'(') {
            paren_depth += 1;
            i += 1;
            continue;
        }
        if postgres && u == ch(b')') {
            paren_depth = paren_depth.saturating_sub(1);
            i += 1;
            continue;
        }
        if u == ch(b'[') {
            if postgres {
                let parent = pg_brackets.last().is_some_and(|b| b.constructor);
                pg_brackets.push(PgBracket {
                    constructor: is_postgres_array_constructor_bracket(s, i, parent),
                    parenthesis_depth: paren_depth,
                });
                i += 1;
                continue;
            }
            i = skip_bracket_identifier(s, i, db);
            continue;
        }
        if postgres && u == ch(b']') {
            pg_brackets.pop();
            i += 1;
            continue;
        }
        if u == ch(b'-') && next == ch(b'-') {
            i = skip_line(s, i + 2);
            continue;
        }
        if u == ch(b'/') && next == ch(b'*') {
            i = skip_block_comment(s, i + 2);
            continue;
        }
        if u == ch(b'?') && options.enabled(ParamSyntax::Positional) {
            if is_postgres_question_mark_operator(s, i, db) {
                i += 1;
                continue;
            }
            positional_index += 1;
            let key = format!("?{positional_index}");
            occurrences.push(Occurrence::simple(key, ParamSyntax::Positional, "?".into(), i, i + 1));
            i += 1;
            continue;
        }
        if u == ch(b':') && named_on {
            let name = read_parameter_name(s, i + 1);
            if !name.is_empty() {
                let len = name.encode_utf16().count();
                let slice_sep = pg_brackets
                    .last()
                    .is_some_and(|context| !context.constructor && context.parenthesis_depth == paren_depth);
                if prev(s, i) != ch(b':')
                    && next != ch(b'=')
                    && !complex_separators.contains(&i)
                    && !duckdb_separators.contains(&i)
                    && !slice_sep
                    && !is_duckdb_compact_prefix_alias_separator(s, i, db)
                    && !trigger_starts.contains(&i)
                    && !is_mysql_routine_label_separator(s, i, &name, db)
                {
                    let token = text(s, i, i + 1 + len);
                    occurrences.push(Occurrence::simple(name, ParamSyntax::Named, token, i, i + 1 + len));
                    i += 1 + len;
                    continue;
                }
            }
        }
        if (u == ch(b'$') || u == ch(b'#')) && next == ch(b'{') {
            if let Some(parameter) = read_braced_at(s, i, options) {
                i = parameter.end;
                occurrences.push(parameter);
                continue;
            }
        }
        if is_hash_line_comment(s, i) {
            i = skip_line(s, i + 1);
            continue;
        }
        if u == ch(b'@') && options.enabled(ParamSyntax::Sqlserver) {
            let name = read_parameter_name(s, i + 1);
            if !name.is_empty() {
                let len = name.encode_utf16().count();
                if next != ch(b'@')
                    && prev(s, i) != ch(b'@')
                    && !is_oracle_database_link_marker(s, i, db)
                    && !is_jdbcx_mcp_scoped_package(s, i, i + 1 + len)
                    && !native.declared.contains(&name.to_lowercase())
                    && !native.ignored_starts.contains(&i)
                {
                    let token = text(s, i, i + 1 + len);
                    occurrences.push(Occurrence::simple(name, ParamSyntax::Sqlserver, token, i, i + 1 + len));
                    i += 1 + len;
                    continue;
                }
            }
        }
        if u == ch(b'$') {
            if let Some(marker) = read_dollar_quote_marker(s, i) {
                i += marker.len();
                dollar_end = Some(marker);
                continue;
            }
        }
        i += 1;
    }
    occurrences
}

fn mysql_routine_label_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?:`(?:``|[^`])+`|[\p{L}_][\p{L}\p{N}_]*)$").expect("mysql label"))
}

fn is_mysql_routine_label_separator(s: &[u16], colon: usize, following: &str, db: Option<&str>) -> bool {
    if db != Some("mysql") || !matches!(following.to_lowercase().as_str(), "begin" | "loop" | "while" | "repeat") {
        return false;
    }
    let before = text(s, 0, colon);
    let Some(label) = mysql_routine_label_re().find(&before) else { return false };
    let label_start = colon - label.as_str().encode_utf16().count();
    let prefix_text = text(s, 0, label_start);
    let prefix = prefix_text.trim_end_matches(|ch: char| (ch as u32) <= 0xFFFF && is_js_ws(ch as u32 as u16));
    prefix.is_empty()
        || prefix.ends_with(';')
        || matches!(previous_keyword(s, label_start).as_str(), "begin" | "then" | "else" | "do" | "loop" | "repeat")
}

/// `/^<tag(?:\s|>)/i` at `start`.
fn opens_tag(s: &[u16], start: usize, tag: &str) -> bool {
    let len = tag.len();
    c(s, start) == ch(b'<')
        && slice_lower_eq(s, start + 1, tag)
        && (c(s, start + 1 + len) == ch(b'>') || is_space(c(s, start + 1 + len)))
}

fn read_mybatis_foreach_at(s: &[u16], start: usize, db: Option<&str>) -> Option<(String, Foreach, usize)> {
    if !opens_tag(s, start, "foreach") {
        return None;
    }
    let opening_end = find_xml_tag_end(s, start)?;
    let attributes = parse_xml_attributes(&s[start + "<foreach".len()..opening_end])?;
    let get = |name: &str| attributes.iter().rev().find(|(key, _)| key == name).map(|(_, value)| value.clone());
    let collection = get("collection").map(|v| js_trim(&v).to_string()).unwrap_or_default();
    let item = get("item").map(|v| js_trim(&v).to_string()).unwrap_or_default();
    let index = get("index").map(|v| js_trim(&v).to_string());
    if !is_parameter_name(&collection)
        || !is_parameter_name(&item)
        || index.as_ref().is_some_and(|index| !is_parameter_name(index))
    {
        return None;
    }
    let (close_start, close_end) = find_matching_xml_tag_close(s, opening_end + 1, "foreach", db)?;
    Some((
        collection,
        Foreach {
            item,
            index: index.filter(|index| !index.is_empty()),
            open: get("open").unwrap_or_default(),
            separator: get("separator").unwrap_or_default(),
            close: get("close").unwrap_or_default(),
            body: s[opening_end + 1..close_start].to_vec(),
        },
        close_end,
    ))
}

fn read_mybatis_where_at(s: &[u16], start: usize) -> Option<(Vec<u16>, usize)> {
    if !opens_tag(s, start, "where") {
        return None;
    }
    let opening_end = find_xml_tag_end(s, start)?;
    let (close_start, close_end) = find_matching_xml_tag_close(s, opening_end + 1, "where", None)?;
    Some((s[opening_end + 1..close_start].to_vec(), close_end))
}

fn find_xml_tag_end(s: &[u16], start: usize) -> Option<usize> {
    let mut quote: u16 = 0;
    for (i, &u) in s.iter().enumerate().skip(start + 1) {
        if quote != 0 {
            if u == quote {
                quote = 0;
            }
        } else if u == ch(b'\'') || u == ch(b'"') {
            quote = u;
        } else if u == ch(b'>') {
            return Some(i);
        }
    }
    None
}

/// `[\w:-]`.
fn is_attr_name_unit(u: u16) -> bool {
    u < 128 && ((u as u8).is_ascii_alphanumeric() || u == ch(b'_') || u == ch(b':') || u == ch(b'-'))
}

fn parse_xml_attributes(source: &[u16]) -> Option<Vec<(String, String)>> {
    let mut attributes = Vec::new();
    let mut i = 0;
    while i < source.len() {
        while is_space(c(source, i)) {
            i += 1;
        }
        if i >= source.len() {
            break;
        }
        let name_start = i;
        while i < source.len() && is_attr_name_unit(source[i]) {
            i += 1;
        }
        if i == name_start {
            return None;
        }
        let name = text(source, name_start, i).to_lowercase();
        while is_space(c(source, i)) {
            i += 1;
        }
        if c(source, i) != ch(b'=') {
            return None;
        }
        i += 1;
        while is_space(c(source, i)) {
            i += 1;
        }
        let quote = c(source, i);
        if quote != ch(b'\'') && quote != ch(b'"') {
            return None;
        }
        i += 1;
        let value_start = i;
        while i < source.len() && source[i] != quote {
            i += 1;
        }
        if i >= source.len() {
            return None;
        }
        attributes.push((name, decode_xml_attribute(&text(source, value_start, i))));
        i += 1;
    }
    Some(attributes)
}

fn decode_xml_attribute(value: &str) -> String {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"&(?:lt|gt|amp|quot|apos);").expect("xml entities"));
    re.replace_all(value, |caps: &regex::Captures| match &caps[0] {
        "&lt;" => "<".to_string(),
        "&gt;" => ">".to_string(),
        "&amp;" => "&".to_string(),
        "&quot;" => "\"".to_string(),
        "&apos;" => "'".to_string(),
        other => other.to_string(),
    })
    .into_owned()
}

fn find_matching_xml_tag_close(s: &[u16], start: usize, tag: &str, db: Option<&str>) -> Option<(usize, usize)> {
    let mut depth: i64 = 1;
    let mut i = start;
    while i < s.len() {
        let u = s[i];
        let next = c(s, i + 1);
        if u == ch(b'\'') || u == ch(b'"') || u == ch(b'`') {
            i = skip_quoted(s, i, u);
            continue;
        }
        if u == ch(b'[') {
            i = skip_bracket_identifier(s, i, db);
            continue;
        }
        if u == ch(b'-') && next == ch(b'-') {
            i = skip_line(s, i + 2);
            continue;
        }
        if u == ch(b'/') && next == ch(b'*') {
            i = skip_block_comment(s, i + 2);
            continue;
        }
        if is_hash_line_comment(s, i) {
            i = skip_line(s, i + 1);
            continue;
        }
        if u == ch(b'$') {
            if let Some(marker) = read_dollar_quote_marker(s, i) {
                i = index_of(s, &marker, i + marker.len()).map_or(s.len(), |end| end + marker.len());
                continue;
            }
        }
        if u == ch(b'<') {
            if let Some((closing, end)) = read_xml_tag_at(s, i, tag) {
                depth += if closing { -1 } else { 1 };
                if depth == 0 {
                    return Some((i, end));
                }
                i = end;
                continue;
            }
        }
        i += 1;
    }
    None
}

fn read_xml_tag_at(s: &[u16], start: usize, tag: &str) -> Option<(bool, usize)> {
    let closing = c(s, start + 1) == ch(b'/');
    let name_start = start + if closing { 2 } else { 1 };
    // `slice(...).toLowerCase() !== tagName` (a short slice at the end never matches).
    if name_start + tag.len() > s.len() || !slice_lower_eq(s, name_start, tag) {
        return None;
    }
    let boundary = c(s, name_start + tag.len());
    if boundary != ch(b'>') && !is_space(boundary) {
        return None;
    }
    find_xml_tag_end(s, start).map(|end| (closing, end + 1))
}

fn is_duckdb_compact_prefix_alias_separator(s: &[u16], index: usize, db: Option<&str>) -> bool {
    if db != Some("duckdb") {
        return false;
    }
    let previous = prev(s, index);
    is_name_char(previous) || previous == ch(b'"')
}

fn is_oracle_database_link_marker(s: &[u16], index: usize, db: Option<&str>) -> bool {
    if db != Some("oracle") || index == 0 {
        return false;
    }
    let previous = s[index - 1];
    is_name_char(previous) || previous == ch(b'$') || previous == ch(b'#') || previous == ch(b'"')
}

const PG_QUESTION_PREFIX_KEYWORDS: &[&str] = &[
    "all",
    "and",
    "any",
    "as",
    "between",
    "by",
    "case",
    "collate",
    "distinct",
    "else",
    "fetch",
    "filter",
    "first",
    "for",
    "from",
    "group",
    "groups",
    "having",
    "ilike",
    "in",
    "interval",
    "into",
    "is",
    "like",
    "limit",
    "next",
    "not",
    "offset",
    "on",
    "or",
    "order",
    "over",
    "partition",
    "placing",
    "range",
    "returning",
    "rows",
    "select",
    "set",
    "similar",
    "some",
    "then",
    "to",
    "using",
    "values",
    "when",
    "where",
    "window",
    "zone",
];

const PG_QUESTION_TRAILING_KEYWORDS: &[&str] = &[
    "and",
    "as",
    "between",
    "else",
    "end",
    "except",
    "fetch",
    "filter",
    "from",
    "group",
    "having",
    "ilike",
    "in",
    "intersect",
    "is",
    "join",
    "like",
    "limit",
    "offset",
    "on",
    "or",
    "order",
    "over",
    "returning",
    "then",
    "union",
    "when",
    "where",
    "window",
];

fn is_postgres_question_mark_operator(s: &[u16], index: usize, db: Option<&str>) -> bool {
    if db != Some("postgres") {
        return false;
    }
    let next_unit = c(s, index + 1);
    if prev(s, index) == ch(b'@') || next_unit == ch(b'|') || next_unit == ch(b'&') {
        return true;
    }
    let Some(previous_index) = previous_significant_index(s, index) else { return false };
    if !can_end_postgres_expression(s, previous_index) {
        return false;
    }
    let next_index = skip_whitespace_and_comments(s, index + 1);
    if next_index >= s.len() {
        return false;
    }
    let next = s[next_index];
    if b"'\"`[($:#@?+-".iter().any(|&b| next == ch(b)) {
        return true;
    }
    if !is_name_char(next) {
        return false;
    }
    let mut end = next_index + 1;
    while end < s.len() && is_name_char(s[end]) {
        end += 1;
    }
    let word = text(s, next_index, end).to_lowercase();
    !PG_QUESTION_TRAILING_KEYWORDS.contains(&word.as_str())
}

fn previous_significant_index(s: &[u16], start: usize) -> Option<usize> {
    let mut index = start as isize - 1;
    while index >= 0 {
        while index >= 0 && is_space(s[index as usize]) {
            index -= 1;
        }
        if index >= 1 && s[index as usize - 1] == ch(b'*') && s[index as usize] == ch(b'/') {
            if let Some(comment_start) = last_index_of(s, &units("/*"), index as usize - 1) {
                index = comment_start as isize - 1;
                continue;
            }
        }
        return if index >= 0 { Some(index as usize) } else { None };
    }
    None
}

fn can_end_postgres_expression(s: &[u16], end: usize) -> bool {
    let previous = s[end];
    if b")]}'\"`$".iter().any(|&b| previous == ch(b)) {
        return true;
    }
    if !is_name_char(previous) {
        return false;
    }
    let mut start = end;
    while start > 0 && is_name_char(s[start - 1]) {
        start -= 1;
    }
    let word = text(s, start, end + 1).to_lowercase();
    !PG_QUESTION_PREFIX_KEYWORDS.contains(&word.as_str())
}

struct DuckContext {
    bracket_depth: usize,
    paren_depth: usize,
    separators: Vec<usize>,
    valid: bool,
}

fn collect_duckdb_struct_field_separators(s: &[u16]) -> HashSet<usize> {
    let mut separators = HashSet::new();
    let mut contexts: Vec<DuckContext> = Vec::new();
    let mut cursor = 0;
    let mut dollar_end: Option<Vec<u16>> = None;
    while cursor < s.len() {
        if let Some(marker) = dollar_end.take() {
            match index_of(s, &marker, cursor) {
                None => break,
                Some(end) => {
                    cursor = end + marker.len();
                    continue;
                }
            }
        }
        let u = s[cursor];
        let next = c(s, cursor + 1);
        if u == ch(b'\'') || u == ch(b'"') || u == ch(b'`') {
            cursor = skip_quoted(s, cursor, u);
            continue;
        }
        if u == ch(b'-') && next == ch(b'-') {
            cursor = skip_line(s, cursor + 2);
            continue;
        }
        if u == ch(b'/') && next == ch(b'*') {
            cursor = skip_block_comment(s, cursor + 2);
            continue;
        }
        if is_hash_line_comment(s, cursor) {
            cursor = skip_line(s, cursor + 1);
            continue;
        }
        if u == ch(b'$') {
            if let Some(marker) = read_dollar_quote_marker(s, cursor) {
                cursor += marker.len();
                dollar_end = Some(marker);
                continue;
            }
        }
        if u == ch(b'{') {
            let separator = read_duckdb_struct_field_separator(s, cursor + 1);
            contexts.push(DuckContext {
                bracket_depth: 0,
                paren_depth: 0,
                separators: separator.into_iter().collect(),
                valid: separator.is_some(),
            });
            cursor += 1;
            continue;
        }
        if u == ch(b'}') {
            if let Some(context) = contexts.pop() {
                if context.valid {
                    match contexts.last_mut() {
                        Some(parent) => parent.separators.extend(context.separators),
                        None => separators.extend(context.separators),
                    }
                }
            }
            cursor += 1;
            continue;
        }
        let Some(context) = contexts.last_mut() else {
            cursor += 1;
            continue;
        };
        if u == ch(b'(') {
            context.paren_depth += 1;
        } else if u == ch(b')') && context.paren_depth > 0 {
            context.paren_depth -= 1;
        } else if u == ch(b'[') {
            context.bracket_depth += 1;
        } else if u == ch(b']') && context.bracket_depth > 0 {
            context.bracket_depth -= 1;
        } else if u == ch(b',') && context.valid && context.paren_depth == 0 && context.bracket_depth == 0 {
            if let Some(separator) = read_duckdb_struct_field_separator(s, cursor + 1) {
                context.separators.push(separator);
            }
        }
        cursor += 1;
    }
    separators
}

fn read_duckdb_struct_field_separator(s: &[u16], start: usize) -> Option<usize> {
    let field_start = skip_whitespace_and_comments(s, start);
    let u = c(s, field_start);
    let field_name_end = if u == ch(b'\'') || u == ch(b'"') || u == ch(b'`') {
        skip_quoted(s, field_start, u)
    } else {
        let name = read_parameter_name(s, field_start);
        if name.is_empty() {
            return None;
        }
        field_start + name.encode_utf16().count()
    };
    let separator = skip_whitespace_and_comments(s, field_name_end);
    (c(s, separator) == ch(b':')).then_some(separator)
}

/// Oracle and Dameng expose trigger rows through colon-prefixed pseudo-records (`SP:873`).
fn collect_trigger_pseudo_record_field_starts(s: &[u16], db: Option<&str>) -> HashSet<usize> {
    let mut starts = HashSet::new();
    let defaults: &[&str] = match db {
        Some("oracle") => &["new", "old", "parent"],
        Some("dameng") => &["new", "old", "eventinfo"],
        _ => return starts,
    };
    let mut aliases: Option<HashSet<String>> = None;
    let mut i = 0;
    let mut dollar_end: Option<Vec<u16>> = None;
    while i < s.len() {
        if let Some(marker) = dollar_end.take() {
            match index_of(s, &marker, i) {
                None => break,
                Some(end) => {
                    i = end + marker.len();
                    continue;
                }
            }
        }
        let u = s[i];
        let next = c(s, i + 1);
        if u == ch(b'\'') || u == ch(b'"') || u == ch(b'`') {
            i = skip_quoted(s, i, u);
            continue;
        }
        if u == ch(b'[') {
            i = skip_bracket_identifier(s, i, db);
            continue;
        }
        if u == ch(b'-') && next == ch(b'-') {
            i = skip_line(s, i + 2);
            continue;
        }
        if u == ch(b'/') && next == ch(b'*') {
            i = skip_block_comment(s, i + 2);
            continue;
        }
        if is_hash_line_comment(s, i) {
            i = skip_line(s, i + 1);
            continue;
        }
        if u == ch(b'$') {
            if let Some(marker) = read_dollar_quote_marker(s, i) {
                i += marker.len();
                dollar_end = Some(marker);
                continue;
            }
        }
        if aliases.is_some() && u == ch(b'/') && is_standalone_slash_delimiter(s, i) {
            aliases = None;
            i += 1;
            continue;
        }
        if aliases.is_none() && matches_word(s, i, "create") {
            if let Some(trigger_start) = read_create_trigger_end(s, i) {
                aliases = Some(defaults.iter().map(|name| name.to_string()).collect());
                i = trigger_start;
                continue;
            }
        }
        if let Some(set) = aliases.as_mut() {
            if matches_word(s, i, "referencing") {
                i = collect_trigger_referencing_aliases(s, i + "referencing".len(), set, defaults);
                continue;
            }
            if u == ch(b':') {
                let name = read_parameter_name(s, i + 1);
                let len = name.encode_utf16().count();
                if !name.is_empty()
                    && set.contains(&name.to_lowercase())
                    && is_trigger_pseudo_record_field_reference(s, i + 1 + len)
                {
                    starts.insert(i);
                    i += 1 + len;
                    continue;
                }
            }
        }
        i += 1;
    }
    starts
}

fn read_create_trigger_end(s: &[u16], start: usize) -> Option<usize> {
    let mut keyword = read_next_keyword(s, start + "create".len())?;
    if keyword.0 == "or" {
        keyword = read_next_keyword(s, keyword.1)?;
        if keyword.0 != "replace" {
            return None;
        }
        keyword = read_next_keyword(s, keyword.1)?;
    }
    (keyword.0 == "trigger").then_some(keyword.1)
}

fn is_trigger_referencing_boundary(word: &str) -> bool {
    matches!(
        word,
        "before" | "after" | "instead" | "for" | "when" | "begin" | "declare" | "call" | "enable" | "disable"
    )
}

fn collect_trigger_referencing_aliases(
    s: &[u16],
    start: usize,
    aliases: &mut HashSet<String>,
    defaults: &[&str],
) -> usize {
    let supported = |word: &str| defaults.contains(&word);
    let mut i = start;
    while i < s.len() {
        let Some(source) = read_next_keyword(s, i) else { return i };
        if is_trigger_referencing_boundary(&source.0) {
            return i;
        }
        if !supported(&source.0) {
            i = source.1;
            continue;
        }
        let mut alias = read_next_keyword(s, source.1);
        if alias.as_ref().is_some_and(|a| a.0 == "row") {
            alias = alias.and_then(|a| read_next_keyword(s, a.1));
        }
        if alias.as_ref().is_some_and(|a| a.0 == "as") {
            alias = alias.and_then(|a| read_next_keyword(s, a.1));
        }
        match alias {
            Some(alias) if !supported(&alias.0) && !is_trigger_referencing_boundary(&alias.0) => {
                i = alias.1;
                aliases.insert(alias.0);
            }
            _ => i = source.1,
        }
    }
    i
}

fn is_trigger_pseudo_record_field_reference(s: &[u16], name_end: usize) -> bool {
    if c(s, name_end) != ch(b'.') {
        return false;
    }
    let field = c(s, name_end + 1);
    is_name_start(field) || field == ch(b'"')
}

fn is_standalone_slash_delimiter(s: &[u16], start: usize) -> bool {
    let inline_space = |u: u16| u == ch(b' ') || u == ch(b'\t') || u == ch(b'\r');
    let mut before = start as isize - 1;
    while before >= 0 && inline_space(s[before as usize]) {
        before -= 1;
    }
    if before >= 0 && s[before as usize] != ch(b'\n') {
        return false;
    }
    let mut after = start + 1;
    while after < s.len() && inline_space(s[after]) {
        after += 1;
    }
    after == s.len() || s[after] == ch(b'\n')
}

/// JDBCX MCP commands accept npm scoped packages in their unquoted `args` (`SP:1019`).
fn is_jdbcx_mcp_scoped_package(s: &[u16], start: usize, name_end: usize) -> bool {
    let after = c(s, name_end + 1);
    let package_char = unit_char(after).is_some_and(|ch| is_name_char_char(ch) || ch == '.' || ch == '-');
    if c(s, name_end) != ch(b'/') || !package_char {
        return false;
    }
    let Some(block_start) = last_index_of(s, &units("{{"), start) else { return false };
    if last_index_of(s, &units("}}"), start).is_some_and(|close| close > block_start) {
        return false;
    }
    let prefix = text(s, block_start + 2, start);
    static MCP: OnceLock<Regex> = OnceLock::new();
    static ARGS: OnceLock<Regex> = OnceLock::new();
    MCP.get_or_init(|| Regex::new(r"(?i)^\s*mcp\s*\(").expect("mcp")).is_match(&prefix)
        && ARGS.get_or_init(|| Regex::new(r"(?i)(?:^|[,\s])args\s*=[^,]*$").expect("args")).is_match(&prefix)
}

/// Doris-style complex types use colons between field names and types (`SP:1032`).
fn collect_complex_type_field_separators(s: &[u16], db: Option<&str>) -> HashSet<usize> {
    let mut separators = HashSet::new();
    let mut i = 0;
    let mut dollar_end: Option<Vec<u16>> = None;
    while i < s.len() {
        if let Some(marker) = dollar_end.take() {
            match index_of(s, &marker, i) {
                None => break,
                Some(end) => {
                    i = end + marker.len();
                    continue;
                }
            }
        }
        let u = s[i];
        let next = c(s, i + 1);
        if u == ch(b'\'') || u == ch(b'"') || u == ch(b'`') {
            i = skip_quoted(s, i, u);
            continue;
        }
        if u == ch(b'[') {
            i = skip_bracket_identifier(s, i, db);
            continue;
        }
        if u == ch(b'-') && next == ch(b'-') {
            i = skip_line(s, i + 2);
            continue;
        }
        if u == ch(b'/') && next == ch(b'*') {
            i = skip_block_comment(s, i + 2);
            continue;
        }
        if is_hash_line_comment(s, i) {
            i = skip_line(s, i + 1);
            continue;
        }
        if u == ch(b'$') {
            if let Some(marker) = read_dollar_quote_marker(s, i) {
                i += marker.len();
                dollar_end = Some(marker);
                continue;
            }
        }
        if let Some((kind, opening)) = read_complex_type_declaration(s, i) {
            i = collect_complex_separators_in_declaration(s, opening + 1, kind, &mut separators, db) + 1;
            continue;
        }
        i += 1;
    }
    separators
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ComplexKind {
    Struct,
    Variant,
}

fn collect_complex_separators_in_declaration(
    s: &[u16],
    start: usize,
    kind: ComplexKind,
    separators: &mut HashSet<usize>,
    db: Option<&str>,
) -> usize {
    let mut i = start;
    let mut generic_depth = 0usize;
    let mut paren_depth = 0usize;
    let mut expects_field_name = true;
    while i < s.len() {
        if expects_field_name && generic_depth == 0 && paren_depth == 0 {
            let field_start = skip_whitespace_and_comments(s, i);
            if field_start != i {
                i = field_start;
                continue;
            }
            if is_line_statement_start(s, i) && is_statement_keyword(s, i) {
                return i;
            }
            let field_name_end = read_complex_field_name_end(s, i, kind, db);
            if field_name_end > i {
                let separator = skip_whitespace_and_comments(s, field_name_end);
                if c(s, separator) == ch(b':') {
                    separators.insert(separator);
                    i = separator + 1;
                    expects_field_name = false;
                    continue;
                }
                i = field_name_end;
                expects_field_name = false;
                continue;
            }
        }
        let u = c(s, i);
        let next = c(s, i + 1);
        if u == ch(b'\'') || u == ch(b'"') || u == ch(b'`') {
            i = skip_quoted(s, i, u);
            continue;
        }
        if u == ch(b'[') {
            i = skip_bracket_identifier(s, i, db);
            continue;
        }
        if u == ch(b'-') && next == ch(b'-') {
            i = skip_line(s, i + 2);
            continue;
        }
        if u == ch(b'/') && next == ch(b'*') {
            i = skip_block_comment(s, i + 2);
            continue;
        }
        if is_hash_line_comment(s, i) {
            i = skip_line(s, i + 1);
            continue;
        }
        if let Some((kind, opening)) = read_complex_type_declaration(s, i) {
            i = collect_complex_separators_in_declaration(s, opening + 1, kind, separators, db) + 1;
            continue;
        }
        if u == ch(b';') && generic_depth == 0 && paren_depth == 0 {
            return i;
        }
        if u == ch(b'<') {
            generic_depth += 1;
            i += 1;
            continue;
        }
        if u == ch(b'>') {
            if generic_depth == 0 && paren_depth == 0 {
                return i;
            }
            generic_depth = generic_depth.saturating_sub(1);
            i += 1;
            continue;
        }
        if u == ch(b'(') {
            paren_depth += 1;
            i += 1;
            continue;
        }
        if u == ch(b')') {
            paren_depth = paren_depth.saturating_sub(1);
            i += 1;
            continue;
        }
        if u == ch(b',') && generic_depth == 0 && paren_depth == 0 {
            expects_field_name = true;
        }
        i += 1;
    }
    s.len()
}

fn read_complex_type_declaration(s: &[u16], start: usize) -> Option<(ComplexKind, usize)> {
    let (kind, len) = if matches_word(s, start, "struct") {
        (ComplexKind::Struct, "struct".len())
    } else if matches_word(s, start, "variant") {
        (ComplexKind::Variant, "variant".len())
    } else {
        return None;
    };
    let opening = skip_whitespace_and_comments(s, start + len);
    (c(s, opening) == ch(b'<')).then_some((kind, opening))
}

fn read_complex_field_name_end(s: &[u16], start: usize, kind: ComplexKind, db: Option<&str>) -> usize {
    if kind == ComplexKind::Variant {
        return read_variant_field_name_end(s, start);
    }
    let u = c(s, start);
    if u == ch(b'"') || u == ch(b'`') {
        return skip_quoted(s, start, u);
    }
    if u == ch(b'[') {
        return skip_bracket_identifier(s, start, db);
    }
    if !is_name_start(u) {
        return start;
    }
    let mut i = start + 1;
    while i < s.len() && is_name_char(s[i]) {
        i += 1;
    }
    i
}

fn read_variant_field_name_end(s: &[u16], start: usize) -> usize {
    let mut i = start;
    let modifier = if matches_word(s, i, "match_name") {
        "match_name".len()
    } else if matches_word(s, i, "match_name_glob") {
        "match_name_glob".len()
    } else {
        0
    };
    if modifier > 0 {
        i = skip_whitespace_and_comments(s, i + modifier);
    }
    if c(s, i) == ch(b'\'') {
        skip_quoted(s, i, ch(b'\''))
    } else {
        start
    }
}

fn skip_whitespace_and_comments(s: &[u16], start: usize) -> usize {
    let mut i = start;
    while i < s.len() {
        while i < s.len() && is_space(s[i]) {
            i += 1;
        }
        if c(s, i) == ch(b'-') && c(s, i + 1) == ch(b'-') {
            i = skip_line(s, i + 2);
            continue;
        }
        if c(s, i) == ch(b'/') && c(s, i + 1) == ch(b'*') {
            i = skip_block_comment(s, i + 2);
            continue;
        }
        if is_hash_line_comment(s, i) {
            i = skip_line(s, i + 1);
            continue;
        }
        break;
    }
    i
}

struct NativeSqlServer {
    declared: HashSet<String>,
    ignored_starts: HashSet<usize>,
}

fn collect_native_sqlserver_parameters(s: &[u16], db: Option<&str>) -> NativeSqlServer {
    let mut native = NativeSqlServer { declared: HashSet::new(), ignored_starts: HashSet::new() };
    let mut i = 0;
    let mut dollar_end: Option<Vec<u16>> = None;
    while i < s.len() {
        if let Some(marker) = dollar_end.take() {
            match index_of(s, &marker, i) {
                None => break,
                Some(end) => {
                    i = end + marker.len();
                    continue;
                }
            }
        }
        let u = s[i];
        let next = c(s, i + 1);
        if u == ch(b'\'') || u == ch(b'"') || u == ch(b'`') {
            i = skip_quoted(s, i, u);
            continue;
        }
        if u == ch(b'[') {
            i = skip_bracket_identifier(s, i, db);
            continue;
        }
        if u == ch(b'-') && next == ch(b'-') {
            i = skip_line(s, i + 2);
            continue;
        }
        if u == ch(b'/') && next == ch(b'*') {
            i = skip_block_comment(s, i + 2);
            continue;
        }
        if u == ch(b'$') {
            if let Some(marker) = read_dollar_quote_marker(s, i) {
                i += marker.len();
                dollar_end = Some(marker);
                continue;
            }
        }
        if is_hash_line_comment(s, i) {
            i = skip_line(s, i + 1);
            continue;
        }
        // A quick reject: every keyword below starts with a letter.
        if !is_name_start(u) {
            i += 1;
            continue;
        }
        if matches_word(s, i, "declare") {
            i = collect_variables(s, i + "declare".len(), &mut native.declared, db, VarScan::Declare);
            continue;
        }
        if matches_word(s, i, "set") {
            i = collect_variables(s, i + "set".len(), &mut native.declared, db, VarScan::Set);
            continue;
        }
        if matches_word(s, i, "select") {
            i = collect_select_assignment_variables(s, i + "select".len(), &mut native.declared, db);
            continue;
        }
        if matches_word(s, i, "get") {
            if let Some(end) = read_get_diagnostics_end(s, i) {
                i = collect_variables(s, end, &mut native.declared, db, VarScan::Set);
                continue;
            }
        }
        if (matches_word(s, i, "create") || matches_word(s, i, "alter")) && is_routine_definition_start(s, i) {
            i = collect_routine_definition_variables(s, i, &mut native.declared, db);
            continue;
        }
        if matches_word(s, i, "exec") || matches_word(s, i, "execute") {
            let len = if matches_word(s, i, "exec") { "exec".len() } else { "execute".len() };
            i = collect_exec_named_argument_starts(s, i + len, &mut native.ignored_starts, db);
            continue;
        }
        i += 1;
    }
    native
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum VarScan {
    /// `collectDeclareStatementVariables`: every `@name`.
    Declare,
    /// `collectSetStatementVariables`: `@name` followed by `=` or `:=`.
    Set,
}

/// The shared skip rules of the statement scanners (quotes, brackets, comments).
fn skip_lexical(s: &[u16], i: usize, db: Option<&str>) -> Option<usize> {
    let u = s[i];
    let next = c(s, i + 1);
    if u == ch(b'\'') || u == ch(b'"') || u == ch(b'`') {
        return Some(skip_quoted(s, i, u));
    }
    if u == ch(b'[') {
        return Some(skip_bracket_identifier(s, i, db));
    }
    if u == ch(b'-') && next == ch(b'-') {
        return Some(skip_line(s, i + 2));
    }
    if u == ch(b'/') && next == ch(b'*') {
        return Some(skip_block_comment(s, i + 2));
    }
    if is_hash_line_comment(s, i) {
        return Some(skip_line(s, i + 1));
    }
    None
}

/// `@name` that is not `@@name` (or the second `@` of one); the name, else empty.
fn at_variable(s: &[u16], i: usize) -> String {
    if c(s, i) != ch(b'@') || c(s, i + 1) == ch(b'@') || prev(s, i) == ch(b'@') {
        return String::new();
    }
    read_parameter_name(s, i + 1)
}

fn collect_variables(
    s: &[u16],
    start: usize,
    declared: &mut HashSet<String>,
    db: Option<&str>,
    scan: VarScan,
) -> usize {
    let mut i = start;
    while i < s.len() {
        if s[i] == ch(b';') {
            return i + 1;
        }
        if is_line_statement_start(s, i) && is_statement_keyword(s, i) {
            return i;
        }
        if let Some(next) = skip_lexical(s, i, db) {
            i = next;
            continue;
        }
        let name = at_variable(s, i);
        if !name.is_empty() {
            let len = name.encode_utf16().count();
            if scan == VarScan::Declare || is_set_assignment_target(s, i + 1 + len) {
                declared.insert(name.to_lowercase());
                i += 1 + len;
                continue;
            }
        }
        i += 1;
    }
    i
}

fn collect_select_assignment_variables(
    s: &[u16],
    start: usize,
    declared: &mut HashSet<String>,
    db: Option<&str>,
) -> usize {
    let mysql = db == Some("mysql");
    let mut i = start;
    let mut depth = 0usize;
    while i < s.len() {
        let u = s[i];
        if u == ch(b';') && depth == 0 {
            return i + 1;
        }
        if depth == 0 && is_line_statement_start(s, i) && is_statement_keyword(s, i) {
            return i;
        }
        if !mysql && matches_word(s, i, "from") {
            return i;
        }
        if let Some(next) = skip_lexical(s, i, db) {
            i = next;
            continue;
        }
        if mysql && u == ch(b'(') {
            depth += 1;
            i += 1;
            continue;
        }
        if mysql && u == ch(b')') {
            depth = depth.saturating_sub(1);
            i += 1;
            continue;
        }
        if mysql && depth == 0 && matches_word(s, i, "into") {
            if let Some(end) = collect_mysql_select_into_targets(s, i + "into".len(), declared) {
                i = end;
                continue;
            }
        }
        let name = at_variable(s, i);
        if !name.is_empty() {
            let len = name.encode_utf16().count();
            if is_set_assignment_target(s, i + 1 + len) {
                declared.insert(name.to_lowercase());
                i += 1 + len;
                continue;
            }
        }
        i += 1;
    }
    i
}

fn collect_mysql_select_into_targets(s: &[u16], start: usize, declared: &mut HashSet<String>) -> Option<usize> {
    let mut i = skip_whitespace_and_comments(s, start);
    let mut found = false;
    while i < s.len() && s[i] == ch(b'@') && c(s, i + 1) != ch(b'@') && prev(s, i) != ch(b'@') {
        let name = read_parameter_name(s, i + 1);
        if name.is_empty() {
            break;
        }
        let len = name.encode_utf16().count();
        declared.insert(name.to_lowercase());
        found = true;
        i = skip_whitespace_and_comments(s, i + 1 + len);
        if c(s, i) != ch(b',') {
            break;
        }
        i = skip_whitespace_and_comments(s, i + 1);
    }
    found.then_some(i)
}

fn collect_routine_definition_variables(
    s: &[u16],
    start: usize,
    declared: &mut HashSet<String>,
    db: Option<&str>,
) -> usize {
    let mut i = start;
    while i < s.len() {
        if s[i] == ch(b';') {
            return i + 1;
        }
        if matches_word(s, i, "as") || matches_word(s, i, "returns") {
            return i;
        }
        if let Some(next) = skip_lexical(s, i, db) {
            i = next;
            continue;
        }
        let name = at_variable(s, i);
        if !name.is_empty() {
            declared.insert(name.to_lowercase());
            i += 1 + name.encode_utf16().count();
            continue;
        }
        i += 1;
    }
    i
}

fn collect_exec_named_argument_starts(
    s: &[u16],
    start: usize,
    ignored: &mut HashSet<usize>,
    db: Option<&str>,
) -> usize {
    let mut i = start;
    while i < s.len() {
        if s[i] == ch(b';') {
            return i + 1;
        }
        if is_line_statement_start(s, i) && is_statement_keyword(s, i) {
            return i;
        }
        if let Some(next) = skip_lexical(s, i, db) {
            i = next;
            continue;
        }
        let name = at_variable(s, i);
        if !name.is_empty() {
            let len = name.encode_utf16().count();
            if is_set_assignment_target(s, i + 1 + len) {
                ignored.insert(i);
                i += 1 + len;
                continue;
            }
        }
        i += 1;
    }
    i
}

/// MySQL `GET [CURRENT|STACKED] DIAGNOSTICS` (`SP:1540`).
fn read_get_diagnostics_end(s: &[u16], start: usize) -> Option<usize> {
    let mut keyword = read_next_keyword(s, start + "get".len());
    if keyword.as_ref().is_some_and(|k| k.0 == "current" || k.0 == "stacked") {
        keyword = keyword.and_then(|k| read_next_keyword(s, k.1));
    }
    keyword.filter(|k| k.0 == "diagnostics").map(|k| k.1)
}

fn is_routine_definition_start(s: &[u16], start: usize) -> bool {
    let keyword = if matches_word(s, start, "create") {
        "create"
    } else if matches_word(s, start, "alter") {
        "alter"
    } else {
        return false;
    };
    let Some(mut next) = read_next_keyword(s, start + keyword.len()) else { return false };
    if keyword == "create" && next.0 == "or" {
        let Some(after_or) = read_next_keyword(s, next.1) else { return false };
        if after_or.0 != "alter" && after_or.0 != "replace" {
            return false;
        }
        let Some(after) = read_next_keyword(s, after_or.1) else { return false };
        next = after;
    }
    matches!(next.0.as_str(), "procedure" | "proc" | "function")
}

/// `readNextKeyword`: the next word (lowercase) after white space and `--` / `/* */` comments.
fn read_next_keyword(s: &[u16], start: usize) -> Option<(String, usize)> {
    let mut i = start;
    while i < s.len() {
        while i < s.len() && is_space(s[i]) {
            i += 1;
        }
        if c(s, i) == ch(b'-') && c(s, i + 1) == ch(b'-') {
            i = skip_line(s, i + 2);
            continue;
        }
        if c(s, i) == ch(b'/') && c(s, i + 1) == ch(b'*') {
            i = skip_block_comment(s, i + 2);
            continue;
        }
        break;
    }
    if !is_name_start(c(s, i)) {
        return None;
    }
    let mut end = i + 1;
    while end < s.len() && is_name_char(s[end]) {
        end += 1;
    }
    Some((text(s, i, end).to_lowercase(), end))
}

fn is_set_assignment_target(s: &[u16], start: usize) -> bool {
    let mut i = start;
    while i < s.len() && is_space(s[i]) {
        i += 1;
    }
    c(s, i) == ch(b'=') || (c(s, i) == ch(b':') && c(s, i + 1) == ch(b'='))
}

fn is_line_statement_start(s: &[u16], start: usize) -> bool {
    let mut i = start as isize - 1;
    while i >= 0 && matches!(s[i as usize], 0x20 | 0x09 | 0x0D) {
        i -= 1;
    }
    i >= 0 && s[i as usize] == ch(b'\n')
}

fn is_statement_keyword(s: &[u16], start: usize) -> bool {
    [
        "select", "with", "insert", "update", "delete", "merge", "exec", "execute", "set", "if", "while", "begin",
        "create", "alter", "drop", "truncate",
    ]
    .iter()
    .any(|keyword| matches_word(s, start, keyword))
}

fn matches_word(s: &[u16], start: usize, word: &str) -> bool {
    if !slice_lower_eq(s, start, word) {
        return false;
    }
    !is_name_char(prev(s, start)) && !is_name_char(c(s, start + word.len()))
}

fn read_parameter_name(s: &[u16], start: usize) -> String {
    if !is_name_start(c(s, start)) {
        return String::new();
    }
    let mut i = start + 1;
    while i < s.len() && is_name_char(s[i]) {
        i += 1;
    }
    text(s, start, i)
}

/// Only an unprefixed quote + exact `${name}` / `#{name}` + the same quote (`SP:1611`).
fn try_read_quoted_braced(s: &[u16], start: usize, quote: u16, options: &ParamOptions) -> Option<Occurrence> {
    if c(s, start) != quote || has_string_literal_prefix(s, start) {
        return None;
    }
    let syntax = match (c(s, start + 1), c(s, start + 2)) {
        (b, o) if b == ch(b'$') && o == ch(b'{') => ParamSyntax::Shell,
        (b, o) if b == ch(b'#') && o == ch(b'{') => ParamSyntax::Mybatis,
        _ => return None,
    };
    if !options.enabled(syntax) {
        return None;
    }
    let name_start = start + 3;
    let close = index_of_unit(s, ch(b'}'), name_start)?;
    if c(s, close + 1) != quote {
        return None;
    }
    let name = js_trim(&text(s, name_start, close)).to_string();
    if !is_parameter_name(&name) {
        return None;
    }
    let end = close + 2;
    if skip_quoted(s, start, quote) != end {
        return None;
    }
    let mut occurrence = Occurrence::simple(name, syntax, text(s, start, end), start, end);
    if quote == ch(b'\'') {
        occurrence.replacement = Some(Replacement::QuotedString);
    }
    Some(occurrence)
}

fn collect_embedded_quoted_braced(
    s: &[u16],
    content_start: usize,
    quoted_end: usize,
    options: &ParamOptions,
) -> Vec<Occurrence> {
    let mut occurrences = Vec::new();
    let content_end = if prev(s, quoted_end) == ch(b'\'') { quoted_end - 1 } else { quoted_end };
    let mut i = content_start;
    while i < content_end {
        let syntax = match (c(s, i), c(s, i + 1)) {
            (b, o) if b == ch(b'$') && o == ch(b'{') => Some(ParamSyntax::Shell),
            (b, o) if b == ch(b'#') && o == ch(b'{') => Some(ParamSyntax::Mybatis),
            _ => None,
        };
        let Some(syntax) = syntax.filter(|syntax| options.enabled(*syntax)) else {
            i += 1;
            continue;
        };
        let close = match index_of_unit(s, ch(b'}'), i + 2) {
            Some(close) if close < content_end => close,
            _ => {
                i += 1;
                continue;
            }
        };
        let name = js_trim(&text(s, i + 2, close)).to_string();
        if !is_parameter_name(&name) {
            i += 1;
            continue;
        }
        let mut occurrence = Occurrence::simple(name, syntax, text(s, i, close + 1), i, close + 1);
        occurrence.replacement = Some(Replacement::StringFragment);
        occurrences.push(occurrence);
        i = close + 1;
    }
    occurrences
}

/// True when `quote_start` opens a prefixed literal such as `E'...'`, `U&'...'` or `_utf8'...'`.
fn has_string_literal_prefix(s: &[u16], quote_start: usize) -> bool {
    if quote_start == 0 {
        return false;
    }
    if quote_start >= 2
        && s[quote_start - 1] == ch(b'&')
        && (s[quote_start - 2] == ch(b'U') || s[quote_start - 2] == ch(b'u'))
        && !is_name_char(if quote_start >= 3 { s[quote_start - 3] } else { NONE })
    {
        return true;
    }
    is_name_char(s[quote_start - 1])
}

fn skip_quoted(s: &[u16], start: usize, quote: u16) -> usize {
    let mut i = start + 1;
    while i < s.len() {
        if s[i] == ch(b'\\') && quote == ch(b'\'') && i + 1 < s.len() {
            i += 2;
            continue;
        }
        if s[i] == quote {
            if c(s, i + 1) == quote {
                i += 2;
                continue;
            }
            return i + 1;
        }
        i += 1;
    }
    s.len()
}

fn skip_bracket_identifier(s: &[u16], start: usize, db: Option<&str>) -> usize {
    // PostgreSQL brackets are ARRAY constructors and subscripts, not delimited identifiers.
    if db == Some("postgres") {
        return start + 1;
    }
    let mut i = start + 1;
    while i < s.len() {
        if s[i] == ch(b']') {
            if c(s, i + 1) == ch(b']') {
                i += 2;
                continue;
            }
            return i + 1;
        }
        i += 1;
    }
    s.len()
}

fn skip_line(s: &[u16], start: usize) -> usize {
    index_of_unit(s, ch(b'\n'), start).map_or(s.len(), |newline| newline + 1)
}

fn skip_block_comment(s: &[u16], start: usize) -> usize {
    index_of(s, &[ch(b'*'), ch(b'/')], start).map_or(s.len(), |end| end + 2)
}

fn is_hash_line_comment(s: &[u16], start: usize) -> bool {
    if c(s, start) != ch(b'#') || c(s, start + 1) == ch(b'{') {
        return false;
    }
    // SQL Server `#temp` names stay parseable; other `#` tokens are MySQL comments.
    !is_sqlserver_temp_table_reference(s, start)
}

fn is_sqlserver_temp_table_reference(s: &[u16], start: usize) -> bool {
    let mut name_start = start + 1;
    if c(s, name_start) == ch(b'#') {
        name_start += 1;
    }
    if !is_name_start(c(s, name_start)) {
        return false;
    }
    matches!(previous_keyword(s, start).as_str(), "table" | "from" | "join" | "into" | "update" | "truncate")
}

fn is_postgres_array_constructor_bracket(s: &[u16], start: usize, parent_is_constructor: bool) -> bool {
    if previous_keyword(s, start) == "array" {
        return true;
    }
    if !parent_is_constructor {
        return false;
    }
    let mut previous = start as isize - 1;
    while previous >= 0 && is_space(s[previous as usize]) {
        previous -= 1;
    }
    previous >= 0 && (s[previous as usize] == ch(b'[') || s[previous as usize] == ch(b','))
}

fn previous_keyword(s: &[u16], start: usize) -> String {
    let mut end = start as isize - 1;
    while end >= 0 && is_space(s[end as usize]) {
        end -= 1;
    }
    let mut begin = end;
    while begin >= 0 && is_name_char(s[begin as usize]) {
        begin -= 1;
    }
    begin += 1;
    if begin > end || !is_name_start(s[begin as usize]) {
        return String::new();
    }
    text(s, begin as usize, end as usize + 1).to_lowercase()
}

/// `/^\$[A-Za-z_][A-Za-z0-9_]*\$|^\$\$/`.
fn read_dollar_quote_marker(s: &[u16], start: usize) -> Option<Vec<u16>> {
    if c(s, start) != ch(b'$') {
        return None;
    }
    if c(s, start + 1) == ch(b'$') {
        return Some(vec![ch(b'$'), ch(b'$')]);
    }
    let ident_start = |u: u16| u < 128 && ((u as u8).is_ascii_alphabetic() || u == ch(b'_'));
    let ident = |u: u16| u < 128 && ((u as u8).is_ascii_alphanumeric() || u == ch(b'_'));
    if !ident_start(c(s, start + 1)) {
        return None;
    }
    let mut i = start + 2;
    while i < s.len() && ident(s[i]) {
        i += 1;
    }
    (c(s, i) == ch(b'$')).then(|| s[start..=i].to_vec())
}

fn quote_sql_string(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

fn quoted_string(input: &ParamValue) -> String {
    if input.kind == ParamKind::Null
        || (matches!(input.kind, ParamKind::Number | ParamKind::Raw) && js_trim(&input.value).is_empty())
    {
        return "NULL".into();
    }
    quote_sql_string(&input.value)
}

fn normalize_boolean_literal(value: &str) -> String {
    match js_trim(value).to_lowercase().as_str() {
        "true" | "t" | "yes" | "y" | "1" => "TRUE".into(),
        "false" | "f" | "no" | "n" | "0" => "FALSE".into(),
        _ => quote_sql_string(value),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db(name: &str) -> Option<DatabaseType> {
        crate::sql::completion::parse_database_type(name)
    }

    fn keys(sql: &str, database: Option<DatabaseType>) -> Vec<String> {
        extract_parameters(sql, database, None).into_iter().map(|d| d.key).collect()
    }

    fn values(pairs: &[(&str, ParamKind, &str)]) -> Vec<(String, ParamValue)> {
        pairs.iter().map(|(k, kind, v)| (k.to_string(), ParamValue::new(*kind, *v))).collect()
    }

    #[test]
    fn five_syntaxes_in_order() {
        assert_eq!(keys("SELECT ?, :a, ${b}, #{c}, @d", None), ["?1", "a", "b", "c", "d"]);
    }

    #[test]
    fn strings_and_comments_are_skipped() {
        assert_eq!(keys("SELECT ':x', \"@y\" -- :z\n/* ? */ FROM t WHERE a = :a", None), ["a"]);
    }

    #[test]
    fn postgres_casts_and_question_operators() {
        assert_eq!(keys("SELECT a::int FROM t WHERE j ? 'k' AND id = ?", db("postgres")), ["?1"]);
    }

    #[test]
    fn oracle_trigger_pseudo_records_are_not_parameters() {
        let sql = "CREATE OR REPLACE TRIGGER trg BEFORE INSERT ON t FOR EACH ROW BEGIN :new.id := :seq; END;";
        assert_eq!(keys(sql, db("oracle")), ["seq"]);
    }

    #[test]
    fn substitution_renders_each_kind() {
        let sql = "SELECT :s, :n, :b, :z, :r";
        let v = values(&[
            ("s", ParamKind::String, "O'Neil"),
            ("n", ParamKind::Number, " 5 "),
            ("b", ParamKind::Boolean, "yes"),
            ("z", ParamKind::Null, ""),
            ("r", ParamKind::Raw, "NOW()"),
        ]);
        assert_eq!(substitute_parameters(sql, &v, None, None), "SELECT 'O''Neil', 5, TRUE, NULL, NOW()");
    }

    #[test]
    fn empty_raw_keeps_the_placeholder() {
        let v = values(&[("a", ParamKind::Raw, "  ")]);
        assert_eq!(substitute_parameters("SELECT :a", &v, None, None), "SELECT :a");
    }

    #[test]
    fn mybatis_foreach_expands_the_list() {
        let sql = "SELECT * FROM t WHERE id IN <foreach collection=\"ids\" item=\"id\" open=\"(\" separator=\",\" close=\")\">#{id}</foreach>";
        let found = extract_parameters(sql, None, None);
        assert_eq!(found.len(), 1);
        assert!(found[0].collection);
        let v = values(&[("ids", ParamKind::Number, "1,2,3")]);
        assert_eq!(substitute_parameters(sql, &v, None, None), "SELECT * FROM t WHERE id IN (1,2,3)");
    }

    #[test]
    fn disabled_syntaxes_are_ignored() {
        let only_named = [ParamSyntax::Named];
        let found = extract_parameters("SELECT ?, :a, @b", None, Some(&only_named));
        assert_eq!(found.into_iter().map(|d| d.key).collect::<Vec<_>>(), ["a"]);
        assert!(extract_parameters("SELECT ?, :a", None, Some(&[])).is_empty());
    }

    #[test]
    fn sqlserver_declared_variables_are_native() {
        assert_eq!(keys("DECLARE @x INT = 1;\nSELECT @x, @y", db("sqlserver")), ["y"]);
    }

    #[test]
    fn template_support_by_type() {
        assert!(!supports_template_parameters(None, "SELECT :a"));
        assert!(supports_template_parameters(Some("postgres"), "SELECT :a"));
        assert!(!supports_template_parameters(Some("redis"), "GET k"));
        assert!(!supports_template_parameters(Some("elasticsearch"), "GET /idx/_search"));
        assert!(supports_template_parameters(Some("elasticsearch"), "SELECT * FROM idx WHERE a = ?"));
    }
}
