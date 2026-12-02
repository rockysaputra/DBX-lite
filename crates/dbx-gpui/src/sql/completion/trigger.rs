//! When completion opens by itself: `shouldAutoOpenSqlCompletion` (SC:1679),
//! `lib/sql/sqlCompletionTriggerPolicy.ts`, `resolveSqlServerUseDatabaseCompletion`
//! (`sqlCompletionLookupTarget.ts:113`) and QE `shouldTriggerSqlCompletionForPosition` (QE:4997).

use dbx_core::models::connection::DatabaseType;

use super::context::{self, get_context, sequence_literal_context, trim_end};
use super::js_regex;
use crate::sql::tokens;

/// `SqlCompletionTriggerMode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TriggerMode {
    Manual,
    RequirePrefix,
    #[default]
    Positional,
}

impl TriggerMode {
    /// `normalizeCompletionTriggerMode`: anything unknown is positional.
    pub fn normalize(value: Option<&str>) -> Self {
        match value {
            Some("manual") => TriggerMode::Manual,
            Some("require-prefix") => TriggerMode::RequirePrefix,
            _ => TriggerMode::Positional,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            TriggerMode::Manual => "manual",
            TriggerMode::RequirePrefix => "require-prefix",
            TriggerMode::Positional => "positional",
        }
    }
}

/// `SqlCompletionTriggerOrigin`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TriggerOrigin {
    Typing,
    Explicit,
}

/// `originForTypedSqlCompletionStart`.
pub fn origin_for_typed_start(active: Option<TriggerOrigin>) -> TriggerOrigin {
    active.unwrap_or(TriggerOrigin::Typing)
}

/// `originForSqlCompletionProvider`.
pub fn origin_for_provider(active: Option<TriggerOrigin>, explicit: bool) -> TriggerOrigin {
    active.unwrap_or(if explicit { TriggerOrigin::Explicit } else { TriggerOrigin::Typing })
}

/// `SqlCompletionTriggerFacts`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TriggerFacts {
    pub origin: TriggerOrigin,
    pub has_identifier_prefix: bool,
    pub qualifier_triggered: bool,
    pub use_database_prefix: Option<String>,
    pub positional_eligible: Option<bool>,
}

/// `shouldAllowSqlCompletionTrigger`.
pub fn should_allow_trigger(mode: TriggerMode, facts: &TriggerFacts) -> bool {
    if facts.origin == TriggerOrigin::Explicit {
        return true;
    }
    match mode {
        TriggerMode::Manual => false,
        TriggerMode::RequirePrefix => {
            facts.has_identifier_prefix
                || facts.qualifier_triggered
                || facts.use_database_prefix.as_ref().is_some_and(|p| !p.is_empty())
        }
        TriggerMode::Positional => facts.positional_eligible.unwrap_or(false) || facts.use_database_prefix.is_some(),
    }
}

