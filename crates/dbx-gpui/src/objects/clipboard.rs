//! The table clipboard and Paste Table (P3.2 Task 5): what Copy Table puts in the tree's one clipboard
//! slot (ruling R9), whether a paste on a row can run here or is a cross-context transfer (R7, P3.9),
//! and the paste loop itself. No GPUI types: the sidebar, the workspace and the Object Browser (P3.6)
//! share it.
//!
//! | piece | Vue |
//! |---|---|
//! | contexts, menu state, default mode, writable columns | `lib/table/tableClipboard.ts` (`TC:1-113`) |
//! | [`run_table_paste`] | `confirmPasteTable` `SidebarTreeRuntimeHost.vue:4328-4412` |

use std::sync::LazyLock;

use dbx_core::db;
use dbx_core::db_admin_sql::{build_copy_table_data_sql, CopyTableDataSqlOptions};
use futures::future::LocalBoxFuture;
use regex::Regex;

use super::duplicate::DuplicatePlan;
use crate::query::guarded::Guarded;
use crate::sql::completion::parse_database_type;

/// `confirmPasteTable` throws this when no column of the source can be written (`RH:4387`).
pub const NO_WRITABLE_COLUMNS: &str = "No writable columns available for table data copy.";

/// `PasteTableMode` (`TC:3`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PasteTableMode {
    StructureAndData,
    StructureOnly,
    DataOnly,
}

/// `TableClipboardContext` (`TC:5-9`): where a copied table lives, or where a paste lands.
#[derive(Clone, Debug, PartialEq)]
pub struct ClipboardContext {
    pub connection_id: String,
    pub database: String,
    pub schema: Option<String>,
}

/// One copied table (`connectionStore.treeClipboard.tables[n]`, `RH:2353-2359`).
#[derive(Clone, Debug, PartialEq)]
pub struct TableClipboardEntry {
    pub context: ClipboardContext,
    pub table_name: String,
    pub table_comment: Option<String>,
}

/// `TableClipboardMenuState` (`TC:15`): which of Copy Table / Paste Table a table row offers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TableClipboardMenuState {
    Copy,
    Paste,
    CopyAndPaste,
}

/// `normalizeSchema` (`TC:38-40`): `schema?.trim() ?? ""`.
fn normalize_schema(schema: Option<&str>) -> &str {
    schema.map_or("", str::trim)
}

/// `tableClipboardEntryMatchesTarget` (`TC:42-44`).
fn entry_matches_target(entry: &ClipboardContext, target: &ClipboardContext) -> bool {
    entry.connection_id == target.connection_id
        && entry.database == target.database
        && normalize_schema(entry.schema.as_deref()) == normalize_schema(target.schema.as_deref())
}

/// `tableClipboardMatchesTarget` (`TC:46-48`): every copied table comes from `target`.
pub fn table_clipboard_matches_target(entries: &[TableClipboardEntry], target: Option<&ClipboardContext>) -> bool {
    let Some(target) = target else { return false };
    !entries.is_empty() && entries.iter().all(|entry| entry_matches_target(&entry.context, target))
}

/// `tableClipboardSourceContext` (`TC:54-62`): the one context every copied table shares (a transfer
/// takes one source per request), else `None`.
pub fn table_clipboard_source_context(entries: &[TableClipboardEntry]) -> Option<ClipboardContext> {
    let source = &entries.first()?.context;
    entries.iter().all(|entry| entry_matches_target(&entry.context, source)).then(|| source.clone())
}

/// `tableClipboardMatchesSingleSource` (`TC:64-66`): the clipboard is exactly this one table.
fn matches_single_source(entries: &[TableClipboardEntry], source: &TableClipboardEntry) -> bool {
    entries.len() == 1
        && entry_matches_target(&entries[0].context, &source.context)
        && entries[0].table_name == source.table_name
}

/// `tableClipboardMenuState` (`TC:68-71`) for the table row `target`. `can_paste_across` is
/// `canTransferTreeClipboardToCurrentNode()`.
pub fn table_clipboard_menu_state(
    entries: &[TableClipboardEntry],
    target: &TableClipboardEntry,
    can_paste_across: bool,
) -> TableClipboardMenuState {
    if !table_clipboard_matches_target(entries, Some(&target.context)) {
        return if can_paste_across && !entries.is_empty() {
            TableClipboardMenuState::CopyAndPaste
        } else {
            TableClipboardMenuState::Copy
        };
    }
    if matches_single_source(entries, target) {
        TableClipboardMenuState::Paste
    } else {
        TableClipboardMenuState::CopyAndPaste
    }
}

