//! SQL snippets: the built-in list, the per-database bodies, the settings normalization, the
//! Snippets page validation and the tab-stop parser (P2.8 Task 7a).
//!
//! - `DEFAULT_SQL_SNIPPETS`, `MANTICORESEARCH_SQL_SNIPPETS` and `resolveSqlSnippetBodyForDatabase`:
//!   `lib/sql/sqlSnippetTemplates.ts`.
//! - `normalizeSqlSnippets`: `stores/settingsStore.ts:1324-1346`.
//! - [`validate_snippet`]: `saveSnippet`, `EditorSettingsDialog.vue:997-1007` (English literals, Ruling R3).
//! - [`parse_snippet`]: `Snippet.parse` / `Snippet.instantiate` of `@codemirror/autocomplete`
//!   (`dist/index.js:1454-1517`), the `snippet()` the Vue editor applies snippet and function
//!   items with.

use std::collections::HashSet;
use std::ops::Range;

use dbx_core::models::connection::DatabaseType;
use serde_json::{json, Value};

use super::completion::database_type_name;
pub use super::completion::Snippet;

/// `DEFAULT_SELECT_ROW_LIMIT`.
const DEFAULT_SELECT_ROW_LIMIT: u32 = 100;

fn snippet(id: &str, label: &str, prefix: &str, body: &str) -> Snippet {
    Snippet { id: id.into(), prefix: prefix.into(), label: label.into(), body: body.into(), enabled: true }
}

/// `DEFAULT_SQL_SNIPPETS`: the 11 built-ins.
pub fn default_snippets() -> Vec<Snippet> {
    vec![
        snippet("builtin-sel", "select *", "sel", &default_select_body()),
        snippet("builtin-ins", "insert into", "ins", "INSERT INTO table (columns)\nVALUES (values);"),
        snippet("builtin-upd", "update set", "upd", "UPDATE table\nSET column = value\nWHERE condition;"),
        snippet(
            "builtin-cte",
            "common table expression",
            "cte",
            "WITH name AS (\n  SELECT columns\n  FROM table\n)\nSELECT *\nFROM name;",
        ),
        snippet("builtin-join", "join", "join", "JOIN table ON left_column = right_column"),
        snippet("builtin-case", "case when", "case", "CASE\n  WHEN condition THEN value\n  ELSE default\nEND"),
        snippet("builtin-ct", "create table", "ct", "CREATE TABLE table (\n  column type\n);"),
        snippet("builtin-ex", "exists", "ex", "EXISTS (\n  SELECT 1\n  FROM table\n  WHERE condition\n)"),
        snippet("builtin-nex", "not exists", "nex", "NOT EXISTS (\n  SELECT 1\n  FROM table\n  WHERE condition\n)"),
        snippet("builtin-at", "alter table add column", "at", "ALTER TABLE table\nADD COLUMN column type;"),
        snippet("builtin-ci", "create index", "ci", "CREATE INDEX idx_name\nON table (column);"),
    ]
}

fn default_select_body() -> String {
    format!("SELECT *\nFROM table\nLIMIT {DEFAULT_SELECT_ROW_LIMIT};")
}

/// `MANTICORESEARCH_SQL_SNIPPETS`: only the Manticore Search completion path adds them.
pub fn manticore_snippets() -> Vec<Snippet> {
    vec![
        snippet("builtin-manticore-match", "match query", "match", "MATCH('query')"),
        snippet("builtin-manticore-facet", "facet", "facet", "FACET column"),
        snippet("builtin-manticore-show-meta", "show meta", "m", "SHOW META;"),
        snippet("builtin-manticore-show-tables", "show tables", "tab", "SHOW TABLES;"),
        snippet("builtin-manticore-call-pq", "call pq", "p", "CALL PQ ('pq', ('{\"title\":\"query\"}'));"),
    ]
}

