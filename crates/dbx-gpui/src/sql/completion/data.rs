//! The lists `scripts/gpui/sql-completion-data.mjs` exports from the Vue sources (`data.json`),
//! parsed once on first use.

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use serde::Deserialize;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClickHouseFunction {
    pub name: String,
    pub kind: String,
    pub category: String,
    /// `signatures[*].parameterGroups`.
    pub signatures: Vec<Vec<Vec<String>>>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub preferred_signature: Option<usize>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub aliases: Vec<String>,
    #[serde(default)]
    pub combinators: Option<bool>,
    #[serde(default)]
    pub generated: Option<bool>,
}

#[derive(Debug, Deserialize)]
struct ClickHouseData {
    ordered: Vec<ClickHouseFunction>,
    aggregates: Vec<ClickHouseFunction>,
}

#[derive(Debug, Deserialize)]
struct PinyinRange {
    from: u32,
    to: u32,
    letters: String,
}

type Signatures = Vec<(String, Vec<String>)>;

#[allow(non_snake_case)]
#[derive(Debug, Deserialize)]
struct ScLists {
    SQL_KEYWORDS: Vec<String>,
    COMMON_SQL_KEYWORDS: Vec<String>,
    POSTGRES_SQL_KEYWORDS: Vec<String>,
    MYSQL_SQL_KEYWORDS: Vec<String>,
    MANTICORESEARCH_SQL_KEYWORDS: Vec<String>,
    SQLITE_SQL_KEYWORDS: Vec<String>,
    SQLSERVER_SQL_KEYWORDS: Vec<String>,
    HIGH_FREQUENCY_KEYWORDS: Vec<String>,
    DDL_ONLY_KEYWORDS: Vec<String>,
    WINDOW_FUNCTIONS: Vec<String>,
    SQL_FUNCTION_SIGNATURES: Signatures,
    POSTGRES_FUNCTION_SIGNATURES: Signatures,
    MYSQL_FUNCTION_SIGNATURES: Signatures,
    DUAL_ROLE_SQL_KEYWORDS: Vec<String>,
    SQLITE_FUNCTION_SIGNATURES: Signatures,
    SQLSERVER_FUNCTION_SIGNATURES: Signatures,
    SQLSERVER_DATEPART_FUNCTIONS: Vec<String>,
    SQLSERVER_DATEPART_VALUES: Vec<String>,
    MANTICORESEARCH_FUNCTION_SIGNATURES: Signatures,
    MYSQL_FUNCTION_APPLY_TEMPLATES: Vec<(String, String)>,
    COMMON_SQL_FUNCTION_NAMES: Vec<String>,
    SQL_ALIAS_RESERVED_WORDS: Vec<String>,
    JOIN_MODIFIER_KEYWORD_PHRASES: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Raw {
    clickhouse: ClickHouseData,
    oracle_keywords: Vec<String>,
    alias_keyword_words: Vec<String>,
    sqlserver_identifier_keywords: Vec<String>,
    cloudflare_d1_common_function_names: Vec<String>,
    doris_signatures: Signatures,
    doris_docs: Vec<(String, String)>,
    pinyin: Vec<PinyinRange>,
    pinyin_exceptions: HashMap<String, String>,
    sc: ScLists,
    data_type_keywords: Vec<String>,
    postgres_reserved_identifier_keywords: Vec<String>,
    mysql_only_reserved_identifier_keywords: Vec<String>,
}

/// Every runtime list, ready to look up.
pub struct Data {
    pub clickhouse_ordered: Vec<ClickHouseFunction>,
    pub clickhouse_aggregates: Vec<ClickHouseFunction>,
    pub sql_keywords: Vec<String>,
    pub common_sql_keywords: Vec<String>,
    pub postgres_sql_keywords: Vec<String>,
    pub mysql_sql_keywords: Vec<String>,
    pub manticore_sql_keywords: Vec<String>,
    pub sqlite_sql_keywords: Vec<String>,
    pub sqlserver_sql_keywords: Vec<String>,
    pub oracle_sql_keywords: Vec<String>,
    pub high_frequency_keywords: HashSet<String>,
    pub ddl_only_keywords: HashSet<String>,
    pub data_type_keywords: HashSet<String>,
    pub window_functions: Vec<String>,
    pub dual_role_keywords: HashSet<String>,
    pub sql_function_signatures: Signatures,
    pub postgres_function_signatures: Signatures,
    pub mysql_function_signatures: Signatures,
    pub sqlite_function_signatures: Signatures,
    pub sqlserver_function_signatures: Signatures,
    pub manticore_function_signatures: Signatures,
    pub doris_function_signatures: Signatures,
    pub doris_function_docs: HashMap<String, String>,
    pub mysql_function_apply_templates: HashMap<String, String>,
    pub common_sql_function_names: HashSet<String>,
    pub cloudflare_d1_common_function_names: HashSet<String>,
    pub sqlserver_datepart_functions: HashSet<String>,
    pub sqlserver_datepart_values: Vec<String>,
    pub alias_reserved_words: HashSet<String>,
    pub alias_keyword_words: HashSet<String>,
    pub join_modifier_keyword_phrases: Vec<String>,
    /// `POSTGRES_IDENTIFIER_KEYWORDS`: SQL_KEYWORDS lowercased.
    pub postgres_identifier_keywords: HashSet<String>,
    /// `SQLSERVER_IDENTIFIER_KEYWORDS`.
    pub sqlserver_identifier_keywords: HashSet<String>,
    pub postgres_reserved_identifier_keywords: HashSet<String>,
    pub mysql_only_reserved_identifier_keywords: HashSet<String>,
    pinyin: Vec<PinyinRange>,
    pinyin_exceptions: HashMap<u32, String>,
}

fn set(items: &[String]) -> HashSet<String> {
    items.iter().cloned().collect()
}

impl Data {
    /// `pinyinFirstLetters` of one Han character (the empty string when unknown).
    pub fn pinyin_first(&self, c: char) -> Option<&str> {
        let code = c as u32;
        let range = self.pinyin.iter().find(|range| (range.from..=range.to).contains(&code))?;
        let offset = (code - range.from) as usize;
        let letter = range.letters.as_bytes().get(offset)?;
        match letter {
            b'.' => None,
            b'*' => self.pinyin_exceptions.get(&code).map(String::as_str),
            _ => range.letters.get(offset..offset + 1),
        }
    }
}

/// The parsed `data.json`.
pub fn data() -> &'static Data {
    static DATA: OnceLock<Data> = OnceLock::new();
    DATA.get_or_init(|| {
        let raw: Raw = serde_json::from_str(include_str!("data.json")).expect("sql completion data.json is valid");
        let sc = raw.sc;
        Data {
            clickhouse_ordered: raw.clickhouse.ordered,
            clickhouse_aggregates: raw.clickhouse.aggregates,
            postgres_identifier_keywords: sc.SQL_KEYWORDS.iter().map(|k| k.to_lowercase()).collect(),
            sql_keywords: sc.SQL_KEYWORDS,
            common_sql_keywords: sc.COMMON_SQL_KEYWORDS,
            postgres_sql_keywords: sc.POSTGRES_SQL_KEYWORDS,
            mysql_sql_keywords: sc.MYSQL_SQL_KEYWORDS,
            manticore_sql_keywords: sc.MANTICORESEARCH_SQL_KEYWORDS,
            sqlite_sql_keywords: sc.SQLITE_SQL_KEYWORDS,
            sqlserver_sql_keywords: sc.SQLSERVER_SQL_KEYWORDS,
            oracle_sql_keywords: raw.oracle_keywords,
            high_frequency_keywords: set(&sc.HIGH_FREQUENCY_KEYWORDS),
            ddl_only_keywords: set(&sc.DDL_ONLY_KEYWORDS),
            data_type_keywords: set(&raw.data_type_keywords),
            window_functions: sc.WINDOW_FUNCTIONS,
            dual_role_keywords: set(&sc.DUAL_ROLE_SQL_KEYWORDS),
            sql_function_signatures: sc.SQL_FUNCTION_SIGNATURES,
            postgres_function_signatures: sc.POSTGRES_FUNCTION_SIGNATURES,
            mysql_function_signatures: sc.MYSQL_FUNCTION_SIGNATURES,
            sqlite_function_signatures: sc.SQLITE_FUNCTION_SIGNATURES,
            sqlserver_function_signatures: sc.SQLSERVER_FUNCTION_SIGNATURES,
            manticore_function_signatures: sc.MANTICORESEARCH_FUNCTION_SIGNATURES,
            doris_function_signatures: raw.doris_signatures,
            doris_function_docs: raw.doris_docs.into_iter().collect(),
            mysql_function_apply_templates: sc.MYSQL_FUNCTION_APPLY_TEMPLATES.into_iter().collect(),
            common_sql_function_names: set(&sc.COMMON_SQL_FUNCTION_NAMES),
            cloudflare_d1_common_function_names: set(&raw.cloudflare_d1_common_function_names),
            sqlserver_datepart_functions: set(&sc.SQLSERVER_DATEPART_FUNCTIONS),
            sqlserver_datepart_values: sc.SQLSERVER_DATEPART_VALUES,
            alias_reserved_words: set(&sc.SQL_ALIAS_RESERVED_WORDS),
            alias_keyword_words: set(&raw.alias_keyword_words),
            join_modifier_keyword_phrases: sc.JOIN_MODIFIER_KEYWORD_PHRASES,
            sqlserver_identifier_keywords: set(&raw.sqlserver_identifier_keywords),
            postgres_reserved_identifier_keywords: set(&raw.postgres_reserved_identifier_keywords),
            mysql_only_reserved_identifier_keywords: set(&raw.mysql_only_reserved_identifier_keywords),
            pinyin: raw.pinyin,
            pinyin_exceptions: raw
                .pinyin_exceptions
                .into_iter()
                .filter_map(|(code, letters)| u32::from_str_radix(&code, 16).ok().map(|code| (code, letters)))
                .collect(),
        }
    })
}
