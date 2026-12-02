//! The structured filter rules without any UI: the 18 modes, the value parsing and the joining of
//! the rule conditions into one WHERE text.
//!
//! Mirrors:
//! - `composables/useDataGridFilterBuilder.ts` ("FB"): the rule, `buildDataGridStructuredWhere`,
//!   `moveDataGridStructuredFilterRule` and the builder state operations;
//! - `lib/dataGrid/dataGridColumnFilter.ts` ("CF"): the mode predicates, `parseFilterValue(s)`;
//! - `DataGrid.vue` ("DG"): `allFilterModeOptions` (`:1126-1151`), `buildGroupedWhere`
//!   (`:1570-1603`, what Apply really uses) and `buildStructuredWhereFromRules` (`:1449-1483`).
//!
//! Every rule becomes a condition through dbx-core's `build_data_grid_context_filter_condition`
//! (the dialect's identifier quoting and literal escaping); no user value is concatenated here.
//! The fixture `edit-parity.json` (`filterModes`, `structuredWhere`, `groupedWhere`,
//! `contextFilterCondition`) replays all of it in `tests/edit_parity/filters.rs`.

use dbx_core::data_grid_sql::{
    build_data_grid_context_filter_condition, DataGridColumnInfo, DataGridContextFilterConditionOptions,
    DataGridContextFilterMode,
};
use dbx_core::models::connection::DatabaseType;
use serde_json::{json, Value};

/// `DataGridContextFilterMode`, in the order of `FILTER_MODE_LIST` (`dataGridFilterBuilderPersistence.ts:18-37`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FilterMode {
    Equals,
    NotEquals,
    IsNull,
    IsNotNull,
    IsBlank,
    IsNotBlank,
    Like,
    NotLike,
    BeginsWith,
    EndsWith,
    LessThan,
    LessThanOrEqual,
    GreaterThan,
    GreaterThanOrEqual,
    In,
    NotIn,
    Between,
    NotBetween,
}

/// `allFilterModeOptions` (`DG:1126-1151`): the order the mode select lists them in.
pub const MODE_OPTIONS: [FilterMode; 18] = [
    FilterMode::Equals,
    FilterMode::NotEquals,
    FilterMode::Like,
    FilterMode::NotLike,
    FilterMode::BeginsWith,
    FilterMode::EndsWith,
    FilterMode::GreaterThan,
    FilterMode::GreaterThanOrEqual,
    FilterMode::LessThan,
    FilterMode::LessThanOrEqual,
    FilterMode::In,
    FilterMode::NotIn,
    FilterMode::Between,
    FilterMode::NotBetween,
    FilterMode::IsNull,
    FilterMode::IsNotNull,
    FilterMode::IsBlank,
    FilterMode::IsNotBlank,
];