/// `resolveSqlServerUseDatabaseCompletion` → `(from, prefix)`.
pub fn sqlserver_use_database(sql: &str, cursor: usize, database_type: Option<&str>) -> Option<(usize, String)> {
    if database_type != Some("sqlserver") {
        return None;
    }
    let mut position = cursor.min(sql.len());
    while !sql.is_char_boundary(position) {
        position -= 1;
    }
    // Only the statement window around the caret is encoded and split (Review Focus 6): its
    // start is a top-level boundary, so the splitter sees the same statement there.
    let window = tokens::expand_to_statement_window(sql, position, position, "sqlserver");
    let base = window.from.min(position);
    let end = window.to.max(position);
    let slice = &sql[base..end];
    let units: Vec<u16> = slice.encode_utf16().collect();
    let unit_position = slice[..position - base].encode_utf16().count();
    let statement = crate::query::ranges::statement_range_at_cursor(&units, unit_position, Some("sqlserver"))?;
    let byte_of = |unit: usize| {
        let mut seen = 0;
        for (byte, ch) in slice.char_indices() {
            if seen >= unit {
                return base + byte;
            }
            seen += ch.len_utf16();
        }
        base + slice.len()
    };
    let (from, to) = (byte_of(statement.from), byte_of(statement.to));
    if to > position && !sql[position..to].trim().is_empty() {
        return None;
    }
    let before = &sql[from.min(position)..position];
    let head = js_regex!(r"(?i)^USE\s").find(before)?;
    let mut target_offset = head.start() + 3;
    while let Some(c) = before[target_offset..].chars().next().filter(|c| c.is_whitespace()) {
        target_offset += c.len_utf8();
    }
    let target = &before[target_offset..];
    if target.is_empty() {
        return Some((from + target_offset, String::new()));
    }
    if js_regex!(r"^[\p{L}_@#][\p{L}\p{N}_@$#]*$").is_match(target) {
        return Some((from + target_offset, target.to_string()));
    }
    let closing = match target.as_bytes()[0] {
        b'[' => ']',
        b'"' => '"',
        _ => return None,
    };
    let mut prefix = String::new();
    let chars: Vec<char> = target.chars().skip(1).collect();
    let mut index = 0;
    while index < chars.len() {
        if chars[index] != closing {
            prefix.push(chars[index]);
        } else if chars.get(index + 1) == Some(&closing) {
            prefix.push(closing);
            index += 1;
        } else {
            return None;
        }
        index += 1;
    }
    Some((from + target_offset + 1, prefix))
}

/// `shouldAutoOpenSqlCompletion(sql, cursor, { databaseType, dialect })`.
pub fn should_auto_open_sql(sql: &str, cursor: usize, database_type: Option<&str>, dialect: Option<&str>) -> bool {
    if sequence_literal_context(sql, cursor, database_type).is_some() {
        return true;
    }
    if context::is_suppressed(sql, cursor, database_type, dialect) {
        return false;
    }
    let Some(previous) = sql[..cursor].chars().next_back() else { return false };
    // Vue reads the whole prefix (SC:1684); the statement window keeps the per-keystroke work
    // bounded (Review Focus 6) and stops a FROM in an earlier statement from leaking in.
    let dialect_id = tokens::resolve_dialect_id(database_type, dialect);
    let window_from = tokens::resolve_statement_window(sql, cursor, dialect_id).from.min(cursor);
    let before = &sql[window_from..cursor];
    if js_regex!(r"(?i)\bon\s+$").is_match(before) || context::is_after_join_modifier_context(before, database_type) {
        return true;
    }
    if js_regex!(r"(?i)\bcall\s+(?:[A-Za-z_][\w$]*\.)?$").is_match(before) {
        return true;
    }
    let ctx = get_context(sql, cursor, database_type, dialect);
    if previous == '('
        && (ctx.insert_table.is_some() || ctx.preferred_value_keywords.as_ref().is_some_and(|v| !v.is_empty()))
    {
        return true;
    }
    if ",;()[]".contains(previous) {
        return false;
    }
    if ctx.exclusive_table_suggestions || ctx.exclusive_routine_suggestions || ctx.suggest_tables {
        return true;
    }
    let column_start = ctx.suggest_columns
        && !ctx.referenced_tables.is_empty()
        && (!ctx.prefix.is_empty() || {
            let masked = context::mask_literals_and_comments(before, database_type);
            let cleaned = trim_end(&masked);
            !cleaned.is_empty()
                && js_regex!(r"(?i)(?:\b(?:where|on|having|and|or|not|is|like|in|between|by)\b|[,(])$")
                    .is_match(cleaned)
        });
    if ctx.exclusive_column_suggestions || column_start {
        return true;
    }
    previous.is_ascii_alphabetic() || matches!(previous, '_' | '$' | '@' | '.')
}

/// The facts QE builds for one position (QE:4997-5035), with `positionalEligible` always set.
pub fn trigger_facts(sql: &str, cursor: usize, database_type: Option<&str>) -> TriggerFacts {
    facts_for_mode(sql, cursor, database_type, TriggerMode::Positional)
}

