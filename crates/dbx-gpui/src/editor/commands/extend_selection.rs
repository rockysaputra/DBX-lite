//! `extendSelection` (`Alt+W`): the next larger semantic range around each selection range
//! (`queryEditorExtendSelection.ts`, `semanticSelectionRanges.ts`, `plainTextSelectionRanges.ts`
//! and `sqlSemanticSelectionRanges.ts`).
//!
//! Offsets are byte offsets. A document with `\r` line breaks is analysed as CodeMirror sees
//! it (every break one `\n`) and the ranges are mapped back.

use std::cell::OnceCell;

use std::sync::OnceLock;

use regex::Regex;

use super::{Sel, Selection};
use crate::sql::tokens::{is_js_space, semantic_dialect_for, tokenize, Token, TokenKind, TokenizeOptions};

/// `SemanticSelectionRange`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Span {
    pub from: usize,
    pub to: usize,
}

fn add_range(ranges: &mut Vec<Span>, from: usize, to: usize) {
    if from < to {
        ranges.push(Span { from, to });
    }
}

/// `compareSemanticSelectionRanges`: shorter first, then closer to the cursor, then earlier.
fn compare(left: Span, right: Span, cursor: usize) -> std::cmp::Ordering {
    let length = (left.to - left.from).cmp(&(right.to - right.from));
    if length.is_ne() {
        return length;
    }
    let distance = |r: Span| (cursor as f64 - (r.from + r.to) as f64 / 2.0).abs();
    distance(left)
        .partial_cmp(&distance(right))
        .unwrap_or(std::cmp::Ordering::Equal)
        .then(left.from.cmp(&right.from))
        .then(left.to.cmp(&right.to))
}

/// `createSemanticSelectionRangeIndex(...).findNext(current, cursor)`.
fn find_next(ranges: &[Span], current: Span, cursor: usize) -> Option<Span> {
    ranges
        .iter()
        .copied()
        .filter(|r| r.from < r.to && r.from <= current.from && r.to >= current.to && *r != current)
        .min_by(|a, b| compare(*a, *b, cursor))
}

/// `chooseNextSemanticSelectionRange`.
fn choose_next(current: Span, cursor: usize, candidates: &[Span]) -> Option<Span> {
    candidates
        .iter()
        .copied()
        .filter(|r| r.from < r.to && r.from <= current.from && r.to >= current.to && *r != current)
        .min_by(|a, b| compare(*a, *b, cursor))
}

// ---------------------------------------------------------------- plain text

fn is_escaped(doc: &[u8], position: usize) -> bool {
    doc[..position].iter().rev().take_while(|b| **b == b'\\').count() % 2 == 1
}

fn quote_close(b: u8) -> Option<u8> {
    matches!(b, b'\'' | b'"' | b'`').then_some(b)
}

fn scan_quoted_ranges(doc: &str, ranges: &mut Vec<Span>) {
    let b = doc.as_bytes();
    let mut start = 0;
    while start < b.len() {
        let Some(close) = quote_close(b[start]) else {
            start += 1;
            continue;
        };
        if start > 0 && is_escaped(b, start) {
            start += 1;
            continue;
        }
        let mut index = start + 1;
        while index < b.len() {
            if is_escaped(b, index) || b[index] != close {
                index += 1;
                continue;
            }
            if b.get(index + 1) == Some(&close) {
                index += 2;
                continue;
            }
            add_range(ranges, start + 1, index);
            add_range(ranges, start, index + 1);
            start = index;
            break;
        }
        start += 1;
    }
}

