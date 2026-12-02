//! The object-ops SQL service (ruling R7): the statement each single-object write runs, which
//! follow-ups it triggers and which toast it shows. Pure; the `dbx_core::db_admin_sql` builders do the
//! SQL, as the Tauri `build_*_sql` commands do (`src-tauri/src/commands/query.rs:462-600`).
//!
//! The CASCADE lists are Vue's (`lib/database/dbAdminSql.ts:328-337`), not the private core flags,
//! because the checkbox follows Vue: [`build_sql`] drops `cascade` where Vue would not offer it.
//!
//! `OpTarget::db_type` is the type Vue hands the builder, which the caller picks: the effective type
//! (`databaseTypeForNode`) for table admin, child drop and rename, the table-structure type
//! (`tableStructureDatabaseTypeForNode`, `SidebarTreeRuntimeHost.vue:2379`) for an object drop, and
//! the connection's own `db_type` for AUTO_INCREMENT (`useSidebarTableMutationRuntime.ts:120-128`).

use dbx_core::db_admin_sql::{
    build_drop_object_sql, build_drop_table_child_object_sql, build_drop_table_sql, build_empty_table_sql,
    build_mysql_auto_increment_sql, build_rename_object_sql, build_truncate_table_sql, build_vacuum_table_sql,
    DatabaseObjectType, DropObjectSqlOptions, DropTableChildObjectSqlOptions, MysqlAutoIncrementSqlOptions,
    RenameObjectSqlOptions, TableAdminSqlOptions, TableChildObjectType, VacuumTableSqlOptions,
};
use dbx_core::models::connection::DatabaseType;

/// The connection facts the builders need.
#[derive(Clone, Debug)]
pub struct OpTarget {
    pub db_type: DatabaseType,
    pub driver_profile: Option<String>,
    /// `connectionIdentifierQuote` (Cloud Spanner's dialects quote differently).
    pub identifier_quote: Option<String>,
}

/// A table by schema and name (`node.schema`, `node.label`).
#[derive(Clone, Debug, PartialEq)]
pub struct TableRef {
    pub schema: Option<String>,
    pub name: String,
}

/// One single-object write.
#[derive(Clone, Debug, PartialEq)]
pub enum ObjectOp {
    DropTable {
        table: TableRef,
        cascade: bool,
    },
    DropObject {
        object_type: DatabaseObjectType,
        schema: Option<String>,
        name: String,
        signature: Option<String>,
    },
    Truncate {
        table: TableRef,
        cascade: bool,
    },
    Empty {
        table: TableRef,
    },
    Vacuum {
        table: TableRef,
        full: bool,
        analyze: bool,
    },
    Rename {
        object_type: DatabaseObjectType,
        schema: Option<String>,
        old_name: String,
        new_name: String,
    },
    /// `value` is the decimal string the user typed, never parsed here (`dbAdminSql.spec.ts:56-69`).
    AutoIncrement {
        table: TableRef,
        value: String,
    },
    DropChild {
        object_type: TableChildObjectType,
        schema: Option<String>,
        table_name: String,
        name: String,
    },
}

