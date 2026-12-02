//! Connection URL parsing: `lib/connection/connectionUrl.ts` (`parseConnectionUrl`,
//! `applyParsedConnectionUrl`) for the Lite schemes and the JDBC forms Lite types use
//! (`jdbc:sqlserver:`, `jdbc:oracle:`, `jdbc:informix-sqli:`, generic `jdbc:<scheme>:`), and the
//! URL field placeholder (`connectionPresentation.ts` `connectionUrlPlaceholder`).
//!
//! `new URL()` is the WHATWG parser in the `url` crate. Schemes of types Lite does not offer
//! (OceanBase, Hive, H2, ZooKeeper, Meilisearch, …) are `UnsupportedScheme`; see
//! `docs/gpui/parity-gaps.md`.

use std::fmt;

use dbx_core::models::connection::ConnectionConfig;
use serde::Serialize;
use serde_json::{Map, Value};

use super::js::{self, js_regex, DOT, WS};
use super::profiles::database_type;

/// `ParsedConnectionUrl` (connectionUrl.ts:5-23); `None` fields are absent in TS. `Debug`
/// redacts the password and the connection string (a MongoDB URL carries the credentials).
#[derive(Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ParsedConnectionUrl {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub db_type: String,
    pub driver_profile: String,
    pub driver_label: String,
    pub host: String,
    pub port: u16,
    pub username: String,
    pub password: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub database: Option<String>,
    pub url_params: String,
    pub ssl: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub connection_string: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub oracle_connection_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub use_mongo_url: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port_explicit: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub api_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_path: Option<String>,
}

impl fmt::Debug for ParsedConnectionUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let redacted = |secret: &str| if secret.is_empty() { "" } else { "<redacted>" };
        f.debug_struct("ParsedConnectionUrl")
            .field("name", &self.name)
            .field("db_type", &self.db_type)
            .field("driver_profile", &self.driver_profile)
            .field("driver_label", &self.driver_label)
            .field("host", &self.host)
            .field("port", &self.port)
            .field("username", &self.username)
            .field("password", &redacted(&self.password))
            .field("database", &self.database)
            // Free-text params may carry `password=` (Postgres / Redis / JDBC query strings).
            .field("url_params", &redacted_url_params(&self.url_params))
            .field("ssl", &self.ssl)
            .field("connection_string", &self.connection_string.as_deref().map(redacted))
            .field("oracle_connection_type", &self.oracle_connection_type)
            .field("use_mongo_url", &self.use_mongo_url)
            .field("port_explicit", &self.port_explicit)
            .field("api_path", &self.api_path)
            .field("base_path", &self.base_path)
            .finish()
    }
}

/// `url_params` with each secret-named value replaced by its Keychain placeholder, for Debug.
fn redacted_url_params(params: &str) -> String {
    crate::secrets::connection::split_text("url_params", params).map_or_else(|| params.to_string(), |(text, _)| text)
}

/// The errors `parseConnectionUrl` throws; `Display` is the Vue message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UrlError {
    Empty,
    Invalid,
    UnsupportedScheme(String),
}

impl fmt::Display for UrlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            UrlError::Empty => f.write_str("Connection URL is empty"),
            UrlError::Invalid => f.write_str("Invalid connection URL"),
            UrlError::UnsupportedScheme(scheme) => write!(f, "Unsupported connection URL scheme: {scheme}"),
        }
    }
}

impl std::error::Error for UrlError {}

struct SchemeProfile {
    db_type: &'static str,
    profile: &'static str,
    label: &'static str,
    default_port: u16,
}

const fn sp(db_type: &'static str, profile: &'static str, label: &'static str, default_port: u16) -> SchemeProfile {
    SchemeProfile { db_type, profile, label, default_port }
}

