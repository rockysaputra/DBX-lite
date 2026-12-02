//! The pure state behind Export Database: the form, the all-databases plan, the option gates,
//! file names and progress text. Vue: `components/export/DatabaseExportDialog.vue` (`DED`),
//! `lib/export/databaseExport.ts` (`DE`), `lib/export/databaseExportSelection.ts` (`DES`).
//!
//! The Vue watchers become transitions: each one applies its assignments, runs the
//! `database` and `schema` watchers on the values that changed (`flush`) and returns the
//! load the dialog must perform next. A load that a later change made stale is dropped by
//! the dialog, so the transitions clear the loading flag of a load they supersede.

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use dbx_core::database_export::{DatabaseExportRequest, ExportProgress, ExportStatus};
use regex::Regex;

use crate::connections::js;
use crate::grid::export::dialogs::normalized_split_mb;
use crate::sidebar::tables::{is_schema_aware, is_single_database, is_xugu_synthetic_scope};

/// `normalizedSplitSqlPartMaxMb` (DED:168-172) over the text of the size field. Vue's field is a
/// `type="number"` input with `v-model.number`: an emptied or invalid field holds `""`, and
/// `Number("")` is 0, which clamps to `MIN_SPLIT_SQL_PART_MB`: the shared [`normalized_split_mb`],
/// which the grid's SQL INSERT dialog uses too.
pub fn database_split_mb(text: &str) -> u32 {
    normalized_split_mb(text)
}

/// `POSTGRES_ALL_SCHEMAS` (DED:62): the "All schemas" entry of the PostgreSQL schema select.
pub const POSTGRES_ALL_SCHEMAS: &str = "__DBX_ALL_SCHEMAS__";
/// `batchSize: 1000` (DED:404, :546).
pub const DATABASE_EXPORT_BATCH_SIZE: usize = 1000;

/// `filterExportableSchemas` (DE:88-91): Xugu's synthetic tree scopes are not real schemas.
pub fn filter_exportable_schemas(schemas: Vec<String>, db_type: Option<&str>) -> Vec<String> {
    if db_type != Some("xugu") {
        return schemas;
    }
    schemas.into_iter().filter(|schema| !is_xugu_synthetic_scope(schema)).collect()
}

/// `AllDatabaseExportPlanItem` (DE:73-78).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AllDatabaseExportPlanItem {
    pub database: String,
    pub schema: String,
    pub file_stem: String,
    pub display_name: String,
}

impl AllDatabaseExportPlanItem {
    fn new(database: &str, schema: &str, label: String) -> Self {
        Self { database: database.into(), schema: schema.into(), file_stem: label.clone(), display_name: label }
    }
}

/// `buildAllDatabaseExportPlan` (DE:155-192).
pub fn build_all_database_export_plan(
    databases: &[String],
    schema_aware: bool,
    schemas_by_database: &HashMap<String, Vec<String>>,
    db_type: Option<&str>,
) -> Vec<AllDatabaseExportPlanItem> {
    // DE:160-168: a schema-aware single-database type exports each selection as a schema.
    if db_type.is_some_and(is_single_database) && schema_aware {
        return databases.iter().map(|schema| AllDatabaseExportPlanItem::new("", schema, schema.clone())).collect();
    }
    // DE:172-179: PostgreSQL keeps the database as the export unit.
    if db_type == Some("postgres") && schema_aware {
        return databases
            .iter()
            .map(|database| AllDatabaseExportPlanItem::new(database, "", database.clone()))
            .collect();
    }
    databases
        .iter()
        .flat_map(|database| {
            let schemas: Vec<String> = if schema_aware {
                filter_exportable_schemas(schemas_by_database.get(database).cloned().unwrap_or_default(), db_type)
                    .into_iter()
                    .filter(|schema| !js::trim(schema).is_empty())
                    .collect()
            } else {
                vec![database.clone()]
            };
            let export_schemas = if schemas.is_empty() { vec![database.clone()] } else { schemas };
            let qualified = schema_aware && export_schemas.len() > 1;
            export_schemas
                .into_iter()
                .map(|schema| {
                    let label = if qualified { format!("{database}.{schema}") } else { database.clone() };
                    AllDatabaseExportPlanItem::new(database, &schema, label)
                })
                .collect::<Vec<_>>()
        })
        .collect()
}

/// `buildSelectedTablesPayload` (DES:1-8): empty = every table (core's default), as Vue's `undefined`.
pub fn selected_tables_payload(all: &[String], selected: &[String]) -> Vec<String> {
    if !all.is_empty() && selected.len() == all.len() {
        return Vec::new();
    }
    let selected: HashSet<&str> = selected.iter().map(String::as_str).collect();
    all.iter().filter(|table| selected.contains(table.as_str())).cloned().collect()
}

/// `isDatabaseExportTableSelectionValid` (DES:10-13).
pub fn is_table_selection_valid(
    all_count: usize,
    selected_count: usize,
    include_structure: bool,
    include_data: bool,
) -> bool {
    if !include_structure && !include_data {
        return true;
    }
    all_count == 0 || selected_count > 0
}

/// `sanitizeFileName` (DED:159-161): runs of `\/:*?"<>|` become one `_`, then trim; blank is `database`.
pub fn sanitize_export_file_name(value: &str) -> String {
    let source = if value.is_empty() { "database" } else { value };
    let mut out = String::with_capacity(source.len());
    let mut in_run = false;
    for ch in source.chars() {
        if matches!(ch, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
            if !in_run {
                out.push('_');
            }
            in_run = true;
        } else {
            out.push(ch);
            in_run = false;
        }
    }
    let trimmed = js::trim(&out);
    if trimmed.is_empty() {
        "database".into()
    } else {
        trimmed.into()
    }
}

/// `joinExportPath` (DED:163-166): a directory with a backslash joins with `\`.
pub fn join_export_path(directory: &str, file_name: &str) -> String {
    let separator = if directory.contains('\\') { '\\' } else { '/' };
    format!("{}{separator}{file_name}", directory.trim_end_matches(['\\', '/']))
}

/// The output extension (DED:342, :522): `zip` when the SQL output is split.
pub fn export_extension(split: bool) -> &'static str {
    if split {
        "zip"
    } else {
        "sql"
    }
}

/// The save panel filter `(name, extension)` (DED:343).
pub fn export_file_filter(split: bool) -> (&'static str, &'static str) {
    if split {
        ("ZIP", "zip")
    } else {
        ("SQL", "sql")
    }
}

/// `${sanitizeFileName(stem)}.${split ? "zip" : "sql"}` (DED:340-342, :522).
pub fn export_file_name(stem: &str, split: bool) -> String {
    format!("{}.{}", sanitize_export_file_name(stem), export_extension(split))
}

/// The option checkboxes (DED:65-72).
#[derive(Clone, Debug, PartialEq)]
pub struct ExportOptions {
    pub include_structure: bool,
    pub include_data: bool,
    pub include_objects: bool,
    pub include_create_database: bool,
    pub drop_table_if_exists: bool,
    pub omit_auto_increment: bool,
    pub split_sql_output: bool,
    /// The split MB input text; normalized on blur and when a request is built.
    pub split_part_mb_text: String,
}

impl Default for ExportOptions {
    fn default() -> Self {
        Self {
            include_structure: true,
            include_data: true,
            include_objects: true,
            include_create_database: false,
            drop_table_if_exists: false,
            omit_auto_increment: false,
            split_sql_output: false,
            split_part_mb_text: "100".into(),
        }
    }
}

impl ExportOptions {
    /// `splitMaxMb` (DED:405, :547): `normalizedSplitSqlPartMaxMb()` when split, else none.
    pub fn split_max_mb(&self) -> Option<u32> {
        self.split_sql_output.then(|| database_split_mb(&self.split_part_mb_text))
    }

    /// `hasContent` (DED:121).
    pub fn has_content(&self) -> bool {
        self.include_structure || self.include_data || self.include_objects
    }
}

