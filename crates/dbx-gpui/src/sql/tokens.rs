//! The SQL semantic tokenizer and statement window: a port of `lib/sql/semantic/tokens.ts`, the
//! scanner half of `lib/sql/insertValueHints.ts` (`expandToSqlStatementWindow`) and
//! `lib/sql/semantic/dialect.ts`.
//!
//! Offsets are byte offsets into the text (Vue uses UTF-16 offsets; the two agree on ASCII text).

use std::sync::OnceLock;

use regex::Regex;

/// `SqlSemanticSpan`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Span {
    pub start: usize,
    pub end: usize,
}

impl Span {
    pub const fn new(start: usize, end: usize) -> Self {
        Span { start, end }
    }
}

/// `SqlSemanticTokenKind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenKind {
    Word,
    QuotedIdentifier,
    String,
    Number,
    Comment,
    Parameter,
    Punctuation,
    Operator,
}

impl TokenKind {
    pub fn as_str(self) -> &'static str {
        match self {
            TokenKind::Word => "word",
            TokenKind::QuotedIdentifier => "quoted_identifier",
            TokenKind::String => "string",
            TokenKind::Number => "number",
            TokenKind::Comment => "comment",
            TokenKind::Parameter => "parameter",
            TokenKind::Punctuation => "punctuation",
            TokenKind::Operator => "operator",
        }
    }
}

/// `SqlSemanticToken`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token {
    pub kind: TokenKind,
    pub text: String,
    /// The lowercased text of a word; the text itself otherwise.
    pub normalized: String,
    pub span: Span,
    pub depth: usize,
    pub quote: Option<String>,
    pub closed: Option<bool>,
}

impl Token {
    fn new(
        kind: TokenKind,
        text: &str,
        start: usize,
        end: usize,
        depth: usize,
        quote: Option<&str>,
        closed: Option<bool>,
    ) -> Token {
        Token {
            kind,
            normalized: if kind == TokenKind::Word { text.to_lowercase() } else { text.to_string() },
            text: text.to_string(),
            span: Span::new(start, end),
            depth,
            quote: quote.map(str::to_string),
            closed,
        }
    }

    /// `tokenIsIdentifier`.
    pub fn is_identifier(&self) -> bool {
        matches!(self.kind, TokenKind::Word | TokenKind::QuotedIdentifier)
    }
}

/// `tokenIsIdentifier` over an optional token.
pub fn is_identifier(token: Option<&Token>) -> bool {
    token.is_some_and(Token::is_identifier)
}

/// The options of `tokenizeSqlSemantic`.
#[derive(Debug, Clone, Copy, Default)]
pub struct TokenizeOptions {
    pub mysql_dash_comment_requires_whitespace: bool,
    pub mysql_backslash_escape: bool,
    pub mysql_double_quote_is_string: bool,
}

/// JS `/\s/` for one character.
pub fn is_js_space(c: char) -> bool {
    (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}'
}

fn byte_is_js_space(text: &str, index: usize) -> bool {
    text.get(index..).and_then(|rest| rest.chars().next()).is_some_and(is_js_space)
}

/// The character starting at byte `index` (empty past the end or inside a character).
pub fn char_at(text: &str, index: usize) -> Option<char> {
    text.get(index..).and_then(|rest| rest.chars().next())
}

/// The byte at `index`, or 0.
pub fn byte_at(text: &str, index: usize) -> u8 {
    text.as_bytes().get(index).copied().unwrap_or(0)
}

fn unicode_class(pattern: &'static str, cell: &'static OnceLock<Regex>) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pattern).expect("valid regex"))
}

/// `WORD_START`: `[A-Za-z_@$#\p{ID_Start}]`.
fn is_word_start(c: char) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    if c.is_ascii() {
        return c.is_ascii_alphabetic() || matches!(c, '_' | '@' | '$' | '#');
    }
    unicode_class(r"^\p{ID_Start}$", &RE).is_match(c.encode_utf8(&mut [0; 4]))
}

