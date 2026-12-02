//! Redis command syntax diagnostics for the query editor (`lib/redis/redisSyntaxDiagnostics.ts`, `RSD:1-125`):
//! one command per line, checked for an unclosed quote, an unknown command, the wrong number of arguments, a blocked
//! command and a command that asks for confirmation. Columns are 1-based character columns (R10). The messages are
//! Vue's, the em dash of the "Dangerous" line included.

use std::ops::Range;

use super::command_table::resolve_command_spec;
use super::completion::tokenizer::tokenize_redis_line;
use super::safety::Safety;
use crate::query::rules::js_trim;
use crate::redis::safety::is_js_space;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiagSeverity {
    Error,
    Warning,
}

#[derive(Clone, PartialEq, Eq)]
pub struct RedisDiagnostic {
    /// 1-based line.
    pub line: usize,
    pub start_column: usize,
    pub end_column: usize,
    pub message: String,
    pub severity: DiagSeverity,
}

/// The message names the typed command: its length only.
impl std::fmt::Debug for RedisDiagnostic {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RedisDiagnostic")
            .field("line", &self.line)
            .field("start_column", &self.start_column)
            .field("end_column", &self.end_column)
            .field("message_len", &self.message.len())
            .field("severity", &self.severity)
            .finish()
    }
}

fn arity_satisfied(arity: i32, token_count: usize) -> bool {
    let count = token_count as i64;
    let arity = i64::from(arity);
    if arity > 0 {
        count == arity
    } else if arity < 0 {
        count >= -arity
    } else {
        true
    }
}

/// `describeArity` of the diagnostics (`RSD:22-26`; the menu's wording for 0 differs).
fn describe_arity(arity: i32) -> String {
    let arity = i64::from(arity);
    let plural = |n: i64| if n == 1 { "" } else { "s" };
    if arity > 0 {
        format!("exactly {} argument{}", arity - 1, plural(arity - 1))
    } else if arity < 0 {
        format!("at least {} argument{}", -arity - 1, plural(-arity - 1))
    } else {
        "any number of arguments".to_string()
    }
}

/// `source.split(/\r?\n/)`: a `\r` right before a `\n` goes with the break; one anywhere else stays.
fn split_lines(source: &str) -> Vec<&str> {
    let mut lines: Vec<&str> = source.split('\n').collect();
    let last = lines.len() - 1;
    for line in &mut lines[..last] {
        *line = line.strip_suffix('\r').unwrap_or(line);
    }
    lines
}

fn is_comment(line: &str) -> bool {
    let rest = line.trim_start_matches(is_js_space);
    rest.starts_with('#') || rest.starts_with("--")
}

/// `buildRedisSyntaxDiagnostics`.
pub fn build_syntax_diagnostics(source: &str) -> Vec<RedisDiagnostic> {
    let mut diagnostics = Vec::new();
    for (index, raw) in split_lines(source).into_iter().enumerate() {
        let line = index + 1;
        if raw.is_empty() || js_trim(raw).is_empty() || is_comment(raw) {
            continue;
        }
        let tokenized = tokenize_redis_line(raw);
        let mark = |start_column: usize, end_column: usize, message: String, severity| RedisDiagnostic {
            line,
            start_column,
            end_column,
            message,
            severity,
        };
        if tokenized.unclosed_quote {
            let start = tokenized.unclosed_quote_start.unwrap_or(1);
            diagnostics.push(mark(
                start,
                raw.chars().count().max(start),
                "Unclosed quote".to_string(),
                DiagSeverity::Error,
            ));
            // Further checks are unreliable without a clean parse.
            continue;
        }
        let argv = tokenized.argv;
        let Some(command) = argv.first() else { continue };
        let upper: Vec<String> = argv.iter().map(|token| token.value.to_uppercase()).collect();
        let Some(spec) = resolve_command_spec(&upper) else {
            diagnostics.push(mark(
                command.start_column,
                command.end_column,
                format!("Unknown command '{}'", command.value),
                DiagSeverity::Error,
            ));
            continue;
        };
        if !arity_satisfied(spec.arity, argv.len()) {
            diagnostics.push(mark(
                command.start_column,
                command.end_column,
                format!(
                    "Wrong number of arguments for '{}': expected {}, got {}",
                    command.value,
                    describe_arity(spec.arity),
                    argv.len() - 1
                ),
                DiagSeverity::Error,
            ));
            // The arity error is clearer than a safety mark on the same token.
            continue;
        }
        match spec.safety {
            Safety::Blocked => diagnostics.push(mark(
                command.start_column,
                command.end_column,
                format!("Blocked command '{}'", command.value),
                DiagSeverity::Error,
            )),
            Safety::Confirm => diagnostics.push(mark(
                command.start_column,
                command.end_column,
                format!("Dangerous command '{}' \u{2014} confirmation recommended", command.value),
                DiagSeverity::Warning,
            )),
            Safety::Allowed | Safety::Write => {}
        }
    }
    diagnostics
}

/// `shouldRunRedisDiagnostics` (`RSD:114-124`): not while the command name of the cursor line is still being typed.
/// `cursor` is a character offset.
pub fn should_run_diagnostics(source: &str, cursor: usize) -> bool {
    if js_trim(source).is_empty() {
        return false;
    }
    let upto: Vec<char> = source.chars().take(cursor).collect();
    let line_start = upto.iter().rposition(|&ch| ch == '\n').map_or(0, |at| at + 1);
    let line_text: String = upto[line_start..].iter().collect();
    let trimmed = line_text.trim_start_matches(is_js_space);
    // Only whitespace and a first token with no separating whitespace yet: still typing the command name.
    if !trimmed.is_empty() && !trimmed.chars().any(is_js_space) {
        return false;
    }
    true
}

/// The line starts and texts of a source, split as Vue splits (`/\r?\n/`) with real byte offsets (Vue's `len + 1` per
/// line drifts on `\r\n`, which a CodeMirror document never contains).
pub struct LineTable<'a> {
    lines: Vec<(usize, &'a str)>,
}

impl<'a> LineTable<'a> {
    pub fn new(source: &'a str) -> Self {
        let mut lines = Vec::new();
        let mut start = 0;
        for line in split_lines(source) {
            lines.push((start, line));
            start += line.len();
            start += if source[start..].starts_with("\r\n") { 2 } else { 1 };
        }
        LineTable { lines }
    }

    /// `sqlTextSpanToOffsetRange` (`diagnostics.ts:361-376`) for a one-line span, as byte offsets:
    /// `from = line start + (start column - 1)`, `to = min(line start + max(end column, start column), line end)`. The
    /// span reaches one character past a token, as Vue. `None` when the line does not exist, the start column is 0 or
    /// the range is empty.
    pub fn range(&self, d: &RedisDiagnostic) -> Option<Range<usize>> {
        if d.line == 0 || d.start_column == 0 {
            return None;
        }
        let &(line_start, text) = self.lines.get(d.line - 1)?;
        let byte_at = |column: usize| line_start + super::completion::char_to_byte(text, column);
        let from = byte_at(d.start_column - 1);
        let to = byte_at(d.end_column.max(d.start_column));
        (to > from).then_some(from..to)
    }
}

/// One diagnostic's range ([`LineTable::range`]).
pub fn diagnostic_byte_range(source: &str, d: &RedisDiagnostic) -> Option<Range<usize>> {
    LineTable::new(source).range(d)
}