/// The load a transition asks the dialog to perform next.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Load {
    None,
    /// `loadDatabases` (DED:187-228): ensure connected, list, then `apply_databases`.
    Databases,
    /// `loadSchemas` (DED:230-243) past its sync branch: list the schemas of `form.database`.
    Schemas {
        preferred: Option<String>,
    },
    /// `loadTables` (DED:245-269): list the tables of `form.database` / `form.schema`.
    Tables {
        preferred: Option<String>,
        preferred_many: Vec<String>,
    },
}

impl Load {
    fn is_schemas(&self) -> bool {
        matches!(self, Load::Schemas { .. })
    }

    fn is_tables(&self) -> bool {
        matches!(self, Load::Tables { .. })
    }
}

/// A later load of the same kind (or a watcher run that loads nothing) makes the earlier one stale.
fn supersede(loads: &mut Vec<Load>, same_kind: fn(&Load) -> bool, next: Load) {
    loads.retain(|load| !same_kind(load));
    if next != Load::None {
        loads.push(next);
    }
}

/// The dialog props (DED:30-37).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DatabaseExportPrefill {
    pub connection_id: Option<String>,
    pub database: Option<String>,
    pub schema: Option<String>,
    pub table: Option<String>,
    pub tables: Vec<String>,
    pub all_databases: bool,
}

/// The form refs of `DatabaseExportDialog.vue` (DED:44-61, :91-93).
#[derive(Clone, Debug, Default)]
pub struct ExportForm {
    pub connection_id: String,
    /// The `db_type` of `connection_id` (`store.getConfig(connectionId)?.db_type`).
    pub db_type: Option<String>,
    pub all_databases: bool,
    pub databases: Vec<String>,
    pub selected_databases: Vec<String>,
    pub database_filter: String,
    pub database: String,
    pub schemas: Vec<String>,
    pub schema: String,
    pub tables: Vec<String>,
    pub selected_tables: Vec<String>,
    pub table_filter: String,
    pub loading_meta: bool,
    pub loading_tables: bool,
    pub table_error: Option<String>,
    pub pending_table: Option<String>,
    pub pending_tables: Vec<String>,
    pub options: ExportOptions,
    /// `props.prefillSchema`: the database watcher prefers it on every database change (DED:748).
    prefill_schema: Option<String>,
    /// `props.prefillDatabase`, applied once after the first database list (DED:780-783).
    pending_database: Option<String>,
    /// The values the `database` / `schema` watchers last saw.
    seen_database: String,
    seen_schema: String,
}

impl ExportForm {
    /// The open watcher (DED:768-788) on a fresh form (the dialog is `v-if` mounted, so
    /// `resetState` runs on default refs): the prefill, then `loadDatabases` for its connection.
    pub fn opened(prefill: &DatabaseExportPrefill, db_type: Option<String>) -> (Self, Load) {
        let mut form = Self {
            all_databases: prefill.all_databases,
            pending_table: non_empty(prefill.table.as_deref()),
            pending_tables: prefill.tables.clone(),
            prefill_schema: non_empty(prefill.schema.as_deref()),
            ..Self::default()
        };
        // `skipConnectionWatch` (DED:777): the prefilled connection skips the reset watcher.
        let Some(connection_id) = non_empty(prefill.connection_id.as_deref()) else {
            return (form, Load::None);
        };
        form.connection_id = connection_id;
        form.db_type = db_type;
        form.pending_database = non_empty(prefill.database.as_deref());
        form.loading_meta = true;
        (form, Load::Databases)
    }

    /// The connection watcher (DED:723-737). The open flow's pending database belongs to the
    /// prefilled connection, so it is dropped with it.
    pub fn set_connection(&mut self, id: String, db_type: Option<String>) -> Load {
        if id == self.connection_id {
            return Load::None;
        }
        self.connection_id = id;
        self.db_type = db_type;
        self.database.clear();
        self.databases.clear();
        self.selected_databases.clear();
        self.schemas.clear();
        self.schema.clear();
        self.tables.clear();
        self.selected_tables.clear();
        self.table_error = None;
        self.pending_database = None;
        let mut loads = Vec::new();
        self.flush(&mut loads);
        // `loadDatabases(id)`: `if (!connId) return` (DED:188).
        self.loading_meta = !self.connection_id.is_empty();
        if self.loading_meta {
            Load::Databases
        } else {
            Load::None
        }
    }

    /// The end of `loadDatabases` (DED:205-227), then the open watcher's prefilled database
    /// and its `loadSchemas(prefillSchema)` (DED:780-783). Vue's catch empties the list only.
    /// Returns every load still current, in order.
    pub fn apply_databases(&mut self, result: Result<Vec<String>, String>) -> Vec<Load> {
        let mut loads = Vec::new();
        self.loading_meta = false;
        match result {
            Ok(names) => {
                self.selected_databases = if self.all_databases { names.clone() } else { Vec::new() };
                self.tables.clear();
                self.selected_tables.clear();
                let only = if names.len() == 1 { names[0].clone() } else { String::new() };
                if self.is_single_db() {
                    self.schemas = names.clone();
                    self.schema = only;
                    self.database = self.schema.clone();
                } else {
                    self.database = only;
                    self.schemas.clear();
                    self.schema.clear();
                }
                self.databases = names;
            }
            Err(_) => self.databases.clear(),
        }
        self.flush(&mut loads);
        if let Some(database) = self.pending_database.take() {
            self.database = database;
            let explicit = self.load_schemas(self.prefill_schema.clone());
            supersede(&mut loads, Load::is_schemas, explicit);
            self.flush(&mut loads);
        }
        loads
    }

    /// The user picks a source database (DED:857); the database watcher (DED:739-749) follows.
    pub fn set_database(&mut self, database: String) -> Load {
        self.database = database;
        self.settle()
    }

    /// The end of `loadSchemas` (DED:239-242); the schema watcher follows.
    pub fn apply_schemas(&mut self, schemas: Vec<String>, preferred: Option<&str>) -> Load {
        let list = filter_exportable_schemas(schemas, self.db_type.as_deref());
        let selected = match preferred {
            Some(preferred) if !preferred.is_empty() && list.iter().any(|schema| schema == preferred) => {
                preferred.to_string()
            }
            _ if list.iter().any(|schema| schema == "public") => "public".into(),
            _ => list.first().cloned().unwrap_or_default(),
        };
        self.schemas = list;
        self.schema = selected;
        self.settle()
    }

    /// The user picks a schema (DED:869); the schema watcher (DED:751-766) follows.
    pub fn set_schema(&mut self, schema: String) -> Load {
        self.schema = schema;
        self.settle()
    }

    /// The end of `loadTables` (DED:259-267): the prefilled tables (in table order) win over
    /// the prefilled table, else every table is selected.
    pub fn apply_tables(
        &mut self,
        result: Result<Vec<String>, String>,
        preferred: Option<&str>,
        preferred_many: &[String],
    ) {
        self.loading_tables = false;
        match result {
            Ok(names) => {
                let known: HashSet<&str> = preferred_many
                    .iter()
                    .map(String::as_str)
                    .filter(|name| names.iter().any(|table| table == name))
                    .collect();
                self.selected_tables = if !known.is_empty() {
                    names.iter().filter(|name| known.contains(name.as_str())).cloned().collect()
                } else {
                    match preferred {
                        Some(table) if !table.is_empty() && names.iter().any(|name| name == table) => {
                            vec![table.to_string()]
                        }
                        _ => names.clone(),
                    }
                };
                self.tables = names;
            }
            Err(error) => self.table_error = Some(error),
        }
    }

    /// `isMysqlFamily` (DED:77).
    pub fn is_mysql_family(&self) -> bool {
        self.db_type.as_deref() == Some("mysql")
    }

    /// `isPostgresAllSchemas` (DED:78).
    pub fn is_postgres_all_schemas(&self) -> bool {
        self.db_type.as_deref() == Some("postgres") && self.schema == POSTGRES_ALL_SCHEMAS
    }

    /// `isSingleDb` (DED:153-157).
    pub fn is_single_db(&self) -> bool {
        !self.connection_id.is_empty() && self.db_type.as_deref().is_some_and(is_single_database)
    }