/// The select snippet's limit style for a database (`SELECT_SNIPPET_LIMIT_STYLE_BY_DATABASE`).
fn select_body(db: Option<&str>) -> String {
    let limit = DEFAULT_SELECT_ROW_LIMIT;
    match db {
        Some("oracle" | "oceanbase-oracle" | "oscar" | "dameng") => {
            format!("SELECT *\nFROM table\nWHERE ROWNUM <= {limit};")
        }
        Some("db2") => format!("SELECT *\nFROM table\nFETCH FIRST {limit} ROWS ONLY;"),
        Some("sqlserver" | "access" | "iris" | "teradata") => format!("SELECT TOP {limit} *\nFROM table;"),
        Some("informix") => format!("SELECT FIRST {limit} *\nFROM table;"),
        Some("firebird") => format!("SELECT *\nFROM table\nROWS {limit};"),
        Some("jdbc") => "SELECT *\nFROM table;".to_string(),
        _ => default_select_body(),
    }
}

fn update_body(db: Option<&str>) -> &'static str {
    if db == Some("clickhouse") {
        "ALTER TABLE table\nUPDATE column = value\nWHERE condition;"
    } else {
        "UPDATE table\nSET column = value\nWHERE condition;"
    }
}

fn add_column_body(db: Option<&str>) -> &'static str {
    match db {
        Some("oracle" | "oceanbase-oracle" | "yashandb" | "xugu" | "dameng" | "iris" | "informix") => {
            "ALTER TABLE table\nADD (column type);"
        }
        Some("sqlserver" | "kingbase" | "cassandra" | "teradata") => "ALTER TABLE table\nADD column type;",
        _ => "ALTER TABLE table\nADD COLUMN column type;",
    }
}

/// `resolveSqlSnippetBodyForDatabase(snippet, databaseType)`: a built-in whose body still is the
/// shipped default gets its per-database body; an edited body is kept. `db` is the Vue database
/// type name.
pub fn resolve_snippet_body(snippet: &Snippet, db: Option<&str>) -> String {
    let default = default_snippets().into_iter().find(|s| s.id == snippet.id);
    match default {
        Some(default) if default.body == snippet.body => match snippet.id.as_str() {
            "builtin-sel" => select_body(db),
            "builtin-upd" => update_body(db).to_string(),
            "builtin-at" => add_column_body(db).to_string(),
            _ => snippet.body.clone(),
        },
        _ => snippet.body.clone(),
    }
}

/// [`resolve_snippet_body`] for a typed database.
pub fn snippet_body_for(snippet: &Snippet, db: Option<DatabaseType>) -> String {
    resolve_snippet_body(snippet, db.map(database_type_name))
}

/// `BUILTIN_SNIPPET_PLACEHOLDER_RE` replacement (`applyBuiltinSnippetPlaceholders`): each
/// placeholder word of a built-in body becomes a `${word}` field.
pub fn builtin_placeholders(body: &str) -> String {
    const WORDS: [&str; 12] = [
        "idx_name",
        "left_column",
        "right_column",
        "columns",
        "values",
        "condition",
        "column",
        "default",
        "value",
        "name",
        "type",
        "table",
    ];
    let mut out = String::with_capacity(body.len() + 16);
    let mut word = String::new();
    let flush = |word: &mut String, out: &mut String| {
        if WORDS.contains(&word.as_str()) {
            out.push_str("${");
            out.push_str(word);
            out.push('}');
        } else {
            out.push_str(word);
        }
        word.clear();
    };
    for c in body.chars() {
        // JS `\b`: ASCII word characters only.
        if c.is_ascii_alphanumeric() || c == '_' {
            word.push(c);
        } else {
            flush(&mut word, &mut out);
            out.push(c);
        }
    }
    flush(&mut word, &mut out);
    out
}

