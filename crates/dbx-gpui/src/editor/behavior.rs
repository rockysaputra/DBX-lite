//! Editing behavior of the SQL editor, matched to the Vue/CodeMirror query editor.
//!
//! `QueryEditor.vue` (`EditorState.create` extensions, ~6403-6500) enables:
//! - `lineNumbers` per `EditorSettings.showLineNumbers`, `EditorView.lineWrapping` per
//!   `wordWrap`;
//! - `closeBrackets()` + `closeBracketsKeymap` only when `autoCloseBrackets` (default true),
//!   plus an unconditional `Prec.highest` input handler that skips over an identical quote;
//! - `foldGutter` with `sqlBlockFoldService` (see [`super::fold`]);
//! - `indentOnInput()` (a no-op for SQL: `@codemirror/lang-sql` defines no `indentOnInput`
//!   language data) and `bracketMatching()`;
//! - no indent guides;
//! - a high-precedence `Enter` binding (`handleEnter`) that, with no completion to accept,
//!   runs `insertQueryEditorNewline(view, insertNewlineKeepIndent, databaseType)`
//!   (`lib/editor/queryEditorNewline.ts`): a bare newline after a finished top-level
//!   statement, otherwise a newline that keeps the current line's indentation;
//! - Shift+Enter: the `insertLineBelow` shortcut (its default binding);
//! - a `Prec.highest` `'` key binding (`handleSqlSingleQuote`, `lib/sql/sqlQuoteCaret.ts`):
//!   after a `'` it inserts one quote (or steps over a following one) instead of pairing.
//!
//! `scripts/gpui/editor-parity.mjs` records those behaviors from the real CodeMirror code into
//! `tests/fixtures/editor-parity.json`, which `tests/editor_parity.rs` replays.

use std::{ops::Range, rc::Rc};

use gpui_kit::component::input::{
    language_config::LanguageConfig, AutoClosingPair, BracketPair, EditorState, LanguageProvider, SyntaxContext,
    SyntaxContextProvider,
};
use gpui_kit::component::{Rope, RopeExt};
use gpui_kit::{Context, Window};

use crate::settings::editor::EditorSettingsView;

/// The editor settings that change editing behavior.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EditorBehavior {
    pub auto_close_brackets: bool,
    pub show_line_numbers: bool,
    pub word_wrap: bool,
}

/// The `EditorState` switches [`configure`] sets. gpui-base has no getters for most of
/// them, so they are kept as data that tests can check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StateOptions {
    pub indent_guides: bool,
    pub line_number: bool,
    pub soft_wrap: bool,
    pub auto_close: bool,
    pub folding: bool,
    pub smart_indent: bool,
}

impl EditorBehavior {
    pub fn from_settings(view: &EditorSettingsView) -> Self {
        Self {
            auto_close_brackets: view.auto_close_brackets(),
            show_line_numbers: view.show_line_numbers(),
            word_wrap: view.word_wrap(),
        }
    }

    /// `DEFAULT_EDITOR_SETTINGS`.
    pub fn defaults() -> Self {
        Self::from_settings(&EditorSettingsView::defaults())
    }

    pub fn state_options(&self) -> StateOptions {
        StateOptions {
            // QueryEditor.vue has no indent-guide extension.
            indent_guides: false,
            line_number: self.show_line_numbers,
            soft_wrap: self.word_wrap,
            auto_close: self.auto_close_brackets,
            folding: true,
            // No value reproduces CodeMirror's Enter (gpui-base copies the next line's deeper
            // indent and has no "finished statement" rule), so `SqlEditor` handles Enter itself
            // (`newline_insertion`). `false` keeps the remaining gpui-base paths (several
            // cursors, Shift+Enter) closest to `insertNewlineKeepIndent`: no extra level and no
            // `(|)` split.
            smart_indent: false,
        }
    }
}

/// Applies `b` to a new editor state.
pub fn configure(state: EditorState, b: &EditorBehavior) -> EditorState {
    let o = b.state_options();
    state
        .indent_guides(o.indent_guides)
        .line_number(o.line_number)
        .soft_wrap(o.soft_wrap)
        .auto_close(o.auto_close)
        .folding(o.folding)
        .smart_indent(o.smart_indent)
}