fn scan_bracket_ranges(doc: &str, ranges: &mut Vec<Span>) {
    let b = doc.as_bytes();
    let mut stack: Vec<(u8, usize)> = Vec::new();
    let mut quote: Option<u8> = None;
    let mut index = 0;
    while index < b.len() {
        let c = b[index];
        if let Some(q) = quote {
            if c == q && !is_escaped(b, index) {
                if b.get(index + 1) == Some(&q) {
                    index += 1;
                } else {
                    quote = None;
                }
            }
            index += 1;
            continue;
        }
        if quote_close(c).is_some() {
            quote = Some(c);
        } else if matches!(c, b'(' | b'[' | b'{') {
            stack.push((c, index));
        } else if matches!(c, b')' | b']' | b'}') {
            let open = match c {
                b')' => b'(',
                b']' => b'[',
                _ => b'{',
            };
            if stack.last().map(|s| s.0) == Some(open) {
                if let Some((_, from)) = stack.pop() {
                    add_range(ranges, from + 1, index);
                    add_range(ranges, from, index + 1);
                }
            }
        }
        index += 1;
    }
}

fn scan_all_word_ranges(doc: &str, ranges: &mut Vec<Span>) {
    static WORD: OnceLock<Regex> = OnceLock::new();
    let re = WORD.get_or_init(|| Regex::new(r"[\p{L}\p{N}\p{M}_$]+").expect("word regex"));
    for m in re.find_iter(doc) {
        add_range(ranges, m.start(), m.end());
    }
}

fn scan_all_line_and_paragraph_ranges(doc: &str, ranges: &mut Vec<Span>) {
    let mut line_start = 0;
    for (index, _) in doc.match_indices('\n') {
        add_range(ranges, line_start, index);
        line_start = index + 1;
    }
    add_range(ranges, line_start, doc.len());

    let mut paragraph_start = 0;
    loop {
        let separator = doc[paragraph_start..].find("\n\n").map(|i| paragraph_start + i);
        let end = separator.unwrap_or(doc.len());
        add_range(ranges, paragraph_start, end);
        let Some(separator) = separator else { break };
        paragraph_start = separator + 2;
    }
}

/// `PlainTextSelectionAnalysis`.
struct PlainText {
    all: Vec<Span>,
    delimited: Vec<Span>,
    quoted: Vec<Span>,
}

fn analyze_plain_text(doc: &str) -> PlainText {
    let mut words = Vec::new();
    let mut quotes = Vec::new();
    let mut delimited = Vec::new();
    scan_all_word_ranges(doc, &mut words);
    scan_quoted_ranges(doc, &mut quotes);
    delimited.extend(quotes.iter().copied());
    scan_bracket_ranges(doc, &mut delimited);
    scan_all_line_and_paragraph_ranges(doc, &mut delimited);
    add_range(&mut delimited, 0, doc.len());
    let mut all = words;
    all.extend(delimited.iter().copied());
    PlainText { all, delimited, quoted: quotes }
}

fn next_plain_text(
    doc: &str,
    analysis: &PlainText,
    current: Span,
    cursor: usize,
    prefer_delimited: bool,
) -> Option<Span> {
    if doc.is_empty() {
        return None;
    }
    let has_quote =
        analysis.quoted.iter().any(|r| r.from <= cursor && cursor <= r.to && r.from < cursor && cursor < r.to);
    let ranges = if prefer_delimited && has_quote { &analysis.delimited } else { &analysis.all };
    find_next(ranges, current, cursor)
}

// ---------------------------------------------------------------- SQL

const QUERY_CLAUSE_WORDS: &[&str] =
    &["where", "having", "on", "using", "limit", "offset", "fetch", "returning", "qualify", "window"];
const SET_OPERATOR_WORDS: &[&str] = &["union", "intersect", "except", "minus"];
const COMBINED_OPERATORS: &[&str] = &["!=", "<>", "<=", ">=", "||", "::", "->", "->>"];

fn binary_precedence(op: &str) -> Option<u8> {
    Some(match op {
        "or" => 10,
        "and" => 20,
        "=" | "!=" | "<>" | "<" | "<=" | ">" | ">=" | "is" | "in" | "like" | "between" => 30,
        "||" => 40,
        "+" | "-" => 50,
        "*" | "/" | "%" => 60,
        _ => return None,
    })
}