/// `WORD_PART`: `[A-Za-z0-9_@$#\p{ID_Continue}]`.
fn is_word_part(c: char) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    if c.is_ascii() {
        return c.is_ascii_alphanumeric() || matches!(c, '_' | '@' | '$' | '#');
    }
    unicode_class(r"^\p{ID_Continue}$", &RE).is_match(c.encode_utf8(&mut [0; 4]))
}

fn read_quoted(input: &str, start: usize, open: &str, close: &str) -> (usize, bool) {
    let mut index = start + open.len();
    while index < input.len() {
        if input[index..].starts_with(close) {
            if input[index + close.len()..].starts_with(close) {
                index += close.len() * 2;
                continue;
            }
            return (index + close.len(), true);
        }
        index += char_at(input, index).map_or(1, char::len_utf8);
    }
    (input.len(), false)
}

fn read_quoted_string(input: &str, start: usize, quote: u8, allow_backslash_escape: bool) -> (usize, bool) {
    let bytes = input.as_bytes();
    let mut index = start + 1;
    while index < bytes.len() {
        if allow_backslash_escape && bytes[index] == b'\\' && index + 1 < bytes.len() {
            index += 1 + char_at(input, index + 1).map_or(1, char::len_utf8);
            continue;
        }
        if bytes[index] == quote {
            if bytes.get(index + 1) == Some(&quote) {
                index += 2;
                continue;
            }
            return (index + 1, true);
        }
        index += char_at(input, index).map_or(1, char::len_utf8);
    }
    (input.len(), false)
}

/// `matchDollarQuoteTag`: a `$$` / `$tag$` marker starting exactly at `index`.
pub fn match_dollar_quote_tag(input: &str, index: usize) -> Option<&str> {
    let bytes = input.as_bytes();
    if bytes.get(index) != Some(&b'$') {
        return None;
    }
    let mut end = index + 1;
    while end < bytes.len() && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_') {
        end += 1;
    }
    (bytes.get(end) == Some(&b'$')).then(|| &input[index..=end])
}