/// Applies the settings that can change at runtime (QueryEditor reconfigures the same
/// compartments when `EditorSettings` change).
pub fn apply(state: &mut EditorState, b: &EditorBehavior, window: &mut Window, cx: &mut Context<EditorState>) {
    let o = b.state_options();
    state.set_line_number(o.line_number, window, cx);
    state.set_soft_wrap(o.soft_wrap, window, cx);
    state.set_auto_close(o.auto_close, window, cx);
}

/// `@codemirror/lang-sql`'s `closeBrackets` language data (`["(", "[", "{", "'", '"', "`"]`)
/// with `@codemirror/autocomplete`'s default `before: ")]}:;>"`. CodeMirror pairs brackets in
/// any syntax context and declines a quote inside a string (`probablyInString`).
pub(crate) fn sql_language_config() -> LanguageConfig {
    let brackets = [("(", ")"), ("[", "]"), ("{", "}")];
    let pairs = brackets.iter().map(|(open, close)| AutoClosingPair::new(*open, *close)).chain(
        ["'", "\"", "`"].into_iter().map(|quote| AutoClosingPair::new(quote, quote).not_in([SyntaxContext::String])),
    );
    LanguageConfig::default()
        .brackets(brackets.iter().map(|(open, close)| BracketPair::new(*open, *close)))
        .auto_closing_pairs(pairs)
        .auto_close_before(")]}:;>")
}

// ---------------------------------------------------------------- language service

/// DBX's language service. gpui-base takes one per app (`set_language_provider`), and
/// gpui-component's is crate-private, so this replaces it:
/// - `sql` answers syntax context from lang-sql's tokenizer ([`SqlSyntaxContext`]).
///   gpui-component's tree-sitter context does not recognise tree-sitter-sequel's string
///   nodes, so quotes typed inside strings were paired.
/// - `text` and `json` keep gpui-component's editing defaults. Every other language gets
///   gpui-base defaults, without tree-sitter syntax context or Python's colon indent. The
///   GPUI app has no other code editor yet.
pub(crate) struct DbxLanguages;

impl LanguageProvider for DbxLanguages {
    fn config(&self, name: &str) -> Rc<LanguageConfig> {
        Rc::new(match name {
            "text" => LanguageConfig::default().brackets([]).auto_closing_pairs([]),
            "json" => LanguageConfig::default()
                .brackets([BracketPair::new("{", "}"), BracketPair::new("[", "]")])
                .auto_closing_pairs(
                    [AutoClosingPair::new("{", "}"), AutoClosingPair::new("[", "]"), AutoClosingPair::new("\"", "\"")]
                        .into_iter()
                        .map(|p| p.not_in([SyntaxContext::String, SyntaxContext::Comment])),
                ),
            _ => LanguageConfig::default(),
        })
    }

    fn syntax_context_provider(&self, name: &str) -> Option<Rc<dyn SyntaxContextProvider>> {
        (name == super::LANGUAGE).then(|| Rc::new(SqlSyntaxContext) as Rc<dyn SyntaxContextProvider>)
    }
}

/// String/comment/code context for SQL from [`super::fold::syntax_context_at`]. Costs a scan of
/// the text before `offset`; gpui-base asks only when a pairing character is typed or deleted.
pub struct SqlSyntaxContext;

impl SyntaxContextProvider for SqlSyntaxContext {
    fn context_at(&self, text: &Rope, offset: usize) -> SyntaxContext {
        let offset = offset.min(text.len());
        super::fold::syntax_context_at(&text.slice(0..offset).to_string())
    }
}

// ---------------------------------------------------------------- Enter

/// Start of the line holding `offset` (`doc.lineAt(offset).from`): `\n`, `\r\n` and a lone `\r`
/// all end a line. The rope counts rows by `\n`, so only a `\r` inside the row needs a look.
fn line_start_of(text: &Rope, offset: usize) -> usize {
    let row_start = text.line_start_offset(text.offset_to_point(offset).row);
    let before = text.slice(row_start..offset).to_string();
    before.rfind('\r').map_or(row_start, |i| row_start + i + 1)
}

/// End of the line holding `offset` (`doc.lineAt(offset).to`): before its line break.
fn line_end_of(text: &Rope, offset: usize) -> usize {
    let row_end = text.line_end_offset(text.offset_to_point(offset).row);
    let after = text.slice(offset..row_end).to_string();
    match after.find('\r') {
        Some(i) => offset + i,
        None => row_end,
    }
}