/// `SCHEME_PROFILES` (connectionUrl.ts:32-86), Lite types only.
const SCHEME_PROFILES: &[(&str, SchemeProfile)] = &[
    ("mysql", sp("mysql", "mysql", "MySQL", 3306)),
    ("mariadb", sp("mysql", "mariadb", "MariaDB", 3306)),
    ("postgres", sp("postgres", "postgres", "PostgreSQL", 5432)),
    ("postgresql", sp("postgres", "postgres", "PostgreSQL", 5432)),
    ("redis", sp("redis", "redis", "Redis", 6379)),
    ("rediss", sp("redis", "redis", "Redis", 6379)),
    ("mongodb", sp("mongodb", "mongodb", "MongoDB", 27017)),
    ("mongodb+srv", sp("mongodb", "mongodb", "MongoDB", 27017)),
    ("dynamodb", sp("dynamodb", "dynamodb", "Amazon DynamoDB", 443)),
    ("clickhouse", sp("clickhouse", "clickhouse", "ClickHouse", 8123)),
    ("sqlserver", sp("sqlserver", "sqlserver", "SQL Server", 1433)),
    ("mssql", sp("sqlserver", "sqlserver", "SQL Server", 1433)),
    ("oracle", sp("oracle", "oracle", "Oracle", 1521)),
    ("elasticsearch", sp("elasticsearch", "elasticsearch", "Elasticsearch", 9200)),
    ("informix-sqli", sp("informix", "informix", "Informix", 9088)),
    ("iris", sp("iris", "iris", "IRIS", 1972)),
    ("victoriametrics", sp("victoriametrics", "victoriametrics", "VictoriaMetrics", 8428)),
];

/// `HTTP_SELECTED_PROFILES` (connectionUrl.ts:88-103), Lite types only.
const HTTP_SELECTED_PROFILES: &[&str] = &["clickhouse", "dynamodb", "elasticsearch", "victoriametrics"];

fn scheme_profile(scheme: &str) -> Option<&'static SchemeProfile> {
    SCHEME_PROFILES.iter().find(|(key, _)| *key == scheme).map(|(_, profile)| profile)
}

/// `connectionProfileForScheme`.
fn connection_profile_for_scheme(scheme: &str, preferred_profile: Option<&str>) -> Option<&'static SchemeProfile> {
    let scheme = js::trim(scheme).to_lowercase();
    let preferred = preferred_profile.map(|p| js::trim(p).to_lowercase()).filter(|p| !p.is_empty());
    if let (true, Some(preferred)) = (scheme == "http" || scheme == "https", preferred) {
        return HTTP_SELECTED_PROFILES.contains(&preferred.as_str()).then(|| scheme_profile(&preferred)).flatten();
    }
    scheme_profile(&scheme)
}

fn port_or_invalid(value: f64) -> Result<u16, UrlError> {
    // A port JS keeps but u16 cannot hold (fraction, > 65535) only comes from malformed input.
    js::port(value).ok_or(UrlError::Invalid)
}

/// `Number(text) || defaultPort`.
fn number_or_default(text: &str, default_port: u16) -> Result<u16, UrlError> {
    let value = js::number(text);
    if value.is_nan() || value == 0.0 {
        Ok(default_port)
    } else {
        port_or_invalid(value)
    }
}

fn decode_percent_escapes(value: &str) -> String {
    js_regex!(r"%([0-9a-fA-F]{2})")
        .replace_all(value, |c: &regex::Captures| char::from(u8::from_str_radix(&c[1], 16).unwrap()).to_string())
        .into_owned()
}

fn encode_mongo_user_info_part(value: &str) -> String {
    js::encode_uri_component(&decode_percent_escapes(value))
}

/// `normalizeMongoConnectionString`: re-encodes the userinfo of a MongoDB URL.
pub fn normalize_mongo_connection_string(value: &str) -> String {
    let input = js::trim(value);
    let re = js_regex!(format!(r"(?i)^(mongodb(?:\+srv)?://)(?:({DOT}+)@)?"));
    let Some(caps) = re.captures(input) else { return input.to_string() };
    let Some(userinfo) = caps.get(2) else { return input.to_string() };
    let mut parts = userinfo.as_str().split(':');
    let username = parts.next().unwrap_or_default();
    let password = parts.collect::<Vec<_>>().join(":");
    let encoded_password =
        if password.is_empty() { String::new() } else { format!(":{}", encode_mongo_user_info_part(&password)) };
    format!(
        "{}{}{encoded_password}@{}",
        &caps[1],
        encode_mongo_user_info_part(username),
        &input[caps.get(0).unwrap().end()..]
    )
}

fn database_from_path(pathname: &str) -> Option<String> {
    let value = pathname.trim_start_matches('/');
    (!value.is_empty()).then(|| js::decode_url_part(value.split('/').next().unwrap_or_default()))
}

