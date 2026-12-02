//! Function signature help: a port of `getSqlFunctionSignatureHelp` (`lib/sql/sqlCompletion.ts:2117`)
//! with its call scanner (`findActiveFunctionCall`, `findActiveFunctionOpenParen`,
//! `countTopLevelCommas`, SC:5467-5569). The popover that shows it is
//! `editor::signature_popover` (`createSqlSignatureTooltipDom`, `lib/editor/sqlSignatureTooltip.ts`).
//!
//! Offsets are byte offsets; every character the scanner looks at is ASCII.

use dbx_core::models::connection::DatabaseType;

use super::completion::database_type_name;
use super::completion::functions::{active_function_signatures, search_clickhouse_functions};
use super::tokens::is_js_space;

/// `SqlFunctionSignatureHelpOverload`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignatureOverload {
    pub signature: String,
    pub parameter_groups: Vec<Vec<String>>,
    pub active_group: usize,
    pub active_parameter: usize,
}

/// `SqlFunctionSignatureHelp`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignatureHelp {
    pub name: String,
    pub overloads: Vec<SignatureOverload>,
    pub active_overload: usize,
}

impl SignatureHelp {
    /// The legacy single-overload fields (`signature`, `parameters`, `activeParameter`) of a
    /// non-ClickHouse help.
    pub fn legacy(&self) -> Option<(&str, &[String], usize)> {
        let overload = self.overloads.first()?;
        let parameters = overload.parameter_groups.first()?;
        Some((overload.signature.as_str(), parameters.as_slice(), overload.active_parameter))
    }
}

/// `ActiveFunctionCall`.
struct ActiveCall {
    name: String,
    active_group: usize,
    group_text: String,
}

/// `findActiveFunctionOpenParen`: the `(` of the innermost call the caret is inside.
fn find_active_open_paren(before: &str) -> Option<usize> {
    let bytes = before.as_bytes();
    let mut depth = 0usize;
    let mut in_single = false;
    let mut in_double = false;
    for index in (0..bytes.len()).rev() {
        match bytes[index] {
            b'\'' if !in_double => in_single = !in_single,
            b'"' if !in_single => in_double = !in_double,
            _ if in_single || in_double => {}
            b')' => depth += 1,
            b'(' => {
                if depth == 0 {
                    return Some(index);
                }
                depth -= 1;
            }
            _ => {}
        }
    }
    None
}

/// `findMatchingOpenParen`.
fn find_matching_open_paren(text: &str, close_index: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut depth = 0i32;
    let mut in_single = false;
    let mut in_double = false;
    for index in (0..=close_index.min(bytes.len().saturating_sub(1))).rev() {
        match bytes[index] {
            b'\'' if !in_double => in_single = !in_single,
            b'"' if !in_single => in_double = !in_double,
            _ if in_single || in_double => {}
            b')' => depth += 1,
            b'(' => {
                depth -= 1;
                if depth == 0 {
                    return Some(index);
                }
            }
            _ => {}
        }
    }
    None
}

/// `/([A-Za-z_][\w$]*)$/.exec(text)?.[1]`.
fn trailing_identifier(text: &str) -> Option<&str> {
    let bytes = text.as_bytes();
    let mut start = bytes.len();
    while start > 0
        && (bytes[start - 1].is_ascii_alphanumeric() || bytes[start - 1] == b'_' || bytes[start - 1] == b'$')
    {
        start -= 1;
    }
    let run = &text[start..];
    let first = run.bytes().position(|b| b.is_ascii_alphabetic() || b == b'_')?;
    Some(&run[first..])
}

fn trim_end_js(text: &str) -> &str {
    text.trim_end_matches(is_js_space)
}

