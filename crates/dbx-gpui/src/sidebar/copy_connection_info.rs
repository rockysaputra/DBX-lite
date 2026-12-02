//! "Copy Connection Info": the copy-ready strings of a saved connection.
//!
//! A line-by-line port of `lib/connection/connectionUrlBuilder.ts` (`connectionUrlCopyFormats`,
//! `buildConnectionUrlCopy`) plus the menu wiring of `SidebarTreeRuntimeHost.vue`
//! `connectionUrlCopyMenuItem` / `copyConnectionUrlFormat` (RH:2219-2275). `tests/connection_transfer.rs`
//! replays the `copyConnectionInfo` fixture.
//!
//! Password safety is Vue's: the plain formats never embed the stored password; the three that do
//! ([`UrlCopyFormat::with_password`]) are only listed when a secret exists and the caller confirms
//! before copying. Nothing here logs or prints a config.

use dbx_core::models::connection::ConnectionConfig;

use crate::connections::js;

/// `ConnectionUrlCopyFormat`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum UrlCopyFormat {
    Url,
    UrlWithPassword,
    JdbcUrl,
    JdbcUrlWithCredentials,
    HostPort,
    Dsn,
    DsnWithPassword,
    PsqlCommand,
}

impl UrlCopyFormat {
    /// The names the fixture and Vue use.
    pub fn name(self) -> &'static str {
        match self {
            UrlCopyFormat::Url => "url",
            UrlCopyFormat::UrlWithPassword => "urlWithPassword",
            UrlCopyFormat::JdbcUrl => "jdbcUrl",
            UrlCopyFormat::JdbcUrlWithCredentials => "jdbcUrlWithCredentials",
            UrlCopyFormat::HostPort => "hostPort",
            UrlCopyFormat::Dsn => "dsn",
            UrlCopyFormat::DsnWithPassword => "dsnWithPassword",
            UrlCopyFormat::PsqlCommand => "psqlCommand",
        }
    }

    pub fn from_name(name: &str) -> Option<UrlCopyFormat> {
        UrlCopyFormat::ALL.into_iter().find(|format| format.name() == name)
    }

    pub const ALL: [UrlCopyFormat; 8] = [
        UrlCopyFormat::Url,
        UrlCopyFormat::UrlWithPassword,
        UrlCopyFormat::JdbcUrl,
        UrlCopyFormat::JdbcUrlWithCredentials,
        UrlCopyFormat::HostPort,
        UrlCopyFormat::Dsn,
        UrlCopyFormat::DsnWithPassword,
        UrlCopyFormat::PsqlCommand,
    ];

    /// `CONNECTION_URL_COPY_LABEL_KEYS`.
    pub fn label_key(self) -> &'static str {
        match self {
            UrlCopyFormat::Url => "contextMenu.copyConnectionUrl",
            UrlCopyFormat::UrlWithPassword => "contextMenu.copyConnectionUrlWithPassword",
            UrlCopyFormat::JdbcUrl => "contextMenu.copyJdbcUrl",
            UrlCopyFormat::JdbcUrlWithCredentials => "contextMenu.copyJdbcUrlWithCredentials",
            UrlCopyFormat::HostPort => "contextMenu.copyHostPort",
            UrlCopyFormat::Dsn => "contextMenu.copyDsn",
            UrlCopyFormat::DsnWithPassword => "contextMenu.copyDsnWithPassword",
            UrlCopyFormat::PsqlCommand => "contextMenu.copyPsqlCommand",
        }
    }

    /// `CONNECTION_URL_COPY_WITH_PASSWORD_FORMATS`: the copy asks first.
    pub fn with_password(self) -> bool {
        matches!(
            self,
            UrlCopyFormat::UrlWithPassword | UrlCopyFormat::JdbcUrlWithCredentials | UrlCopyFormat::DsnWithPassword
        )
    }
}

const URL_COPY_UNSUPPORTED: &[&str] =
    &["bigquery", "spanner", "cloudflare-d1", "turso", "nacos", "mq", "mqtt", "hbase"];