impl FilterMode {
    /// The kebab-case spelling Vue stores in a rule.
    pub fn as_str(self) -> &'static str {
        match self {
            FilterMode::Equals => "equals",
            FilterMode::NotEquals => "not-equals",
            FilterMode::IsNull => "is-null",
            FilterMode::IsNotNull => "is-not-null",
            FilterMode::IsBlank => "is-blank",
            FilterMode::IsNotBlank => "is-not-blank",
            FilterMode::Like => "like",
            FilterMode::NotLike => "not-like",
            FilterMode::BeginsWith => "begins-with",
            FilterMode::EndsWith => "ends-with",
            FilterMode::LessThan => "less-than",
            FilterMode::LessThanOrEqual => "less-than-or-equal",
            FilterMode::GreaterThan => "greater-than",
            FilterMode::GreaterThanOrEqual => "greater-than-or-equal",
            FilterMode::In => "in",
            FilterMode::NotIn => "not-in",
            FilterMode::Between => "between",
            FilterMode::NotBetween => "not-between",
        }
    }

    pub fn parse(value: &str) -> Option<FilterMode> {
        MODE_OPTIONS.into_iter().find(|mode| mode.as_str() == value)
    }

    /// The i18n key of the mode select (`allFilterModeOptions` `labelKey`).
    pub fn label_key(self) -> &'static str {
        match self {
            FilterMode::Equals => "grid.filterBuilderEquals",
            FilterMode::NotEquals => "grid.filterBuilderNotEquals",
            FilterMode::Like => "grid.filterBuilderContains",
            FilterMode::NotLike => "grid.filterBuilderNotContains",
            FilterMode::BeginsWith => "grid.filterBuilderBeginsWith",
            FilterMode::EndsWith => "grid.filterBuilderEndsWith",
            FilterMode::GreaterThan => "grid.filterBuilderGreaterThan",
            FilterMode::GreaterThanOrEqual => "grid.filterBuilderGreaterThanOrEqual",
            FilterMode::LessThan => "grid.filterBuilderLessThan",
            FilterMode::LessThanOrEqual => "grid.filterBuilderLessThanOrEqual",
            FilterMode::In => "grid.filterBuilderIn",
            FilterMode::NotIn => "grid.filterBuilderNotIn",
            FilterMode::Between => "grid.filterBuilderBetween",
            FilterMode::NotBetween => "grid.filterBuilderNotBetween",
            FilterMode::IsNull => "grid.filterBuilderIsNull",
            FilterMode::IsNotNull => "grid.filterBuilderIsNotNull",
            FilterMode::IsBlank => "grid.filterBuilderIsBlank",
            FilterMode::IsNotBlank => "grid.filterBuilderIsNotBlank",
        }
    }

    /// `filterModeNeedsValue`.
    pub fn needs_value(self) -> bool {
        !matches!(self, FilterMode::IsNull | FilterMode::IsNotNull | FilterMode::IsBlank | FilterMode::IsNotBlank)
    }

    /// `filterModeUsesList`.
    pub fn uses_list(self) -> bool {
        matches!(self, FilterMode::In | FilterMode::NotIn)
    }

    /// `filterModeUsesRange`.
    pub fn uses_range(self) -> bool {
        matches!(self, FilterMode::Between | FilterMode::NotBetween)
    }

    /// `filterModeIsSupportedForDatabase` (`CF:186-191`).
    pub fn supported_for(self, db: Option<DatabaseType>) -> bool {
        if db == Some(DatabaseType::VictoriaMetrics) {
            return false;
        }
        if !self.uses_list() && !self.uses_range() {
            return true;
        }
        // These targets do not support all four new SQL predicates reliably.
        !matches!(db, Some(DatabaseType::Cassandra | DatabaseType::InfluxDb | DatabaseType::Jdbc))
    }

    /// The same mode in dbx-core.
    pub fn core(self) -> DataGridContextFilterMode {
        match self {
            FilterMode::Equals => DataGridContextFilterMode::Equals,
            FilterMode::NotEquals => DataGridContextFilterMode::NotEquals,
            FilterMode::IsNull => DataGridContextFilterMode::IsNull,
            FilterMode::IsNotNull => DataGridContextFilterMode::IsNotNull,
            FilterMode::IsBlank => DataGridContextFilterMode::IsBlank,
            FilterMode::IsNotBlank => DataGridContextFilterMode::IsNotBlank,
            FilterMode::Like => DataGridContextFilterMode::Like,
            FilterMode::NotLike => DataGridContextFilterMode::NotLike,
            FilterMode::BeginsWith => DataGridContextFilterMode::BeginsWith,
            FilterMode::EndsWith => DataGridContextFilterMode::EndsWith,
            FilterMode::LessThan => DataGridContextFilterMode::LessThan,
            FilterMode::LessThanOrEqual => DataGridContextFilterMode::LessThanOrEqual,
            FilterMode::GreaterThan => DataGridContextFilterMode::GreaterThan,
            FilterMode::GreaterThanOrEqual => DataGridContextFilterMode::GreaterThanOrEqual,
            FilterMode::In => DataGridContextFilterMode::In,
            FilterMode::NotIn => DataGridContextFilterMode::NotIn,
            FilterMode::Between => DataGridContextFilterMode::Between,
            FilterMode::NotBetween => DataGridContextFilterMode::NotBetween,
        }
    }
}

