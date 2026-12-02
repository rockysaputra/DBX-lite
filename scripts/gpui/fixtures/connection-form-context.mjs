// The dialog state that `ConnectionDialog.vue`'s template conditions read, per form variant, for
// scripts/gpui/connection-form-fields.mjs. CD = apps/desktop/src/components/connection/ConnectionDialog.vue.
//
// Each name is defined the way CD defines it (the cited line), over the variant's `form`. Helpers
// that CD imports are the real modules, loaded under tsx. `MIRRORED` holds the verbatim CD text
// each definition copies: the generator fails when CD no longer contains one, which is the signal
// to revisit this file and crates/dbx-gpui/src/connections/form_rows.rs.
//
// Variant state: a new connection (`editingId` null), no connection groups, never tested, no
// saved tunnel profiles, no installed agent drivers (`agentDrivers` = [] as `loadAgentDrivers`
// leaves it for a fresh profile, CD:5787-5801), desktop runtime (`isDesktop`, CD:249).

/** Lite picker values (lib/connection/liteConnectionOptions.ts) plus the JDBC button (CD:5906). */
const BASE_VARIANTS = [
  ["mysql"],
  ["mariadb"],
  ["custom_mysql"],
  ["dolt"],
  ["postgres"],
  ["custom_postgres"],
  ["cockroachdb"],
  ["sqlserver"],
  ["oracle@service_name", { picker: "oracle", form: { oracle_connection_type: "service_name" } }],
  ["oracle@sid", { picker: "oracle", form: { oracle_connection_type: "sid" } }],
  ["oracle@tns", { picker: "oracle", form: { oracle_connection_type: "tns" } }],
  ["firebird"],
  ["db2"],
  ["informix"],
  ["iris"],
  ["cache"],
  ["jdbc"],
  ["jdbcx"],
  ["spanner@structured", { picker: "spanner", rawMode: false }],
  ["spanner@path", { picker: "spanner", rawMode: true }],
  ["clickhouse"],
  ["snowflake"],
  ["databricks"],
  ["sqlite@local", { picker: "sqlite" }],
  ["sqlite@ssh", { picker: "sqlite", hop: "ssh_password" }],
  ["redis@standalone", { picker: "redis", form: { redis_connection_mode: "standalone" } }],
  ["redis@sentinel", { picker: "redis", form: { redis_connection_mode: "sentinel" } }],
  ["redis@cluster", { picker: "redis", form: { redis_connection_mode: "cluster" } }],
  ["mongodb@form", { picker: "mongodb", mongoUseUrl: false }],
  ["mongodb@url", { picker: "mongodb", mongoUseUrl: true }],
  ["dynamodb"],
  ["elasticsearch@direct", { picker: "elasticsearch", esMode: "direct" }],
  ["elasticsearch@kibana", { picker: "elasticsearch", esMode: "kibana" }],
  ["cassandra"],
  ["victoriametrics"],
  ["mysql+edit+info", { picker: "mysql", editing: true, databaseInfo: true }],
  ["mysql+new+groups", { picker: "mysql", groups: true }],
];

/** `HopKind` (crates/dbx-gpui/src/connections/form_rows.rs) -> the selected layer CD renders. */
export const HOP_KINDS = {
  ssh_password: { type: "ssh", auth_method: "password" },
  ssh_key: { type: "ssh", auth_method: "key" },
  ssh_key_password: { type: "ssh", auth_method: "key+password" },
  ssh_agent: { type: "ssh", auth_method: "agent" },
  ssh_none: { type: "ssh", auth_method: "none" },
  proxy: { type: "proxy" },
  http_tunnel: { type: "http_tunnel" },
};

/**
 * Transport-tab variants: each hop kind as the only (selected, enabled) layer, plus none. For
 * SQLite an enabled SSH layer is what makes it remote (`sqliteUsesSsh`, CD:3183), so the SSH kinds
 * are sqlite@ssh; a proxy or HTTP layer leaves it local.
 */
const TRANSPORT_VARIANTS = ["mysql", "sqlite"].flatMap((picker) =>
  [...Object.keys(HOP_KINDS), "none"].map((hop) => [`${picker}+hop:${hop}`, { picker, hop: hop === "none" ? null : hop }]),
);

export const VARIANTS = [...BASE_VARIANTS, ...TRANSPORT_VARIANTS].map(([name, spec = {}]) => ({ name, picker: spec.picker ?? name, ...spec }));