/// `normalizeSqlSnippets(value, existing)` (`settingsStore.ts:1324-1346`).
pub fn normalize_sql_snippets(value: Option<&Value>, existing: Option<Vec<Snippet>>) -> Vec<Snippet> {
    let fallback = || existing.clone().unwrap_or_else(default_snippets);
    let Some(Value::Array(items)) = value else { return fallback() };
    if items.is_empty() {
        return Vec::new();
    }
    let mut valid: Vec<Snippet> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for item in items {
        let Some(o) = item.as_object() else { continue };
        let text = |k: &str| o.get(k).and_then(Value::as_str);
        let (Some(id), Some(label), Some(prefix), Some(body)) =
            (text("id"), text("label"), text("prefix"), text("body"))
        else {
            continue;
        };
        if id.is_empty() || label.is_empty() || prefix.is_empty() {
            continue;
        }
        if !seen.insert(prefix.to_string()) {
            continue;
        }
        valid.push(Snippet {
            id: id.into(),
            prefix: prefix.into(),
            label: label.into(),
            body: body.into(),
            // Older settings do not have the field; only an explicit false disables a snippet.
            enabled: o.get("enabled") != Some(&Value::Bool(false)),
        });
    }
    if valid.is_empty() {
        return fallback();
    }
    valid
}

/// The stored JSON of a snippet list (`editableSnippet`).
pub fn snippets_value(list: &[Snippet]) -> Value {
    Value::Array(list.iter().map(snippet_value).collect())
}

pub fn snippet_value(s: &Snippet) -> Value {
    json!({ "id": s.id, "label": s.label, "prefix": s.prefix, "body": s.body, "enabled": s.enabled })
}

/// `saveSnippet` validation (`SD:997-1007`): the trimmed `prefix` is required and unique among
/// `others` (the item being edited excluded). The messages are English literals in Vue.
pub fn validate_snippet(prefix: &str, others: &[Snippet], editing: Option<&str>) -> Result<(), &'static str> {
    let prefix = prefix.trim();
    if prefix.is_empty() {
        return Err("Prefix is required.");
    }
    if others.iter().any(|s| s.prefix == prefix && Some(s.id.as_str()) != editing) {
        return Err("Prefix must be unique.");
    }
    Ok(())
}

// --------------------------------------------------------------------------- tab stops

/// A parsed snippet: the text and its fields. `stops` is grouped by field in CodeMirror's visit
/// order (numbered fields ascending, `${0}` first as CodeMirror sorts it, unnumbered fields
/// after); a group lists every occurrence, the first is the one that is selected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TabStops {
    pub text: String,
    pub stops: Vec<Vec<Range<usize>>>,
}

struct FieldDef {
    seq: Option<u64>,
    name: String,
}

struct FieldPos {
    field: usize,
    line: usize,
    from: usize,
    to: usize,
}

struct Match {
    start: usize,
    end: usize,
    digits: String,
    numbered_name: String,
    plain_name: String,
}

fn is_brace(c: char) -> bool {
    c == '{' || c == '}'
}

/// The `((?:\\[{}]|[^{}])*)` alternative: the index of the closing `}` it stops at.
fn plain_name_end(chars: &[char], mut p: usize) -> Option<usize> {
    // Iterative backtracking: remember where a `\{` / `\}` pair could instead be a lone `\`.
    let mut alternatives: Vec<usize> = Vec::new();
    loop {
        if p < chars.len() && chars[p] == '\\' && p + 1 < chars.len() && is_brace(chars[p + 1]) {
            alternatives.push(p + 1);
            p += 2;
            continue;
        }
        if p < chars.len() && !is_brace(chars[p]) {
            p += 1;
            continue;
        }
        if p < chars.len() && chars[p] == '}' {
            return Some(p);
        }
        match alternatives.pop() {
            Some(back) => p = back,
            None => return None,
        }
    }
}

