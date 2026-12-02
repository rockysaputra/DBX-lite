//! Port of the Vue statement-range logic (`lib/sql/sqlStatementRanges.ts`,
//! `lib/sql/statementDelimiter.ts` and the Mongo command splitter in
//! `lib/mongo/mongoShellCommand.ts`), so the execution target at the cursor is the one
//! Vue picks. The algorithms run on UTF-16 code units, the unit Vue's offsets use, and every
//! offset in this module is a UTF-16 offset. `rules.rs` converts to and from the editor's byte
//! offsets.
//!
//! dbx-core's `split_sql_statement_ranges_with_options` is not used: it has no `hitFrom`, splits
//! soft statements only at blank lines, and is private. The fixture (`query-parity.json`) is
//! recorded from the Vue code, so Vue's own algorithm is mirrored here.
//!
//! Simplified against Vue (parity-gaps row "Mongo command parsing"): `parseMongoCommand` is
//! approximated by [`mongo_command_parses`]. MongoDB execution lands with the document surface.

use std::sync::OnceLock;

use regex::Regex;

pub type Db<'a> = Option<&'a str>;

/// `RawStatement` minus the text (sliced on demand).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Raw {
    pub hit_from: usize,
    pub from: usize,
    pub to: usize,
}

/// `SqlTextRange` offsets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    pub from: usize,
    pub to: usize,
}

// ---------------------------------------------------------------------------------------------
// UTF-16 helpers
// ---------------------------------------------------------------------------------------------

/// `sql[i]`; 0 stands for `undefined` (a NUL in the text never matches anything this module tests).
fn c(s: &[u16], i: usize) -> u16 {
    s.get(i).copied().unwrap_or(0)
}

fn u(ch: char) -> u16 {
    ch as u16
}

fn starts_with(s: &[u16], i: usize, needle: &str) -> bool {
    let mut k = 0;
    for b in needle.encode_utf16() {
        if s.get(i + k).copied() != Some(b) {
            return false;
        }
        k += 1;
    }
    true
}

fn index_of_unit(s: &[u16], unit: u16, from: usize) -> Option<usize> {
    (from..s.len()).find(|&i| s[i] == unit)
}

fn index_of_str(s: &[u16], needle: &str, from: usize) -> Option<usize> {
    (from..s.len()).find(|&i| starts_with(s, i, needle))
}

/// `sql.lastIndexOf(unit, from)` with JS clamping (a negative `from` acts as 0).
fn last_index_of_unit(s: &[u16], unit: u16, from: i64) -> Option<usize> {
    if s.is_empty() {
        return None;
    }
    let start = from.max(0) as usize;
    let start = start.min(s.len() - 1);
    (0..=start).rev().find(|&i| s[i] == unit)
}

fn slice(s: &[u16], a: usize, b: usize) -> &[u16] {
    let b = b.min(s.len());
    let a = a.min(b);
    &s[a..b]
}

fn string_of(s: &[u16], a: usize, b: usize) -> String {
    String::from_utf16_lossy(slice(s, a, b))
}

/// JS `\s` / `String.prototype.trim` white space.
pub fn is_js_ws(ch: u16) -> bool {
    matches!(
        ch,
        0x09 | 0x0A | 0x0B | 0x0C | 0x0D | 0x20 | 0xA0 | 0x1680 | 0x2000
            ..=0x200A | 0x2028 | 0x2029 | 0x202F | 0x205F | 0x3000 | 0xFEFF
    )
}

fn is_sql_ws(ch: u16) -> bool {
    ch == 0x20 || ch == 0x09 || ch == 0x0D || ch == 0x0A
}

fn is_blank(s: &[u16], a: usize, b: usize) -> bool {
    slice(s, a, b).iter().all(|&x| is_js_ws(x))
}

fn is_word_start(ch: u16) -> bool {
    (ch >= u('A') && ch <= u('Z')) || (ch >= u('a') && ch <= u('z')) || ch == u('_')
}

fn is_word_part(ch: u16) -> bool {
    is_word_start(ch) || (ch >= u('0') && ch <= u('9')) || ch == u('$')
}

/// `/^[A-Za-z_][\w$]*/.exec(sql.slice(pos))` -> end offset of the match.
fn word_end_at(s: &[u16], pos: usize) -> Option<usize> {
    if !is_word_start(c(s, pos)) {
        return None;
    }
    let mut j = pos + 1;
    while j < s.len() && is_word_part(s[j]) {
        j += 1;
    }
    Some(j)
}

fn upper_word(s: &[u16], a: usize, b: usize) -> String {
    string_of(s, a, b).to_uppercase()
}

/// `/^\$[A-Za-z_0-9]*\$/.exec(sql.slice(i))` -> (match length, tag).
fn dollar_tag_at(s: &[u16], i: usize) -> Option<(usize, Vec<u16>)> {
    if c(s, i) != u('$') {
        return None;
    }
    let mut j = i + 1;
    while j < s.len() && (is_word_start(s[j]) || (s[j] >= u('0') && s[j] <= u('9'))) {
        j += 1;
    }
    if c(s, j) == u('$') {
        Some((j - i + 1, s[i + 1..j].to_vec()))
    } else {
        None
    }
}

fn closing_tag_at(s: &[u16], i: usize, tag: &[u16]) -> Option<usize> {
    let len = tag.len() + 2;
    if c(s, i) == u('$') && s.get(i + 1..i + 1 + tag.len()) == Some(tag) && c(s, i + 1 + tag.len()) == u('$') {
        Some(len)
    } else {
        None
    }
}

// ---------------------------------------------------------------------------------------------
// Dialect predicates
// ---------------------------------------------------------------------------------------------

fn is_http_json_rest(db: Db) -> bool {
    matches!(db, Some("elasticsearch" | "easysearch" | "meilisearch"))
}

fn is_oracle_like(db: Db) -> bool {
    matches!(db, Some("oracle" | "dameng" | "gaussdb" | "yashandb" | "oscar" | "oceanbase-oracle" | "xugu" | "argo"))
}

fn is_mysql_routine_db(db: Db) -> bool {
    matches!(db, Some("mysql" | "doris" | "starrocks" | "manticoresearch" | "goldendb"))
}

fn backslash_escapes(db: Db) -> bool {
    matches!(db, Some("mysql" | "doris" | "starrocks" | "hive" | "argo" | "impala" | "spark" | "databend"))
}

fn mysql_create_table_option_db(db: Db) -> bool {
    matches!(db, Some("mysql" | "doris" | "starrocks" | "manticoresearch" | "goldendb" | "gbase"))
}

fn bracket_quotes(db: Db) -> bool {
    !matches!(db, Some("doris" | "starrocks"))
}

/// `supportsExecutionTargetPicker`.
pub fn supports_execution_target_picker(db: Db) -> bool {
    match db {
        None => false,
        Some("redis") => true,
        Some(d) if is_http_json_rest(Some(d)) => true,
        Some(d) => !matches!(
            d,
            "mongodb"
                | "elasticsearch"
                | "easysearch"
                | "meilisearch"
                | "qdrant"
                | "milvus"
                | "weaviate"
                | "chromadb"
                | "etcd"
                | "zookeeper"
                | "consul"
                | "mq"
                | "neo4j"
                | "victoriametrics"
        ),
    }
}

// ---------------------------------------------------------------------------------------------
// Comment / line helpers
// ---------------------------------------------------------------------------------------------

/// `#{name}` / `#{a.b}`: `readSqlBracedParameterAt(sql, pos)?.syntax === "mybatis"`.
fn is_mybatis_parameter(s: &[u16], pos: usize) -> bool {
    if !starts_with(s, pos, "#{") {
        return false;
    }
    let Some(close) = index_of_unit(s, u('}'), pos + 2) else { return false };
    let name = string_of(s, pos + 2, close);
    let name = name.trim_matches(|ch: char| ch.is_whitespace() || ch == '\u{feff}');
    !name.is_empty()
        && name.split('.').all(|part| {
            let mut chars = part.chars();
            chars.next().is_some_and(|ch| ch.is_alphabetic() || ch == '_')
                && chars.all(|ch| ch.is_alphanumeric() || ch == '_')
        })
}

fn starts_hash_line_comment(s: &[u16], pos: usize, db: Db) -> bool {
    if db == Some("sqlserver") || c(s, pos) != u('#') {
        return false;
    }
    !is_mybatis_parameter(s, pos)
}

fn starts_line_comment(s: &[u16], pos: usize, db: Db) -> bool {
    (c(s, pos) == u('-') && c(s, pos + 1) == u('-')) || starts_hash_line_comment(s, pos, db)
}

fn starts_block_comment(s: &[u16], pos: usize) -> bool {
    c(s, pos) == u('/') && c(s, pos + 1) == u('*')
}

fn trim_range_end(s: &[u16], from: usize, to: usize) -> usize {
    let mut end = to.min(s.len());
    while end > from && is_sql_ws(s[end - 1]) {
        end -= 1;
    }
    end
}

fn is_at_line_start(s: &[u16], pos: usize) -> bool {
    let mut i = pos;
    while i > 0 {
        i -= 1;
        let ch = s[i];
        if ch == 0x0A || ch == 0x0D {
            return true;
        }
        if ch != 0x20 && ch != 0x09 {
            return false;
        }
    }
    true
}

fn find_line_end(s: &[u16], pos: usize) -> usize {
    let newline = index_of_unit(s, 0x0A, pos);
    let cr = index_of_unit(s, 0x0D, pos);
    match (newline, cr) {
        (None, None) => s.len(),
        (None, Some(x)) | (Some(x), None) => x,
        (Some(a), Some(b)) => a.min(b),
    }
}

fn next_line_start(s: &[u16], line_end: usize) -> usize {
    if c(s, line_end) == 0x0D && c(s, line_end + 1) == 0x0A {
        return line_end + 2;
    }
    if c(s, line_end) == 0x0A || c(s, line_end) == 0x0D {
        return line_end + 1;
    }
    line_end
}

fn js_trim(s: &[u16]) -> &[u16] {
    let mut a = 0;
    let mut b = s.len();
    while a < b && is_js_ws(s[a]) {
        a += 1;
    }
    while b > a && is_js_ws(s[b - 1]) {
        b -= 1;
    }
    &s[a..b]
}

fn is_slash_line(s: &[u16], pos: usize) -> bool {
    let line_end = find_line_end(s, pos);
    js_trim(slice(s, pos, line_end)) == [u('/')]
}

fn is_sqlserver_go_line(s: &[u16], pos: usize) -> bool {
    let line_end = find_line_end(s, pos);
    let line = string_of(js_trim(slice(s, pos, line_end)), 0, usize::MAX);
    static GO: OnceLock<Regex> = OnceLock::new();
    GO.get_or_init(|| Regex::new(r"(?i)^go(?:\s+[0-9]+)?$").unwrap()).is_match(&line)
}

fn starts_delimiter_command(s: &[u16], pos: usize) -> bool {
    let prefix = string_of(s, pos, pos + 9).to_lowercase();
    prefix == "delimiter" && (c(s, pos + 9) == 0x20 || c(s, pos + 9) == 0x09)
}