#[derive(Debug, Clone)]
struct SelToken {
    kind: TokenKind,
    text: String,
    normalized: String,
    from: usize,
    to: usize,
    depth: usize,
    quote: Option<String>,
}

struct Statement {
    start: usize,
    end: usize,
    tokens: Vec<SelToken>,
    ranges: OnceCell<Option<Vec<Span>>>,
}

/// `SqlSemanticSelectionAnalysis`.
struct SqlAnalysis {
    statements: Vec<Statement>,
}

type Maps = (std::collections::HashMap<usize, usize>, std::collections::HashMap<usize, usize>);

fn add_trimmed_range(input: &str, ranges: &mut Vec<Span>, mut from: usize, mut to: usize) {
    while from < to && input[from..].chars().next().is_some_and(is_js_space) {
        from += input[from..].chars().next().map_or(1, char::len_utf8);
    }
    while to > from && input[..to].chars().next_back().is_some_and(is_js_space) {
        to -= input[..to].chars().next_back().map_or(1, char::len_utf8);
    }
    add_range(ranges, from, to);
}

fn normalize_tokens(input: &str, tokens: &[Token]) -> Vec<SelToken> {
    let mut result = Vec::new();
    let mut index = 0;
    while index < tokens.len() {
        let token = &tokens[index];
        let next = tokens.get(index + 1);
        if token.kind == TokenKind::Operator {
            if let Some(next) = next.filter(|n| n.kind == TokenKind::Operator && token.span.end == n.span.start) {
                let combined = format!("{}{}", token.text, next.text);
                let next_next = tokens.get(index + 2);
                let triple = match next_next {
                    Some(nn) if nn.kind == TokenKind::Operator && next.span.end == nn.span.start => {
                        Some((format!("{combined}{}", nn.text), nn.span.end))
                    }
                    _ => None,
                };
                let merged = match triple {
                    Some((text, end)) if COMBINED_OPERATORS.contains(&text.as_str()) => Some((text, end, 2)),
                    _ if COMBINED_OPERATORS.contains(&combined.as_str()) => Some((combined, next.span.end, 1)),
                    _ => None,
                };
                if let Some((text, end, skip)) = merged {
                    result.push(SelToken {
                        kind: TokenKind::Operator,
                        normalized: text.clone(),
                        text,
                        from: token.span.start,
                        to: end,
                        depth: token.depth,
                        quote: None,
                    });
                    index += 1 + skip;
                    continue;
                }
            }
        }
        result.push(SelToken {
            kind: token.kind,
            text: input[token.span.start..token.span.end].to_string(),
            normalized: token.normalized.clone(),
            from: token.span.start,
            to: token.span.end,
            depth: token.depth,
            quote: token.quote.clone(),
        });
        index += 1;
    }
    result
}

/// `validateTokens`: closed strings and block comments, balanced parentheses, not blank.
fn validate_tokens(input: &str, tokens: &[&Token]) -> bool {
    let mut depth: i64 = 0;
    for token in tokens {
        if token.kind == TokenKind::String {
            let quote =
                token.quote.clone().unwrap_or_else(|| token.text.chars().next().map(String::from).unwrap_or_default());
            if token.closed == Some(false) || !token.text.ends_with(&quote) {
                return false;
            }
        }
        if token.kind == TokenKind::Comment && token.text.starts_with("/*") && !token.text.ends_with("*/") {
            return false;
        }
        if token.text == "(" {
            depth += 1;
        }
        if token.text == ")" {
            if depth == 0 {
                return false;
            }
            depth -= 1;
        }
    }
    depth == 0 && !input.trim_matches(is_js_space).is_empty()
}