#[cfg(test)]
thread_local! {
    /// Bytes passed to [`tokenize`] on this thread (Review Focus 6: per-keystroke work stays in
    /// the statement window).
    pub(crate) static TOKENIZED_BYTES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// `tokenizeSqlSemantic`.
pub fn tokenize(input: &str, dialect_id: &str, options: TokenizeOptions) -> Vec<Token> {
    #[cfg(test)]
    TOKENIZED_BYTES.with(|bytes| bytes.set(bytes.get() + input.len()));
    let bytes = input.as_bytes();
    let mut tokens = Vec::new();
    let mut index = 0;
    let mut depth = 0usize;
    while index < input.len() {
        let start = index;
        let Some(ch) = char_at(input, index) else {
            index += 1;
            continue;
        };
        let next = byte_at(input, index + 1);
        if is_js_space(ch) {
            index += ch.len_utf8();
            continue;
        }
        if ch == '-'
            && next == b'-'
            && (!options.mysql_dash_comment_requires_whitespace
                || index + 2 >= input.len()
                || byte_is_js_space(input, index + 2))
        {
            index += 2;
            while index < bytes.len() && bytes[index] != b'\n' && bytes[index] != b'\r' {
                index += 1;
            }
            tokens.push(Token::new(TokenKind::Comment, &input[start..index], start, index, depth, None, None));
            continue;
        }
        if ch == '#' && (dialect_id == "mysql" || dialect_id == "doris") {
            index += 1;
            while index < bytes.len() && bytes[index] != b'\n' && bytes[index] != b'\r' {
                index += 1;
            }
            tokens.push(Token::new(TokenKind::Comment, &input[start..index], start, index, depth, None, None));
            continue;
        }
        if ch == '#' && dialect_id == "postgres" {
            index += 1;
            tokens.push(Token::new(TokenKind::Operator, "#", start, index, depth, None, None));
            continue;
        }
        if ch == '/' && next == b'*' {
            index += 2;
            while index < bytes.len() && !(bytes[index] == b'*' && bytes.get(index + 1) == Some(&b'/')) {
                index += 1;
            }
            index = input.len().min(index + if index < input.len() { 2 } else { 0 });
            tokens.push(Token::new(TokenKind::Comment, &input[start..index], start, index, depth, None, None));
            continue;
        }
        if ch == '\'' {
            let (end, closed) = read_quoted_string(input, start, b'\'', options.mysql_backslash_escape);
            index = end;
            tokens.push(Token::new(
                TokenKind::String,
                &input[start..index],
                start,
                index,
                depth,
                Some("'"),
                Some(closed),
            ));
            continue;
        }
        if ch == '$' {
            if let Some(marker) = match_dollar_quote_tag(input, start) {
                let marker = marker.to_string();
                let closing = input[start + marker.len()..].find(&marker).map(|offset| offset + start + marker.len());
                index = closing.map_or(input.len(), |closing| closing + marker.len());
                tokens.push(Token::new(
                    TokenKind::String,
                    &input[start..index],
                    start,
                    index,
                    depth,
                    Some(&marker),
                    Some(closing.is_some()),
                ));
                continue;
            }
        }
        if ch == '"' {
            let (end, closed) = read_quoted_string(input, start, b'"', options.mysql_backslash_escape);
            index = end;
            let kind =
                if options.mysql_double_quote_is_string { TokenKind::String } else { TokenKind::QuotedIdentifier };
            tokens.push(Token::new(kind, &input[start..index], start, index, depth, Some("\""), Some(closed)));
            continue;
        }
        if ch == '`' {
            let (end, closed) = read_quoted(input, start, "`", "`");
            index = end;
            tokens.push(Token::new(
                TokenKind::QuotedIdentifier,
                &input[start..index],
                start,
                index,
                depth,
                Some("`"),
                Some(closed),
            ));
            continue;
        }
        if ch == '[' {
            let (end, closed) = read_quoted(input, start, "[", "]");
            index = end;
            tokens.push(Token::new(
                TokenKind::QuotedIdentifier,
                &input[start..index],
                start,
                index,
                depth,
                Some("["),
                Some(closed),
            ));
            continue;
        }
        if ch == ':' || ch == '?' {
            index += 1;
            while let Some(part) = char_at(input, index) {
                if !is_word_part(part) {
                    break;
                }
                index += part.len_utf8();
            }
            tokens.push(Token::new(TokenKind::Parameter, &input[start..index], start, index, depth, None, None));
            continue;
        }
        if ch.is_ascii_digit() {
            index += 1;
            while index < bytes.len() && (bytes[index].is_ascii_digit() || bytes[index] == b'.') {
                index += 1;
            }
            tokens.push(Token::new(TokenKind::Number, &input[start..index], start, index, depth, None, None));
            continue;
        }
        if is_word_start(ch) {
            index += ch.len_utf8();
            while let Some(part) = char_at(input, index) {
                if !is_word_part(part) || (dialect_id == "postgres" && part == '#') {
                    break;
                }
                index += part.len_utf8();
            }
            tokens.push(Token::new(TokenKind::Word, &input[start..index], start, index, depth, None, None));
            continue;
        }
        if "(),.;*".contains(ch) {
            if ch == ')' {
                depth = depth.saturating_sub(1);
            }
            tokens.push(Token::new(
                TokenKind::Punctuation,
                &input[start..start + 1],
                start,
                start + 1,
                depth,
                None,
                None,
            ));
            if ch == '(' {
                depth += 1;
            }
            index += 1;
            continue;
        }
        index += ch.len_utf8();
        tokens.push(Token::new(TokenKind::Operator, &input[start..index], start, index, depth, None, None));
    }
    tokens
}

/// `isSuppressedSqlSemanticContext`.
pub fn is_suppressed_context(tokens: &[Token], cursor: usize) -> bool {
    tokens.iter().any(|item| {
        matches!(item.kind, TokenKind::Comment | TokenKind::String)
            && item.span.start < cursor
            && cursor <= item.span.end
    })
}

/// `findActiveSqlStatementSpan`.
pub fn find_active_statement_span(sql: &str, tokens: &[Token], cursor: usize) -> Span {
    let mut start = 0;
    let mut end = sql.len();
    for item in tokens {
        if item.kind != TokenKind::Punctuation || item.text != ";" || item.depth != 0 {
            continue;
        }
        if item.span.end <= cursor {
            start = item.span.end;
        }
        if item.span.start >= cursor {
            end = item.span.start;
            break;
        }
    }
    while start < end && byte_is_js_space(sql, start) {
        start += char_at(sql, start).map_or(1, char::len_utf8);
    }
    while end > start {
        let Some(last) = sql[..end].chars().next_back() else { break };
        if !is_js_space(last) {
            break;
        }
        end -= last.len_utf8();
    }
    Span::new(start, end)
}

/// `unquoteSqlSemanticIdentifier`.
pub fn unquote_identifier(token: &Token) -> String {
    unquote_identifier_text(token.kind, &token.text, token.quote.as_deref())
}

pub(crate) fn unquote_identifier_text(kind: TokenKind, text: &str, quote: Option<&str>) -> String {
    if kind != TokenKind::QuotedIdentifier {
        return text.to_string();
    }
    let inner = js_slice(text, 1, -1);
    if quote == Some("[") {
        return inner.replace("]]", "]");
    }
    let quote = quote.map(str::to_string).unwrap_or_else(|| text.chars().next().map(String::from).unwrap_or_default());
    inner.replace(&format!("{quote}{quote}"), &quote)
}

/// JS `text.slice(start, end)` over characters, with a negative `end` counting from the end.
pub(crate) fn js_slice(text: &str, start: usize, end: isize) -> &str {
    let len = text.chars().count() as isize;
    let end = if end < 0 { (len + end).max(0) } else { end.min(len) } as usize;
    if start >= end {
        return "";
    }
    let mut indices = text.char_indices().map(|(i, _)| i).chain(std::iter::once(text.len()));
    let from = indices.nth(start).unwrap_or(text.len());
    let to = text.char_indices().map(|(i, _)| i).chain(std::iter::once(text.len())).nth(end).unwrap_or(text.len());
    &text[from..to]
}

// ---------------------------------------------------------------------------------------------
// Statement window (`expandToSqlStatementWindow`, insertValueHints.ts:368-620)
// ---------------------------------------------------------------------------------------------

const STATEMENT_LOOKBACK: usize = 32 * 1024;
const STATEMENT_LOOKAHEAD: usize = 32 * 1024;
const MAX_STATEMENT_START_WIDENINGS: usize = 12;

#[derive(Debug, Clone, Default)]
struct LexState {
    depth: usize,
    in_line_comment: bool,
    in_block_comment: bool,
    quote: Option<u8>,
    dollar_tag: Option<String>,
}

impl LexState {
    fn is_clean(&self) -> bool {
        self.depth == 0
            && !self.in_line_comment
            && !self.in_block_comment
            && self.quote.is_none()
            && self.dollar_tag.is_none()
    }
}

fn step_lex_state(sql: &str, index: usize, state: &mut LexState, dialect_id: &str) -> usize {
    let ch = byte_at(sql, index);
    let next = byte_at(sql, index + 1);
    if state.in_line_comment {
        if ch == b'\n' || ch == b'\r' {
            state.in_line_comment = false;
        }
        return index + 1;
    }
    if state.in_block_comment {
        if ch == b'*' && next == b'/' {
            state.in_block_comment = false;
            return index + 2;
        }
        return index + 1;
    }
    if let Some(tag) = &state.dollar_tag {
        if sql[index..].starts_with(tag.as_str()) {
            let length = tag.len();
            state.dollar_tag = None;
            return index + length;
        }
        return index + 1;
    }
    if let Some(quote) = state.quote {
        if (quote == b'\'' || quote == b'"') && ch == b'\\' && next != 0 {
            return index + 2;
        }
        if ch == quote {
            if next == quote {
                return index + 2;
            }
            state.quote = None;
        }
        return index + 1;
    }
    match ch {
        b'-' if next == b'-' => {
            state.in_line_comment = true;
            index + 2
        }
        b'#' if dialect_id == "mysql" => {
            state.in_line_comment = true;
            index + 1
        }
        b'/' if next == b'*' => {
            state.in_block_comment = true;
            index + 2
        }
        b'\'' | b'"' | b'`' => {
            state.quote = Some(ch);
            index + 1
        }
        b'[' => {
            state.quote = Some(b']');
            index + 1
        }
        b'$' => match match_dollar_quote_tag(sql, index) {
            Some(marker) => {
                let length = marker.len();
                state.dollar_tag = Some(marker.to_string());
                index + length
            }
            None => index + 1,
        },
        b'(' => {
            state.depth += 1;
            index + 1
        }
        b')' => {
            state.depth = state.depth.saturating_sub(1);
            index + 1
        }
        _ => index + 1,
    }
}

struct BoundaryScan {
    start: usize,
    start_found: bool,
    end: usize,
    end_found: bool,
    final_state: LexState,
}

fn scan_statement_boundaries(
    sql: &str,
    from: usize,
    search_end_from: usize,
    hard_stop: usize,
    track_start: bool,
    dialect_id: &str,
    initial_state: Option<LexState>,
) -> BoundaryScan {
    let mut state = initial_state.unwrap_or_default();
    let mut scan = BoundaryScan {
        start: from,
        start_found: false,
        end: hard_stop,
        end_found: false,
        final_state: LexState::default(),
    };
    let mut index = from;
    while index < hard_stop {
        if byte_at(sql, index) == b';' && state.is_clean() {
            if index >= search_end_from {
                scan.end = index;
                scan.end_found = true;
                break;
            }
            if track_start {
                scan.start = index + 1;
                scan.start_found = true;
            }
        }
        index = step_lex_state(sql, index, &mut state, dialect_id);
    }
    scan.final_state = state;
    scan
}

/// Moves `index` back to a character boundary.
fn floor_boundary(text: &str, mut index: usize) -> usize {
    index = index.min(text.len());
    while !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}

fn resolve_statement_start(sql: &str, pos: usize, dialect_id: &str) -> usize {
    let mut lookback = STATEMENT_LOOKBACK;
    let mut previous_candidate: Option<usize> = None;
    for _ in 0..MAX_STATEMENT_START_WIDENINGS {
        let scan_from = floor_boundary(sql, pos.saturating_sub(lookback));
        let result = scan_statement_boundaries(sql, scan_from, pos, pos, true, dialect_id, None);
        if scan_from == 0 {
            return result.start;
        }
        if result.start_found && Some(result.start) == previous_candidate {
            return result.start;
        }
        previous_candidate = result.start_found.then_some(result.start);
        lookback *= 2;
    }
    scan_statement_boundaries(sql, 0, pos, pos, true, dialect_id, None).start
}

/// `TextRange`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextRange {
    pub from: usize,
    pub to: usize,
}