fn parse_mongo_url(source: &str) -> Result<Option<ParsedConnectionUrl>, UrlError> {
    let re = js_regex!(format!(r"^(mongodb(?:\+srv)?)://(?:({DOT}+)@)?([^/]+)(/[^?]*)?(\?{DOT}*)?$"));
    let Some(caps) = re.captures(source) else { return Ok(None) };
    let scheme = caps[1].to_lowercase();
    let profile = scheme_profile(&scheme).expect("mongodb schemes are in the table");
    let group = |i: usize| caps.get(i).map_or("", |m| m.as_str());
    let (userinfo, hosts, pathname, search) = (group(2), group(3), group(4), group(5));

    let decoded = js::decode_url_part(userinfo);
    let mut credentials = decoded.split(':');
    let username = credentials.next().unwrap_or_default().to_string();
    let password = credentials.collect::<Vec<_>>().join(":");

    let first_host = hosts.split(',').next().unwrap_or_default();
    let (host, port) = if first_host.starts_with('[') {
        match first_host.find(']') {
            Some(end) => {
                let rest = &first_host[end + 1..];
                let port = match rest.strip_prefix(':') {
                    Some(port) => number_or_default(port, profile.default_port)?,
                    None => profile.default_port,
                };
                (first_host[1..end].to_string(), port)
            }
            // JS `substring(1, -1)` swaps to `substring(0, 1)`.
            None => ("[".to_string(), profile.default_port),
        }
    } else if let Some(colon) = first_host.rfind(':') {
        (first_host[..colon].to_string(), number_or_default(&first_host[colon + 1..], profile.default_port)?)
    } else {
        (first_host.to_string(), profile.default_port)
    };

    Ok(Some(ParsedConnectionUrl {
        name: None,
        db_type: profile.db_type.into(),
        driver_profile: profile.profile.into(),
        driver_label: profile.label.into(),
        host,
        port,
        username,
        password,
        database: database_from_path(pathname),
        url_params: search.strip_prefix('?').unwrap_or(search).to_string(),
        ssl: scheme == "mongodb+srv",
        connection_string: Some(normalize_mongo_connection_string(source)),
        oracle_connection_type: None,
        use_mongo_url: Some(true),
        port_explicit: None,
        api_path: None,
        base_path: None,
    }))
}

fn dynamodb_region_from_host(hostname: &str) -> Option<String> {
    let re = js_regex!(r"^dynamodb(?:-fips)?\.([a-z0-9-]+)\.(?:amazonaws\.com(?:\.cn)?|api\.aws)$");
    re.captures(&hostname.to_lowercase()).map(|c| c[1].to_string())
}

/// `[rawKey, ...rest] = part.split("=")`: the key and the text after the first `=`.
fn split_param(part: &str) -> (&str, &str) {
    part.split_once('=').unwrap_or((part, ""))
}

fn query_param_values<'a>(params: &'a str, key: &'a str) -> impl Iterator<Item = String> + 'a {
    let key = key.to_lowercase();
    params.split(['&', ';']).filter(|part| !part.is_empty()).filter_map(move |part| {
        let (raw_key, rest) = split_param(part);
        (js::decode_url_part(raw_key).to_lowercase() == key).then(|| js::trim(&js::decode_url_part(rest)).to_string())
    })
}

/// `queryParamValue` (first match).
fn query_param_value(params: &str, key: &str) -> Option<String> {
    query_param_values(params, key).next()
}

/// `queryParamLastValue`.
fn query_param_last_value(params: &str, key: &str) -> Option<String> {
    query_param_values(params, key).last()
}

/// `connectionNameParam`.
fn connection_name_param(parsed: &url::Url) -> Option<String> {
    parsed
        .query_pairs()
        .filter(|(key, _)| key.to_lowercase() == "name")
        .map(|(_, value)| js::trim(&value).to_string())
        .find(|name| !name.is_empty())
}

/// `stripConnectionNameParam`.
fn strip_connection_name_param(params: &str) -> String {
    if params.is_empty() {
        return String::new();
    }
    params
        .split('&')
        .filter(|part| part.is_empty() || js::trim(&js::decode_url_part(split_param(part).0)).to_lowercase() != "name")
        .collect::<Vec<_>>()
        .join("&")
}