/// `parseDelimiterCommand(line)`.
fn parse_delimiter_command(line: &[u16]) -> Option<Vec<u16>> {
    let text = String::from_utf16_lossy(js_trim(line));
    let lower = text.to_lowercase();
    let rest = lower.strip_prefix("delimiter")?;
    if !rest.starts_with([' ', '\t']) {
        return None;
    }
    let delimiter = text["delimiter".len()..].trim_matches(|ch: char| ch == ' ' || ch == '\t');
    let delimiter = delimiter.trim();
    if delimiter.is_empty() {
        None
    } else {
        Some(delimiter.encode_utf16().collect())
    }
}

// ---------------------------------------------------------------------------------------------
// Elasticsearch / Meilisearch REST requests
// ---------------------------------------------------------------------------------------------

fn rest_request_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)^\s*(?:GET|POST|PUT|PATCH|DELETE|HEAD)\s+\S+").unwrap())
}

fn leading_es_preamble_end(v: &[u16]) -> usize {
    let mut offset = 0;
    while offset < v.len() {
        while offset < v.len() && is_js_ws(v[offset]) {
            offset += 1;
        }
        if offset >= v.len() {
            return offset;
        }
        if v[offset] == u('#') || starts_with(v, offset, "//") {
            offset = index_of_unit(v, 0x0A, offset).map_or(v.len(), |n| n + 1);
            continue;
        }
        if starts_with(v, offset, "/*") {
            offset = index_of_str(v, "*/", offset + 2).map_or(v.len(), |n| n + 2);
            continue;
        }
        break;
    }
    offset
}

fn is_es_request_preamble(v: &[u16]) -> bool {
    leading_es_preamble_end(v) == v.len()
}

/// `stripLeadingElasticsearchComments`.
pub fn strip_leading_es_comments(value: &str) -> String {
    let v: Vec<u16> = value.encode_utf16().collect();
    let end = leading_es_preamble_end(&v);
    String::from_utf16_lossy(&v[end..]).trim_start().to_string()
}

/// `parseElasticsearchRestRequestTarget`: (METHOD, path).
pub fn parse_es_rest_request_target(value: &str) -> Option<(String, String)> {
    let stripped = strip_leading_es_comments(value);
    let line = stripped.split('\n').next().unwrap_or("").trim();
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"(?i)^(GET|POST|PUT|PATCH|DELETE|HEAD)\s+(\S+)").unwrap());
    let m = re.captures(line)?;
    let path = &m[2];
    Some((m[1].to_uppercase(), if path.starts_with('/') { path.to_string() } else { format!("/{path}") }))
}

struct EsLine {
    from: usize,
    to: usize,
}

fn split_es_request_ranges(s: &[u16]) -> Option<Vec<Raw>> {
    let mut lines = Vec::new();
    let mut from = 0;
    loop {
        let newline = index_of_unit(s, 0x0A, from);
        let to = newline.unwrap_or(s.len());
        lines.push(EsLine { from, to });
        match newline {
            None => break,
            Some(n) => from = n + 1,
        }
    }
    // candidates: (lineIndex, from)
    let mut candidates: Vec<(usize, usize)> = Vec::new();
    let mut in_block = false;
    for (line_index, line) in lines.iter().enumerate() {
        let text = &s[line.from..line.to];
        let mut offset = 0;
        while offset < text.len() {
            if in_block {
                match index_of_str(text, "*/", offset) {
                    None => break,
                    Some(close) => {
                        in_block = false;
                        offset = close + 2;
                        continue;
                    }
                }
            }
            while offset < text.len() && is_js_ws(text[offset]) {
                offset += 1;
            }
            if offset >= text.len() {
                break;
            }
            if starts_with(text, offset, "/*") {
                in_block = true;
                offset += 2;
                continue;
            }
            if text[offset] == u('#') || starts_with(text, offset, "//") {
                break;
            }
            if rest_request_re().is_match(&String::from_utf16_lossy(&text[offset..])) {
                candidates.push((line_index, line.from + offset));
            }
            break;
        }
    }
    let first = candidates.iter().position(|&(_, from)| is_es_request_preamble(slice(s, 0, from)))?;
    let requests = &candidates[first..];
    let hit_froms: Vec<usize> = requests
        .iter()
        .enumerate()
        .map(|(idx, &(line_index, from))| {
            let previous_line = if idx > 0 { requests[idx - 1].0 as i64 } else { -1 };
            let mut hit_from = from;
            let mut preamble_line = (previous_line + 1) as usize;
            while preamble_line < line_index {
                let candidate_from = lines[preamble_line].from;
                if is_es_request_preamble(slice(s, candidate_from, from)) {
                    hit_from = candidate_from;
                    break;
                }
                preamble_line += 1;
            }
            hit_from
        })
        .collect();
    Some(
        requests
            .iter()
            .enumerate()
            .map(|(idx, &(_, from))| {
                let raw_to = if idx + 1 < requests.len() { hit_froms[idx + 1] } else { s.len() };
                Raw { hit_from: hit_froms[idx], from, to: trim_range_end(s, from, raw_to) }
            })
            .collect(),
    )
}

// ---------------------------------------------------------------------------------------------
// MySQL routine / Oracle PL/SQL / SAP HANA helpers
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum Quote {
    None,
    Single,
    Double,
    Backtick,
    Bracket,
    Dollar,
    LineComment,
    BlockComment,
}

#[derive(Clone, PartialEq, Eq)]
enum Tok {
    Word(String),
    Semi,
}

fn mysql_routine_tokens(s: &[u16], from: usize, to: usize) -> Vec<Tok> {
    let mut tokens = Vec::new();
    let mut state = Quote::None;
    let mut i = from;
    while i < to {
        let ch = c(s, i);
        let next = c(s, i + 1);
        match state {
            Quote::LineComment => {
                if ch == 0x0A {
                    state = Quote::None;
                }
                i += 1;
                continue;
            }
            Quote::BlockComment => {
                if ch == u('*') && next == u('/') {
                    state = Quote::None;
                    i += 2;
                    continue;
                }
                i += 1;
                continue;
            }
            Quote::Single => {
                if ch == u('\\') && next != 0 {
                    i += 2;
                    continue;
                }
                if ch == u('\'') && next == u('\'') {
                    i += 2;
                    continue;
                }
                if ch == u('\'') {
                    state = Quote::None;
                }
                i += 1;
                continue;
            }
            Quote::Double => {
                if ch == u('\\') && next != 0 {
                    i += 2;
                    continue;
                }
                if ch == u('"') && next == u('"') {
                    i += 2;
                    continue;
                }
                if ch == u('"') {
                    state = Quote::None;
                }
                i += 1;
                continue;
            }
            Quote::Backtick => {
                if ch == u('`') && next == u('`') {
                    i += 2;
                    continue;
                }
                if ch == u('`') {
                    state = Quote::None;
                }
                i += 1;
                continue;
            }
            _ => {}
        }
        if ch == u('-') && next == u('-') {
            state = Quote::LineComment;
            i += 2;
            continue;
        }
        if starts_hash_line_comment(s, i, None) {
            state = Quote::LineComment;
            i += 1;
            continue;
        }
        if ch == u('/') && next == u('*') {
            state = Quote::BlockComment;
            i += 2;
            continue;
        }
        if ch == u('\'') {
            state = Quote::Single;
            i += 1;
            continue;
        }
        if ch == u('"') {
            state = Quote::Double;
            i += 1;
            continue;
        }
        if ch == u('`') {
            state = Quote::Backtick;
            i += 1;
            continue;
        }
        if ch == u(';') {
            tokens.push(Tok::Semi);
            i += 1;
            continue;
        }
        if let Some(end) = word_end_at(s, i) {
            tokens.push(Tok::Word(upper_word(s, i, end)));
            i = end;
            continue;
        }
        i += 1;
    }
    tokens
}

fn mysql_words(tokens: &[Tok]) -> Vec<&str> {
    tokens.iter().filter_map(|t| if let Tok::Word(w) = t { Some(w.as_str()) } else { None }).collect()
}

fn mysql_routine_ddl_start_from_words(words: &[&str]) -> bool {
    if words.first() != Some(&"CREATE") {
        return false;
    }
    for word in &words[1..] {
        if matches!(*word, "PROCEDURE" | "FUNCTION" | "TRIGGER" | "EVENT") {
            return true;
        }
        if matches!(
            *word,
            "DATABASE"
                | "INDEX"
                | "LOGFILE"
                | "ROLE"
                | "SCHEMA"
                | "SERVER"
                | "SPATIAL"
                | "TABLE"
                | "TEMPORARY"
                | "UNIQUE"
                | "USER"
                | "VIEW"
        ) {
            return false;
        }
    }
    false
}

fn mysql_routine_ddl_start_words(tokens: &[Tok]) -> Vec<&str> {
    mysql_words(tokens).into_iter().take(16).collect()
}

fn mysql_tokens_contain_begin(tokens: &[Tok]) -> bool {
    tokens.iter().any(|t| matches!(t, Tok::Word(w) if w == "BEGIN"))
}

fn starts_with_mysql_routine_block(s: &[u16]) -> bool {
    let tokens = mysql_routine_tokens(s, 0, s.len());
    mysql_routine_ddl_start_from_words(&mysql_routine_ddl_start_words(&tokens)) && mysql_tokens_contain_begin(&tokens)
}

/// `advanceMysqlRoutineBlockCompleteness` over the whole token list (the fold is monotone, so a
/// fresh pass equals Vue's incremental one).
fn mysql_routine_block_complete(tokens: &[Tok]) -> bool {
    let mut stack: Vec<&str> = Vec::new();
    let mut saw_begin = false;
    let mut last_word: Option<&str> = None;
    let mut pending_end = false;
    let mut last_kind_semicolon = false;
    let mut any = false;
    for token in tokens {
        any = true;
        match token {
            Tok::Semi => {
                if pending_end {
                    stack.pop();
                    pending_end = false;
                }
                last_word = None;
                last_kind_semicolon = true;
            }
            Tok::Word(value) => {
                let value = value.as_str();
                if pending_end {
                    if value == "CASE" {
                        if stack.last() == Some(&"CASE") {
                            stack.pop();
                        }
                    } else if !matches!(value, "IF" | "LOOP" | "CASE" | "REPEAT" | "WHILE") {
                        stack.pop();
                    }
                    pending_end = false;
                }
                if value == "BEGIN" {
                    if last_word != Some("END") {
                        saw_begin = true;
                        stack.push("BEGIN");
                    }
                } else if value == "CASE" {
                    if last_word != Some("END") {
                        stack.push("CASE");
                    }
                } else if value == "END" && saw_begin {
                    pending_end = true;
                }
                last_word = Some(value);
                last_kind_semicolon = false;
            }
        }
    }
    any && saw_begin && stack.is_empty() && last_kind_semicolon
}

#[derive(Clone)]
struct PlTok {
    semi: bool,
    value: String,
    to: usize,
}

