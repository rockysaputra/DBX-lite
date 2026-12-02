use crate::models::connection::DatabaseType;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StructureDialect {
    Mysql,
    Doris,
    Postgres,
    Sqlite,
    #[cfg(feature = "duckdb-sidecar")]
    DuckDb,
    SqlServer,
    Oracle,
    Dameng,
    // 神通 Oscar：Oracle 兼容方言，且支持 ALTER TABLE DROP/ADD PRIMARY KEY（与 Dameng 一致，
    // 不同于 Oracle）。DDL 生成行为与 Dameng 共享分支；单独成 dialect 以保证 label/反向映射准确。
    Oscar,
    H2,
    ClickHouse,
    ManticoreSearch,
    Informix,
    Questdb,
    // GaussDB M 模式：MySQL 兼容方言，使用反引号引用标识符。DDL 行为接近 MySQL，
    // 但使用 UBTREE 索引类型（而非 BTREE），不支持 INCLUDE/FILTER 等。
    // DROP INDEX 使用 PostgreSQL 风格（DROP INDEX name），而非 MySQL 的 DROP INDEX name ON table。
    GaussdbM,
    Unsupported,
}

/// How an existing column is altered (`TableStructureAlterStrategy`, tableStructureCapabilities.ts:5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AlterStrategy {
    #[default]
    None,
    Direct,
    SqliteRebuild,
}

/// The SQL builders read the original 18 fields. `create_table`, `alter_type`,
/// `alter_nullability`, `alter_default` and `alter_strategy` mirror the editor's UI row
/// (tableStructureCapabilities.ts:7-30) and are derived by `finish`; no builder reads them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TableStructureCapabilities {
    pub dialect: StructureDialect,
    pub create_table: bool,
    pub alter_type: bool,
    pub alter_nullability: bool,
    pub alter_default: bool,
    pub alter_strategy: AlterStrategy,
    pub add_column: bool,
    pub drop_column: bool,
    pub rename_column: bool,
    pub alter_existing_column: bool,
    pub reorder_column: bool,
    pub comment: bool,
    pub create_index: bool,
    pub drop_index: bool,
    pub rebuild_index: bool,
    pub index_type: bool,
    pub index_include: bool,
    pub index_filter: bool,
    pub index_comment: bool,
    pub index_concurrent: bool,
    pub add_primary_key: bool,
    pub alter_primary_key: bool,
    pub foreign_key: bool,
}

impl Default for TableStructureCapabilities {
    fn default() -> Self {
        Self {
            dialect: StructureDialect::Unsupported,
            create_table: false,
            alter_type: false,
            alter_nullability: false,
            alter_default: false,
            alter_strategy: AlterStrategy::None,
            add_column: false,
            drop_column: false,
            rename_column: false,
            alter_existing_column: false,
            reorder_column: false,
            comment: false,
            create_index: false,
            drop_index: false,
            rebuild_index: false,
            index_type: false,
            index_include: false,
            index_filter: false,
            index_comment: false,
            index_concurrent: false,
            add_primary_key: false,
            alter_primary_key: false,
            foreign_key: false,
        }
    }
}

pub fn gaussdb_m_capabilities() -> TableStructureCapabilities {
    finish(TableStructureCapabilities {
        dialect: StructureDialect::GaussdbM,
        add_column: true,
        drop_column: true,
        rename_column: true,
        alter_existing_column: true,
        reorder_column: true,
        comment: true,
        create_index: true,
        drop_index: true,
        rebuild_index: true,
        index_type: true,
        index_comment: true,
        add_primary_key: true,
        alter_primary_key: true,
        ..TableStructureCapabilities::default()
    })
}

/// Derives the UI-only fields from the SQL gates, as Vue's `capabilities()` helper does
/// (tableStructureCapabilities.ts:59-68): `alterStrategy` is "direct" when an existing column
/// can be altered, and a dialect that can alter a column alters its type, nullability and
/// default. QuestDB alters the type only (tableStructureCapabilities.ts:299-319).
fn finish(mut caps: TableStructureCapabilities) -> TableStructureCapabilities {
    caps.create_table = caps.dialect != StructureDialect::Unsupported;
    caps.alter_type = caps.alter_existing_column;
    let questdb = caps.dialect == StructureDialect::Questdb;
    caps.alter_nullability = caps.alter_existing_column && !questdb;
    caps.alter_default = caps.alter_existing_column && !questdb;
    caps.alter_strategy = if caps.alter_existing_column { AlterStrategy::Direct } else { AlterStrategy::None };
    caps
}