/// The line break a new line takes in this document: the one that ends the line holding
/// `offset` (CodeMirror's text always has `"\n"`; a `\r\n` or `\r` document keeps its own).
fn line_break_at(text: &Rope, offset: usize) -> &'static str {
    let end = line_end_of(text, offset);
    match (text.char_at(end), text.char_at(end + 1)) {
        (Some('\r'), Some('\n')) => "\r\n",
        (Some('\r'), _) => "\r",
        (Some(_), _) => "\n",
        // The last line: the break before it, so a `\n` typed after a lone `\r` does not join it
        // into one `\r\n` break (CodeMirror's document has normalized both to `\n`).
        (None, _) => {
            let start = line_start_of(text, offset);
            let before = |back: usize| start.checked_sub(back).and_then(|i| text.char_at(i));
            match (before(2), before(1)) {
                (Some('\r'), Some('\n')) => "\r\n",
                (_, Some('\r')) => "\r",
                _ => "\n",
            }
        }
    }
}

/// Leading whitespace of the line holding `offset` (`/^\s*/` on the line text).
fn line_indent(text: &Rope, offset: usize) -> String {
    let start = line_start_of(text, offset);
    let end = line_end_of(text, offset);
    text.slice(start..end).to_string().chars().take_while(|c| c.is_whitespace()).collect()
}

/// The text QueryEditor's Enter inserts in place of `selection` (one selection).
///
/// `insertQueryEditorNewline` with no database type: a bare `"\n"` when the caret (collapsed)
/// directly follows a `;` that finishes a top-level statement, otherwise CodeMirror's
/// `insertNewlineKeepIndent`: `"\n"` plus the leading whitespace of the line holding
/// `selection.start`. Reads only the caret's line, and the text before it after a `;`.
pub fn newline_insertion(text: &Rope, selection: Range<usize>) -> String {
    if selection.is_empty() && starts_next_statement_at_column_zero(text, selection.start) {
        return line_break_at(text, selection.start).into();
    }
    format!("{}{}", line_break_at(text, selection.start), line_indent(text, selection.start))
}

/// [`newline_insertion`] for the connection's database type (`insertQueryEditorNewline(view,
/// insertNewlineKeepIndent, props.databaseType)`).
pub fn newline_insertion_for(
    text: &Rope,
    selection: Range<usize>,
    database_type: Option<dbx_core::models::connection::DatabaseType>,
) -> String {
    if selection.is_empty() && starts_next_statement_at_column_zero_for(text, selection.start, database_type) {
        return line_break_at(text, selection.start).into();
    }
    format!("{}{}", line_break_at(text, selection.start), line_indent(text, selection.start))
}

/// `shouldStartNextSqlStatementAtColumnZero(state, databaseType)` (`lib/editor/queryEditorNewline.ts:27`).
///
/// SQL Server's routine batch rule (`sqlServerBatchStartsRoutine`) is ported. The splitter's
/// per-type rules (MySQL routines and `DELIMITER`, Oracle PL/SQL, `GO` batches) are the
/// database-type-less splitter until P2.4's `query::rules::statement_ranges` lands
/// (`docs/gpui/parity-gaps.md`, "Editor", "Dialect").
pub fn starts_next_statement_at_column_zero_for(
    text: &Rope,
    cursor: usize,
    database_type: Option<dbx_core::models::connection::DatabaseType>,
) -> bool {
    if database_type == Some(dbx_core::models::connection::DatabaseType::SqlServer) {
        let line_start = line_start_of(text, cursor);
        let line = text.slice(line_start..cursor).to_string();
        let before = line.trim_end_matches([' ', '\t']);
        if before.ends_with(';') {
            let terminator = line_start + before.len() - 1;
            if sql_server_batch_starts_routine(&text.slice(0..terminator + 1).to_string()) {
                return false;
            }
        }
    }
    starts_next_statement_at_column_zero(text, cursor)
}

