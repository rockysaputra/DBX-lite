//! What the structure editor may edit per database type: Vue's `getTableStructureCapabilities`
//! (`lib/table/tableStructureCapabilities.ts`, "TSC") and `getTableMetadataCapabilities`
//! (`lib/table/tableMetadataCapabilities.ts`, "TMC").
//!
//! The row comes from the `dbx-core` table (`table_structure_capabilities_for_connection`), which
//! is also the SQL builders' gate. Vue's UI table differs from it for nine types; those rows are
//! replaced by `VUE_OVERRIDES` (plan ruling R2). `tests/structure_caps_parity.rs` proves the result
//! equals Vue for every database type.

use dbx_core::models::connection::{ConnectionConfig, DatabaseType};
use dbx_core::table_structure_sql::{
    structure_dialect_label, table_structure_capabilities, table_structure_capabilities_for_connection,
};
use serde::{Deserialize, Serialize};

pub use dbx_core::table_structure_sql::{AlterStrategy, StructureDialect, TableStructureCapabilities};

use crate::connections::rules::effective_database_type;
use crate::sql::completion::parse_database_type;

/// Vue `TableInfoTab` (types/database.ts:1083).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TableInfoTab {
    Columns,
    Indexes,
    ForeignKeys,
    Constraints,
    Triggers,
    Ddl,
}

impl TableInfoTab {
    pub const ALL: [TableInfoTab; 6] =
        [Self::Columns, Self::Indexes, Self::ForeignKeys, Self::Constraints, Self::Triggers, Self::Ddl];
}

/// Vue `TableStructureCapabilities` (TSC:7-30): the core row plus the Vue dialect name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StructureCaps {
    /// Vue `TableStructureDialect` (TSC:4).
    pub dialect: &'static str,
    pub caps: TableStructureCapabilities,
}

/// The Vue dialect name of a core dialect (TSC:4):
/// "mysql" | "postgres" | "sqlite" | "duckdb" | "sqlserver" | "oracle" | "h2" | "clickhouse" |
/// "informix" | "influxdb" | "unsupported". Matched on the core label so a workspace build that
/// turns on `dbx-core/duckdb-sidecar` (adding `StructureDialect::DuckDb`) needs no other arm.
pub fn ui_dialect(dialect: StructureDialect) -> &'static str {
    match structure_dialect_label(dialect).as_str() {
        // Doris and Manticore use Vue's mysql dialect (TSC:292-297, :328); GaussDB M is MySQL-compatible.
        "mysql" | "doris" | "manticoresearch" | "gaussdb-m" => "mysql",
        // QuestDB uses the postgres dialect (TSC:299-300).
        "postgres" | "questdb" => "postgres",
        "sqlite" => "sqlite",
        "duckdb" => "duckdb",
        "sqlserver" => "sqlserver",
        // Dameng and Oscar use the Oracle-compatible row (TSC:191-218, :332).
        "oracle" | "dameng" | "oscar" => "oracle",
        "h2" => "h2",
        "clickhouse" => "clickhouse",
        "informix" => "informix",
        _ => "unsupported",
    }
}

/// How a Vue row replaces the core row for one database type.
#[derive(Clone, Copy, Debug)]
enum VueOverride {
    /// The (finished) core row of another type.
    RowOf(DatabaseType),
    /// The core row with `foreign_key` replaced.
    ForeignKey(bool),
    /// Vue's `duckdbCapabilities` (the core row is behind `duckdb-sidecar`, off in GPUI).
    DuckDb,
    /// Vue's `accessCapabilities`.
    Access,
    /// Vue's `influxdbCapabilities`.
    InfluxDb,
}

