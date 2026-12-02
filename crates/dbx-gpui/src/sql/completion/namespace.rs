//! The table and schema lists QueryEditor hands SC for a table position (QE:5473-5542): other
//! databases offered as qualifiers next to the current database's schemas, and the tables of
//! another database (`db.schema.` on SQL Server, `db.` on MySQL-like engines) or another schema.
//!
//! The rules are `resolveSqlCompletionSchemaLookupDatabase` and
//! `resolveSqlCompletionTableLookupTarget` (`lib/sql/sqlCompletionLookupTarget.ts:235-291`) with
//! QE's capability checks (`supportsDatabaseNameCompletion`, `supportsDatabaseQualifierCompletion`,
//! `supportsDatabaseSchemaQualifierCompletion`, QE:2689-2695, databaseFeatureSupport.ts:11-17).
//!
//! The current target's metadata is the [`SchemaSnapshot`]. Metadata of another database or schema
//! comes from a [`NamespaceCache`] the editor fills off the UI thread: what is not cached yet is
//! returned as a [`Request`], and the editor recomputes once it lands (QE's refresh-then-reopen).

use std::collections::HashMap;

use super::{Context, SchemaSnapshot, Table};
use crate::sidebar::tables::{is_schema_aware, is_single_database, supports_database_schema_qualifier};

/// A metadata load the editor runs for completion.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Request {
    /// `listCompletionSchemas(connectionId, database)`.
    Schemas { database: String },
    /// `listCompletionTables(connectionId, database, filter, limit, schema)`.
    Tables { database: String, schema: Option<String> },
}

/// Schemas and tables loaded for other databases and schemas of the tab's connection
/// (`schemaListCache` / `completionTableIndex`). Cleared with the tab's completion schema.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct NamespaceCache {
    schemas: HashMap<String, Vec<String>>,
    tables: HashMap<(String, Option<String>), Vec<Table>>,
}

impl NamespaceCache {
    pub fn contains(&self, request: &Request) -> bool {
        match request {
            Request::Schemas { database } => self.schemas.contains_key(database),
            Request::Tables { database, schema } => self.tables.contains_key(&(database.clone(), schema.clone())),
        }
    }

    pub fn insert_schemas(&mut self, database: String, schemas: Vec<String>) {
        self.schemas.insert(database, schemas);
    }

    pub fn insert_tables(&mut self, database: String, schema: Option<String>, tables: Vec<Table>) {
        self.tables.insert((database, schema), tables);
    }

    pub fn is_empty(&self) -> bool {
        self.schemas.is_empty() && self.tables.is_empty()
    }
}

/// What QE passes SC as `tables` and `schemas` for one position. `None` keeps the snapshot's own
/// list (the current target).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Resolution {
    pub tables: Option<Vec<Table>>,
    pub schemas: Option<Vec<String>>,
    /// Metadata the lists need that is not cached yet.
    pub requests: Vec<Request>,
}

/// `supportsDatabaseNameCompletion`: engines whose other databases complete as qualifiers.
pub fn supports_database_name_completion(db: Option<&str>) -> bool {
    db.is_some_and(|db| (!is_schema_aware(db) && !is_single_database(db)) || db == "sqlserver")
}

/// QE `supportsDatabaseQualifierCompletion`: `database.table` (MySQL-like engines).
fn supports_database_qualifier(db: Option<&str>) -> bool {
    db.is_some_and(|db| !is_schema_aware(db) && !is_single_database(db))
}

/// `usesLocalOnlyEditorCompletionMetadata` (completionMetadataPolicy.ts:3): no remote lookups.
fn uses_local_only_metadata(db: Option<&str>) -> bool {
    matches!(db, Some("prestosql" | "trino"))
}

/// `qualifierParts?.filter(Boolean) ?? qualifier?.split(".").filter(Boolean)`.
fn qualifier_parts(context: &Context) -> Vec<String> {
    match &context.qualifier_parts {
        Some(parts) => parts.iter().filter(|part| !part.is_empty()).cloned().collect(),
        None => context
            .qualifier
            .as_deref()
            .map(str::trim)
            .unwrap_or("")
            .split('.')
            .filter(|part| !part.is_empty())
            .map(str::to_string)
            .collect(),
    }
}

/// `mergeSqlCompletionQualifierNames`: `[...new Set([...primary, ...secondary])]`.
fn merge_names(primary: &[String], secondary: &[String]) -> Vec<String> {
    let mut merged: Vec<String> = Vec::with_capacity(primary.len() + secondary.len());
    for name in primary.iter().chain(secondary) {
        if !merged.contains(name) {
            merged.push(name.clone());
        }
    }
    merged
}