/// `filterModeHasCompleteValue` (`CF:193-198`).
pub fn has_complete_value(mode: FilterMode, raw_value: &str, raw_end_value: &str) -> bool {
    if !mode.needs_value() {
        return true;
    }
    if mode.uses_list() {
        return !split_filter_values(raw_value).is_empty();
    }
    if mode.uses_range() {
        return !js_trim(raw_value).is_empty() && !js_trim(raw_end_value).is_empty();
    }
    !js_trim(raw_value).is_empty()
}

fn js_trim(text: &str) -> &str {
    text.trim_matches(|ch: char| ch.is_whitespace() || ch == '\u{feff}')
}

// ---- values ----

/// `Number.MAX_SAFE_INTEGER`.
const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;

/// `parseFilterValue` (`CF:200-224`): the typed value of what the user wrote.
pub fn parse_filter_value(raw: &str, data_type: Option<&str>, db: Option<DatabaseType>) -> Value {
    let unquoted = unwrap_matching_quotes(js_trim(raw));
    let data_type = data_type.unwrap_or("").to_lowercase();
    if is_boolean_type(&data_type, db) && unquoted.eq_ignore_ascii_case("true") {
        return Value::Bool(true);
    }
    if is_boolean_type(&data_type, db) && unquoted.eq_ignore_ascii_case("false") {
        return Value::Bool(false);
    }
    if is_numeric_type(&data_type) && is_numeric_literal(unquoted) {
        // Preserve the original decimal/integer spelling so the backend can emit it exactly.
        return Value::String(unquoted.to_owned());
    }
    if data_type.is_empty() && is_numeric_literal(unquoted) {
        if let Ok(numeric) = unquoted.parse::<f64>() {
            if numeric.is_finite() {
                // Keep large integers as strings to avoid JS precision loss.
                if numeric.fract() == 0.0 && numeric.abs() > MAX_SAFE_INTEGER {
                    return Value::String(unquoted.to_owned());
                }
                return json_number(numeric);
            }
        }
    }
    Value::String(unquoted.to_owned())
}

/// A JS number as JSON: `42` for an integral value, else the float.
fn json_number(value: f64) -> Value {
    if value.fract() == 0.0 && value.abs() <= MAX_SAFE_INTEGER {
        json!(value as i64)
    } else {
        serde_json::Number::from_f64(value).map_or(Value::Null, Value::Number)
    }
}

/// `parseFilterValues` (`CF:226-231`): the list of an `IN` rule; an unquoted `null` is NULL.
pub fn parse_filter_values(raw: &str, data_type: Option<&str>, db: Option<DatabaseType>) -> Vec<Value> {
    split_filter_values(raw)
        .into_iter()
        .map(|(value, quoted)| {
            if !quoted && value.eq_ignore_ascii_case("null") {
                Value::Null
            } else {
                parse_filter_value(&value, data_type, db)
            }
        })
        .collect()
}

/// `splitFilterValues` + `normalizeFilterValue` (`CF:238-291`): `(value, quoted)` per token.
fn split_filter_values(source: &str) -> Vec<(String, bool)> {
    let chars: Vec<char> = source.chars().collect();
    let mut tokens: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut index = 0;
    while index < chars.len() {
        let ch = chars[index];
        let next = chars.get(index + 1).copied();
        if let Some(open) = quote {
            current.push(ch);
            if ch == open {
                if next == Some(open) {
                    current.push(open);
                    index += 1;
                } else {
                    quote = None;
                }
            }
            index += 1;
            continue;
        }
        if (ch == '\'' || ch == '"') && js_trim(&current).is_empty() {
            quote = Some(ch);
            current.push(ch);
            index += 1;
            continue;
        }
        if ch == ',' || ch == '\n' || ch == '\r' {
            tokens.push(std::mem::take(&mut current));
            index += 1;
            continue;
        }
        current.push(ch);
        index += 1;
    }
    tokens.push(current);
    tokens.iter().filter_map(|token| normalize_filter_value(token)).collect()
}

