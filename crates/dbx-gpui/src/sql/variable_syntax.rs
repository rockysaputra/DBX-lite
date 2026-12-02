//! Per-database toggles of the substitution syntaxes: a port of `lib/sql/sqlVariableSyntax.ts`.
//!
//! The constants (`SQL_VARIABLE_SYNTAX_KEYS`, the tokens) and `normalizeSqlVariableSyntaxOverrides`
//! already live in [`crate::settings::editor`] (Task 4); this module resolves the toggles a run
//! uses.

use serde_json::{Map, Value};

use super::parameters::ParamSyntax;
pub use crate::settings::editor::{normalize_sql_variable_syntax_overrides, SQL_VARIABLE_SYNTAX_KEYS};

/// `SqlVariableSyntaxToggles`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SyntaxToggles {
    pub positional: bool,
    pub named: bool,
    pub shell: bool,
    pub mybatis: bool,
    pub sqlserver: bool,
    /// `@set name = value;` (`expandSqlVariables`).
    pub at_set: bool,
}

impl SyntaxToggles {
    /// `DEFAULT_SQL_VARIABLE_SYNTAX_TOGGLES`: everything on.
    pub const DEFAULT: SyntaxToggles =
        SyntaxToggles { positional: true, named: true, shell: true, mybatis: true, sqlserver: true, at_set: true };
    pub const OFF: SyntaxToggles = SyntaxToggles {
        positional: false,
        named: false,
        shell: false,
        mybatis: false,
        sqlserver: false,
        at_set: false,
    };

    /// The toggle stored under `key` (`positional` ... `atSet`).
    pub fn get(&self, key: &str) -> Option<bool> {
        Some(match key {
            "positional" => self.positional,
            "named" => self.named,
            "shell" => self.shell,
            "mybatis" => self.mybatis,
            "sqlserver" => self.sqlserver,
            "atSet" => self.at_set,
            _ => return None,
        })
    }
}

/// `resolveSqlVariableSyntaxToggles(overrides, dbType, enabled)`: the global gate turns every
/// syntax off; otherwise a syntax is on unless the database's override stores `false`.
pub fn resolve_toggles(overrides: Option<&Map<String, Value>>, db_type: Option<&str>, enabled: bool) -> SyntaxToggles {
    if !enabled {
        return SyntaxToggles::OFF;
    }
    let partial = db_type.and_then(|db| overrides.and_then(|o| o.get(db))).and_then(Value::as_object);
    // `partial?.key ?? true`: only a stored boolean (or another non-null value) replaces the default.
    let flag = |key: &str| match partial.and_then(|p| p.get(key)) {
        None | Some(Value::Null) => true,
        Some(Value::Bool(value)) => *value,
        Some(other) => crate::settings::editor::js_truthy(other),
    };
    SyntaxToggles {
        positional: flag("positional"),
        named: flag("named"),
        shell: flag("shell"),
        mybatis: flag("mybatis"),
        sqlserver: flag("sqlserver"),
        at_set: flag("atSet"),
    }
}

/// `enabledSqlParameterSyntaxes`: the parameter syntaxes that are on, in `PARAMETER_SYNTAX_KEYS` order.
pub fn enabled_parameter_syntaxes(toggles: &SyntaxToggles) -> Vec<ParamSyntax> {
    ParamSyntax::ALL.into_iter().filter(|syntax| toggles.get(syntax.as_str()) == Some(true)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn gate_off_disables_everything() {
        assert_eq!(resolve_toggles(None, Some("mysql"), false), SyntaxToggles::OFF);
    }

    #[test]
    fn overrides_apply_to_their_type_only() {
        let overrides = json!({ "mysql": { "named": false, "atSet": false } });
        let mysql = resolve_toggles(overrides.as_object(), Some("mysql"), true);
        assert!(!mysql.named && !mysql.at_set && mysql.positional);
        assert_eq!(resolve_toggles(overrides.as_object(), Some("postgres"), true), SyntaxToggles::DEFAULT);
        assert_eq!(
            enabled_parameter_syntaxes(&mysql),
            [ParamSyntax::Positional, ParamSyntax::Shell, ParamSyntax::Mybatis, ParamSyntax::Sqlserver]
        );
    }
}