    /// `filteredTables` (DED:56-60).
    pub fn filtered_tables(&self) -> Vec<&String> {
        filter_names(&self.tables, &self.table_filter)
    }

    /// `filteredDatabases` (DED:141-145).
    pub fn filtered_databases(&self) -> Vec<&String> {
        filter_names(&self.databases, &self.database_filter)
    }

    /// `toggleTable` (DED:271-279).
    pub fn toggle_table(&mut self, name: &str) {
        self.selected_tables = toggled(&self.tables, &self.selected_tables, name);
    }

    /// `selectAllTables` (DED:281-285): adds the filtered tables.
    pub fn select_filtered_tables(&mut self) {
        let filtered: Vec<String> = self.filtered_tables().into_iter().cloned().collect();
        self.selected_tables = with_added(&self.tables, &self.selected_tables, &filtered);
    }

    /// `clearSelectedTables` (DED:287-290): removes the filtered tables.
    pub fn clear_filtered_tables(&mut self) {
        let removing: HashSet<String> = self.filtered_tables().into_iter().cloned().collect();
        self.selected_tables.retain(|name| !removing.contains(name));
    }

    /// `toggleDatabase` (DED:292-300).
    pub fn toggle_database(&mut self, name: &str) {
        self.selected_databases = toggled(&self.databases, &self.selected_databases, name);
    }

    /// `selectAllDatabases` (DED:302-306).
    pub fn select_filtered_databases(&mut self) {
        let filtered: Vec<String> = self.filtered_databases().into_iter().cloned().collect();
        self.selected_databases = with_added(&self.databases, &self.selected_databases, &filtered);
    }

    /// `clearSelectedDatabases` (DED:308-311).
    pub fn clear_filtered_databases(&mut self) {
        let removing: HashSet<String> = self.filtered_databases().into_iter().cloned().collect();
        self.selected_databases.retain(|name| !removing.contains(name));
    }

    /// The database checklist (DED:825).
    pub fn shows_database_checklist(&self) -> bool {
        self.all_databases && !self.databases.is_empty()
    }

    /// The source database select (DED:855).
    pub fn shows_database_select(&self) -> bool {
        !self.shows_database_checklist() && !self.databases.is_empty() && !self.is_single_db()
    }

    /// The schema select (DED:867).
    pub fn shows_schema_select(&self) -> bool {
        !self.all_databases && !self.schemas.is_empty()
    }

    /// The "All schemas" entry of the schema select (DED:874).
    pub fn shows_all_schemas_option(&self) -> bool {
        self.db_type.as_deref() == Some("postgres")
    }

    /// The table checklist (DED:880).
    pub fn shows_table_selection(&self) -> bool {
        !self.all_databases && !self.schema.is_empty() && !self.is_postgres_all_schemas()
    }

    /// "Include CREATE DATABASE" (DED:930).
    pub fn shows_create_database(&self) -> bool {
        self.is_mysql_family()
    }

    /// "Drop table if exists" is enabled only with the structure (DED:935).
    pub fn drop_table_enabled(&self) -> bool {
        self.options.include_structure
    }

    /// The drop-table check mark (DED:936).
    pub fn drop_table_checked(&self) -> bool {
        self.options.drop_table_if_exists && self.options.include_structure
    }

    /// `includeStructure && (dropTableIfExists = !dropTableIfExists)` (DED:935).
    pub fn toggle_drop_table_if_exists(&mut self) {
        if self.options.include_structure {
            self.options.drop_table_if_exists = !self.options.drop_table_if_exists;
        }
    }

    /// "Omit AUTO_INCREMENT" (DED:940).
    pub fn shows_omit_auto_increment(&self) -> bool {
        self.options.include_structure && self.is_mysql_family()
    }

    /// `canExport` (DED:120-137) without `isExporting`, which the dialog's `ExportView` holds.
    pub fn can_export(&self) -> bool {
        if self.connection_id.is_empty() || !self.options.has_content() {
            return false;
        }
        if self.all_databases {
            return !self.selected_databases.is_empty() && !self.loading_meta;
        }
        if self.is_postgres_all_schemas() {
            return !self.database.is_empty() && !self.schemas.is_empty() && !self.loading_meta;
        }
        !self.database.is_empty()
            && !self.schema.is_empty()
            && !self.loading_tables
            && self.table_error.is_none()
            && is_table_selection_valid(
                self.tables.len(),
                self.selected_tables.len(),
                self.options.include_structure,
                self.options.include_data,
            )
    }

    /// `canChangeQueryTimeout` (DED:185).
    pub fn can_change_query_timeout(&self, warning: Option<&str>) -> bool {
        !self.connection_id.is_empty()
            && warning.is_some_and(|warning| !warning.is_empty() && is_query_timeout_error_message(warning))
    }

    /// The single-run request (DED:390-406): raw option values are sent, as Vue (the hidden ones included).
    pub fn single_request(
        &self,
        export_id: &str,
        file_path: &str,
        snapshot_session_id: Option<String>,
    ) -> DatabaseExportRequest {
        let all_schemas = self.is_postgres_all_schemas();
        let selected_tables = if !all_schemas && (self.options.include_structure || self.options.include_data) {
            selected_tables_payload(&self.tables, &self.selected_tables)
        } else {
            Vec::new()
        };
        let schema = if all_schemas { String::new() } else { self.schema.clone() };
        self.request(export_id, &self.database, schema, file_path, selected_tables, snapshot_session_id)
    }

    /// One all-databases item (DED:533-548): no table selection.
    pub fn item_request(
        &self,
        item: &AllDatabaseExportPlanItem,
        export_id: &str,
        file_path: &str,
        snapshot_session_id: Option<String>,
    ) -> DatabaseExportRequest {
        self.request(export_id, &item.database, item.schema.clone(), file_path, Vec::new(), snapshot_session_id)
    }

    fn request(
        &self,
        export_id: &str,
        database: &str,
        schema: String,
        file_path: &str,
        selected_tables: Vec<String>,
        snapshot_session_id: Option<String>,
    ) -> DatabaseExportRequest {
        let options = &self.options;
        DatabaseExportRequest {
            export_id: export_id.into(),
            connection_id: self.connection_id.clone(),
            database: database.into(),
            schema,
            file_path: file_path.into(),
            selected_tables,
            excluded_tables: Vec::new(),
            include_structure: options.include_structure,
            include_data: options.include_data,
            include_objects: options.include_objects,
            include_create_database: options.include_create_database,
            drop_table_if_exists: options.drop_table_if_exists,
            omit_auto_increment: options.omit_auto_increment,
            fail_on_error: false,
            prevent_overwrite: false,
            output_compression: Default::default(),
            snapshot_session_id,
            batch_size: DATABASE_EXPORT_BATCH_SIZE,
            split_max_mb: options.split_max_mb(),
        }
    }

    /// Runs a user or load transition's watchers and returns its load.
    fn settle(&mut self) -> Load {
        let mut loads = Vec::new();
        self.flush(&mut loads);
        debug_assert!(loads.len() <= 1, "one transition, one load: {loads:?}");
        loads.pop().unwrap_or(Load::None)
    }

    /// Vue's pre-flush: the `database` and `schema` watchers run on a value that changed since
    /// they last ran, the database watcher first (it resets the schema).
    fn flush(&mut self, loads: &mut Vec<Load>) {
        loop {
            if self.database != self.seen_database {
                self.seen_database.clone_from(&self.database);
                if let Some(next) = self.on_database_changed() {
                    supersede(loads, Load::is_schemas, next);
                }
            } else if self.schema != self.seen_schema {
                self.seen_schema.clone_from(&self.schema);
                if let Some(next) = self.on_schema_changed() {
                    supersede(loads, Load::is_tables, next);
                }
            } else {
                break;
            }
        }
    }

