//! The SQL formatter settings model (`lib/sql/sqlFormatterConfig.ts`, "SFC").
//!
//! This is the typed shape of `editorSettings.sqlFormatter` for the formatter form. It holds
//! no rules: normalising stored values (`normalizeSqlFormatterSettings`, `SFC:205`), parsing
//! a config file (`parseSqlFormatterConfig`, `SFC:239`) and serialising one
//! (`serializeSqlFormatterConfig`, `SFC:235`) run in the engine (`SqlFormatEngine`), so the
//! fallbacks and the error texts are Vue's. The engine's normalised output always
//! deserialises into [`SqlFormatterSettings`] (checked against every fixture case in
//! `tests/format_parity.rs`).

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// `CASE_VALUES` (`SFC:4`): keywordCase, dataTypeCase, functionCase, identifierCase.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SqlCase {
    Preserve,
    Upper,
    Lower,
}

impl SqlCase {
    pub const ALL: [Self; 3] = [Self::Preserve, Self::Upper, Self::Lower];
}

/// `INDENT_STYLE_VALUES` (`SFC:5`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum IndentStyle {
    Standard,
    TabularLeft,
    TabularRight,
}

impl IndentStyle {
    pub const ALL: [Self; 3] = [Self::Standard, Self::TabularLeft, Self::TabularRight];
}

/// `LOGICAL_OPERATOR_NEWLINE_VALUES` (`SFC:6`); `none` is DBX's post-processing pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LogicalOperatorNewline {
    Before,
    After,
    None,
}

impl LogicalOperatorNewline {
    pub const ALL: [Self; 3] = [Self::Before, Self::After, Self::None];
}

/// `FROM_CLAUSE_LAYOUT_VALUES` (`SFC:7`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FromClauseLayout {
    NewLine,
    SameLine,
}

impl FromClauseLayout {
    pub const ALL: [Self; 2] = [Self::NewLine, Self::SameLine];
}

/// `TAB_WIDTH_VALUES` (`SFC:8`).
pub const TAB_WIDTH_VALUES: [u8; 2] = [2, 4];
/// `EXPRESSION_WIDTH_VALUES` (`SFC:9`).
pub const EXPRESSION_WIDTH_VALUES: [u16; 3] = [50, 80, 120];
/// `LINES_BETWEEN_QUERIES_VALUES` (`SFC:10`).
pub const LINES_BETWEEN_QUERIES_VALUES: [u8; 3] = [0, 1, 2];

/// `SqlFormatterCustomParameter` (`SFC:23`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CustomParameter {
    pub regex: String,
}

/// `SqlFormatterParamTypes` (`SFC:32`). Absent keys stay absent (`normalizeParamTypes`, `SFC:171`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ParamTypes {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub positional: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub numbered: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub named: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quoted: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom: Option<Vec<CustomParameter>>,
}

/// `SqlFormatterSettings` (`SFC:40-58`), the normalised `editorSettings.sqlFormatter`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SqlFormatterSettings {
    pub keyword_case: SqlCase,
    pub data_type_case: SqlCase,
    pub function_case: SqlCase,
    pub identifier_case: SqlCase,
    pub indent_style: IndentStyle,
    pub use_tabs: bool,
    pub tab_width: u8,
    pub logical_operator_newline: LogicalOperatorNewline,
    pub from_clause_layout: FromClauseLayout,
    pub expression_width: u16,
    pub lines_between_queries: u8,
    pub preserve_empty_lines: bool,
    pub dense_operators: bool,
    pub newline_before_semicolon: bool,
    pub param_types: Option<ParamTypes>,
}

impl Default for SqlFormatterSettings {
    /// `DEFAULT_SQL_FORMATTER_SETTINGS` (`SFC:68-84`).
    fn default() -> Self {
        Self {
            keyword_case: SqlCase::Upper,
            data_type_case: SqlCase::Preserve,
            function_case: SqlCase::Preserve,
            identifier_case: SqlCase::Preserve,
            indent_style: IndentStyle::Standard,
            use_tabs: false,
            tab_width: 2,
            logical_operator_newline: LogicalOperatorNewline::Before,
            from_clause_layout: FromClauseLayout::NewLine,
            expression_width: 50,
            lines_between_queries: 1,
            preserve_empty_lines: false,
            dense_operators: false,
            newline_before_semicolon: false,
            param_types: None,
        }
    }
}

impl SqlFormatterSettings {
    /// Reads an already-normalised settings object (the engine's
    /// `normalizeSqlFormatterSettings` / `parseSqlFormatterConfig` output).
    pub fn from_normalized(value: &Value) -> Result<Self, serde_json::Error> {
        Self::deserialize(value)
    }

    /// The JSON object stored under `editorSettings.sqlFormatter`.
    pub fn to_value(&self) -> Value {
        serde_json::to_value(self).expect("formatter settings serialise")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_matches_settings_defaults_json() {
        let stored = crate::settings::editor::editor_defaults().get("sqlFormatter").expect("sqlFormatter default");
        assert_eq!(&SqlFormatterSettings::default().to_value(), stored);
        assert_eq!(SqlFormatterSettings::from_normalized(stored).unwrap(), SqlFormatterSettings::default());
    }

    #[test]
    fn param_types_keep_absent_keys_absent() {
        let mut settings = SqlFormatterSettings::default();
        settings.param_types = Some(ParamTypes { named: Some(vec!["@".into()]), ..ParamTypes::default() });
        assert_eq!(settings.to_value()["paramTypes"], serde_json::json!({ "named": ["@"] }));
    }

    #[test]
    fn unknown_or_invalid_values_are_not_normalised_here() {
        let mut value = SqlFormatterSettings::default().to_value();
        value["keywordCase"] = "title".into();
        assert!(SqlFormatterSettings::from_normalized(&value).is_err());
    }
}