/// `expandToSqlStatementWindow(sql, from, to, dialectId)`: the top-level statement around
/// `from..to`, found by a bounded scan (the file never has to be tokenized whole).
pub fn expand_to_statement_window(sql: &str, from: usize, to: usize, dialect_id: &str) -> TextRange {
    let safe_from = floor_boundary(sql, from);
    let safe_to = floor_boundary(sql, to.max(safe_from));
    let start = resolve_statement_start(sql, safe_from, dialect_id);
    let mut lookahead = STATEMENT_LOOKAHEAD;
    let mut hard_stop = floor_boundary(sql, safe_to + lookahead);
    let mut result = scan_statement_boundaries(sql, start, safe_to, hard_stop, false, dialect_id, None);
    while !result.end_found && hard_stop < sql.len() {
        let resume_from = hard_stop;
        lookahead *= 2;
        hard_stop = floor_boundary(sql, safe_to + lookahead);
        result = scan_statement_boundaries(
            sql,
            resume_from,
            safe_to,
            hard_stop,
            false,
            dialect_id,
            Some(result.final_state),
        );
    }
    let (start, end) = trim_span(sql, floor_boundary(sql, start), floor_boundary(sql, result.end));
    TextRange { from: start, to: end }
}

/// `trimSpan`: `start..end` without leading and trailing whitespace.
fn trim_span(sql: &str, mut start: usize, mut end: usize) -> (usize, usize) {
    while start < end && byte_is_js_space(sql, start) {
        start += char_at(sql, start).map_or(1, char::len_utf8);
    }
    while end > start {
        let Some(last) = sql[..end].chars().next_back() else { break };
        if !is_js_space(last) {
            break;
        }
        end -= last.len_utf8();
    }
    (start, end)
}