fn statement_windows(input: &str, tokens: &[SelToken]) -> Vec<(usize, usize, Vec<SelToken>)> {
    let significant: Vec<&SelToken> = tokens.iter().filter(|t| t.kind != TokenKind::Comment).collect();
    let mut boundaries: Vec<isize> = vec![-1];
    boundaries
        .extend(significant.iter().enumerate().filter(|(_, t)| t.text == ";" && t.depth == 0).map(|(i, _)| i as isize));
    boundaries.push(significant.len() as isize);
    let at = |i: isize| -> Option<&SelToken> { usize::try_from(i).ok().and_then(|i| significant.get(i).copied()) };
    let mut statements = Vec::new();
    for pair in boundaries.windows(2) {
        let (left, right) = (pair[0], pair[1]);
        let Some(first) = at(left + 1) else { continue };
        let last = at(right - 1);
        let start = first.from;
        let end = match last {
            Some(l) if l.text == ";" => l.from,
            Some(l) => l.to,
            None => input.len(),
        };
        let upto = if last.is_some_and(|l| l.text == ";") { right - 1 } else { right };
        let (lo, hi) = (usize::try_from(left + 1).unwrap_or(0), usize::try_from(upto).unwrap_or(0));
        let tokens = if lo < hi {
            significant[lo..hi.min(significant.len())].iter().map(|t| (*t).clone()).collect()
        } else {
            Vec::new()
        };
        statements.push((start, end, tokens));
    }
    statements
}

fn parenthesis_maps(tokens: &[SelToken]) -> Option<Maps> {
    let mut stack = Vec::new();
    let mut opening = std::collections::HashMap::new();
    let mut closing = std::collections::HashMap::new();
    for (index, token) in tokens.iter().enumerate() {
        if token.text == "(" {
            stack.push(index);
        }
        if token.text == ")" {
            let open = stack.pop()?;
            opening.insert(open, index);
            closing.insert(index, open);
        }
    }
    stack.is_empty().then_some((opening, closing))
}

fn is_clause_at(tokens: &[SelToken], index: usize) -> bool {
    let Some(token) = tokens.get(index) else { return false };
    if token.kind != TokenKind::Word {
        return false;
    }
    if (token.normalized == "group" || token.normalized == "order")
        && tokens.get(index + 1).is_some_and(|t| t.normalized == "by")
    {
        return true;
    }
    QUERY_CLAUSE_WORDS.contains(&token.normalized.as_str())
}

fn range_end_for_depth(tokens: &[SelToken], start: usize, statement_end: usize) -> usize {
    let depth = tokens[start].depth;
    for token in &tokens[start + 1..] {
        if token.text == ")" && token.depth < depth {
            return token.from;
        }
    }
    statement_end
}

fn query_block_end(tokens: &[SelToken], start: usize, statement_end: usize) -> usize {
    let depth = tokens[start].depth;
    for token in &tokens[start + 1..] {
        if token.text == ")" && token.depth < depth {
            return token.from;
        }
        if token.depth == depth
            && token.kind == TokenKind::Word
            && SET_OPERATOR_WORDS.contains(&token.normalized.as_str())
        {
            return token.from;
        }
    }
    statement_end
}

fn next_clause_or_set_boundary(tokens: &[SelToken], start: usize, statement_end: usize) -> usize {
    let depth = tokens[start].depth;
    for (index, token) in tokens.iter().enumerate().skip(start + 1) {
        if token.text == ")" && token.depth < depth {
            return token.from;
        }
        if token.depth != depth {
            continue;
        }
        if is_clause_at(tokens, index)
            || (token.kind == TokenKind::Word && SET_OPERATOR_WORDS.contains(&token.normalized.as_str()))
        {
            return token.from;
        }
    }
    range_end_for_depth(tokens, start, statement_end)
}