pub fn capabilities_for(
    database_type: Option<DatabaseType>,
    driver_profile: Option<&str>,
) -> TableStructureCapabilities {
    finish(sql_capabilities_for(database_type, driver_profile))
}

/// `getTableStructureCapabilities(dbType, connectionDbType, productVersion)`
/// (tableStructureCapabilities.ts:375-382) over `capabilities_for`: a native SQLite connection
/// rebuilds the table to alter a column (`nativeSqliteCapabilities`, :153-158), and PostgreSQL
/// before 11 has no `INCLUDE` but builds indexes concurrently (`postgresBefore11Capabilities`,
/// :122-126). The SQL builders keep calling `capabilities_for`.
pub fn capabilities_for_connection(
    database_type: Option<DatabaseType>,
    connection_database_type: Option<DatabaseType>,
    driver_profile: Option<&str>,
    product_version: Option<&str>,
) -> TableStructureCapabilities {
    let mut caps = capabilities_for(database_type, driver_profile);
    if database_type == Some(DatabaseType::Sqlite) && connection_database_type == Some(DatabaseType::Sqlite) {
        caps.alter_strategy = AlterStrategy::SqliteRebuild;
        caps.alter_existing_column = true;
        caps.alter_type = true;
        return caps;
    }
    if database_type == Some(DatabaseType::Postgres)
        && postgres_major_version(product_version).is_some_and(|major| major < 11)
    {
        caps.index_include = false;
        caps.index_concurrent = true;
    }
    caps
}

/// `postgresMajorVersion` (tableStructureCapabilities.ts:366-373): `PostgreSQL <major>` anywhere
/// (case-insensitive), else a leading `<major>`. JavaScript's `\b` and `\d` are ASCII-only, as here.
pub fn postgres_major_version(product_version: Option<&str>) -> Option<u32> {
    static NAMED: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static LEADING: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let normalized = product_version?.trim();
    if normalized.is_empty() {
        return None;
    }
    let named = NAMED.get_or_init(|| {
        regex::Regex::new(r"(?-u:(?i:\bPostgreSQL))\s+(?-u:([0-9]+)(?:\.[0-9]+)?\b)").expect("valid regex")
    });
    let leading = LEADING.get_or_init(|| regex::Regex::new(r"^(?-u:([0-9]+)(?:\.[0-9]+)?\b)").expect("valid regex"));
    let captures = named.captures(normalized).or_else(|| leading.captures(normalized))?;
    captures.get(1)?.as_str().parse().ok()
}