/// `resolveSqlStatementWindow` without an `EditorState` (the scanner path).
pub fn resolve_statement_window(sql: &str, cursor: usize, dialect_id: &str) -> TextRange {
    let cursor = floor_boundary(sql, cursor);
    expand_to_statement_window(sql, cursor, cursor, dialect_id)
}

// ---------------------------------------------------------------------------------------------
// Dialects (`lib/sql/semantic/dialect.ts`)
// ---------------------------------------------------------------------------------------------

/// `SqlSemanticProjectionAliasVisibility`.
#[derive(Debug, Clone, Copy)]
pub struct ProjectionAliasVisibility {
    pub where_: bool,
    pub group_by: bool,
    pub having: bool,
    pub order_by: bool,
}

const DEFAULT_ALIAS_VISIBILITY: ProjectionAliasVisibility =
    ProjectionAliasVisibility { where_: false, group_by: false, having: false, order_by: true };
const MYSQL_ALIAS_VISIBILITY: ProjectionAliasVisibility =
    ProjectionAliasVisibility { where_: false, group_by: true, having: true, order_by: true };

/// `SqlSemanticDialectAdapter`.
#[derive(Debug, Clone, Copy)]
pub struct Dialect {
    pub id: &'static str,
    /// `identifierQuotes[*].open`, in order.
    pub identifier_quotes: &'static [&'static str],
    pub supports_as_for_table_alias: bool,
    pub projection_alias_visibility: ProjectionAliasVisibility,
}

