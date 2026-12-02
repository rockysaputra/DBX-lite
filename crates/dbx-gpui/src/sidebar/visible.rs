//! Which databases and schemas the sidebar lists (`lib/database/visibleDatabases.ts`):
//! the saved `visible_databases` / `visible_database_patterns` / `visible_schemas` lists and the
//! system-name rules behind "Show system schemas". The dialog that edits them is P2.8.

use std::collections::HashSet;

use dbx_core::models::connection::ConnectionConfig;
use regex::Regex;

use crate::connections::js;
use crate::connections::rules::{connection_uses_connection_root_schema_mode, effective_database_type};

const MYSQL_SYSTEM: &[&str] = &["information_schema", "mysql", "performance_schema", "sys"];
const PG_TEMPLATES: &[&str] = &["template0", "template1"];
const ORACLE_SYSTEM: &[&str] = &[
    "anonymous",
    "appqossys",
    "audsys",
    "ctxsys",
    "dbsnmp",
    "dvf",
    "dvsys",
    "exfsys",
    "flows_files",
    "gsmadmin_internal",
    "mddata",
    "mdsys",
    "mgmt_view",
    "olapsys",
    "orddata",
    "ordplugins",
    "ordsys",
    "outln",
    "owbsys",
    "remote_scheduler_agent",
    "si_informtn_schema",
    "sys",
    "sysback",
    "sysdg",
    "syskm",
    "system",
    "wmsys",
    "xdb",
    "xs$null",
];
const OCEANBASE_ORACLE_EXTRA: &[&str] = &[
    "apex_public_user",
    "dbsfwuser",
    "dgpdb_int",
    "dip",
    "ggsys",
    "gsmcatuser",
    "gsmrootuser",
    "gsmuser",
    "lbacsys",
    "ojvmsys",
    "ops$oracle",
    "oracle_ocm",
    "pdbadmin",
    "sysbackup",
    "sysman",
    "sysrac",
];
const DAMENG_SYSTEM: &[&str] = &[
    "_sys_statistics",
    "ctisys",
    "dba",
    "sys",
    "sys_dba",
    "sys_phm",
    "sysauditor",
    "sysdba",
    "sysdbo",
    "syssso",
    "system",
];
const GAUSS_SCHEMAS: &[&str] = &[
    "blockchain",
    "coverage",
    "cstore",
    "db4ai",
    "dbe_perf",
    "dbe_pldebugger",
    "dbe_pldeveloper",
    "dbe_sql_util",
    "information_schema",
    "pg_catalog",
    "pg_toast",
    "pkg_service",
    "snapshot",
    "sqladvisor",
    "xmltype",
];
const PG_LIKE_SCHEMAS: &[&str] = &["information_schema", "pg_catalog", "pg_toast"];
const PG_LIKE_PREFIXES: &[&str] = &["pg_temp_", "pg_toast_temp_"];

/// `SYSTEM_DATABASE_RULES[type]`.
fn system_database_names(db_type: &str) -> Option<Vec<&'static str>> {
    let names: Vec<&'static str> = match db_type {
        "mysql" | "doris" | "starrocks" | "manticoresearch" | "goldendb" | "gbase" => MYSQL_SYSTEM.to_vec(),
        "postgres" | "gaussdb" | "kwdb" | "opengauss" | "questdb" | "kingbase" | "highgo" | "uxdb" | "vastbase"
        | "redshift" => PG_TEMPLATES.to_vec(),
        "clickhouse" => vec!["information_schema", "system"],
        "tdengine" => vec!["information_schema", "performance_schema"],
        "sqlserver" => vec!["master", "model", "msdb", "tempdb"],
        "mongodb" => vec!["admin", "config", "local"],
        "oracle" => ORACLE_SYSTEM.to_vec(),
        "dameng" => DAMENG_SYSTEM.to_vec(),
        "saphana" => vec!["_sys_afl", "_sys_bi", "_sys_bic", "_sys_repo", "_sys_statistics", "sys"],
        "cassandra" => vec![
            "system",
            "system_auth",
            "system_distributed",
            "system_schema",
            "system_traces",
            "system_views",
            "system_virtual_schema",
        ],
        "neo4j" => vec!["system"],
        "snowflake" => vec!["snowflake", "snowflake_sample_data"],
        _ => return None,
    };
    Some(names)
}

struct SystemNameRules {
    exact: Vec<&'static str>,
    prefixes: Vec<&'static str>,
    contains: Vec<&'static str>,
}