/// The rows where Vue's UI gate differs from the core SQL gate (ruling R2). The core values stay.
const VUE_OVERRIDES: &[(DatabaseType, VueOverride)] = &[
    // TSC:328 `doris: mysqlCapabilities`; the core keeps a Doris-only row without indexes or keys.
    (DatabaseType::Doris, VueOverride::RowOf(DatabaseType::Mysql)),
    // TSC:321-324 `firebirdCapabilities = { ...postgresCapabilities, foreignKey: false }`.
    (DatabaseType::Firebird, VueOverride::ForeignKey(false)),
    // TSC:208-211 `oracleCapabilities` adds the primary key only: no foreign keys in the UI.
    (DatabaseType::Oracle, VueOverride::ForeignKey(false)),
    // TSC:128-139 `redshiftCapabilities = { ...postgresCapabilities, … }` keeps `foreignKey: true`.
    (DatabaseType::Redshift, VueOverride::ForeignKey(true)),
    // TSC:341 `vertica: redshiftCapabilities`.
    (DatabaseType::Vertica, VueOverride::ForeignKey(true)),
    // TSC:349 `turso: sqliteCapabilities` (never the native-SQLite rebuild row).
    (DatabaseType::Turso, VueOverride::RowOf(DatabaseType::Sqlite)),
    // TSC:160-169 `duckdbCapabilities`.
    (DatabaseType::DuckDb, VueOverride::DuckDb),
    // TSC:271-276 `accessCapabilities`: dialect h2 with create table, add column and create index.
    (DatabaseType::Access, VueOverride::Access),
    // TSC:278-290 `influxdbCapabilities`: dialect "influxdb", every flag false.
    (DatabaseType::InfluxDb, VueOverride::InfluxDb),
];

fn apply_override(rule: VueOverride, core: TableStructureCapabilities) -> StructureCaps {
    match rule {
        VueOverride::RowOf(database_type) => {
            let caps = table_structure_capabilities(Some(database_type), None);
            StructureCaps { dialect: ui_dialect(caps.dialect), caps }
        }
        VueOverride::ForeignKey(foreign_key) => {
            let caps = TableStructureCapabilities { foreign_key, ..core };
            StructureCaps { dialect: ui_dialect(caps.dialect), caps }
        }
        VueOverride::DuckDb => StructureCaps {
            dialect: "duckdb",
            caps: TableStructureCapabilities {
                dialect: core.dialect,
                create_table: true,
                add_column: true,
                drop_column: true,
                rename_column: true,
                create_index: true,
                drop_index: true,
                rebuild_index: true,
                ..TableStructureCapabilities::default()
            },
        },
        VueOverride::Access => StructureCaps {
            dialect: "h2",
            caps: TableStructureCapabilities {
                dialect: StructureDialect::H2,
                create_table: true,
                add_column: true,
                create_index: true,
                ..TableStructureCapabilities::default()
            },
        },
        VueOverride::InfluxDb => StructureCaps { dialect: "influxdb", caps: TableStructureCapabilities::default() },
    }
}

/// `getTableStructureCapabilities(dbType, connectionDbType, productVersion)` (TSC:375):
/// `table_structure_capabilities_for_connection(db, connection_db, None, version)` plus
/// `VUE_OVERRIDES`. `db` is already the structure database type (`structure_database_type`), so
/// no driver profile is passed (Vue passes none either).
pub fn structure_capabilities(
    db: Option<DatabaseType>,
    connection_db: Option<DatabaseType>,
    product_version: Option<&str>,
) -> StructureCaps {
    let core = table_structure_capabilities_for_connection(db, connection_db, None, product_version);
    match db.and_then(|db| VUE_OVERRIDES.iter().find(|(t, _)| *t == db)) {
        Some(&(_, rule)) => apply_override(rule, core),
        None => StructureCaps { dialect: ui_dialect(core.dialect), caps: core },
    }
}

/// `tableStructureDatabaseTypeForConnection` (jdbcDialect.ts:205-209): GBase without the
/// `gbase8s` profile stays `gbase` (its own capability row); everything else is the effective
/// database type (`gbase8s` → informix, JDBC → the inferred dialect).
pub fn structure_database_type(config: &ConnectionConfig) -> Option<DatabaseType> {
    if config.db_type == DatabaseType::Gbase && config.driver_profile.as_deref() != Some("gbase8s") {
        return Some(DatabaseType::Gbase);
    }
    parse_database_type(effective_database_type(config))
}

/// `canEditTableStructure` (TSC:389-392).
pub fn can_edit_table_structure(db: Option<DatabaseType>) -> bool {
    let caps = structure_capabilities(db, None, None).caps;
    caps.create_table || caps.add_column || caps.alter_existing_column || caps.create_index || caps.drop_index
}

/// `supportsLocalTableColumnReorder` (TSC:394-397): the editor reorders locally when the
/// database cannot reorder physically.
pub fn supports_local_table_column_reorder(db: Option<DatabaseType>, connection_db: Option<DatabaseType>) -> bool {
    can_edit_table_structure(db) && !structure_capabilities(db, connection_db, None).caps.reorder_column
}