struct MysqlCredentials {
    username: Option<String>,
    password: Option<String>,
    url_params: String,
}

/// `extractMysqlCredentialParams`.
fn extract_mysql_credential_params(params: &str) -> MysqlCredentials {
    let (mut username, mut password, mut found) = (None, None, false);
    let mut url_params = Vec::new();
    for part in params.split(['&', ';']).filter(|part| !part.is_empty()) {
        let (raw_key, rest) = split_param(part);
        match js::trim(&js::decode_url_part(raw_key)).to_lowercase().as_str() {
            "user" => {
                username = Some(js::trim(&js::decode_url_part(rest)).to_string());
                found = true;
            }
            "password" => {
                password = Some(js::trim(&js::decode_url_part(rest)).to_string());
                found = true;
            }
            _ => url_params.push(part),
        }
    }
    MysqlCredentials { username, password, url_params: if found { url_params.join("&") } else { params.to_string() } }
}

/// `urlParamsRequireTls` (the Dameng branch is not Lite).
fn url_params_require_tls(db_type: &str, params: &str) -> bool {
    let truthy = |v: &str| matches!(v, "true" | "1" | "yes" | "on");
    if db_type == "mysql" {
        let require_ssl = query_param_last_value(params, "require_ssl").map(|v| v.to_lowercase());
        if matches!(require_ssl.as_deref(), Some("true" | "1" | "yes")) {
            return true;
        }
        let ssl_mode = query_param_last_value(params, "ssl-mode")
            .filter(|v| !v.is_empty())
            .or_else(|| query_param_last_value(params, "sslmode"))
            .unwrap_or_default()
            .to_lowercase()
            .replacen('-', "_", 1);
        if matches!(ssl_mode.as_str(), "required" | "require" | "verify_ca" | "verify_identity") {
            return true;
        }
        if require_ssl.is_some() || !ssl_mode.is_empty() {
            return false;
        }
        let param = |key: &str| query_param_last_value(params, key).unwrap_or_default().to_lowercase();
        if matches!(param("useSSL").as_str(), "false" | "0" | "no" | "off") {
            return false;
        }
        return truthy(&param("requireSSL")) || truthy(&param("verifyServerCertificate"));
    }
    if matches!(db_type, "postgres" | "redshift" | "kwdb") {
        let ssl_mode = query_param_value(params, "sslmode").unwrap_or_default().to_lowercase();
        return matches!(ssl_mode.as_str(), "require" | "verify-ca" | "verify-full");
    }
    false
}

fn base(profile: &SchemeProfile, host: String, port: u16) -> ParsedConnectionUrl {
    ParsedConnectionUrl {
        name: None,
        db_type: profile.db_type.into(),
        driver_profile: profile.profile.into(),
        driver_label: profile.label.into(),
        host,
        port,
        username: String::new(),
        password: String::new(),
        database: None,
        url_params: String::new(),
        ssl: false,
        connection_string: None,
        oracle_connection_type: None,
        use_mongo_url: None,
        port_explicit: None,
        api_path: None,
        base_path: None,
    }
}

fn digits_port(m: Option<regex::Match<'_>>, default_port: u16) -> Result<u16, UrlError> {
    m.map_or(Ok(default_port), |m| port_or_invalid(js::number(m.as_str())))
}

/// `parseJdbcSqlServerUrl`.
fn parse_jdbc_sql_server_url(source: &str) -> Result<Option<ParsedConnectionUrl>, UrlError> {
    let re = js_regex!(format!(r"(?i)^jdbc:sqlserver://([^;:/]+)(?::([0-9]+))?(?:;({DOT}*))?$"));
    let Some(caps) = re.captures(source) else { return Ok(None) };
    let profile = scheme_profile("sqlserver").unwrap();
    let (mut user, mut password, mut database_name, mut database) = (None, None, None, None);
    let mut url_params = Vec::new();
    for part in caps.get(3).map_or("", |m| m.as_str()).split(';').filter(|p| !p.is_empty()) {
        let (raw_key, value) = split_param(part);
        match js::trim(raw_key).to_lowercase().as_str() {
            "databasename" => database_name = Some(value),
            "database" => database = Some(value),
            "user" => user = Some(value),
            "password" => password = Some(value),
            _ => url_params.push(part),
        }
    }
    let mut parsed = base(profile, caps[1].to_string(), digits_port(caps.get(2), profile.default_port)?);
    parsed.port_explicit = caps.get(2).map(|_| true);
    parsed.username = js::decode_url_part(user.unwrap_or_default());
    parsed.password = js::decode_url_part(password.unwrap_or_default());
    let database = database_name.filter(|v| !v.is_empty()).or(database).unwrap_or_default();
    parsed.database = Some(js::decode_url_part(database)).filter(|v| !v.is_empty());
    parsed.url_params = url_params.join(";");
    Ok(Some(parsed))
}