    /// The database watcher (DED:739-749). `None` is its early return.
    fn on_database_changed(&mut self) -> Option<Load> {
        if self.all_databases || self.is_single_db() {
            return None;
        }
        self.schema.clear();
        self.schemas.clear();
        self.tables.clear();
        self.selected_tables.clear();
        self.table_error = None;
        if self.database.is_empty() {
            return Some(Load::None);
        }
        Some(self.load_schemas(self.prefill_schema.clone()))
    }

    /// The schema watcher (DED:751-766). `None` is its early return.
    fn on_schema_changed(&mut self) -> Option<Load> {
        if self.all_databases {
            return None;
        }
        if self.is_single_db() {
            self.database.clone_from(&self.schema);
        }
        self.tables.clear();
        self.selected_tables.clear();
        self.table_error = None;
        let preferred = self.pending_table.take();
        let preferred_many = std::mem::take(&mut self.pending_tables);
        // `loadTables` guards (DED:253); a superseded table load is dropped by the dialog.
        let loads = !self.schema.is_empty()
            && self.schema != POSTGRES_ALL_SCHEMAS
            && !self.connection_id.is_empty()
            && !self.database.is_empty();
        self.loading_tables = loads;
        Some(if loads { Load::Tables { preferred, preferred_many } } else { Load::None })
    }

    /// `loadSchemas` (DED:230-238) up to its await: a type without schemas uses the database.
    fn load_schemas(&mut self, preferred: Option<String>) -> Load {
        if self.connection_id.is_empty() || self.database.is_empty() {
            return Load::None;
        }
        if !self.db_type.as_deref().is_some_and(is_schema_aware) {
            self.schemas.clear();
            self.schema.clone_from(&self.database);
            return Load::None;
        }
        Load::Schemas { preferred }
    }
}

fn non_empty(value: Option<&str>) -> Option<String> {
    value.filter(|value| !value.is_empty()).map(str::to_string)
}

fn filter_names<'a>(names: &'a [String], filter: &str) -> Vec<&'a String> {
    let query = js::trim(filter).to_lowercase();
    names.iter().filter(|name| query.is_empty() || name.to_lowercase().contains(&query)).collect()
}

fn toggled(all: &[String], selected: &[String], name: &str) -> Vec<String> {
    let mut set: HashSet<&str> = selected.iter().map(String::as_str).collect();
    if !set.remove(name) {
        set.insert(name);
    }
    all.iter().filter(|entry| set.contains(entry.as_str())).cloned().collect()
}

fn with_added(all: &[String], selected: &[String], adding: &[String]) -> Vec<String> {
    let set: HashSet<&str> = selected.iter().chain(adding).map(String::as_str).collect();
    all.iter().filter(|entry| set.contains(entry.as_str())).cloned().collect()
}

/// The export state refs (DED:81-97). Times are epoch milliseconds.
#[derive(Clone, Debug, Default)]
pub struct ExportView {
    pub exporting: bool,
    pub done: bool,
    pub error: Option<String>,
    pub warning: Option<String>,
    pub cancelled: bool,
    pub progress: Option<ExportProgress>,
    pub started_at: Option<u64>,
    pub finished_at: Option<u64>,
    pub batch_index: usize,
    pub batch_total: usize,
    pub batch_rows: u64,
}

impl ExportView {
    /// The run start (DED:360-377, :471-479, :487-497): exporting, timing, the preparing seed.
    pub fn begin(&mut self, export_id: &str, now: u64) {
        self.exporting = true;
        self.started_at = Some(now);
        self.finished_at = None;
        self.done = false;
        self.error = None;
        self.warning = None;
        self.cancelled = false;
        self.batch_index = 0;
        self.batch_rows = 0;
        self.progress = Some(preparing_progress(export_id, 0));
    }

    /// `finishExportTiming` (DED:109-111).
    pub fn finish_timing(&mut self, now: u64) {
        self.finished_at.get_or_insert(now);
    }

    /// `exportElapsedText`'s duration (DED:113-116); `None` before a run.
    pub fn elapsed_ms(&self, now: u64) -> Option<u64> {
        let started = self.started_at?;
        Some(self.finished_at.unwrap_or(now).saturating_sub(started))
    }
}

/// The preparing progress seed (DED:367-377, :487-497, :504-514).
pub fn preparing_progress(export_id: &str, total_objects: usize) -> ExportProgress {
    ExportProgress {
        export_id: export_id.into(),
        current_object: String::new(),
        object_index: 0,
        total_objects,
        rows_exported: 0,
        total_rows: None,
        status: ExportStatus::Running,
        error: None,
        preparing: true,
        error_count: 0,
        error_summary: None,
    }
}

/// `progressPercent` (DED:683-693), capped at 100 (Vue's bar clips a wider width).
pub fn progress_percent(view: &ExportView, all_databases: bool) -> u8 {
    let ratio = if all_databases && view.batch_total > 0 {
        if view.done {
            return 100;
        }
        let current = view
            .progress
            .as_ref()
            .filter(|progress| !progress.preparing && progress.total_objects > 0)
            .map_or(0.0, |progress| progress.object_index as f64 / progress.total_objects as f64);
        ((view.batch_index.saturating_sub(1) as f64 + current) / view.batch_total as f64).min(1.0)
    } else {
        match view.progress.as_ref() {
            Some(progress) if !progress.preparing && progress.total_objects > 0 => {
                progress.object_index as f64 / progress.total_objects as f64
            }
            _ => return 0,
        }
    };
    js::round(ratio * 100.0).clamp(0.0, 100.0) as u8
}

/// `isPreparingExport` (DED:696-702).
pub fn is_preparing(view: &ExportView) -> bool {
    if !view.exporting || view.done || view.error.is_some() || view.cancelled {
        return false;
    }
    view.progress.as_ref().is_none_or(|progress| progress.preparing || progress.total_objects == 0)
}

/// `progressStatusText` (DED:704-719); the dialog renders it with the `databaseExport.*` key.
#[derive(Clone, Debug, PartialEq)]
pub enum StatusText {
    /// `databaseExport.preparing`
    Preparing,
    /// `databaseExport.preparingObject {object}`
    PreparingObject(String),
    /// `databaseExport.exporting`
    Exporting,
    /// `databaseExport.currentTable {table, current, total}`
    CurrentTable { table: String, current: usize, total: usize },
}

pub fn status_text(view: &ExportView) -> StatusText {
    let progress = view.progress.as_ref();
    if is_preparing(view) {
        return match progress {
            Some(progress) if !progress.current_object.is_empty() => {
                StatusText::PreparingObject(progress.current_object.clone())
            }
            _ => StatusText::Preparing,
        };
    }
    match progress {
        None => StatusText::Exporting,
        Some(progress) => StatusText::CurrentTable {
            table: progress.current_object.clone(),
            current: progress.object_index,
            total: progress.total_objects,
        },
    }
}

/// A toast as an i18n key, its named arguments and its duration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToastText {
    pub key: &'static str,
    pub args: Vec<(&'static str, String)>,
    pub duration_ms: u64,
}

/// `toastDatabaseExportCompletion` (DED:177-183).
pub fn completion_toast(error_count: u64, summary: Option<&str>) -> ToastText {
    if error_count > 0 {
        return ToastText {
            key: "databaseExport.exportSuccessWithErrors",
            args: vec![("count", error_count.to_string()), ("firstError", summary.unwrap_or_default().to_string())],
            duration_ms: 8000,
        };
    }
    ToastText { key: "databaseExport.exportSuccess", args: Vec::new(), duration_ms: 3000 }
}

/// The all-databases completion toast (DED:607-611); `count` is the selected database count.
pub fn all_completion_toast(database_count: usize, error_count: u64, first_error: Option<&str>) -> ToastText {
    if error_count > 0 {
        return ToastText {
            key: "databaseExport.exportAllSuccessWithErrors",
            args: vec![
                ("count", database_count.to_string()),
                ("errorCount", error_count.to_string()),
                ("firstError", first_error.unwrap_or_default().to_string()),
            ],
            duration_ms: 8000,
        };
    }
    ToastText {
        key: "databaseExport.exportAllSuccess",
        args: vec![("count", database_count.to_string())],
        duration_ms: 3000,
    }
}