/// `/[#$]\{(?:(\d+)(?::([^{}]*))?|((?:\\[{}]|[^{}])*))\}/.exec(line)`.
fn find_field(chars: &[char]) -> Option<Match> {
    for i in 0..chars.len() {
        if !(chars[i] == '#' || chars[i] == '$') || chars.get(i + 1) != Some(&'{') {
            continue;
        }
        let body = i + 2;
        let run = chars[body..].iter().take_while(|c| c.is_ascii_digit()).count();
        for count in (1..=run).rev() {
            let at = body + count;
            let digits: String = chars[body..at].iter().collect();
            if chars.get(at) == Some(&'}') {
                return Some(Match {
                    start: i,
                    end: at + 1,
                    digits,
                    numbered_name: String::new(),
                    plain_name: String::new(),
                });
            }
            if chars.get(at) == Some(&':') {
                let name_end = (at + 1..chars.len()).find(|&q| is_brace(chars[q])).unwrap_or(chars.len());
                if chars.get(name_end) == Some(&'}') {
                    return Some(Match {
                        start: i,
                        end: name_end + 1,
                        digits,
                        numbered_name: chars[at + 1..name_end].iter().collect(),
                        plain_name: String::new(),
                    });
                }
            }
        }
        if let Some(end) = plain_name_end(chars, body) {
            return Some(Match {
                start: i,
                end: end + 1,
                digits: String::new(),
                numbered_name: String::new(),
                plain_name: chars[body..end].iter().collect(),
            });
        }
    }
    None
}

fn unescape_braces(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '\\' && chars.get(i + 1).copied().is_some_and(is_brace) {
            out.push(chars[i + 1]);
            i += 2;
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}

fn split_lines(template: &str) -> Vec<&str> {
    let mut lines = Vec::new();
    let bytes = template.as_bytes();
    let (mut start, mut i) = (0, 0);
    while i < bytes.len() {
        match bytes[i] {
            b'\n' => {
                lines.push(&template[start..i]);
                i += 1;
                start = i;
            }
            b'\r' => {
                lines.push(&template[start..i]);
                i += if bytes.get(i + 1) == Some(&b'\n') { 2 } else { 1 };
                start = i;
            }
            _ => i += 1,
        }
    }
    lines.push(&template[start..]);
    lines
}

/// `Snippet.parse`: the lines with their fields removed and each field's place (in chars).
fn parse_lines(template: &str) -> (Vec<String>, Vec<FieldPos>, usize) {
    let mut fields: Vec<FieldDef> = Vec::new();
    let mut lines: Vec<String> = Vec::new();
    let mut positions: Vec<FieldPos> = Vec::new();
    for raw_line in split_lines(template) {
        let mut chars: Vec<char> = raw_line.chars().collect();
        while let Some(m) = find_field(&chars) {
            let seq: Option<u64> = (!m.digits.is_empty()).then(|| m.digits.parse().unwrap_or(u64::MAX));
            let raw_name = if !m.numbered_name.is_empty() { m.numbered_name.clone() } else { m.plain_name.clone() };
            let name = unescape_braces(&raw_name);
            let mut found: Option<usize> = None;
            for (i, field) in fields.iter().enumerate() {
                let same = match seq {
                    Some(seq) => field.seq == Some(seq),
                    None => !name.is_empty() && field.name == name,
                };
                if same {
                    found = Some(i);
                }
            }
            let found = match found {
                Some(found) => found,
                None => {
                    let mut i = 0;
                    while i < fields.len()
                        && (seq.is_none() || fields[i].seq.is_some_and(|existing| Some(existing) < seq))
                    {
                        i += 1;
                    }
                    fields.insert(i, FieldDef { seq, name: name.clone() });
                    for pos in positions.iter_mut() {
                        if pos.field >= i {
                            pos.field += 1;
                        }
                    }
                    i
                }
            };
            for pos in positions.iter_mut() {
                if pos.line == lines.len() && pos.from > m.start {
                    let snip = if m.numbered_name.is_empty() { 2 } else { 3 + m.digits.chars().count() };
                    pos.from = pos.from.saturating_sub(snip);
                    pos.to = pos.to.saturating_sub(snip);
                }
            }
            positions.push(FieldPos {
                field: found,
                line: lines.len(),
                from: m.start,
                to: m.start + name.chars().count(),
            });
            let mut next: Vec<char> = chars[..m.start].to_vec();
            next.extend(raw_name.chars());
            next.extend_from_slice(&chars[m.end..]);
            chars = next;
        }
        // `line.replace(/\\([{}])/g, ...)`: the shift uses the index in the line as it is here.
        let mut out = String::new();
        let mut i = 0;
        while i < chars.len() {
            if chars[i] == '\\' && chars.get(i + 1).copied().is_some_and(is_brace) {
                for pos in positions.iter_mut() {
                    if pos.line == lines.len() && pos.from > i {
                        pos.from -= 1;
                        pos.to -= 1;
                    }
                }
                out.push(chars[i + 1]);
                i += 2;
            } else {
                out.push(chars[i]);
                i += 1;
            }
        }
        lines.push(out);
    }
    let field_count = fields.len();
    (lines, positions, field_count)
}

/// `Snippet.parse(body).instantiate(state, pos)`: continuation lines get `base_indent` plus one
/// `indent_unit` per leading tab. The ranges are byte offsets into `text`.
pub fn parse_snippet_with_indent(body: &str, base_indent: &str, indent_unit: &str) -> TabStops {
    let (lines, positions, field_count) = parse_lines(body);
    let mut text = String::new();
    // Per line: where the line's first original char lands in `text` and how many leading tabs it lost.
    let mut line_starts: Vec<(usize, usize)> = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        if index > 0 {
            text.push('\n');
        }
        if index == 0 {
            line_starts.push((text.len(), 0));
            text.push_str(line);
        } else {
            let tabs = line.chars().take_while(|c| *c == '\t').count();
            let mut indent = base_indent.to_string();
            for _ in 0..tabs {
                indent.push_str(indent_unit);
            }
            line_starts.push((text.len() + indent.len(), tabs));
            text.push_str(&indent);
            text.push_str(&line[tabs..]);
        }
    }
    let byte_of = |line: usize, char_index: usize| {
        let s = &lines[line];
        s.char_indices().nth(char_index).map_or(s.len(), |(b, _)| b)
    };
    let mut stops: Vec<Vec<Range<usize>>> = vec![Vec::new(); field_count];
    for pos in &positions {
        let (start, tabs) = line_starts[pos.line];
        let from = start + byte_of(pos.line, pos.from).saturating_sub(tabs);
        let to = start + byte_of(pos.line, pos.to).saturating_sub(tabs);
        stops[pos.field].push(from..to);
    }
    TabStops { text, stops }
}

