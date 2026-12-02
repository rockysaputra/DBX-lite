//! The JDBC URL reader of `dbeaverImport.ts` (`parseJdbcUrl`, with user and password) and of
//! `datagripImport.ts` (`parseJdbcUrl`, a different one: no credentials, BigQuery and file URLs).
//! The two differ in small ways, so they are two functions.

use serde_json::Value;

use super::common::{get_number, js_number};
use crate::connections::js::{self, js_regex, DOT};

/// `"service_name"` or `"sid"`.
pub(super) type OracleKind = &'static str;

/// What the DBeaver reader fills in; `None` / 0 stand for JS `undefined` / falsy.
#[derive(Default)]
pub(super) struct DbeaverUrl {
    pub host: Option<String>,
    pub port: f64,
    pub database: Option<String>,
    pub params: Option<String>,
    pub username: Option<String>,
    pub password: Option<String>,
    pub oracle: Option<OracleKind>,
}

fn port_of(captured: Option<regex::Match>) -> f64 {
    get_number(js_number(captured.map(|m| Value::String(m.as_str().to_string())).as_ref()))
}

/// `parseJdbcUrl` of dbeaverImport.ts. `default_port` is `profile.port`.
pub(super) fn parse_dbeaver(url: &str, default_port: u16) -> DbeaverUrl {
    let mut result = DbeaverUrl::default();
    let source = js::trim(url);
    if source.is_empty() {
        return result;
    }
    let without_jdbc = js_regex!(r"(?i)^jdbc:".to_string()).replace(source, "").into_owned();

    let sql_server = js_regex!(format!(r"(?i)^sqlserver://([^;:/]+)(?::([0-9]+))?(?:;({DOT}*))?"));
    if let Some(m) = sql_server.captures(&without_jdbc) {
        result.host = m.get(1).map(|g| g.as_str().to_string());
        result.port = port_of(m.get(2));
        for part in m.get(3).map_or("", |g| g.as_str()).split(';') {
            let (key, value) = match part.split_once('=') {
                Some((key, value)) => (key, value),
                None => (part, ""),
            };
            if key.eq_ignore_ascii_case("databasename") || key.eq_ignore_ascii_case("database") {
                result.database = Some(value.to_string());
            } else if key.eq_ignore_ascii_case("user") {
                result.username = Some(value.to_string());
            } else if key.eq_ignore_ascii_case("password") {
                result.password = Some(value.to_string());
            }
        }
        return result;
    }

    let oracle_service = js_regex!(r"(?i)^oracle:thin:@//([^:/]+)(?::([0-9]+))?/([^?]+)".to_string());
    if let Some(m) = oracle_service.captures(&without_jdbc) {
        result.host = m.get(1).map(|g| g.as_str().to_string());
        result.port = port_of(m.get(2));
        result.database = m.get(3).map(|g| g.as_str().to_string());
        result.oracle = Some("service_name");
        return result;
    }

    let oracle_sid = js_regex!(r"(?i)^oracle:thin:@([^:/]+)(?::([0-9]+))?:([^?]+)".to_string());
    if let Some(m) = oracle_sid.captures(&without_jdbc) {
        result.host = m.get(1).map(|g| g.as_str().to_string());
        result.port = port_of(m.get(2));
        result.database = m.get(3).map(|g| g.as_str().to_string());
        result.oracle = Some("sid");
        return result;
    }

    let sqlite = js_regex!(format!(r"(?i)^sqlite:({DOT}+)$"));
    if let Some(m) = sqlite.captures(&without_jdbc) {
        result.host = m.get(1).map(|g| g.as_str().to_string());
        return result;
    }

    // `new URL(withoutJdbc)`: any failure after this point returns what was read so far.
    let Ok(parsed) = url::Url::parse(&without_jdbc) else { return result };
    let hostname = parsed.host_str().unwrap_or("");
    if hostname.is_empty() {
        return result;
    }
    result.host = Some(hostname.to_string());
    result.port = parsed.port().map_or(f64::from(default_port), f64::from);
    let first_segment = parsed.path().trim_start_matches('/').split('/').next().unwrap_or("");
    result.database = (!first_segment.is_empty()).then(|| first_segment.to_string());
    result.params = Some(parsed.query().unwrap_or("").to_string());
    match js::decode_uri_component(parsed.username()) {
        Some(username) => result.username = Some(username),
        None => return result,
    }
    match js::decode_uri_component(parsed.password().unwrap_or("")) {
        Some(password) => result.password = Some(password),
        None => return result,
    }
    result
}

/// What the DataGrip reader fills in.
#[derive(Default)]
pub(super) struct DatagripUrl {
    pub host: String,
    pub port: f64,
    pub database: String,
    pub oracle: Option<OracleKind>,
}