fn same_name(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

/// The table and schema lists for `context` (QE:5473-5542). Nothing changes outside a table
/// position or in an INSERT column list.
pub fn resolve(context: &Context, db: Option<&str>, snapshot: &SchemaSnapshot, cache: &NamespaceCache) -> Resolution {
    let mut resolution = Resolution::default();
    if !context.suggest_tables || context.insert_table.is_some() {
        return resolution;
    }
    let parts = qualifier_parts(context);
    let remote = !uses_local_only_metadata(db);
    // `localCompletionDatabaseNames` / `listCompletionDatabases`.
    let databases: &[String] = if supports_database_name_completion(db) { &snapshot.databases } else { &[] };
    let database_schema_qualifier = db.is_some_and(supports_database_schema_qualifier);

    // `resolveSqlCompletionSchemaLookupDatabase`: `db.` lists that database's schemas, unless the
    // name is also a schema of the current database (`knownSchemas`, case-sensitive).
    if database_schema_qualifier && parts.len() == 1 {
        let name = &parts[0];
        let known_schema = snapshot.current_schema.as_ref() == Some(name) || snapshot.schemas.contains(name);
        if !known_schema {
            if let Some(database) = databases.iter().find(|database| *database == name) {
                let request = Request::Schemas { database: database.clone() };
                let schemas = cache.schemas.get(database).cloned().unwrap_or_default();
                if remote && !cache.contains(&request) {
                    resolution.requests.push(request);
                }
                resolution.tables = Some(Vec::new());
                resolution.schemas = Some(schemas);
                return resolution;
            }
        }
    }

    // `resolveSqlCompletionTableLookupTarget`: `(database, schema)`, `None` = the current one.
    let find_database = |name: &str| databases.iter().find(|d| same_name(d, name)).cloned().unwrap_or(name.into());
    let (database, schema): (Option<String>, Option<String>) = if database_schema_qualifier && parts.len() >= 2 {
        (Some(find_database(&parts[parts.len() - 2])), Some(parts[parts.len() - 1].clone()))
    } else if supports_database_qualifier(db) && !parts.is_empty() {
        (Some(find_database(&parts.join("."))), None)
    } else {
        (None, parts.last().cloned())
    };
    let current_database = match (&database, &snapshot.current_database) {
        (Some(target), Some(current)) => same_name(target, current),
        // A snapshot that does not know its database keeps its own tables.
        _ => true,
    };
    let current_schema = match (&schema, &snapshot.current_schema) {
        (Some(target), Some(current)) => same_name(target, current),
        _ => true,
    };
    if !(current_database && current_schema) {
        let database = database.or_else(|| snapshot.current_database.clone()).unwrap_or_default();
        let key = (database.clone(), schema.clone());
        let request = Request::Tables { database, schema };
        if remote && !cache.contains(&request) {
            resolution.requests.push(request);
        }
        resolution.tables = Some(cache.tables.get(&key).cloned().unwrap_or_default());
    }

    // The schemas: the current database's and the other databases with no qualifier, none after one.
    resolution.schemas = Some(if parts.is_empty() { merge_names(&snapshot.schemas, databases) } else { Vec::new() });
    resolution
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table_context(qualifier: Option<&str>) -> Context {
        Context {
            suggest_tables: true,
            qualifier: qualifier.map(str::to_string),
            qualifier_parts: qualifier.map(|q| q.split('.').map(str::to_string).collect()),
            ..Default::default()
        }
    }

    /// A SQL Server tab on `master` with the default schema: the sidebar's databases, `dbo`.
    fn sqlserver_master() -> SchemaSnapshot {
        SchemaSnapshot {
            tables: vec![Table { name: "spt_monitor".into(), kind: Some("table".into()), ..Default::default() }],
            schemas: vec!["dbo".into()],
            databases: vec!["amplio_encrypt_dev".into(), "chubb_dp".into(), "DistributionPortal".into()],
            current_database: Some("master".into()),
            ..Default::default()
        }
    }

    #[test]
    fn sqlserver_from_lists_databases_with_the_schemas() {
        let resolved =
            resolve(&table_context(None), Some("sqlserver"), &sqlserver_master(), &NamespaceCache::default());
        assert_eq!(resolved.tables, None, "the current database's tables");
        assert_eq!(
            resolved.schemas.as_deref(),
            Some(&["dbo".to_string(), "amplio_encrypt_dev".into(), "chubb_dp".into(), "DistributionPortal".into()][..])
        );
        assert!(resolved.requests.is_empty());
    }

    #[test]
    fn sqlserver_database_qualifier_lists_its_schemas() {
        let snapshot = sqlserver_master();
        let mut cache = NamespaceCache::default();
        let context = table_context(Some("amplio_encrypt_dev"));
        let resolved = resolve(&context, Some("sqlserver"), &snapshot, &cache);
        assert_eq!(resolved.requests, vec![Request::Schemas { database: "amplio_encrypt_dev".into() }]);
        assert_eq!(resolved.tables, Some(Vec::new()));
        cache.insert_schemas("amplio_encrypt_dev".into(), vec!["dbo".into(), "audit".into()]);
        let resolved = resolve(&context, Some("sqlserver"), &snapshot, &cache);
        assert!(resolved.requests.is_empty());
        assert_eq!(resolved.schemas, Some(vec!["dbo".to_string(), "audit".into()]));
    }

    #[test]
    fn sqlserver_three_part_name_lists_the_other_databases_tables() {
        let snapshot = sqlserver_master();
        let mut cache = NamespaceCache::default();
        let context = table_context(Some("amplio_encrypt_dev.dbo"));
        let resolved = resolve(&context, Some("sqlserver"), &snapshot, &cache);
        let request = Request::Tables { database: "amplio_encrypt_dev".into(), schema: Some("dbo".into()) };
        assert_eq!(resolved.requests, vec![request]);
        assert_eq!(resolved.tables, Some(Vec::new()), "not master's tables while the load runs");
        assert_eq!(resolved.schemas, Some(Vec::new()));
        let customers = Table { name: "customers".into(), schema: Some("dbo".into()), ..Default::default() };
        cache.insert_tables("amplio_encrypt_dev".into(), Some("dbo".into()), vec![customers.clone()]);
        let resolved = resolve(&context, Some("sqlserver"), &snapshot, &cache);
        assert!(resolved.requests.is_empty());
        assert_eq!(resolved.tables, Some(vec![customers]));
    }

    #[test]
    fn sqlserver_current_schema_qualifier_keeps_the_snapshot() {
        let resolved =
            resolve(&table_context(Some("dbo")), Some("sqlserver"), &sqlserver_master(), &NamespaceCache::default());
        assert_eq!(resolved.tables, None);
        assert_eq!(resolved.schemas, Some(Vec::new()), "no schema items after a qualifier");
        assert!(resolved.requests.is_empty());
    }

    #[test]
    fn mysql_database_qualifier_lists_that_databases_tables() {
        let snapshot = SchemaSnapshot {
            schemas: Vec::new(),
            databases: vec!["shop".into(), "Billing".into()],
            current_database: Some("shop".into()),
            current_schema: Some("shop".into()),
            ..Default::default()
        };
        let cache = NamespaceCache::default();
        let none = resolve(&table_context(None), Some("mysql"), &snapshot, &cache);
        assert_eq!(none.schemas, Some(vec!["shop".to_string(), "Billing".into()]));
        let other = resolve(&table_context(Some("billing")), Some("mysql"), &snapshot, &cache);
        assert_eq!(other.requests, vec![Request::Tables { database: "Billing".into(), schema: None }]);
        let current = resolve(&table_context(Some("shop")), Some("mysql"), &snapshot, &cache);
        assert_eq!(current.tables, None);
        assert!(current.requests.is_empty());
    }

    #[test]
    fn postgres_lists_no_databases_and_loads_another_schema() {
        let snapshot = SchemaSnapshot {
            schemas: vec!["public".into(), "sales".into()],
            databases: vec!["other".into()],
            current_database: Some("app".into()),
            current_schema: Some("public".into()),
            ..Default::default()
        };
        let cache = NamespaceCache::default();
        let none = resolve(&table_context(None), Some("postgres"), &snapshot, &cache);
        assert_eq!(none.schemas, Some(vec!["public".to_string(), "sales".into()]));
        let sales = resolve(&table_context(Some("sales")), Some("postgres"), &snapshot, &cache);
        assert_eq!(sales.requests, vec![Request::Tables { database: "app".into(), schema: Some("sales".into()) }]);
    }

    #[test]
    fn outside_a_table_position_nothing_changes() {
        let context = Context { suggest_columns: true, ..Default::default() };
        assert_eq!(
            resolve(&context, Some("sqlserver"), &sqlserver_master(), &NamespaceCache::default()),
            Resolution::default()
        );
    }
}