/// `findActiveFunctionCall`.
fn find_active_function_call(before: &str) -> Option<ActiveCall> {
    let open = find_active_open_paren(before)?;
    let before_group = trim_end_js(&before[..open]);
    if let Some(name) = trailing_identifier(before_group) {
        return Some(ActiveCall {
            name: name.to_string(),
            active_group: 0,
            group_text: before[open + 1..].to_string(),
        });
    }
    if !before_group.ends_with(')') {
        return None;
    }
    let first_open = find_matching_open_paren(before_group, before_group.len() - 1)?;
    let name = trailing_identifier(trim_end_js(&before_group[..first_open]))?;
    Some(ActiveCall { name: name.to_string(), active_group: 1, group_text: before[open + 1..].to_string() })
}

/// `countTopLevelCommas`.
fn count_top_level_commas(text: &str) -> usize {
    let mut count = 0;
    let mut depth = 0usize;
    let mut in_single = false;
    let mut in_double = false;
    for byte in text.bytes() {
        match byte {
            b'\'' if !in_double => in_single = !in_single,
            b'"' if !in_single => in_double = !in_double,
            _ if in_single || in_double => {}
            b'(' => depth += 1,
            b')' => depth = depth.saturating_sub(1),
            b',' if depth == 0 => count += 1,
            _ => {}
        }
    }
    count
}

/// `functionParameterGroupAccepts`.
fn group_accepts(parameters: &[String], observed: usize) -> bool {
    observed < parameters.len() || parameters.iter().any(|parameter| parameter.starts_with("..."))
}

/// `getSqlFunctionSignatureHelp(sql, cursor, databaseType)` without a driver profile (the Dolt
/// routine signatures are a parity-gaps row).
pub fn signature_help(sql: &str, cursor: usize, db: Option<DatabaseType>) -> Option<SignatureHelp> {
    signature_help_for_name(sql, cursor, db.map(database_type_name))
}

/// [`signature_help`] with the Vue database name.
pub fn signature_help_for_name(sql: &str, cursor: usize, database_type: Option<&str>) -> Option<SignatureHelp> {
    let mut end = cursor.min(sql.len());
    while !sql.is_char_boundary(end) {
        end -= 1;
    }
    let call = find_active_function_call(&sql[..end])?;
    let observed = count_top_level_commas(&call.group_text);

    if database_type != Some("clickhouse") {
        let lookup = call.name.to_uppercase();
        let signatures = active_function_signatures(database_type);
        let parameters = signatures.get(&lookup)?.clone();
        let active = observed.min(parameters.len().saturating_sub(1));
        let signature = format!("{lookup}({})", parameters.join(", "));
        return Some(SignatureHelp {
            name: lookup,
            overloads: vec![SignatureOverload {
                signature,
                parameter_groups: vec![parameters],
                active_group: 0,
                active_parameter: active,
            }],
            active_overload: 0,
        });
    }

    let wanted = call.name.to_lowercase();
    let found = search_clickhouse_functions(&call.name, 50, None).into_iter().find(|candidate| {
        std::iter::once(candidate.name.as_str())
            .chain(
                (!candidate.generated)
                    .then_some(candidate.definition.aliases.iter().map(String::as_str))
                    .into_iter()
                    .flatten(),
            )
            .any(|name| name.to_lowercase() == wanted)
    })?;
    let mut groups: Vec<(usize, &Vec<Vec<String>>)> =
        found.signatures.iter().enumerate().filter(|(_, groups)| groups.get(call.active_group).is_some()).collect();
    groups.sort_by(|(left_index, left), (right_index, right)| {
        let left_accepts = group_accepts(&left[call.active_group], observed);
        let right_accepts = group_accepts(&right[call.active_group], observed);
        right_accepts.cmp(&left_accepts).then(left_index.cmp(right_index))
    });
    let overloads: Vec<SignatureOverload> = groups
        .into_iter()
        .map(|(_, groups)| {
            let parameters = &groups[call.active_group];
            SignatureOverload {
                signature: format!(
                    "{}{}",
                    call.name,
                    groups.iter().map(|group| format!("({})", group.join(", "))).collect::<String>()
                ),
                parameter_groups: groups.clone(),
                active_group: call.active_group,
                active_parameter: observed.min(parameters.len().saturating_sub(1)),
            }
        })
        .collect();
    if overloads.is_empty() {
        return None;
    }
    Some(SignatureHelp { name: call.name, overloads, active_overload: 0 })
}