/// [`parse_snippet_with_indent`] at column 0 with CodeMirror's two-space indent unit.
pub fn parse_snippet(body: &str) -> TabStops {
    parse_snippet_with_indent(body, "", "  ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn by_id(id: &str) -> Snippet {
        default_snippets().into_iter().chain(manticore_snippets()).find(|s| s.id == id).unwrap()
    }

    #[test]
    fn eleven_builtins_in_vue_order() {
        let ids: Vec<String> = default_snippets().into_iter().map(|s| s.id).collect();
        assert_eq!(
            ids,
            [
                "builtin-sel",
                "builtin-ins",
                "builtin-upd",
                "builtin-cte",
                "builtin-join",
                "builtin-case",
                "builtin-ct",
                "builtin-ex",
                "builtin-nex",
                "builtin-at",
                "builtin-ci"
            ]
        );
        assert!(default_snippets().iter().all(|s| s.enabled));
        assert_eq!(manticore_snippets().len(), 5);
    }

    #[test]
    fn select_body_follows_the_database() {
        let sel = by_id("builtin-sel");
        assert_eq!(resolve_snippet_body(&sel, None), "SELECT *\nFROM table\nLIMIT 100;");
        assert_eq!(resolve_snippet_body(&sel, Some("sqlserver")), "SELECT TOP 100 *\nFROM table;");
        assert_eq!(resolve_snippet_body(&sel, Some("oracle")), "SELECT *\nFROM table\nWHERE ROWNUM <= 100;");
        assert_eq!(resolve_snippet_body(&sel, Some("jdbc")), "SELECT *\nFROM table;");
        assert_eq!(
            resolve_snippet_body(&by_id("builtin-upd"), Some("clickhouse")),
            "ALTER TABLE table\nUPDATE column = value\nWHERE condition;"
        );
        assert_eq!(resolve_snippet_body(&by_id("builtin-at"), Some("dameng")), "ALTER TABLE table\nADD (column type);");
        assert_eq!(resolve_snippet_body(&by_id("builtin-at"), Some("kingbase")), "ALTER TABLE table\nADD column type;");
    }

    #[test]
    fn an_edited_builtin_body_is_kept() {
        let mut sel = by_id("builtin-sel");
        sel.body = "SELECT 1;".into();
        assert_eq!(resolve_snippet_body(&sel, Some("oracle")), "SELECT 1;");
    }

    #[test]
    fn placeholders_become_named_fields() {
        assert_eq!(
            builtin_placeholders("INSERT INTO table (columns)\nVALUES (values);"),
            "INSERT INTO ${table} (${columns})\nVALUES (${values});"
        );
        assert_eq!(
            builtin_placeholders("JOIN table ON left_column = right_column"),
            "JOIN ${table} ON ${left_column} = ${right_column}"
        );
        assert_eq!(builtin_placeholders("tables values_x"), "tables values_x");
    }

    #[test]
    fn validation_messages_are_english() {
        let list = default_snippets();
        assert_eq!(validate_snippet("   ", &list, None), Err("Prefix is required."));
        assert_eq!(validate_snippet(" sel ", &list, None), Err("Prefix must be unique."));
        assert_eq!(validate_snippet("sel", &list, Some("builtin-sel")), Ok(()));
        assert_eq!(validate_snippet("zz", &list, None), Ok(()));
    }

    #[test]
    fn parser_orders_numbered_fields() {
        let parsed = parse_snippet("${2:b} then ${1:a}");
        assert_eq!(parsed.text, "b then a");
        assert_eq!(parsed.stops, vec![vec![7..8], vec![0..1]]);
    }

    #[test]
    fn parser_links_equal_numbers_and_nests() {
        assert_eq!(parse_snippet("${1:x} + ${1:x}").stops, vec![vec![0..1, 4..5]]);
        let nested = parse_snippet("a ${1:b ${2:c}} d");
        assert_eq!(nested.text, "a b c d");
        assert_eq!(nested.stops, vec![vec![2..5], vec![4..5]]);
    }

    #[test]
    fn parser_indents_continuation_lines() {
        let parsed = parse_snippet_with_indent("a\n\t${1:x}", "  ", "    ");
        assert_eq!(parsed.text, "a\n      x");
        assert_eq!(parsed.stops, vec![vec![8..9]]);
    }

    #[test]
    fn escaped_braces_are_literal() {
        let parsed = parse_snippet("{\\}${1:x}");
        assert_eq!(parsed.text, "{}x");
    }

    #[test]
    fn normalize_matches_the_recorded_cases() {
        let fixture: Value = serde_json::from_str(include_str!("../../tests/fixtures/settings-parity.json")).unwrap();
        let mut replayed = 0;
        for case in fixture["normalize"].as_array().unwrap() {
            if case["key"] != "snippets" {
                continue;
            }
            let expected = match case["output"].get("snippets") {
                Some(v) => v.clone(),
                None => fixture["defaults"]["snippets"].clone(),
            };
            let actual = snippets_value(&normalize_sql_snippets(case["input"].get("snippets"), None));
            assert_eq!(actual, expected, "{}", case["name"]);
            replayed += 1;
        }
        assert!(replayed >= 8, "only {replayed} cases");
    }
}