fn normalize_filter_value(token: &str) -> Option<(String, bool)> {
    let text = js_trim(token);
    if text.is_empty() {
        return None;
    }
    let chars: Vec<char> = text.chars().collect();
    let (first, last) = (chars[0], chars[chars.len() - 1]);
    let quoted = chars.len() >= 2 && ((first == '\'' && last == '\'') || (first == '"' && last == '"'));
    if !quoted {
        return Some((text.to_owned(), false));
    }
    let inner: String = chars[1..chars.len() - 1].iter().collect();
    let doubled = format!("{first}{first}");
    Some((inner.replace(&doubled, &first.to_string()), true))
}

fn unwrap_matching_quotes(text: &str) -> &str {
    let mut chars = text.chars();
    if let (Some(first), Some(last)) = (chars.next(), chars.next_back()) {
        if (first == '\'' && last == '\'') || (first == '"' && last == '"') {
            return &text[first.len_utf8()..text.len() - last.len_utf8()];
        }
    }
    text
}

fn type_parts(data_type: &str) -> impl Iterator<Item = &str> {
    data_type.split(|ch: char| !(ch.is_ascii_lowercase() || ch.is_ascii_digit()))
}

fn is_numeric_type(data_type: &str) -> bool {
    const NUMERIC: [&str; 14] = [
        "int",
        "integer",
        "bigint",
        "smallint",
        "tinyint",
        "mediumint",
        "serial",
        "number",
        "numeric",
        "decimal",
        "float",
        "double",
        "real",
        "money",
    ];
    type_parts(data_type).any(|part| NUMERIC.contains(&part))
}

fn is_boolean_type(data_type: &str, db: Option<DatabaseType>) -> bool {
    type_parts(data_type)
        .any(|part| part == "bool" || part == "boolean" || (part == "bit" && db != Some(DatabaseType::Postgres)))
}

/// `/^[+-]?(?:\d+\.?\d*|\.\d+)(?:[eE][+-]?\d+)?$/` (and `Number()` finite).
fn is_numeric_literal(text: &str) -> bool {
    if text.is_empty() || js_trim(text) != text {
        return false;
    }
    let bytes = text.as_bytes();
    let mut i = 0;
    if matches!(bytes.first(), Some(b'+' | b'-')) {
        i += 1;
    }
    let digits = |from: usize| bytes[from..].iter().take_while(|b| b.is_ascii_digit()).count();
    let int = digits(i);
    i += int;
    if int > 0 {
        if bytes.get(i) == Some(&b'.') {
            i += 1;
            i += digits(i);
        }
    } else {
        if bytes.get(i) != Some(&b'.') {
            return false;
        }
        i += 1;
        let fraction = digits(i);
        if fraction == 0 {
            return false;
        }
        i += fraction;
    }
    if matches!(bytes.get(i), Some(b'e' | b'E')) {
        i += 1;
        if matches!(bytes.get(i), Some(b'+' | b'-')) {
            i += 1;
        }
        let exponent = digits(i);
        if exponent == 0 {
            return false;
        }
        i += exponent;
    }
    i == bytes.len() && text.parse::<f64>().is_ok_and(f64::is_finite)
}

// ---- rules ----

/// `"AND" | "OR"`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Conjunction {
    And,
    Or,
}

impl Conjunction {
    pub fn as_str(self) -> &'static str {
        match self {
            Conjunction::And => "AND",
            Conjunction::Or => "OR",
        }
    }

    pub fn parse(value: &str) -> Option<Conjunction> {
        match value {
            "AND" => Some(Conjunction::And),
            "OR" => Some(Conjunction::Or),
            _ => None,
        }
    }

    pub fn toggled(self) -> Conjunction {
        match self {
            Conjunction::And => Conjunction::Or,
            Conjunction::Or => Conjunction::And,
        }
    }
}