/// `qualifierRole` contexts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QualifierContext {
    Table,
    Column,
    Routine,
}

impl Dialect {
    /// `normalizeIdentifier`.
    pub fn normalize_identifier(&self, identifier: &str, quoted: bool) -> String {
        match self.id {
            "postgres" if !quoted => identifier.to_lowercase(),
            "oracle" if !quoted => identifier.to_uppercase(),
            _ => identifier.to_string(),
        }
    }

    /// `qualifierRole`. Callers only test for "catalog", which no adapter returns.
    pub fn qualifier_role(&self, parts: &[String], context: QualifierContext) -> &'static str {
        let generic = matches!(self.id, "generic" | "postgres" | "sqlite" | "duckdb");
        if parts.is_empty() && generic {
            return "unknown";
        }
        match context {
            QualifierContext::Column => "table",
            QualifierContext::Routine if parts.len() >= 2 => "package",
            QualifierContext::Routine => "schema",
            QualifierContext::Table if parts.is_empty() && self.id != "sqlserver" => "unknown",
            QualifierContext::Table => "schema",
        }
    }
}

const fn dialect(
    id: &'static str,
    quotes: &'static [&'static str],
    as_alias: bool,
    visibility: ProjectionAliasVisibility,
) -> Dialect {
    Dialect {
        id,
        identifier_quotes: quotes,
        supports_as_for_table_alias: as_alias,
        projection_alias_visibility: visibility,
    }
}

pub const GENERIC: Dialect = dialect("generic", &["\""], true, DEFAULT_ALIAS_VISIBILITY);
pub const POSTGRES: Dialect = dialect("postgres", &["\""], true, DEFAULT_ALIAS_VISIBILITY);
pub const MYSQL: Dialect = dialect("mysql", &["`", "\""], true, MYSQL_ALIAS_VISIBILITY);
pub const DORIS: Dialect = dialect("doris", &["`", "\""], true, MYSQL_ALIAS_VISIBILITY);
pub const CLICKHOUSE: Dialect = dialect("clickhouse", &["`", "\""], true, MYSQL_ALIAS_VISIBILITY);
pub const SQLSERVER: Dialect = dialect("sqlserver", &["[", "\""], true, DEFAULT_ALIAS_VISIBILITY);
pub const SQLITE: Dialect = dialect("sqlite", &["\"", "`", "["], true, MYSQL_ALIAS_VISIBILITY);
pub const DUCKDB: Dialect = dialect("duckdb", &["\""], true, DEFAULT_ALIAS_VISIBILITY);
pub const ORACLE: Dialect = dialect("oracle", &["\""], false, DEFAULT_ALIAS_VISIBILITY);