/** How the Rust test rebuilds a variant: the picker value, the `@mode` suffix, and the row context. */
export function variantSetup(variant) {
  return {
    picker: variant.picker,
    mode: variant.name.split("+")[0].split("@")[1] ?? null,
    editing: !!variant.editing,
    groups: !!variant.groups,
    databaseInfo: !!variant.databaseInfo,
    hop: variant.hop ?? null,
  };
}

/** Verbatim CD text that the definitions below copy (checked by the generator). */
export const MIRRORED = [
  'const isDesktop = isTauriRuntime();',
  'const editingId = ref<string | null>(null);',
  'const connectionGroupOptions = computed(() => store.connectionGroupOptions.map((group) => ({ id: group.id, label: group.path.join(" / ") })));',
  'const selectedType = ref("mysql");',
  'const mongoUseUrl = ref(false);',
  'const elasticsearchConnectionMode = ref<ElasticsearchConnectionMode>("direct");',
  'const agentDrivers = ref<AgentDriverInstallState[]>([]);',
  'const h2ConnectionMode = ref<H2ConnectionMode>("file");',
  'const showGaussdbConnectionMode = computed(() => form.value.db_type === "gaussdb");',
  'get: () => gaussdbConnectionMode(form.value),',
  'const isGaussdbMJdbcConnection = computed(() => gaussdbDriverMode.value === "m-jdbc");',
  'const showGaussdbIdentifierQuoteStyle = computed(() => supportsGaussdbIdentifierQuoteStyle(form.value));',
  'const activeJdbcProductProfile = computed(() => jdbcProductProfileForConfig(form.value));',
  'return profile ? jdbcProductMode(profile, jdbcProductConnectionMode.value) : undefined;',
  'const dialogStep = ref<DialogStep>("select");',
  'return selectedType.value === "custom_mysql" || selectedType.value === "custom_postgres";',
  'const transportLayers = computed(() => form.value.transport_layers || []);',
  'const hasEnabledSshLayer = computed(() => transportLayers.value.some((layer) => layer.enabled !== false && layer.type === "ssh"));',
  'return layers.find((layer) => layer.id === selectedTransportLayerId.value) || layers[0] || null;',
  'const selectedSshLayer = computed(() => (selectedTransportLayer.value?.type === "ssh" ? selectedTransportLayer.value : null));',
  'const selectedProxyLayer = computed(() => (selectedTransportLayer.value?.type === "proxy" ? selectedTransportLayer.value : null));',
  'const selectedHttpTunnelLayer = computed(() => (selectedTransportLayer.value?.type === "http_tunnel" ? selectedTransportLayer.value : null));',
  'if (!sqliteSshOnlyTransport.value) return profiles;\n  return profiles.filter((profile) => profile.type === "ssh");',
  'const selectedLayerProfileId = computed(() => selectedTransportLayer.value?.profile_id || "");',
  'const isDamengCustomDriver = computed(() => form.value.db_type === "dameng" && damengDriverMode.value === "custom");',
  'const isJdbcConnection = computed(() => connectionFormKind.value === "jdbc");',
  'const connectionFormKind = computed(() => databaseConnectionFormKind(form.value.db_type));',
  'const isJdbcxConnection = computed(() => isJdbcConnection.value && form.value.driver_profile === JDBCX_DRIVER_PROFILE);',
  'return dbType === "prestosql" || dbType === "bigquery" || dbType === "dameng";',
  'const supportsNativeAgentJdbcDriverConfig = computed(() => supportsNativeAgentJdbcDriverConfigType(form.value.db_type) && (form.value.db_type !== "dameng" || isDamengCustomDriver.value));',
  'const isH2FileMode = computed(() => form.value.db_type === "h2" && h2ConnectionMode.value === "file");',
  'const isH2CustomDriver = computed(() => form.value.db_type === "h2" && form.value.driver_profile === "h2-custom");',
  'const usesLocalFilePathInput = computed(() => isLocalFileTypeDb(form.value.db_type) && (form.value.db_type !== "h2" || isH2FileMode.value));',
  'const supportsTlsToggle = computed(() => tlsCapableDatabaseTypes.has(form.value.db_type));',
  'const supportsCaCertificatePath = computed(() => form.value.db_type === "clickhouse" || form.value.db_type === "victoriametrics");',
  'const supportsGenericUrlParams = computed(() => form.value.db_type !== "manticoresearch" && form.value.db_type !== "hbase");',
  'const bareMysqlProfiles = new Set(["doris", "selectdb", "oceanbase"]);',
  'const supportsMysqlTlsOptions = computed(() => form.value.db_type === "starrocks" || (form.value.db_type === "mysql" && !bareMysqlProfiles.has(selectedType.value)));',
  'const supportsMysqlCleartextPasswordAuth = computed(() => form.value.db_type === "mysql" && !bareMysqlProfiles.has(selectedType.value));',
  'const supportsDoltSystemTables = computed(() => isDoltDriverProfile(form.value.driver_profile));',
  'const nativePostgresTlsDatabaseTypes = new Set<DatabaseType>(["postgres", "redshift", "gaussdb", "kwdb", "opengauss"]);',
  'const supportsPostgresTlsOptions = computed(() => nativePostgresTlsDatabaseTypes.has(form.value.db_type));',
  'if (form.value.db_type === "access" || isCloudflareD1Connection(form.value) || isH2FileMode.value || (form.value.db_type === "oracle" && form.value.oracle_connection_type === "tns")) {\n    return false;\n  }\n  if (form.value.db_type === "sqlite") {\n    return isDesktop;\n  }\n  return true;',
  'const sqliteSshOnlyTransport = computed(() => form.value.db_type === "sqlite");',
  'const sqliteUsesSsh = computed(() => form.value.db_type === "sqlite" && connectionUsesSsh(form.value));',
  'if (form.value.db_type === "sqlite" && sqliteUsesSsh.value) return false;\n  return showAgentDriverInstallHint(form.value.db_type, agentDrivers.value, form.value.driver_profile, { ssh: sqliteUsesSsh.value });',
  'const h2DriverMissing = computed(() => form.value.db_type === "h2" && isH2FileMode.value && agentDrivers.value.find((d) => d.db_type === "h2")?.installed !== true);',
  'const visibleDatabaseInfo = computed<DatabaseConnectionInfo | null>(() => visibleTestDatabaseInfo.value ?? visibleSavedDatabaseInfo.value ?? configuredDatabaseInfo.value);',
  'return normalizeDatabaseConnectionInfo(undefined, productName, form.value.database) ?? null;',
  'get: () => mongoUrlParam(form.value.url_params, "authMechanism") || "default",',
  // SpannerConnectionFields.vue:15 (inlined component)
  "const rawMode = ref(!!database.value?.trim() && !parseSpannerResourcePath(database.value));",
];