/// `supportsWholeRowTableDataCopy` (`TC:73-75`) of the effective type.
pub fn supports_whole_row_table_data_copy(db_type: Option<&str>) -> bool {
    db_type.is_some_and(|db_type| !db_type.is_empty() && db_type != "victoriametrics")
}

/// `defaultPasteTableMode` (`TC:77-79`).
pub fn default_paste_table_mode(db_type: Option<&str>) -> PasteTableMode {
    if supports_whole_row_table_data_copy(db_type) {
        PasteTableMode::StructureAndData
    } else {
        PasteTableMode::StructureOnly
    }
}

/// `pasteTableModeCopiesData` (`TC:81-83`).
pub fn paste_mode_copies_data(mode: PasteTableMode) -> bool {
    matches!(mode, PasteTableMode::StructureAndData | PasteTableMode::DataOnly)
}

/// `TableDataCopyColumnOptions` (`TC:17-21`).
#[derive(Clone, Debug, PartialEq)]
pub struct TableDataCopyColumnOptions {
    pub columns: Vec<String>,
    pub postgres_overriding_system_value: bool,
    pub sqlserver_identity_insert: bool,
}

/// `tableDataCopyColumnOptions` (`TC:85-92`): the columns a whole-row copy can write, and the identity
/// switches the INSERT needs.
pub fn table_data_copy_column_options(db_type: Option<&str>, columns: &[db::ColumnInfo]) -> TableDataCopyColumnOptions {
    let writable: Vec<&db::ColumnInfo> =
        columns.iter().filter(|column| is_writable_table_data_copy_column(db_type, column)).collect();
    let has_identity = writable.iter().any(|column| is_identity_column(column));
    TableDataCopyColumnOptions {
        columns: writable.iter().map(|column| column.name.clone()).collect(),
        postgres_overriding_system_value: db_type == Some("postgres") && has_identity,
        sqlserver_identity_insert: db_type == Some("sqlserver") && has_identity,
    }
}

/// `/\b(?:virtual|stored|persistent)\s+generated\b|\bgenerated\s+always\s+as\s*\(/` (`TC:99`).
static MYSQL_GENERATED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b(?:virtual|stored|persistent)\s+generated\b|\bgenerated\s+always\s+as\s*\(").expect("valid regex")
});

/// `isWritableTableDataCopyColumn` (`TC:94-109`).
fn is_writable_table_data_copy_column(db_type: Option<&str>, column: &db::ColumnInfo) -> bool {
    let extra = column.extra.as_deref().unwrap_or("").to_lowercase();
    match db_type {
        // DEFAULT_GENERATED marks a writable expression default, not a generated column.
        Some("mysql") => !MYSQL_GENERATED.is_match(&extra),
        Some("postgres") => !extra.contains("generated always as ("),
        Some("sqlserver") => {
            // `data_type.trim().toLowerCase().split(/[\s(]/, 1)[0]`.
            let data_type = column.data_type.trim().to_lowercase();
            let base = data_type.split(|c: char| c.is_whitespace() || c == '(').next().unwrap_or("");
            !extra.contains("computed") && base != "timestamp" && base != "rowversion"
        }
        _ => !extra.contains("computed") && !(extra.contains("generated") && !extra.contains("identity")),
    }
}

/// `isIdentityColumn` (`TC:111-113`).
fn is_identity_column(column: &db::ColumnInfo) -> bool {
    column.extra.as_deref().unwrap_or("").to_lowercase().contains("identity")
}

// ------------------------------------------------------------------------------------------- the paste

/// One row of the Paste Table dialog: the copied table and the name typed for it (`pasteTableEntries`).
#[derive(Clone, Debug)]
pub struct PasteEntry {
    pub source: TableClipboardEntry,
    pub target_name: String,
}