/// The batch row total (DED:523, :550-552): each item adds `max(0, next - current)`.
#[derive(Debug, Default)]
pub struct BatchRows {
    pub total: u64,
    current: u64,
}

impl BatchRows {
    /// `let currentDatabaseRowsExported = 0` for the next plan item.
    pub fn next_item(&mut self) {
        self.current = 0;
    }

    /// One item progress event; returns the batch total.
    pub fn observe(&mut self, rows: u64) -> u64 {
        self.total += rows.saturating_sub(self.current);
        self.current = rows;
        self.total
    }
}

struct TimeoutPatterns {
    agent: Regex,
    cancelled_statement: Regex,
    infrastructure: Regex,
    query_timeout: [Regex; 3],
}

fn timeout_patterns() -> &'static TimeoutPatterns {
    static PATTERNS: OnceLock<TimeoutPatterns> = OnceLock::new();
    PATTERNS.get_or_init(|| {
        // JS `\b` is an ASCII word boundary.
        let re = |pattern: &str| Regex::new(&pattern.replace(r"\b", r"(?-u:\b)")).expect("query timeout pattern");
        TimeoutPatterns {
            agent: re(r"\bagent rpc call timed out(?: at ([a-z_]+))?\b"),
            cancelled_statement: re(r"\b(?:canceling|cancelling|canceled|cancelled)\b[\s\S]{0,80}\bstatement\b[\s\S]{0,80}\btimeout\b"),
            infrastructure: re(r"\b(?:connection|connect|pool|checkout|metadata|loading|health check|cancel request|ssh|tunnel)\b"),
            query_timeout: [
                re(r"\b(?:query|statement|sql|execution|execute|executing)\b[\s\S]{0,80}\b(?:timed out|timeout expired|timeout exceeded|time-out)\b"),
                re(r"\b(?:timed out|timeout expired|timeout exceeded|time-out)\b[\s\S]{0,80}\b(?:query|statement|sql|execution|execute|executing)\b"),
                re(r"\bquery\b[\s\S]{0,80}\bexceeded\b[\s\S]{0,80}\b(?:execution\s+)?time\b"),
            ],
        }
    })
}