fn sql_capabilities_for(
    database_type: Option<DatabaseType>,
    driver_profile: Option<&str>,
) -> TableStructureCapabilities {
    let base = TableStructureCapabilities::default();
    match database_type {
        Some(
            DatabaseType::Mysql
            | DatabaseType::StarRocks
            | DatabaseType::Goldendb
            | DatabaseType::Sundb
            | DatabaseType::Databend,
        ) => TableStructureCapabilities {
            dialect: StructureDialect::Mysql,
            add_column: true,
            drop_column: true,
            rename_column: true,
            alter_existing_column: true,
            reorder_column: true,
            comment: true,
            create_index: true,
            drop_index: true,
            rebuild_index: true,
            index_type: true,
            index_comment: true,
            add_primary_key: true,
            alter_primary_key: true,
            foreign_key: true,
            ..base
        },
        Some(DatabaseType::Doris) => TableStructureCapabilities {
            dialect: StructureDialect::Doris,
            add_column: true,
            drop_column: true,
            rename_column: true,
            alter_existing_column: true,
            comment: true,
            ..base
        },
        // GBase 8s is Informix-compatible, unlike the rest of the `Gbase`
        // family (GBase 8a and friends) which speak MySQL wire protocol and
        // SQL dialect. `driver_profile` is the only signal that distinguishes
        // them (see the same check in `table_export.rs` / `table_select.rs`).
        Some(DatabaseType::Gbase) if driver_profile.is_some_and(|profile| profile.eq_ignore_ascii_case("gbase8s")) => {
            TableStructureCapabilities {
                dialect: StructureDialect::Informix,
                add_column: true,
                drop_column: true,
                rename_column: true,
                alter_existing_column: true,
                create_index: true,
                drop_index: true,
                rebuild_index: true,
                ..base
            }
        }
        Some(DatabaseType::Gbase) => TableStructureCapabilities {
            dialect: StructureDialect::Mysql,
            add_column: true,
            drop_column: true,
            rename_column: true,
            reorder_column: true,
            ..base
        },
        Some(
            DatabaseType::Postgres
            | DatabaseType::Gaussdb
            | DatabaseType::Kwdb
            | DatabaseType::OpenGauss
            | DatabaseType::Highgo
            | DatabaseType::Uxdb
            | DatabaseType::Vastbase
            | DatabaseType::Kingbase
            | DatabaseType::Firebird,
        ) => {
            let mut caps = TableStructureCapabilities {
                dialect: StructureDialect::Postgres,
                add_column: true,
                drop_column: true,
                rename_column: true,
                alter_existing_column: true,
                comment: true,
                create_index: true,
                drop_index: true,
                rebuild_index: true,
                index_type: true,
                index_include: true,
                index_filter: true,
                index_comment: true,
                add_primary_key: true,
                alter_primary_key: true,
                foreign_key: true,
                ..base
            };
            // CREATE INDEX CONCURRENTLY is PostgreSQL-specific. Other PostgreSQL-family
            // engines (Kingbase, GaussDB, OpenGauss, HighGo, UXDB, Vastbase, KWDB,
            // Firebird) share the Postgres dialect but have not been verified against a
            // real environment, so they keep this capability off until individually
            // validated.
            if database_type == Some(DatabaseType::Postgres) {
                caps.index_concurrent = true;
            }
            caps
        }
        Some(DatabaseType::Questdb) => TableStructureCapabilities {
            dialect: StructureDialect::Questdb,
            add_column: true,
            drop_column: true,
            rename_column: true,
            alter_existing_column: true,
            reorder_column: false,
            comment: false,
            create_index: false,
            drop_index: false,
            rebuild_index: false,
            index_type: false,
            index_include: false,
            index_filter: false,
            index_comment: false,
            index_concurrent: false,
            add_primary_key: false,
            alter_primary_key: false,
            foreign_key: false,
            ..base
        },
        Some(DatabaseType::Redshift | DatabaseType::Vertica) => TableStructureCapabilities {
            dialect: StructureDialect::Postgres,
            add_column: true,
            drop_column: true,
            rename_column: true,
            alter_existing_column: true,
            comment: true,
            ..base
        },
        Some(DatabaseType::Sqlite | DatabaseType::Rqlite) => TableStructureCapabilities {
            dialect: StructureDialect::Sqlite,
            add_column: true,
            drop_column: true,
            rename_column: true,
            create_index: true,
            drop_index: true,
            rebuild_index: true,
            index_filter: true,
            ..base
        },
        #[cfg(feature = "duckdb-sidecar")]
        Some(DatabaseType::DuckDb) => TableStructureCapabilities {
            dialect: StructureDialect::DuckDb,
            add_column: true,
            drop_column: true,
            rename_column: true,
            create_index: true,
            drop_index: true,
            rebuild_index: true,
            ..base
        },
        Some(DatabaseType::SqlServer) => TableStructureCapabilities {
            dialect: StructureDialect::SqlServer,
            add_column: true,
            drop_column: true,
            rename_column: true,
            alter_existing_column: true,
            comment: true,
            create_index: true,
            drop_index: true,
            rebuild_index: true,
            index_type: true,
            index_include: true,
            index_filter: true,
            index_comment: true,
            ..base
        },
        Some(DatabaseType::Dameng) => TableStructureCapabilities {
            dialect: StructureDialect::Dameng,
            add_column: true,
            drop_column: true,
            rename_column: true,
            alter_existing_column: true,
            comment: true,
            create_index: true,
            drop_index: true,
            rebuild_index: true,
            index_type: true,
            add_primary_key: true,
            alter_primary_key: true,
            ..base
        },
        // 神通 Oscar v7：Oracle 兼容，实测支持 ALTER TABLE ADD/MODIFY/DROP/RENAME COLUMN、
        // DROP/ADD PRIMARY KEY、COMMENT ON、CREATE/DROP INDEX（见 issue #5505 探测）。
        Some(DatabaseType::Oscar) => TableStructureCapabilities {
            dialect: StructureDialect::Oscar,
            add_column: true,
            drop_column: true,
            rename_column: true,
            alter_existing_column: true,
            comment: true,
            create_index: true,
            drop_index: true,
            rebuild_index: true,
            index_type: true,
            add_primary_key: true,
            alter_primary_key: true,
            ..base
        },
        Some(DatabaseType::Iris) => TableStructureCapabilities {
            dialect: StructureDialect::Oracle,
            add_column: true,
            drop_column: true,
            rename_column: true,
            alter_existing_column: true,
            // IRIS supports %DESCRIPTION while defining tables/columns, but cannot alter existing descriptions.
            comment: false,
            create_index: true,
            drop_index: true,
            rebuild_index: true,
            index_type: true,
            ..base
        },
        Some(DatabaseType::Oracle) => TableStructureCapabilities {
            dialect: StructureDialect::Oracle,
            add_column: true,
            drop_column: true,
            rename_column: true,
            alter_existing_column: true,
            comment: true,
            create_index: true,
            drop_index: true,
            rebuild_index: true,
            index_type: true,
            add_primary_key: true,
            foreign_key: true,
            ..base
        },
        Some(DatabaseType::OceanbaseOracle | DatabaseType::Yashandb | DatabaseType::Xugu) => {
            TableStructureCapabilities {
                dialect: StructureDialect::Oracle,
                add_column: true,
                drop_column: true,
                rename_column: true,
                alter_existing_column: true,
                comment: true,
                create_index: true,
                drop_index: true,
                rebuild_index: true,
                index_type: true,
                ..base
            }
        }
        Some(DatabaseType::H2) => TableStructureCapabilities {
            dialect: StructureDialect::H2,
            add_column: true,
            drop_column: true,
            rename_column: true,
            alter_existing_column: true,
            comment: true,
            create_index: true,
            drop_index: true,
            rebuild_index: true,
            ..base
        },
        Some(DatabaseType::ClickHouse) => TableStructureCapabilities {
            dialect: StructureDialect::ClickHouse,
            add_column: true,
            drop_column: true,
            rename_column: true,
            alter_existing_column: true,
            reorder_column: true,
            comment: true,
            ..base
        },
        Some(DatabaseType::ManticoreSearch) => TableStructureCapabilities {
            dialect: StructureDialect::ManticoreSearch,
            add_column: true,
            drop_column: true,
            ..base
        },
        Some(DatabaseType::Informix) => TableStructureCapabilities {
            dialect: StructureDialect::Informix,
            add_column: true,
            drop_column: true,
            rename_column: true,
            alter_existing_column: true,
            create_index: true,
            drop_index: true,
            rebuild_index: true,
            ..base
        },
        _ => base,
    }
}