fn is_expression_boundary(token: Option<&SelToken>) -> bool {
    let Some(token) = token else { return true };
    if token.text == "," || token.text == ";" {
        return true;
    }
    if token.kind != TokenKind::Word {
        return false;
    }
    let n = token.normalized.as_str();
    matches!(n, "select" | "from" | "join" | "group" | "order" | "as")
        || SET_OPERATOR_WORDS.contains(&n)
        || QUERY_CLAUSE_WORDS.contains(&n)
}

fn is_between_and(tokens: &[SelToken], direct: &[usize], operator_position: usize) -> bool {
    for position in (0..operator_position).rev() {
        let token = &tokens[direct[position]];
        if is_expression_boundary(Some(token)) || token.normalized == "and" || token.normalized == "or" {
            return false;
        }
        if token.kind == TokenKind::Word && token.normalized == "between" {
            return true;
        }
    }
    false
}

fn range_for_direct_tokens(tokens: &[SelToken], direct: &[usize], from: usize, to: usize, maps: &Maps) -> Option<Span> {
    let first = tokens.get(*direct.get(from)?)?;
    let last_index = *direct.get(to.checked_sub(1)?)?;
    let last = tokens.get(last_index)?;
    let closing = if last.text == "(" { maps.0.get(&last_index).copied() } else { None };
    Some(Span { from: first.from, to: closing.and_then(|c| tokens.get(c)).map_or(last.to, |t| t.to) })
}

fn is_unary_sign(tokens: &[SelToken], direct: &[usize], position: usize) -> bool {
    let token = &tokens[direct[position]];
    if token.normalized != "+" && token.normalized != "-" {
        return false;
    }
    if position == 0 {
        return true;
    }
    binary_precedence(&tokens[direct[position - 1]].normalized).is_some()
}

fn operand_end_for_operator(tokens: &[SelToken], direct: &[usize], operator_position: usize) -> usize {
    let operator = &tokens[direct[operator_position]];
    let previous = operator_position.checked_sub(1).map(|p| &tokens[direct[p]]);
    if previous.is_some_and(|p| p.normalized == "not")
        && matches!(operator.normalized.as_str(), "in" | "like" | "between")
    {
        operator_position - 1
    } else {
        operator_position
    }
}

fn collect_expression_section(tokens: &[SelToken], direct: &[usize], maps: &Maps, ranges: &mut Vec<Span>) {
    let mut operator_positions = Vec::new();
    for position in 0..direct.len() {
        let token = &tokens[direct[position]];
        if binary_precedence(&token.normalized).is_none() || is_unary_sign(tokens, direct, position) {
            continue;
        }
        if token.normalized != "and" || !is_between_and(tokens, direct, position) {
            operator_positions.push(position);
        }
    }
    if operator_positions.is_empty() {
        return;
    }

    let mut operands: Vec<Span> = Vec::new();
    let mut start = 0;
    for &operator_position in &operator_positions {
        let Some(operand) = range_for_direct_tokens(
            tokens,
            direct,
            start,
            operand_end_for_operator(tokens, direct, operator_position),
            maps,
        ) else {
            return;
        };
        operands.push(operand);
        start = operator_position + 1;
    }
    let Some(last_operand) = range_for_direct_tokens(tokens, direct, start, direct.len(), maps) else { return };
    if operands.len() != operator_positions.len() {
        return;
    }
    operands.push(last_operand);
    for (index, operand) in operands.iter().enumerate() {
        let previous_operator = index.checked_sub(1).map(|i| &tokens[direct[operator_positions[i]]]);
        if previous_operator.is_none_or(|p| p.normalized != "between") {
            add_range(ranges, operand.from, operand.to);
        }
    }

    let mut expressions = vec![operands[0]];
    let mut operators: Vec<&SelToken> = Vec::new();
    let reduce = |expressions: &mut Vec<Span>, operators: &mut Vec<&SelToken>, ranges: &mut Vec<Span>| -> bool {
        let (Some(right), Some(left)) = (expressions.pop(), expressions.pop()) else {
            operators.pop();
            return false;
        };
        operators.pop();
        let combined = Span { from: left.from, to: right.to };
        expressions.push(combined);
        add_range(ranges, combined.from, combined.to);
        true
    };
    for (index, &operator_position) in operator_positions.iter().enumerate() {
        let operator = &tokens[direct[operator_position]];
        let Some(operand) = operands.get(index + 1) else { return };
        let precedence = binary_precedence(&operator.normalized).map_or(0, i32::from);
        while operators.last().and_then(|o| binary_precedence(&o.normalized)).map_or(-1, i32::from) >= precedence {
            if !reduce(&mut expressions, &mut operators, ranges) {
                return;
            }
        }
        operators.push(operator);
        expressions.push(*operand);
    }
    while !operators.is_empty() {
        if !reduce(&mut expressions, &mut operators, ranges) {
            return;
        }
    }
}