fn oracle_tokens(s: &[u16]) -> Vec<PlTok> {
    let mut tokens = Vec::new();
    let mut state = Quote::None;
    let mut i = 0;
    while i < s.len() {
        let ch = s[i];
        let next = c(s, i + 1);
        match state {
            Quote::LineComment => {
                if ch == 0x0A {
                    state = Quote::None;
                }
                i += 1;
                continue;
            }
            Quote::BlockComment => {
                if ch == u('*') && next == u('/') {
                    state = Quote::None;
                    i += 2;
                    continue;
                }
                i += 1;
                continue;
            }
            Quote::Single => {
                if ch == u('\'') && next == u('\'') {
                    i += 2;
                    continue;
                }
                if ch == u('\'') {
                    state = Quote::None;
                }
                i += 1;
                continue;
            }
            Quote::Double => {
                if ch == u('"') && next == u('"') {
                    i += 2;
                    continue;
                }
                if ch == u('"') {
                    state = Quote::None;
                }
                i += 1;
                continue;
            }
            _ => {}
        }
        if ch == u('-') && next == u('-') {
            state = Quote::LineComment;
            i += 2;
            continue;
        }
        if ch == u('/') && next == u('*') {
            state = Quote::BlockComment;
            i += 2;
            continue;
        }
        if ch == u('\'') {
            state = Quote::Single;
            i += 1;
            continue;
        }
        if ch == u('"') {
            state = Quote::Double;
            i += 1;
            continue;
        }
        if ch == u(';') {
            tokens.push(PlTok { semi: true, value: ";".into(), to: i + 1 });
            i += 1;
            continue;
        }
        if is_word_start(ch) {
            let from = i;
            i += 1;
            while i < s.len() && (is_word_start(s[i]) || (s[i] >= u('0') && s[i] <= u('9')) || s[i] == u('$')) {
                i += 1;
            }
            tokens.push(PlTok { semi: false, value: upper_word(s, from, i), to: i });
            continue;
        }
        i += 1;
    }
    tokens
}

fn pl_words(tokens: &[PlTok]) -> Vec<String> {
    tokens.iter().filter(|t| !t.semi).map(|t| t.value.clone()).collect()
}

fn skip_oracle_create_modifiers(words: &[String], start: usize) -> usize {
    let mut index = start;
    while index < words.len() {
        if words[index] == "OR" && words.get(index + 1).map(String::as_str) == Some("REPLACE") {
            index += 2;
            continue;
        }
        if matches!(words[index].as_str(), "FORCE" | "NOFORCE" | "EDITIONABLE" | "NONEDITIONABLE") {
            index += 1;
            continue;
        }
        break;
    }
    index
}

fn word_is(words: &[String], i: usize, w: &str) -> bool {
    words.get(i).map(String::as_str) == Some(w)
}

fn starts_with_oracle_block_words(words: &[String]) -> bool {
    let Some(first) = words.first() else { return false };
    if first == "DECLARE" || first == "BEGIN" {
        return first != "BEGIN" || !word_is(words, 1, "TRANSACTION");
    }
    if first != "CREATE" {
        return false;
    }
    let index = skip_oracle_create_modifiers(words, 1);
    if word_is(words, index, "PACKAGE") && word_is(words, index + 1, "BODY") {
        return true;
    }
    if word_is(words, index, "TYPE") && word_is(words, index + 1, "BODY") {
        return true;
    }
    if word_is(words, index, "TYPE") {
        return false;
    }
    matches!(words.get(index).map(String::as_str), Some("FUNCTION" | "PROCEDURE" | "TRIGGER" | "PACKAGE"))
}

fn starts_with_oracle_block(s: &[u16]) -> bool {
    starts_with_oracle_block_words(&pl_words(&oracle_tokens(s)))
}

fn starts_with_postgres_dollar_routine_prefix(s: &[u16]) -> bool {
    let words = pl_words(&oracle_tokens(s));
    if !word_is(&words, 0, "CREATE") {
        return false;
    }
    let index = skip_oracle_create_modifiers(&words, 1);
    (word_is(&words, index, "FUNCTION") || word_is(&words, index, "PROCEDURE"))
        && words.last().map(String::as_str) == Some("AS")
}

fn previous_word(tokens: &[PlTok], index: usize) -> Option<&str> {
    for t in tokens[..index].iter().rev() {
        if t.semi {
            return None;
        }
        return Some(t.value.as_str());
    }
    None
}

fn next_word(tokens: &[PlTok], index: usize) -> Option<&str> {
    for t in &tokens[index + 1..] {
        if t.semi {
            return None;
        }
        return Some(t.value.as_str());
    }
    None
}

fn starts_with_hana_script_block(s: &[u16]) -> bool {
    pl_words(&oracle_tokens(s)).first().map(String::as_str) == Some("DO")
}

fn hana_script_block_complete(s: &[u16]) -> bool {
    if !starts_with_hana_script_block(s) {
        return false;
    }
    let tokens = oracle_tokens(s);
    let mut stack: Vec<String> = Vec::new();
    let mut saw_begin = false;
    for (index, token) in tokens.iter().enumerate() {
        if token.semi {
            continue;
        }
        match token.value.as_str() {
            "BEGIN" => {
                if previous_word(&tokens, index) == Some("END") {
                    continue;
                }
                stack.push("BLOCK".into());
                saw_begin = true;
            }
            "IF" | "FOR" | "WHILE" | "CASE" => {
                if previous_word(&tokens, index) != Some("END") {
                    stack.push(token.value.clone());
                }
            }
            "END" => {
                let next = next_word(&tokens, index);
                let top = stack.last().map(String::as_str);
                let target = match next {
                    Some(n @ ("IF" | "FOR" | "WHILE")) => n,
                    _ if top == Some("CASE") => "CASE",
                    _ => "BLOCK",
                };
                if top == Some(target) {
                    stack.pop();
                }
            }
            _ => {}
        }
    }
    saw_begin && stack.is_empty() && tokens.last().is_some_and(|t| t.semi)
}

/// `oraclePlSqlBlockEnd`: offset just past the block's closing semicolon.
fn oracle_block_end(s: &[u16]) -> Option<usize> {
    let tokens = oracle_tokens(s);
    let words = pl_words(&tokens);
    if !starts_with_oracle_block_words(&words) {
        return None;
    }
    let object_kind: Option<&str> = if word_is(&words, 0, "CREATE") {
        let index = skip_oracle_create_modifiers(&words, 1);
        if (word_is(&words, index, "PACKAGE") || word_is(&words, index, "TYPE")) && word_is(&words, index + 1, "BODY") {
            Some("body")
        } else if word_is(&words, index, "PACKAGE") {
            Some("spec")
        } else {
            None
        }
    } else {
        None
    };
    let mut stack: Vec<&str> = match object_kind {
        Some("body") => vec!["OBJECT_BODY"],
        Some("spec") => vec!["OBJECT_SPEC"],
        _ => vec![],
    };
    let mut saw_begin = false;
    for (index, token) in tokens.iter().enumerate() {
        if token.semi {
            let complete = if object_kind.is_some() { stack.is_empty() } else { saw_begin && stack.is_empty() };
            if complete {
                return Some(token.to);
            }
            continue;
        }
        match token.value.as_str() {
            "DECLARE" => {
                if stack.last() != Some(&"DECLARATION") {
                    stack.push("DECLARATION");
                }
            }
            "BEGIN" => {
                if index > 0 && !tokens[index - 1].semi && tokens[index - 1].value == "TRANSACTION" {
                    continue;
                }
                if previous_word(&tokens, index) == Some("END") {
                    continue;
                }
                saw_begin = true;
                if stack.last() == Some(&"DECLARATION") {
                    let last = stack.len() - 1;
                    stack[last] = "BLOCK";
                } else {
                    stack.push("BLOCK");
                }
            }
            "IF" => {
                let previous = previous_word(&tokens, index);
                if previous != Some("END") && previous != Some("ELSIF") {
                    stack.push("IF");
                }
            }
            "LOOP" => {
                if previous_word(&tokens, index) != Some("END") {
                    stack.push("LOOP");
                }
            }
            "CASE" => {
                if previous_word(&tokens, index) != Some("END") {
                    stack.push("CASE");
                }
            }
            "END" => {
                let top = stack.last().copied();
                if top == Some("CASE") {
                    stack.pop();
                    continue;
                }
                let next = next_word(&tokens, index);
                let target = match next {
                    Some(n @ ("IF" | "LOOP" | "CASE")) => n,
                    _ => match top {
                        Some(t @ ("OBJECT_BODY" | "OBJECT_SPEC")) => t,
                        _ => "BLOCK",
                    },
                };
                if top == Some(target) {
                    stack.pop();
                }
            }
            _ => {}
        }
    }
    None
}

// ---------------------------------------------------------------------------------------------
// splitSqlStatementRanges
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum OracleEnd {
    Undefined,
    Null,
    At(usize),
}

struct Splitter<'a> {
    s: &'a [u16],
    db: Db<'a>,
    out: Vec<Raw>,
    start: i64,
    end: i64,
    hit_start: usize,
    pending_hint: i64,
    pending_dir: i64,
    pending_dir_line_end: i64,
    pg_routine: bool,
    oracle_end: OracleEnd,
}

impl Splitter<'_> {
    fn mark_content(&mut self, pos: usize) {
        if self.start == -1 {
            let directive = self.pending_dir != -1
                && (starts_with(self.s, self.pending_dir as usize, "/*proxy*/")
                    || (pos as i64) < self.pending_dir_line_end);
            self.start = if directive {
                self.pending_dir
            } else if self.pending_hint == -1 {
                pos as i64
            } else {
                self.pending_hint
            };
            self.pending_hint = -1;
            self.pending_dir = -1;
            self.pending_dir_line_end = -1;
        }
        self.end = pos as i64 + 1;
    }

    fn reset_flags(&mut self) {
        self.pending_hint = -1;
        self.pending_dir = -1;
        self.pending_dir_line_end = -1;
        self.pg_routine = false;
        self.oracle_end = OracleEnd::Undefined;
    }

    /// `flush(to = statementEnd)`.
    fn flush(&mut self, to: Option<usize>) {
        if self.start == -1 {
            self.end = -1;
            self.reset_flags();
            return;
        }
        let to = to.unwrap_or(self.end.max(0) as usize);
        let start = self.start as usize;
        let trimmed = trim_range_end(self.s, start, to);
        if trimmed > start {
            self.out.push(Raw { hit_from: self.hit_start, from: start, to: trimmed });
        }
        self.start = -1;
        self.end = -1;
        self.reset_flags();
    }
}

fn next_line_break(s: &[u16], from: usize) -> usize {
    let cr = index_of_unit(s, 0x0D, from);
    let lf = index_of_unit(s, 0x0A, from);
    match (cr, lf) {
        (None, None) => s.len(),
        (None, Some(x)) | (Some(x), None) => x,
        (Some(a), Some(b)) => a.min(b),
    }
}