/// `SYSTEM_SCHEMA_RULES[type]`.
fn system_schema_rules(db_type: &str) -> Option<SystemNameRules> {
    let rules = |exact: Vec<&'static str>, prefixes: Vec<&'static str>, contains: Vec<&'static str>| SystemNameRules {
        exact,
        prefixes,
        contains,
    };
    Some(match db_type {
        "oracle" => rules(ORACLE_SYSTEM.to_vec(), vec![], vec![]),
        "oceanbase-oracle" => {
            rules([ORACLE_SYSTEM, OCEANBASE_ORACLE_EXTRA].concat(), vec!["apex_", "flows_"], vec!["$"])
        }
        "dameng" => rules(DAMENG_SYSTEM.to_vec(), vec![], vec![]),
        "postgres" | "kwdb" | "questdb" | "highgo" | "vastbase" => {
            rules(PG_LIKE_SCHEMAS.to_vec(), PG_LIKE_PREFIXES.to_vec(), vec![])
        }
        "gaussdb" | "opengauss" => rules(GAUSS_SCHEMAS.to_vec(), vec!["pg_temp_", "pg_toast_temp_", "dbe_"], vec![]),
        "kingbase" => rules(
            vec![
                "anon",
                "dbms_job",
                "dbms_scheduler",
                "dbms_sql",
                "information_schema",
                "kdb_schedule",
                "perf",
                "pg_bitmapindex",
                "pg_catalog",
                "pg_toast",
                "src_restrict",
                "sys",
                "sys_catalog",
                "sys_hm",
                "sysaudit",
                "sysmac",
                "wmsys",
            ],
            vec!["dbms_", "pg_temp_", "pg_toast_temp_", "sys_temp_", "sys_toast_temp_", "xlog_"],
            vec![],
        ),
        _ => return None,
    })
}

/// `visibleDatabaseFilterIsEnabled`: any list, even an empty one.
pub fn visible_database_filter_is_enabled(visible: Option<&Vec<String>>) -> bool {
    visible.is_some()
}

/// `visibleDatabasePatternsAreEnabled`.
pub fn visible_database_patterns_are_enabled(patterns: Option<&Vec<String>>) -> bool {
    patterns.is_some_and(|patterns| patterns.iter().any(|pattern| !js::trim(pattern).is_empty()))
}

/// `visibleDatabasePatternRegExp`: SQL LIKE (`%` any run, `_` one character, case sensitive).
/// `None` for a pattern that does not compile (it matches nothing).
fn pattern_regex(pattern: &str) -> Option<Regex> {
    let mut source = String::from("^");
    for ch in js::trim(pattern).chars() {
        match ch {
            '%' => source.push_str("(?s:.*)"),
            '_' => source.push_str("(?s:.)"),
            other => source.push_str(&regex::escape(&other.to_string())),
        }
    }
    source.push('$');
    Regex::new(&source).ok()
}

fn matches_visible_patterns(name: &str, patterns: Option<&Vec<String>>) -> bool {
    if !visible_database_patterns_are_enabled(patterns) {
        return false;
    }
    patterns.into_iter().flatten().any(|pattern| pattern_regex(pattern).is_some_and(|regex| regex.is_match(name)))
}

/// `filterVisibleDatabaseNames`: the explicit list and the patterns are a union (#7164).
pub fn filter_visible_database_names(
    names: Vec<String>,
    visible: Option<&Vec<String>>,
    patterns: Option<&Vec<String>>,
) -> Vec<String> {
    let exact_enabled = visible_database_filter_is_enabled(visible);
    if !exact_enabled && !visible_database_patterns_are_enabled(patterns) {
        return names;
    }
    let exact: HashSet<&str> = visible.into_iter().flatten().map(String::as_str).collect();
    names.into_iter().filter(|name| exact.contains(name.as_str()) || matches_visible_patterns(name, patterns)).collect()
}

/// `isSystemDatabaseName`.
pub fn is_system_database_name(db_type: &str, name: &str) -> bool {
    let lower = name.to_lowercase();
    system_database_names(db_type).is_some_and(|names| names.contains(&lower.as_str()))
}

/// `isSystemSchemaName`.
pub fn is_system_schema_name(db_type: &str, name: &str) -> bool {
    let lower = name.to_lowercase();
    let Some(rules) = system_schema_rules(db_type) else { return false };
    rules.exact.contains(&lower.as_str())
        || rules.prefixes.iter().any(|prefix| lower.starts_with(prefix))
        || rules.contains.iter().any(|part| lower.contains(part))
}

/// `filterDatabaseNamesForConnection`.
pub fn filter_database_names(names: Vec<String>, config: &ConnectionConfig) -> Vec<String> {
    let visible = config.visible_databases.as_ref();
    let patterns = config.visible_database_patterns.as_ref();
    if visible_database_filter_is_enabled(visible) || visible_database_patterns_are_enabled(patterns) {
        return filter_visible_database_names(names, visible, patterns);
    }
    // `filterDatabaseNamesForVisiblePicker`.
    if config.db_type.as_str() == "gbase" && config.driver_profile.as_deref() == Some("gbase8s") {
        return names;
    }
    let db_type = effective_database_type(config);
    names.into_iter().filter(|name| !is_system_database_name(db_type, name)).collect()
}

