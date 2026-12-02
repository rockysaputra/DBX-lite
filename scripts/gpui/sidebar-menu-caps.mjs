// Capability gates of the sidebar context menus (SidebarTreeRuntimeHost.vue buildXxxSidebarMenu),
// evaluated with the real Vue modules and written as data for crates/dbx-gpui/src/sidebar/menus.rs.
//
// Each flag is a list of the db types where the Vue predicate is true. Two key spaces exist,
// because the Vue predicates read two different values:
// - "eff" flags are computed from `effectiveDatabaseTypeForConnection(config)` (`currentDatabaseType()`);
//   the Rust side looks them up by `rules::effective_database_type(config)`;
// - "raw" flags read the config itself (`config.db_type`, read-only, driver profile) and are evaluated
//   on a minimal config of that type: no read-only flag, no driver profile, no password.
// A flag named `x:<nodeType>` is evaluated on a synthetic node of that type.
import { join } from "node:path";
import { pathToFileURL } from "node:url";

/** Node types whose `canViewDatabaseObjectDependencies` the menus read. */
const DEPENDENCY_NODE_TYPES = ["table", "view", "materialized_view", "index", "fkey", "trigger", "procedure", "function", "package", "package-body"];
/** `nodeRenameObjectType` (RH:2999-3005). */
const RENAME_OBJECT_TYPES = [
  ["table", "TABLE"],
  ["view", "VIEW"],
  ["materialized_view", "MATERIALIZED_VIEW"],
  ["procedure", "PROCEDURE"],
  ["function", "FUNCTION"],
];