/// `DataGridStructuredFilterRule` (`FB:6-14`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FilterRule {
    pub id: String,
    pub column: String,
    pub mode: FilterMode,
    pub raw_value: String,
    pub raw_end_value: String,
    pub conjunction: Conjunction,
    pub disabled: bool,
}

impl FilterRule {
    /// `defaultRule` (`FB:defaultRule`).
    pub fn new(id: String) -> Self {
        Self {
            id,
            column: String::new(),
            mode: FilterMode::Equals,
            raw_value: String::new(),
            raw_end_value: String::new(),
            conjunction: Conjunction::And,
            disabled: false,
        }
    }
}

/// `buildDataGridStructuredWhere` (`FB:21-28`): joined left to right, `((a) OR (b)) AND (c)`.
pub fn join_left_to_right(items: &[(Conjunction, String)]) -> String {
    let Some((_, first)) = items.first() else { return String::new() };
    let mut result = first.clone();
    for (conjunction, condition) in &items[1..] {
        result = format!("({result}) {} ({condition})", conjunction.as_str());
    }
    result
}

/// `buildGroupedWhere` (`DG:1570-1603`): runs of the same conjunction are grouped
/// (`a AND b OR c` is `((a AND b)) OR (c)`), then the groups are joined left to right. The first
/// rule's own conjunction never counts.
pub fn grouped_where(items: &[(Conjunction, String)]) -> String {
    match items.len() {
        0 => return String::new(),
        1 => return items[0].1.clone(),
        _ => {}
    }
    let mut groups: Vec<(Conjunction, Vec<&str>)> = Vec::new();
    let mut current = (Conjunction::And, vec![items[0].1.as_str()]);
    for (conjunction, condition) in &items[1..] {
        if *conjunction != current.0 {
            groups.push(std::mem::replace(&mut current, (*conjunction, vec![condition.as_str()])));
        } else {
            current.1.push(condition);
        }
    }
    groups.push(current);

    if groups.len() == 1 {
        let (conjunction, conditions) = &groups[0];
        return if conditions.len() > 1 {
            format!("({})", conditions.join(&format!(" {} ", conjunction.as_str())))
        } else {
            conditions[0].to_owned()
        };
    }
    let clauses: Vec<String> = groups
        .iter()
        .map(|(conjunction, conditions)| {
            let inner = conditions.join(&format!(" {} ", conjunction.as_str()));
            if conditions.len() > 1 {
                format!("({inner})")
            } else {
                inner
            }
        })
        .collect();
    let mut result = clauses[0].clone();
    for (clause, (conjunction, _)) in clauses.iter().zip(&groups).skip(1) {
        result = format!("({result}) {} ({clause})", conjunction.as_str());
    }
    result
}

/// `buildStructuredWhereFromRules` (`DG:1449-1483`): the conditions of the rules that count
/// (enabled, with a column, supported by the database, complete), grouped. `condition` builds one
/// rule's SQL (`None`: the rule is left out).
pub fn structured_where(
    rules: &[FilterRule],
    db: Option<DatabaseType>,
    condition: &dyn Fn(&FilterRule) -> Option<String>,
) -> String {
    let items: Vec<(Conjunction, String)> = rules
        .iter()
        .filter(|rule| rule_counts(rule, db))
        .filter_map(|rule| condition(rule).filter(|text| !text.is_empty()).map(|text| (rule.conjunction, text)))
        .collect();
    grouped_where(&items)
}

/// Whether a rule takes part in the WHERE (the three early returns of `DG:1454-1457`).
pub fn rule_counts(rule: &FilterRule, db: Option<DatabaseType>) -> bool {
    !rule.disabled
        && !rule.column.is_empty()
        && rule.mode.supported_for(db)
        && has_complete_value(rule.mode, &rule.raw_value, &rule.raw_end_value)
}