/// `oracleDescriptorValue` for the four keys the descriptor parser reads.
fn oracle_descriptor_value(source: &str, key: &str) -> Option<String> {
    let re = match key {
        "HOST" => js_regex!(format!(r"(?i)\(HOST{WS}*={WS}*([^\)]+)\)")),
        "PORT" => js_regex!(format!(r"(?i)\(PORT{WS}*={WS}*([^\)]+)\)")),
        "SERVICE_NAME" => js_regex!(format!(r"(?i)\(SERVICE_NAME{WS}*={WS}*([^\)]+)\)")),
        "SID" => js_regex!(format!(r"(?i)\(SID{WS}*={WS}*([^\)]+)\)")),
        other => unreachable!("unknown Oracle descriptor key {other}"),
    };
    re.captures(source).map(|c| js::trim(&c[1]).to_string())
}

/// `parseJdbcOracleUrl` (descriptor, `@//host:port/service` and `@host:port:SID`).
fn parse_jdbc_oracle_url(source: &str) -> Result<Option<ParsedConnectionUrl>, UrlError> {
    let profile = scheme_profile("oracle").unwrap();
    if js_regex!(format!(r"(?i)^jdbc:oracle:thin:@{WS}*\(({DOT}+)\){WS}*$")).is_match(source) {
        let Some(host) = oracle_descriptor_value(source, "HOST").filter(|h| !h.is_empty()) else { return Ok(None) };
        let port = oracle_descriptor_value(source, "PORT").filter(|p| !p.is_empty());
        let service_name = oracle_descriptor_value(source, "SERVICE_NAME").filter(|v| !v.is_empty());
        let sid = oracle_descriptor_value(source, "SID").filter(|v| !v.is_empty());
        let port = match port {
            Some(port) => port_or_invalid(js::number(&port))?,
            None => profile.default_port,
        };
        let mut parsed = base(profile, host, port);
        parsed.oracle_connection_type =
            Some(if sid.is_some() && service_name.is_none() { "sid" } else { "service_name" }.into());
        parsed.database = service_name.or(sid);
        parsed.connection_string = Some(source.to_string());
        return Ok(Some(parsed));
    }
    let forms = [
        (
            js_regex!(format!(r"(?i)^jdbc:oracle:thin:@//([^:/?#]+)(?::([0-9]+))?/([^?]+)(?:\?({DOT}*))?$")),
            "service_name",
        ),
        (js_regex!(format!(r"(?i)^jdbc:oracle:thin:@([^:/?#]+)(?::([0-9]+))?:([^?]+)(?:\?({DOT}*))?$")), "sid"),
    ];
    for (re, kind) in forms {
        if let Some(caps) = re.captures(source) {
            let mut parsed = base(profile, caps[1].to_string(), digits_port(caps.get(2), profile.default_port)?);
            parsed.database = Some(js::decode_url_part(&caps[3]));
            parsed.url_params = caps.get(4).map_or("", |m| m.as_str()).to_string();
            parsed.oracle_connection_type = Some(kind.into());
            return Ok(Some(parsed));
        }
    }
    Ok(None)
}