export async function buildMenuCaps({ src, manifestTypes }) {
  const load = (path) => import(pathToFileURL(join(src, path)).href);
  const feature = await load("lib/database/databaseFeatureSupport.ts");
  const capabilities = await load("lib/database/databaseCapabilities.ts");
  const jdbcDialect = await load("lib/database/jdbcDialect.ts");
  const namespace = await load("lib/database/databaseNamespaceCreation.ts");
  const properties = await load("lib/database/databasePropertyEditing.ts");
  const dbAdmin = await load("lib/database/dbAdminSql.ts");
  const rename = await load("lib/table/objectRenameSql.ts");
  const sourceEditor = await load("lib/table/objectSourceEditor.ts");
  const processList = await load("lib/database/processListDrivers.ts");
  const mysqlStatus = await load("lib/database/mysqlServerStatus.ts");
  const pgStatus = await load("lib/database/postgresServerStatus.ts");
  const xuguStatus = await load("lib/database/xuguServerStatus.ts");
  const dependencies = await load("lib/database/databaseObjectDependencies.ts");
  const objectCaps = await load("lib/database/databaseObjectCapabilities.ts");
  const backup = await load("lib/backup/scheduledDatabaseBackup.ts");
  const visibleMenu = await load("lib/sidebar/sidebarVisibleFilterMenu.ts");
  const visibleDatabases = await load("lib/database/visibleDatabases.ts");
  const structure = await load("lib/table/tableStructureCapabilities.ts");
  const urlBuilder = await load("lib/connection/connectionUrlBuilder.ts");

  const config = (dbType) => ({ id: "c1", name: "Conn", db_type: dbType, host: "db.example.com", port: 1, username: "root", password: "" });
  const node = (type, extra = {}) => ({ id: `c1:${type}`, label: "x", type, connectionId: "c1", database: "db", schema: "s", tableName: "t", objectName: "x", ...extra });

  const flags = {};
  const add = (name, test) => {
    flags[name] = manifestTypes.filter((type) => {
      try {
        return !!test(type);
      } catch (error) {
        throw new Error(`menu flag ${name} for ${type}: ${error.message}`);
      }
    });
  };

  // ---- eff flags: the argument is the effective db type ----
  add("eff.queryActions", (t) => feature.supportsConnectionQueryActions(t));
  add("eff.aiContext", (t) => feature.supportsAiAssistantContext(t));
  add("eff.diagram", (t) => feature.supportsSchemaDiagram(t));
  add("eff.databaseSearch", (t) => feature.supportsDatabaseSearch(t));
  add("eff.tableImport", (t) => feature.supportsTableImport(t));
  add("eff.fieldLineage", (t) => feature.supportsFieldLineage(t));
  add("eff.schemaComment", (t) => dbAdmin.supportsSchemaComment(t));
  add("eff.truncate", (t) => capabilities.supportsTableTruncate(t));
  add("eff.vacuum", (t) => capabilities.supportsTableVacuum(t));
  add("eff.typeObjectSource", (t) => objectCaps.supportsTypeObjectSource(t));
  add("eff.dropColumn", (t) => structure.getTableStructureCapabilities(t).dropColumn);
  add("eff.dropIndex", (t) => structure.getTableStructureCapabilities(t).dropIndex);
  for (const type of DEPENDENCY_NODE_TYPES) add(`eff.dependencies:${type}`, (t) => dependencies.canViewDatabaseObjectDependencies(t, node(type)));
  for (const [type, objectType] of RENAME_OBJECT_TYPES) {
    add(`eff.rename:${type}`, (t) => rename.supportsObjectRename(t, objectType) || sourceEditor.supportsSourceBackedRoutineRename(t, objectType));
  }

  // ---- raw flags: the argument is the connection ----
  add("raw.sqlFile", (t) => feature.supportsSqlFileExecution(t));
  add("raw.scheduledBackup", (t) => backup.supportsScheduledDatabaseBackup(t));
  add("raw.databaseCreate", (t) => feature.supportsDatabaseCreation(t));
  add("raw.databaseRename", (t) => rename.supportsDatabaseRename(t));
  add("raw.createNamespace", (t) => namespace.canCreateConnectionNamespace(config(t)));
  add("raw.namespaceAttach", (t) => namespace.connectionNamespaceCreationTarget(config(t)) === "attach");
  add("raw.namespaceSchema", (t) => namespace.connectionNamespaceCreationTarget(config(t)) === "schema");
  add("raw.namespaceDatabase", (t) => namespace.connectionNamespaceCreationTarget(config(t)) === "database");
  add("raw.createSchema:database", (t) => namespace.canCreateDatabaseNodeNamespace(config(t), node("database")));
  add("raw.createSchema:schema", (t) => namespace.canCreateDatabaseNodeNamespace(config(t), node("schema")));
  add("raw.editDatabaseProperties", (t) => properties.canEditDatabaseProperties(config(t), node("database")));
  add("raw.tableStructureEdit", (t) => feature.supportsTableStructureEditing(jdbcDialect.tableStructureDatabaseTypeForConnection(config(t))));
  add("raw.processList", (t) => processList.connectionSupportsProcessList(config(t)));
  add("raw.serverDashboard", (t) => t === "nacos" || xuguStatus.connectionSupportsXuguServerDashboard(config(t)) || mysqlStatus.connectionSupportsServerDashboard(config(t)) || pgStatus.connectionSupportsServerDashboard(config(t)));
  add("raw.mysqlAutoIncrement", (t) => dbAdmin.supportsNativeMysqlAutoIncrement(config(t)));
  add("raw.visibleDatabases", (t) => visibleMenu.connectionCanConfigureSidebarVisibleDatabases(t));
  add("raw.visibleSchemas:connection", (t) => feature.canConfigureVisibleSchemasForTreeNode(t, "connection", undefined));
  add("raw.visibleSchemas:database", (t) => feature.canConfigureVisibleSchemasForTreeNode(t, "database", "db"));
  add("raw.visibleSchemaFilter", (t) => visibleDatabases.connectionUsesVisibleSchemaFilter(config(t)));
  // `connectionSupportsUrlCopy` on a config with a host; the Rust side adds the explicit-string / h2 port 0 cases.
  add("raw.urlCopy", (t) => urlBuilder.connectionSupportsUrlCopy({ ...config(t), connection_string: "" }));
  add("raw.objectBrowser:database", (t) => feature.supportsObjectBrowserTreeNode(t, "database"));
  // `supportsTransfer(config.db_type)` (RH:1263): the table clipboard's transfer gate, read on both sides.
  add("raw.dataTransfer", (t) => feature.supportsTransfer(t));

  return flags;
}

const rs = (value) => `"${String(value).replace(/[\\"]/g, (c) => `\\${c}`)}"`;

export function renderMenuCaps(flags) {
  const lines = [];
  lines.push("/// Sidebar context-menu gates evaluated by scripts/gpui/sidebar-menu-caps.mjs: (flag, db types where it holds).");
  lines.push("/// `eff.*` flags are keyed by the effective db type, `raw.*` flags by `config.db_type` on a minimal config.");
  lines.push("pub const MENU_CAPS: &[(&str, &[&str])] = &[");
  for (const [name, types] of Object.entries(flags)) {
    lines.push(`    (${rs(name)}, &[${types.map(rs).join(", ")}]),`);
  }
  lines.push("];", "");
  return lines.join("\n");
}