/// `sqlServerBatchStartsRoutine`: the text after the last `GO` line, without leading whitespace
/// and comments, starts a `CREATE [OR ALTER] | ALTER` `PROC[EDURE] | FUNCTION | TRIGGER`.
pub fn sql_server_batch_starts_routine(sql: &str) -> bool {
    use std::sync::OnceLock;
    static GO_LINE: OnceLock<regex::Regex> = OnceLock::new();
    static LEADING: OnceLock<regex::Regex> = OnceLock::new();
    static ROUTINE: OnceLock<regex::Regex> = OnceLock::new();
    let go_line = GO_LINE
        .get_or_init(|| regex::Regex::new(r"(?im)^[ \t]*GO(?:[ \t]+\d+)?[ \t]*(?:\r\n|\r|\n|$)").expect("GO regex"));
    let leading = LEADING.get_or_init(|| {
        regex::Regex::new(r"^(?:\s|--[^\r\n]*(?:\r\n|\r|\n|$)|/\*[\s\S]*?\*/)+").expect("leading regex")
    });
    let routine = ROUTINE.get_or_init(|| {
        regex::Regex::new(r"(?i)^(?:CREATE(?:\s+OR\s+ALTER)?|ALTER)\s+(?:PROC(?:EDURE)?|FUNCTION|TRIGGER)\b")
            .expect("routine regex")
    });
    let batch_start = go_line.find_iter(sql).last().map_or(0, |m| m.end());
    let batch = leading.replace(&sql[batch_start..], "");
    routine.is_match(&batch)
}

/// QueryEditor's `insertLineBelow` (Shift+Enter): `(insert at, text)`. A newline plus the
/// caret line's indentation, at the end of that line; the caret goes to the end of it.
pub fn line_below_insertion(text: &Rope, caret: usize) -> (usize, String) {
    (line_end_of(text, caret), format!("{}{}", line_break_at(text, caret), line_indent(text, caret)))
}

/// QueryEditor's `handleSqlSingleQuote` decision for a typed `'` at a collapsed caret
/// (`resolveSqlSingleQuoteKeyAction`, `lib/sql/sqlQuoteCaret.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SingleQuoteAction {
    /// Not handled: the quote goes through normal input (pairing, skip-over).
    Pass,
    /// Between two quotes: move over the closing one.
    SkipClosingQuote,
    /// After a quote: insert one `'` without pairing (`'it'` + `'` gives `'it''`).
    InsertEscapedQuote,
}

pub fn single_quote_action(text: &Rope, caret: usize, auto_close_brackets: bool) -> SingleQuoteAction {
    if !auto_close_brackets {
        return SingleQuoteAction::Pass;
    }
    let previous = caret.checked_sub(1).and_then(|i| text.char_at(i));
    let next = text.char_at(caret);
    match (previous, next) {
        (Some('\''), Some('\'')) => SingleQuoteAction::SkipClosingQuote,
        (Some('\''), _) => SingleQuoteAction::InsertEscapedQuote,
        _ => SingleQuoteAction::Pass,
    }
}

/// `shouldStartNextSqlStatementAtColumnZero(state, undefined)`.
pub fn starts_next_statement_at_column_zero(text: &Rope, cursor: usize) -> bool {
    // trailingStatementTerminator: /;[ \t]*$/ on the line up to the caret.
    let line_start = line_start_of(text, cursor);
    let line = text.slice(line_start..cursor).to_string();
    let before = line.trim_end_matches([' ', '\t']);
    if !before.ends_with(';') {
        return false;
    }
    let terminator = line_start + before.len() - 1;

    // Append a complete sentinel statement and let the splitter decide whether the `;` closes
    // a top-level statement.
    let through = text.slice(0..terminator + 1).to_string();
    let sentinel_start = through.len() + 1;
    let with_sentinel = format!("{through}\nSELECT 1;");
    let ranges = split_statement_ranges(&with_sentinel);
    let Some(index) = ranges.iter().position(|r| r.start == sentinel_start) else { return false };
    if index == 0 {
        return false;
    }
    let previous = &ranges[index - 1];
    previous.end == terminator + 1 || trailing_delimiter_position(&with_sentinel, previous.end) == Some(terminator)
}

/// `trailingStatementDelimiterPosition` (`lib/sql/statementDelimiter.ts`).
fn trailing_delimiter_position(source: &str, range_to: usize) -> Option<usize> {
    let bytes = source.as_bytes();
    let mut pos = range_to;
    let mut line_breaks = 0;
    while pos < bytes.len() {
        let c = bytes[pos];
        if !c.is_ascii_whitespace() {
            break;
        }
        if c == b'\n' || (c == b'\r' && bytes.get(pos + 1) != Some(&b'\n')) {
            line_breaks += 1;
            if line_breaks > 1 {
                return None;
            }
        }
        pos += 1;
    }
    (bytes.get(pos) == Some(&b';')).then_some(pos)
}

// ---------------------------------------------------------------- statement splitter