const HTTP_URL_DB_TYPES: &[&str] = &[
    "elasticsearch",
    "easysearch",
    "meilisearch",
    "qdrant",
    "milvus",
    "weaviate",
    "chromadb",
    "rqlite",
    "consul",
    "victoriametrics",
    "influxdb",
    "influxdb3",
    "dynamodb",
];

const POSTGRES_WIRE: &[&str] = &[
    "postgres", "redshift", "gaussdb", "questdb", "kwdb", "yashandb", "kingbase", "highgo", "uxdb", "vastbase", "sundb",
];

const PG_JDBC_PREFIXES: &[&str] =
    &["jdbc:postgresql", "jdbc:redshift", "jdbc:gaussdb", "jdbc:opengauss", "jdbc:kingbase8", "jdbc:highgo"];

/// `STANDARD_URL_SCHEMES`.
fn standard_scheme_for(db_type: &str) -> Option<&'static str> {
    Some(match db_type {
        "mysql" | "doris" | "starrocks" | "manticoresearch" | "goldendb" => "mysql",
        "postgres" | "redshift" | "questdb" | "kwdb" | "yashandb" | "highgo" | "uxdb" | "vastbase" | "sundb"
        | "gaussdb" => "postgresql",
        "kingbase" => "kingbase8",
        "sqlserver" => "mssql",
        "oracle" => "oracle",
        "clickhouse" => "clickhouse",
        "mongodb" => "mongodb",
        "redis" => "redis",
        "dameng" => "dm",
        "cassandra" => "cassandra",
        "neo4j" => "bolt",
        "etcd" => "etcd",
        "zookeeper" => "zookeeper",
        "oscar" => "oscar",
        "xugu" => "xugu",
        "iotdb" => "iotdb",
        "iris" => "iris",
        "trino" => "trino",
        "databend" => "databend",
        _ => return None,
    })
}

/// `JDBC_URL_PREFIXES`.
fn jdbc_prefix_table(db_type: &str) -> Option<&'static str> {
    Some(match db_type {
        "mysql" | "doris" | "starrocks" | "manticoresearch" | "goldendb" => "jdbc:mysql",
        "postgres" | "questdb" | "gaussdb" => "jdbc:postgresql",
        "redshift" => "jdbc:redshift",
        "opengauss" => "jdbc:opengauss",
        "kingbase" => "jdbc:kingbase8",
        "highgo" => "jdbc:highgo",
        "clickhouse" => "jdbc:clickhouse",
        "dameng" => "jdbc:dm",
        "hive" | "kyuubi" | "argo" => "jdbc:hive2",
        "impala" => "jdbc:impala",
        "trino" => "jdbc:trino",
        "prestosql" => "jdbc:presto",
        "db2" => "jdbc:db2",
        "vertica" => "jdbc:vertica",
        "firebird" => "jdbc:firebirdsql",
        "databend" => "jdbc:databend",
        "cassandra" => "jdbc:cassandra",
        "neo4j" => "jdbc:neo4j:bolt",
        "ignite" | "ignite3" => "jdbc:ignite:thin",
        "iotdb" => "jdbc:iotdb",
        "iris" => "jdbc:IRIS",
        "oscar" => "jdbc:oscar",
        "xugu" => "jdbc:xugu",
        _ => return None,
    })
}

/// The slice of a connection the builders read.
struct View<'a> {
    config: &'a ConnectionConfig,
    db_type: &'a str,
}