/// `splitSqlStatementRanges(sql, databaseType)`.
pub fn split_sql_statement_ranges(s: &[u16], db: Db) -> Vec<Raw> {
    if is_http_json_rest(db) {
        if let Some(requests) = split_es_request_ranges(s) {
            return requests;
        }
    }
    let len = s.len();
    let supports_delimiter = db == Some("mysql");
    let backslash = backslash_escapes(db);
    let mut sp = Splitter {
        s,
        db,
        out: Vec::new(),
        start: -1,
        end: -1,
        hit_start: 0,
        pending_hint: -1,
        pending_dir: -1,
        pending_dir_line_end: -1,
        pg_routine: false,
        oracle_end: OracleEnd::Undefined,
    };
    let mut custom_delimiter: Option<Vec<u16>> = None;
    let mut state = Quote::None;
    let mut dollar_tag: Vec<u16> = Vec::new();
    let mut i = 0usize;
    let _ = sp.db;

    while i < len {
        let ch = s[i];
        let next = c(s, i + 1);

        match state {
            Quote::Dollar => {
                if ch == u('$') {
                    if let Some(n) = closing_tag_at(s, i, &dollar_tag) {
                        for k in 0..n {
                            sp.mark_content(i + k);
                        }
                        i += n;
                        state = Quote::None;
                        dollar_tag.clear();
                        continue;
                    }
                }
                sp.mark_content(i);
                i += 1;
                continue;
            }
            Quote::Single => {
                sp.mark_content(i);
                if ch == u('\\') && next != 0 && backslash {
                    i += 2;
                    continue;
                }
                if ch == u('\'') {
                    if next == u('\'') {
                        i += 2;
                        continue;
                    }
                    state = Quote::None;
                }
                i += 1;
                continue;
            }
            Quote::Double => {
                sp.mark_content(i);
                if ch == u('"') {
                    if next == u('"') {
                        i += 2;
                        continue;
                    }
                    state = Quote::None;
                }
                i += 1;
                continue;
            }
            Quote::Backtick => {
                sp.mark_content(i);
                if ch == u('`') {
                    if next == u('`') {
                        i += 2;
                        continue;
                    }
                    state = Quote::None;
                }
                i += 1;
                continue;
            }
            Quote::Bracket => {
                sp.mark_content(i);
                if ch == u(']') {
                    state = Quote::None;
                }
                i += 1;
                continue;
            }
            _ => {}
        }

        // state === "none"
        if supports_delimiter && is_at_line_start(s, i) && starts_delimiter_command(s, i) {
            let line_end = find_line_end(s, i);
            if let Some(delimiter) = parse_delimiter_command(slice(s, i, line_end)) {
                sp.flush(None);
                custom_delimiter = if delimiter == [u(';')] { None } else { Some(delimiter) };
                i = next_line_start(s, line_end);
                sp.hit_start = i;
                continue;
            }
        }
        if is_oracle_like(db) && is_at_line_start(s, i) && is_slash_line(s, i) {
            let line_end = find_line_end(s, i);
            sp.flush(Some(i));
            i = next_line_start(s, line_end);
            sp.hit_start = i;
            continue;
        }

        if ch == u('-') && next == u('-') {
            sp.pending_dir = -1;
            sp.pending_dir_line_end = -1;
            i = index_of_unit(s, 0x0A, i).map_or(len, |n| n + 1);
            continue;
        }
        if starts_hash_line_comment(s, i, db) {
            sp.pending_dir = -1;
            sp.pending_dir_line_end = -1;
            i = index_of_unit(s, 0x0A, i).map_or(len, |n| n + 1);
            continue;
        }
        if ch == u('/') && next == u('*') {
            let hint_marker = c(s, i + 2);
            if sp.start == -1
                && sp.pending_hint == -1
                && (hint_marker == u('+') || hint_marker == u('@') || hint_marker == u('&'))
            {
                sp.pending_hint = i as i64;
            }
            let close = index_of_str(s, "*/", i + 2);
            if sp.start == -1 {
                if db == Some("mysql") {
                    if sp.pending_dir == -1 || i as i64 > sp.pending_dir_line_end {
                        sp.pending_dir = i as i64;
                        sp.pending_dir_line_end = next_line_break(s, i) as i64;
                    }
                } else {
                    sp.pending_dir = -1;
                    sp.pending_dir_line_end = -1;
                }
            }
            i = close.map_or(len, |n| n + 2);
            continue;
        }

        if db == Some("sqlserver") && is_at_line_start(s, i) && is_sqlserver_go_line(s, i) {
            let line_end = find_line_end(s, i);
            sp.flush(Some(i));
            i = next_line_start(s, line_end);
            sp.hit_start = i;
            continue;
        }

        if ch == u('\'') {
            sp.mark_content(i);
            state = Quote::Single;
            i += 1;
            continue;
        }
        if ch == u('"') {
            sp.mark_content(i);
            state = Quote::Double;
            i += 1;
            continue;
        }
        if ch == u('`') {
            sp.mark_content(i);
            state = Quote::Backtick;
            i += 1;
            continue;
        }
        if ch == u('[') && bracket_quotes(db) {
            sp.mark_content(i);
            state = Quote::Bracket;
            i += 1;
            continue;
        }
        if custom_delimiter.is_none() && ch == u('$') {
            if let Some((n, tag)) = dollar_tag_at(s, i) {
                sp.mark_content(i);
                if db == Some("gaussdb")
                    && sp.start != -1
                    && starts_with_postgres_dollar_routine_prefix(slice(s, sp.start as usize, i))
                {
                    sp.pg_routine = true;
                }
                dollar_tag = tag;
                i += n;
                state = Quote::Dollar;
                continue;
            }
        }

        if let Some(delimiter) = &custom_delimiter {
            if s.get(i..i + delimiter.len()) == Some(delimiter.as_slice()) {
                let n = delimiter.len();
                sp.flush(Some(i));
                i += n;
                sp.hit_start = i;
                continue;
            }
        } else if ch == u(';') {
            let routine_tokens = if is_mysql_routine_db(db) && sp.start != -1 {
                Some(mysql_routine_tokens(s, sp.start as usize, i))
            } else {
                None
            };
            let is_mysql_routine = routine_tokens.as_ref().is_some_and(|tokens| {
                mysql_routine_ddl_start_from_words(&mysql_routine_ddl_start_words(tokens))
                    && mysql_tokens_contain_begin(tokens)
            });
            if is_mysql_routine {
                let tokens_to_semicolon = mysql_routine_tokens(s, sp.start as usize, i + 1);
                if !mysql_routine_block_complete(&tokens_to_semicolon) {
                    sp.mark_content(i);
                    i += 1;
                    continue;
                }
                sp.flush(None);
            } else {
                if sp.oracle_end == OracleEnd::Undefined && is_oracle_like(db) && !sp.pg_routine && sp.start != -1 {
                    let start = sp.start as usize;
                    sp.oracle_end = if starts_with_oracle_block(slice(s, start, i)) {
                        OracleEnd::At(start + oracle_block_end(&s[start..]).unwrap_or(len - start))
                    } else {
                        OracleEnd::Null
                    };
                }
                let oracle_plsql_end = match sp.oracle_end {
                    OracleEnd::At(n) => Some(n),
                    _ => None,
                };
                let is_oracle_plsql = oracle_plsql_end.is_some();
                let is_hana = db == Some("saphana")
                    && sp.start != -1
                    && starts_with_hana_script_block(slice(s, sp.start as usize, i));
                if is_oracle_plsql || is_hana {
                    sp.mark_content(i);
                    if let Some(end) = oracle_plsql_end {
                        if i + 1 < end {
                            i += 1;
                            continue;
                        }
                    }
                    if is_hana && !hana_script_block_complete(slice(s, sp.start as usize, i + 1)) {
                        i += 1;
                        continue;
                    }
                    sp.flush(Some(i + 1));
                } else {
                    sp.flush(None);
                }
            }
            sp.hit_start = i + 1;
            i += 1;
            continue;
        }

        if !is_sql_ws(ch) {
            sp.mark_content(i);
        }
        i += 1;
    }
    sp.flush(None);
    sp.out
}

// ---------------------------------------------------------------------------------------------
// Trailing delimiter helpers (statementDelimiter.ts)
// ---------------------------------------------------------------------------------------------

fn trailing_delimiter_position(s: &[u16], range_to: usize) -> Option<usize> {
    let mut pos = range_to;
    let mut line_breaks = 0;
    while pos < s.len() {
        let ch = s[pos];
        if !is_js_ws(ch) {
            break;
        }
        if ch == 0x0A {
            line_breaks += 1;
            if line_breaks > 1 {
                return None;
            }
        }
        pos += 1;
    }
    if c(s, pos) == u(';') && pos < s.len() {
        Some(pos)
    } else {
        None
    }
}

fn trailing_gap_is_whitespace_or_comment(gap: &[u16]) -> bool {
    let mut i = 0;
    while i < gap.len() {
        let ch = gap[i];
        let next = c(gap, i + 1);
        if ch == 0x20 || ch == 0x09 || ch == 0x0D {
            i += 1;
            continue;
        }
        if ch == 0x0A {
            return false;
        }
        if (ch == u('-') && next == u('-')) || (ch == u('/') && next == u('/')) {
            return true;
        }
        if ch == u('#') && next != u('{') {
            return true;
        }
        if ch == u('/') && next == u('*') {
            match index_of_str(gap, "*/", i + 2) {
                None => return true,
                Some(close) => {
                    i = close + 2;
                    continue;
                }
            }
        }
        return false;
    }
    true
}

/// `cursorBelongsToTrailingStatementDelimiter`.
pub fn cursor_belongs_to_trailing_delimiter(s: &[u16], range_to: usize, cursor: usize) -> bool {
    if cursor < range_to {
        return false;
    }
    let Some(delimiter) = trailing_delimiter_position(s, range_to) else { return false };
    if cursor <= delimiter + 1 {
        return true;
    }
    trailing_gap_is_whitespace_or_comment(slice(s, delimiter + 1, cursor))
}

// ---------------------------------------------------------------------------------------------
// Soft statement starts
// ---------------------------------------------------------------------------------------------

const COMMON_SOFT_KEYWORDS: &[&str] = &[
    "SELECT", "WITH", "CREATE", "ALTER", "DROP", "INSERT", "UPDATE", "DELETE", "MERGE", "REPLACE", "TRUNCATE", "GRANT",
    "REVOKE", "COMMENT", "EXPLAIN", "SHOW", "DESCRIBE", "DESC", "USE", "SET", "CALL", "EXEC", "EXECUTE", "BEGIN",
    "COMMIT", "ROLLBACK", "DECLARE", "ANALYZE", "VACUUM", "PRAGMA", "REFRESH", "COPY",
];

fn db_soft_keywords(db: Db) -> &'static [&'static str] {
    match db {
        Some("mysql") => &["HANDLER", "LOAD", "OPTIMIZE", "REPAIR"],
        Some("postgres") => &["DO", "LISTEN", "NOTIFY", "UNLISTEN"],
        Some("sqlite") => &["ATTACH", "DETACH", "REINDEX"],
        Some("duckdb") => &["ATTACH", "DETACH", "EXPORT", "IMPORT", "INSTALL", "LOAD"],
        Some("clickhouse") => &["ATTACH", "CHECK", "DETACH", "EXCHANGE", "KILL", "OPTIMIZE", "SYSTEM"],
        Some("sqlserver") => &["BACKUP", "DBCC", "DENY", "KILL", "RESTORE"],
        Some("saphana") => &["DO"],
        Some("oracle" | "dameng" | "oceanbase-oracle") => &["FLASHBACK", "LOCK", "PURGE"],
        Some("gaussdb") => &["DO", "LOCK"],
        _ => &[],
    }
}