/// What the popover draws: per overload the label parts of `createSqlSignatureTooltipDom`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OverloadRow {
    /// `i/n`, only with more than one overload.
    pub count: Option<String>,
    /// The function name, then per group `(`, the parameters, `)`.
    pub name: String,
    pub groups: Vec<Vec<(String, bool)>>,
}

/// The rows of the tooltip (`sqlSignatureTooltip.ts:9-41`): each parameter with whether it is the
/// active one.
pub fn tooltip_rows(help: &SignatureHelp) -> Vec<OverloadRow> {
    let total = help.overloads.len();
    help.overloads
        .iter()
        .enumerate()
        .map(|(overload_index, overload)| OverloadRow {
            count: (total > 1).then(|| format!("{}/{}", overload_index + 1, total)),
            name: help.name.clone(),
            groups: overload
                .parameter_groups
                .iter()
                .enumerate()
                .map(|(group_index, group)| {
                    group
                        .iter()
                        .enumerate()
                        .map(|(parameter_index, parameter)| {
                            (
                                parameter.clone(),
                                group_index == overload.active_group && parameter_index == overload.active_parameter,
                            )
                        })
                        .collect()
                })
                .collect(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn help(sql: &str, db: &str) -> Option<SignatureHelp> {
        signature_help_for_name(sql, sql.len(), Some(db))
    }

    #[test]
    fn clickhouse_lists_every_overload_and_marks_the_active_parameter() {
        let found = help("SELECT toStartOfInterval(ts, ", "clickhouse").expect("help");
        assert_eq!(found.name, "toStartOfInterval");
        assert!(found.overloads.len() > 1);
        assert_eq!(found.overloads[0].active_group, 0);
        assert_eq!(found.overloads[0].active_parameter, 1);
    }

    #[test]
    fn parametric_aggregates_resolve_the_second_group() {
        let found = help("SELECT quantilesTDigest(0.5, 0.9)(value", "clickhouse").expect("help");
        assert_eq!(found.name, "quantilesTDigest");
        assert_eq!((found.overloads[0].active_group, found.overloads[0].active_parameter), (1, 0));
        assert_eq!(
            found.overloads[0].parameter_groups,
            vec![vec!["level".to_string(), "...levels".to_string()], vec!["expression".to_string()]]
        );
    }

    #[test]
    fn mysql_help_is_one_overload_and_one_group() {
        let found = help("SELECT DATE_ADD(created_at, ", "mysql").expect("help");
        assert_eq!(found.overloads.len(), 1);
        assert_eq!(
            found.overloads[0].parameter_groups,
            vec![vec!["date".to_string(), "INTERVAL expr unit".to_string()]]
        );
        assert_eq!(found.legacy().map(|(_, _, active)| active), Some(1));
    }

    #[test]
    fn the_active_parameter_follows_top_level_commas() {
        let found = help("SELECT SUBSTRING(f(1, 2), 'a,b', ", "postgres").expect("help");
        assert_eq!(found.overloads[0].active_parameter, 2);
        let clamped = help("SELECT SUBSTRING(a, b, c, d, e", "postgres").expect("help");
        assert_eq!(clamped.overloads[0].active_parameter, 2);
    }

    #[test]
    fn no_help_outside_a_known_call() {
        assert!(help("SELECT 1", "mysql").is_none());
        assert!(help("SELECT unknown_fn(", "mysql").is_none());
        assert!(help("SELECT UPPER(a)", "mysql").is_none());
    }

    #[test]
    fn tooltip_rows_mark_the_active_parameter() {
        let found = help("SELECT SUBSTRING(a, ", "postgres").expect("help");
        let rows = tooltip_rows(&found);
        assert_eq!(rows.len(), 1);
        assert!(rows[0].count.is_none());
        assert_eq!(rows[0].groups[0].iter().filter(|(_, active)| *active).count(), 1);
        assert!(rows[0].groups[0][1].1);
    }
}
