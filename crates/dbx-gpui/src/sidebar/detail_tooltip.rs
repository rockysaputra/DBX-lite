//! The tooltip detail card of the tree (`components/sidebar/TreeItem.vue` `detailTooltip`
//! :538-626 and the card template :1691-1718): a connection shows its name, URL, host, port,
//! database, user, type, server version and notes; a schema, table, view or column with a comment
//! shows its name and the comment. The rows are data here, the row view draws them.
//!
//! Not ported (parity-gaps "Tooltip detail card"): the visible-filter count row with its action
//! (needs the filter summary), the Xugu trigger / tablespace / datafile cards and the
//! Elasticsearch alias card.

use dbx_core::models::connection::ConnectionConfig;

use super::node::{NodeType, TreeNode};
use crate::connections::js;

/// `DetailTooltipRow`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DetailRow {
    pub label: String,
    pub value: String,
    pub multiline: bool,
    /// One value per line (a multi-host list).
    pub values: Vec<String>,
}

impl DetailRow {
    fn new(label: impl Into<String>, value: impl Into<String>) -> DetailRow {
        DetailRow { label: label.into(), value: value.into(), multiline: false, values: Vec::new() }
    }

    fn multiline(mut self) -> DetailRow {
        self.multiline = true;
        self
    }
}

/// The labels the card needs, resolved by the caller (i18n).
pub struct DetailLabels {
    pub name: String,
    pub file_path: String,
    pub host: String,
    pub database: String,
    pub user: String,
    pub kind: String,
    pub product_version: String,
    pub note: String,
    pub comment: String,
}

fn clean(value: Option<&str>) -> String {
    js::trim(value.unwrap_or("")).to_string()
}

fn is_local_file(config: &ConnectionConfig) -> bool {
    matches!(config.db_type.as_str(), "sqlite" | "duckdb" | "access")
        || (config.db_type.as_str() == "h2" && config.port == 0)
}

/// `connectionDisplayUrlScheme`.
fn display_scheme(config: &ConnectionConfig) -> String {
    let db_type = config.db_type.as_str();
    match db_type {
        "postgres" | "kwdb" | "yashandb" | "redshift" | "questdb" => "postgresql".into(),
        "gaussdb" => {
            if config.driver_profile.as_deref().is_some_and(|p| p.to_lowercase() == "gaussdb-m") {
                "jdbc:gaussdb".into()
            } else {
                "postgresql".into()
            }
        }
        "sqlserver" => "mssql".into(),
        "elasticsearch" | "easysearch" | "meilisearch" | "qdrant" | "milvus" | "weaviate" | "chromadb" | "rqlite"
        | "turso" | "dynamodb" | "mq" | "consul" => if config.ssl { "https" } else { "http" }.into(),
        "cloudflare-d1" => "https".into(),
        "dameng" => "dm".into(),
        other => other.to_string(),
    }
}

/// `redactedConnectionString`.
fn redacted(value: &str) -> String {
    crate::sidebar::copy_connection_info::redact_connection_string(value)
}

/// `connectionTooltipUrl`: a copy-safe display URL (the password is redacted).
pub fn connection_tooltip_url(config: &ConnectionConfig) -> String {
    let explicit = clean(config.connection_string.as_deref());
    if !explicit.is_empty() {
        return redacted(&explicit);
    }
    let host = clean(Some(&config.host));
    if host.is_empty() {
        return String::new();
    }
    if host.contains("://") {
        return redacted(&host);
    }
    if is_local_file(config) {
        return if config.db_type.as_str() == "access" {
            format!("jdbc:ucanaccess://{host}")
        } else {
            format!("{}://{host}", config.db_type.as_str())
        };
    }
    let port = if config.port > 0 { format!(":{}", config.port) } else { String::new() };
    let user = clean(Some(&config.username));
    let user_info = if user.is_empty() { String::new() } else { format!("{}@", js::encode_uri_component(&user)) };
    let database = clean(config.database.as_deref());
    let path = if database.is_empty() { String::new() } else { format!("/{}", js::encode_uri_component(&database)) };
    let params = clean(config.url_params.as_deref());
    let query = if params.is_empty() {
        String::new()
    } else if params.starts_with('?') {
        params
    } else {
        format!("?{params}")
    };
    let display_host = if !host.contains(':') || host.starts_with('[') || host.contains(',') {
        host.clone()
    } else {
        format!("[{host}]")
    };
    redacted(&format!("{}://{user_info}{display_host}{port}{path}{query}", display_scheme(config)))
}