fn is_soft_keyword(db: Db, keyword: &str) -> bool {
    COMMON_SOFT_KEYWORDS.contains(&keyword) || db_soft_keywords(db).contains(&keyword)
}

fn next_non_ws_char(s: &[u16], pos: usize) -> Option<u16> {
    let mut i = pos;
    while i < s.len() && is_sql_ws(s[i]) {
        i += 1;
    }
    (i < s.len()).then(|| s[i])
}

/// `nextSqlWordToken`: (WORD, end).
fn next_sql_word_token(s: &[u16], pos: usize, db: Db) -> Option<(String, usize)> {
    let mut i = pos;
    while i < s.len() {
        if is_sql_ws(s[i]) {
            i += 1;
            continue;
        }
        if s[i] == u('-') && c(s, i + 1) == u('-') {
            i += 2;
            while i < s.len() && s[i] != 0x0A && s[i] != 0x0D {
                i += 1;
            }
            continue;
        }
        if starts_hash_line_comment(s, i, db) {
            i += 1;
            while i < s.len() && s[i] != 0x0A && s[i] != 0x0D {
                i += 1;
            }
            continue;
        }
        if s[i] == u('/') && c(s, i + 1) == u('*') {
            let end = index_of_str(s, "*/", i + 2)?;
            i = end + 2;
            continue;
        }
        break;
    }
    let end = word_end_at(s, i)?;
    Some((upper_word(s, i, end), end))
}

fn next_sql_word(s: &[u16], pos: usize, db: Db) -> Option<String> {
    next_sql_word_token(s, pos, db).map(|(w, _)| w)
}

fn starts_with_sql_words(s: &[u16], pos: usize, expected: &[&str], db: Db) -> bool {
    let mut i = pos;
    for word in expected {
        match next_sql_word_token(s, i, db) {
            Some((w, end)) if w == *word => i = end,
            _ => return false,
        }
    }
    true
}

fn soft_keyword_at(s: &[u16], pos: usize, db: Db) -> Option<String> {
    let end = word_end_at(s, pos)?;
    let keyword = upper_word(s, pos, end);
    if (keyword == "REPLACE" || keyword == "TRUNCATE") && next_non_ws_char(s, end) == Some(u('(')) {
        return None;
    }
    if keyword == "COMMENT" && next_sql_word(s, end, db).as_deref() != Some("ON") {
        return None;
    }
    is_soft_keyword(db, &keyword).then_some(keyword)
}

fn explain_options_paren_at(s: &[u16], pos: usize) -> Option<usize> {
    let end = word_end_at(s, pos)?;
    if upper_word(s, pos, end) != "EXPLAIN" {
        return None;
    }
    let mut i = end;
    while i < s.len() && is_sql_ws(s[i]) {
        i += 1;
    }
    (c(s, i) == u('(')).then_some(i)
}

fn skip_balanced_parens(s: &[u16], pos: usize, db: Db) -> Option<usize> {
    let mut state = Quote::None;
    let mut depth: i64 = 0;
    let mut i = pos;
    while i < s.len() {
        let ch = s[i];
        let next = c(s, i + 1);
        match state {
            Quote::LineComment => {
                if ch == 0x0A {
                    state = Quote::None;
                }
                i += 1;
                continue;
            }
            Quote::BlockComment => {
                if ch == u('*') && next == u('/') {
                    state = Quote::None;
                    i += 2;
                    continue;
                }
                i += 1;
                continue;
            }
            Quote::Single => {
                if ch == u('\'') && next == u('\'') {
                    i += 2;
                    continue;
                }
                if ch == u('\'') {
                    state = Quote::None;
                }
                i += 1;
                continue;
            }
            Quote::Double => {
                if ch == u('"') && next == u('"') {
                    i += 2;
                    continue;
                }
                if ch == u('"') {
                    state = Quote::None;
                }
                i += 1;
                continue;
            }
            _ => {}
        }
        if ch == u('-') && next == u('-') {
            state = Quote::LineComment;
            i += 2;
            continue;
        }
        if starts_hash_line_comment(s, i, db) {
            state = Quote::LineComment;
            i += 1;
            continue;
        }
        if ch == u('/') && next == u('*') {
            state = Quote::BlockComment;
            i += 2;
            continue;
        }
        if ch == u('\'') {
            state = Quote::Single;
            i += 1;
            continue;
        }
        if ch == u('"') {
            state = Quote::Double;
            i += 1;
            continue;
        }
        if ch == u('(') {
            depth += 1;
        }
        if ch == u(')') {
            depth -= 1;
            if depth == 0 {
                return Some(i + 1);
            }
        }
        i += 1;
    }
    None
}

const EXPLAIN_STATEMENT_KEYWORDS: &[&str] =
    &["SELECT", "WITH", "INSERT", "UPDATE", "DELETE", "MERGE", "CREATE", "ALTER", "DROP"];

fn explain_like_target_keyword_at(s: &[u16], pos: usize, db: Db) -> Option<String> {
    let end = word_end_at(s, pos)?;
    let prefix = upper_word(s, pos, end);
    if !matches!(prefix.as_str(), "EXPLAIN" | "DESCRIBE" | "DESC") {
        return None;
    }
    let mut i = end;
    while i < s.len() && is_sql_ws(s[i]) {
        i += 1;
    }
    if prefix == "EXPLAIN" && c(s, i) == u('(') {
        i = skip_balanced_parens(s, i, db)?;
        while i < s.len() && is_sql_ws(s[i]) {
            i += 1;
        }
    }
    let tend = word_end_at(s, i)?;
    let target = upper_word(s, i, tend);
    EXPLAIN_STATEMENT_KEYWORDS.contains(&target.as_str()).then_some(target)
}

#[derive(Clone)]
struct LineStart {
    hit_from: usize,
    from: usize,
    keyword: String,
}

fn top_level_soft_line_starts(s: &[u16], statement: Raw, db: Db) -> Vec<LineStart> {
    let mut starts = Vec::new();
    let len = statement.to;
    let explain_options_start = explain_options_paren_at(s, statement.from);
    let unclosed_explain = match explain_options_start {
        Some(start) if skip_balanced_parens(s, start, db).is_none() => Some(start),
        _ => None,
    };
    let backslash = backslash_escapes(db);
    let mut state = Quote::None;
    let mut dollar_tag: Vec<u16> = Vec::new();
    let mut paren_depth: i64 = 0;
    let mut line_start = statement.from;
    let mut first_non_ws: i64 = -1;
    let mut i = statement.from;

    while i < len {
        let ch = s[i];
        let next = c(s, i + 1);

        if state == Quote::None
            && first_non_ws == -1
            && ch != 0x0A
            && ch != 0x0D
            && !is_sql_ws(ch)
            && !starts_line_comment(s, i, db)
            && !starts_block_comment(s, i)
        {
            first_non_ws = i as i64;
            if paren_depth == 0 {
                if let Some(keyword) = soft_keyword_at(s, i, db) {
                    starts.push(LineStart { hit_from: line_start, from: i, keyword });
                }
            }
        }

        if ch == 0x0A {
            if state == Quote::LineComment {
                state = Quote::None;
            }
            line_start = i + 1;
            first_non_ws = -1;
            i += 1;
            continue;
        }
        match state {
            Quote::LineComment => {
                i += 1;
                continue;
            }
            Quote::BlockComment => {
                if ch == u('*') && next == u('/') {
                    state = Quote::None;
                    i += 2;
                    continue;
                }
                i += 1;
                continue;
            }
            Quote::Dollar => {
                if let Some(n) = closing_tag_at(s, i, &dollar_tag) {
                    i += n;
                    state = Quote::None;
                    dollar_tag.clear();
                    continue;
                }
                i += 1;
                continue;
            }
            Quote::Single => {
                if ch == u('\\') && next != 0 && backslash {
                    i += 2;
                    continue;
                }
                if ch == u('\'') {
                    if next == u('\'') {
                        i += 2;
                        continue;
                    }
                    state = Quote::None;
                }
                i += 1;
                continue;
            }
            Quote::Double => {
                if ch == u('"') {
                    if next == u('"') {
                        i += 2;
                        continue;
                    }
                    state = Quote::None;
                }
                i += 1;
                continue;
            }
            Quote::Backtick => {
                if ch == u('`') {
                    if next == u('`') {
                        i += 2;
                        continue;
                    }
                    state = Quote::None;
                }
                i += 1;
                continue;
            }
            Quote::Bracket => {
                if ch == u(']') {
                    state = Quote::None;
                }
                i += 1;
                continue;
            }
            Quote::None => {}
        }

        if ch == u('-') && next == u('-') {
            state = Quote::LineComment;
            i += 2;
            continue;
        }
        if starts_hash_line_comment(s, i, db) {
            state = Quote::LineComment;
            i += 1;
            continue;
        }
        if ch == u('/') && next == u('*') {
            state = Quote::BlockComment;
            i += 2;
            continue;
        }
        if ch == u('\'') {
            state = Quote::Single;
            i += 1;
            continue;
        }
        if ch == u('"') {
            state = Quote::Double;
            i += 1;
            continue;
        }
        if ch == u('`') {
            state = Quote::Backtick;
            i += 1;
            continue;
        }
        if ch == u('[') && bracket_quotes(db) {
            state = Quote::Bracket;
            i += 1;
            continue;
        }
        if ch == u('$') {
            if let Some((n, tag)) = dollar_tag_at(s, i) {
                dollar_tag = tag;
                i += n;
                state = Quote::Dollar;
                continue;
            }
        }
        if ch == u('(') && Some(i) != unclosed_explain {
            paren_depth += 1;
        } else if ch == u(')') && paren_depth > 0 {
            paren_depth -= 1;
        }
        i += 1;
    }
    starts
}