/// What a paste did (`confirmPasteTable`'s counters, `RH:4335-4342`).
#[derive(Debug, Default, PartialEq)]
pub struct PasteReport {
    pub succeeded: usize,
    pub failed: usize,
    /// `firstPasteError`: only the first failure is kept (`tablePasteFeedback`, `TC:29-36`).
    pub first_error: Option<String>,
    /// `pasteCancelled`: a refused guard stopped the loop.
    pub cancelled: bool,
    /// `hasMutatedTable`: at least one statement ran.
    pub mutated: bool,
    /// The lists to reload, deduplicated by `conn:db:schema` in first-seen order (`queueRefreshTarget`).
    pub refresh_targets: Vec<ClipboardContext>,
}

impl PasteReport {
    /// Whether the paste may clear the tree clipboard (still only when it is the one the paste
    /// started with, `RH:4434`): every entry pasted. A refused guard keeps it (`RH:4422-4431` returns
    /// before), and so does a failed entry (`RH:4433`).
    pub fn clears_clipboard(&self) -> bool {
        !self.cancelled && self.failed == 0
    }
}

/// The calls a paste makes. The workspace answers them with dbx-core and the guarded executor; the
/// tests with a fake. `entry.target_name` is already trimmed.
pub trait PasteOps {
    /// `buildDuplicateTableStructurePlan` for the entry (after `ensureConnected`).
    fn structure_plan(&self, entry: &PasteEntry) -> LocalBoxFuture<'static, Result<DuplicatePlan, String>>;
    /// `api.getColumns(conn, db, schema || "", sourceName)` (after `ensureConnected`).
    fn columns(&self, entry: &PasteEntry) -> LocalBoxFuture<'static, Result<Vec<db::ColumnInfo>, String>>;
    /// `executeTreeNodeSqlWithProductionGuard(entry, sql, { database, schema, executeAsScript })`.
    fn run(&self, entry: &PasteEntry, sql: String, script: bool) -> LocalBoxFuture<'static, Guarded<i64>>;
}

/// How one entry ended.
enum Step {
    Done,
    Cancelled,
    Failed(String),
}

fn queue_refresh_target(report: &mut PasteReport, context: &ClipboardContext) {
    let key = |context: &ClipboardContext| {
        format!("{}:{}:{}", context.connection_id, context.database, context.schema.as_deref().unwrap_or(""))
    };
    let wanted = key(context);
    if !report.refresh_targets.iter().any(|queued| key(queued) == wanted) {
        report.refresh_targets.push(context.clone());
    }
}

/// `confirmPasteTable` (`RH:4328-4412`) after the dialog closed: per entry with a non-blank name, the
/// structure (Task 4's plan, guarded), then the data (`build_copy_table_data_sql`, guarded). A refused
/// guard stops the loop (`pasteCancelled`); a failure counts and the loop goes on. `db_type` is the
/// effective type; `data_copy_supported` is `supportsWholeRowTableDataCopy` of the target.
pub async fn run_table_paste(
    entries: Vec<PasteEntry>,
    mode: PasteTableMode,
    data_copy_supported: bool,
    db_type: Option<&str>,
    identifier_quote: Option<String>,
    ops: &dyn PasteOps,
) -> PasteReport {
    let copy_data = paste_mode_copies_data(mode) && data_copy_supported;
    let mut report = PasteReport::default();
    for entry in entries {
        let target_name = entry.target_name.trim();
        if target_name.is_empty() {
            continue;
        }
        let entry = PasteEntry { source: entry.source.clone(), target_name: target_name.to_string() };
        match paste_one(&entry, mode, copy_data, db_type, identifier_quote.as_deref(), ops, &mut report).await {
            Step::Done => report.succeeded += 1,
            Step::Cancelled => {
                report.cancelled = true;
                break;
            }
            Step::Failed(message) => {
                report.failed += 1;
                report.first_error.get_or_insert(message);
            }
        }
    }
    report
}