fn collect_expression_ranges(tokens: &[SelToken], start: usize, end: usize, maps: &Maps, ranges: &mut Vec<Span>) {
    let mut direct: Vec<usize> = Vec::new();
    let mut index = start;
    while index < end {
        let token = &tokens[index];
        if token.text == "(" {
            let Some(&close) = maps.0.get(&index) else { return };
            if close >= end {
                return;
            }
            collect_expression_ranges(tokens, index + 1, close, maps, ranges);
            direct.push(index);
            index = close + 1;
            continue;
        }
        if token.text != ")" {
            direct.push(index);
        }
        index += 1;
    }

    let mut section_start = 0;
    for position in 0..=direct.len() {
        let token = direct.get(position).map(|&i| &tokens[i]);
        if !is_expression_boundary(token) {
            continue;
        }
        collect_expression_section(tokens, &direct[section_start..position], maps, ranges);
        section_start = position + 1;
    }
}

fn collect_sql_ranges(input: &str, statement: &Statement, maps: &Maps) -> Vec<Span> {
    let tokens = &statement.tokens;
    let mut ranges = Vec::new();
    // (from, to, depth)
    let mut query_blocks: Vec<(usize, usize, usize)> = Vec::new();
    let mut set_expressions: Vec<(usize, usize, usize)> = Vec::new();
    add_range(&mut ranges, statement.start, statement.end);
    for token in tokens.iter().filter(|t| t.kind == TokenKind::String) {
        let quote =
            token.quote.clone().unwrap_or_else(|| token.text.chars().next().map(String::from).unwrap_or_default());
        let quote_length = if quote.starts_with('$') { quote.len() } else { 1 };
        add_range(&mut ranges, token.from + quote_length, token.to.saturating_sub(quote_length));
        add_range(&mut ranges, token.from, token.to);
    }
    for (&open, &close) in &maps.0 {
        let (Some(opening), Some(closing)) = (tokens.get(open), tokens.get(close)) else { continue };
        add_range(&mut ranges, opening.to, closing.from);
        let function_name = open.checked_sub(1).and_then(|i| tokens.get(i));
        if function_name.is_none_or(|t| t.kind != TokenKind::Word) {
            add_range(&mut ranges, opening.from, closing.to);
        }
    }

    for (index, token) in tokens.iter().enumerate() {
        if token.kind == TokenKind::Word && token.normalized == "select" {
            let before = ranges.len();
            add_trimmed_range(input, &mut ranges, token.from, query_block_end(tokens, index, statement.end));
            if ranges.len() > before {
                let last = ranges[ranges.len() - 1];
                query_blocks.push((last.from, last.to, token.depth));
            }
        }
        if is_clause_at(tokens, index) {
            let from = token.from;
            add_trimmed_range(input, &mut ranges, from, next_clause_or_set_boundary(tokens, index, statement.end));
        }
        if token.kind == TokenKind::Word && !is_expression_boundary(Some(token)) {
            if let Some(&close) = maps.0.get(&(index + 1)) {
                if let Some(closing) = tokens.get(close) {
                    add_trimmed_range(input, &mut ranges, token.from, closing.to);
                }
            }
        }
    }
    collect_expression_ranges(tokens, 0, tokens.len(), maps, &mut ranges);

    for token in tokens {
        if token.kind == TokenKind::Word && SET_OPERATOR_WORDS.contains(&token.normalized.as_str()) {
            let left = query_blocks
                .iter()
                .chain(set_expressions.iter())
                .filter(|r| r.2 == token.depth && r.1 <= token.from)
                .min_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)))
                .copied();
            let right = query_blocks
                .iter()
                .filter(|r| r.2 == token.depth && r.0 >= token.to)
                .min_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)))
                .copied();
            if let (Some(left), Some(right)) = (left, right) {
                add_range(&mut ranges, left.0, right.1);
                set_expressions.push((left.0, right.1, token.depth));
            }
        }
    }
    ranges
}