/// `parseJdbcInformixUrl`.
fn parse_jdbc_informix_url(source: &str) -> Result<Option<ParsedConnectionUrl>, UrlError> {
    let re = js_regex!(
        r"(?i)^jdbc:informix-sqli://(?:([^@/?#]*)@)?(\[[^\]]+\]|[^:/?#]+)(?::([0-9]+))?/([^:?#]*)(?::([^?#]*))?"
    );
    let Some(caps) = re.captures(source) else { return Ok(None) };
    let profile = scheme_profile("informix-sqli").unwrap();
    let host = caps[2].strip_prefix('[').unwrap_or(&caps[2]);
    let host = host.strip_suffix(']').unwrap_or(host).to_string();
    let mut parsed = base(profile, host, digits_port(caps.get(3), profile.default_port)?);
    let userinfo = caps.get(1).map_or("", |m| m.as_str());
    let (user, password) = userinfo.split_once(':').unwrap_or((userinfo, ""));
    parsed.username = js::decode_url_part(user);
    parsed.password = js::decode_url_part(password);
    parsed.database = Some(js::decode_url_part(caps.get(4).map_or("", |m| m.as_str())));
    parsed.url_params = caps.get(5).map_or("", |m| m.as_str()).to_string();
    Ok(Some(parsed))
}

/// `parseConnectionUrl(value, preferredProfile)`.
pub fn parse_connection_url(value: &str, preferred_profile: Option<&str>) -> Result<ParsedConnectionUrl, UrlError> {
    let input = js::trim(value);
    if input.is_empty() {
        return Err(UrlError::Empty);
    }
    for parser in [parse_jdbc_informix_url, parse_jdbc_oracle_url, parse_jdbc_sql_server_url] {
        if let Some(parsed) = parser(input)? {
            return Ok(parsed);
        }
    }
    let is_jdbc = input.get(..5).is_some_and(|p| p.eq_ignore_ascii_case("jdbc:"));
    let source = if is_jdbc { &input[5..] } else { input };

    if let Some(parsed) = parse_mongo_url(source)? {
        return Ok(parsed);
    }

    let parsed = url::Url::parse(source).map_err(|_| UrlError::Invalid)?;
    let scheme = parsed.scheme().to_lowercase();
    let Some(profile) = connection_profile_for_scheme(&scheme, preferred_profile) else {
        return Err(UrlError::UnsupportedScheme(scheme));
    };

    let url_params = parsed.query().unwrap_or_default();
    let name = connection_name_param(&parsed);
    let url_params_without_name = strip_connection_name_param(url_params);
    let fragment = js::trim(&js::decode_url_part(parsed.fragment().unwrap_or_default())).to_lowercase();
    let parsed_url_params = if profile.db_type == "redis" && fragment == "insecure" {
        [url_params_without_name.as_str(), "insecure=true"]
            .iter()
            .filter(|p| !p.is_empty())
            .copied()
            .collect::<Vec<_>>()
            .join("&")
    } else {
        url_params_without_name
    };
    let jdbc_credentials =
        (is_jdbc && profile.db_type == "mysql").then(|| extract_mysql_credential_params(&parsed_url_params));
    let host = parsed.host_str().unwrap_or_default().to_string();
    let username = js::decode_url_part(parsed.username());
    let password = js::decode_url_part(parsed.password().unwrap_or_default());

    if profile.db_type == "mongodb" {
        let mut result = base(profile, host, parsed.port().unwrap_or(profile.default_port));
        result.username = username;
        result.password = password;
        result.database = database_from_path(parsed.path());
        result.url_params = parsed_url_params;
        result.ssl = scheme == "mongodb+srv";
        result.connection_string = Some(normalize_mongo_connection_string(source));
        result.use_mongo_url = Some(true);
        return Ok(result);
    }

    let (credential_username, credential_password, effective_url_params) = match jdbc_credentials {
        Some(c) => (c.username, c.password, c.url_params),
        None => (None, None, parsed_url_params),
    };
    let mut result = base(profile, host, parsed.port().unwrap_or(profile.default_port));
    result.name = name;
    result.port_explicit = (profile.db_type == "sqlserver" && parsed.port().is_some()).then_some(true);
    result.username = credential_username.unwrap_or(username);
    result.password = credential_password.unwrap_or(password);
    result.database = match profile.db_type {
        "victoriametrics" => Some("metrics".into()),
        "dynamodb" => dynamodb_region_from_host(&result.host),
        _ => database_from_path(parsed.path()),
    };
    result.ssl = scheme == "rediss"
        || scheme == "https"
        || url_params_require_tls(profile.db_type, &effective_url_params)
        || (profile.db_type == "mysql" && result.host.to_lowercase().ends_with(".tidbcloud.com"));
    result.url_params = effective_url_params;
    if profile.db_type == "victoriametrics" {
        result.api_path = Some(parsed.path().trim_end_matches('/').to_string());
    }
    Ok(result)
}

