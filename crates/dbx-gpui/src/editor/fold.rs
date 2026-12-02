//! SQL fold ranges, ported from the Vue editor's folding.
//!
//! QueryEditor.vue folds with `foldGutter` + `sqlBlockFoldService`
//! (`lib/editor/codemirrorSqlBlockFolding.ts`). CodeMirror's `foldable(state, line)` asks the
//! fold service first and falls back to `@codemirror/lang-sql`'s `foldNodeProp` (a multi-line
//! `Statement` folds from the end of its first line, a `BlockComment` between its `/*` and
//! `*/`). The service adds, keyed by opener line:
//! - an Elasticsearch-style REST request per request when the whole document is requests
//!   (the default service auto-detects them; no other folds then);
//! - `BEGIN`/`CASE` ... `END` blocks (`END IF`/`END WHILE`/`END LOOP` skipped, `END CASE`
//!   consumed, `BEGIN TRANSACTION` not an opener);
//! - parentheses that start with `SELECT`/`WITH`, then `UNION` branches per query scope.
//!
//! The service and lang-sql read lang-sql's Lezer tree; this port tokenizes the way lang-sql's
//! default (`StandardSQL`) tokenizer does and rebuilds the few nodes the rules read
//! (`Statement`, `Parens`/`Braces`/`Brackets`, `Keyword`, comments). Only keyword-ness of the
//! words the rules test matters; see [`KEYWORDS`].
//!
//! [`SqlHighlighter`] installs the ranges as the editor's fold candidates (the gpui-base
//! highlighter seam).

use std::{cell::RefCell, collections::BTreeMap, ops::Range, rc::Rc, time::Duration};

use gpui_kit::component::highlighter::SyntaxHighlighter;
use gpui_kit::component::input::{
    EditorState, FoldRange, HighlightStyleResolver, InputEdit, InputHighlighter, InputHighlighterFactory, Rope,
    SyntaxContext,
};
use gpui_kit::{Context, HighlightStyle, SharedString, Task, Window};

use super::behavior::split_statement_ranges;
use super::commands::Lines;

/// CodeMirror's folds as `(fromLine, toLine)`, 1-based, one per foldable line (the shape the
/// parity fixture records).
pub fn sql_block_fold_ranges(text: &str) -> Vec<(u32, u32)> {
    let lines = Lines::new(text);
    folds(text, &lines).into_iter().map(|f| (f.line as u32 + 1, lines.line_at(f.to) as u32 + 1)).collect()
}