#[derive(Clone, Copy, PartialEq, Eq)]
enum Quote {
    None,
    Single,
    Double,
    Backtick,
    Bracket,
    Dollar,
}

/// `splitSqlStatementRanges(sql, undefined)` from `lib/sql/sqlStatementRanges.ts`: top-level
/// statement ranges (`from..to`, trailing `;` and whitespace excluded). With no database type
/// there are no routine/PL-SQL/GO/DELIMITER rules: `;` splits outside quotes (`'` `"` `` ` ``
/// `[...]` `$tag$`), `--`/`#` line comments and block comments. Also what it returns for
/// `elasticsearch` once the REST-request split found nothing.
pub(crate) fn split_statement_ranges(sql: &str) -> Vec<Range<usize>> {
    let s = sql.as_bytes();
    let len = s.len();
    let mut out = Vec::new();
    let mut start: Option<usize> = None;
    let mut end = 0usize;
    let mut pending_hint: Option<usize> = None;
    let mut state = Quote::None;
    let mut dollar_tag: &[u8] = &[];
    let mut i = 0;

    let flush =
        |start: &mut Option<usize>, end: usize, pending_hint: &mut Option<usize>, out: &mut Vec<Range<usize>>| {
            if let Some(from) = start.take() {
                let mut to = end;
                while to > from && matches!(s[to - 1], b' ' | b'\t' | b'\r' | b'\n') {
                    to -= 1;
                }
                if to > from {
                    out.push(from..to);
                }
            }
            *pending_hint = None;
        };
    let mark = |pos: usize, start: &mut Option<usize>, end: &mut usize, pending_hint: &mut Option<usize>| {
        if start.is_none() {
            *start = Some(pending_hint.take().unwrap_or(pos));
        }
        *end = pos + 1;
    };

    while i < len {
        let ch = s[i];
        let next = s.get(i + 1).copied();
        match state {
            Quote::Dollar => {
                if ch == b'$' && s[i + 1..].starts_with(dollar_tag) && s.get(i + 1 + dollar_tag.len()) == Some(&b'$') {
                    let close = dollar_tag.len() + 2;
                    mark(i + close - 1, &mut start, &mut end, &mut pending_hint);
                    i += close;
                    state = Quote::None;
                    continue;
                }
                mark(i, &mut start, &mut end, &mut pending_hint);
                i += 1;
                continue;
            }
            Quote::Single | Quote::Double | Quote::Backtick => {
                mark(i, &mut start, &mut end, &mut pending_hint);
                let quote = match state {
                    Quote::Single => b'\'',
                    Quote::Double => b'"',
                    _ => b'`',
                };
                if ch == quote {
                    if next == Some(quote) {
                        i += 2;
                        continue;
                    }
                    state = Quote::None;
                }
                i += 1;
                continue;
            }
            Quote::Bracket => {
                mark(i, &mut start, &mut end, &mut pending_hint);
                if ch == b']' {
                    state = Quote::None;
                }
                i += 1;
                continue;
            }
            Quote::None => {}
        }

        if (ch == b'-' && next == Some(b'-')) || (ch == b'#' && !is_mybatis_parameter(sql, i)) {
            i = sql[i..].find(['\n', '\r']).map_or(len, |n| i + n + 1);
            continue;
        }
        if ch == b'/' && next == Some(b'*') {
            if start.is_none() && pending_hint.is_none() && matches!(s.get(i + 2), Some(b'+' | b'@' | b'&')) {
                pending_hint = Some(i);
            }
            i = sql[i + 2..].find("*/").map_or(len, |n| i + 2 + n + 2);
            continue;
        }
        let quote = match ch {
            b'\'' => Quote::Single,
            b'"' => Quote::Double,
            b'`' => Quote::Backtick,
            b'[' => Quote::Bracket,
            _ => Quote::None,
        };
        if quote != Quote::None {
            mark(i, &mut start, &mut end, &mut pending_hint);
            state = quote;
            i += 1;
            continue;
        }
        if ch == b'$' {
            let tag_len = s[i + 1..].iter().take_while(|c| c.is_ascii_alphanumeric() || **c == b'_').count();
            if s.get(i + 1 + tag_len) == Some(&b'$') {
                mark(i, &mut start, &mut end, &mut pending_hint);
                dollar_tag = &s[i + 1..i + 1 + tag_len];
                i += tag_len + 2;
                state = Quote::Dollar;
                continue;
            }
        }
        if ch == b';' {
            flush(&mut start, end, &mut pending_hint, &mut out);
            i += 1;
            continue;
        }
        if !matches!(ch, b' ' | b'\t' | b'\r' | b'\n') {
            mark(i, &mut start, &mut end, &mut pending_hint);
        }
        i += 1;
    }
    flush(&mut start, end, &mut pending_hint, &mut out);
    out
}