/// `isStructuredFilterRuleComplete` (`DG:1156`).
pub fn rule_is_complete(rule: &FilterRule, db: Option<DatabaseType>) -> bool {
    rule.mode.supported_for(db) && has_complete_value(rule.mode, &rule.raw_value, &rule.raw_end_value)
}

/// `structuredFilterCount` (`DG:1241`): the enabled rules with a column and a complete value (the
/// database is not asked, as in Vue).
pub fn active_count(rules: &[FilterRule]) -> usize {
    rules
        .iter()
        .filter(|rule| {
            !rule.disabled
                && !rule.column.is_empty()
                && has_complete_value(rule.mode, &rule.raw_value, &rule.raw_end_value)
        })
        .count()
}

/// A column the rules can name: `DataGridFilterColumn`.
#[derive(Clone, Debug)]
pub struct FilterColumn {
    pub name: String,
    pub info: Option<DataGridColumnInfo>,
}

impl PartialEq for FilterColumn {
    fn eq(&self, other: &Self) -> bool {
        let info = |column: &FilterColumn| column.info.as_ref().and_then(|info| serde_json::to_value(info).ok());
        self.name == other.name && info(self) == info(other)
    }
}

/// What a rule needs to become SQL.
#[derive(Clone, Copy)]
pub struct RuleContext<'a> {
    pub db: Option<DatabaseType>,
    pub identifier_quote: Option<&'a str>,
    pub columns: &'a [FilterColumn],
}

/// The options of `buildDataGridContextFilterCondition` for a rule (`DG:1458-1470`).
pub fn rule_options(rule: &FilterRule, ctx: &RuleContext<'_>) -> DataGridContextFilterConditionOptions {
    let info = ctx.columns.iter().find(|column| column.name == rule.column).and_then(|column| column.info.clone());
    let data_type = info.as_ref().map(|info| info.data_type.as_str());
    let uses_list = rule.mode.uses_list();
    let uses_range = rule.mode.uses_range();
    DataGridContextFilterConditionOptions {
        database_type: ctx.db,
        identifier_quote: ctx.identifier_quote.map(str::to_owned),
        column_name: rule.column.clone(),
        mode: rule.mode.core(),
        value: if !uses_list && rule.mode.needs_value() {
            parse_filter_value(&rule.raw_value, data_type, ctx.db)
        } else {
            Value::Null
        },
        values: if uses_list { parse_filter_values(&rule.raw_value, data_type, ctx.db) } else { Vec::new() },
        end_value: uses_range.then(|| parse_filter_value(&rule.raw_end_value, data_type, ctx.db)),
        column_info: info,
    }
}

/// The SQL condition of a rule through dbx-core, `None` when core declines it.
pub fn rule_condition(rule: &FilterRule, ctx: &RuleContext<'_>) -> Option<String> {
    build_data_grid_context_filter_condition(rule_options(rule, ctx))
}

/// `buildStructuredWhereFromRules` over the real builder: the WHERE the rules stand for.
pub fn build_structured_where(rules: &[FilterRule], ctx: &RuleContext<'_>) -> String {
    structured_where(rules, ctx.db, &|rule| rule_condition(rule, ctx))
}

// ---- builder state ----

/// `moveDataGridStructuredFilterRule` (`FB:30-40`): the index is truncated and clamped.
pub fn move_rule(rules: &[FilterRule], rule_id: &str, target_index: f64) -> Vec<FilterRule> {
    let Some(source) = rules.iter().position(|rule| rule.id == rule_id) else { return rules.to_vec() };
    if rules.len() < 2 {
        return rules.to_vec();
    }
    let next = (target_index.trunc().max(0.0) as usize).min(rules.len() - 1);
    if source == next {
        return rules.to_vec();
    }
    let mut moved = rules.to_vec();
    let rule = moved.remove(source);
    moved.insert(next, rule);
    moved
}

