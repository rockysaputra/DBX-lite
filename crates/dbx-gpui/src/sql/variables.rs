//! `@set name = value;` expansion: a port of `lib/sql/sqlVariables.ts`.
//!
//! Declarations are stripped and every `${name}` / `@name` reference with a declaration is
//! replaced by the declared value verbatim. It runs before the parameter dialog
//! ([`super::parameters`]); unresolved references stay for the dialog. Offsets are UTF-16 code
//! units, as in Vue.

use std::collections::HashMap;

use dbx_core::models::connection::DatabaseType;

use super::parameters::{is_name_char, is_name_start, is_space, js_trim};

/// `SqlVariableExpansion`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VariableExpansion {
    pub sql: String,
    pub expanded: bool,
}

struct Declaration {
    name: String,
    value: String,
    start: usize,
    end: usize,
}

const NONE: u16 = 0xFFFF;

fn c(s: &[u16], i: usize) -> u16 {
    s.get(i).copied().unwrap_or(NONE)
}

const fn ch(b: u8) -> u16 {
    b as u16
}

fn text(s: &[u16], from: usize, to: usize) -> String {
    let (from, to) = (from.min(s.len()), to.min(s.len()));
    if from >= to {
        return String::new();
    }
    String::from_utf16_lossy(&s[from..to])
}

/// `expandSqlVariables(sql, { declarationSql, databaseType })`. `declaration_sql` supplies the
/// document prefix of a statement run on its own.
pub fn expand_variables_with(sql: &str, declaration_sql: Option<&str>, db: Option<DatabaseType>) -> VariableExpansion {
    let db = db.map(DatabaseType::as_str);
    let target: Vec<u16> = sql.encode_utf16().collect();
    let context: Vec<u16> = match declaration_sql {
        Some(declaration) => declaration.encode_utf16().collect(),
        None => target.clone(),
    };
    let declarations = collect_declarations(&context, db);
    if declarations.is_empty() {
        return VariableExpansion { sql: sql.to_string(), expanded: false };
    }
    let mut values: HashMap<String, String> = HashMap::new();
    for declaration in &declarations {
        values.insert(declaration.name.to_lowercase(), declaration.value.clone());
    }
    // Only declarations inside the target are removed; the surrounding document is context.
    let target_declarations = if context == target { declarations } else { collect_declarations(&target, db) };
    let mut result = target.clone();
    for declaration in target_declarations.iter().rev() {
        result = strip_declaration(&result, declaration.start, declaration.end);
    }
    let result = replace_references(&result, &values, db);
    let expanded = result != target;
    VariableExpansion { sql: String::from_utf16_lossy(&result), expanded }
}

/// The brief's `expand_variables`: the expanded SQL of `sql` alone.
pub fn expand_variables(sql: &str, db: Option<DatabaseType>) -> Result<String, String> {
    Ok(expand_variables_with(sql, None, db).sql)
}

fn collect_declarations(s: &[u16], db: Option<&str>) -> Vec<Declaration> {
    let mut declarations = Vec::new();
    let mut i = 0;
    let mut dollar_end: Option<Vec<u16>> = None;
    let mut statement_start = true;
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
        if is_space(u) {
            i += 1;
            continue;
        }
        if u == ch(b'\'') || u == ch(b'"') || u == ch(b'`') {
            statement_start = false;
            i = skip_quoted(s, i, u);
            continue;
        }
        if u == ch(b'[') {
            statement_start = false;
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
                statement_start = false;
                i += marker.len();
                dollar_end = Some(marker);
                continue;
            }
        }
        if u == ch(b'@') && statement_start && matches_word(s, i + 1, "set") {
            if let Some(declaration) = read_declaration(s, i, db) {
                i = declaration.end;
                declarations.push(declaration);
                statement_start = true;
                continue;
            }
        }
        if u == ch(b';') {
            statement_start = true;
            i += 1;
            continue;
        }
        statement_start = false;
        i += 1;
    }
    declarations
}