fn analyze_sql(doc: &str, db: Option<&str>, dialect: Option<&str>) -> SqlAnalysis {
    let dialect_id = semantic_dialect_for(db, dialect).id;
    let raw = tokenize(doc, dialect_id, TokenizeOptions::default());
    let tokens = normalize_tokens(doc, &raw);
    let statements = statement_windows(doc, &tokens)
        .into_iter()
        .filter(|(start, end, _)| {
            let within: Vec<&Token> = raw.iter().filter(|t| t.span.start >= *start && t.span.end <= *end).collect();
            validate_tokens(doc.get(*start..*end).unwrap_or(""), &within)
        })
        .map(|(start, end, tokens)| Statement { start, end, tokens, ranges: OnceCell::new() })
        .collect();
    SqlAnalysis { statements }
}

fn next_sql(doc: &str, analysis: &SqlAnalysis, current: Span, cursor: usize) -> Option<Span> {
    let low = analysis.statements.partition_point(|s| s.start <= cursor);
    let statement = analysis.statements.get(low.checked_sub(1)?)?;
    if cursor < statement.start
        || cursor > statement.end
        || current.from < statement.start
        || current.to > statement.end
    {
        return None;
    }
    let ranges = statement
        .ranges
        .get_or_init(|| parenthesis_maps(&statement.tokens).map(|maps| collect_sql_ranges(doc, statement, &maps)));
    find_next(ranges.as_deref()?, current, cursor)
}

// ---------------------------------------------------------------- the command

/// `QueryEditorExtendSelectionOptions`.
#[derive(Debug, Clone, Copy, Default)]
pub struct ExtendOptions<'a> {
    pub database_type: Option<&'a str>,
    pub dialect: Option<&'a str>,
    /// `language: "text"` (Redis, MongoDB, search engines): no SQL structure.
    pub text_language: bool,
}

/// `queryEditorSelectionLanguage() === "text"`.
pub fn is_text_language(db: Option<&str>) -> bool {
    matches!(db, Some("redis" | "mongodb" | "elasticsearch" | "easysearch" | "meilisearch" | "victoriametrics"))
}

/// Offsets of the document as CodeMirror sees it: every `\r\n` and `\r` one `\n`.
struct Normalized {
    text: String,
    /// `norm_to_raw[i]` for every normalized offset (and the end).
    norm_to_raw: Vec<usize>,
}

impl Normalized {
    fn new(doc: &str) -> Self {
        let mut text = String::with_capacity(doc.len());
        let mut norm_to_raw = Vec::with_capacity(doc.len() + 1);
        let b = doc.as_bytes();
        let mut i = 0;
        while i < b.len() {
            match b[i] {
                b'\r' => {
                    norm_to_raw.push(i);
                    text.push('\n');
                    i += if b.get(i + 1) == Some(&b'\n') { 2 } else { 1 };
                }
                _ => {
                    let len = doc[i..].chars().next().map_or(1, char::len_utf8);
                    for k in 0..len {
                        norm_to_raw.push(i + k);
                    }
                    text.push_str(&doc[i..i + len]);
                    i += len;
                }
            }
        }
        norm_to_raw.push(doc.len());
        Normalized { text, norm_to_raw }
    }