/// `isQueryTimeoutErrorMessage` (lib/sql/queryError.ts:19-43) on a plain message. The
/// structured `backendErrors.jdbc.operationTimedOut` branch has no GPUI source: export
/// warnings arrive as strings.
pub fn is_query_timeout_error_message(message: &str) -> bool {
    let lower = message.to_lowercase();
    if ["query timed out", "查询超时", "查詢逾時", "请求执行超时", "請求執行逾時"]
        .iter()
        .any(|needle| lower.contains(needle))
    {
        return true;
    }
    let patterns = timeout_patterns();
    if let Some(captures) = patterns.agent.captures(&lower) {
        return captures.get(1).is_none_or(|stage| matches!(stage.as_str(), "execute" | "fetch"));
    }
    if patterns.cancelled_statement.is_match(&lower) {
        return true;
    }
    if patterns.infrastructure.is_match(&lower) {
        return false;
    }
    patterns.query_timeout.iter().any(|pattern| pattern.is_match(&lower))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sidebar::tables::{XUGU_PUBLIC_SYNONYM_SCOPE, XUGU_SCHEDULER_JOB_SCOPE};

    fn names(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    fn prefill(connection: &str) -> DatabaseExportPrefill {
        DatabaseExportPrefill { connection_id: Some(connection.into()), ..DatabaseExportPrefill::default() }
    }

    /// A form opened on `c1` whose database list has been applied.
    fn loaded(db_type: &str, prefill: DatabaseExportPrefill, databases: &[&str]) -> (ExportForm, Vec<Load>) {
        let (mut form, load) = ExportForm::opened(&prefill, Some(db_type.into()));
        assert_eq!(load, Load::Databases);
        let loads = form.apply_databases(Ok(names(databases)));
        (form, loads)
    }

    /// A MySQL form on `shop` with the tables listed and all selected.
    fn mysql_with_tables(tables: &[&str]) -> ExportForm {
        let (mut form, loads) = loaded("mysql", prefill("c1"), &["shop"]);
        assert_eq!(loads, vec![Load::Tables { preferred: None, preferred_many: vec![] }]);
        form.apply_tables(Ok(names(tables)), None, &[]);
        form
    }

    fn progress(index: usize, total: usize, preparing: bool) -> ExportProgress {
        ExportProgress {
            object_index: index,
            total_objects: total,
            preparing,
            current_object: "orders".into(),
            ..preparing_progress("e1", total)
        }
    }

    fn plan_map(entries: &[(&str, &[&str])]) -> HashMap<String, Vec<String>> {
        entries.iter().map(|(database, schemas)| (database.to_string(), names(schemas))).collect()
    }

    // --- databaseExport.spec.ts ---

    #[test]
    fn hides_xugu_synthetic_scopes() {
        let schemas = names(&["APP_TEST", "GUEST", XUGU_PUBLIC_SYNONYM_SCOPE, XUGU_SCHEDULER_JOB_SCOPE]);
        assert_eq!(filter_exportable_schemas(schemas, Some("xugu")), names(&["APP_TEST", "GUEST"]));
    }

    #[test]
    fn keeps_scopes_for_other_types() {
        let schemas = names(&["APP_TEST", XUGU_PUBLIC_SYNONYM_SCOPE, XUGU_SCHEDULER_JOB_SCOPE]);
        assert_eq!(filter_exportable_schemas(schemas.clone(), Some("postgres")), schemas);
    }

    #[test]
    fn xugu_plan_excludes_synthetic_scopes() {
        let map = plan_map(&[("SHOP_DEMO", &["APP_TEST", XUGU_PUBLIC_SYNONYM_SCOPE, XUGU_SCHEDULER_JOB_SCOPE])]);
        let plan = build_all_database_export_plan(&names(&["SHOP_DEMO"]), true, &map, Some("xugu"));
        assert_eq!(
            plan,
            vec![AllDatabaseExportPlanItem {
                database: "SHOP_DEMO".into(),
                schema: "APP_TEST".into(),
                file_stem: "SHOP_DEMO".into(),
                display_name: "SHOP_DEMO".into(),
            }]
        );
    }

    // --- plan ---

    #[test]
    fn single_database_schema_aware_types_export_each_selection_as_schema() {
        let map = plan_map(&[("HR", &["X", "Y"])]);
        let plan = build_all_database_export_plan(&names(&["HR", "SALES"]), true, &map, Some("oracle"));
        assert_eq!(plan.len(), 2);
        assert_eq!(plan[0], AllDatabaseExportPlanItem::new("", "HR", "HR".into()));
        assert_eq!(plan[1].database, "");
        assert_eq!((plan[1].schema.as_str(), plan[1].file_stem.as_str()), ("SALES", "SALES"));
    }

    #[test]
    fn postgres_plans_one_item_per_database() {
        let map = plan_map(&[("shop", &["public", "sales"])]);
        let plan = build_all_database_export_plan(&names(&["shop", "crm"]), true, &map, Some("postgres"));
        assert_eq!(
            plan,
            vec![
                AllDatabaseExportPlanItem::new("shop", "", "shop".into()),
                AllDatabaseExportPlanItem::new("crm", "", "crm".into())
            ]
        );
    }

    #[test]
    fn schema_aware_multi_schema_items_use_db_dot_schema_stems() {
        let map = plan_map(&[("app", &["dbo", "sales"]), ("one", &["dbo"])]);
        let plan = build_all_database_export_plan(&names(&["app", "one"]), true, &map, Some("sqlserver"));
        assert_eq!(
            plan,
            vec![
                AllDatabaseExportPlanItem::new("app", "dbo", "app.dbo".into()),
                AllDatabaseExportPlanItem::new("app", "sales", "app.sales".into()),
                AllDatabaseExportPlanItem::new("one", "dbo", "one".into()),
            ]
        );
    }

    #[test]
    fn blank_schemas_fall_back_to_database() {
        let map = plan_map(&[("app", &["", "  "])]);
        let plan = build_all_database_export_plan(&names(&["app", "missing"]), true, &map, Some("sqlserver"));
        assert_eq!(
            plan,
            vec![
                AllDatabaseExportPlanItem::new("app", "app", "app".into()),
                AllDatabaseExportPlanItem::new("missing", "missing", "missing".into())
            ]
        );
    }

    #[test]
    fn firebird_single_database_keeps_real_database() {
        assert!(is_single_database("firebird") && !is_schema_aware("firebird"));
        let plan =
            build_all_database_export_plan(&names(&["/data/main.fdb"]), false, &HashMap::new(), Some("firebird"));
        assert_eq!(
            plan,
            vec![AllDatabaseExportPlanItem::new("/data/main.fdb", "/data/main.fdb", "/data/main.fdb".into())]
        );
    }

    // --- selection ---

    #[test]
    fn selection_valid_rules() {
        assert!(is_table_selection_valid(3, 0, false, false), "no structure and no data");
        assert!(is_table_selection_valid(0, 0, true, true), "no tables");
        assert!(!is_table_selection_valid(3, 0, true, false), "0 of 3");
        assert!(!is_table_selection_valid(3, 0, false, true), "0 of 3, data only");
        assert!(is_table_selection_valid(3, 1, true, true));
    }

    #[test]
    fn selected_payload_empty_when_all_selected() {
        let all = names(&["a", "b", "c"]);
        assert!(selected_tables_payload(&all, &names(&["c", "a", "b"])).is_empty());
        assert_eq!(selected_tables_payload(&all, &names(&["c", "a"])), names(&["a", "c"]));
        assert!(selected_tables_payload(&[], &[]).is_empty());
    }

    #[test]
    fn toggle_keeps_table_order() {
        let mut form = mysql_with_tables(&["a", "b", "c"]);
        form.selected_tables.clear();
        form.toggle_table("c");
        form.toggle_table("a");
        assert_eq!(form.selected_tables, names(&["a", "c"]));
        form.toggle_table("c");
        assert_eq!(form.selected_tables, names(&["a"]));

        form.databases = names(&["x", "y", "z"]);
        form.toggle_database("z");
        form.toggle_database("x");
        assert_eq!(form.selected_databases, names(&["x", "z"]));
    }

    #[test]
    fn select_and_clear_act_on_filtered_only() {
        let mut form = mysql_with_tables(&["orders", "order_items", "users"]);
        form.selected_tables = names(&["users"]);
        form.table_filter = "  ORDER ".into();
        assert_eq!(form.filtered_tables(), vec!["orders", "order_items"]);
        form.select_filtered_tables();
        assert_eq!(form.selected_tables, names(&["orders", "order_items", "users"]));
        form.clear_filtered_tables();
        assert_eq!(form.selected_tables, names(&["users"]));

        form.databases = names(&["shop", "shop_test", "crm"]);
        form.selected_databases = names(&["crm"]);
        form.database_filter = "Shop".into();
        form.select_filtered_databases();
        assert_eq!(form.selected_databases, names(&["shop", "shop_test", "crm"]));
        form.clear_filtered_databases();
        assert_eq!(form.selected_databases, names(&["crm"]));
    }

    // --- gates ---

    #[test]
    fn mysql_family_gates_create_database_and_auto_increment() {
        let mut form = mysql_with_tables(&["a"]);
        assert!(form.is_mysql_family() && form.shows_create_database() && form.shows_omit_auto_increment());
        form.options.include_structure = false;
        assert!(form.shows_create_database());
        assert!(!form.shows_omit_auto_increment());
        form.options.drop_table_if_exists = true;
        assert!(!form.drop_table_enabled() && !form.drop_table_checked());
        form.toggle_drop_table_if_exists();
        assert!(form.options.drop_table_if_exists, "the toggle is disabled without the structure");
        form.options.include_structure = true;
        form.toggle_drop_table_if_exists();
        assert!(!form.options.drop_table_if_exists);

        let (postgres, _) = loaded("postgres", prefill("c1"), &["shop", "crm"]);
        assert!(
            !postgres.is_mysql_family() && !postgres.shows_create_database() && !postgres.shows_omit_auto_increment()
        );
    }

    #[test]
    fn postgres_all_schemas_needs_schemas_not_tables() {
        let (mut form, _) = loaded("postgres", prefill("c1"), &["shop", "crm"]);
        assert_eq!(form.set_database("shop".into()), Load::Schemas { preferred: None });
        assert_eq!(
            form.apply_schemas(names(&["public", "sales"]), None),
            Load::Tables { preferred: None, preferred_many: vec![] }
        );
        assert!(form.shows_all_schemas_option());
        assert_eq!(form.set_schema(POSTGRES_ALL_SCHEMAS.into()), Load::None);
        assert!(form.is_postgres_all_schemas() && !form.loading_tables && !form.shows_table_selection());
        assert!(form.tables.is_empty());
        assert!(form.can_export(), "no table list is needed");
        form.loading_meta = true;
        assert!(!form.can_export());
        form.loading_meta = false;
        form.schemas.clear();
        assert!(!form.can_export());

        let (mut mysql, _) = loaded("mysql", prefill("c1"), &["a", "b"]);
        mysql.schema = POSTGRES_ALL_SCHEMAS.into();
        assert!(!mysql.is_postgres_all_schemas() && !mysql.shows_all_schemas_option());
    }

    #[test]
    fn can_export_requires_content_and_valid_selection() {
        let mut form = mysql_with_tables(&["a", "b", "c"]);
        assert!(form.can_export());
        form.selected_tables.clear();
        assert!(!form.can_export(), "0 of 3");
        form.toggle_table("b");
        assert!(form.can_export());

        form.options.include_structure = false;
        form.options.include_data = false;
        form.selected_tables.clear();
        assert!(form.can_export(), "objects only needs no tables");
        form.options.include_objects = false;
        assert!(!form.can_export(), "no content");

        let mut form = mysql_with_tables(&["a"]);
        form.loading_tables = true;
        assert!(!form.can_export());
        form.loading_tables = false;
        form.schema.clear();
        assert!(!form.can_export());

        let (blank, load) = ExportForm::opened(&DatabaseExportPrefill::default(), None);
        assert_eq!(load, Load::None);
        assert!(!blank.can_export());
    }

    #[test]
    fn all_databases_requires_selected_databases() {
        let all = DatabaseExportPrefill { all_databases: true, ..prefill("c1") };
        let (mut form, loads) = loaded("mysql", all, &["a", "b"]);
        assert!(loads.is_empty());
        assert_eq!(form.selected_databases, names(&["a", "b"]), "every database starts selected");
        assert!(form.shows_database_checklist() && !form.shows_database_select() && !form.shows_table_selection());
        assert!(form.can_export());
        form.clear_filtered_databases();
        assert!(!form.can_export());
        form.toggle_database("b");
        assert!(form.can_export());
        form.loading_meta = true;
        assert!(!form.can_export());
    }

    // --- transitions ---

    #[test]
    fn opened_with_prefill_loads_databases_then_schemas_then_tables() {
        let prefill = DatabaseExportPrefill {
            database: Some("shop".into()),
            schema: Some("sales".into()),
            table: Some("orders".into()),
            ..prefill("c1")
        };
        let (mut form, load) = ExportForm::opened(&prefill, Some("postgres".into()));
        assert_eq!(load, Load::Databases);
        assert!(form.loading_meta);
        assert_eq!(form.connection_id, "c1");

        let loads = form.apply_databases(Ok(names(&["crm", "shop"])));
        assert_eq!(loads, vec![Load::Schemas { preferred: Some("sales".into()) }]);
        assert!(!form.loading_meta);
        assert_eq!(form.database, "shop");

        let load = form.apply_schemas(names(&["public", "sales"]), Some("sales"));
        assert_eq!(load, Load::Tables { preferred: Some("orders".into()), preferred_many: vec![] });
        assert_eq!(form.schema, "sales");
        assert!(form.loading_tables);
        assert_eq!(form.pending_table, None, "the pending table is taken once");

        form.apply_tables(Ok(names(&["customers", "orders"])), Some("orders"), &[]);
        assert_eq!(form.selected_tables, names(&["orders"]));
        assert!(!form.loading_tables);

        assert_eq!(form.set_schema("public".into()), Load::Tables { preferred: None, preferred_many: vec![] });
        form.apply_tables(Ok(names(&["orders", "users"])), None, &[]);
        assert_eq!(form.selected_tables, names(&["orders", "users"]));

        // A later database change prefers the prefilled schema again (DED:748).
        assert_eq!(form.set_database("crm".into()), Load::Schemas { preferred: Some("sales".into()) });
        assert!(form.schema.is_empty() && form.tables.is_empty() && !form.loading_tables);
    }

    #[test]
    fn prefilled_tables_select_only_known_names() {
        let prefill = DatabaseExportPrefill {
            database: Some("shop".into()),
            table: Some("b".into()),
            tables: names(&["c", "zzz", "a"]),
            ..prefill("c1")
        };
        let (mut form, loads) = loaded("mysql", prefill, &["shop"]);
        let expected = Load::Tables { preferred: Some("b".into()), preferred_many: names(&["c", "zzz", "a"]) };
        assert_eq!(loads, vec![expected.clone()]);
        assert_eq!((form.database.as_str(), form.schema.as_str()), ("shop", "shop"));
        let Load::Tables { preferred, preferred_many } = expected else { unreachable!() };
        form.apply_tables(Ok(names(&["a", "b", "c"])), preferred.as_deref(), &preferred_many);
        assert_eq!(form.selected_tables, names(&["a", "c"]), "table order, unknown names dropped");

        form.apply_tables(Ok(names(&["a", "b"])), Some("b"), &names(&["zzz"]));
        assert_eq!(form.selected_tables, names(&["b"]), "no known name falls back to the table");
        form.apply_tables(Ok(names(&["a", "b"])), Some("zzz"), &[]);
        assert_eq!(form.selected_tables, names(&["a", "b"]), "an unknown table selects all");
    }

    #[test]
    fn connection_change_resets_lists_not_options() {
        let mut form = mysql_with_tables(&["a", "b"]);
        form.options.include_data = false;
        form.options.split_sql_output = true;
        form.table_error = Some("old".into());
        assert_eq!(form.set_connection("c1".into(), Some("mysql".into())), Load::None, "same connection");

        assert_eq!(form.set_connection("c2".into(), Some("postgres".into())), Load::Databases);
        assert_eq!(form.connection_id, "c2");
        assert_eq!(form.db_type.as_deref(), Some("postgres"));
        assert!(form.loading_meta);
        assert!(form.databases.is_empty() && form.selected_databases.is_empty() && form.database.is_empty());
        assert!(
            form.schemas.is_empty()
                && form.schema.is_empty()
                && form.tables.is_empty()
                && form.selected_tables.is_empty()
        );
        assert_eq!(form.table_error, None);
        assert!(!form.options.include_data && form.options.split_sql_output);

        assert_eq!(form.set_connection(String::new(), None), Load::None);
        assert!(!form.loading_meta);
    }

    #[test]
    fn single_db_schema_drives_database() {
        let (mut form, loads) = loaded("oracle", prefill("c1"), &["HR", "SALES"]);
        assert!(form.is_single_db());
        assert!(loads.is_empty());
        assert_eq!(form.schemas, names(&["HR", "SALES"]));
        assert!(form.schema.is_empty() && form.database.is_empty());
        assert!(!form.shows_database_select() && form.shows_schema_select());

        assert_eq!(form.set_schema("SALES".into()), Load::Tables { preferred: None, preferred_many: vec![] });
        assert_eq!(form.database, "SALES");
        assert_eq!(form.set_database("HR".into()), Load::None, "the database watcher returns for single-db");

        let table = DatabaseExportPrefill { table: Some("EMP".into()), ..prefill("c1") };
        let (form, loads) = loaded("dameng", table, &["HR"]);
        assert_eq!((form.schema.as_str(), form.database.as_str()), ("HR", "HR"));
        assert_eq!(loads, vec![Load::Tables { preferred: Some("EMP".into()), preferred_many: vec![] }]);

        // A prefilled database on a schema-aware single-db type also lists its schemas (DED:782).
        let hr = DatabaseExportPrefill { database: Some("HR".into()), schema: Some("HR".into()), ..prefill("c1") };
        let (mut form, loads) = loaded("oracle", hr, &["HR"]);
        assert_eq!(
            loads,
            vec![
                Load::Tables { preferred: None, preferred_many: vec![] },
                Load::Schemas { preferred: Some("HR".into()) }
            ]
        );
        assert_eq!(
            form.apply_schemas(names(&["HR", "SYS"]), Some("HR")),
            Load::None,
            "same schema, the table load stands"
        );
    }

    #[test]
    fn table_load_error_blocks_export() {
        let (mut form, _) = loaded("mysql", prefill("c1"), &["shop"]);
        assert!(form.loading_tables);
        form.apply_tables(Err("permission denied".into()), None, &[]);
        assert!(!form.loading_tables);
        assert_eq!(form.table_error.as_deref(), Some("permission denied"));
        assert!(form.tables.is_empty());
        assert!(!form.can_export());
        assert_eq!(form.set_database("shop".into()), Load::None, "unchanged database");
    }

    #[test]
    fn database_list_failure_keeps_the_open_flow() {
        let prefill = DatabaseExportPrefill { database: Some("shop".into()), ..prefill("c1") };
        let (mut form, _) = ExportForm::opened(&prefill, Some("mysql".into()));
        let loads = form.apply_databases(Err("offline".into()));
        assert!(form.databases.is_empty() && !form.loading_meta);
        assert_eq!(loads, vec![Load::Tables { preferred: None, preferred_many: vec![] }]);
        assert_eq!((form.database.as_str(), form.schema.as_str()), ("shop", "shop"));
    }

    // --- requests ---

    #[test]
    fn request_sends_raw_option_values() {
        let (mut form, _) = loaded("postgres", prefill("c1"), &["shop"]);
        assert_eq!(form.database, "shop");
        form.apply_schemas(names(&["public"]), None);
        form.apply_tables(Ok(names(&["a", "b"])), None, &[]);
        form.selected_tables = names(&["b"]);
        form.options.include_structure = false;
        form.options.drop_table_if_exists = true;
        form.options.omit_auto_increment = true;
        form.options.include_create_database = true;

        let request = form.single_request("e1", "/tmp/shop.sql", Some("snap".into()));
        assert!(request.drop_table_if_exists, "hidden without the structure, still sent");
        assert!(request.omit_auto_increment && request.include_create_database, "mysql-only, still sent");
        assert!(!request.include_structure && request.include_data && request.include_objects);
        assert_eq!(request.selected_tables, names(&["b"]));
        assert_eq!((request.export_id.as_str(), request.connection_id.as_str()), ("e1", "c1"));
        assert_eq!(
            (request.database.as_str(), request.schema.as_str(), request.file_path.as_str()),
            ("shop", "public", "/tmp/shop.sql")
        );
        assert_eq!(request.snapshot_session_id.as_deref(), Some("snap"));
        assert_eq!(request.batch_size, 1000);
        assert_eq!(request.split_max_mb, None);
        assert!(request.excluded_tables.is_empty() && !request.fail_on_error && !request.prevent_overwrite);

        form.options.include_data = false;
        assert!(
            form.single_request("e1", "p", None).selected_tables.is_empty(),
            "no structure and no data sends no tables"
        );

        let item = AllDatabaseExportPlanItem::new("crm", "", "crm".into());
        let request = form.item_request(&item, "b-1", "/out/crm.sql", None);
        assert_eq!((request.database.as_str(), request.schema.as_str()), ("crm", ""));
        assert!(request.selected_tables.is_empty());
        assert!(request.drop_table_if_exists);
    }

    #[test]
    fn postgres_all_schemas_request_has_empty_schema_and_no_tables() {
        let (mut form, _) = loaded("postgres", prefill("c1"), &["shop"]);
        form.apply_schemas(names(&["public"]), None);
        form.apply_tables(Ok(names(&["a", "b"])), None, &[]);
        form.selected_tables = names(&["a"]);
        form.set_schema(POSTGRES_ALL_SCHEMAS.into());
        form.selected_tables = names(&["a"]);
        let request = form.single_request("e1", "/tmp/shop.sql", None);
        assert_eq!(request.schema, "");
        assert!(request.selected_tables.is_empty());
        assert_eq!(request.database, "shop");
    }

    #[test]
    fn split_mb_is_normalized() {
        let mut options = ExportOptions { split_sql_output: true, ..ExportOptions::default() };
        assert_eq!(options.split_max_mb(), Some(100));
        // An emptied or invalid number input is `Number("") = 0`, clamped to 1 (not the grid's 100).
        for (text, expected) in [("0", 1), ("5000", 4096), ("x", 1), ("", 1), ("  ", 1), ("12.6", 13)] {
            options.split_part_mb_text = text.into();
            assert_eq!(options.split_max_mb(), Some(expected), "{text}");
        }
        options.split_sql_output = false;
        assert_eq!(options.split_max_mb(), None);
    }

    // --- files and progress ---

    #[test]
    fn file_name_sanitizer_collapses_runs() {
        assert_eq!(sanitize_export_file_name("a//b"), "a_b");
        assert_eq!(sanitize_export_file_name(r#"a\/:*?"<>|b"#), "a_b");
        assert_eq!(sanitize_export_file_name("x:y/z"), "x_y_z");
        assert_eq!(sanitize_export_file_name(""), "database");
        assert_eq!(sanitize_export_file_name("   "), "database");
        assert_eq!(sanitize_export_file_name(" shop "), "shop");
        assert_eq!(export_file_name("app.dbo", false), "app.dbo.sql");
        assert_eq!(export_file_name("", true), "database.zip");
        assert_eq!(export_file_filter(true), ("ZIP", "zip"));
        assert_eq!(export_file_filter(false), ("SQL", "sql"));
    }

    #[test]
    fn join_path_keeps_backslash_dirs() {
        assert_eq!(join_export_path(r"C:\exports\", "shop.sql"), r"C:\exports\shop.sql");
        assert_eq!(join_export_path(r"C:\exports", "shop.sql"), r"C:\exports\shop.sql");
        assert_eq!(join_export_path("/tmp/out//", "shop.sql"), "/tmp/out/shop.sql");
        assert_eq!(join_export_path("/tmp/out", "shop.sql"), "/tmp/out/shop.sql");
    }

    #[test]
    fn progress_percent_single_and_batch() {
        let mut view = ExportView::default();
        view.begin("e1", 10);
        assert_eq!(progress_percent(&view, false), 0, "preparing");
        view.progress = Some(progress(3, 4, false));
        assert_eq!(progress_percent(&view, false), 75);
        view.progress = Some(progress(0, 0, false));
        assert_eq!(progress_percent(&view, false), 0, "no objects");

        view.batch_total = 4;
        view.batch_index = 2;
        view.progress = Some(progress(1, 2, false));
        assert_eq!(progress_percent(&view, true), 38, "(1 + 0.5) / 4 rounds half up");
        view.progress = Some(progress(1, 2, true));
        assert_eq!(progress_percent(&view, true), 25, "a preparing item counts 0");
        view.done = true;
        assert_eq!(progress_percent(&view, true), 100);
        view.batch_total = 0;
        view.progress = Some(progress(1, 2, false));
        assert_eq!(progress_percent(&view, true), 50, "no plan yet uses the item progress");
    }

    #[test]
    fn status_text_while_preparing_and_exporting() {
        let mut view = ExportView::default();
        assert_eq!(status_text(&view), StatusText::Exporting);
        view.begin("e1", 0);
        assert!(is_preparing(&view));
        assert_eq!(status_text(&view), StatusText::Preparing);
        view.progress = Some(progress(0, 0, true));
        assert_eq!(status_text(&view), StatusText::PreparingObject("orders".into()));
        view.progress = Some(progress(2, 5, false));
        assert!(!is_preparing(&view));
        assert_eq!(status_text(&view), StatusText::CurrentTable { table: "orders".into(), current: 2, total: 5 });

        view.progress = None;
        assert!(is_preparing(&view), "exporting without progress");
        view.error = Some("boom".into());
        assert!(!is_preparing(&view));
        assert_eq!(status_text(&view), StatusText::Exporting);
    }

    #[test]
    fn view_begin_and_timing() {
        let mut view = ExportView {
            done: true,
            cancelled: true,
            error: Some("e".into()),
            warning: Some("w".into()),
            batch_total: 3,
            ..ExportView::default()
        };
        assert_eq!(view.elapsed_ms(50), None);
        view.begin("b1", 100);
        assert!(view.exporting && !view.done && !view.cancelled && view.error.is_none() && view.warning.is_none());
        assert_eq!(view.batch_total, 3, "the total is set when the plan is built");
        let seed = view.progress.as_ref().unwrap();
        assert!(seed.preparing && matches!(seed.status, ExportStatus::Running) && seed.export_id == "b1");
        assert_eq!(view.elapsed_ms(1_600), Some(1_500));
        view.finish_timing(2_000);
        view.finish_timing(9_000);
        assert_eq!(view.finished_at, Some(2_000), "`??=` keeps the first finish");
        assert_eq!(view.elapsed_ms(9_999), Some(1_900));
    }

    #[test]
    fn batch_rows_accumulate_deltas_per_item() {
        let mut rows = BatchRows::default();
        assert_eq!(rows.observe(100), 100);
        assert_eq!(rows.observe(250), 250);
        assert_eq!(rows.observe(250), 250);
        rows.next_item();
        assert_eq!(rows.observe(40), 290);
        assert_eq!(rows.observe(0), 290, "a drop adds nothing");
        assert_eq!(rows.observe(10), 300);
        assert_eq!(rows.total, 300);
    }

    #[test]
    fn completion_toast_keys() {
        assert_eq!(
            completion_toast(0, None),
            ToastText { key: "databaseExport.exportSuccess", args: vec![], duration_ms: 3000 }
        );
        assert_eq!(
            completion_toast(2, Some("bad view")),
            ToastText {
                key: "databaseExport.exportSuccessWithErrors",
                args: vec![("count", "2".into()), ("firstError", "bad view".into())],
                duration_ms: 8000,
            }
        );
        assert_eq!(completion_toast(1, None).args[1], ("firstError", String::new()));
        assert_eq!(
            all_completion_toast(3, 0, None),
            ToastText { key: "databaseExport.exportAllSuccess", args: vec![("count", "3".into())], duration_ms: 3000 }
        );
        let toast = all_completion_toast(3, 4, Some("x"));
        assert_eq!((toast.key, toast.duration_ms), ("databaseExport.exportAllSuccessWithErrors", 8000));
        assert_eq!(toast.args, vec![("count", "3".into()), ("errorCount", "4".into()), ("firstError", "x".into())]);
    }

    #[test]
    fn query_timeout_hint_matches_vue_rules() {
        for message in [
            "Query timed out after 30s",
            "查询超时",
            "agent rpc call timed out",
            "agent rpc call timed out at execute",
            "ERROR: canceling statement due to statement timeout",
            "statement execution timed out",
            "Timeout expired while executing the query",
            "query has exceeded the maximum execution time",
        ] {
            assert!(is_query_timeout_error_message(message), "{message}");
        }
        for message in [
            "agent rpc call timed out at connect",
            "connection timed out",
            "ssh tunnel timed out during query",
            "syntax error",
            "",
        ] {
            assert!(!is_query_timeout_error_message(message), "{message}");
        }
        let form = mysql_with_tables(&["a"]);
        assert!(form.can_change_query_timeout(Some("Query timed out")));
        assert!(!form.can_change_query_timeout(Some("")) && !form.can_change_query_timeout(None));
        assert!(!ExportForm::default().can_change_query_timeout(Some("Query timed out")));
    }
}