/// One iteration of the loop (`RH:4352-4411`).
async fn paste_one(
    entry: &PasteEntry,
    mode: PasteTableMode,
    copy_data: bool,
    db_type: Option<&str>,
    identifier_quote: Option<&str>,
    ops: &dyn PasteOps,
    report: &mut PasteReport,
) -> Step {
    let mut source_columns = None;
    if matches!(mode, PasteTableMode::StructureAndData | PasteTableMode::StructureOnly) {
        let plan = match ops.structure_plan(entry).await {
            Ok(plan) => plan,
            Err(message) => return Step::Failed(message),
        };
        source_columns = plan.source_columns.clone();
        match ops.run(entry, plan.sql, plan.execute_as_script).await {
            Guarded::Done(_) => {}
            Guarded::Cancelled => return Step::Cancelled,
            Guarded::Failed(message) => return Step::Failed(message),
        }
        report.mutated = true;
        queue_refresh_target(report, &entry.source.context);
    }
    if copy_data {
        let columns = match source_columns {
            Some(columns) => columns,
            None => match ops.columns(entry).await {
                Ok(columns) => columns,
                Err(message) => return Step::Failed(message),
            },
        };
        let options = table_data_copy_column_options(db_type, &columns);
        if options.columns.is_empty() {
            return Step::Failed(NO_WRITABLE_COLUMNS.to_string());
        }
        let sql = build_copy_table_data_sql(CopyTableDataSqlOptions {
            database_type: db_type.and_then(parse_database_type),
            schema: entry.source.context.schema.clone(),
            source_name: entry.source.table_name.clone(),
            target_name: entry.target_name.clone(),
            columns: Some(options.columns),
            postgres_overriding_system_value: options.postgres_overriding_system_value,
            sqlserver_identity_insert: options.sqlserver_identity_insert,
            normalize_new_target_name: mode == PasteTableMode::StructureAndData,
            identifier_quote: identifier_quote.map(str::to_string),
        });
        match ops.run(entry, sql, false).await {
            Guarded::Done(_) => {}
            Guarded::Cancelled => return Step::Cancelled,
            Guarded::Failed(message) => return Step::Failed(message),
        }
        report.mutated = true;
        queue_refresh_target(report, &entry.source.context);
    }
    Step::Done
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::VecDeque;

    use futures::executor::block_on;
    use futures::future;
    use futures::FutureExt as _;

    use super::*;

    fn context(connection: &str, database: &str, schema: Option<&str>) -> ClipboardContext {
        ClipboardContext {
            connection_id: connection.into(),
            database: database.into(),
            schema: schema.map(str::to_string),
        }
    }

    fn entry(schema: Option<&str>, table: &str) -> TableClipboardEntry {
        TableClipboardEntry { context: context("source", "app", schema), table_name: table.into(), table_comment: None }
    }

    fn column(name: &str, data_type: &str, extra: Option<&str>) -> db::ColumnInfo {
        db::ColumnInfo {
            name: name.into(),
            data_type: data_type.into(),
            extra: extra.map(str::to_string),
            ..Default::default()
        }
    }

    // ---- tableClipboard.spec.ts:7-27

    #[test]
    fn returns_the_shared_source_context_for_tables_copied_together() {
        let entries = [entry(Some("public"), "users"), entry(Some("public"), "orders")];
        assert_eq!(table_clipboard_source_context(&entries), Some(context("source", "app", Some("public"))));
    }

    #[test]
    fn rejects_a_clipboard_that_combines_different_source_contexts() {
        let entries = [entry(Some("public"), "users"), entry(Some("audit"), "users")];
        assert_eq!(table_clipboard_source_context(&entries), None);
        assert_eq!(table_clipboard_source_context(&[]), None);
    }

    #[test]
    fn distinguishes_a_cross_schema_target_from_the_source() {
        let entries = [entry(Some("public"), "users")];
        assert!(!table_clipboard_matches_target(&entries, Some(&context("source", "app", Some("archive")))));
        // `normalizeSchema`: a blank and a missing schema are the same; spaces are trimmed.
        let blank = [entry(Some("  "), "users")];
        assert!(table_clipboard_matches_target(&blank, Some(&context("source", "app", None))));
        assert!(table_clipboard_matches_target(&entries, Some(&context("source", "app", Some(" public ")))));
        assert!(!table_clipboard_matches_target(&entries, None));
        assert!(!table_clipboard_matches_target(&[], Some(&context("source", "app", Some("public")))));
    }

    #[test]
    fn shows_paste_for_a_transferable_clipboard_from_another_context() {
        let source = entry(Some("public"), "users");
        let mut target = source.clone();
        target.context.database = "archive".into();
        assert_eq!(table_clipboard_menu_state(&[source.clone()], &target, false), TableClipboardMenuState::Copy);
        assert_eq!(table_clipboard_menu_state(&[source.clone()], &target, true), TableClipboardMenuState::CopyAndPaste);
        // An empty clipboard is "copy" whatever the transfer says.
        assert_eq!(table_clipboard_menu_state(&[], &target, true), TableClipboardMenuState::Copy);
        // The same single table: Paste only; another table of the same schema: both.
        assert_eq!(table_clipboard_menu_state(&[source.clone()], &source, false), TableClipboardMenuState::Paste);
        let orders = entry(Some("public"), "orders");
        assert_eq!(table_clipboard_menu_state(&[source], &orders, false), TableClipboardMenuState::CopyAndPaste);
    }

    // ---- the runner

    #[derive(Default)]
    struct FakeOps {
        /// `structure_plan` answers, in order (`Ok` plan SQL is `CREATE <target>`).
        plans: RefCell<VecDeque<Result<(), String>>>,
        /// `run` answers, in order; `Done(1)` when it runs out.
        runs: RefCell<VecDeque<Guarded<i64>>>,
        columns: Vec<db::ColumnInfo>,
        /// Columns the structure plan hands over (Oracle).
        plan_columns: Option<Vec<db::ColumnInfo>>,
        calls: RefCell<Vec<String>>,
    }

    impl PasteOps for FakeOps {
        fn structure_plan(&self, entry: &PasteEntry) -> LocalBoxFuture<'static, Result<DuplicatePlan, String>> {
            self.calls.borrow_mut().push(format!("plan {}", entry.target_name));
            let answer = self.plans.borrow_mut().pop_front().unwrap_or(Ok(()));
            let plan = answer.map(|()| DuplicatePlan {
                sql: format!("CREATE {}", entry.target_name),
                source_columns: self.plan_columns.clone(),
                execute_as_script: false,
            });
            future::ready(plan).boxed_local()
        }

        fn columns(&self, entry: &PasteEntry) -> LocalBoxFuture<'static, Result<Vec<db::ColumnInfo>, String>> {
            self.calls.borrow_mut().push(format!("columns {}", entry.source.table_name));
            future::ready(Ok(self.columns.clone())).boxed_local()
        }

        fn run(&self, _: &PasteEntry, sql: String, script: bool) -> LocalBoxFuture<'static, Guarded<i64>> {
            self.calls.borrow_mut().push(format!("run{} {sql}", if script { " script" } else { "" }));
            let answer = self.runs.borrow_mut().pop_front().unwrap_or(Guarded::Done(1));
            future::ready(answer).boxed_local()
        }
    }

    fn paste_entries(names: &[&str]) -> Vec<PasteEntry> {
        names
            .iter()
            .map(|name| PasteEntry { source: entry(Some("public"), name), target_name: format!("{name}_copy") })
            .collect()
    }

    fn run(entries: Vec<PasteEntry>, mode: PasteTableMode, db_type: &str, ops: &FakeOps) -> PasteReport {
        block_on(run_table_paste(entries, mode, true, Some(db_type), None, ops))
    }

    #[test]
    fn keeps_batch_feedback_bounded_to_the_first_paste_error() {
        let ops = FakeOps::default();
        ops.plans.borrow_mut().extend([
            Err("permission-denied".to_string()),
            Err("second".to_string()),
            Err("third".to_string()),
        ]);
        let report = run(paste_entries(&["a", "b", "c"]), PasteTableMode::StructureOnly, "postgres", &ops);
        assert_eq!((report.succeeded, report.failed), (0, 3));
        assert_eq!(report.first_error.as_deref(), Some("permission-denied"));
        assert!(!report.cancelled && !report.mutated);
        assert!(report.refresh_targets.is_empty());
    }

    /// Review Focus 4: a refused guard on entry 2 of 3 stops the loop; the first entry's tables stay
    /// counted (`RH:4374-4377`, `:4399-4402`).
    #[test]
    fn declined_guard_stops_paste_and_keeps_clipboard() {
        let ops = FakeOps::default();
        // Entry 1: structure Done; entry 2: structure refused.
        ops.runs.borrow_mut().extend([Guarded::Done(1), Guarded::Cancelled]);
        let report = run(paste_entries(&["a", "b", "c"]), PasteTableMode::StructureOnly, "postgres", &ops);
        assert!(report.cancelled);
        assert!(report.mutated);
        assert!(!report.clears_clipboard(), "a refused guard keeps the clipboard, though nothing failed");
        assert_eq!((report.succeeded, report.failed, report.first_error.as_deref()), (1, 0, None));
        assert_eq!(*ops.calls.borrow(), ["plan a_copy", "run CREATE a_copy", "plan b_copy", "run CREATE b_copy"]);
        assert_eq!(report.refresh_targets, [context("source", "app", Some("public"))]);

        // Refused on the data step of the first entry: cancelled, and the structure already ran.
        let ops = FakeOps { columns: vec![column("id", "int", None)], ..FakeOps::default() };
        ops.runs.borrow_mut().extend([Guarded::Done(1), Guarded::Cancelled]);
        let report = run(paste_entries(&["a", "b"]), PasteTableMode::StructureAndData, "postgres", &ops);
        assert!(report.cancelled && report.mutated);
        assert_eq!(report.succeeded, 0);

        // Refused before anything ran: cancelled, nothing mutated.
        let ops = FakeOps::default();
        ops.runs.borrow_mut().push_back(Guarded::Cancelled);
        let report = run(paste_entries(&["a"]), PasteTableMode::StructureOnly, "postgres", &ops);
        assert!(report.cancelled && !report.mutated);
        assert!(report.refresh_targets.is_empty());
        assert!(!report.clears_clipboard());

        // The contrast: a paste with every entry done clears it.
        let report = run(paste_entries(&["a"]), PasteTableMode::StructureOnly, "postgres", &FakeOps::default());
        assert!(!report.cancelled && report.failed == 0);
        assert!(report.clears_clipboard());
    }

    /// `RH:4357-4397`: structure-and-data takes the plan's columns (Oracle hands them over) and
    /// normalizes the new target name; data-only quotes it as typed.
    #[test]
    fn structure_and_data_uses_plan_columns_and_normalized_name() {
        let plan_columns = vec![column("ID", "NUMBER", None), column("TOTAL", "NUMBER", Some("virtual"))];
        let ops = FakeOps { plan_columns: Some(plan_columns), ..FakeOps::default() };
        let entries = vec![PasteEntry { source: entry(Some("APP"), "orders"), target_name: "  orders_copy ".into() }];
        let report = run(entries, PasteTableMode::StructureAndData, "oracle", &ops);
        assert_eq!(report.succeeded, 1);
        let calls = ops.calls.borrow().clone();
        assert_eq!(calls.len(), 3, "plan, structure, data; no column load: {calls:?}");
        assert_eq!(calls[0], "plan orders_copy", "the name is trimmed");
        let expected = build_copy_table_data_sql(CopyTableDataSqlOptions {
            database_type: Some(dbx_core::models::connection::DatabaseType::Oracle),
            schema: Some("APP".into()),
            source_name: "orders".into(),
            target_name: "orders_copy".into(),
            columns: Some(vec!["ID".into(), "TOTAL".into()]),
            postgres_overriding_system_value: false,
            sqlserver_identity_insert: false,
            normalize_new_target_name: true,
            identifier_quote: None,
        });
        assert_eq!(calls[2], format!("run {expected}"));
        assert!(!expected.contains("\"orders_copy\""), "the new Oracle name is not quoted: {expected}");

        // A non-Oracle structure plan has no columns: they load from the source.
        let ops = FakeOps { columns: vec![column("id", "int", None)], ..FakeOps::default() };
        run(paste_entries(&["users"]), PasteTableMode::StructureAndData, "mysql", &ops);
        assert_eq!(ops.calls.borrow()[2], "columns users");
        assert!(ops.calls.borrow()[3].starts_with("run INSERT INTO `users_copy` (`id`)"), "{:?}", ops.calls.borrow());
    }

    /// `RH:4382-4388`: data-only loads the columns and fails the entry when none can be written.
    #[test]
    fn data_only_loads_columns_and_errors_without_writable_columns() {
        let ops = FakeOps { columns: vec![column("total", "int", Some("STORED GENERATED"))], ..FakeOps::default() };
        let report = run(paste_entries(&["a", "b"]), PasteTableMode::DataOnly, "mysql", &ops);
        assert_eq!((report.succeeded, report.failed), (0, 2));
        assert_eq!(report.first_error.as_deref(), Some(NO_WRITABLE_COLUMNS));
        assert_eq!(*ops.calls.borrow(), ["columns a", "columns b"], "no plan and no run");
        assert!(!report.mutated);

        // With a writable column the data copy quotes the typed name (no normalization).
        let ops = FakeOps { columns: vec![column("id", "int", None)], ..FakeOps::default() };
        let report = run(paste_entries(&["a"]), PasteTableMode::DataOnly, "postgres", &ops);
        assert_eq!(report.succeeded, 1);
        assert_eq!(
            ops.calls.borrow()[1],
            "run INSERT INTO \"public\".\"a_copy\" (\"id\") SELECT \"id\" FROM \"public\".\"a\";"
        );

        // Without data copy support a data mode copies nothing (`copyData` is false).
        let ops = FakeOps::default();
        let report = block_on(run_table_paste(
            paste_entries(&["a"]),
            PasteTableMode::DataOnly,
            false,
            Some("victoriametrics"),
            None,
            &ops,
        ));
        assert_eq!(report.succeeded, 1);
        assert!(ops.calls.borrow().is_empty());
    }

    /// `queueRefreshTarget` (`RH:4343-4350`): one reload per `conn:db:schema`; blank names are skipped.
    #[test]
    fn refresh_targets_are_deduplicated() {
        let ops = FakeOps { columns: vec![column("id", "int", None)], ..FakeOps::default() };
        let mut entries = paste_entries(&["a", "b"]);
        entries.push(PasteEntry { source: entry(Some("audit"), "c"), target_name: "c_copy".into() });
        entries.push(PasteEntry { source: entry(Some("audit"), "d"), target_name: "   ".into() });
        let report = run(entries, PasteTableMode::StructureAndData, "postgres", &ops);
        assert_eq!(report.succeeded, 3, "the blank name is not an entry");
        assert_eq!(
            report.refresh_targets,
            [context("source", "app", Some("public")), context("source", "app", Some("audit"))]
        );
    }

    /// `isWritableTableDataCopyColumn` (`TC:94-113`) per dialect, and the identity switches.
    #[test]
    fn writable_columns_per_dialect() {
        let mysql = [
            column("id", "int", Some("auto_increment")),
            column("full", "varchar", Some("VIRTUAL GENERATED")),
            column("total", "int", Some("generated always as (a + b) stored")),
            column("created", "datetime", Some("DEFAULT_GENERATED")),
        ];
        assert_eq!(table_data_copy_column_options(Some("mysql"), &mysql).columns, ["id", "created"]);

        let postgres = [
            column("id", "int", Some("GENERATED BY DEFAULT AS IDENTITY")),
            column("total", "int", Some("generated always as (a + b) stored")),
            column("name", "text", None),
        ];
        let options = table_data_copy_column_options(Some("postgres"), &postgres);
        assert_eq!(options.columns, ["id", "name"]);
        assert!(options.postgres_overriding_system_value && !options.sqlserver_identity_insert);

        let sqlserver = [
            column("id", "int", Some("identity")),
            column("version", "timestamp", None),
            column("rv", " ROWVERSION ", None),
            column("total", "int", Some("computed")),
            column("name", "nvarchar(50)", None),
        ];
        let options = table_data_copy_column_options(Some("sqlserver"), &sqlserver);
        assert_eq!(options.columns, ["id", "name"]);
        assert!(options.sqlserver_identity_insert && !options.postgres_overriding_system_value);

        // Other types: computed and non-identity generated columns are skipped.
        let other = [
            column("id", "int", Some("generated identity")),
            column("total", "int", Some("generated")),
            column("calc", "int", Some("COMPUTED")),
            column("name", "text", None),
        ];
        let options = table_data_copy_column_options(Some("sqlite"), &other);
        assert_eq!(options.columns, ["id", "name"]);
        assert!(!options.postgres_overriding_system_value && !options.sqlserver_identity_insert);
    }

    #[test]
    fn default_mode_follows_whole_row_support() {
        assert_eq!(default_paste_table_mode(Some("mysql")), PasteTableMode::StructureAndData);
        assert_eq!(default_paste_table_mode(Some("victoriametrics")), PasteTableMode::StructureOnly);
        assert_eq!(default_paste_table_mode(None), PasteTableMode::StructureOnly);
        assert!(paste_mode_copies_data(PasteTableMode::DataOnly));
        assert!(!paste_mode_copies_data(PasteTableMode::StructureOnly));
    }
}