/// The facts for `mode`: `positionalEligible` is computed only in positional mode, as QE does
/// (QE:5009-5019 returns before it for `require-prefix`).
fn facts_for_mode(sql: &str, cursor: usize, database_type: Option<&str>, mode: TriggerMode) -> TriggerFacts {
    let behavior = super::behavior_dialect(database_type);
    let sequence = sequence_literal_context(sql, cursor, database_type);
    let previous = sql[..cursor].chars().next_back();
    let (prefix_len, qualifier_triggered) = match &sequence {
        Some(s) => (s.prefix.len(), previous == Some('.') && s.schema.is_some()),
        None => {
            let ctx = get_context(sql, cursor, database_type, Some(behavior));
            (ctx.prefix.len(), previous == Some('.') && ctx.qualifier.is_some())
        }
    };
    TriggerFacts {
        origin: TriggerOrigin::Typing,
        has_identifier_prefix: prefix_len > 0,
        qualifier_triggered,
        use_database_prefix: sqlserver_use_database(sql, cursor, database_type).map(|(_, prefix)| prefix),
        positional_eligible: (mode == TriggerMode::Positional)
            .then(|| should_auto_open_sql(sql, cursor, database_type, Some(behavior))),
    }
}

/// QE `shouldTriggerSqlCompletionForPosition` with the brief's signature: whether typing `typed`
/// that left the caret at `cursor` opens the completion menu by itself.
pub fn should_auto_open(sql: &str, cursor: usize, typed: &str, mode: TriggerMode, db: Option<DatabaseType>) -> bool {
    let _ = typed;
    let db = db.map(super::database_type_name);
    let mut cursor = cursor.min(sql.len());
    while !sql.is_char_boundary(cursor) {
        cursor -= 1;
    }
    let sequence = sequence_literal_context(sql, cursor, db);
    if context::is_suppressed(sql, cursor, db, None) && sequence.is_none() {
        return false;
    }
    if mode == TriggerMode::Manual {
        return false;
    }
    let facts = facts_for_mode(sql, cursor, db, mode);
    should_allow_trigger(mode, &facts)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sql::tokens::TOKENIZED_BYTES;

    fn tokenized_by(run: impl FnOnce()) -> usize {
        TOKENIZED_BYTES.with(|bytes| bytes.set(0));
        run();
        TOKENIZED_BYTES.with(|bytes| bytes.get())
    }

    /// B4 / Review Focus 6: the trigger path tokenises the statement window, not the document.
    #[test]
    fn trigger_tokenizes_statement_window_only() {
        let sql = "SELECT id FROM orders WHERE status = 'paid';\n".repeat(10_000) + "SELECT * FROM orders o LEFT ";
        let cursor = sql.len();
        let budget = 128 * 1024;
        assert!(sql.len() > 2 * budget, "the document is larger than the budget");
        for db in [DatabaseType::Postgres, DatabaseType::SqlServer] {
            let bytes = tokenized_by(|| {
                let _ = should_auto_open(&sql, cursor, " ", TriggerMode::Positional, Some(db));
            });
            assert!(bytes < budget, "{db:?}: tokenised {bytes} bytes of {}", sql.len());
        }
        let use_sql = "SELECT 1;\n".repeat(20_000) + "USE ma";
        assert_eq!(
            sqlserver_use_database(&use_sql, use_sql.len(), Some("sqlserver")),
            Some((use_sql.len() - 2, "ma".into()))
        );
    }

    /// QE:5009-5019: require-prefix never computes the positional facts.
    #[test]
    fn require_prefix_skips_positional_facts() {
        let facts = facts_for_mode("select * from t where ", 22, Some("postgres"), TriggerMode::RequirePrefix);
        assert_eq!(facts.positional_eligible, None);
        assert!(trigger_facts("select * from t where ", 22, Some("postgres")).positional_eligible.is_some());
    }
}