pub fn is_oracle_like(dialect: StructureDialect) -> bool {
    matches!(dialect, StructureDialect::Oracle | StructureDialect::Dameng | StructureDialect::Oscar)
}

pub fn database_label(database_type: Option<DatabaseType>) -> String {
    database_type
        .map(|database_type| {
            serde_json::to_value(database_type)
                .ok()
                .and_then(|value| value.as_str().map(str::to_string))
                .unwrap_or_else(|| "this database".to_string())
        })
        .unwrap_or_else(|| "this database".to_string())
}

pub fn dialect_label(dialect: StructureDialect) -> String {
    match dialect {
        StructureDialect::Mysql => "mysql",
        StructureDialect::Doris => "doris",
        StructureDialect::Postgres => "postgres",
        StructureDialect::Sqlite => "sqlite",
        #[cfg(feature = "duckdb-sidecar")]
        StructureDialect::DuckDb => "duckdb",
        StructureDialect::SqlServer => "sqlserver",
        StructureDialect::Oracle => "oracle",
        StructureDialect::Dameng => "dameng",
        StructureDialect::Oscar => "oscar",
        StructureDialect::H2 => "h2",
        StructureDialect::ClickHouse => "clickhouse",
        StructureDialect::ManticoreSearch => "manticoresearch",
        StructureDialect::Informix => "informix",
        StructureDialect::GaussdbM => "gaussdb-m",
        StructureDialect::Questdb => "questdb",
        StructureDialect::Unsupported => "this database",
    }
    .to_string()
}