/// `visibleLabel` is the row label (hidden prefixes applied); the caller passes it.
/// The rows of the card for `node`; empty when the row has no card.
pub fn detail_rows(
    node: &TreeNode,
    config: Option<&ConnectionConfig>,
    visible_label: &str,
    labels: &DetailLabels,
) -> Vec<DetailRow> {
    if node.node_type == NodeType::Connection && node.connection_id.is_some() {
        let Some(config) = config else { return Vec::new() };
        let host = clean(Some(&config.host));
        let hosts: Vec<String> = if host.contains(',') {
            host.split(',').map(|h| js::trim(h).to_string()).filter(|h| !h.is_empty()).collect()
        } else {
            Vec::new()
        };
        let host_label = if is_local_file(config) { &labels.file_path } else { &labels.host };
        let host_row = if hosts.is_empty() {
            let mut row = DetailRow::new(host_label.clone(), host.clone());
            row.multiline = is_local_file(config);
            row
        } else {
            DetailRow { label: host_label.clone(), value: hosts[0].clone(), multiline: false, values: hosts }
        };
        let kind = config
            .driver_label
            .clone()
            .filter(|label| !label.is_empty())
            .or_else(|| config.driver_profile.clone().filter(|profile| !profile.is_empty()))
            .unwrap_or_else(|| config.db_type.as_str().to_string());
        let product_version = config.database_info.as_ref().and_then(|info| info.product_version.as_deref());
        let rows = vec![
            DetailRow::new(labels.name.clone(), clean(Some(&config.name))),
            DetailRow::new("URL", connection_tooltip_url(config)).multiline(),
            host_row,
            DetailRow::new("Port", if config.port > 0 { config.port.to_string() } else { String::new() }),
            DetailRow::new(labels.database.clone(), clean(config.database.as_deref())),
            DetailRow::new(labels.user.clone(), clean(Some(&config.username))),
            DetailRow::new(labels.kind.clone(), kind),
            DetailRow::new(labels.product_version.clone(), clean(product_version)),
            DetailRow::new(labels.note.clone(), clean(Some(&config.note))).multiline(),
        ];
        return rows.into_iter().filter(|row| !row.value.is_empty()).collect();
    }
    let comment = if node.node_type == NodeType::Column {
        node.meta.as_ref().and_then(|meta| meta.get("comment")).and_then(|comment| comment.as_str()).map(str::to_string)
    } else {
        node.comment.clone()
    };
    let comment = comment.filter(|comment| !comment.is_empty());
    let has_card = matches!(node.node_type.as_str(), "schema" | "table" | "view" | "column");
    match (comment, has_card) {
        (Some(comment), true) => vec![
            DetailRow::new(labels.name.clone(), visible_label),
            DetailRow::new(labels.comment.clone(), js::trim(&comment)).multiline(),
        ]
        .into_iter()
        .filter(|row| !row.value.is_empty())
        .collect(),
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels() -> DetailLabels {
        DetailLabels {
            name: "Name".into(),
            file_path: "File Path".into(),
            host: "Host".into(),
            database: "Database".into(),
            user: "User".into(),
            kind: "Type".into(),
            product_version: "Server version".into(),
            note: "Notes".into(),
            comment: "Comment".into(),
        }
    }

    /// `tooltip_detail_card_when_enabled`: a connection card lists its non-empty fields with the
    /// password redacted; a commented table shows name and comment; a plain table has no card.
    #[test]
    fn connection_and_comment_cards() {
        let config: ConnectionConfig = serde_json::from_value(serde_json::json!({
            "id": "c1", "name": "Local PG", "db_type": "postgres", "host": "db.example.test", "port": 5432,
            "username": "app", "password": "test-pass-1", "database": "appdb",
            "connection_string": "postgresql://app:test-pass-1@db.example.test/appdb"
        }))
        .unwrap();
        let mut node = TreeNode::new("c1", "Local PG", NodeType::Connection);
        node.connection_id = Some("c1".into());
        let rows = detail_rows(&node, Some(&config), "Local PG", &labels());
        let url = rows.iter().find(|row| row.label == "URL").unwrap();
        assert!(!url.value.contains("test-pass-1") && url.value.contains(":***@"));
        assert_eq!(rows.iter().find(|row| row.label == "Port").unwrap().value, "5432");
        assert!(rows.iter().all(|row| row.label != "Notes"), "empty fields are dropped");
        let mut table = TreeNode::new("t", "orders", NodeType::Table);
        assert!(detail_rows(&table, None, "orders", &labels()).is_empty());
        table.comment = Some(" Customer orders ".into());
        let rows = detail_rows(&table, None, "orders", &labels());
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1].value, "Customer orders");
    }
}