/** The CD imports the definitions call, loaded through `load(path)` (tsx, `@/` alias). */
export async function loadHelpers(load) {
  const [profiles, formKind, file, features, agent, dolt, d1, jdbcDialect, jdbcProducts, dbInfo] = await Promise.all([
    load("types/generated/connectionProfiles.ts"),
    load("lib/database/databaseDriverManifest.ts"),
    load("lib/connection/connectionFile.ts"),
    load("lib/database/databaseFeatureSupport.ts"),
    load("lib/connection/agentDriverInstallHint.ts"),
    load("lib/database/doltProfile.ts"),
    load("lib/connection/cloudflareD1.ts"),
    load("lib/database/jdbcDialect.ts"),
    load("lib/database/jdbcProductProfiles.ts"),
    load("lib/connection/connectionDatabaseInfo.ts"),
  ]);
  return {
    driverProfiles: { ...profiles.CONNECTION_PROFILES, ...jdbcProducts.jdbcProductDriverProfiles() }, // CD:1123-1126
    databaseConnectionFormKind: formKind.databaseConnectionFormKind,
    isLocalFileTypeDb: file.isLocalFileTypeDb,
    isSchemaAware: features.isSchemaAware,
    supportsDriverManagement: features.supportsDriverManagement,
    showAgentDriverInstallHint: agent.showAgentDriverInstallHint,
    connectionUsesSsh: agent.connectionUsesSsh,
    isDoltDriverProfile: dolt.isDoltDriverProfile,
    isCloudflareD1Connection: d1.isCloudflareD1Connection,
    gaussdbConnectionMode: jdbcDialect.gaussdbConnectionMode,
    supportsGaussdbIdentifierQuoteStyle: jdbcDialect.supportsGaussdbIdentifierQuoteStyle,
    jdbcProductProfileForConfig: jdbcProducts.jdbcProductProfileForConfig,
    configuredDatabaseProductName: dbInfo.configuredDatabaseProductName,
    normalizeDatabaseConnectionInfo: dbInfo.normalizeDatabaseConnectionInfo,
  };
}