/// `filterSchemaNamesForVisiblePicker`.
pub fn filter_schema_names_for_picker(
    names: Vec<String>,
    config: &ConnectionConfig,
    show_system_schemas: bool,
) -> Vec<String> {
    if show_system_schemas {
        return names;
    }
    let current_schema = js::trim(&config.username).to_lowercase();
    // OceanBase Oracle logins embed the tenant ("user@tenant"): keep the login schema visible
    // in both forms (#8145).
    let current_user_part = current_schema.split('@').next().unwrap_or_default().to_string();
    let db_type = effective_database_type(config);
    names
        .into_iter()
        .filter(|name| {
            let lower = name.to_lowercase();
            lower == current_schema || lower == current_user_part || !is_system_schema_name(db_type, name)
        })
        .collect()
}

/// `filterSchemaNamesForConnection`. `database` is `"_"` for the single-database sentinel.
pub fn filter_schema_names(
    names: Vec<String>,
    config: &ConnectionConfig,
    database: &str,
    show_system_schemas: bool,
) -> Vec<String> {
    let filter_database = if database == "_" { "" } else { database };
    if let Some(visible) = config.visible_schemas.as_ref().and_then(|schemas| schemas.get(filter_database)) {
        let visible: HashSet<&str> = visible.iter().map(String::as_str).collect();
        return names.into_iter().filter(|name| visible.contains(name.as_str())).collect();
    }
    let visible = config.visible_databases.as_ref();
    let patterns = config.visible_database_patterns.as_ref();
    if connection_uses_connection_root_schema_mode(config)
        && (visible_database_filter_is_enabled(visible) || visible_database_patterns_are_enabled(patterns))
    {
        return filter_visible_database_names(names, visible, patterns);
    }
    filter_schema_names_for_picker(names, config, show_system_schemas)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    fn config(fields: Value) -> ConnectionConfig {
        let mut fields = fields;
        for (key, value) in [
            ("id", json!("c1")),
            ("name", json!("Conn")),
            ("host", json!("h")),
            ("port", json!(0)),
            ("username", json!("")),
            ("password", json!("")),
        ] {
            fields.as_object_mut().unwrap().entry(key).or_insert(value);
        }
        serde_json::from_value(fields).unwrap()
    }

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|name| name.to_string()).collect()
    }

    #[test]
    fn system_databases_are_hidden_by_default() {
        let mysql = config(json!({ "db_type": "mysql" }));
        assert_eq!(filter_database_names(names(&["Information_Schema", "shop", "sys"]), &mysql), ["shop"]);
        let sqlite = config(json!({ "db_type": "sqlite" }));
        assert_eq!(filter_database_names(names(&["main", "sys"]), &sqlite), ["main", "sys"]);
    }

    #[test]
    fn explicit_list_and_patterns_are_a_union() {
        let both = config(
            json!({ "db_type": "mysql", "visible_databases": ["a"], "visible_database_patterns": ["app\\_%", "x_z"] }),
        );
        let all = names(&["a", "b", "app_1", "appx", "xyz", "xz"]);
        // `\` is a literal in LIKE here (Vue escapes it for the RegExp), so "app\_%" matches "app\" + any.
        assert_eq!(filter_database_names(all.clone(), &both), ["a", "xyz"]);
        let empty_list = config(json!({ "db_type": "mysql", "visible_databases": [] }));
        assert!(filter_database_names(all, &empty_list).is_empty());
    }

    #[test]
    fn schema_picker_keeps_the_login_schema_and_honours_show_system() {
        let pg = config(json!({ "db_type": "postgres", "username": "Pg_Catalog" }));
        assert_eq!(
            filter_schema_names(names(&["pg_catalog", "information_schema", "public"]), &pg, "db", false),
            ["pg_catalog", "public"]
        );
        assert_eq!(filter_schema_names(names(&["pg_catalog", "public"]), &pg, "db", true), ["pg_catalog", "public"]);
        let plain = config(json!({ "db_type": "postgres" }));
        assert_eq!(filter_schema_names(names(&["pg_temp_3", "pg_toast", "public"]), &plain, "db", false), ["public"]);
    }

    #[test]
    fn visible_schemas_bucket_wins_and_oracle_uses_the_database_lists() {
        let pg = config(json!({ "db_type": "postgres", "visible_schemas": { "db": ["audit"] } }));
        assert_eq!(filter_schema_names(names(&["audit", "public"]), &pg, "db", false), ["audit"]);
        let oracle = config(json!({ "db_type": "oracle", "visible_databases": ["HR"] }));
        assert_eq!(filter_schema_names(names(&["HR", "SYS", "SCOTT"]), &oracle, "", false), ["HR"]);
        let oracle_default = config(json!({ "db_type": "oracle" }));
        assert_eq!(filter_schema_names(names(&["HR", "SYS", "SCOTT"]), &oracle_default, "", false), ["HR", "SCOTT"]);
    }
}