/// `topLevelWordsBefore(sql, from, to, 3, db)`.
fn top_level_words_before(s: &[u16], from: usize, to: usize, limit: usize, db: Db) -> Vec<String> {
    let mut words: Vec<String> = Vec::new();
    let backslash = backslash_escapes(db);
    let mut state = Quote::None;
    let mut dollar_tag: Vec<u16> = Vec::new();
    let mut paren_depth: i64 = 0;
    let mut i = from;
    while i < to {
        let ch = c(s, i);
        let next = c(s, i + 1);
        match state {
            Quote::LineComment => {
                if ch == 0x0A {
                    state = Quote::None;
                }
                i += 1;
                continue;
            }
            Quote::BlockComment => {
                if ch == u('*') && next == u('/') {
                    state = Quote::None;
                    i += 2;
                    continue;
                }
                i += 1;
                continue;
            }
            Quote::Dollar => {
                if let Some(n) = closing_tag_at(s, i, &dollar_tag) {
                    i += n;
                    state = Quote::None;
                    dollar_tag.clear();
                    continue;
                }
                i += 1;
                continue;
            }
            Quote::Single => {
                if ch == u('\\') && next != 0 && backslash {
                    i += 2;
                    continue;
                }
                if ch == u('\'') {
                    if next == u('\'') {
                        i += 2;
                        continue;
                    }
                    state = Quote::None;
                }
                i += 1;
                continue;
            }
            Quote::Double => {
                if ch == u('"') {
                    if next == u('"') {
                        i += 2;
                        continue;
                    }
                    state = Quote::None;
                }
                i += 1;
                continue;
            }
            Quote::Backtick => {
                if ch == u('`') {
                    if next == u('`') {
                        i += 2;
                        continue;
                    }
                    state = Quote::None;
                }
                i += 1;
                continue;
            }
            Quote::Bracket => {
                if ch == u(']') {
                    state = Quote::None;
                }
                i += 1;
                continue;
            }
            Quote::None => {}
        }
        if ch == u('-') && next == u('-') {
            state = Quote::LineComment;
            i += 2;
            continue;
        }
        if starts_hash_line_comment(s, i, db) {
            state = Quote::LineComment;
            i += 1;
            continue;
        }
        if ch == u('/') && next == u('*') {
            state = Quote::BlockComment;
            i += 2;
            continue;
        }
        if ch == u('\'') {
            state = Quote::Single;
            i += 1;
            continue;
        }
        if ch == u('"') {
            state = Quote::Double;
            i += 1;
            continue;
        }
        if ch == u('`') {
            state = Quote::Backtick;
            i += 1;
            continue;
        }
        if ch == u('[') && bracket_quotes(db) {
            state = Quote::Bracket;
            i += 1;
            continue;
        }
        if ch == u('$') {
            if let Some((n, tag)) = dollar_tag_at(s, i) {
                dollar_tag = tag;
                i += n;
                state = Quote::Dollar;
                continue;
            }
        }
        if ch == u('(') {
            paren_depth += 1;
            i += 1;
            continue;
        }
        if ch == u(')') {
            if paren_depth > 0 {
                paren_depth -= 1;
            }
            i += 1;
            continue;
        }
        if paren_depth == 0 {
            if let Some(end) = word_end_at(s, i) {
                words.push(upper_word(s, i, end));
                if words.len() > limit {
                    words.remove(0);
                }
                i = end;
                continue;
            }
        }
        i += 1;
    }
    words
}

fn is_set_operation_continuation(s: &[u16], from: usize, to: usize, keyword: &str, db: Db) -> bool {
    if keyword != "SELECT" && keyword != "WITH" {
        return false;
    }
    let words = top_level_words_before(s, from, to, 3, db);
    let Some(last) = words.last() else { return false };
    let is_set_op = |w: &str| matches!(w, "UNION" | "INTERSECT" | "EXCEPT" | "MINUS");
    if is_set_op(last) {
        return true;
    }
    if matches!(last.as_str(), "ALL" | "DISTINCT") {
        return words.len() >= 2 && is_set_op(&words[words.len() - 2]);
    }
    false
}

fn starts_with_mysql_create_table(s: &[u16], from: usize) -> bool {
    let text = string_of(s, from, from + 256);
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)^CREATE\s+(?:TEMPORARY\s+)?TABLE\b").unwrap()).is_match(&text)
}

fn is_mysql_create_table_option_continuation(
    s: &[u16],
    statement_from: usize,
    line_start_from: usize,
    keyword: &str,
    db: Db,
) -> bool {
    if db.is_some() && !mysql_create_table_option_db(db) {
        return false;
    }
    if keyword != "COMMENT" || !starts_with_mysql_create_table(s, statement_from) {
        return false;
    }
    matches!(next_non_ws_char(s, line_start_from + keyword.len()), Some(x) if x == u('=') || x == u('\'') || x == u('"'))
}

fn is_starrocks_mv_refresh_continuation(
    s: &[u16],
    statement_from: usize,
    line_start_from: usize,
    keyword: &str,
    db: Db,
) -> bool {
    if db != Some("starrocks") || keyword != "REFRESH" {
        return false;
    }
    if !starts_with_sql_words(s, statement_from, &["CREATE", "MATERIALIZED", "VIEW"], db) {
        return false;
    }
    matches!(
        next_sql_word(s, line_start_from + keyword.len(), db).as_deref(),
        Some("ASYNC" | "MANUAL" | "SCHEDULE" | "DEFERRED" | "IMMEDIATE")
    )
}

fn is_clickhouse_alter_update_continuation(
    s: &[u16],
    statement_from: usize,
    line_start_from: usize,
    keyword: &str,
    db: Db,
) -> bool {
    if db != Some("clickhouse") || keyword != "UPDATE" {
        return false;
    }
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        let ident = r#"(?:[A-Za-z_][A-Za-z0-9_$]*|`(?:``|[^`])+`|"(?:""|[^"])+")"#;
        let cluster = format!(r#"(?:{ident}|'(?:''|[^'])+')"#);
        Regex::new(&format!(r"(?i)^ALTER\s+TABLE\s+(?:{ident}\s*\.\s*)?{ident}(?:\s+ON\s+CLUSTER\s+{cluster})?\s*$"))
            .unwrap()
    });
    re.is_match(&string_of(s, statement_from, line_start_from))
}

fn is_mysql_alter_truncate_partition_continuation(
    s: &[u16],
    statement_from: usize,
    line_start_from: usize,
    keyword: &str,
    db: Db,
) -> bool {
    if db != Some("mysql") || keyword != "TRUNCATE" {
        return false;
    }
    if !starts_with_sql_words(s, statement_from, &["ALTER", "TABLE"], db) {
        return false;
    }
    next_sql_word(s, line_start_from + keyword.len(), db).as_deref() == Some("PARTITION")
}

fn trim_range_end_before_next_boundary(s: &[u16], from: usize, boundary: usize, db: Db) -> usize {
    let backslash = backslash_escapes(db);
    let mut state = Quote::None;
    let mut dollar_tag: Vec<u16> = Vec::new();
    let mut last_content_end = from;
    let mut i = from;
    while i < boundary {
        let ch = c(s, i);
        let next = c(s, i + 1);
        match state {
            Quote::LineComment => {
                if ch == 0x0A {
                    state = Quote::None;
                }
                i += 1;
                continue;
            }
            Quote::BlockComment => {
                if ch == u('*') && next == u('/') {
                    state = Quote::None;
                    i += 2;
                    continue;
                }
                i += 1;
                continue;
            }
            Quote::Dollar => {
                last_content_end = i + 1;
                if let Some(n) = closing_tag_at(s, i, &dollar_tag) {
                    i += n;
                    last_content_end = i;
                    state = Quote::None;
                    dollar_tag.clear();
                    continue;
                }
                i += 1;
                continue;
            }
            Quote::Single => {
                last_content_end = i + 1;
                if ch == u('\\') && next != 0 && backslash {
                    i += 2;
                    last_content_end = i;
                    continue;
                }
                if ch == u('\'') {
                    if next == u('\'') {
                        i += 2;
                        last_content_end = i;
                        continue;
                    }
                    state = Quote::None;
                }
                i += 1;
                continue;
            }
            Quote::Double => {
                last_content_end = i + 1;
                if ch == u('"') {
                    if next == u('"') {
                        i += 2;
                        last_content_end = i;
                        continue;
                    }
                    state = Quote::None;
                }
                i += 1;
                continue;
            }
            Quote::Backtick => {
                last_content_end = i + 1;
                if ch == u('`') {
                    if next == u('`') {
                        i += 2;
                        last_content_end = i;
                        continue;
                    }
                    state = Quote::None;
                }
                i += 1;
                continue;
            }
            Quote::Bracket => {
                last_content_end = i + 1;
                if ch == u(']') {
                    state = Quote::None;
                }
                i += 1;
                continue;
            }
            Quote::None => {}
        }
        if ch == u('-') && next == u('-') {
            state = Quote::LineComment;
            i += 2;
            continue;
        }
        if starts_hash_line_comment(s, i, db) {
            state = Quote::LineComment;
            i += 1;
            continue;
        }
        if ch == u('/') && next == u('*') {
            state = Quote::BlockComment;
            i += 2;
            continue;
        }
        if ch == u('\'') {
            state = Quote::Single;
            last_content_end = i + 1;
            i += 1;
            continue;
        }
        if ch == u('"') {
            state = Quote::Double;
            last_content_end = i + 1;
            i += 1;
            continue;
        }
        if ch == u('`') {
            state = Quote::Backtick;
            last_content_end = i + 1;
            i += 1;
            continue;
        }
        if ch == u('[') && bracket_quotes(db) {
            state = Quote::Bracket;
            last_content_end = i + 1;
            i += 1;
            continue;
        }
        if ch == u('$') {
            if let Some((n, tag)) = dollar_tag_at(s, i) {
                state = Quote::Dollar;
                dollar_tag = tag;
                i += n;
                last_content_end = i;
                continue;
            }
        }
        if !is_sql_ws(ch) {
            last_content_end = i + 1;
        }
        i += 1;
    }
    trim_range_end(s, from, last_content_end)
}

/// `isOraclePlSqlStatement` (also read by the SQL semantic diagnostics).
pub(crate) fn is_oracle_plsql_statement(statement: &[u16], db: Db) -> bool {
    is_oracle_like(db) && starts_with_oracle_block(statement)
}