pub fn database_type_for_dialect(dialect: StructureDialect) -> Option<DatabaseType> {
    match dialect {
        StructureDialect::Mysql => Some(DatabaseType::Mysql),
        StructureDialect::Doris => Some(DatabaseType::Doris),
        StructureDialect::Postgres => Some(DatabaseType::Postgres),
        StructureDialect::Sqlite => Some(DatabaseType::Sqlite),
        #[cfg(feature = "duckdb-sidecar")]
        StructureDialect::DuckDb => Some(DatabaseType::DuckDb),
        StructureDialect::SqlServer => Some(DatabaseType::SqlServer),
        StructureDialect::Oracle => Some(DatabaseType::Oracle),
        StructureDialect::Dameng => Some(DatabaseType::Dameng),
        StructureDialect::Oscar => Some(DatabaseType::Oscar),
        StructureDialect::H2 => Some(DatabaseType::H2),
        StructureDialect::ClickHouse => Some(DatabaseType::ClickHouse),
        StructureDialect::ManticoreSearch => Some(DatabaseType::ManticoreSearch),
        StructureDialect::Informix => Some(DatabaseType::Informix),
        StructureDialect::Questdb => Some(DatabaseType::Questdb),
        StructureDialect::GaussdbM => Some(DatabaseType::Mysql),
        StructureDialect::Unsupported => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn existing_capability_values_are_unchanged() {
        // Spot rows of the SQL gates that differ from Vue's UI table (the GPUI overlay owns those).
        assert!(capabilities_for(Some(DatabaseType::Oracle), None).foreign_key);
        assert!(capabilities_for(Some(DatabaseType::Firebird), None).foreign_key);
        assert!(!capabilities_for(Some(DatabaseType::Doris), None).create_index);
        assert_eq!(capabilities_for(Some(DatabaseType::Doris), None).dialect, StructureDialect::Doris);
        assert!(capabilities_for(Some(DatabaseType::Questdb), None).alter_existing_column);
        assert!(!capabilities_for(Some(DatabaseType::Redshift), None).foreign_key);
        assert_eq!(capabilities_for(Some(DatabaseType::Turso), None).dialect, StructureDialect::Unsupported);
        assert_eq!(capabilities_for(Some(DatabaseType::Access), None).dialect, StructureDialect::Unsupported);
        let postgres = capabilities_for(Some(DatabaseType::Postgres), None);
        assert!(postgres.index_concurrent && postgres.index_include && postgres.alter_primary_key);
        assert!(!capabilities_for(Some(DatabaseType::Gaussdb), None).index_concurrent);
        let gbase8s = capabilities_for(Some(DatabaseType::Gbase), Some("GBASE8S"));
        assert_eq!(gbase8s.dialect, StructureDialect::Informix);
        assert_eq!(capabilities_for(Some(DatabaseType::Gbase), None).dialect, StructureDialect::Mysql);
        assert_eq!(capabilities_for(None, None), TableStructureCapabilities::default());
    }

    #[test]
    fn finish_sets_create_table_for_every_supported_dialect() {
        for &database_type in DatabaseType::ALL {
            let caps = capabilities_for(Some(database_type), None);
            assert_eq!(caps.create_table, caps.dialect != StructureDialect::Unsupported, "{database_type:?}");
            assert_eq!(caps.alter_type, caps.alter_existing_column, "{database_type:?}");
            let strategy = if caps.alter_existing_column { AlterStrategy::Direct } else { AlterStrategy::None };
            assert_eq!(caps.alter_strategy, strategy, "{database_type:?}");
            if database_type != DatabaseType::Questdb {
                assert_eq!(caps.alter_nullability, caps.alter_existing_column, "{database_type:?}");
                assert_eq!(caps.alter_default, caps.alter_existing_column, "{database_type:?}");
            }
        }
        assert!(!capabilities_for(None, None).create_table);
        assert!(gaussdb_m_capabilities().create_table);
    }

    #[test]
    fn questdb_keeps_nullability_and_default_off() {
        let caps = capabilities_for(Some(DatabaseType::Questdb), None);
        assert!(caps.create_table && caps.alter_type);
        assert!(!caps.alter_nullability && !caps.alter_default);
        assert_eq!(caps.alter_strategy, AlterStrategy::Direct);
    }

    #[test]
    fn connection_capabilities_rebuild_only_native_sqlite() {
        let native = capabilities_for_connection(Some(DatabaseType::Sqlite), Some(DatabaseType::Sqlite), None, None);
        assert_eq!(native.alter_strategy, AlterStrategy::SqliteRebuild);
        assert!(native.alter_existing_column && native.alter_type);
        assert!(!native.alter_nullability && !native.alter_default);
        let rqlite = capabilities_for_connection(Some(DatabaseType::Sqlite), Some(DatabaseType::Rqlite), None, None);
        assert_eq!(rqlite.alter_strategy, AlterStrategy::None);
        assert!(!rqlite.alter_existing_column && !rqlite.alter_type);
        let unset = capabilities_for_connection(Some(DatabaseType::Sqlite), None, None, None);
        assert_eq!(unset, capabilities_for(Some(DatabaseType::Sqlite), None));
    }

    #[test]
    fn postgres_before_11_drops_include_and_enables_concurrent() {
        let pg = |version: Option<&str>| {
            capabilities_for_connection(Some(DatabaseType::Postgres), Some(DatabaseType::Postgres), None, version)
        };
        let old = pg(Some("PostgreSQL 10.4 on x86_64-pc-linux-gnu"));
        assert!(!old.index_include && old.index_concurrent);
        let base = capabilities_for(Some(DatabaseType::Postgres), None);
        assert_eq!(pg(Some("11.2")), base);
        assert_eq!(pg(None), base);
        let gaussdb =
            capabilities_for_connection(Some(DatabaseType::Gaussdb), Some(DatabaseType::Gaussdb), None, Some("9.2"));
        assert_eq!(gaussdb, capabilities_for(Some(DatabaseType::Gaussdb), None));
    }

    #[test]
    fn postgres_major_version_parses_vue_formats() {
        assert_eq!(postgres_major_version(Some("9.6.3")), Some(9));
        assert_eq!(postgres_major_version(Some("16")), Some(16));
        assert_eq!(postgres_major_version(Some("  16.2 ")), Some(16));
        assert_eq!(postgres_major_version(Some("PostgreSQL 10.4 on x86_64-pc-linux-gnu")), Some(10));
        assert_eq!(postgres_major_version(Some("compiled by postgresql 12")), Some(12));
        assert_eq!(postgres_major_version(Some("EnterpriseDB 10")), None);
        assert_eq!(postgres_major_version(Some("10abc")), None);
        assert_eq!(postgres_major_version(Some("")), None);
        assert_eq!(postgres_major_version(None), None);
    }

    /// The 18 SQL-gate fields every builder reads, as `capabilities_for` returned them before the
    /// UI fields were added (plan P3.3 Task 1): the dialect, then the 17 flags as a bit string in
    /// the order of `sql_gate_bits`. A change to any row here changes Tauri's DDL.
    const SQL_GATES: &[(DatabaseType, &str, &str)] = &[
        (DatabaseType::Mysql, "Mysql", "11111111110010111"),
        (DatabaseType::Postgres, "Postgres", "11110111111111111"),
        (DatabaseType::Sqlite, "Sqlite", "11100011100100000"),
        (DatabaseType::Rqlite, "Sqlite", "11100011100100000"),
        (DatabaseType::Turso, "Unsupported", "00000000000000000"),
        (DatabaseType::CloudflareD1, "Unsupported", "00000000000000000"),
        (DatabaseType::Redis, "Unsupported", "00000000000000000"),
        (DatabaseType::DuckDb, "DuckDb", "11100011100000000"),
        (DatabaseType::ClickHouse, "ClickHouse", "11111100000000000"),
        (DatabaseType::SqlServer, "SqlServer", "11110111111110000"),
        (DatabaseType::MongoDb, "Unsupported", "00000000000000000"),
        (DatabaseType::DynamoDb, "Unsupported", "00000000000000000"),
        (DatabaseType::Oracle, "Oracle", "11110111110000101"),
        (DatabaseType::Elasticsearch, "Unsupported", "00000000000000000"),
        (DatabaseType::Easysearch, "Unsupported", "00000000000000000"),
        (DatabaseType::Meilisearch, "Unsupported", "00000000000000000"),
        (DatabaseType::Hbase, "Unsupported", "00000000000000000"),
        (DatabaseType::Qdrant, "Unsupported", "00000000000000000"),
        (DatabaseType::ChromaDb, "Unsupported", "00000000000000000"),
        (DatabaseType::Milvus, "Unsupported", "00000000000000000"),
        (DatabaseType::Weaviate, "Unsupported", "00000000000000000"),
        (DatabaseType::Doris, "Doris", "11110100000000000"),
        (DatabaseType::StarRocks, "Mysql", "11111111110010111"),
        (DatabaseType::ManticoreSearch, "ManticoreSearch", "11000000000000000"),
        (DatabaseType::Redshift, "Postgres", "11110100000000000"),
        (DatabaseType::Dameng, "Dameng", "11110111110000110"),
        (DatabaseType::Kingbase, "Postgres", "11110111111110111"),
        (DatabaseType::Highgo, "Postgres", "11110111111110111"),
        (DatabaseType::Uxdb, "Postgres", "11110111111110111"),
        (DatabaseType::Vastbase, "Postgres", "11110111111110111"),
        (DatabaseType::Goldendb, "Mysql", "11111111110010111"),
        (DatabaseType::Databend, "Mysql", "11111111110010111"),
        (DatabaseType::Gaussdb, "Postgres", "11110111111110111"),
        (DatabaseType::Kwdb, "Postgres", "11110111111110111"),
        (DatabaseType::Yashandb, "Oracle", "11110111110000000"),
        (DatabaseType::Databricks, "Unsupported", "00000000000000000"),
        (DatabaseType::SapHana, "Unsupported", "00000000000000000"),
        (DatabaseType::Teradata, "Unsupported", "00000000000000000"),
        (DatabaseType::Vertica, "Postgres", "11110100000000000"),
        (DatabaseType::Firebird, "Postgres", "11110111111110111"),
        (DatabaseType::Exasol, "Unsupported", "00000000000000000"),
        (DatabaseType::OpenGauss, "Postgres", "11110111111110111"),
        (DatabaseType::Questdb, "Questdb", "11110000000000000"),
        (DatabaseType::OceanbaseOracle, "Oracle", "11110111110000000"),
        (DatabaseType::Gbase, "Mysql", "11101000000000000"),
        (DatabaseType::Access, "Unsupported", "00000000000000000"),
        (DatabaseType::H2, "H2", "11110111100000000"),
        (DatabaseType::Snowflake, "Unsupported", "00000000000000000"),
        (DatabaseType::Trino, "Unsupported", "00000000000000000"),
        (DatabaseType::PrestoSql, "Unsupported", "00000000000000000"),
        (DatabaseType::Hive, "Unsupported", "00000000000000000"),
        (DatabaseType::Argo, "Unsupported", "00000000000000000"),
        (DatabaseType::Kyuubi, "Unsupported", "00000000000000000"),
        (DatabaseType::Impala, "Unsupported", "00000000000000000"),
        (DatabaseType::Db2, "Unsupported", "00000000000000000"),
        (DatabaseType::Informix, "Informix", "11110011100000000"),
        (DatabaseType::Neo4j, "Unsupported", "00000000000000000"),
        (DatabaseType::Cassandra, "Unsupported", "00000000000000000"),
        (DatabaseType::Bigquery, "Unsupported", "00000000000000000"),
        (DatabaseType::Spanner, "Unsupported", "00000000000000000"),
        (DatabaseType::Kylin, "Unsupported", "00000000000000000"),
        (DatabaseType::Ignite, "Unsupported", "00000000000000000"),
        (DatabaseType::Ignite3, "Unsupported", "00000000000000000"),
        (DatabaseType::Sundb, "Mysql", "11111111110010111"),
        (DatabaseType::Oscar, "Oscar", "11110111110000110"),
        (DatabaseType::Tdengine, "Unsupported", "00000000000000000"),
        (DatabaseType::Xugu, "Oracle", "11110111110000000"),
        (DatabaseType::Etcd, "Unsupported", "00000000000000000"),
        (DatabaseType::ZooKeeper, "Unsupported", "00000000000000000"),
        (DatabaseType::Nacos, "Unsupported", "00000000000000000"),
        (DatabaseType::Consul, "Unsupported", "00000000000000000"),
        (DatabaseType::MessageQueue, "Unsupported", "00000000000000000"),
        (DatabaseType::Mqtt, "Unsupported", "00000000000000000"),
        (DatabaseType::Iotdb, "Unsupported", "00000000000000000"),
        (DatabaseType::Iris, "Oracle", "11110011110000000"),
        (DatabaseType::InfluxDb, "Unsupported", "00000000000000000"),
        (DatabaseType::InfluxDb3, "Unsupported", "00000000000000000"),
        (DatabaseType::VictoriaMetrics, "Unsupported", "00000000000000000"),
        (DatabaseType::Jdbc, "Unsupported", "00000000000000000"),
        (DatabaseType::Spark, "Unsupported", "00000000000000000"),
    ];

    fn sql_gate_bits(c: &TableStructureCapabilities) -> String {
        [
            c.add_column,
            c.drop_column,
            c.rename_column,
            c.alter_existing_column,
            c.reorder_column,
            c.comment,
            c.create_index,
            c.drop_index,
            c.rebuild_index,
            c.index_type,
            c.index_include,
            c.index_filter,
            c.index_comment,
            c.index_concurrent,
            c.add_primary_key,
            c.alter_primary_key,
            c.foreign_key,
        ]
        .iter()
        .map(|&on| if on { '1' } else { '0' })
        .collect()
    }

    #[test]
    fn sql_gate_table_is_frozen() {
        assert_eq!(SQL_GATES.len(), DatabaseType::ALL.len(), "every database type has a frozen row");
        for &database_type in DatabaseType::ALL {
            let (_, dialect, bits) = SQL_GATES
                .iter()
                .find(|(frozen, _, _)| *frozen == database_type)
                .unwrap_or_else(|| panic!("{database_type:?} has no frozen row"));
            // The DuckDB row exists only with the (default) `duckdb-sidecar` feature.
            if database_type == DatabaseType::DuckDb && !cfg!(feature = "duckdb-sidecar") {
                continue;
            }
            let caps = capabilities_for(Some(database_type), None);
            assert_eq!(format!("{:?}", caps.dialect), *dialect, "{database_type:?} dialect");
            assert_eq!(sql_gate_bits(&caps), *bits, "{database_type:?} SQL gates");
        }
        let gbase8s = capabilities_for(Some(DatabaseType::Gbase), Some("gbase8s"));
        assert_eq!(
            (format!("{:?}", gbase8s.dialect), sql_gate_bits(&gbase8s)),
            ("Informix".into(), "11110011100000000".into())
        );
        let gaussdb_m = gaussdb_m_capabilities();
        assert_eq!(
            (format!("{:?}", gaussdb_m.dialect), sql_gate_bits(&gaussdb_m)),
            ("GaussdbM".into(), "11111111110010110".into())
        );
        let none = capabilities_for(None, None);
        assert_eq!(
            (format!("{:?}", none.dialect), sql_gate_bits(&none)),
            ("Unsupported".into(), "00000000000000000".into())
        );
    }
}