fn should_preserve_credential_free_url_credentials(config: &ConnectionConfig, parsed: &ParsedConnectionUrl) -> bool {
    let current_profile = config.driver_profile.as_deref().map(js::trim).unwrap_or_default();
    parsed.db_type == config.db_type.as_str()
        && (current_profile.is_empty() || parsed.driver_profile == current_profile)
        && parsed.username.is_empty()
        && parsed.password.is_empty()
}

fn parsed_external_config(existing: Option<Value>, parsed: &ParsedConnectionUrl) -> Option<Value> {
    let record = |existing: Option<Value>| match existing {
        Some(Value::Object(map)) => map,
        _ => Map::new(),
    };
    match parsed.db_type.as_str() {
        "victoriametrics" => {
            let mut next = record(existing);
            let api_path = parsed.api_path.clone().filter(|p| !p.is_empty()).unwrap_or_else(|| "/prometheus".into());
            next.insert("apiPath".into(), Value::String(api_path));
            Some(Value::Object(next))
        }
        "sqlserver" => {
            let mut next = record(existing);
            next.remove("port_explicit");
            if parsed.port_explicit == Some(true) {
                next.insert("portExplicit".into(), Value::Bool(true));
            } else {
                next.remove("portExplicit");
            }
            (!next.is_empty()).then_some(Value::Object(next))
        }
        _ => existing,
    }
}

/// `applyParsedConnectionUrl`: writes a parsed URL into the form. A `db_type` dbx-core does not
/// know (only a hand-built `ParsedConnectionUrl` can carry one) leaves the form unchanged.
pub fn apply_parsed_connection_url(config: &mut ConnectionConfig, parsed: &ParsedConnectionUrl) {
    let Some(db_type) = database_type(&parsed.db_type) else { return };
    let preserve = should_preserve_credential_free_url_credentials(config, parsed);
    let keep = |current: &str, parsed: &str| {
        if preserve && !current.is_empty() {
            current.to_string()
        } else {
            parsed.to_string()
        }
    };
    let username = keep(&config.username, &parsed.username);
    let password = keep(&config.password, &parsed.password);
    let database = if parsed.db_type == "dynamodb" {
        [parsed.database.as_deref(), config.database.as_deref()]
            .into_iter()
            .flatten()
            .find(|d| !d.is_empty())
            .unwrap_or("us-east-1")
            .to_string()
            .into()
    } else {
        parsed.database.clone()
    };

    config.db_type = db_type;
    config.driver_profile = Some(parsed.driver_profile.clone());
    config.driver_label = Some(parsed.driver_label.clone());
    config.host = parsed.host.clone();
    config.port = parsed.port;
    if let Some(name) = parsed.name.as_deref().map(js::trim).filter(|n| !n.is_empty()) {
        config.name = name.to_string();
    }
    config.username = username;
    config.password = password;
    config.database = database;
    config.url_params = Some(parsed.url_params.clone());
    config.ssl = parsed.ssl;
    config.connection_string = parsed.connection_string.clone();
    config.oracle_connection_type = parsed.oracle_connection_type.clone();
    config.external_config = parsed_external_config(config.external_config.take(), parsed);
}