// CD:3006-3032 `tlsCapableDatabaseTypes` (the generator also checks this list against CD).
export const TLS_CAPABLE_DATABASE_TYPES = ["mysql", "starrocks", "postgres", "redshift", "gaussdb", "kwdb", "opengauss", "questdb", "dameng", "redis", "etcd", "consul", "clickhouse", "elasticsearch", "easysearch", "meilisearch", "hbase", "qdrant", "milvus", "weaviate", "chromadb", "influxdb", "victoriametrics", "cassandra"];

/**
 * The names CD's template conditions read, for one variant. Lazy: a getter runs only when read.
 * `strict(object, label)` wraps `form` so the template reading a field this file does not set
 * throws instead of hiding a row; the getters below read the plain object.
 */
export function variantContext(variant, h, strict) {
  const profile = h.driverProfiles[variant.picker];
  if (!profile) throw new Error(`variant ${variant.name}: unknown picker value ${variant.picker}`);
  const hop = variant.hop ? { id: "hop-1", enabled: true, profile_id: "", ...HOP_KINDS[variant.hop] } : null;
  // `defaultForm` CD:347-399 + `applyProfile` CD:2328-2480 (the fields the conditions read).
  const form = {
    db_type: profile.type,
    driver_profile: variant.picker,
    driver_label: profile.label,
    url_params: profile.urlParams || "",
    database: profile.type === "dynamodb" ? "us-east-1" : profile.type === "victoriametrics" ? "metrics" : undefined,
    ssl: profile.type === "dynamodb", // CD:398, CD:2367
    oracle_connection_type: "service_name", // CD:381
    redis_connection_mode: "standalone", // CD:384
    transport_layers: hop ? [hop] : [], // CD:368
    ...variant.form,
  };
  const agentDrivers = []; // CD:741
  const isDesktop = true; // CD:249: GPUI is the desktop app
  const tlsCapableDatabaseTypes = new Set(TLS_CAPABLE_DATABASE_TYPES);
  const unsupported = (name) => {
    throw new Error(`variant ${variant.name}: ${name} is not modelled (not a Lite type)`);
  };
  const c = {
    form: strict(form, `variant ${variant.name}: form`),
    t: (key) => key,
    dialogStep: "config", // CD:770 (the template under test is the config step)
    editingId: variant.editing ? "connection-id" : null, // CD:308
    connectionGroupOptions: variant.groups ? [{ id: "group-1", label: "Group" }] : [], // CD:274
    selectedType: variant.picker, // CD:733 (`applyProfile` CD:2333)
    mongoUseUrl: !!variant.mongoUseUrl, // CD:735
    elasticsearchConnectionMode: variant.esMode ?? "direct", // CD:407
    rawMode: !!variant.rawMode, // SpannerConnectionFields.vue:15
    isSchemaAware: h.isSchemaAware, // CD:111
    isCustomCompatibleProfile: () => c.selectedType === "custom_mysql" || c.selectedType === "custom_postgres", // CD:2317-2319
    get isJdbcConnection() { return h.databaseConnectionFormKind(form.db_type) === "jdbc"; }, // CD:2976-2977
    get isJdbcxConnection() { return c.isJdbcConnection && form.driver_profile === "jdbcx"; }, // CD:2978
    get activeJdbcProductProfile() { return h.jdbcProductProfileForConfig(form); }, // CD:758
    get activeJdbcProductMode() { return c.activeJdbcProductProfile ? unsupported("activeJdbcProductMode") : undefined; }, // CD:759-762
    get isH2FileMode() { return form.db_type === "h2" && unsupported("h2ConnectionMode"); }, // CD:2988
    get isH2CustomDriver() { return form.db_type === "h2" && form.driver_profile === "h2-custom"; }, // CD:2989
    get h2DriverMissing() { return form.db_type === "h2" && c.isH2FileMode; }, // CD:3229
    get usesLocalFilePathInput() { return h.isLocalFileTypeDb(form.db_type) && (form.db_type !== "h2" || c.isH2FileMode); }, // CD:2990
    get isDamengCustomDriver() { return form.db_type === "dameng" && unsupported("damengDriverMode"); }, // CD:2841
    get supportsNativeAgentJdbcDriverConfig() { // CD:2983-2987
      const typeSupported = form.db_type === "prestosql" || form.db_type === "bigquery" || form.db_type === "dameng";
      return typeSupported && (form.db_type !== "dameng" || c.isDamengCustomDriver);
    },
    get sqliteUsesSsh() { return form.db_type === "sqlite" && h.connectionUsesSsh(form); }, // CD:3183
    get shouldShowAgentDriverInstallHint() { // CD:3224-3227
      if (form.db_type === "sqlite" && c.sqliteUsesSsh) return false;
      return h.showAgentDriverInstallHint(form.db_type, agentDrivers, form.driver_profile, { ssh: c.sqliteUsesSsh });
    },
    get mongoAuthMechanism() { return new URLSearchParams(form.url_params).get("authMechanism") || "default"; }, // CD:3478-3479 (url_params is empty for every variant)
    get visibleDatabaseInfo() { // CD:3398-3406: never tested; the configured info is never empty
      const productName = h.configuredDatabaseProductName({ db_type: form.db_type, driver_label: form.driver_label });
      return h.normalizeDatabaseConnectionInfo(undefined, productName, form.database) ?? null;
    },
    get supportsTlsToggle() { return tlsCapableDatabaseTypes.has(form.db_type); }, // CD:3033
    get supportsCaCertificatePath() { return form.db_type === "clickhouse" || form.db_type === "victoriametrics"; }, // CD:3034
    get supportsGenericUrlParams() { return form.db_type !== "manticoresearch" && form.db_type !== "hbase"; }, // CD:3035
    get supportsMysqlTlsOptions() { return form.db_type === "starrocks" || (form.db_type === "mysql" && !["doris", "selectdb", "oceanbase"].includes(c.selectedType)); }, // CD:3037-3038
    get supportsMysqlCleartextPasswordAuth() { return form.db_type === "mysql" && !["doris", "selectdb", "oceanbase"].includes(c.selectedType); }, // CD:3039
    get supportsDoltSystemTables() { return h.isDoltDriverProfile(form.driver_profile); }, // CD:3040
    get supportsPostgresTlsOptions() { return ["postgres", "redshift", "gaussdb", "kwdb", "opengauss"].includes(form.db_type); }, // CD:3103-3104
    get showGaussdbConnectionMode() { return form.db_type === "gaussdb"; }, // CD:588
    get isGaussdbMJdbcConnection() { return h.gaussdbConnectionMode(form) === "m-jdbc"; }, // CD:589-596
    get showGaussdbIdentifierQuoteStyle() { return h.supportsGaussdbIdentifierQuoteStyle(form); }, // CD:597
    get canUseTransportLayers() { // CD:3173-3181
      if (form.db_type === "access" || h.isCloudflareD1Connection(form) || (form.db_type === "h2" && c.isH2FileMode) || (form.db_type === "oracle" && form.oracle_connection_type === "tns")) return false;
      if (form.db_type === "sqlite") return isDesktop;
      return true;
    },
    get sqliteSshOnlyTransport() { return form.db_type === "sqlite"; }, // CD:3182
    get transportLayers() { return form.transport_layers || []; }, // CD:2705
    get hasEnabledSshLayer() { return c.transportLayers.some((layer) => layer.enabled !== false && layer.type === "ssh"); }, // CD:2706
    get selectedTransportLayer() { return c.transportLayers[0] || null; }, // CD:2707-2710 (`selectedTransportLayerId` is the only layer's id)
    get selectedSshLayer() { return c.selectedTransportLayer?.type === "ssh" ? c.selectedTransportLayer : null; }, // CD:2711
    get selectedProxyLayer() { return c.selectedTransportLayer?.type === "proxy" ? c.selectedTransportLayer : null; }, // CD:2712
    get selectedHttpTunnelLayer() { return c.selectedTransportLayer?.type === "http_tunnel" ? c.selectedTransportLayer : null; }, // CD:2713
    get tunnelProfiles() { return []; }, // CD:2715-2719: no saved tunnel profiles
    get selectedLayerProfileId() { return c.selectedTransportLayer?.profile_id || ""; }, // CD:2720
  };
  return c;
}