/// `isPhysicalTableColumnOrderChange` (TSC:399-401).
pub fn is_physical_table_column_order_change(
    db: Option<DatabaseType>,
    connection_db: Option<DatabaseType>,
    original_position: Option<usize>,
    current: usize,
) -> bool {
    structure_capabilities(db, connection_db, None).caps.reorder_column && original_position != Some(current)
}

/// `canAddTableStructureColumn` (TSC:411-414).
pub fn can_add_table_structure_column(db: Option<DatabaseType>, create_mode: bool) -> bool {
    let caps = structure_capabilities(db, None, None).caps;
    if create_mode {
        caps.create_table
    } else {
        caps.add_column
    }
}

/// Vue `TableMetadataCapabilities` (TMC:3-10).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TableMetadataCaps {
    pub columns: bool,
    pub indexes: bool,
    pub foreign_keys: bool,
    pub constraints: bool,
    pub triggers: bool,
    pub ddl: bool,
}

/// TMC:12-23: constraints are off unless the driver implements `list_constraints`.
const DEFAULT_METADATA_CAPS: TableMetadataCaps = TableMetadataCaps {
    columns: true,
    indexes: true,
    foreign_keys: true,
    constraints: false,
    triggers: true,
    ddl: true,
};

/// TMC:56-122: the search, vector and time-series stores have no indexes, keys, triggers or DDL.
const NO_RELATIONAL_METADATA: TableMetadataCaps =
    TableMetadataCaps { indexes: false, foreign_keys: false, triggers: false, ddl: false, ..DEFAULT_METADATA_CAPS };

/// `getTableMetadataCapabilities` (TMC:130-132) over `capabilityByType` (TMC:25-128).
pub fn table_metadata_capabilities(db: Option<DatabaseType>) -> TableMetadataCaps {
    let base = DEFAULT_METADATA_CAPS;
    let Some(db) = db else { return base };
    match db {
        // TMC:26-42: list_constraints is implemented natively or through agents.
        DatabaseType::Oracle
        | DatabaseType::Kingbase
        | DatabaseType::Vastbase
        | DatabaseType::OpenGauss
        | DatabaseType::Postgres => TableMetadataCaps { constraints: true, ..base },
        // TMC:43-48: MongoDB shows collection indexes only.
        DatabaseType::MongoDb => {
            TableMetadataCaps { columns: false, foreign_keys: false, triggers: false, ddl: false, ..base }
        }
        // TMC:49-56.
        DatabaseType::ClickHouse | DatabaseType::ManticoreSearch => {
            TableMetadataCaps { foreign_keys: false, triggers: false, ..base }
        }
        // TMC:57-122.
        DatabaseType::Elasticsearch
        | DatabaseType::Easysearch
        | DatabaseType::Meilisearch
        | DatabaseType::Hbase
        | DatabaseType::Qdrant
        | DatabaseType::Milvus
        | DatabaseType::Weaviate
        | DatabaseType::ChromaDb
        | DatabaseType::InfluxDb3
        | DatabaseType::InfluxDb
        | DatabaseType::VictoriaMetrics => NO_RELATIONAL_METADATA,
        // TMC:123-127.
        DatabaseType::Questdb => TableMetadataCaps { indexes: true, foreign_keys: false, triggers: false, ..base },
        _ => base,
    }
}

/// `firstStructureMetadataTab` (TMC:134-144): the first editable tab; DDL only outside create mode.
pub fn first_structure_metadata_tab(caps: &TableMetadataCaps, create_mode: bool) -> TableInfoTab {
    if caps.columns {
        TableInfoTab::Columns
    } else if caps.indexes {
        TableInfoTab::Indexes
    } else if caps.foreign_keys {
        TableInfoTab::ForeignKeys
    } else if caps.constraints {
        TableInfoTab::Constraints
    } else if caps.triggers {
        TableInfoTab::Triggers
    } else if !create_mode && caps.ddl {
        TableInfoTab::Ddl
    } else {
        TableInfoTab::Columns
    }
}

/// `isStructureMetadataTabSupported` (TMC:146-155).
pub fn is_structure_metadata_tab_supported(tab: TableInfoTab, caps: &TableMetadataCaps, create_mode: bool) -> bool {
    match tab {
        TableInfoTab::Columns => caps.columns,
        TableInfoTab::Indexes => caps.indexes,
        TableInfoTab::ForeignKeys => caps.foreign_keys,
        TableInfoTab::Constraints => caps.constraints,
        TableInfoTab::Triggers => caps.triggers,
        TableInfoTab::Ddl => caps.ddl && !create_mode,
    }
}