/// Maps to the `dbx_core::db_admin_sql::build_*` builder; cascade is dropped where Vue would not offer it.
pub fn build_sql(target: &OpTarget, op: &ObjectOp) -> Result<String, String> {
    let database_type = Some(target.db_type);
    let admin = |table: &TableRef, cascade: Option<bool>| TableAdminSqlOptions {
        database_type,
        schema: table.schema.clone(),
        table_name: table.name.clone(),
        cascade,
        identifier_quote: target.identifier_quote.clone(),
    };
    match op {
        // `confirmDropTable` (`TM:463`): `dropTableCascade && supportsDropTableCascade(type)`.
        ObjectOp::DropTable { table, cascade } => {
            let cascade = *cascade && supports_drop_table_cascade(database_type);
            Ok(build_drop_table_sql(admin(table, cascade.then_some(true))))
        }
        // `dropObjectSqlOptionsForNode` (`RH:2376-2387`).
        ObjectOp::DropObject { object_type, schema, name, signature } => {
            Ok(build_drop_object_sql(DropObjectSqlOptions {
                database_type,
                object_type: *object_type,
                schema: schema.clone(),
                name: name.clone(),
                signature: signature.clone(),
                identifier_quote: target.identifier_quote.clone(),
            }))
        }
        // `confirmTruncateTable` (`TM:512`).
        ObjectOp::Truncate { table, cascade } => {
            let cascade = *cascade && supports_truncate_table_cascade(database_type);
            Ok(build_truncate_table_sql(admin(table, cascade.then_some(true))))
        }
        ObjectOp::Empty { table } => Ok(build_empty_table_sql(admin(table, None))),
        // `vacuumTableSqlOptions` (`TM:175-183`): no identifier quote.
        ObjectOp::Vacuum { table, full, analyze } => build_vacuum_table_sql(VacuumTableSqlOptions {
            database_type,
            schema: table.schema.clone(),
            table_name: table.name.clone(),
            full: *full,
            analyze: *analyze,
        }),
        ObjectOp::Rename { object_type, schema, old_name, new_name } => {
            build_rename_object_sql(RenameObjectSqlOptions {
                database_type,
                object_type: *object_type,
                schema: schema.clone(),
                old_name: old_name.clone(),
                new_name: new_name.clone(),
            })
        }
        // `mysqlAutoIncrementSqlOptionsForNode` (`TM:120-128`); the builder refuses non-native MySQL
        // and a value outside 1..=u64::MAX.
        ObjectOp::AutoIncrement { table, value } => build_mysql_auto_increment_sql(MysqlAutoIncrementSqlOptions {
            database_type,
            driver_profile: target.driver_profile.clone(),
            schema: table.schema.clone(),
            table_name: table.name.clone(),
            value: value.clone(),
        }),
        // `dropTableChildObjectSqlOptionsForNode` (`RH:2409-2421`).
        ObjectOp::DropChild { object_type, schema, table_name, name } => {
            build_drop_table_child_object_sql(DropTableChildObjectSqlOptions {
                database_type,
                object_type: *object_type,
                schema: schema.clone(),
                table_name: table_name.clone(),
                name: name.clone(),
            })
        }
    }
}

/// `DROP_TABLE_CASCADE_DATABASE_TYPES` (`dbAdminSql.ts:328`).
const DROP_TABLE_CASCADE_TYPES: [DatabaseType; 9] = [
    DatabaseType::Postgres,
    DatabaseType::Redshift,
    DatabaseType::Gaussdb,
    DatabaseType::Kwdb,
    DatabaseType::Kingbase,
    DatabaseType::Highgo,
    DatabaseType::Uxdb,
    DatabaseType::Vastbase,
    DatabaseType::OpenGauss,
];

/// `TRUNCATE_TABLE_CASCADE_DATABASE_TYPES` (`dbAdminSql.ts:329`): the drop list without Redshift.
const TRUNCATE_TABLE_CASCADE_TYPES: [DatabaseType; 8] = [
    DatabaseType::Postgres,
    DatabaseType::Gaussdb,
    DatabaseType::Kwdb,
    DatabaseType::Kingbase,
    DatabaseType::Highgo,
    DatabaseType::Uxdb,
    DatabaseType::Vastbase,
    DatabaseType::OpenGauss,
];

/// `supportsDropTableCascade` (`dbAdminSql.ts:331`).
pub fn supports_drop_table_cascade(db_type: Option<DatabaseType>) -> bool {
    db_type.is_some_and(|db_type| DROP_TABLE_CASCADE_TYPES.contains(&db_type))
}

/// `supportsTruncateTableCascade` (`dbAdminSql.ts:335`).
pub fn supports_truncate_table_cascade(db_type: Option<DatabaseType>) -> bool {
    db_type.is_some_and(|db_type| TRUNCATE_TABLE_CASCADE_TYPES.contains(&db_type))
}