/// `useDataGridFilterBuilder` (`FB:74-140`) without the popover flag: the rules and the applied
/// structured WHERE. Ids come from the caller.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FilterBuilder {
    pub rules: Vec<FilterRule>,
    pub applied_where: String,
}

impl FilterBuilder {
    /// `ensureRule`: one empty rule when there is none and the table has columns.
    pub fn ensure_rule(&mut self, columns: &[String], new_id: &mut dyn FnMut() -> String) {
        if self.rules.is_empty() && !columns.is_empty() {
            self.rules = vec![FilterRule::new(new_id())];
        }
    }

    /// `addRule`.
    pub fn add_rule(&mut self, columns: &[String], new_id: &mut dyn FnMut() -> String) {
        self.ensure_rule(columns, new_id);
        self.rules.push(FilterRule::new(new_id()));
    }

    /// `removeRule`: removing the last rule clears the applied WHERE.
    pub fn remove_rule(&mut self, id: &str) {
        self.rules.retain(|rule| rule.id != id);
        if self.rules.is_empty() {
            self.applied_where.clear();
        }
    }

    /// `updateRule`: a mode without a value drops both values, a mode without a range drops the end.
    pub fn update_rule(&mut self, id: &str, patch: impl FnOnce(&mut FilterRule)) {
        if let Some(rule) = self.rules.iter_mut().find(|rule| rule.id == id) {
            patch(rule);
            if !rule.mode.needs_value() {
                rule.raw_value.clear();
                rule.raw_end_value.clear();
            } else if !rule.mode.uses_range() {
                rule.raw_end_value.clear();
            }
        }
    }

    /// `enableOnlyRule`: every other rule is disabled; an unknown id changes nothing.
    pub fn enable_only_rule(&mut self, id: &str) {
        if !self.rules.iter().any(|rule| rule.id == id) {
            return;
        }
        for rule in &mut self.rules {
            rule.disabled = rule.id != id;
        }
    }

    /// `moveRule`.
    pub fn move_rule(&mut self, id: &str, target_index: f64) {
        self.rules = move_rule(&self.rules, id, target_index);
    }

    /// `reset`: the applied WHERE goes, one empty rule remains when the table has columns.
    pub fn reset(&mut self, columns: &[String], new_id: &mut dyn FnMut() -> String) {
        self.applied_where.clear();
        self.rules = if columns.is_empty() { Vec::new() } else { vec![FilterRule::new(new_id())] };
    }

