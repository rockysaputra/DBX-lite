//! Formatter dialect per database type: `sqlFormatDialectForDbType` (`lib/sql/sqlFormatter.ts:57`)
//! and `canFormatSqlForDatabaseType` (`sqlFormatter.ts:29`).
//!
//! Matched on the Vue `dbType` string (`DatabaseType::as_str`), so the arms are the Vue
//! `case` labels verbatim. `tests/format_parity.rs` replays the Vue mapping for every
//! connection-type descriptor.

use dbx_core::models::connection::DatabaseType;

/// `SqlFormatDialect` (`sqlFormatter.ts:4`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FormatDialect {
    Mysql,
    Postgres,
    Sqlite,
    Sqlserver,
    Oracle,
    Clickhouse,
    Dameng,
    Duckdb,
    Generic,
}

impl FormatDialect {
    pub const ALL: [Self; 9] = [
        Self::Mysql,
        Self::Postgres,
        Self::Sqlite,
        Self::Sqlserver,
        Self::Oracle,
        Self::Clickhouse,
        Self::Dameng,
        Self::Duckdb,
        Self::Generic,
    ];

    /// The Vue dialect string the bundle's functions take.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Mysql => "mysql",
            Self::Postgres => "postgres",
            Self::Sqlite => "sqlite",
            Self::Sqlserver => "sqlserver",
            Self::Oracle => "oracle",
            Self::Clickhouse => "clickhouse",
            Self::Dameng => "dameng",
            Self::Duckdb => "duckdb",
            Self::Generic => "generic",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|d| d.as_str() == name)
    }
}

/// `sqlFormatDialectForDbType` (`sqlFormatter.ts:57-91`) on the Vue `dbType` string.
pub fn dialect_for_db_type(db_type: Option<&str>) -> FormatDialect {
    match db_type {
        Some("mysql") => FormatDialect::Mysql,
        Some(
            "postgres" | "kwdb" | "gaussdb" | "opengauss" | "questdb" | "kingbase" | "highgo" | "uxdb" | "vastbase"
            | "redshift",
        ) => FormatDialect::Postgres,
        Some("sqlite" | "rqlite" | "turso" | "cloudflare-d1") => FormatDialect::Sqlite,
        Some("sqlserver") => FormatDialect::Sqlserver,
        // OceanBase Oracle mode speaks Oracle SQL, so it reuses the PL/SQL grammar.
        Some("oracle" | "oceanbase-oracle") => FormatDialect::Oracle,
        Some("clickhouse") => FormatDialect::Clickhouse,
        Some("dameng") => FormatDialect::Dameng,
        Some("duckdb") => FormatDialect::Duckdb,
        _ => FormatDialect::Generic,
    }
}

/// `canFormatSqlForDatabaseType` (`sqlFormatter.ts:29-31`) on the Vue `dbType` string.
pub fn can_format_db_type(db_type: Option<&str>) -> bool {
    !matches!(db_type, Some("redis" | "victoriametrics"))
}

/// `sqlFormatDialectForDbType(connection.db_type)`; `None` is a tab without a connection.
pub fn dialect_for(db: Option<DatabaseType>) -> FormatDialect {
    dialect_for_db_type(db.map(DatabaseType::as_str))
}

/// `canFormatSqlForDatabaseType(connection.db_type)`.
pub fn can_format(db: Option<DatabaseType>) -> bool {
    can_format_db_type(db.map(DatabaseType::as_str))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dialect_names_round_trip() {
        for dialect in FormatDialect::ALL {
            assert_eq!(FormatDialect::from_name(dialect.as_str()), Some(dialect));
        }
        assert_eq!(FormatDialect::from_name("postgresql"), None);
    }

    // sqlFormatter.spec.ts "maps PostgreSQL-compatible ..." / "SQLite-compatible" / "Oracle".
    #[test]
    fn vue_spec_mappings() {
        for db in ["postgres", "kwdb", "gaussdb", "opengauss", "questdb", "kingbase", "highgo", "vastbase", "redshift"]
        {
            assert_eq!(dialect_for_db_type(Some(db)), FormatDialect::Postgres, "{db}");
        }
        for db in ["sqlite", "rqlite", "turso", "cloudflare-d1"] {
            assert_eq!(dialect_for_db_type(Some(db)), FormatDialect::Sqlite, "{db}");
        }
        assert_eq!(dialect_for_db_type(Some("oceanbase-oracle")), FormatDialect::Oracle);
        assert_eq!(dialect_for_db_type(Some("dameng")), FormatDialect::Dameng);
        assert_eq!(dialect_for_db_type(Some("duckdb")), FormatDialect::Duckdb);
        assert_eq!(dialect_for_db_type(Some("mongodb")), FormatDialect::Generic);
        assert_eq!(dialect_for(None), FormatDialect::Generic);
    }

    // sqlFormatter.spec.ts "disables SQL formatting for Redis and VictoriaMetrics queries".
    #[test]
    fn redis_and_victoriametrics_cannot_format() {
        assert!(!can_format_db_type(Some("redis")));
        assert!(!can_format_db_type(Some("victoriametrics")));
        assert!(can_format_db_type(Some("mysql")));
        assert!(can_format(None));
    }
}