fn read_declaration(s: &[u16], start: usize, db: Option<&str>) -> Option<Declaration> {
    let mut i = skip_inline_whitespace(s, start + 1 + "set".len());
    let name = read_variable_name(s, i);
    if name.is_empty() {
        return None;
    }
    i += name.encode_utf16().count();
    i = skip_inline_whitespace(s, i);
    if c(s, i) != ch(b'=') {
        return None;
    }
    i = skip_inline_whitespace(s, i + 1);
    let value_start = i;
    let value_end = read_value_end(s, i, db);
    let value = js_trim(&text(s, value_start, value_end)).to_string();
    if value.is_empty() {
        return None;
    }
    let mut end = value_end;
    if c(s, end) == ch(b';') {
        end += 1;
    }
    Some(Declaration { name, value, start, end })
}

fn read_value_end(s: &[u16], start: usize, db: Option<&str>) -> usize {
    let postgres = db == Some("postgres");
    let mut i = start;
    let mut depth = 0usize;
    let mut bracket_depth = 0usize;
    while i < s.len() {
        let u = s[i];
        let next = c(s, i + 1);
        if u == ch(b'\'') || u == ch(b'"') || u == ch(b'`') {
            i = skip_quoted(s, i, u);
            continue;
        }
        if u == ch(b'[') {
            if postgres {
                bracket_depth += 1;
                i += 1;
                continue;
            }
            i = skip_bracket_identifier(s, i, db);
            continue;
        }
        if postgres && u == ch(b']') {
            bracket_depth = bracket_depth.saturating_sub(1);
        }
        if u == ch(b'-') && next == ch(b'-') {
            return i;
        }
        if u == ch(b'/') && next == ch(b'*') {
            return i;
        }
        if u == ch(b'$') {
            if let Some(marker) = read_dollar_quote_marker(s, i) {
                i = index_of(s, &marker, i + marker.len()).map_or(s.len(), |end| end + marker.len());
                continue;
            }
        }
        if u == ch(b'(') {
            depth += 1;
        } else if u == ch(b')') {
            depth = depth.saturating_sub(1);
        } else if (u == ch(b';') || u == ch(b'\n')) && depth == 0 && bracket_depth == 0 {
            return i;
        }
        i += 1;
    }
    s.len()
}

fn replace_references(s: &[u16], values: &HashMap<String, String>, db: Option<&str>) -> Vec<u16> {
    let mut result: Vec<u16> = Vec::with_capacity(s.len());
    let mut i = 0;
    let mut dollar_end: Option<Vec<u16>> = None;
    while i < s.len() {
        if let Some(marker) = dollar_end.take() {
            let stop = index_of(s, &marker, i).map_or(s.len(), |end| end + marker.len());
            result.extend_from_slice(&s[i..stop]);
            i = stop;
            continue;
        }
        let u = s[i];
        let next = c(s, i + 1);
        let skipped = if u == ch(b'\'') || u == ch(b'"') || u == ch(b'`') {
            Some(skip_quoted(s, i, u))
        } else if u == ch(b'[') {
            Some(skip_bracket_identifier(s, i, db))
        } else if u == ch(b'-') && next == ch(b'-') {
            Some(skip_line(s, i + 2))
        } else if u == ch(b'/') && next == ch(b'*') {
            Some(skip_block_comment(s, i + 2))
        } else {
            None
        };
        if let Some(end) = skipped {
            result.extend_from_slice(&s[i..end]);
            i = end;
            continue;
        }
        if u == ch(b'$') {
            if let Some(marker) = read_dollar_quote_marker(s, i) {
                result.extend_from_slice(&marker);
                i += marker.len();
                dollar_end = Some(marker);
                continue;
            }
            if next == ch(b'{') {
                let name = read_variable_name(s, i + 2);
                let end = i + 2 + name.encode_utf16().count();
                if !name.is_empty() && c(s, end) == ch(b'}') {
                    if let Some(value) = values.get(&name.to_lowercase()) {
                        result.extend(value.encode_utf16());
                        i = end + 1;
                        continue;
                    }
                }
            }
        }
        if u == ch(b'@') && next != ch(b'@') && (i == 0 || s[i - 1] != ch(b'@')) {
            let name = read_variable_name(s, i + 1);
            if !name.is_empty() {
                if let Some(value) = values.get(&name.to_lowercase()) {
                    result.extend(value.encode_utf16());
                    i += 1 + name.encode_utf16().count();
                    continue;
                }
            }
        }
        result.push(u);
        i += 1;
    }
    result
}

