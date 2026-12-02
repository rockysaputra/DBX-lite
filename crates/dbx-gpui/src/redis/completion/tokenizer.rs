//! `lib/redis/redisCommandTokenizer.ts` (RTK:1-79): one Redis command line into arguments with the backend's quoting
//! and escape rules. Columns are 1-based character columns (R10: Vue's are UTF-16 units, the same for every BMP
//! character; an astral character is one column here and two there).

use crate::redis::safety::is_js_space;

#[derive(Clone, PartialEq, Eq)]
pub struct ArgvToken {
    pub value: String,
    pub start_column: usize,
    pub end_column: usize,
}

impl std::fmt::Debug for ArgvToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ArgvToken")
            .field("value_len", &self.value.len())
            .field("start_column", &self.start_column)
            .field("end_column", &self.end_column)
            .finish()
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct ArgvResult {
    pub argv: Vec<ArgvToken>,
    pub unclosed_quote: bool,
    /// Set only with `unclosed_quote`: the column of the quote left open.
    pub unclosed_quote_start: Option<usize>,
}

impl std::fmt::Debug for ArgvResult {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ArgvResult")
            .field("argv", &self.argv)
            .field("unclosed_quote", &self.unclosed_quote)
            .field("unclosed_quote_start", &self.unclosed_quote_start)
            .finish()
    }
}

fn escaped_character(ch: char) -> char {
    match ch {
        'n' => '\n',
        'r' => '\r',
        't' => '\t',
        other => other,
    }
}

/// `tokenizeRedisLine`: trailing whitespace and then trailing `;` are ignored; `\n \r \t` escapes; a quote runs to its
/// partner (whitespace inside is kept); a trailing lone backslash is kept.
pub fn tokenize_redis_line(line: &str) -> ArgvResult {
    let chars: Vec<char> = line.chars().collect();
    let mut end = chars.len();
    while end > 0 && is_js_space(chars[end - 1]) {
        end -= 1;
    }
    while end > 0 && chars[end - 1] == ';' {
        end -= 1;
    }

    let mut argv = Vec::new();
    let mut value = String::new();
    let mut start_column: Option<usize> = None;
    let mut quote: Option<char> = None;
    let mut unclosed_quote_start: Option<usize> = None;
    let mut escaping = false;

    let push_token = |argv: &mut Vec<ArgvToken>, value: &mut String, start: &mut Option<usize>, end_column: usize| {
        if let Some(start_column) = *start {
            argv.push(ArgvToken { value: std::mem::take(value), start_column, end_column });
        }
        value.clear();
        *start = None;
    };

    for (index, &character) in chars.iter().enumerate().take(end) {
        if start_column.is_none() {
            if is_js_space(character) {
                continue;
            }
            start_column = Some(index + 1);
        }
        if escaping {
            value.push(escaped_character(character));
            escaping = false;
            continue;
        }
        if character == '\\' {
            escaping = true;
            continue;
        }
        if let Some(open) = quote {
            if character == open {
                quote = None;
            } else {
                value.push(character);
            }
            continue;
        }
        if character == '"' || character == '\'' {
            quote = Some(character);
            unclosed_quote_start = Some(index + 1);
            continue;
        }
        if is_js_space(character) {
            push_token(&mut argv, &mut value, &mut start_column, index + 1);
            continue;
        }
        value.push(character);
    }

    if escaping {
        value.push('\\');
    }
    if quote.is_some() {
        push_token(&mut argv, &mut value, &mut start_column, end + 1);
        return ArgvResult { argv, unclosed_quote: true, unclosed_quote_start };
    }
    push_token(&mut argv, &mut value, &mut start_column, end + 1);
    ArgvResult { argv, unclosed_quote: false, unclosed_quote_start: None }
}