    /// The columns changed: no columns drop the rules, a rule on a missing column moves to the
    /// first column (`FB` `watch(columns)`).
    pub fn remap_columns(&mut self, columns: &[String]) {
        if columns.is_empty() {
            self.rules.clear();
            return;
        }
        for rule in &mut self.rules {
            if !rule.column.is_empty() && !columns.contains(&rule.column) {
                rule.column = columns[0].clone();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modes_round_trip_and_follow_the_option_order() {
        assert_eq!(MODE_OPTIONS.len(), 18);
        for mode in MODE_OPTIONS {
            assert_eq!(FilterMode::parse(mode.as_str()), Some(mode));
        }
        assert_eq!(FilterMode::parse("bogus"), None);
        assert!(!FilterMode::IsNull.needs_value() && FilterMode::In.uses_list() && FilterMode::Between.uses_range());
    }

    #[test]
    fn database_support_follows_vue() {
        assert!(!FilterMode::Equals.supported_for(Some(DatabaseType::VictoriaMetrics)));
        assert!(!FilterMode::In.supported_for(Some(DatabaseType::Cassandra)));
        assert!(FilterMode::Equals.supported_for(Some(DatabaseType::Cassandra)));
        assert!(FilterMode::In.supported_for(Some(DatabaseType::InfluxDb3)));
        assert!(FilterMode::Between.supported_for(None));
    }

    #[test]
    fn grouped_where_groups_runs_of_one_conjunction() {
        let items = |list: &[(&str, Conjunction)]| -> Vec<(Conjunction, String)> {
            list.iter().map(|(text, conjunction)| (*conjunction, (*text).to_owned())).collect()
        };
        use Conjunction::{And, Or};
        assert_eq!(grouped_where(&items(&[("a", And), ("b", Or), ("c", And)])), "((a) OR (b)) AND (c)");
        assert_eq!(join_left_to_right(&items(&[("a", And), ("b", Or), ("c", And)])), "((a) OR (b)) AND (c)");
        assert_eq!(
            grouped_where(&items(&[("a", And), ("b", And), ("c", Or), ("d", Or), ("e", And)])),
            "(((a AND b)) OR ((c OR d))) AND (e)"
        );
    }

    #[test]
    fn filter_values_parse_like_vue() {
        assert_eq!(parse_filter_value("42", Some("int"), None), json!("42"));
        assert_eq!(parse_filter_value("42", None, None), json!(42));
        assert_eq!(parse_filter_value("9007199254740993", None, None), json!("9007199254740993"));
        assert_eq!(parse_filter_value("1e3", None, None), json!(1000));
        assert_eq!(parse_filter_value("TRUE", Some("boolean"), None), json!(true));
        assert_eq!(parse_filter_value("true", Some("bit"), Some(DatabaseType::Postgres)), json!("true"));
        assert_eq!(parse_filter_value("'42'", Some("int"), None), json!("42"));
        assert_eq!(parse_filter_value("abc", Some("int"), None), json!("abc"));
        assert_eq!(
            parse_filter_values("a,'b,c',\"d\"\"e\"", Some("varchar"), None),
            vec![json!("a"), json!("b,c"), json!("d\"e")]
        );
        assert_eq!(
            parse_filter_values("null, 'null', NULL", None, None),
            vec![Value::Null, json!("null"), Value::Null]
        );
        assert!(parse_filter_values(" , ,", None, None).is_empty());
    }

    #[test]
    fn move_rule_clamps_and_truncates() {
        let rules: Vec<FilterRule> = ["a", "b", "c"].iter().map(|id| FilterRule::new((*id).into())).collect();
        let ids = |rules: &[FilterRule]| rules.iter().map(|rule| rule.id.clone()).collect::<Vec<_>>();
        assert_eq!(ids(&move_rule(&rules, "a", 2.0)), ["b", "c", "a"]);
        assert_eq!(ids(&move_rule(&rules, "b", 1.7)), ["a", "b", "c"]);
        assert_eq!(ids(&move_rule(&rules, "b", -3.0)), ["b", "a", "c"]);
        assert_eq!(ids(&move_rule(&rules, "x", 0.0)), ["a", "b", "c"]);
    }

    #[test]
    fn builder_operations_follow_vue() {
        let columns = vec!["id".to_owned(), "name".to_owned()];
        let mut n = 0;
        let mut next = || {
            n += 1;
            format!("r{n}")
        };
        let mut builder = FilterBuilder::default();
        builder.ensure_rule(&columns, &mut next);
        builder.add_rule(&columns, &mut next);
        assert_eq!(builder.rules.len(), 2);
        builder.update_rule("r2", |rule| {
            rule.mode = FilterMode::Between;
            rule.raw_value = "a".into();
            rule.raw_end_value = "m".into();
        });
        builder.update_rule("r2", |rule| rule.mode = FilterMode::Like);
        assert_eq!(builder.rules[1].raw_end_value, "");
        builder.update_rule("r2", |rule| rule.mode = FilterMode::IsNull);
        assert_eq!(builder.rules[1].raw_value, "");
        builder.enable_only_rule("r1");
        assert!(!builder.rules[0].disabled && builder.rules[1].disabled);
        builder.applied_where = "x".into();
        builder.remove_rule("r1");
        builder.remove_rule("r2");
        assert_eq!(builder.applied_where, "");
        builder.reset(&columns, &mut next);
        assert_eq!(builder.rules.len(), 1);
        builder.rules[0].column = "gone".into();
        builder.remap_columns(&columns);
        assert_eq!(builder.rules[0].column, "id");
    }
}
