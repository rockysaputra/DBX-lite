//! Keyword lists and casing (SC:27-748, SC:3942-3968, SC:5223-5232).

use super::data::data;
use super::{js_regex, KeywordCase};

const NON_ORACLE_COMPLETION_WORDS: &[&str] =
    &["BIGSERIAL", "BOOLEAN", "ELSEIF", "LIMIT", "LOCALTIME", "SERIAL", "STRING", "TEXT", "TIME", "USE"];

/// `isOracleLikeDatabase`.
pub fn is_oracle_like(database_type: Option<&str>) -> bool {
    matches!(database_type, Some("oracle" | "oceanbase-oracle"))
}

const DORIS_KEYWORDS: &[&str] = &[
    "COMMENT",
    "MATERIALIZED",
    "MATERIALIZED VIEW",
    "DISTRIBUTED BY HASH",
    "DUPLICATE KEY",
    "AGGREGATE KEY",
    "UNIQUE KEY",
    "PRIMARY KEY",
    "PROPERTIES",
    "PARTITION BY",
    "BUCKETS",
    "LATERAL VIEW",
    "EXPLODE",
    "ARRAY",
    "MAP",
    "STRUCT",
    "BITMAP",
    "HLL",
];
const STARROCKS_KEYWORDS: &[&str] = &[
    "COMMENT",
    "MATERIALIZED",
    "MATERIALIZED VIEW",
    "DISTRIBUTED BY HASH",
    "DUPLICATE KEY",
    "PROPERTIES",
    "PARTITION BY",
    "BUCKETS",
    "LATERAL VIEW",
];

/// `DATABASE_SQL_KEYWORDS[databaseType]`.
fn database_keywords(database_type: &str) -> Option<Vec<String>> {
    let d = data();
    let owned = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    Some(match database_type {
        "mysql" => d.mysql_sql_keywords.clone(),
        "postgres" => d.postgres_sql_keywords.clone(),
        "sqlite" | "rqlite" | "turso" | "cloudflare-d1" => d.sqlite_sql_keywords.clone(),
        "sqlserver" => d.sqlserver_sql_keywords.clone(),
        "oracle" | "oceanbase-oracle" => d.oracle_sql_keywords.clone(),
        "manticoresearch" => d.manticore_sql_keywords.clone(),
        "duckdb" | "clickhouse" | "dameng" | "kingbase" | "vastbase" | "spark" | "iotdb" => owned(&["COMMENT"]),
        "doris" => owned(DORIS_KEYWORDS),
        "starrocks" => owned(STARROCKS_KEYWORDS),
        _ => return None,
    })
}

fn unique(items: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    items.into_iter().filter(|item| seen.insert(item.clone())).collect()
}

/// `activeSqlKeywords(databaseType)`.
pub fn active_sql_keywords(database_type: Option<&str>) -> Vec<String> {
    if database_type == Some("mongodb") {
        return Vec::new();
    }
    let d = data();
    let keywords = match database_type {
        Some(db) => unique(d.common_sql_keywords.iter().cloned().chain(database_keywords(db).unwrap_or_default())),
        None => unique(d.sql_keywords.iter().cloned()),
    };
    if is_oracle_like(database_type) {
        keywords.into_iter().filter(|keyword| !NON_ORACLE_COMPLETION_WORDS.contains(&keyword.as_str())).collect()
    } else {
        keywords
    }
}

/// `applySqlKeywordCase`: lower, otherwise upper.
pub fn keyword_case(value: &str, case: KeywordCase) -> String {
    if case == KeywordCase::Lower {
        value.to_lowercase()
    } else {
        value.to_uppercase()
    }
}

/// `applySqlFunctionCase`.
pub fn function_case(value: &str, case: KeywordCase) -> String {
    match case {
        KeywordCase::Lower => value.to_lowercase(),
        KeywordCase::Upper => value.to_uppercase(),
        KeywordCase::Preserve => value.to_string(),
    }
}

/// `applyGeneratedSqlTemplateKeywordCase`: AS / INTERVAL / OVER / PARTITION / BY / ORDER outside
/// `${...}` fields follow the keyword case.
pub fn template_keyword_case(value: &str, case: KeywordCase) -> String {
    let field = js_regex!(r"\$\{[^}]*\}");
    let mut out = String::new();
    let mut last = 0;
    let apply = |part: &str| {
        js_regex!(r"\b(?:AS|INTERVAL|OVER|PARTITION|BY|ORDER)\b")
            .replace_all(part, |caps: &regex::Captures| keyword_case(&caps[0], case))
            .into_owned()
    };
    for found in field.find_iter(value) {
        out.push_str(&apply(&value[last..found.start()]));
        out.push_str(found.as_str());
        last = found.end();
    }
    out.push_str(&apply(&value[last..]));
    out
}

/// `keywordJoiner`.
pub fn keyword_joiner(case: KeywordCase) -> &'static str {
    if case == KeywordCase::Lower {
        " and "
    } else {
        " AND "
    }
}