/// `expandPathMacros`: Vue's `window` branch finds no `process`, so `$USER_HOME$` becomes `~`.
fn expand_path_macros(value: &str) -> String {
    value.replace("$USER_HOME$", "~")
}

/// `parseJdbcUrl` of datagripImport.ts.
pub(super) fn parse_datagrip(jdbc_url: &str) -> DatagripUrl {
    let stripped = js_regex!(r"(?i)^jdbc:".to_string()).replace(jdbc_url, "").into_owned();
    let url = js::trim(&stripped);
    let mut result = DatagripUrl::default();

    let sql_server = js_regex!(format!(r"(?i)^sqlserver://([^;:/]+)(?::([0-9]+))?(?:;({DOT}*))?"));
    if let Some(m) = sql_server.captures(url) {
        result.host = m[1].to_string();
        result.port = port_of(m.get(2));
        for part in m.get(3).map_or("", |g| g.as_str()).split(';') {
            let (key, value) = part.split_once('=').unwrap_or((part, ""));
            if key.eq_ignore_ascii_case("databasename") || key.eq_ignore_ascii_case("database") {
                result.database = value.to_string();
            }
        }
        return result;
    }

    let oracle_service = js_regex!(r"(?i)^oracle:thin:@//([^:/]+)(?::([0-9]+))?/([^?]+)".to_string());
    if let Some(m) = oracle_service.captures(url) {
        result.host = m[1].to_string();
        result.port = port_of(m.get(2));
        result.database = m[3].to_string();
        result.oracle = Some("service_name");
        return result;
    }

    let oracle_sid = js_regex!(r"(?i)^oracle:thin:@([^:/]+)(?::([0-9]+))?:([^?]+)".to_string());
    if let Some(m) = oracle_sid.captures(url) {
        result.host = m[1].to_string();
        result.port = port_of(m.get(2));
        result.database = m[3].to_string();
        result.oracle = Some("sid");
        return result;
    }

    // SQLite / DuckDB file path: jdbc:sqlite:path/to/file.db
    let file = js_regex!(format!(r"(?i)^(sqlite|duckdb):({DOT}+)$"));
    if let Some(m) = file.captures(url) {
        result.host = expand_path_macros(m[2].split('?').next().unwrap_or(""));
        if !m[1].eq_ignore_ascii_case("sqlite") {
            result.database = result.host.clone();
        }
        return result;
    }

    // BigQuery: jdbc:bigquery://host;ProjectId=xxx
    let bigquery = js_regex!(format!(r"(?i)^bigquery://([^;]+)(?:;({DOT}+))?"));
    if let Some(m) = bigquery.captures(url) {
        result.host = m[1].to_string();
        for part in m.get(2).map_or("", |g| g.as_str()).split(';') {
            let (key, value) = part.split_once('=').unwrap_or((part, ""));
            if key.eq_ignore_ascii_case("projectid") || key.eq_ignore_ascii_case("project") {
                result.database = value.to_string();
            }
        }
        return result;
    }

    // Generic authority form: jdbc:<sub>://[user[:pass]@]host[:port][/database][?params]
    let Some(scheme_end) = url.find("://") else { return result };
    let remainder = url[scheme_end + 3..].split('?').next().unwrap_or("");
    let (authority_part, database) = match remainder.find('/') {
        Some(slash) => (&remainder[..slash], &remainder[slash + 1..]),
        None => (remainder, ""),
    };
    let authority = authority_part.split('@').next_back().unwrap_or("");
    let first_host = authority.split(',').next().filter(|host| !host.is_empty()).unwrap_or(authority);
    if first_host.starts_with('[') {
        if let Some(closing) = first_host.find(']').filter(|&closing| closing > 0) {
            result.host = first_host[1..closing].to_string();
            if first_host[closing + 1..].starts_with(':') {
                result.port = get_number(js::number(&first_host[closing + 2..]));
            }
        }
    } else {
        match first_host.rfind(':').filter(|&colon| colon > 0) {
            Some(colon) => {
                result.host = first_host[..colon].to_string();
                result.port = get_number(js::number(&first_host[colon + 1..]));
            }
            None => result.host = first_host.to_string(),
        }
    }
    result.database = database.to_string();
    result
}

/// `extractSubprotocol`.
pub(super) fn extract_subprotocol(jdbc_url: &str) -> String {
    let url = js::trim(jdbc_url);
    if !url.to_lowercase().starts_with("jdbc:") {
        return String::new();
    }
    // `url.slice(5)` after a case-insensitive prefix check: the prefix is ASCII, 5 bytes.
    url[5..].chars().take_while(|&c| c != ':' && c != '/').collect()
}