/// `readSqlBracedParameterAt(sql, pos)?.syntax === "mybatis"`: `#{name}` or `#{a.b}`.
fn is_mybatis_parameter(sql: &str, pos: usize) -> bool {
    let rest = &sql[pos..];
    let Some(body) = rest.strip_prefix("#{") else { return false };
    let Some(close) = body.find('}') else { return false };
    body[..close].trim().split('.').all(|part| {
        let mut chars = part.chars();
        chars.next().is_some_and(|c| c.is_alphabetic() || c == '_') && chars.all(|c| c.is_alphanumeric() || c == '_')
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splitter_ignores_quoted_and_commented_semicolons() {
        let sql = "SELECT ';' ; -- a;\nSELECT \"x;\" /* ; */; SELECT $$a;b$$;  ";
        let ranges: Vec<&str> = split_statement_ranges(sql).into_iter().map(|r| &sql[r]).collect();
        // Comments are not statement content, so a range ends before a trailing one.
        assert_eq!(ranges, ["SELECT ';'", "SELECT \"x;\"", "SELECT $$a;b$$"]);
    }

    #[test]
    fn mybatis_parameter_is_not_a_comment() {
        let sql = "SELECT #{id}; # note;\nSELECT 2";
        let ranges: Vec<&str> = split_statement_ranges(sql).into_iter().map(|r| &sql[r]).collect();
        assert_eq!(ranges, ["SELECT #{id}", "SELECT 2"]);
    }

    #[test]
    fn newline_after_finished_statement_starts_at_column_zero() {
        let rope = |s: &str| Rope::from(s);
        assert_eq!(newline_insertion(&rope("  SELECT 1;"), 11..11), "\n");
        assert_eq!(newline_insertion(&rope("  SELECT 1"), 10..10), "\n  ");
        assert_eq!(newline_insertion(&rope("  SELECT ';'"), 12..12), "\n  ");
        // A selection is replaced and keeps the start line's indent.
        assert_eq!(newline_insertion(&rope("  SELECT 1;"), 3..11), "\n  ");
        assert_eq!(newline_insertion(&rope("SELECT 1;\n    x"), 12..12), "\n    ");
    }

    #[test]
    fn line_below_goes_to_the_end_of_the_caret_line() {
        assert_eq!(line_below_insertion(&Rope::from("  a b\n c"), 3), (5, "\n  ".to_string()));
        assert_eq!(line_below_insertion(&Rope::from("a\n    b"), 7), (7, "\n    ".to_string()));
    }

    #[test]
    fn single_quote_action_follows_sql_quote_caret() {
        let text = Rope::from("'it' '' x");
        assert_eq!(single_quote_action(&text, 4, true), SingleQuoteAction::InsertEscapedQuote);
        assert_eq!(single_quote_action(&text, 6, true), SingleQuoteAction::SkipClosingQuote);
        assert_eq!(single_quote_action(&text, 9, true), SingleQuoteAction::Pass);
        assert_eq!(single_quote_action(&text, 4, false), SingleQuoteAction::Pass);
    }

    #[test]
    fn sql_syntax_context_reads_lang_sql_strings() {
        let provider = SqlSyntaxContext;
        let text = Rope::from("SELECT 'ab  cd' -- x");
        assert_eq!(provider.context_at(&text, 11), SyntaxContext::String);
        assert_eq!(provider.context_at(&text, 15), SyntaxContext::Code);
        assert_eq!(provider.context_at(&text, 20), SyntaxContext::Comment);
    }

    #[test]
    fn language_config_mirrors_close_brackets() {
        let config = sql_language_config();
        assert_eq!(config.auto_close_before.as_ref(), ")]}:;>");
        let pairs = config.auto_closing_pairs.expect("explicit pairs");
        let opens: Vec<&str> = pairs.iter().map(|p| p.open.as_ref()).collect();
        assert_eq!(opens, ["(", "[", "{", "'", "\"", "`"]);
    }
}