/// `SQL_SEMANTIC_DIALECTS[id]`.
pub fn dialect_by_id(id: &str) -> Option<Dialect> {
    Some(match id {
        "generic" => GENERIC,
        "postgres" => POSTGRES,
        "mysql" => MYSQL,
        "doris" => DORIS,
        "clickhouse" => CLICKHOUSE,
        "sqlserver" => SQLSERVER,
        "sqlite" => SQLITE,
        "duckdb" => DUCKDB,
        "oracle" => ORACLE,
        _ => return None,
    })
}

/// `sqlSemanticDialectFor({ databaseType, dialect })`.
pub fn semantic_dialect_for(database_type: Option<&str>, dialect: Option<&str>) -> Dialect {
    if database_type == Some("clickhouse") {
        return CLICKHOUSE;
    }
    if matches!(database_type, Some("doris" | "starrocks")) {
        return DORIS;
    }
    if let Some(found) = dialect.and_then(dialect_by_id) {
        return found;
    }
    match database_type {
        Some("postgres" | "redshift" | "opengauss" | "gaussdb" | "highgo" | "uxdb") => POSTGRES,
        Some("mysql") => MYSQL,
        Some("sqlserver") => SQLSERVER,
        Some("sqlite" | "rqlite" | "turso" | "cloudflare-d1") => SQLITE,
        Some("duckdb") => DUCKDB,
        Some("oracle" | "oceanbase-oracle" | "dameng" | "kingbase" | "vastbase" | "goldendb" | "yashandb") => ORACLE,
        _ => GENERIC,
    }
}

/// `resolveSqlDialectId`: "mysql" when nothing is known.
pub fn resolve_dialect_id(database_type: Option<&str>, dialect: Option<&str>) -> &'static str {
    if database_type.is_some() || dialect.is_some() {
        semantic_dialect_for(database_type, dialect).id
    } else {
        "mysql"
    }
}

/// `BACKSLASH_ESCAPE_STRING_DIALECTS` (sqlStatementRanges.ts:285).
pub fn backslash_escape_dialect(database_type: Option<&str>) -> bool {
    matches!(database_type, Some("mysql" | "doris" | "starrocks" | "hive" | "argo" | "impala" | "spark" | "databend"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn statement_span_skips_other_statements() {
        let sql = "SELECT 1; SELECT 2; SELECT 3";
        let tokens = tokenize(sql, "mysql", TokenizeOptions::default());
        assert_eq!(find_active_statement_span(sql, &tokens, 12), Span::new(10, 18));
        assert_eq!(resolve_statement_window(sql, 12, "mysql"), TextRange { from: 10, to: 18 });
    }

    #[test]
    fn window_reads_one_statement_of_a_large_document() {
        let sql = "SELECT a FROM t;\n".repeat(5_000);
        let cursor = sql.len() / 2 + 3;
        let window = resolve_statement_window(&sql, cursor, "mysql");
        assert!(window.to - window.from < 20, "{window:?}");
    }

    #[test]
    fn tokens_track_depth_and_quotes() {
        let tokens = tokenize("SELECT (a) FROM `t t` WHERE x = 'it''s'", "mysql", TokenizeOptions::default());
        assert_eq!(tokens[1].depth, 0);
        assert_eq!(tokens[2].depth, 1);
        assert_eq!(tokens[3].depth, 0);
        assert_eq!(unquote_identifier(&tokens[5]), "t t");
        assert_eq!(tokens.last().map(|t| t.kind), Some(TokenKind::String));
    }
}