/// `splitStatementRangeAtSoftStarts`.
pub fn split_statement_at_soft_starts(s: &[u16], statement: Raw, db: Db) -> Vec<Raw> {
    let text = slice(s, statement.from, statement.to);
    if is_oracle_plsql_statement(text, db) {
        return vec![statement];
    }
    if db == Some("saphana") && starts_with_hana_script_block(text) {
        return vec![statement];
    }
    if is_mysql_routine_db(db) && starts_with_mysql_routine_block(text) {
        return vec![statement];
    }
    let line_starts = top_level_soft_line_starts(s, statement, db);
    if line_starts.len() <= 1 {
        return vec![statement];
    }

    let mut boundaries: Vec<LineStart> = Vec::new();
    let mut current_keyword = soft_keyword_at(s, statement.from, db);
    let mut current_explain_target = explain_like_target_keyword_at(s, statement.from, db);
    let mut current_body = current_explain_target.clone().or_else(|| current_keyword.clone());
    let mut consumed_with_main = false;
    let mut consumed_explain = false;
    boundaries.push(LineStart {
        hit_from: statement.hit_from,
        from: statement.from,
        keyword: current_keyword.clone().unwrap_or_default(),
    });

    for line_start in line_starts {
        if line_start.from <= statement.from {
            continue;
        }
        let kw = line_start.keyword.as_str();
        let body = current_body.as_deref();

        if body == Some("WITH")
            && !consumed_with_main
            && matches!(kw, "SELECT" | "INSERT" | "UPDATE" | "DELETE" | "MERGE")
        {
            consumed_with_main = true;
            consumed_explain = true;
            current_body = Some(line_start.keyword.clone());
            continue;
        }
        if is_set_operation_continuation(s, statement.from, line_start.from, kw, db) {
            continue;
        }
        if !consumed_explain
            && EXPLAIN_STATEMENT_KEYWORDS.contains(&kw)
            && (current_keyword.as_deref() == Some("EXPLAIN") || current_explain_target.is_some())
        {
            consumed_explain = true;
            current_body = Some(line_start.keyword.clone());
            continue;
        }
        let body = current_body.as_deref();
        if body == Some("CREATE") && matches!(kw, "SELECT" | "WITH" | "BEGIN" | "DECLARE") {
            continue;
        }
        if body == Some("CREATE") && is_starrocks_mv_refresh_continuation(s, statement.from, line_start.from, kw, db) {
            continue;
        }
        if body == Some("CREATE")
            && is_mysql_create_table_option_continuation(s, statement.from, line_start.from, kw, db)
        {
            continue;
        }
        if body == Some("INSERT") && matches!(kw, "SELECT" | "WITH") {
            current_body = Some(line_start.keyword.clone());
            if kw == "WITH" {
                consumed_with_main = false;
            }
            continue;
        }
        if body == Some("UPDATE") && kw == "SET" {
            continue;
        }
        let last_from = boundaries.last().map_or(statement.from, |b| b.from);
        if body == Some("ALTER") && is_clickhouse_alter_update_continuation(s, last_from, line_start.from, kw, db) {
            continue;
        }
        if body == Some("ALTER")
            && is_mysql_alter_truncate_partition_continuation(s, last_from, line_start.from, kw, db)
        {
            continue;
        }
        if body == Some("ALTER") && matches!(kw, "ADD" | "ALTER" | "COMMENT" | "DROP" | "MODIFY" | "RENAME" | "SET") {
            continue;
        }
        current_keyword = Some(line_start.keyword.clone());
        current_explain_target = explain_like_target_keyword_at(s, line_start.from, db);
        current_body = current_explain_target.clone().or_else(|| current_keyword.clone());
        consumed_with_main = false;
        consumed_explain = false;
        boundaries.push(line_start);
    }

    if boundaries.len() <= 1 {
        return vec![statement];
    }
    let mut ranges = Vec::new();
    for (index, boundary) in boundaries.iter().enumerate() {
        let to = match boundaries.get(index + 1) {
            Some(next) => trim_range_end_before_next_boundary(s, boundary.from, next.from, db),
            None => trim_range_end(s, boundary.from, statement.to),
        };
        if to > boundary.from {
            ranges.push(Raw { hit_from: boundary.hit_from, from: boundary.from, to });
        }
    }
    if ranges.is_empty() {
        vec![statement]
    } else {
        ranges
    }
}

// ---------------------------------------------------------------------------------------------
// Cursor lookup
// ---------------------------------------------------------------------------------------------

fn clamp_cursor(s: &[u16], cursor: usize) -> usize {
    cursor.min(s.len())
}

fn line_bounds(s: &[u16], pos: usize) -> (usize, usize) {
    let line_start = last_index_of_unit(s, 0x0A, pos as i64 - 1).map_or(0, |n| n + 1);
    let line_end = index_of_unit(s, 0x0A, pos).unwrap_or(s.len());
    (line_start, line_end)
}

fn is_cursor_on_blank_line(s: &[u16], pos: usize) -> bool {
    let (line_start, line_end) = line_bounds(s, pos);
    is_blank(s, line_start, line_end)
}

fn is_cursor_on_statement_line(s: &[u16], pos: usize, from: usize) -> bool {
    let (line_start, line_end) = line_bounds(s, pos);
    from >= line_start && from <= line_end
}

fn is_cursor_on_range_end_line(s: &[u16], pos: usize, to: usize) -> bool {
    let (line_start, line_end) = line_bounds(s, pos);
    to >= line_start && to <= line_end
}

fn range_for_cursor_in_soft_ranges(s: &[u16], ranges: &[Raw], pos: usize) -> Option<Span> {
    for (index, range) in ranges.iter().enumerate() {
        if pos >= range.from && pos <= range.to {
            return Some(Span { from: range.from, to: range.to });
        }
        if pos >= range.hit_from && pos < range.from && is_blank(s, pos, range.from) {
            return Some(Span { from: range.from, to: range.to });
        }
        let next = ranges.get(index + 1);
        if pos > range.to && next.map_or(true, |n| pos < n.hit_from) && is_cursor_on_range_end_line(s, pos, range.to) {
            return Some(Span { from: range.from, to: range.to });
        }
    }
    None
}

fn span(r: Raw) -> Span {
    Span { from: r.from, to: r.to }
}

/// `statementRangeAtCursor`.
pub fn statement_range_at_cursor(s: &[u16], cursor: usize, db: Db) -> Option<Span> {
    let pos = clamp_cursor(s, cursor);
    if is_cursor_on_blank_line(s, pos) {
        return None;
    }
    let statements = split_sql_statement_ranges(s, db);
    for (index, statement) in statements.iter().enumerate() {
        let soft = split_statement_at_soft_starts(s, *statement, db);
        if pos >= statement.from && pos <= statement.to {
            return range_for_cursor_in_soft_ranges(s, &soft, pos).or(Some(span(*statement)));
        }
        let next = statements.get(index + 1);
        if pos > statement.to
            && next.map_or(true, |n| pos < n.from)
            && cursor_belongs_to_trailing_delimiter(s, statement.to, pos)
        {
            return range_for_cursor_in_soft_ranges(s, &soft, pos)
                .or(Some(span(soft.last().copied().unwrap_or(*statement))));
        }
        if pos >= statement.hit_from
            && pos < statement.from
            && (is_blank(s, pos, statement.from)
                || (is_http_json_rest(db) && is_es_request_preamble(slice(s, statement.hit_from, statement.from))))
        {
            let previous = index.checked_sub(1).and_then(|p| statements.get(p));
            if let Some(previous) = previous {
                if cursor_belongs_to_trailing_delimiter(s, previous.to, pos) {
                    let previous_soft = split_statement_at_soft_starts(s, *previous, db);
                    return range_for_cursor_in_soft_ranges(s, &previous_soft, pos)
                        .or(Some(span(previous_soft.last().copied().unwrap_or(*previous))));
                }
            }
            return range_for_cursor_in_soft_ranges(s, &soft, pos).or(Some(span(*statement)));
        }
        if pos > statement.to && next.map_or(true, |n| pos < n.hit_from) {
            if let Some(soft_range) = range_for_cursor_in_soft_ranges(s, &soft, pos) {
                return Some(soft_range);
            }
            if is_cursor_on_range_end_line(s, pos, statement.to) {
                return Some(span(*statement));
            }
        }
    }
    None
}

// ---------------------------------------------------------------------------------------------
// Redis
// ---------------------------------------------------------------------------------------------

fn redis_command_ranges(s: &[u16]) -> Vec<Span> {
    let mut ranges = Vec::new();
    let mut line_start = 0;
    while line_start <= s.len() {
        let line_end = index_of_unit(s, 0x0A, line_start).unwrap_or(s.len());
        let raw = slice(s, line_start, line_end);
        let leading = raw.iter().take_while(|&&x| is_js_ws(x)).count();
        let trailing = raw.iter().rev().take_while(|&&x| is_js_ws(x)).count();
        let trimmed = js_trim(raw);
        if !trimmed.is_empty() && trimmed[0] != u('#') {
            ranges.push(Span { from: line_start + leading, to: line_start + raw.len() - trailing });
        }
        if line_end >= s.len() {
            break;
        }
        line_start = line_end + 1;
    }
    ranges
}

fn redis_command_range_at_cursor(s: &[u16], cursor: usize) -> Option<Span> {
    let pos = clamp_cursor(s, cursor);
    if is_cursor_on_blank_line(s, pos) {
        return None;
    }
    let (line_start, line_end) = line_bounds(s, pos);
    let raw = slice(s, line_start, line_end);
    let leading = raw.iter().take_while(|&&x| is_js_ws(x)).count();
    let trailing = raw.iter().rev().take_while(|&&x| is_js_ws(x)).count();
    let trimmed = js_trim(raw);
    if trimmed.is_empty() || trimmed[0] == u('#') {
        return None;
    }
    Some(Span { from: line_start + leading, to: line_start + raw.len() - trailing })
}

/// `redisExecutableCommandCount(sql) > 1`.
fn redis_has_multiple(s: &[u16]) -> bool {
    redis_command_ranges(s).iter().filter(|r| !is_blank(s, r.from, r.to)).count() > 1
}

// ---------------------------------------------------------------------------------------------
// MongoDB (simplified, see the module docs)
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct MongoSeg {
    from: usize,
    to: usize,
}

fn mongo_body_end(s: &[u16], start: usize, end: usize) -> usize {
    let mut body_end = start;
    let mut quote: Option<u16> = None;
    let mut i = start;
    while i < end {
        let ch = c(s, i);
        let next = c(s, i + 1);
        if let Some(q) = quote {
            if ch == u('\\') {
                i += 2;
                body_end = i.min(end);
                continue;
            }
            if ch == q {
                quote = None;
            }
            i += 1;
            body_end = i;
            continue;
        }
        if ch == u('"') || ch == u('\'') {
            quote = Some(ch);
            i += 1;
            body_end = i;
            continue;
        }
        if (ch == u('/') && next == u('/')) || (ch == u('-') && next == u('-')) {
            i = match index_of_unit(s, 0x0A, i + 2) {
                Some(n) if n < end => n,
                _ => end,
            };
            continue;
        }
        if ch == u('/') && next == u('*') {
            i = match index_of_str(s, "*/", i + 2) {
                Some(n) if n + 2 <= end => n + 2,
                _ => end,
            };
            continue;
        }
        if is_js_ws(ch) {
            i += 1;
            continue;
        }
        i += 1;
        body_end = i;
    }
    body_end
}

fn trim_mongo_outer(s: &[u16], from: usize, to: usize) -> Option<MongoSeg> {
    let mut start = from;
    while start < to {
        if is_js_ws(s[start]) {
            start += 1;
            continue;
        }
        if starts_with(s, start, "//") || starts_with(s, start, "--") {
            start = index_of_unit(s, 0x0A, start).map_or(to, |n| n + 1).min(to);
            continue;
        }
        if starts_with(s, start, "/*") {
            match index_of_str(s, "*/", start + 2) {
                Some(close) if close + 2 <= to => {
                    start = close + 2;
                    continue;
                }
                _ => break,
            }
        }
        break;
    }
    let mut end = mongo_body_end(s, start, to);
    while end > start && is_js_ws(s[end - 1]) {
        end -= 1;
    }
    (start < end).then_some(MongoSeg { from: start, to: end })
}