    fn to_norm(&self, raw: usize) -> usize {
        self.norm_to_raw.partition_point(|&r| r < raw).min(self.norm_to_raw.len() - 1)
    }

    fn to_raw(&self, norm: usize) -> usize {
        self.norm_to_raw[norm.min(self.norm_to_raw.len() - 1)]
    }
}

/// `extendQueryEditorSelection`: every range grows to the next semantic range around it. `None`
/// when no range can grow (the key goes on).
pub fn extend_selection(doc: &str, selection: &Selection, options: ExtendOptions<'_>) -> Option<Selection> {
    let normalized = doc.contains('\r').then(|| Normalized::new(doc));
    let text = normalized.as_ref().map_or(doc, |n| n.text.as_str());
    let (to_norm, to_raw): (Box<dyn Fn(usize) -> usize>, Box<dyn Fn(usize) -> usize>) = match &normalized {
        Some(n) => (Box::new(|p| n.to_norm(p)), Box::new(|p| n.to_raw(p))),
        None => (Box::new(|p| p), Box::new(|p| p)),
    };

    let plain = analyze_plain_text(text);
    let sql = (!options.text_language).then(|| analyze_sql(text, options.database_type, options.dialect));
    let mut changed = false;
    let ranges: Vec<Sel> = selection
        .ranges
        .iter()
        .map(|range| {
            let current = Span { from: to_norm(range.from()), to: to_norm(range.to()) };
            let cursor = to_norm(range.head);
            let mut candidates = Vec::new();
            if let Some(c) = next_plain_text(text, &plain, current, cursor, !options.text_language) {
                candidates.push(c);
            }
            if let Some(c) = sql.as_ref().and_then(|a| next_sql(text, a, current, cursor)) {
                candidates.push(c);
            }
            let Some(next) = choose_next(current, cursor, &candidates) else { return *range };
            changed = true;
            let (from, to) = (to_raw(next.from), to_raw(next.to));
            if range.anchor <= range.head {
                Sel::new(from, to)
            } else {
                Sel::new(to, from)
            }
        })
        .collect();
    changed.then(|| Selection::create(ranges, selection.main))
}

/// The distinct ranges `extendSelection` would pass through from a caret, for tests.
#[cfg(test)]
fn growth(doc: &str, caret: usize) -> Vec<std::ops::Range<usize>> {
    let mut selection = Selection::cursor(caret);
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    while let Some(next) = extend_selection(doc, &selection, ExtendOptions::default()) {
        let r = next.main_range().range();
        if !seen.insert((r.start, r.end)) || out.len() > 20 {
            break;
        }
        out.push(r);
        selection = next;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grows_from_word_to_statement() {
        let doc = "SELECT a, b FROM t";
        let steps = growth(doc, 8);
        assert_eq!(steps.first(), Some(&(7..8)));
        assert_eq!(steps.last(), Some(&(0..18)));
    }

    #[test]
    fn grows_through_quotes_and_brackets() {
        let doc = "x = f('ab c')";
        let steps = growth(doc, 8);
        assert_eq!(steps[0], 7..11);
        assert!(steps.contains(&(6..12)));
        assert!(steps.contains(&(5..13)));
    }

    #[test]
    fn crlf_documents_map_back_to_raw_offsets() {
        let doc = "SELECT 1;\r\nSELECT 22;";
        let selection = extend_selection(doc, &Selection::cursor(19), ExtendOptions::default()).expect("handled");
        assert_eq!(selection.main_range().range(), 18..20);
    }

    #[test]
    fn nothing_to_grow_is_not_handled() {
        assert!(extend_selection("", &Selection::cursor(0), ExtendOptions::default()).is_none());
    }
}