/// `connectionUrlPlaceholder` (connectionPresentation.ts:164-278).
pub fn connection_url_placeholder(db_type: &str, driver_profile: Option<&str>) -> &'static str {
    match db_type {
        "mysql" | "doris" | "starrocks" | "manticoresearch" => "mysql://user:password@host:port/database",
        "postgres" | "gaussdb" | "kwdb" | "yashandb" | "redshift" | "questdb" => {
            "postgresql://user:password@host:port/database"
        }
        "redis" => "redis://:password@host:port/0",
        "etcd" => "etcd://host:2379",
        "zookeeper" => "zookeeper://host:2181",
        "consul" => "http://host:8500",
        "sqlite" => "sqlite:///absolute/path/to/database.db",
        "rqlite" => "http://user:password@host:4001",
        "turso" => "https://[your-db]-[org].turso.io",
        "cloudflare-d1" => "https://api.cloudflare.com/client/v4/accounts/{account_id}/d1/database/{database_id}",
        "duckdb" => "duckdb:///absolute/path/to/database.duckdb",
        "access" => "jdbc:ucanaccess:///absolute/path/to/database.accdb",
        "mongodb" => "mongodb://user:password@host:port/database",
        "dynamodb" => "https://dynamodb.us-east-1.amazonaws.com",
        "clickhouse" => "clickhouse://user:password@host:port/database",
        "sqlserver" => "mssql://user:password@host:port/database",
        "oracle" => "oracle://user:password@host:port/service_name",
        "elasticsearch" | "easysearch" | "qdrant" | "milvus" | "weaviate" | "chromadb" => {
            "http://user:password@host:port"
        }
        "meilisearch" => "http://host:port/base/path",
        "dameng" => "dm://user:password@host:port",
        "kingbase" => "kingbase8://user:password@host:54321/database",
        "tdengine" => "tdengine://user:password@host:6041/database",
        "oscar" => "oscar://user:password@host:2003/database",
        "xugu" => "xugu://user:password@host:5138/database",
        "iotdb" => "iotdb://user:password@host:6667/root.test",
        "bigquery" => "bigquery://https://www.googleapis.com/bigquery/v2:443/project-id",
        "spanner" => "spanner:///projects/{project}/instances/{instance}/databases/{database}",
        "iris" if driver_profile == Some("cache") => "cache://user:password@host:port/namespace",
        "iris" => "iris://user:password@host:port/namespace",
        "influxdb" => "influxdb://user:password@host:port/database",
        "influxdb3" => "influxdb3://token@host:8181/database",
        "victoriametrics" => "http://user:password@host:port/prometheus",
        "jdbc" => "jdbc:mysql://host:3306/database",
        _ => "postgresql://user:password@host:port/database",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_never_prints_the_password() {
        for input in [
            "mysql://alice:s3cretPw@h/db",
            "mongodb://alice:s3cretPw@h1,h2/db",
            "jdbc:sqlserver://h;user=alice;password=s3cretPw",
        ] {
            let parsed = parse_connection_url(input, None).unwrap();
            assert_eq!(parsed.password, "s3cretPw");
            let debug = format!("{parsed:?}");
            assert!(!debug.contains("s3cretPw"), "{debug}");
            assert!(debug.contains("<redacted>") && debug.contains("alice"), "{debug}");
        }
        let no_password = format!("{:?}", parse_connection_url("mysql://h/db", None).unwrap());
        assert!(!no_password.contains("<redacted>"), "{no_password}");
    }

    #[test]
    fn debug_never_prints_url_param_secrets() {
        for input in [
            "postgresql://h/db?sslmode=require&password=s3cretPw",
            "jdbc:postgresql://h/db?user=alice&password=s3cretPw",
            "redis://h:6379/0?password=s3cretPw",
        ] {
            let parsed = parse_connection_url(input, None).unwrap();
            let debug = format!("{parsed:?}");
            assert!(!debug.contains("s3cretPw"), "{input}: {debug}");
        }
        let params = js::SearchParams::parse("a=1&password=s3cretPw");
        let debug = format!("{params:?}");
        assert!(!debug.contains("s3cretPw") && debug.contains("password"), "{debug}");
    }

    #[test]
    fn apply_ignores_an_unknown_db_type() {
        let mut config: ConnectionConfig = serde_json::from_value(serde_json::json!({
            "id": "c", "name": "n", "db_type": "mysql", "host": "h", "port": 3306, "username": "u", "password": "p"
        }))
        .unwrap();
        let before = config.clone();
        let mut parsed = parse_connection_url("postgres://x:y@other/db", None).unwrap();
        parsed.db_type = "no-such-type".into();
        apply_parsed_connection_url(&mut config, &parsed);
        assert!(config == before, "form changed for an unknown db_type");
    }

    #[test]
    fn oracle_descriptor_values_use_each_key() {
        let parsed = parse_connection_url(
            "jdbc:oracle:thin:@(DESCRIPTION=(ADDRESS=(HOST = h1)(PORT=1600))(CONNECT_DATA=(SID=XE)))",
            None,
        )
        .unwrap();
        assert_eq!((parsed.host.as_str(), parsed.port, parsed.database.as_deref()), ("h1", 1600, Some("XE")));
        assert_eq!(parsed.oracle_connection_type.as_deref(), Some("sid"));
    }
}