fn mongo_semicolon_segments(s: &[u16]) -> Vec<MongoSeg> {
    let mut segments = Vec::new();
    let mut start = 0;
    let mut depth: i64 = 0;
    let mut quote: Option<u16> = None;
    let mut escaped = false;
    let mut line_comment = false;
    let mut block_comment = false;
    let mut i = 0;
    while i < s.len() {
        let ch = s[i];
        let next = c(s, i + 1);
        if line_comment {
            if ch == 0x0A {
                line_comment = false;
            }
            i += 1;
            continue;
        }
        if block_comment {
            if ch == u('*') && next == u('/') {
                block_comment = false;
                i += 1;
            }
            i += 1;
            continue;
        }
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if ch == u('\\') {
                escaped = true;
            } else if ch == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        if (ch == u('/') && next == u('/')) || (ch == u('-') && next == u('-')) {
            line_comment = true;
            i += 2;
            continue;
        }
        if ch == u('/') && next == u('*') {
            block_comment = true;
            i += 2;
            continue;
        }
        if ch == u('"') || ch == u('\'') || ch == u('`') {
            quote = Some(ch);
            i += 1;
            continue;
        }
        if ch == u('{') || ch == u('[') || ch == u('(') {
            depth += 1;
        } else if (ch == u('}') || ch == u(']') || ch == u(')')) && depth > 0 {
            depth -= 1;
        } else if ch == u(';') && depth == 0 {
            if let Some(seg) = trim_mongo_outer(s, start, i) {
                segments.push(seg);
            }
            start = i + 1;
        }
        i += 1;
    }
    if let Some(seg) = trim_mongo_outer(s, start, s.len()) {
        segments.push(seg);
    }
    segments
}

/// Stand-in for `parseMongoCommand(text) !== null`: a `db.<collection>.<method>(...)` call (with
/// optional chained calls), or `use <db>` / `show dbs`, nothing after it.
fn mongo_command_parses(text: &[u16]) -> bool {
    let t = String::from_utf16_lossy(text);
    let t = t.trim();
    static SIMPLE: OnceLock<Regex> = OnceLock::new();
    if SIMPLE.get_or_init(|| Regex::new(r"(?i)^(?:use\s+\S+|show\s+(?:dbs|databases))$").unwrap()).is_match(t) {
        return true;
    }
    let units: Vec<u16> = t.encode_utf16().collect();
    if !(starts_with(&units, 0, "db.") || starts_with(&units, 0, "db[")) {
        return false;
    }
    let mut depth: i64 = 0;
    let mut quote: Option<u16> = None;
    let mut escaped = false;
    let mut saw_call = false;
    // The last significant character at depth 0 closed a call.
    let mut closed = false;
    for &ch in &units {
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if ch == u('\\') {
                escaped = true;
            } else if ch == q {
                quote = None;
            }
            continue;
        }
        if is_js_ws(ch) {
            continue;
        }
        if depth == 0 && closed && ch != u('.') {
            return false;
        }
        if ch == u('"') || ch == u('\'') || ch == u('`') {
            quote = Some(ch);
            if depth == 0 {
                closed = false;
            }
        } else if ch == u('(') || ch == u('{') || ch == u('[') {
            if depth == 0 {
                closed = false;
                saw_call |= ch == u('(');
            }
            depth += 1;
        } else if ch == u(')') || ch == u('}') || ch == u(']') {
            depth -= 1;
            if depth < 0 {
                return false;
            }
            closed = depth == 0 && ch == u(')');
        } else if depth == 0 {
            closed = false;
        }
    }
    saw_call && depth == 0 && quote.is_none() && closed
}

fn is_mongo_command_line_start(s: &[u16], index: usize) -> bool {
    let rest = string_of(s, index, s.len());
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)^(?:use\b|show\s+(?:dbs|databases)\b|db(?:\s*\.|\b))").unwrap()).is_match(&rest)
}

fn mongo_top_level_line_starts(s: &[u16], seg: MongoSeg) -> Vec<usize> {
    let text = slice(s, seg.from, seg.to);
    let mut starts = Vec::new();
    let mut depth: i64 = 0;
    let mut quote: Option<u16> = None;
    let mut escaped = false;
    let mut line_comment = false;
    let mut block_comment = false;
    let mut line_start = 0;
    let mut first_non_ws: i64 = -1;
    let mut i = 0;
    while i < text.len() {
        let ch = text[i];
        let next = c(text, i + 1);
        if ch == 0x0A {
            line_comment = false;
            line_start = i + 1;
            first_non_ws = -1;
            i += 1;
            continue;
        }
        if line_comment {
            i += 1;
            continue;
        }
        if block_comment {
            if ch == u('*') && next == u('/') {
                block_comment = false;
                i += 1;
            }
            i += 1;
            continue;
        }
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if ch == u('\\') {
                escaped = true;
            } else if ch == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        if (ch == u('/') && next == u('/')) || (ch == u('-') && next == u('-')) {
            line_comment = true;
            i += 2;
            continue;
        }
        if ch == u('/') && next == u('*') {
            block_comment = true;
            i += 2;
            continue;
        }
        if ch == u('"') || ch == u('\'') || ch == u('`') {
            if first_non_ws == -1 && !is_js_ws(ch) {
                first_non_ws = i as i64;
            }
            quote = Some(ch);
            i += 1;
            continue;
        }
        if ch == u('{') || ch == u('[') || ch == u('(') {
            depth += 1;
        } else if (ch == u('}') || ch == u(']') || ch == u(')')) && depth > 0 {
            depth -= 1;
        }
        if first_non_ws == -1 && !is_js_ws(ch) {
            first_non_ws = i as i64;
            if depth == 0 && ch != u('.') && is_mongo_command_line_start(text, i) {
                starts.push(i);
            }
        }
        i += 1;
    }
    if starts.is_empty() {
        vec![line_start]
    } else {
        starts
    }
}

fn split_mongo_segment_at_soft_starts(s: &[u16], seg: MongoSeg) -> Vec<MongoSeg> {
    let boundaries = mongo_top_level_line_starts(s, seg);
    if boundaries.len() <= 1 {
        return vec![seg];
    }
    let text_len = seg.to - seg.from;
    let mut out = Vec::new();
    let mut start = boundaries[0];
    let push = |a: usize, b: usize, out: &mut Vec<MongoSeg>| -> bool {
        match trim_mongo_outer(s, seg.from + a, seg.from + b) {
            Some(candidate) if mongo_command_parses(slice(s, candidate.from, candidate.to)) => {
                out.push(candidate);
                true
            }
            _ => false,
        }
    };
    for &boundary in &boundaries[1..] {
        if !push(start, boundary, &mut out) {
            return vec![seg];
        }
        start = boundary;
    }
    if !push(start, text_len, &mut out) {
        return vec![seg];
    }
    out
}

/// `splitMongoCommandRanges`.
fn mongo_command_ranges(s: &[u16]) -> Vec<Span> {
    let mut commands = Vec::new();
    for seg in mongo_semicolon_segments(s) {
        if mongo_command_parses(slice(s, seg.from, seg.to)) {
            commands.push(Span { from: seg.from, to: seg.to });
            continue;
        }
        let soft = split_mongo_segment_at_soft_starts(s, seg);
        if soft.len() > 1 {
            commands.extend(soft.into_iter().map(|m| Span { from: m.from, to: m.to }));
            continue;
        }
        commands.push(Span { from: seg.from, to: seg.to });
    }
    // `splitMongoCommandRanges` returns [] when a segment is not a command at all.
    if commands.iter().any(|r| !mongo_command_parses(slice(s, r.from, r.to))) {
        return Vec::new();
    }
    commands
}

fn mongo_command_range_at_cursor(s: &[u16], cursor: usize) -> Option<Span> {
    let pos = clamp_cursor(s, cursor);
    if is_cursor_on_blank_line(s, pos) {
        return None;
    }
    let commands = mongo_command_ranges(s);
    for (index, command) in commands.iter().enumerate() {
        if pos >= command.from && pos <= command.to {
            return Some(*command);
        }
        let next = commands.get(index + 1);
        if pos > command.to
            && next.map_or(true, |n| pos < n.from)
            && cursor_belongs_to_trailing_delimiter(s, command.to, pos)
        {
            return Some(*command);
        }
        if pos < command.from && is_blank(s, pos, command.from) && is_cursor_on_statement_line(s, pos, command.from) {
            return Some(*command);
        }
    }
    None
}

// ---------------------------------------------------------------------------------------------
// Execution candidates
// ---------------------------------------------------------------------------------------------

/// `hasMultipleExecutionTargets`.
pub fn has_multiple_execution_targets(s: &[u16], db: Db) -> bool {
    if db == Some("redis") {
        return redis_has_multiple(s);
    }
    split_sql_statement_ranges(s, db).len() > 1
}

/// `fullSqlRange`.
pub fn full_sql_range(s: &[u16]) -> Option<Span> {
    let trimmed = js_trim(s);
    if trimmed.is_empty() {
        return None;
    }
    let from = s.iter().take_while(|&&x| is_js_ws(x)).count();
    Some(Span { from, to: from + trimmed.len() })
}

fn current_executable_statement_range(s: &[u16], cursor: usize, db: Db) -> Option<Span> {
    match db {
        Some("redis") => redis_command_range_at_cursor(s, cursor),
        Some("mongodb") => mongo_command_range_at_cursor(s, cursor),
        _ => statement_range_at_cursor(s, cursor, db),
    }
}

/// `normalizeSql`: `sql.replace(/\s+/g, " ").replace(/;\s*$/, "").trim()`.
fn normalize_sql(text: &[u16]) -> String {
    let source = String::from_utf16_lossy(text);
    let mut collapsed = String::with_capacity(source.len());
    let mut in_ws = false;
    for ch in source.chars() {
        if ch.is_whitespace() || ch == '\u{feff}' {
            if !in_ws {
                collapsed.push(' ');
            }
            in_ws = true;
        } else {
            collapsed.push(ch);
            in_ws = false;
        }
    }
    let without_semicolon = match collapsed.trim_end().strip_suffix(';') {
        Some(rest) => rest.to_string(),
        None => collapsed,
    };
    without_semicolon.trim().to_string()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Cursor,
    All,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub kind: Kind,
    pub supported: Vec<Kind>,
    pub label: &'static str,
    pub from: usize,
    pub to: usize,
}

fn candidate(range: Span, kind: Kind, db: Db, supported: Option<Vec<Kind>>) -> Candidate {
    let redis = db == Some("redis");
    Candidate {
        kind,
        supported: supported.unwrap_or_else(|| vec![kind]),
        label: match (kind, redis) {
            (Kind::Cursor, true) => "currentCommand",
            (Kind::Cursor, false) => "currentStatement",
            (Kind::All, true) => "allCommands",
            (Kind::All, false) => "allStatements",
        },
        from: range.from,
        to: range.to,
    }
}

/// `buildExecutionCandidates`.
pub fn build_execution_candidates(s: &[u16], cursor: usize, db: Db) -> Vec<Candidate> {
    let full = full_sql_range(s);
    let cursor_statement = current_executable_statement_range(s, cursor, db);
    match (full, cursor_statement) {
        (None, None) => vec![],
        (None, Some(cs)) => vec![candidate(cs, Kind::Cursor, db, None)],
        (Some(f), None) => vec![candidate(f, Kind::All, db, None)],
        (Some(f), Some(cs)) => {
            if normalize_sql(slice(s, cs.from, cs.to)) == normalize_sql(slice(s, f.from, f.to)) {
                vec![candidate(f, Kind::All, db, Some(vec![Kind::Cursor, Kind::All]))]
            } else {
                vec![candidate(cs, Kind::Cursor, db, None), candidate(f, Kind::All, db, None)]
            }
        }
    }
}