/// `supportsNativeMysqlAutoIncrement` (`dbAdminSql.ts:322-326`): `mysql` with no profile or the
/// `mysql` profile (trimmed, any case).
pub fn supports_native_mysql_auto_increment(db_type: DatabaseType, driver_profile: Option<&str>) -> bool {
    if db_type != DatabaseType::Mysql {
        return false;
    }
    let profile = driver_profile.map(str::trim).unwrap_or_default();
    profile.is_empty() || profile.eq_ignore_ascii_case("mysql")
}

/// What the app does after a successful write.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FollowUp {
    /// `closeDroppedTableObjectTabsForNode`.
    CloseObjectTabs,
    /// `connectionStore.removePinnedTreeNodes([node])`.
    RemovePins,
    /// `connectionStore.removeTreeNode(node.id)` (and `releaseActiveNodeReference`).
    RemoveTreeNode,
    /// `refreshTableList(node)`: reload the parent object list.
    RefreshParentList,
    /// `refreshMutatedTableDataTabsForNode`.
    RefreshOpenDataTabs,
}

/// The follow-ups of `op`, in Vue's order.
///
/// - drop table (`TM:464-468`): close its tabs, remove the node;
/// - drop object (`RH:3247-3257`): close its tabs, clear its pins, refresh the parent list (the caller
///   removes the node itself when that refresh fails, `RH:3254`);
/// - truncate, empty (`TM:493, 516`) and AUTO_INCREMENT (`TM:167`): refresh the open data tabs;
/// - vacuum (`TM:214-232`): none;
/// - rename (`RH:3215-3217`): refresh the parent list (the caller also swaps the pin,
///   `replacePinnedTreeNode`, which needs the new node);
/// - child drop (`RH:3276-3277`): remove the node.
pub fn follow_ups(op: &ObjectOp) -> &'static [FollowUp] {
    match op {
        ObjectOp::DropTable { .. } => &[FollowUp::CloseObjectTabs, FollowUp::RemoveTreeNode],
        ObjectOp::DropObject { .. } => &[FollowUp::CloseObjectTabs, FollowUp::RemovePins, FollowUp::RefreshParentList],
        ObjectOp::Truncate { .. } | ObjectOp::Empty { .. } | ObjectOp::AutoIncrement { .. } => {
            &[FollowUp::RefreshOpenDataTabs]
        }
        ObjectOp::Vacuum { .. } => &[],
        ObjectOp::Rename { .. } => &[FollowUp::RefreshParentList],
        ObjectOp::DropChild { .. } => &[FollowUp::RemoveTreeNode],
    }
}