/// The folds as gpui-base candidates. gpui-base keeps a fold's first and last line visible
/// and hides the lines between; CodeMirror hides `from..to` and shows what follows `to` on
/// the fold line. So a fold whose `to` ends its line hides that line too (`end_line` is the
/// next line), and one ending mid-line (`BEGIN … END;`) keeps it. Folds that would hide
/// nothing in gpui-base are dropped.
pub fn fold_candidates(text: &str) -> Vec<FoldRange> {
    let lines = Lines::new(text);
    folds(text, &lines)
        .into_iter()
        .filter_map(|f| {
            let to_line = lines.line_at(f.to);
            let rest = &text[f.to..lines.end(to_line)];
            let end_line = if rest.trim().is_empty() { to_line + 1 } else { to_line };
            (end_line >= f.line + 2).then(|| FoldRange::new(f.line, end_line))
        })
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Fold {
    /// 0-based line the fold starts on.
    line: usize,
    /// Byte offset the folded range ends at (CodeMirror `to`).
    to: usize,
}

fn folds(text: &str, lines: &Lines) -> Vec<Fold> {
    let tree = Tree::parse(text);
    let service = service_ranges(text, lines, &tree);
    (0..lines.count())
        .filter_map(|line| match service.get(&line) {
            Some(&to) => Some(Fold { line, to }),
            None => syntax_fold(lines, &tree, line).map(|to| Fold { line, to }),
        })
        .collect()
}

// ---------------------------------------------------------------- lang-sql tokens and nodes

/// lang-sql `SQLKeywords` entries the fold rules can observe: openers, `END`, its
/// continuations, the transaction word after `BEGIN`, and query keywords. A keyword missing
/// here only matters where the rules compare the next keyword token's text (and require
/// whitespace/comments in between), where an unknown word gives the same result.
/// (`TRY`, `CATCH`, `TRAN` and `DISTRIBUTED` are not keywords in lang-sql's default dialect.)
const KEYWORDS: &[&str] = &["begin", "case", "end", "if", "loop", "select", "transaction", "union", "while", "with"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Keyword,
    Open(u8),
    Close(u8),
    Semi,
    LineComment,
    BlockComment,
    /// String literal or quoted identifier.
    String,
    Other,
}

#[derive(Debug, Clone, Copy)]
struct Token {
    kind: Kind,
    from: usize,
    to: usize,
    /// A string or comment that runs to the end of the input without being closed.
    open: bool,
}

const OPERATOR_CHARS: &[u8] = b"*+-%<>!=&|~^/";

fn is_word_byte(c: u8) -> bool {
    c == b'_' || c.is_ascii_alphanumeric()
}

/// lang-sql's `tokensFor(defaults)`.
fn tokenize(text: &str) -> Vec<Token> {
    let s = text.as_bytes();
    let n = s.len();
    let at = |i: usize| s.get(i).copied();
    // Returns whether the closing quote was found.
    let read_literal = |i: &mut usize, quote: u8, backslash: bool| {
        let mut escaped = false;
        while *i < n {
            let c = s[*i];
            *i += 1;
            if c == quote && !escaped {
                return true;
            }
            escaped = backslash && !escaped && c == b'\\';
        }
        false
    };
    let read_word = |i: &mut usize| {
        while *i < n && is_word_byte(s[*i]) {
            *i += 1;
        }
    };
    let read_number = |i: &mut usize, mut saw_dot: bool| {
        while *i < n {
            match s[*i] {
                b'.' if saw_dot => break,
                b'.' => saw_dot = true,
                c if !c.is_ascii_digit() => break,
                _ => {}
            }
            *i += 1;
        }
        if matches!(at(*i), Some(b'e' | b'E')) {
            *i += 1;
            if matches!(at(*i), Some(b'+' | b'-')) {
                *i += 1;
            }
            while at(*i).is_some_and(|c| c.is_ascii_digit()) {
                *i += 1;
            }
        }
    };

    let mut tokens = Vec::new();
    let mut i = 0;
    while i < n {
        let start = i;
        let c = s[i];
        i += 1;
        let next = at(i);
        let mut open = false;
        let kind = match c {
            b' ' | b'\t' | b'\r' | b'\n' => {
                while matches!(at(i), Some(b' ' | b'\t' | b'\r' | b'\n')) {
                    i += 1;
                }
                continue;
            }
            b'\'' => {
                open = !read_literal(&mut i, b'\'', false);
                Kind::String
            }
            b'-' if next == Some(b'-') => {
                while at(i).is_some_and(|c| c != b'\n' && c != b'\r') {
                    i += 1;
                }
                open = i == n;
                Kind::LineComment
            }
            b'/' if next == Some(b'*') => {
                i += 1;
                let mut depth = 1;
                while i < n {
                    let cur = s[i];
                    i += 1;
                    if cur == b'*' && at(i) == Some(b'/') {
                        depth -= 1;
                        i += 1;
                        if depth == 0 {
                            break;
                        }
                    } else if cur == b'/' && at(i) == Some(b'*') {
                        depth += 1;
                        i += 1;
                    }
                }
                open = depth > 0;
                Kind::BlockComment
            }
            b'e' | b'E' if next == Some(b'\'') => {
                i += 1;
                open = !read_literal(&mut i, b'\'', true);
                Kind::String
            }
            // `identifierQuotes: '"'`.
            b'"' => {
                open = !read_literal(&mut i, b'"', false);
                Kind::String
            }
            b'(' | b'{' | b'[' => Kind::Open(c),
            b')' | b'}' | b']' => Kind::Close(c),
            b';' => Kind::Semi,
            b'b' | b'B' if matches!(next, Some(b'\'' | b'"')) => {
                let quote = next.unwrap_or_default();
                i += 1;
                while matches!(at(i), Some(b'0' | b'1')) {
                    i += 1;
                }
                if at(i) == Some(quote) {
                    i += 1;
                }
                Kind::Other
            }
            b'0' if matches!(next, Some(b'x' | b'X')) => {
                i += 1;
                while at(i).is_some_and(|c| c.is_ascii_hexdigit()) {
                    i += 1;
                }
                Kind::Other
            }
            b'x' | b'X' if next == Some(b'\'') => {
                i += 1;
                while at(i).is_some_and(|c| c.is_ascii_hexdigit()) {
                    i += 1;
                }
                if at(i) == Some(b'\'') {
                    i += 1;
                }
                Kind::Other
            }
            b'.' if next.is_some_and(|c| c.is_ascii_digit()) => {
                read_number(&mut i, true);
                Kind::Other
            }
            b'0'..=b'9' => {
                read_number(&mut i, false);
                Kind::Other
            }
            c if OPERATOR_CHARS.contains(&c) => {
                while at(i).is_some_and(|c| OPERATOR_CHARS.contains(&c)) {
                    i += 1;
                }
                Kind::Other
            }
            // `specialVar: "?"`.
            b'?' => {
                if next == Some(b'?') {
                    i += 1;
                }
                match at(i) {
                    Some(q @ (b'\'' | b'"' | b'`')) => {
                        i += 1;
                        read_literal(&mut i, q, false);
                    }
                    _ => read_word(&mut i),
                }
                Kind::Other
            }
            c if c.is_ascii_alphabetic() => {
                read_word(&mut i);
                let dotted = at(i) == Some(b'.') || (start > 0 && s[start - 1] == b'.');
                let word = &text[start..i];
                if !dotted && KEYWORDS.iter().any(|k| k.eq_ignore_ascii_case(word)) {
                    Kind::Keyword
                } else {
                    Kind::Other
                }
            }
            _ => {
                // Punctuation, or a character lang-sql has no token for (an error node).
                while i < n && !text.is_char_boundary(i) {
                    i += 1;
                }
                Kind::Other
            }
        };
        tokens.push(Token { kind, from: start, to: i, open });
    }
    tokens
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScopeKind {
    Statement,
    Parens,
}

/// A `Statement` or `Parens` node: the scopes `queryParent` resolves to.
#[derive(Debug, Clone)]
struct Scope {
    kind: ScopeKind,
    from: usize,
    to: usize,
    /// `from` of the closing `)` when it is the node's last child.
    close: Option<usize>,
    /// First child other than `(` and comments is the keyword `SELECT` or `WITH`.
    query_parens: bool,
    /// `SELECT`/`UNION` keywords whose `queryParent` is this node, as `(from, is_union)`.
    query_tokens: Vec<(usize, bool)>,
}

struct Tree {
    tokens: Vec<Token>,
    /// Statements and parens in pre-order (by `from`).
    scopes: Vec<Scope>,
    /// Statement spans, sorted and disjoint.
    statements: Vec<Range<usize>>,
    /// Block comment spans, sorted and disjoint.
    block_comments: Vec<Range<usize>>,
}

struct Group {
    opener: u8,
    /// Index into `scopes` for `(`.
    scope: Option<usize>,
    first_child_seen: bool,
}

impl Tree {
    /// lang-sql's grammar: `Statement { element* ";" }` (the last may lack `;`), with
    /// `Parens`/`Braces`/`Brackets` nesting. A `;` inside an open bracket is an error token,
    /// not a statement end; an unclosed bracket runs to the end of the document. Trailing
    /// comments are not part of a statement.
    fn parse(text: &str) -> Self {
        let tokens = tokenize(text);
        let mut scopes: Vec<Scope> = Vec::new();
        let mut block_comments = Vec::new();
        let mut stack: Vec<Group> = Vec::new();
        let mut statement: Option<usize> = None;
        let mut last_end = 0;

        let close_statement = |scopes: &mut Vec<Scope>, statement: &mut Option<usize>, to: usize| {
            if let Some(index) = statement.take() {
                scopes[index].to = to;
            }
        };

        for token in &tokens {
            match token.kind {
                Kind::BlockComment => {
                    block_comments.push(token.from..token.to);
                    continue;
                }
                Kind::LineComment => continue,
                _ => {}
            }
            let statement_index = *statement.get_or_insert_with(|| {
                scopes.push(Scope {
                    kind: ScopeKind::Statement,
                    from: token.from,
                    to: token.to,
                    close: None,
                    query_parens: false,
                    query_tokens: Vec::new(),
                });
                scopes.len() - 1
            });
            if let Some(group) = stack.last_mut() {
                if !group.first_child_seen {
                    group.first_child_seen = true;
                    if let (Some(scope), Kind::Keyword) = (group.scope, token.kind) {
                        let word = text[token.from..token.to].to_ascii_uppercase();
                        scopes[scope].query_parens = word == "SELECT" || word == "WITH";
                    }
                }
            }
            last_end = token.to;
            match token.kind {
                Kind::Open(opener) => {
                    let scope = (opener == b'(').then(|| {
                        scopes.push(Scope {
                            kind: ScopeKind::Parens,
                            from: token.from,
                            to: token.to,
                            close: None,
                            query_parens: false,
                            query_tokens: Vec::new(),
                        });
                        scopes.len() - 1
                    });
                    stack.push(Group { opener, scope, first_child_seen: false });
                }
                Kind::Close(closer) => {
                    let matches = stack
                        .last()
                        .is_some_and(|g| matches!((g.opener, closer), (b'(', b')') | (b'[', b']') | (b'{', b'}')));
                    if matches {
                        let group = stack.pop().expect("checked");
                        if let Some(scope) = group.scope {
                            scopes[scope].to = token.to;
                            scopes[scope].close = Some(token.from);
                        }
                    }
                }
                Kind::Semi if stack.is_empty() => close_statement(&mut scopes, &mut statement, token.to),
                Kind::Keyword => {
                    let word = text[token.from..token.to].to_ascii_uppercase();
                    if word == "SELECT" || word == "UNION" {
                        let parent = stack.iter().rev().find_map(|g| g.scope).unwrap_or(statement_index);
                        scopes[parent].query_tokens.push((token.from, word == "UNION"));
                    }
                }
                _ => {}
            }
        }
        if stack.is_empty() {
            close_statement(&mut scopes, &mut statement, last_end);
        } else {
            for group in &stack {
                if let Some(scope) = group.scope {
                    scopes[scope].to = text.len();
                }
            }
            close_statement(&mut scopes, &mut statement, text.len());
        }
        scopes.sort_by_key(|scope| scope.from);
        let statements = scopes.iter().filter(|s| s.kind == ScopeKind::Statement).map(|s| s.from..s.to).collect();
        Self { tokens, scopes, statements, block_comments }
    }
}

// ---------------------------------------------------------------- sqlBlockFoldService

/// `addMultilineFoldRange`: keyed by the opener's line, ending at `end`.
fn add_multiline(lines: &Lines, ranges: &mut BTreeMap<usize, usize>, opener: usize, end: usize, overwrite: bool) {
    let opener_line = lines.line_at(opener);
    let end_line = lines.line_at(end);
    if opener_line == end_line || end <= lines.end(opener_line) || (!overwrite && ranges.contains_key(&opener_line)) {
        return;
    }
    ranges.insert(opener_line, end);
}

/// `GAP_IS_WHITESPACE_OR_COMMENT`.
fn gap_is_whitespace_or_comment(gap: &str) -> bool {
    let mut rest = gap;
    loop {
        rest = rest.trim_start();
        if rest.is_empty() {
            return true;
        }
        if let Some(comment) = rest.strip_prefix("--") {
            rest = comment.find(['\n', '\r']).map_or("", |i| &comment[i..]);
        } else if let Some(comment) = rest.strip_prefix("/*") {
            match comment.find("*/") {
                Some(i) => rest = &comment[i + 2..],
                None => return false,
            }
        } else {
            return false;
        }
    }
}

/// `computeBlockFoldRanges(state, undefined)`: opener line -> fold end.
fn service_ranges(text: &str, lines: &Lines, tree: &Tree) -> BTreeMap<usize, usize> {
    let mut ranges = BTreeMap::new();
    if add_rest_request_ranges(text, lines, &mut ranges) {
        return ranges;
    }

    let keywords: Vec<&Token> = tree.tokens.iter().filter(|t| t.kind == Kind::Keyword).collect();
    let upper = |t: &Token| text[t.from..t.to].to_ascii_uppercase();
    let continuation = |index: usize| {
        let next = keywords.get(index + 1)?;
        gap_is_whitespace_or_comment(&text[keywords[index].to..next.from]).then(|| upper(next))
    };
    let mut stack: Vec<&Token> = Vec::new();
    let mut i = 0;
    while i < keywords.len() {
        let token = keywords[i];
        let word = upper(token);
        if word == "END" {
            let next = continuation(i);
            match next.as_deref() {
                Some("IF" | "WHILE" | "LOOP") => {
                    i += 2;
                    continue;
                }
                Some("CASE" | "TRY" | "CATCH") => i += 1,
                _ => {}
            }
            if let Some(opener) = stack.pop() {
                if lines.line_at(opener.to) != lines.line_at(token.from) {
                    add_multiline(lines, &mut ranges, opener.from, token.from, true);
                }
            }
        } else if word == "CASE" || (word == "BEGIN" && !is_transaction_begin(text, &keywords, i)) {
            stack.push(token);
        }
        i += 1;
    }

    add_query_structure_ranges(text, lines, tree, &mut ranges);
    ranges
}

/// `isSqlServerTransactionBegin`: `BEGIN [DISTRIBUTED] TRAN[SACTION]` has no `END`.
fn is_transaction_begin(text: &str, keywords: &[&Token], index: usize) -> bool {
    let Some(next) = keywords.get(index + 1) else { return false };
    if !gap_is_whitespace_or_comment(&text[keywords[index].to..next.from]) {
        return false;
    }
    let word = text[next.from..next.to].to_ascii_uppercase();
    if word == "TRAN" || word == "TRANSACTION" {
        return true;
    }
    if word != "DISTRIBUTED" {
        return false;
    }
    keywords.get(index + 2).is_some_and(|t| {
        gap_is_whitespace_or_comment(&text[next.to..t.from]) && text[t.from..t.to].eq_ignore_ascii_case("TRANSACTION")
    })
}

/// `addQueryStructureFoldRanges`: query parens in pre-order, then `UNION` branches per scope
/// in the order scopes were first reached.
fn add_query_structure_ranges(text: &str, lines: &Lines, tree: &Tree, ranges: &mut BTreeMap<usize, usize>) {
    for scope in tree.scopes.iter().filter(|s| s.kind == ScopeKind::Parens && s.query_parens) {
        add_multiline(lines, ranges, scope.from, query_scope_end(text, scope), false);
    }
    let mut scopes: Vec<&Scope> =
        tree.scopes.iter().filter(|s| s.query_tokens.iter().any(|(_, union)| *union)).collect();
    scopes.sort_by_key(|s| s.query_tokens[0].0);
    for scope in scopes {
        // `collectUnionBranchFoldRanges`.
        let mut branch_end = query_scope_end(text, scope);
        let mut branches = Vec::new();
        for &(from, is_union) in scope.query_tokens.iter().rev() {
            if is_union {
                branch_end = from;
            } else {
                branches.push((from, branch_end));
            }
        }
        for (from, to) in branches.into_iter().rev() {
            add_multiline(lines, ranges, from, to, false);
        }
    }
}

/// `queryScopeEnd`.
fn query_scope_end(text: &str, scope: &Scope) -> usize {
    if let Some(close) = scope.close {
        return close;
    }
    let mut end = scope.from + text[scope.from..scope.to].trim_end().len();
    if end > scope.from && text.as_bytes()[end - 1] == b';' {
        end -= 1;
    }
    end
}

/// `addRestRequestFoldRanges(state, ranges, undefined)`: `elasticsearchRestRequestRanges` with
/// the `elasticsearch` default. True when the document is all REST requests.
fn add_rest_request_ranges(text: &str, lines: &Lines, ranges: &mut BTreeMap<usize, usize>) -> bool {
    let requests = rest_request_ranges(text).unwrap_or_else(|| split_statement_ranges(text));
    if requests.is_empty() || !requests.iter().all(|r| is_rest_request(&text[r.clone()])) {
        return false;
    }
    for request in requests {
        add_multiline(lines, ranges, request.start, request.end, false);
    }
    true
}

const REST_METHODS: [&str; 6] = ["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD"];

/// `/^(?:GET|POST|PUT|PATCH|DELETE|HEAD)\s+\S+/i`.
fn is_rest_request(value: &str) -> bool {
    REST_METHODS.iter().any(|method| {
        value.get(..method.len()).is_some_and(|head| head.eq_ignore_ascii_case(method)) && {
            let rest = &value[method.len()..];
            let trimmed = rest.trim_start();
            trimmed.len() < rest.len() && !trimmed.is_empty()
        }
    })
}

/// `leadingElasticsearchPreambleEnd(value) === value.length`: only whitespace, `#`/`//` line
/// comments and block comments.
fn is_rest_preamble(value: &str) -> bool {
    let mut rest = value;
    loop {
        rest = rest.trim_start();
        if rest.is_empty() {
            return true;
        }
        if rest.starts_with('#') || rest.starts_with("//") {
            rest = rest.find(['\n', '\r']).map_or("", |i| &rest[i + 1..]);
        } else if let Some(comment) = rest.strip_prefix("/*") {
            rest = comment.find("*/").map_or("", |i| &comment[i + 2..]);
        } else {
            return false;
        }
    }
}

/// `splitElasticsearchRestRequestRanges`: `None` when no request line follows a preamble.
fn rest_request_ranges(text: &str) -> Option<Vec<Range<usize>>> {
    let lines = Lines::new(text);
    // elasticsearchRequestLineCandidates: (line, request start).
    let mut candidates: Vec<(usize, usize)> = Vec::new();
    let mut in_block_comment = false;
    for line in 0..lines.count() {
        let from = lines.start(line);
        let line_text = &text[from..lines.end(line)];
        let mut offset = 0;
        while offset < line_text.len() {
            if in_block_comment {
                let Some(close) = line_text[offset..].find("*/") else { break };
                in_block_comment = false;
                offset += close + 2;
                continue;
            }
            offset = line_text.len() - line_text[offset..].trim_start().len();
            if offset >= line_text.len() {
                break;
            }
            let rest = &line_text[offset..];
            if rest.starts_with("/*") {
                in_block_comment = true;
                offset += 2;
                continue;
            }
            if !rest.starts_with('#') && !rest.starts_with("//") && is_rest_request(rest) {
                candidates.push((line, from + offset));
            }
            break;
        }
    }
    let first = candidates.iter().position(|&(_, from)| is_rest_preamble(&text[..from]))?;
    let requests = &candidates[first..];
    let hit_froms: Vec<usize> = requests
        .iter()
        .enumerate()
        .map(|(index, &(line, from))| {
            let previous_line = if index > 0 { Some(requests[index - 1].0) } else { None };
            let first_preamble = previous_line.map_or(0, |l| l + 1);
            (first_preamble..line)
                .map(|l| lines.start(l))
                .find(|&candidate| is_rest_preamble(&text[candidate..from]))
                .unwrap_or(from)
        })
        .collect();
    Some(
        requests
            .iter()
            .enumerate()
            .map(|(index, &(_, from))| {
                let raw_to = hit_froms.get(index + 1).copied().unwrap_or(text.len());
                let to = from + text[from..raw_to].trim_end_matches([' ', '\t', '\r', '\n']).len();
                from..to
            })
            .collect(),
    )
}

// ---------------------------------------------------------------- lang-sql foldNodeProp

/// `syntaxFolding` for one line: the outermost `Statement` (or else `BlockComment`) that
/// starts on the line and runs past its end. Returns the fold's `to`.
fn syntax_fold(lines: &Lines, tree: &Tree, line: usize) -> Option<usize> {
    let (start, end) = (lines.start(line), lines.end(line));
    if let Some(statement) = span_starting_in(&tree.statements, start, end, |s| s.end > end) {
        return Some(statement.end);
    }
    span_starting_in(&tree.block_comments, start, end, |c| c.end - 2 > end).map(|c| c.end - 2)
}

/// The first span of `spans` (sorted by start) that starts in `start..=end` and satisfies
/// `fits`. Binary search, then a walk over the spans starting on that line.
fn span_starting_in(
    spans: &[Range<usize>],
    start: usize,
    end: usize,
    fits: impl Fn(&Range<usize>) -> bool,
) -> Option<&Range<usize>> {
    let first = spans.partition_point(|s| s.start < start);
    spans[first..].iter().take_while(|s| s.start <= end).find(|s| fits(s))
}

// ---------------------------------------------------------------- syntax context

/// Where an edit at `offset` lands: inside a string or quoted identifier, inside a comment,
/// or in code. Decided by lang-sql's tokenizer on the text before `offset`: an unterminated
/// string or comment reaching `offset` contains it. Inserting right after a closing quote is
/// code.
pub fn syntax_context_at(prefix: &str) -> SyntaxContext {
    match tokenize(prefix).last() {
        Some(token) if token.open && token.to == prefix.len() => match token.kind {
            Kind::String => SyntaxContext::String,
            Kind::LineComment | Kind::BlockComment => SyntaxContext::Comment,
            _ => SyntaxContext::Code,
        },
        _ => SyntaxContext::Code,
    }
}

// ---------------------------------------------------------------- highlighter seam

/// Documents up to this size are parsed and folded synchronously on every change; larger ones
/// in the background after a pause (gpui-component's `SYNC_PARSE_MAX_BYTES`, and its 150 ms
/// debounce). Vue has no smaller in-editor threshold: it refuses files over 64 MB
/// (`MAX_EXTERNAL_SQL_EDITOR_FILE_BYTES`) and Lezer parses large documents incrementally.
pub const SYNC_MAX_BYTES: usize = 256 * 1024;
pub const BACKGROUND_DEBOUNCE: Duration = Duration::from_millis(150);

/// gpui-component's tree-sitter SQL highlighter with this module's fold candidates.
///
/// The stock adapter cannot be wrapped (it is crate-private) and its background parse
/// installs tree-sitter fold candidates, so this one parses itself: synchronously up to
/// [`SYNC_MAX_BYTES`], otherwise by building a fresh highlighter in the background and
/// swapping it in (the old tree keeps highlighting, shifted by each edit, until then).
pub struct SqlHighlighter {
    inner: Rc<RefCell<SyntaxHighlighter>>,
    parse_task: Option<Task<()>>,
}

impl SqlHighlighter {
    pub fn new() -> Self {
        Self { inner: Rc::new(RefCell::new(SyntaxHighlighter::new(super::LANGUAGE))), parse_task: None }
    }

    fn parse_in_background(&mut self, text: &Rope, window: &mut Window, cx: &mut Context<EditorState>) {
        let inner = self.inner.clone();
        let text = text.clone();
        self.parse_task = Some(cx.spawn_in(window, async move |entity, cx| {
            cx.background_executor().timer(BACKGROUND_DEBOUNCE).await;
            let parsed = cx
                .background_executor()
                .spawn(async move {
                    let mut highlighter = SyntaxHighlighter::new(super::LANGUAGE);
                    highlighter.update(None, &text, None);
                    highlighter
                })
                .await;
            *inner.borrow_mut() = parsed;
            let _ = entity.update(cx, |_, cx| cx.notify());
        }));
    }

    /// Factory for `EditorState::set_highlighter_factory`.
    pub fn factory() -> InputHighlighterFactory {
        std::rc::Rc::new(|language: &str| {
            (language == super::LANGUAGE).then(|| Box::new(SqlHighlighter::new()) as Box<dyn InputHighlighter>)
        })
    }
}

impl Default for SqlHighlighter {
    fn default() -> Self {
        Self::new()
    }
}

fn tree_sitter_edit(edit: InputEdit) -> tree_sitter::InputEdit {
    tree_sitter::InputEdit {
        start_byte: edit.start_byte,
        old_end_byte: edit.old_end_byte,
        new_end_byte: edit.new_end_byte,
        start_position: tree_sitter::Point::new(edit.start_position.row, edit.start_position.column),
        old_end_position: tree_sitter::Point::new(edit.old_end_position.row, edit.old_end_position.column),
        new_end_position: tree_sitter::Point::new(edit.new_end_position.row, edit.new_end_position.column),
    }
}

impl InputHighlighter for SqlHighlighter {
    fn language(&self) -> SharedString {
        self.inner.borrow().language().clone()
    }

    fn update(
        &mut self,
        edit: Option<InputEdit>,
        text: &Rope,
        _: bool,
        window: &mut Window,
        cx: &mut Context<EditorState>,
    ) {
        if text.len() <= SYNC_MAX_BYTES {
            self.parse_task = None;
            self.inner.borrow_mut().update(edit.map(tree_sitter_edit), text, None);
        } else {
            self.inner.borrow_mut().edit_tree(edit.map(tree_sitter_edit), text);
            self.parse_in_background(text, window, cx);
        }
    }

    fn update_batch(
        &mut self,
        edits: &[(InputEdit, Rope)],
        _: bool,
        window: &mut Window,
        cx: &mut Context<EditorState>,
    ) {
        let Some(((last, text), earlier)) = edits.split_last() else { return };
        // Move the tree through every edit, then reparse once.
        for (edit, text) in earlier {
            self.inner.borrow_mut().edit_tree(Some(tree_sitter_edit(*edit)), text);
        }
        if text.len() <= SYNC_MAX_BYTES {
            self.parse_task = None;
            self.inner.borrow_mut().update(Some(tree_sitter_edit(*last)), text, None);
        } else {
            self.inner.borrow_mut().edit_tree(Some(tree_sitter_edit(*last)), text);
            self.parse_in_background(text, window, cx);
        }
    }

    fn styles(
        &self,
        range: &Range<usize>,
        resolver: &dyn HighlightStyleResolver,
    ) -> Vec<(Range<usize>, HighlightStyle)> {
        self.inner.borrow().styles(range, resolver)
    }

    /// Synchronous only for small documents; `SqlEditor` installs a large document's folds
    /// from a background computation.
    fn fold_ranges(&self, text: &Rope) -> Vec<FoldRange> {
        if text.len() <= SYNC_MAX_BYTES {
            fold_candidates(&text.to_string())
        } else {
            Vec::new()
        }
    }

    /// gpui-base merges these into the candidates of the edited lines only, which leaves
    /// stale folds that start elsewhere (a block whose `END` was just typed). `SqlEditor`
    /// replaces the whole list after every change instead.
    fn fold_ranges_for_edit(&self, _: Range<usize>, _: &Rope) -> Vec<FoldRange> {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn statement_and_block_folds() {
        assert_eq!(sql_block_fold_ranges("SELECT a,\n  b\nFROM t;"), [(1, 3)]);
        assert_eq!(sql_block_fold_ranges("BEGIN\n  SELECT 1;\nEND;"), [(1, 3)]);
        assert_eq!(sql_block_fold_ranges("BEGIN TRANSACTION;\nSELECT 1;\nCOMMIT;"), []);
    }

    #[test]
    fn candidates_hide_whole_statement_but_keep_end_line() {
        // Statement: CodeMirror hides through `;`, so gpui-base hides line 1..=2.
        assert_eq!(fold_candidates("SELECT a,\n  b\nFROM t;"), [FoldRange::new(0, 3)]);
        // BEGIN ... END: `END;` stays visible.
        assert_eq!(fold_candidates("BEGIN\n  SELECT 1;\nEND;"), [FoldRange::new(0, 2)]);
        // A fold that would hide nothing in gpui-base is dropped.
        assert_eq!(fold_candidates("BEGIN\nEND;"), []);
    }

    #[test]
    fn gap_rules() {
        assert!(gap_is_whitespace_or_comment(" /* x */ -- y\n "));
        assert!(!gap_is_whitespace_or_comment(" x "));
        assert!(!gap_is_whitespace_or_comment(" /* open"));
    }

    #[test]
    fn rest_request_detection() {
        assert!(is_rest_request("DELETE FROM t"));
        assert!(!is_rest_request("SELECT 1"));
        assert!(!is_rest_request("GET"));
        assert_eq!(rest_request_ranges("GET /a\n{}\n# c\nPOST /b"), Some(vec![0..9, 14..21]));
    }

    #[test]
    fn span_lookup_finds_the_first_fitting_span_on_the_line() {
        let spans = [0..5, 6..20, 21..22, 30..40];
        // Line 6..=12: 6..20 starts there and runs past 12.
        assert_eq!(span_starting_in(&spans, 6, 12, |s| s.end > 12), Some(&(6..20)));
        // Two spans start on line 20..=25; only 21..22 fits.
        assert_eq!(span_starting_in(&spans, 20, 25, |s| s.end > 21), Some(&(21..22)));
        // Nothing starts on 23..=29.
        assert_eq!(span_starting_in(&spans, 23, 29, |_| true), None);
        // A span that starts before the line is not a candidate.
        assert_eq!(span_starting_in(&spans, 7, 12, |_| true), None);
    }

    #[test]
    fn syntax_context_follows_lang_sql_tokens() {
        assert_eq!(syntax_context_at("SELECT 'ab "), SyntaxContext::String);
        assert_eq!(syntax_context_at("SELECT 'ab'"), SyntaxContext::Code);
        assert_eq!(syntax_context_at("SELECT \"col "), SyntaxContext::String);
        assert_eq!(syntax_context_at("SELECT 1 -- note "), SyntaxContext::Comment);
        assert_eq!(syntax_context_at("SELECT 1 -- note\n"), SyntaxContext::Code);
        assert_eq!(syntax_context_at("SELECT /* a "), SyntaxContext::Comment);
        assert_eq!(syntax_context_at("SELECT /* a */ "), SyntaxContext::Code);
        assert_eq!(syntax_context_at("SELECT "), SyntaxContext::Code);
    }

    #[test]
    fn large_script_folds_quickly() {
        // 50k lines: 8,334 six-line statements with a query subselect each. The old per-line
        // scan over every statement took seconds here.
        let statement = "SELECT a,\n  b\nFROM t\nWHERE x IN (\n  SELECT 1\n);\n";
        let script = statement.repeat(50_000 / 6 + 1);
        let started = std::time::Instant::now();
        let folds = sql_block_fold_ranges(&script);
        let elapsed = started.elapsed();
        // Statement fold on the first line and query-parens fold on the fourth, per statement.
        assert_eq!(folds.len(), 2 * (50_000 / 6 + 1));
        assert_eq!(folds[..2], [(1, 6), (4, 6)]);
        assert!(elapsed < std::time::Duration::from_secs(2), "folding 50k lines took {elapsed:?}");
    }

    #[test]
    fn highlighter_supplies_the_ported_folds() {
        let highlighter = SqlHighlighter::new();
        assert_eq!(highlighter.fold_ranges(&Rope::from("SELECT a,\n  b\nFROM t;")), [FoldRange::new(0, 3)]);
    }
}