impl<'a> View<'a> {
    fn new(config: &'a ConnectionConfig) -> View<'a> {
        View { config, db_type: config.db_type.as_str() }
    }

    fn profile(&self) -> String {
        js::trim(self.config.driver_profile.as_deref().unwrap_or("")).to_lowercase()
    }

    fn host(&self) -> &str {
        js::trim(&self.config.host)
    }

    fn user(&self) -> &str {
        js::trim(&self.config.username)
    }

    fn explicit(&self) -> &str {
        js::trim(self.config.connection_string.as_deref().unwrap_or(""))
    }

    fn raw_params(&self) -> &str {
        js::trim(self.config.url_params.as_deref().unwrap_or(""))
    }

    fn port(&self) -> u16 {
        self.config.port
    }

    fn database(&self, override_database: Option<&str>) -> String {
        let over = override_database.map(js::trim).unwrap_or("");
        if !over.is_empty() {
            return over.to_string();
        }
        js::trim(self.config.database.as_deref().unwrap_or("")).to_string()
    }

    fn is_local_file(&self) -> bool {
        matches!(self.db_type, "sqlite" | "duckdb" | "access") || (self.db_type == "h2" && self.port() == 0)
    }

    fn should_append_port(&self) -> bool {
        let host = self.host();
        self.port() > 0 && !host.contains(',') && !host.contains("://")
    }

    fn has_secret(&self) -> bool {
        if !self.config.password.is_empty() {
            return true;
        }
        let explicit = self.explicit();
        !explicit.is_empty() && redact_secrets(explicit) != explicit
    }
}

/// `looksLikeConnectionString`: `^[a-z][a-z0-9+.-]*:`.
fn looks_like_connection_string(value: &str) -> bool {
    let mut chars = value.chars();
    if !chars.next().is_some_and(|c| c.is_ascii_alphabetic()) {
        return false;
    }
    for c in chars {
        if c == ':' {
            return true;
        }
        if !(c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-')) {
            return false;
        }
    }
    false
}

/// `connectionSupportsUrlCopy`.
pub fn connection_supports_url_copy(config: &ConnectionConfig) -> bool {
    let view = View::new(config);
    if view.is_local_file() || URL_COPY_UNSUPPORTED.contains(&view.db_type) {
        return false;
    }
    !view.explicit().is_empty() || !view.host().is_empty()
}

fn query_has_param(params: &str, keys: &[&str]) -> bool {
    if params.is_empty() {
        return false;
    }
    params.split(['&', ';']).any(|part| {
        let key = js::trim(part.split('=').next().unwrap_or("")).to_lowercase();
        !key.is_empty() && keys.iter().any(|wanted| *wanted == key)
    })
}

fn join_non_empty(separator: &str, parts: &[String]) -> String {
    parts.iter().filter(|part| !part.is_empty()).cloned().collect::<Vec<_>>().join(separator)
}

/// `formatHostForUrl`.
fn format_host(host: &str) -> String {
    if host.contains("://") || host.contains(',') || host.starts_with('[') {
        return host.to_string();
    }
    if host.contains(':') {
        format!("[{host}]")
    } else {
        host.to_string()
    }
}

fn build_user_info(view: &View, include_password: bool) -> String {
    let user = view.user();
    let password = view.config.password.as_str();
    if include_password {
        return match (user.is_empty(), password.is_empty()) {
            (false, false) => format!("{}:{}@", js::encode_uri_component(user), js::encode_uri_component(password)),
            (false, true) => format!("{}@", js::encode_uri_component(user)),
            (true, false) => format!(":{}@", js::encode_uri_component(password)),
            (true, true) => String::new(),
        };
    }
    if user.is_empty() {
        String::new()
    } else {
        format!("{}@", js::encode_uri_component(user))
    }
}

/// `redactConnectionStringSecrets`.
fn redact_secrets(value: &str) -> String {
    redact_params(&redact_userinfo(value))
}

/// [`redact_secrets`] for the tooltip card (`redactedConnectionString`, TreeItem.vue:504).
pub fn redact_connection_string(value: &str) -> String {
    redact_secrets(value)
}

/// `/(:\/\/[^/\s:@?#;]+):([^@\s/?#;]+)@/g` -> `$1:***@`.
fn redact_userinfo(value: &str) -> String {
    let host_char = |c: char| !(c == '/' || js::is_js_whitespace(c) || matches!(c, ':' | '@' | '?' | '#' | ';'));
    let pass_char = |c: char| !(matches!(c, '@' | '/' | '?' | '#' | ';') || js::is_js_whitespace(c));
    let mut out = String::with_capacity(value.len());
    let mut rest = value;
    while let Some(at) = rest.find("://") {
        let after = &rest[at + 3..];
        let host_len: usize = after.chars().take_while(|c| host_char(*c)).map(char::len_utf8).sum();
        let mut matched = None;
        if host_len > 0 && after[host_len..].starts_with(':') {
            let pass = &after[host_len + 1..];
            let pass_len: usize = pass.chars().take_while(|c| pass_char(*c)).map(char::len_utf8).sum();
            if pass_len > 0 && pass[pass_len..].starts_with('@') {
                matched = Some((host_len, pass_len));
            }
        }
        match matched {
            Some((host_len, pass_len)) => {
                out.push_str(&rest[..at + 3 + host_len]);
                out.push_str(":***@");
                rest = &rest[at + 3 + host_len + 1 + pass_len + 1..];
            }
            None => {
                out.push_str(&rest[..at + 3]);
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// `/([?&;](?:password|pwd|pass|token|secret|key)=)[^&;]*/gi` -> `$1***`.
fn redact_params(value: &str) -> String {
    const KEYS: [&str; 6] = ["password", "pwd", "pass", "token", "secret", "key"];
    let mut out = String::with_capacity(value.len());
    let mut index = 0;
    while index < value.len() {
        let rest = &value[index..];
        let first = rest.chars().next().expect("not empty");
        if matches!(first, '?' | '&' | ';') {
            let tail = &rest[1..];
            let lower = tail.to_ascii_lowercase();
            if let Some(key) = KEYS.iter().find(|key| lower.starts_with(&format!("{key}="))) {
                let head = 1 + key.len() + 1;
                out.push_str(&rest[..head]);
                out.push_str("***");
                let skipped: usize =
                    rest[head..].chars().take_while(|c| !matches!(c, '&' | ';')).map(char::len_utf8).sum();
                index += head + skipped;
                continue;
            }
        }
        out.push(first);
        index += first.len_utf8();
    }
    out
}

fn standard_scheme(view: &View) -> Option<String> {
    let profile = view.profile();
    match view.db_type {
        "mysql" => Some(
            match profile.as_str() {
                "oceanbase" => "oceanbase",
                "mariadb" => "mariadb",
                _ => "mysql",
            }
            .to_string(),
        ),
        "redis" => Some(if view.config.ssl { "rediss" } else { "redis" }.to_string()),
        "gaussdb" => Some(if profile == "gaussdb-m" { "jdbc:gaussdb" } else { "postgresql" }.to_string()),
        "iris" => Some(if profile == "cache" { "cache" } else { "iris" }.to_string()),
        other => {
            if HTTP_URL_DB_TYPES.contains(&other) {
                return Some(if other == "dynamodb" || view.config.ssl { "https" } else { "http" }.to_string());
            }
            standard_scheme_for(other).map(str::to_string)
        }
    }
}

fn strip_leading(value: &str, set: &[char]) -> String {
    value.trim_start_matches(|c| set.contains(&c)).to_string()
}

fn standard_url_query(view: &View, scheme: &str) -> String {
    let raw = strip_leading(view.raw_params(), &['?', '&']);
    let mut extras: Vec<String> = Vec::new();
    if view.config.ssl {
        if matches!(scheme, "postgresql" | "kingbase8" | "jdbc:gaussdb") && !query_has_param(&raw, &["sslmode", "ssl"])
        {
            extras.push("sslmode=require".into());
        } else if scheme == "mysql" && !query_has_param(&raw, &["ssl-mode", "sslmode", "require_ssl", "usessl"]) {
            extras.push("ssl-mode=REQUIRED".into());
        } else if scheme == "mongodb" && !query_has_param(&raw, &["tls", "ssl"]) {
            extras.push("tls=true".into());
        } else if scheme == "clickhouse" && !query_has_param(&raw, &["secure", "ssl"]) {
            extras.push("secure=1".into());
        } else if scheme == "cassandra" && !query_has_param(&raw, &["ssl"]) {
            extras.push("ssl=true".into());
        }
    }
    let mut parts = vec![raw];
    parts.extend(extras);
    join_non_empty("&", &parts)
}

fn build_standard_url(view: &View, database: Option<&str>, include_password: bool) -> Option<String> {
    let explicit = view.explicit();
    let scheme = standard_scheme(view);
    if !explicit.is_empty() && (scheme.is_none() || looks_like_connection_string(explicit)) {
        return Some(if include_password { explicit.to_string() } else { redact_secrets(explicit) });
    }
    let scheme = scheme?;
    let host = view.host();
    if host.is_empty() {
        return None;
    }
    let database = view.database(database);
    let user_info = build_user_info(view, include_password);
    let port = if view.should_append_port() { format!(":{}", view.port()) } else { String::new() };
    let path = if database.is_empty() { String::new() } else { format!("/{}", js::encode_uri_component(&database)) };
    let query = standard_url_query(view, &scheme);
    let query = if query.is_empty() { String::new() } else { format!("?{query}") };
    Some(format!("{scheme}://{user_info}{}{port}{path}{query}", format_host(host)))
}

fn jdbc_prefix_for(view: &View) -> Option<String> {
    let profile = view.profile();
    match view.db_type {
        "mysql" => Some(
            match profile.as_str() {
                "oceanbase" => "jdbc:oceanbase",
                "mariadb" => "jdbc:mariadb",
                _ => "jdbc:mysql",
            }
            .to_string(),
        ),
        "gaussdb" => Some(if profile == "gaussdb-m" { "jdbc:gaussdb" } else { "jdbc:postgresql" }.to_string()),
        "iris" => Some(if profile == "cache" { "jdbc:Cache" } else { "jdbc:IRIS" }.to_string()),
        "gbase" => (profile == "gbase8s").then(|| "jdbc:gbasedbt-sqli".to_string()),
        "tdengine" => Some(if view.port() == 6030 { "jdbc:TAOS" } else { "jdbc:TAOS-RS" }.to_string()),
        other => jdbc_prefix_table(other).map(str::to_string),
    }
}

fn jdbc_credential_params(view: &View, with_credentials: bool) -> Vec<String> {
    if !with_credentials {
        return Vec::new();
    }
    let mut params = Vec::new();
    let user = view.user();
    if !user.is_empty() {
        params.push(format!("user={}", js::encode_uri_component(user)));
    }
    if !view.config.password.is_empty() {
        params.push(format!("password={}", js::encode_uri_component(&view.config.password)));
    }
    params
}

/// `Option<Option<String>>`: `None` is JS `undefined` (not a special dialect), `Some(None)` is
/// `null` (special but not buildable).
fn build_special_jdbc_url(view: &View, database: &str, with_credentials: bool) -> Option<Option<String>> {
    let host = view.host();
    let raw_params = view.raw_params();
    let credentials = jdbc_credential_params(view, with_credentials);
    let port_part = if view.should_append_port() { format!(":{}", view.port()) } else { String::new() };
    let semis = |value: &str| strip_leading(value, &['?', '&']).replace('&', ";");
    match view.db_type {
        "sqlserver" => {
            let mut parts = Vec::new();
            if !database.is_empty() {
                parts.push(format!("databaseName={database}"));
            }
            parts.extend(credentials);
            parts.push(semis(raw_params));
            if view.config.ssl && !query_has_param(raw_params, &["encrypt"]) {
                parts.push("encrypt=true".into());
            }
            let props = join_non_empty(";", &parts);
            let props = if props.is_empty() { String::new() } else { format!(";{props}") };
            Some(Some(format!("jdbc:sqlserver://{}{port_part}{props}", format_host(host))))
        }
        "oracle" => {
            let connection_type = view.config.oracle_connection_type.as_deref().unwrap_or("service_name");
            if connection_type == "tns" {
                let explicit = view.explicit();
                return Some((!explicit.is_empty()).then(|| explicit.to_string()));
            }
            let mut parts = credentials;
            parts.push(strip_leading(raw_params, &['?', '&']));
            let query = join_non_empty("&", &parts);
            let query = if query.is_empty() { String::new() } else { format!("?{query}") };
            if connection_type == "sid" {
                return Some(Some(format!("jdbc:oracle:thin:@{}{port_part}:{database}{query}", format_host(host))));
            }
            Some(Some(format!("jdbc:oracle:thin:@//{}{port_part}/{database}{query}", format_host(host))))
        }
        "saphana" => {
            let mut parts = Vec::new();
            if !database.is_empty() {
                parts.push(format!("databaseName={database}"));
            }
            parts.extend(credentials);
            parts.push(strip_leading(raw_params, &['?', '&']));
            let query = join_non_empty("&", &parts);
            let query = if query.is_empty() { String::new() } else { format!("?{query}") };
            Some(Some(format!("jdbc:sap://{}{port_part}/{query}", format_host(host))))
        }
        "teradata" => {
            let mut parts = Vec::new();
            if view.port() > 0 {
                parts.push(format!("DBS_PORT={}", view.port()));
            }
            if !database.is_empty() {
                parts.push(format!("DATABASE={database}"));
            }
            parts.extend(credentials);
            parts.push(strip_leading(raw_params, &['?', '&']).replace([';', '&'], ","));
            let props = join_non_empty(",", &parts);
            let props = if props.is_empty() { String::new() } else { format!("/{props}") };
            Some(Some(format!("jdbc:teradata://{}{props}", format_host(host))))
        }
        "exasol" => {
            let mut parts = Vec::new();
            if !database.is_empty() {
                parts.push(format!("schema={database}"));
            }
            parts.extend(credentials);
            parts.push(semis(raw_params));
            let props = join_non_empty(";", &parts);
            let props = if props.is_empty() { String::new() } else { format!(";{props}") };
            Some(Some(format!("jdbc:exa:{}{port_part}{props}", format_host(host))))
        }
        "snowflake" => {
            if host.is_empty() {
                return Some(None);
            }
            let mut parts = Vec::new();
            if !database.is_empty() {
                parts.push(format!("db={database}"));
            }
            parts.extend(credentials);
            parts.push(strip_leading(raw_params, &['?', '&']));
            let query = join_non_empty("&", &parts);
            let query = if query.is_empty() { String::new() } else { format!("?{query}") };
            Some(Some(format!("jdbc:snowflake://{}/{query}", format_host(host))))
        }
        "informix" | "gbase" => {
            let prefix =
                if view.db_type == "informix" { Some("jdbc:informix-sqli".to_string()) } else { jdbc_prefix_for(view) };
            let Some(prefix) = prefix else {
                return if view.db_type == "gbase" { Some(None) } else { None };
            };
            let mut parts = vec![strip_leading(raw_params, &['?', ':', '&'])];
            for param in credentials {
                parts.push(js::decode_uri_component(&param).unwrap_or(param));
            }
            let props = join_non_empty(";", &parts);
            let props = if props.is_empty() { String::new() } else { format!(":{props}") };
            Some(Some(format!("{prefix}://{}{port_part}/{database}{props}", format_host(host))))
        }
        _ => None,
    }
}

fn jdbc_query(view: &View, prefix: &str, with_credentials: bool) -> String {
    let raw = strip_leading(view.raw_params(), &['?', '&']);
    let mut parts = jdbc_credential_params(view, with_credentials);
    if !raw.is_empty() {
        parts.push(raw.clone());
    }
    if view.config.ssl {
        if PG_JDBC_PREFIXES.contains(&prefix) && !query_has_param(&raw, &["ssl", "sslmode"]) {
            parts.push("ssl=true".into());
        } else if matches!(prefix, "jdbc:mysql" | "jdbc:mariadb" | "jdbc:oceanbase")
            && !query_has_param(&raw, &["usessl", "sslmode", "requiressl"])
        {
            parts.push("sslMode=REQUIRED".into());
        } else if prefix == "jdbc:clickhouse" && !query_has_param(&raw, &["ssl", "sslmode", "secure"]) {
            parts.push("ssl=true".into());
        }
    }
    join_non_empty("&", &parts)
}

fn starts_with_jdbc(value: &str) -> bool {
    value.get(..5).is_some_and(|head| head.eq_ignore_ascii_case("jdbc:"))
}

fn build_jdbc_url(view: &View, database: Option<&str>, with_credentials: bool) -> Option<String> {
    let explicit = view.explicit();
    if !explicit.is_empty() && starts_with_jdbc(explicit) {
        return Some(if with_credentials { explicit.to_string() } else { redact_secrets(explicit) });
    }
    let host = view.host();
    if host.is_empty() {
        return None;
    }
    let database = view.database(database);
    if let Some(special) = build_special_jdbc_url(view, &database, with_credentials) {
        return special;
    }
    let prefix = jdbc_prefix_for(view)?;
    let port = if view.should_append_port() { format!(":{}", view.port()) } else { String::new() };
    let path = if database.is_empty() { String::new() } else { format!("/{}", js::encode_uri_component(&database)) };
    let query = jdbc_query(view, &prefix, with_credentials);
    let query = if query.is_empty() { String::new() } else { format!("?{query}") };
    Some(format!("{prefix}://{}{port}{path}{query}", format_host(host)))
}

fn build_host_port(view: &View) -> Option<String> {
    let host = view.host();
    if host.is_empty() {
        return None;
    }
    if host.contains(',') || host.contains("://") {
        return Some(host.to_string());
    }
    let part = format_host(host);
    Some(if view.port() > 0 { format!("{part}:{}", view.port()) } else { part })
}

fn quote_dsn_value(value: &str) -> String {
    if !value.chars().any(|c| js::is_js_whitespace(c) || c == '\'' || c == '\\') {
        return value.to_string();
    }
    let mut out = String::from("'");
    for c in value.chars() {
        if c == '\'' || c == '\\' {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('\'');
    out
}

fn is_postgres_wire(view: &View) -> bool {
    if !POSTGRES_WIRE.contains(&view.db_type) {
        return false;
    }
    if view.db_type == "gaussdb" && view.profile() == "gaussdb-m" {
        return false;
    }
    let explicit = view.explicit();
    !(!explicit.is_empty() && starts_with_jdbc(explicit))
}

fn build_keyvalue_dsn(view: &View, database: Option<&str>, include_password: bool) -> Option<String> {
    let host = view.host();
    if host.is_empty() {
        return None;
    }
    let mut parts = vec![format!("host={}", quote_dsn_value(host))];
    if view.should_append_port() {
        parts.push(format!("port={}", view.port()));
    }
    let user = view.user();
    if !user.is_empty() {
        parts.push(format!("user={}", quote_dsn_value(user)));
    }
    if include_password && !view.config.password.is_empty() {
        parts.push(format!("password={}", quote_dsn_value(&view.config.password)));
    }
    let database = view.database(database);
    if !database.is_empty() {
        parts.push(format!("dbname={}", quote_dsn_value(&database)));
    }
    let raw = strip_leading(view.raw_params(), &['?', '&']);
    for param in raw.split('&') {
        let mut pieces = param.splitn(2, '=');
        let key = pieces.next().unwrap_or("");
        let value = pieces.next().unwrap_or("");
        if js::trim(key).is_empty() {
            continue;
        }
        let decoded = js::decode_uri_component(value).unwrap_or_else(|| value.to_string());
        parts.push(format!("{}={}", js::trim(key), quote_dsn_value(&decoded)));
    }
    if view.config.ssl && !query_has_param(&raw, &["sslmode"]) {
        parts.push("sslmode=require".into());
    }
    Some(parts.join(" "))
}

fn build_psql_command(view: &View, database: Option<&str>) -> Option<String> {
    let host = view.host();
    if host.is_empty() {
        return None;
    }
    let mut args = vec!["psql".to_string(), "-h".into(), host.to_string()];
    if view.should_append_port() {
        args.push("-p".into());
        args.push(view.port().to_string());
    }
    let user = view.user();
    if !user.is_empty() {
        args.push("-U".into());
        args.push(user.to_string());
    }
    let database = view.database(database);
    if !database.is_empty() {
        args.push("-d".into());
        args.push(database);
    }
    Some(args.join(" "))
}

/// `connectionUrlCopyFormats`: the formats this connection's dialect supports, deduplicated.
pub fn connection_url_copy_formats(config: &ConnectionConfig) -> Vec<UrlCopyFormat> {
    if !connection_supports_url_copy(config) {
        return Vec::new();
    }
    let view = View::new(config);
    let mut formats = Vec::new();
    let has_secret = view.has_secret();
    let url = build_standard_url(&view, None, false);
    let url_with_password = build_standard_url(&view, None, true);
    if url.is_some() {
        formats.push(UrlCopyFormat::Url);
    }
    if url_with_password.is_some() && has_secret && url_with_password != url {
        formats.push(UrlCopyFormat::UrlWithPassword);
    }
    let jdbc = build_jdbc_url(&view, None, false);
    let jdbc_with_credentials = build_jdbc_url(&view, None, true);
    if jdbc.is_some() && jdbc != url {
        formats.push(UrlCopyFormat::JdbcUrl);
    }
    if jdbc_with_credentials.is_some()
        && has_secret
        && jdbc_with_credentials != jdbc
        && jdbc_with_credentials != url_with_password
        && jdbc_with_credentials != url
    {
        formats.push(UrlCopyFormat::JdbcUrlWithCredentials);
    }
    if build_host_port(&view).is_some() {
        formats.push(UrlCopyFormat::HostPort);
    }
    if is_postgres_wire(&view) {
        let dsn = build_keyvalue_dsn(&view, None, false);
        let dsn_with_password = build_keyvalue_dsn(&view, None, true);
        if dsn.is_some() {
            formats.push(UrlCopyFormat::Dsn);
        }
        if dsn_with_password.is_some() && has_secret && dsn_with_password != dsn {
            formats.push(UrlCopyFormat::DsnWithPassword);
        }
        if build_psql_command(&view, None).is_some() {
            formats.push(UrlCopyFormat::PsqlCommand);
        }
    }
    formats
}

/// `buildConnectionUrlCopy`: `None` is JS `null`. `database` overrides the config's (a database
/// node copies the URL of that database).
pub fn connection_url_copy_text(
    config: &ConnectionConfig,
    format: UrlCopyFormat,
    database: Option<&str>,
) -> Option<String> {
    if !connection_supports_url_copy(config) {
        return None;
    }
    let view = View::new(config);
    match format {
        UrlCopyFormat::Url => build_standard_url(&view, database, false),
        UrlCopyFormat::UrlWithPassword => build_standard_url(&view, database, true),
        UrlCopyFormat::JdbcUrl => build_jdbc_url(&view, database, false),
        UrlCopyFormat::JdbcUrlWithCredentials => build_jdbc_url(&view, database, true),
        UrlCopyFormat::HostPort => build_host_port(&view),
        UrlCopyFormat::Dsn => is_postgres_wire(&view).then(|| build_keyvalue_dsn(&view, database, false)).flatten(),
        UrlCopyFormat::DsnWithPassword => {
            is_postgres_wire(&view).then(|| build_keyvalue_dsn(&view, database, true)).flatten()
        }
        UrlCopyFormat::PsqlCommand => is_postgres_wire(&view).then(|| build_psql_command(&view, database)).flatten(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(json: serde_json::Value) -> ConnectionConfig {
        serde_json::from_value(json).expect("config")
    }

    #[test]
    fn redaction_matches_the_vue_regexes() {
        assert_eq!(redact_secrets("jdbc:x://a:b@h/db"), "jdbc:x://a:***@h/db");
        assert_eq!(redact_secrets("x://h:1?password=abc&k=1;Token=z"), "x://h:1?password=***&k=1;Token=***");
        assert_eq!(redact_secrets("x://h/db"), "x://h/db");
    }

    #[test]
    fn local_files_and_cloud_types_have_no_formats() {
        let sqlite = config(
            serde_json::json!({"id":"a","name":"a","db_type":"sqlite","host":"/tmp/x.db","port":0,"username":"","password":""}),
        );
        assert!(connection_url_copy_formats(&sqlite).is_empty());
    }

    #[test]
    fn password_formats_need_a_secret() {
        let without = config(
            serde_json::json!({"id":"a","name":"a","db_type":"postgres","host":"h.example.test","port":5432,"username":"u","password":""}),
        );
        assert!(!connection_url_copy_formats(&without).contains(&UrlCopyFormat::UrlWithPassword));
        assert!(UrlCopyFormat::DsnWithPassword.with_password() && !UrlCopyFormat::Dsn.with_password());
    }
}