/// The `contextMenu.*Success` key, or `None` when Vue shows none.
pub fn success_toast_key(target: &OpTarget, op: &ObjectOp) -> Option<&'static str> {
    Some(match op {
        ObjectOp::DropTable { .. } => "contextMenu.dropTableSuccess",
        // `RH:3244-3245`: view and materialized view share a key; anything else is the event key.
        ObjectOp::DropObject { object_type, .. } => match object_type {
            DatabaseObjectType::View | DatabaseObjectType::MaterializedView => "contextMenu.dropViewSuccess",
            DatabaseObjectType::Procedure => "contextMenu.dropProcedureSuccess",
            DatabaseObjectType::Function => "contextMenu.dropFunctionSuccess",
            DatabaseObjectType::Event | DatabaseObjectType::Table => "contextMenu.dropEventSuccess",
        },
        ObjectOp::Truncate { .. } => "contextMenu.truncateTableSuccess",
        // `TM:491`: ClickHouse deletes asynchronously (a mutation), so it says "submitted".
        ObjectOp::Empty { .. } if target.db_type == DatabaseType::ClickHouse => "contextMenu.emptyTableSubmitted",
        ObjectOp::Empty { .. } => "contextMenu.emptyTableSuccess",
        ObjectOp::Vacuum { .. } => "contextMenu.vacuumTableSuccess",
        ObjectOp::Rename { .. } => "contextMenu.renameObjectSuccess",
        ObjectOp::AutoIncrement { .. } => "contextMenu.mysqlAutoIncrementSuccess",
        ObjectOp::DropChild { .. } => "contextMenu.dropTableChildObjectSuccess",
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(db_type: DatabaseType) -> OpTarget {
        OpTarget { db_type, driver_profile: None, identifier_quote: None }
    }

    fn table(schema: Option<&str>, name: &str) -> TableRef {
        TableRef { schema: schema.map(str::to_string), name: name.into() }
    }

    #[test]
    fn drop_table_cascade_only_where_vue_offers_it() {
        let drop = |cascade| ObjectOp::DropTable { table: table(Some("public"), "t"), cascade };
        let sql = build_sql(&target(DatabaseType::Postgres), &drop(true)).unwrap();
        assert!(sql.ends_with("CASCADE;"), "{sql}");
        let sql = build_sql(&target(DatabaseType::Postgres), &drop(false)).unwrap();
        assert!(!sql.contains("CASCADE"), "{sql}");
        let sql =
            build_sql(&target(DatabaseType::Mysql), &ObjectOp::DropTable { table: table(None, "t"), cascade: true })
                .unwrap();
        assert!(!sql.contains("CASCADE"), "{sql}");

        for db_type in DROP_TABLE_CASCADE_TYPES {
            assert!(supports_drop_table_cascade(Some(db_type)), "{db_type:?}");
        }
        assert!(supports_drop_table_cascade(Some(DatabaseType::Redshift)));
        for db_type in [DatabaseType::Mysql, DatabaseType::Oracle, DatabaseType::SqlServer, DatabaseType::Sqlite] {
            assert!(!supports_drop_table_cascade(Some(db_type)), "{db_type:?}");
        }
        assert!(!supports_drop_table_cascade(None));
    }

    #[test]
    fn truncate_cascade_excludes_redshift() {
        assert!(supports_drop_table_cascade(Some(DatabaseType::Redshift)));
        assert!(!supports_truncate_table_cascade(Some(DatabaseType::Redshift)));
        for db_type in TRUNCATE_TABLE_CASCADE_TYPES {
            assert!(supports_truncate_table_cascade(Some(db_type)), "{db_type:?}");
        }
        assert!(!supports_truncate_table_cascade(Some(DatabaseType::Mysql)));
        assert!(!supports_truncate_table_cascade(None));

        let truncate = ObjectOp::Truncate { table: table(Some("public"), "t"), cascade: true };
        let sql = build_sql(&target(DatabaseType::Postgres), &truncate).unwrap();
        assert!(sql.ends_with("CASCADE;"), "{sql}");
        let sql = build_sql(&target(DatabaseType::Redshift), &truncate).unwrap();
        assert!(!sql.contains("CASCADE"), "{sql}");
    }

    /// `dbAdminSql.spec.ts:71-92`, with all four combinations.
    #[test]
    fn vacuum_forwards_independent_full_and_analyze() {
        let vacuum = |full, analyze| ObjectOp::Vacuum { table: table(Some("public"), "events"), full, analyze };
        let postgres = target(DatabaseType::Postgres);
        assert_eq!(build_sql(&postgres, &vacuum(false, false)).unwrap(), r#"VACUUM "public"."events";"#);
        assert_eq!(build_sql(&postgres, &vacuum(true, false)).unwrap(), r#"VACUUM FULL "public"."events";"#);
        assert_eq!(build_sql(&postgres, &vacuum(false, true)).unwrap(), r#"VACUUM ANALYZE "public"."events";"#);
        assert_eq!(build_sql(&postgres, &vacuum(true, true)).unwrap(), r#"VACUUM FULL ANALYZE "public"."events";"#);
        // Not a PostgreSQL-family type: the builder refuses.
        assert!(build_sql(&target(DatabaseType::Mysql), &vacuum(false, false)).is_err());
    }

    /// `dbAdminSql.spec.ts:34-54`.
    #[test]
    fn auto_increment_is_available_only_for_explicit_native_mysql() {
        assert!(supports_native_mysql_auto_increment(DatabaseType::Mysql, None));
        assert!(supports_native_mysql_auto_increment(DatabaseType::Mysql, Some("")));
        assert!(supports_native_mysql_auto_increment(DatabaseType::Mysql, Some(" MySQL ")));
        for (db_type, profile) in [
            (DatabaseType::Jdbc, "mysql"),
            (DatabaseType::Mysql, "mariadb"),
            (DatabaseType::Mysql, "tidb"),
            (DatabaseType::Mysql, "oceanbase"),
            (DatabaseType::Mysql, "dolt"),
            (DatabaseType::Goldendb, "goldendb"),
            (DatabaseType::Mysql, "goldendb"),
            (DatabaseType::Doris, "doris"),
            (DatabaseType::Doris, "selectdb"),
            (DatabaseType::StarRocks, "starrocks"),
        ] {
            assert!(!supports_native_mysql_auto_increment(db_type, Some(profile)), "{db_type:?} {profile}");
        }
        assert!(!supports_native_mysql_auto_increment(DatabaseType::Postgres, None));

        // The builder agrees: a MariaDB profile and PostgreSQL are refused.
        let op = ObjectOp::AutoIncrement { table: table(Some("sales"), "events"), value: "5".into() };
        let mariadb = OpTarget { driver_profile: Some("mariadb".into()), ..target(DatabaseType::Mysql) };
        assert!(build_sql(&mariadb, &op).is_err());
        assert!(build_sql(&target(DatabaseType::Postgres), &op).is_err());
        assert!(build_sql(&target(DatabaseType::Mysql), &op).is_ok());
    }

    /// `dbAdminSql.spec.ts:56-69`.
    #[test]
    fn auto_increment_keeps_the_counter_as_a_decimal_string() {
        let op =
            ObjectOp::AutoIncrement { table: table(Some("sales"), "events"), value: "18446744073709551615".into() };
        let native = OpTarget { driver_profile: Some("mysql".into()), ..target(DatabaseType::Mysql) };
        let sql = build_sql(&native, &op).unwrap();
        assert!(sql.contains("18446744073709551615"), "{sql}");
        assert_eq!(sql, "ALTER TABLE `sales`.`events` AUTO_INCREMENT = 18446744073709551615;");
    }

    #[test]
    fn rename_and_child_drop_route_to_core_builders() {
        let postgres = target(DatabaseType::Postgres);
        let rename = ObjectOp::Rename {
            object_type: DatabaseObjectType::View,
            schema: Some("public".into()),
            old_name: "v_old".into(),
            new_name: "v_new".into(),
        };
        assert_eq!(
            build_sql(&postgres, &rename),
            build_rename_object_sql(RenameObjectSqlOptions {
                database_type: Some(DatabaseType::Postgres),
                object_type: DatabaseObjectType::View,
                schema: Some("public".into()),
                old_name: "v_old".into(),
                new_name: "v_new".into(),
            })
        );
        assert!(build_sql(&postgres, &rename).unwrap().starts_with("ALTER VIEW"));

        let child = ObjectOp::DropChild {
            object_type: TableChildObjectType::Index,
            schema: Some("public".into()),
            table_name: "t".into(),
            name: "t_idx".into(),
        };
        assert_eq!(
            build_sql(&postgres, &child),
            build_drop_table_child_object_sql(DropTableChildObjectSqlOptions {
                database_type: Some(DatabaseType::Postgres),
                object_type: TableChildObjectType::Index,
                schema: Some("public".into()),
                table_name: "t".into(),
                name: "t_idx".into(),
            })
        );

        let drop = ObjectOp::DropObject {
            object_type: DatabaseObjectType::Function,
            schema: Some("public".into()),
            name: "f".into(),
            signature: Some("integer".into()),
        };
        assert_eq!(
            build_sql(&postgres, &drop).unwrap(),
            build_drop_object_sql(DropObjectSqlOptions {
                database_type: Some(DatabaseType::Postgres),
                object_type: DatabaseObjectType::Function,
                schema: Some("public".into()),
                name: "f".into(),
                signature: Some("integer".into()),
                identifier_quote: None,
            })
        );
        assert!(build_sql(&postgres, &drop).unwrap().ends_with("(integer);"));
    }

    #[test]
    fn follow_ups_match_vue() {
        let t = table(Some("public"), "t");
        assert_eq!(
            follow_ups(&ObjectOp::DropTable { table: t.clone(), cascade: false }),
            [FollowUp::CloseObjectTabs, FollowUp::RemoveTreeNode]
        );
        let drop_object = ObjectOp::DropObject {
            object_type: DatabaseObjectType::View,
            schema: None,
            name: "v".into(),
            signature: None,
        };
        assert_eq!(
            follow_ups(&drop_object),
            [FollowUp::CloseObjectTabs, FollowUp::RemovePins, FollowUp::RefreshParentList]
        );
        for op in [
            ObjectOp::Truncate { table: t.clone(), cascade: true },
            ObjectOp::Empty { table: t.clone() },
            ObjectOp::AutoIncrement { table: t.clone(), value: "1".into() },
        ] {
            assert_eq!(follow_ups(&op), [FollowUp::RefreshOpenDataTabs], "{op:?}");
        }
        assert!(follow_ups(&ObjectOp::Vacuum { table: t.clone(), full: true, analyze: false }).is_empty());
        let child = ObjectOp::DropChild {
            object_type: TableChildObjectType::Column,
            schema: None,
            table_name: "t".into(),
            name: "c".into(),
        };
        assert_eq!(follow_ups(&child), [FollowUp::RemoveTreeNode]);
        let rename = ObjectOp::Rename {
            object_type: DatabaseObjectType::Table,
            schema: None,
            old_name: "a".into(),
            new_name: "b".into(),
        };
        assert_eq!(follow_ups(&rename), [FollowUp::RefreshParentList]);
    }

    #[test]
    fn success_toast_keys_match_vue() {
        let t = table(None, "t");
        let postgres = target(DatabaseType::Postgres);
        let clickhouse = target(DatabaseType::ClickHouse);
        assert_eq!(
            success_toast_key(&clickhouse, &ObjectOp::Empty { table: t.clone() }),
            Some("contextMenu.emptyTableSubmitted")
        );
        assert_eq!(
            success_toast_key(&postgres, &ObjectOp::Empty { table: t.clone() }),
            Some("contextMenu.emptyTableSuccess")
        );
        assert_eq!(
            success_toast_key(&postgres, &ObjectOp::DropTable { table: t.clone(), cascade: false }),
            Some("contextMenu.dropTableSuccess")
        );
        assert_eq!(
            success_toast_key(&postgres, &ObjectOp::Truncate { table: t.clone(), cascade: false }),
            Some("contextMenu.truncateTableSuccess")
        );
        assert_eq!(
            success_toast_key(&postgres, &ObjectOp::Vacuum { table: t.clone(), full: false, analyze: false }),
            Some("contextMenu.vacuumTableSuccess")
        );
        assert_eq!(
            success_toast_key(&target(DatabaseType::Mysql), &ObjectOp::AutoIncrement { table: t, value: "1".into() }),
            Some("contextMenu.mysqlAutoIncrementSuccess")
        );
        for (object_type, key) in [
            (DatabaseObjectType::View, "contextMenu.dropViewSuccess"),
            (DatabaseObjectType::MaterializedView, "contextMenu.dropViewSuccess"),
            (DatabaseObjectType::Procedure, "contextMenu.dropProcedureSuccess"),
            (DatabaseObjectType::Function, "contextMenu.dropFunctionSuccess"),
            (DatabaseObjectType::Event, "contextMenu.dropEventSuccess"),
        ] {
            let op = ObjectOp::DropObject { object_type, schema: None, name: "o".into(), signature: None };
            assert_eq!(success_toast_key(&postgres, &op), Some(key), "{object_type:?}");
        }
        let rename = ObjectOp::Rename {
            object_type: DatabaseObjectType::Table,
            schema: None,
            old_name: "a".into(),
            new_name: "b".into(),
        };
        assert_eq!(success_toast_key(&postgres, &rename), Some("contextMenu.renameObjectSuccess"));
        let child = ObjectOp::DropChild {
            object_type: TableChildObjectType::Index,
            schema: None,
            table_name: "t".into(),
            name: "i".into(),
        };
        assert_eq!(success_toast_key(&postgres, &child), Some("contextMenu.dropTableChildObjectSuccess"));
    }
}