/// Removes a declaration span and the blank line it leaves behind.
fn strip_declaration(s: &[u16], start: usize, end: usize) -> Vec<u16> {
    let inline_space = |u: u16| u == ch(b' ') || u == ch(b'\t') || u == ch(b'\r');
    let mut line_start = start;
    while line_start > 0 && s[line_start - 1] != ch(b'\n') {
        if !inline_space(s[line_start - 1]) {
            break;
        }
        line_start -= 1;
    }
    let trimmable_start = if line_start == 0 || s[line_start - 1] == ch(b'\n') { line_start } else { start };
    let mut line_end = end;
    while line_end < s.len() && inline_space(s[line_end]) {
        line_end += 1;
    }
    if trimmable_start == line_start && c(s, line_end) == ch(b'\n') {
        line_end += 1;
    }
    let mut out = s[..trimmable_start].to_vec();
    out.extend_from_slice(&s[line_end.min(s.len())..]);
    out
}

/// `matchesWord` of sqlVariables.ts: only the following character is checked.
fn matches_word(s: &[u16], start: usize, word: &str) -> bool {
    let end = (start + word.len()).min(s.len());
    if start >= end {
        return false;
    }
    let slice = String::from_utf16_lossy(&s[start..end]).to_lowercase();
    slice == word && !is_name_char(c(s, start + word.len()))
}

fn read_variable_name(s: &[u16], start: usize) -> String {
    if !is_name_start(c(s, start)) {
        return String::new();
    }
    let mut i = start + 1;
    while i < s.len() && is_name_char(s[i]) {
        i += 1;
    }
    text(s, start, i)
}

fn skip_inline_whitespace(s: &[u16], start: usize) -> usize {
    let mut i = start;
    while i < s.len() && (s[i] == ch(b' ') || s[i] == ch(b'\t') || s[i] == ch(b'\r')) {
        i += 1;
    }
    i
}

fn index_of(s: &[u16], needle: &[u16], from: usize) -> Option<usize> {
    if needle.is_empty() || from >= s.len() || needle.len() > s.len() {
        return None;
    }
    (from..=s.len() - needle.len()).find(|&i| &s[i..i + needle.len()] == needle)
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
    s.get(start..).and_then(|rest| rest.iter().position(|&u| u == ch(b'\n'))).map_or(s.len(), |p| start + p + 1)
}

fn skip_block_comment(s: &[u16], start: usize) -> usize {
    index_of(s, &[ch(b'*'), ch(b'/')], start).map_or(s.len(), |end| end + 2)
}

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn declarations_are_stripped_and_references_replaced() {
        let out = expand_variables_with("@set id = 5;\nSELECT * FROM t WHERE id = @id AND x = ${y}", None, None);
        assert_eq!(out.sql, "SELECT * FROM t WHERE id = 5 AND x = ${y}");
        assert!(out.expanded);
    }

    #[test]
    fn context_declarations_are_not_stripped_from_the_target() {
        let full = "@set v = 1;\nSELECT 1;\n  SELECT :b, @v;";
        let out = expand_variables_with("SELECT :b, @v;", Some(full), None);
        assert_eq!(out.sql, "SELECT :b, 1;");
    }

    #[test]
    fn nothing_without_declarations() {
        let out = expand_variables_with("select * from t where id = @id", None, None);
        assert_eq!(out, VariableExpansion { sql: "select * from t where id = @id".into(), expanded: false });
    }

    #[test]
    fn strings_keep_their_references() {
        let out = expand_variables_with("@set a = 1;\nSELECT '@a', @a", None, None);
        assert_eq!(out.sql, "SELECT '@a', 1");
    }
}
