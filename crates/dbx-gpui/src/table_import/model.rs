//! The pure import model: `lib/table/tableImport.ts` ("TI"), and the state and rules of
//! `components/import/TableImportDialog.vue` ("TID") that do not touch the UI.
//!
//! Async work never lives here. The wizard hands out a request id per [`Load`] (`begin`), the dialog
//! runs the load, and the matching `finish_*` drops the answer unless its id is still current. That is
//! Vue's `*RequestId` counters, one `u64` per load.

use std::collections::{HashMap, HashSet};

use dbx_app::table_import::{
    TableImportPhase, TableImportPreview, TableImportPreviewRequest, TableImportProgress, TableImportRequest,
    TableImportStatus, TableImportSummary,
};
use dbx_core::db::ColumnInfo;
use dbx_core::models::connection::{ConnectionConfig, DatabaseType};
use dbx_core::table_import::{
    TableImportColumnMapping, TableImportJsonShape, TableImportMode, TableImportParseOptions,
    TableImportPreparedSource, TableImportSourceFormat, TableImportTextEncoding,
};
use serde_json::Value;

use crate::sidebar::children::metadata_schema_for_connection;
use crate::structure::capabilities::structure_database_type;
use crate::structure::data_types::data_type_options as structure_data_type_options;

/// `SKIP_VALUE` (TID:68): the mapping select value that maps a source column nowhere.
pub const SKIP_VALUE: &str = "__skip__";
/// `TARGET_COLUMNS_TIMEOUT_MS` (TID:69).
pub const TARGET_COLUMNS_TIMEOUT_MS: u64 = 15_000;
/// The preview reload debounce (TID:998, 1010).
pub const PREVIEW_RELOAD_DEBOUNCE_MS: u64 = 250;
/// The elapsed clock tick (TID:253).
pub const ELAPSED_TICK_MS: u64 = 100;
/// `batchSize` default (TID:117).
pub const DEFAULT_BATCH_SIZE: usize = 500;
/// `previewLimit` default (TID:127).
pub const DEFAULT_PREVIEW_LIMIT: usize = 50;
/// `tableImport.targetColumnsTimeout`, shown when [`ImportWizard::columns_timeout`] is set.
pub const TARGET_COLUMNS_TIMEOUT_KEY: &str = "tableImport.targetColumnsTimeout";

/// `TABLE_IMPORT_ENCODING_OPTIONS` (TI:38-44): the encoding and its label key.
pub const ENCODING_OPTIONS: [(TableImportTextEncoding, &str); 5] = [
    (TableImportTextEncoding::Auto, "tableImport.encodingAuto"),
    (TableImportTextEncoding::Utf8, "tableImport.encodingUtf8"),
    (TableImportTextEncoding::Gbk, "tableImport.encodingGbk"),
    (TableImportTextEncoding::Utf16Le, "tableImport.encodingUtf16Le"),
    (TableImportTextEncoding::Utf16Be, "tableImport.encodingUtf16Be"),
];

/// `formatOptions` (TID:135-142): the format, its label key and its description key.
pub const FORMAT_OPTIONS: [(TableImportSourceFormat, &str, &str); 6] = [
    (TableImportSourceFormat::Csv, "tableImport.formatCsv", "tableImport.formatCsvDescription"),
    (TableImportSourceFormat::Tsv, "tableImport.formatTsv", "tableImport.formatTsvDescription"),
    (TableImportSourceFormat::Delimited, "tableImport.formatDelimited", "tableImport.formatDelimitedDescription"),
    (TableImportSourceFormat::Json, "tableImport.formatJson", "tableImport.formatJsonDescription"),
    (TableImportSourceFormat::Excel, "tableImport.formatExcel", "tableImport.formatExcelDescription"),
    (TableImportSourceFormat::Sql, "tableImport.formatSql", "tableImport.formatSqlDescription"),
];

/// `TableImportWizardStep` (TI:36, TID:173-181).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WizardStep {
    Source,
    Options,
    Mapping,
    Review,
    Execution,
}

impl WizardStep {
    /// `TABLE_IMPORT_WIZARD_STEPS` (TI:46).
    pub const ALL: [WizardStep; 5] = [Self::Source, Self::Options, Self::Mapping, Self::Review, Self::Execution];

    /// The step's label (TID:173-181).
    pub fn label_key(self) -> &'static str {
        match self {
            Self::Source => "tableImport.stepSource",
            Self::Options => "tableImport.stepOptions",
            Self::Mapping => "tableImport.stepMapping",
            Self::Review => "tableImport.stepReview",
            Self::Execution => "tableImport.stepExecution",
        }
    }

    pub fn index(self) -> usize {
        Self::ALL.iter().position(|step| *step == self).unwrap_or(0)
    }

    /// `nextTableImportWizardStep` (TI:171-174): bounded at the last step.
    pub fn next(self) -> Self {
        Self::ALL[(self.index() + 1).min(Self::ALL.len() - 1)]
    }

    /// `previousTableImportWizardStep` (TI:176-179): bounded at the first step.
    pub fn previous(self) -> Self {
        Self::ALL[self.index().saturating_sub(1)]
    }
}

// ---------------------------------------------------------------------------------------------
// Elapsed time and progress (TI:48-84)
// ---------------------------------------------------------------------------------------------

/// `Math.round` for the non-negative values this file rounds.
fn js_round(x: f64) -> f64 {
    (x + 0.5).floor()
}

/// `x.toFixed(1)` for finite `x >= 0`: the exact binary value, rounded half up (JS takes the larger `n`
/// on a tie, Rust's `{:.1}` rounds ties to even: `1.25` is `1.3` in JS).
fn to_fixed_1(x: f64) -> String {
    let exact = format!("{x:.1074}");
    let (int, frac) = exact.split_once('.').unwrap_or((exact.as_str(), ""));
    let frac = frac.as_bytes();
    let mut tenths = int.parse::<u64>().unwrap_or(0) * 10 + u64::from(frac.first().map_or(0, |d| d - b'0'));
    if frac.get(1).is_some_and(|d| *d >= b'5') {
        tenths += 1;
    }
    format!("{}.{}", tenths / 10, tenths % 10)
}

/// `formatTableImportElapsed` (TI:48-55).
pub fn format_import_elapsed(ms: f64) -> String {
    let elapsed_ms = if ms.is_finite() { js_round(ms.max(0.0)) } else { 0.0 };
    if elapsed_ms < 1000.0 {
        return format!("{elapsed_ms} ms");
    }
    let seconds = elapsed_ms / 1000.0;
    if seconds < 60.0 {
        return format!("{} s", to_fixed_1(seconds));
    }
    let minutes = (seconds / 60.0).floor();
    format!("{minutes}m {}s", js_round(seconds % 60.0))
}

/// `resolveTableImportElapsed` (TI:57-62): the backend's elapsed time wins once the run is terminal.
pub fn resolve_import_elapsed(live_ms: f64, backend_ms: Option<f64>, terminal: bool) -> f64 {
    let live = if live_ms.is_finite() { live_ms.max(0.0) } else { 0.0 };
    let backend = backend_ms.filter(|ms| ms.is_finite()).map(|ms| ms.max(0.0));
    if terminal {
        if let Some(backend) = backend {
            return backend;
        }
    }
    live.max(backend.unwrap_or(0.0))
}

/// Vue's `TableImportProgressLike` (TI:25-33): the fields the synthesized terminal progress omits are
/// optional.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ImportProgressView {
    pub status: Option<TableImportStatus>,
    pub phase: Option<TableImportPhase>,
    pub rows_imported: usize,
    pub total_rows: usize,
    pub total_rows_exact: Option<bool>,
    pub bytes_read: Option<u64>,
    pub total_bytes: Option<u64>,
    pub elapsed_ms: Option<u128>,
    pub error: Option<String>,
}

impl From<&TableImportProgress> for ImportProgressView {
    fn from(p: &TableImportProgress) -> Self {
        Self {
            status: Some(p.status),
            phase: Some(p.phase),
            rows_imported: p.rows_imported,
            total_rows: p.total_rows,
            total_rows_exact: Some(p.total_rows_exact),
            bytes_read: Some(p.bytes_read),
            total_bytes: Some(p.total_bytes),
            elapsed_ms: Some(p.elapsed_ms),
            error: p.error.clone(),
        }
    }
}

/// `tableImportProgressPercent` (TI:64-84): 100 is reserved for `done`.
pub fn import_progress_percent(p: Option<&ImportProgressView>) -> u8 {
    let Some(p) = p else { return 0 };
    if p.status == Some(TableImportStatus::Done) {
        return 100;
    }
    let total_rows = p.total_rows as f64;
    let rows = p.rows_imported as f64;
    let total_bytes = p.total_bytes.unwrap_or(0) as f64;
    let bytes = p.bytes_read.unwrap_or(0) as f64;
    let exact = p.total_rows_exact != Some(false);
    let percent = match p.phase {
        Some(TableImportPhase::DetectingEncoding) => {
            if total_bytes > 0.0 {
                (bytes / total_bytes) * 10.0
            } else {
                0.0
            }
        }
        Some(TableImportPhase::Writing | TableImportPhase::Finalizing) => {
            if exact && total_rows > 0.0 {
                10.0 + (rows / total_rows) * 89.0
            } else if total_bytes > 0.0 {
                10.0 + (bytes / total_bytes) * 89.0
            } else {
                0.0
            }
        }
        _ => {
            if exact && total_rows > 0.0 {
                (rows / total_rows) * 100.0
            } else if total_bytes > 0.0 {
                (bytes / total_bytes) * 100.0
            } else {
                0.0
            }
        }
    };
    js_round(percent.max(0.0)).min(99.0) as u8
}

// ---------------------------------------------------------------------------------------------
// Parse options (TI:86-121)
// ---------------------------------------------------------------------------------------------

/// `defaultTableImportEmptyStringAsNull` (TI:100): only Excel keeps explicit empty strings.
pub fn default_empty_string_as_null(format: TableImportSourceFormat) -> bool {
    format != TableImportSourceFormat::Excel
}

/// `TableImportParseSettings` (TI:86-98) minus the format, the sheet and the database type.
#[derive(Clone, Debug, PartialEq)]
pub struct ParseSettings {
    pub delimiter: String,
    pub encoding: TableImportTextEncoding,
    pub title_row: usize,
    pub data_start_row: usize,
    pub last_data_row: usize,
    pub trim_values: bool,
    pub empty_string_as_null: bool,
    pub json_shape: TableImportJsonShape,
}

/// `buildTableImportParseOptions` (TI:104-121). The TSV delimiter is the two characters `\t`
/// (a backslash and a `t`), as the backend expects.
pub fn build_parse_options(
    format: TableImportSourceFormat,
    s: &ParseSettings,
    sheet: &str,
    db_type: Option<DatabaseType>,
) -> TableImportParseOptions {
    let is_text_source = format.is_delimited() || format == TableImportSourceFormat::Sql;
    TableImportParseOptions {
        delimiter: Some(match format {
            TableImportSourceFormat::Tsv => "\\t".to_string(),
            TableImportSourceFormat::Csv => ",".to_string(),
            _ => s.delimiter.clone(),
        }),
        encoding: is_text_source.then_some(s.encoding),
        has_header: None,
        title_row: Some(s.title_row),
        data_start_row: Some(s.data_start_row),
        last_data_row: Some(s.last_data_row),
        trim_values: Some(s.trim_values),
        empty_string_as_null: Some(s.empty_string_as_null),
        sheet_name: (format == TableImportSourceFormat::Excel && !sheet.is_empty()).then(|| sheet.to_string()),
        sheet_index: None,
        json_shape: (format == TableImportSourceFormat::Json).then_some(s.json_shape),
        sql_dialect: if format == TableImportSourceFormat::Sql { db_type } else { None },
    }
}

// ---------------------------------------------------------------------------------------------
// Mapping rules (TI:123-169)
// ---------------------------------------------------------------------------------------------

/// `normalizeImportColumnName` (TI:123-125): trim, lower-case, `_`/`-` runs to one space, whitespace
/// runs to one space.
pub fn normalize_import_column_name(name: &str) -> String {
    let lowered = name.trim().to_lowercase();
    let mut spaced = String::with_capacity(lowered.len());
    let mut in_separator = false;
    for c in lowered.chars() {
        if c == '_' || c == '-' {
            if !in_separator {
                spaced.push(' ');
            }
            in_separator = true;
        } else {
            in_separator = false;
            spaced.push(c);
        }
    }
    let mut out = String::with_capacity(spaced.len());
    let mut in_space = false;
    for c in spaced.chars() {
        if c.is_whitespace() {
            if !in_space {
                out.push(' ');
            }
            in_space = true;
        } else {
            in_space = false;
            out.push(c);
        }
    }
    out
}

/// `autoMapImportColumns` (TI:127-133): an exact target name first, then the normalised name (the
/// last target wins a normalised collision, as the JS `Map` does); `""` skips the column. Source order.
pub fn auto_map_import_columns(sources: &[String], targets: &[String]) -> Vec<(String, String)> {
    let exact: HashSet<&str> = targets.iter().map(String::as_str).collect();
    let mut normalized: HashMap<String, &str> = HashMap::new();
    for target in targets {
        normalized.insert(normalize_import_column_name(target), target.as_str());
    }
    sources
        .iter()
        .map(|source| {
            let mapped = if exact.contains(source.as_str()) {
                source.as_str()
            } else {
                normalized.get(&normalize_import_column_name(source)).copied().unwrap_or("")
            };
            (source.clone(), mapped.to_string())
        })
        .collect()
}

/// `ImportMappingValidationResult` (TI:13-17).
#[derive(Clone, Debug, PartialEq)]
pub struct MappingValidation {
    pub valid: bool,
    pub errors: Vec<String>,
    pub duplicate_targets: Vec<String>,
}

/// `validateImportMappings` (TI:135-161). `target_data_type: None` is the absent key (existing mode);
/// `Some("")` is an error (TI:145-147).
pub fn validate_import_mappings(m: &[TableImportColumnMapping]) -> MappingValidation {
    let active: Vec<&TableImportColumnMapping> =
        m.iter().filter(|mapping| !mapping.target_column.trim().is_empty()).collect();
    let mut errors = Vec::new();
    let mut duplicate_targets: Vec<String> = Vec::new();
    if active.is_empty() {
        errors.push("No columns mapped for import".to_string());
    }
    let mut seen: HashSet<String> = HashSet::new();
    for mapping in active {
        let key = mapping.target_column.trim().to_lowercase();
        if seen.contains(&key) && !duplicate_targets.contains(&mapping.target_column) {
            duplicate_targets.push(mapping.target_column.clone());
        }
        seen.insert(key);
        if let Some(data_type) = &mapping.target_data_type {
            if data_type.trim().is_empty() {
                errors.push(format!("Target data type cannot be empty: {}", mapping.target_column));
            }
        }
    }
    if !duplicate_targets.is_empty() {
        errors.push(format!("Target column mapped more than once: {}", duplicate_targets.join(", ")));
    }
    MappingValidation { valid: errors.is_empty(), errors, duplicate_targets }
}

/// `requiredImportTargetColumns` (TI:163-169): not nullable, no default, not auto-generated, unmapped.
pub fn required_import_target_columns(columns: &[ColumnInfo], mapped: &[String]) -> Vec<String> {
    let mapped: HashSet<String> = mapped.iter().map(|column| column.to_lowercase()).collect();
    columns
        .iter()
        .filter(|column| !mapped.contains(&column.name.to_lowercase()))
        .filter(|column| {
            !column.is_nullable
                && column.column_default.as_deref().is_none_or(str::is_empty)
                && !column.extra.as_deref().unwrap_or("").to_lowercase().contains("auto")
        })
        .map(|column| column.name.clone())
        .collect()
}

// ---------------------------------------------------------------------------------------------
// Type inference (TI:183-290)
// ---------------------------------------------------------------------------------------------

/// `ImportInferredType` (TI:183).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InferredType {
    Boolean,
    Integer,
    Decimal,
    Date,
    Timestamp,
    Json,
    Text,
}

/// `hasNumericLeadingZero` (TI:185-188).
fn has_numeric_leading_zero(value: &str) -> bool {
    let trimmed = value.trim();
    let unsigned = trimmed.strip_prefix(['+', '-']).unwrap_or(trimmed);
    let mut chars = unsigned.chars();
    chars.next() == Some('0') && chars.next().is_some_and(|c| c.is_ascii_digit())
}

fn digits(bytes: &[u8], from: usize, count: usize) -> bool {
    bytes.len() >= from + count && bytes[from..from + count].iter().all(u8::is_ascii_digit)
}

/// `^\d{4}[-/]\d{2}[-/]\d{2}` at the start; returns the length consumed.
fn date_prefix(bytes: &[u8]) -> bool {
    digits(bytes, 0, 4)
        && matches!(bytes.get(4), Some(b'-' | b'/'))
        && digits(bytes, 5, 2)
        && matches!(bytes.get(7), Some(b'-' | b'/'))
        && digits(bytes, 8, 2)
}

/// `\d{2}:\d{2}:\d{2}(?:\.\d+)?` from `from`; returns the end offset.
fn time_part(bytes: &[u8], from: usize) -> Option<usize> {
    if !(digits(bytes, from, 2)
        && bytes.get(from + 2) == Some(&b':')
        && digits(bytes, from + 3, 2)
        && bytes.get(from + 5) == Some(&b':')
        && digits(bytes, from + 6, 2))
    {
        return None;
    }
    let mut end = from + 8;
    if bytes.get(end) == Some(&b'.') {
        let start = end + 1;
        let mut stop = start;
        while bytes.get(stop).is_some_and(u8::is_ascii_digit) {
            stop += 1;
        }
        if stop > start {
            end = stop;
        }
    }
    Some(end)
}

/// `isLikelyDate` (TI:190-192).
fn is_likely_date(value: &str) -> bool {
    let bytes = value.trim().as_bytes();
    bytes.len() == 10 && date_prefix(bytes)
}

/// `isLikelyTimestamp` (TI:194-197).
fn is_likely_timestamp(value: &str) -> bool {
    let bytes = value.trim().as_bytes();
    if !date_prefix(bytes) || !matches!(bytes.get(10), Some(b' ' | b'T')) {
        return false;
    }
    let Some(end) = time_part(bytes, 11) else { return false };
    if end == bytes.len() {
        return true;
    }
    // The second form: an ISO `T` timestamp with a `-` date and a zone.
    if bytes[4] != b'-' || bytes[7] != b'-' || bytes[10] != b'T' {
        return false;
    }
    let zone = &bytes[end..];
    zone == b"Z"
        || (zone.len() == 6
            && matches!(zone[0], b'+' | b'-')
            && digits(zone, 1, 2)
            && zone[3] == b':'
            && digits(zone, 4, 2))
}

/// The decimal regex of TI:210 (case-insensitive), without the `Number.isFinite` check.
fn matches_decimal_pattern(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut i = usize::from(matches!(bytes.first(), Some(b'+' | b'-')));
    let int_start = i;
    while bytes.get(i).is_some_and(u8::is_ascii_digit) {
        i += 1;
    }
    let int_len = i - int_start;
    let mut frac_len = 0;
    let mut has_dot = false;
    if bytes.get(i) == Some(&b'.') {
        has_dot = true;
        i += 1;
        let frac_start = i;
        while bytes.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
        frac_len = i - frac_start;
    }
    let mut has_exponent = false;
    if matches!(bytes.get(i), Some(b'e' | b'E')) {
        i += 1;
        if matches!(bytes.get(i), Some(b'+' | b'-')) {
            i += 1;
        }
        let exp_start = i;
        while bytes.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
        if i == exp_start {
            return false;
        }
        has_exponent = true;
    }
    if i != bytes.len() {
        return false;
    }
    if has_dot {
        int_len + frac_len > 0
    } else {
        int_len > 0 && has_exponent
    }
}

/// `inferStringType` (TI:204-215).
fn infer_string_type(value: &str) -> InferredType {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return InferredType::Text;
    }
    if is_likely_timestamp(trimmed) {
        return InferredType::Timestamp;
    }
    if is_likely_date(trimmed) {
        return InferredType::Date;
    }
    if !has_numeric_leading_zero(trimmed) {
        let unsigned = trimmed.strip_prefix(['+', '-']).unwrap_or(trimmed);
        if !unsigned.is_empty() && unsigned.bytes().all(|b| b.is_ascii_digit()) {
            return InferredType::Integer;
        }
        if matches_decimal_pattern(trimmed) && trimmed.parse::<f64>().is_ok_and(f64::is_finite) {
            return InferredType::Decimal;
        }
    }
    InferredType::Text
}

/// `inferValueType` (TI:217-224): `None` for null (and a missing cell).
fn infer_value_type(value: Option<&Value>) -> Option<InferredType> {
    match value? {
        Value::Null => None,
        Value::Bool(_) => Some(InferredType::Boolean),
        Value::Number(n) => {
            let whole = n.is_i64() || n.is_u64() || n.as_f64().is_some_and(|f| f.is_finite() && f.fract() == 0.0);
            Some(if whole { InferredType::Integer } else { InferredType::Decimal })
        }
        Value::String(s) => Some(infer_string_type(s)),
        Value::Array(_) | Value::Object(_) => Some(InferredType::Json),
    }
}

/// `mergeInferredType` (TI:226-232).
fn merge_inferred_type(current: Option<InferredType>, next: InferredType) -> InferredType {
    use InferredType::*;
    match current {
        None => next,
        Some(current) if current == next => next,
        Some(Text) => Text,
        Some(_) if next == Text => Text,
        Some(Integer) if next == Decimal => Decimal,
        Some(Decimal) if next == Integer => Decimal,
        Some(Date) if next == Timestamp => Timestamp,
        Some(Timestamp) if next == Date => Timestamp,
        Some(_) => Text,
    }
}

/// `inferColumnType` (TI:234-243).
fn infer_column_type(rows: &[Vec<Value>], index: usize) -> InferredType {
    let mut inferred = None;
    for row in rows {
        let Some(value_type) = infer_value_type(row.get(index)) else { continue };
        let merged = merge_inferred_type(inferred, value_type);
        inferred = Some(merged);
        if merged == InferredType::Text {
            break;
        }
    }
    inferred.unwrap_or(InferredType::Text)
}

/// `importDataTypeForDatabase` (TI:243-286).
pub fn import_data_type_for_database(t: InferredType, db_type: Option<&str>) -> &'static str {
    let db = db_type.unwrap_or("");
    let sqlite_like = matches!(db, "sqlite" | "rqlite" | "turso" | "cloudflare-d1");
    let oracle_like = matches!(db, "oracle" | "oceanbase-oracle" | "dameng");
    match t {
        InferredType::Boolean => {
            if matches!(db, "mysql" | "doris" | "starrocks" | "goldendb" | "sundb" | "databend") {
                "TINYINT(1)"
            } else if db == "sqlserver" {
                "BIT"
            } else if sqlite_like {
                "INTEGER"
            } else if oracle_like {
                "NUMBER(1)"
            } else if db == "clickhouse" {
                "UInt8"
            } else {
                "BOOLEAN"
            }
        }
        InferredType::Integer => {
            if sqlite_like {
                "INTEGER"
            } else if oracle_like {
                "NUMBER(19)"
            } else if db == "clickhouse" {
                "Int64"
            } else {
                "BIGINT"
            }
        }
        InferredType::Decimal => {
            if matches!(
                db,
                "postgres"
                    | "gaussdb"
                    | "opengauss"
                    | "redshift"
                    | "kingbase"
                    | "highgo"
                    | "uxdb"
                    | "kwdb"
                    | "vastbase"
            ) {
                "DOUBLE PRECISION"
            } else if db == "sqlserver" {
                "FLOAT"
            } else if sqlite_like {
                "REAL"
            } else if oracle_like {
                "BINARY_DOUBLE"
            } else if db == "clickhouse" {
                "Float64"
            } else {
                "DOUBLE"
            }
        }
        InferredType::Date => {
            if sqlite_like {
                "TEXT"
            } else if db == "clickhouse" {
                "Date"
            } else {
                "DATE"
            }
        }
        InferredType::Timestamp => {
            if matches!(db, "mysql" | "doris" | "starrocks" | "goldendb" | "sundb" | "databend") {
                "DATETIME"
            } else if db == "sqlserver" {
                "DATETIME2"
            } else if sqlite_like {
                "TEXT"
            } else if db == "clickhouse" {
                "DateTime64"
            } else {
                "TIMESTAMP"
            }
        }
        InferredType::Json => {
            if matches!(db, "postgres" | "gaussdb" | "opengauss" | "kingbase" | "highgo" | "uxdb" | "kwdb" | "vastbase")
            {
                "JSONB"
            } else if matches!(db, "mysql" | "databend") {
                "JSON"
            } else {
                import_data_type_for_database(InferredType::Text, db_type)
            }
        }
        InferredType::Text => {
            if db == "sqlserver" {
                "NVARCHAR(MAX)"
            } else if oracle_like {
                "CLOB"
            } else if db == "clickhouse" {
                "String"
            } else if matches!(db, "hive" | "argo" | "trino" | "prestosql" | "databricks") {
                "STRING"
            } else {
                "TEXT"
            }
        }
    }
}

/// `suggestImportTargetDataTypes` (TI:288-290), in column order.
pub fn suggest_import_target_data_types(
    columns: &[String],
    rows: &[Vec<Value>],
    db_type: Option<&str>,
) -> Vec<(String, String)> {
    columns
        .iter()
        .enumerate()
        .map(|(index, column)| {
            (column.clone(), import_data_type_for_database(infer_column_type(rows, index), db_type).to_string())
        })
        .collect()
}

// ---------------------------------------------------------------------------------------------
// Dialog helpers (TID)
// ---------------------------------------------------------------------------------------------

/// The last path segment (`split(/[\\/]/).pop()`).
fn last_segment(path: &str) -> &str {
    path.rsplit(['\\', '/']).next().unwrap_or(path)
}

/// `detectFormat` (TID:305-313).
pub fn detect_format(name: &str) -> TableImportSourceFormat {
    let lower = name.to_lowercase();
    if lower.ends_with(".tsv") {
        TableImportSourceFormat::Tsv
    } else if lower.ends_with(".txt") {
        TableImportSourceFormat::Delimited
    } else if lower.ends_with(".json") {
        TableImportSourceFormat::Json
    } else if lower.ends_with(".xls") || lower.ends_with(".xlsx") || lower.ends_with(".xlsm") {
        TableImportSourceFormat::Excel
    } else if lower.ends_with(".sql") {
        TableImportSourceFormat::Sql
    } else {
        TableImportSourceFormat::Csv
    }
}

/// `suggestedTableName` (TID:323-327): the file name without its last extension, whitespace and `-`
/// runs as `_`, or `imported_data`.
pub fn suggested_table_name(name: &str) -> String {
    let segment = last_segment(name);
    let base_name = if segment.is_empty() { name } else { segment };
    let without_extension = match base_name.rfind('.') {
        Some(dot) if dot + 1 < base_name.len() => &base_name[..dot],
        _ => base_name,
    };
    let trimmed = without_extension.trim();
    let mut out = String::with_capacity(trimmed.len());
    let mut in_run = false;
    for c in trimmed.chars() {
        if c.is_whitespace() || c == '-' {
            if !in_run {
                out.push('_');
            }
            in_run = true;
        } else {
            in_run = false;
            out.push(c);
        }
    }
    if out.is_empty() {
        "imported_data".to_string()
    } else {
        out
    }
}

/// `uniqueTableName` (TID:333-340): `base`, `base_2`, `base_3`, ... compared case-insensitively.
pub fn unique_table_name(base: &str, used: &mut HashSet<String>) -> String {
    let normalized = suggested_table_name(base);
    let mut candidate = normalized.clone();
    let mut suffix = 2;
    while used.contains(&candidate.to_lowercase()) {
        candidate = format!("{normalized}_{suffix}");
        suffix += 1;
    }
    used.insert(candidate.to_lowercase());
    candidate
}

/// `mergeDataTypeOptions` (TID:378-392): trim, drop empties, dedupe case-insensitively (first spelling).
pub fn merge_type_options(groups: &[&[String]]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut result = Vec::new();
    for group in groups {
        for option in *group {
            let trimmed = option.trim();
            if trimmed.is_empty() || !seen.insert(trimmed.to_lowercase()) {
                continue;
            }
            result.push(trimmed.to_string());
        }
    }
    result
}

/// `formatCell` (TID:731-735): `NULL`, JSON for objects, `String(value)` otherwise.
pub fn format_cell(v: &Value) -> String {
    match v {
        Value::Null => "NULL".to_string(),
        Value::String(s) => s.clone(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => match n.as_f64() {
            Some(f) if !n.is_i64() && !n.is_u64() && f.is_finite() && f.fract() == 0.0 && f.abs() < 1e21 => {
                format!("{f:.0}")
            }
            _ => n.to_string(),
        },
        Value::Array(_) | Value::Object(_) => serde_json::to_string(v).unwrap_or_default(),
    }
}

/// `importSourceDisplayName` (importSource.ts:8-10) for a path.
pub fn source_display_name(path: &str) -> String {
    let segment = last_segment(path);
    if segment.is_empty() { path } else { segment }.to_string()
}

// ---------------------------------------------------------------------------------------------
// The wizard
// ---------------------------------------------------------------------------------------------

/// The dialog's props (TID:49-54).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TableImportPrefill {
    pub connection_id: String,
    pub database: String,
    pub schema: Option<String>,
    pub table: Option<String>,
}

/// `ImportTargetMode` (TID:56).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TargetMode {
    Existing,
    Create,
}

/// `BatchImportTask["status"]` (TID:64).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BatchTaskStatus {
    Pending,
    Running,
    Done,
    Error,
    Cancelled,
}

/// `BatchImportTask` (TID:58-70). `source` is a path (the desktop dialog never holds a `File`).
#[derive(Clone, Debug)]
pub struct BatchImportTask {
    pub id: String,
    pub source: String,
    pub format: TableImportSourceFormat,
    pub sheet_name: String,
    pub table_name: String,
    pub preview: TableImportPreview,
    pub column_mapping: HashMap<String, String>,
    pub column_data_types: HashMap<String, String>,
    pub status: BatchTaskStatus,
    pub rows_imported: usize,
    pub error: Option<String>,
}

/// One async load of the wizard, each with its own request-id counter (TID:129-133).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Load {
    Preview,
    ExistingTables,
    TargetColumns,
    DataTypes,
    BatchEncoding,
}

impl Load {
    fn slot(self) -> usize {
        match self {
            Self::Preview => 0,
            Self::ExistingTables => 1,
            Self::TargetColumns => 2,
            Self::DataTypes => 3,
            Self::BatchEncoding => 4,
        }
    }
}

/// Why the existing-table column load failed (TID:538).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColumnsError {
    Timeout,
    Failed,
}

/// What an encoding change asks the dialog to do (TID:1002-1013).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EncodingReload {
    None,
    /// Debounce [`PREVIEW_RELOAD_DEBOUNCE_MS`], then reload the preview.
    Single,
    /// Reload every text-source task's preview (`begin(Load::BatchEncoding)`).
    Batch,
}

/// The state of Vue's dialog refs (TID:88-133) and its computeds. The run state (`importId`,
/// `progress`, `cancelling`, the elapsed clock) is [`ImportRun`]; the dialog keeps `running` here in
/// step with `ImportRun::running`, and clears `ImportRun` when it builds a new wizard (`resetState`).
pub struct ImportWizard {
    pub prefill: TableImportPrefill,
    /// `tableStructureDatabaseTypeForConnection(selectedConnection)` (TID:150).
    pub structure_db: Option<DatabaseType>,
    /// `metadataSchemaForConnection(...)` (TID:151).
    pub target_schema: String,
    pub target_columns: Vec<ColumnInfo>,
    pub loaded_target_table_name: String,
    pub existing_table_names: Vec<String>,
    pub selected_existing_table: String,
    pub target_mode: TargetMode,
    pub new_table_name: String,
    pub selected_source: Option<String>,
    pub batch_tasks: Vec<BatchImportTask>,
    pub active_task_index: usize,
    pub source_format: TableImportSourceFormat,
    pub preview: Option<TableImportPreview>,
    pub column_mapping: HashMap<String, String>,
    pub column_data_types: HashMap<String, String>,
    pub dynamic_data_type_options: Vec<String>,
    pub loading_data_type_options: bool,
    pub loading_existing_tables: bool,
    pub loading_target: bool,
    pub loading_preview: bool,
    pub import_mode: TableImportMode,
    pub batch_size: usize,
    pub running: bool,
    pub error_message: String,
    /// The column load timed out: show `tableImport.targetColumnsTimeout` instead of `error_message`.
    pub columns_timeout: bool,
    pub step: WizardStep,
    pub delimiter: String,
    pub text_encoding: TableImportTextEncoding,
    pub title_row: usize,
    pub data_start_row: usize,
    pub last_data_row: usize,
    pub trim_values: bool,
    pub empty_string_as_null: bool,
    pub selected_sheet: String,
    pub json_shape: TableImportJsonShape,
    pub preview_limit: usize,
    /// Tasks of a batch preparation in progress; `finish_batch` publishes them (TID:660-682).
    staged_batch: Vec<BatchImportTask>,
    counters: [u64; 5],
}

impl ImportWizard {
    /// `resetState` (TID:256-303) for a dialog opened with `prefill`; `config` is the target connection.
    pub fn new(prefill: TableImportPrefill, config: Option<&ConnectionConfig>) -> Self {
        let table = prefill.table.clone().filter(|t| !t.is_empty());
        let schema = prefill.schema.clone().filter(|s| !s.is_empty());
        let structure_db = config.and_then(structure_database_type);
        let target_schema = match config {
            Some(config) => metadata_schema_for_connection(config, &prefill.database, schema.as_deref()),
            None => schema.clone().unwrap_or_else(|| prefill.database.clone()),
        };
        Self {
            structure_db,
            target_schema,
            target_columns: Vec::new(),
            loaded_target_table_name: String::new(),
            existing_table_names: Vec::new(),
            selected_existing_table: table.clone().unwrap_or_default(),
            target_mode: if table.is_some() { TargetMode::Existing } else { TargetMode::Create },
            new_table_name: String::new(),
            selected_source: None,
            batch_tasks: Vec::new(),
            active_task_index: 0,
            source_format: TableImportSourceFormat::Csv,
            preview: None,
            column_mapping: HashMap::new(),
            column_data_types: HashMap::new(),
            dynamic_data_type_options: Vec::new(),
            loading_data_type_options: false,
            loading_existing_tables: false,
            loading_target: false,
            loading_preview: false,
            import_mode: TableImportMode::Append,
            batch_size: DEFAULT_BATCH_SIZE,
            running: false,
            error_message: String::new(),
            columns_timeout: false,
            step: WizardStep::Source,
            delimiter: ",".to_string(),
            text_encoding: TableImportTextEncoding::Auto,
            title_row: 1,
            data_start_row: 2,
            last_data_row: 0,
            trim_values: false,
            empty_string_as_null: default_empty_string_as_null(TableImportSourceFormat::Csv),
            selected_sheet: String::new(),
            json_shape: TableImportJsonShape::Auto,
            preview_limit: DEFAULT_PREVIEW_LIMIT,
            staged_batch: Vec::new(),
            counters: [0; 5],
            prefill: TableImportPrefill { schema, table, ..prefill },
        }
    }

    // ---- request ids ----

    /// Starts `load`: bumps its counter and sets the loading flag Vue's loader sets. The dialog runs the
    /// load and passes the returned id back to the matching `finish_*`.
    pub fn begin(&mut self, load: Load) -> u64 {
        let id = self.bump(load);
        match load {
            Load::Preview | Load::BatchEncoding => {
                self.loading_preview = true;
                self.clear_error();
            }
            Load::ExistingTables => {
                self.loading_existing_tables = true;
                self.clear_error();
            }
            Load::DataTypes => {
                if self.should_load_data_types() {
                    self.loading_data_type_options = true;
                } else {
                    self.dynamic_data_type_options.clear();
                    self.loading_data_type_options = false;
                }
            }
            Load::TargetColumns => {}
        }
        id
    }

    /// Whether `id` is the latest id handed out for `load`.
    pub fn is_current(&self, load: Load, id: u64) -> bool {
        self.counters[load.slot()] == id
    }

    /// Makes every answer in flight for `load` stale.
    pub fn invalidate(&mut self, load: Load) {
        self.bump(load);
    }

    fn bump(&mut self, load: Load) -> u64 {
        let counter = &mut self.counters[load.slot()];
        *counter += 1;
        *counter
    }

    fn clear_error(&mut self) {
        self.error_message.clear();
        self.columns_timeout = false;
    }

    fn set_error(&mut self, message: String) {
        self.error_message = message;
        self.columns_timeout = false;
    }

    fn prefill_table(&self) -> Option<&str> {
        self.prefill.table.as_deref().filter(|t| !t.is_empty())
    }

    fn structure_db_name(&self) -> Option<&'static str> {
        self.structure_db.map(|db| db.as_str())
    }

    // ---- computeds (TID:154-228) ----

    /// `isBatchImport` (TID:184).
    pub fn is_batch(&self) -> bool {
        self.target_mode == TargetMode::Create && self.batch_tasks.len() > 1
    }

    /// `targetTableName` (TID:159).
    pub fn target_table_name(&self) -> String {
        match self.target_mode {
            TargetMode::Create => self.new_table_name.trim().to_string(),
            TargetMode::Existing => self.selected_existing_table.clone(),
        }
    }

    /// `existingTargetMetadataReady` (TID:160).
    pub fn existing_target_metadata_ready(&self) -> bool {
        self.target_mode != TargetMode::Existing
            || (!self.loading_target
                && !self.selected_existing_table.is_empty()
                && self.loaded_target_table_name == self.selected_existing_table)
    }

    /// `hasExistingTarget` (TID:158): whether the "existing table" choice is offered.
    pub fn has_existing_target(&self) -> bool {
        self.prefill_table().is_some() || self.loading_existing_tables || !self.existing_table_names.is_empty()
    }

    /// `mappedColumns` (TID:162-174): the mapped columns in preview order.
    pub fn mapped_columns(&self) -> Vec<TableImportColumnMapping> {
        let Some(preview) = &self.preview else { return Vec::new() };
        preview
            .columns
            .iter()
            .filter_map(|source| {
                let target = self.column_mapping.get(source).cloned().unwrap_or_default();
                if target.is_empty() {
                    return None;
                }
                let target_data_type = (self.target_mode == TargetMode::Create)
                    .then(|| self.column_data_types.get(source).map(|t| t.trim().to_string()).unwrap_or_default());
                Some(TableImportColumnMapping {
                    source_column: source.clone(),
                    target_column: target,
                    target_data_type,
                })
            })
            .collect()
    }

    /// `mappingValidation` (TID:172).
    pub fn mapping_validation(&self) -> MappingValidation {
        validate_import_mappings(&self.mapped_columns())
    }

    /// `requiredUnmappedColumns` (TID:177-182).
    pub fn required_unmapped(&self) -> Vec<String> {
        let mapped: Vec<String> = self.mapped_columns().into_iter().map(|m| m.target_column).collect();
        required_import_target_columns(&self.target_columns, &mapped)
    }

    /// The existing-target mapping select: skip, then the target columns (`TableImportDialog.existingTarget`).
    pub fn mapping_options(&self) -> Vec<String> {
        std::iter::once(SKIP_VALUE.to_string()).chain(self.target_columns.iter().map(|c| c.name.clone())).collect()
    }

    fn task_mappings(&self, task: &BatchImportTask) -> Vec<TableImportColumnMapping> {
        task.preview
            .columns
            .iter()
            .filter_map(|source| {
                let target = task.column_mapping.get(source).cloned().unwrap_or_default();
                (!target.is_empty()).then(|| TableImportColumnMapping {
                    source_column: source.clone(),
                    target_column: target,
                    target_data_type: Some(
                        task.column_data_types.get(source).map(|t| t.trim().to_string()).unwrap_or_default(),
                    ),
                })
            })
            .collect()
    }

    fn batch_names_unique(&self) -> bool {
        let names: Vec<String> = self.batch_tasks.iter().map(|task| task.table_name.trim().to_lowercase()).collect();
        names.iter().collect::<HashSet<_>>().len() == names.len()
    }

    /// `canImport` (TID:185-194).
    pub fn can_import(&self) -> bool {
        if self.running || self.prefill.connection_id.is_empty() || !self.existing_target_metadata_ready() {
            return false;
        }
        if !self.is_batch() {
            return self.preview.is_some() && !self.target_table_name().is_empty() && self.mapping_validation().valid;
        }
        if !self.batch_names_unique() {
            return false;
        }
        self.batch_tasks
            .iter()
            .all(|task| !task.table_name.trim().is_empty() && validate_import_mappings(&self.task_mappings(task)).valid)
    }

    /// `canGoBack` (TID:195).
    pub fn can_go_back(&self) -> bool {
        self.step != WizardStep::Source && self.step != WizardStep::Execution && !self.running
    }

    /// `canGoNext` (TID:196-201).
    pub fn can_go_next(&self) -> bool {
        match self.step {
            WizardStep::Source => self.selected_source.is_some(),
            WizardStep::Options => {
                self.preview.is_some() && !self.target_table_name().is_empty() && self.existing_target_metadata_ready()
            }
            WizardStep::Mapping => self.existing_target_metadata_ready() && self.mapping_validation().valid,
            WizardStep::Review | WizardStep::Execution => false,
        }
    }

    /// `canOpenStep` (TID:741-748).
    pub fn can_open_step(&self, s: WizardStep) -> bool {
        if self.running || s == WizardStep::Execution {
            return false;
        }
        match s {
            WizardStep::Source => true,
            WizardStep::Options => self.selected_source.is_some(),
            WizardStep::Mapping => self.preview.is_some() && self.existing_target_metadata_ready(),
            WizardStep::Review => {
                self.preview.is_some() && self.existing_target_metadata_ready() && self.mapping_validation().valid
            }
            WizardStep::Execution => false,
        }
    }

    /// `dataTypeOptions` (TID:157): dynamic, then the static list, then the values in use.
    pub fn data_type_options(&self) -> Vec<String> {
        let fixed: Vec<String> = structure_data_type_options(self.structure_db).iter().map(|s| s.to_string()).collect();
        let in_use: Vec<String> = self
            .preview
            .as_ref()
            .map(|p| p.columns.iter().filter_map(|c| self.column_data_types.get(c).cloned()).collect())
            .unwrap_or_default();
        merge_type_options(&[&self.dynamic_data_type_options, &fixed, &in_use])
    }

    /// `targetLabel` (TID:206-209): connection / database / schema / table, empty pieces dropped.
    pub fn target_label(&self, connection_name: &str) -> String {
        let table = self.target_table_name();
        [connection_name, self.prefill.database.as_str(), self.prefill.schema.as_deref().unwrap_or(""), table.as_str()]
            .into_iter()
            .filter(|piece| !piece.is_empty())
            .collect::<Vec<_>>()
            .join(" / ")
    }

    // ---- parse options and requests ----

    fn parse_settings(&self) -> ParseSettings {
        ParseSettings {
            delimiter: self.delimiter.clone(),
            encoding: self.text_encoding,
            title_row: self.title_row,
            data_start_row: self.data_start_row,
            last_data_row: self.last_data_row,
            trim_values: self.trim_values,
            empty_string_as_null: self.empty_string_as_null,
            json_shape: self.json_shape,
        }
    }

    /// `taskParseOptions` (TID:342-356).
    fn task_parse_options(&self, format: TableImportSourceFormat, sheet: &str) -> TableImportParseOptions {
        build_parse_options(format, &self.parse_settings(), sheet, self.structure_db)
    }

    fn effective_preview_limit(&self) -> usize {
        if self.preview_limit == 0 {
            DEFAULT_PREVIEW_LIMIT
        } else {
            self.preview_limit
        }
    }

    fn effective_batch_size(&self) -> usize {
        if self.batch_size == 0 {
            DEFAULT_BATCH_SIZE
        } else {
            self.batch_size
        }
    }

    /// `importParseOptions` (TID:358-365): execution reuses the encoding the preview detected, but only
    /// from an exact preview, so a partial preview keeps `Auto`.
    pub fn import_parse_options(
        &self,
        format: TableImportSourceFormat,
        preview: &TableImportPreview,
        sheet: &str,
    ) -> TableImportParseOptions {
        let mut options = self.task_parse_options(format, sheet);
        if (format.is_delimited() || format == TableImportSourceFormat::Sql)
            && preview.total_rows_exact
            && options.encoding == Some(TableImportTextEncoding::Auto)
        {
            if let Some(effective) = preview.effective_encoding {
                options.encoding = Some(effective);
            }
        }
        options
    }

    /// `preparedImportSource` (TID:367-376).
    pub fn prepared_source(preview: &TableImportPreview) -> TableImportPreparedSource {
        TableImportPreparedSource {
            fingerprint: preview.source_fingerprint.clone(),
            columns: preview.columns.clone(),
            rows: preview.rows.clone(),
            total_rows: preview.total_rows,
            total_rows_exact: preview.total_rows_exact,
            effective_encoding: preview.effective_encoding,
        }
    }

    /// `previewSelectedImportFile` (TID:451-459): a server-side upload of an earlier preview is reused.
    pub fn preview_request(
        &self,
        path: &str,
        format: TableImportSourceFormat,
        sheet: &str,
    ) -> TableImportPreviewRequest {
        let uploaded = self.preview.as_ref().filter(|p| p.source_ref.as_deref().is_some_and(|r| !r.is_empty()));
        TableImportPreviewRequest {
            file_path: uploaded.map_or_else(|| path.to_string(), |p| p.file_path.clone()),
            source_ref: uploaded.and_then(|p| p.source_ref.clone()),
            source_format: Some(format),
            parse_options: self.task_parse_options(format, sheet),
            preview_limit: Some(self.effective_preview_limit()),
        }
    }

    /// A preview request for one batch source (TID:643-657, 1024-1029): `importPreviewInput` over the
    /// source's own earlier preview, not the wizard's shown one.
    pub fn source_preview_request(
        &self,
        path: &str,
        earlier: Option<&TableImportPreview>,
        format: TableImportSourceFormat,
        sheet: &str,
    ) -> TableImportPreviewRequest {
        let uploaded = earlier.filter(|p| p.source_ref.as_deref().is_some_and(|r| !r.is_empty()));
        TableImportPreviewRequest {
            file_path: uploaded.map_or_else(|| path.to_string(), |p| p.file_path.clone()),
            source_ref: uploaded.and_then(|p| p.source_ref.clone()),
            source_format: Some(format),
            parse_options: self.task_parse_options(format, sheet),
            preview_limit: Some(self.effective_preview_limit()),
        }
    }

    /// The `importTableFile` request of `startImport` (TID:818-836), or `None` when the import is not
    /// ready (or is a batch: use `batch_request`).
    pub fn single_request(&self, import_id: &str, date_time_format: Option<String>) -> Option<TableImportRequest> {
        if self.is_batch() || !self.can_import() {
            return None;
        }
        let preview = self.preview.as_ref()?;
        let table = self.target_table_name();
        if table.is_empty() {
            return None;
        }
        Some(TableImportRequest {
            import_id: import_id.to_string(),
            connection_id: self.prefill.connection_id.clone(),
            database: self.prefill.database.clone(),
            schema: self.target_schema.clone(),
            table,
            file_path: preview.file_path.clone(),
            source_ref: preview.source_ref.clone().filter(|r| !r.is_empty()),
            source_format: Some(self.source_format),
            // Execution parses the worksheet that produced the preview and the mappings.
            parse_options: self.import_parse_options(self.source_format, preview, &self.selected_sheet),
            mappings: self.mapped_columns(),
            mode: if self.target_mode == TargetMode::Create {
                TableImportMode::Append
            } else {
                self.import_mode.clone()
            },
            create_table: self.target_mode == TargetMode::Create,
            batch_size: self.effective_batch_size(),
            date_time_format,
            prepared_source: Some(Self::prepared_source(preview)),
            retain_source: false,
        })
    }

    /// The request of batch task `index` (TID:892-922), or the first error `startBatchImport` throws.
    pub fn batch_request(
        &self,
        index: usize,
        import_id: &str,
        date_time_format: Option<String>,
    ) -> Result<TableImportRequest, String> {
        if !self.batch_names_unique() {
            return Err("Target table names must be unique".to_string());
        }
        let task = self.batch_tasks.get(index).ok_or_else(|| "Target table name is required".to_string())?;
        let mappings = self.task_mappings(task);
        let validation = validate_import_mappings(&mappings);
        if task.table_name.trim().is_empty() || !validation.valid {
            return Err(validation
                .errors
                .first()
                .cloned()
                .unwrap_or_else(|| "Target table name is required".to_string()));
        }
        Ok(TableImportRequest {
            import_id: import_id.to_string(),
            connection_id: self.prefill.connection_id.clone(),
            database: self.prefill.database.clone(),
            schema: self.target_schema.clone(),
            table: task.table_name.clone(),
            file_path: task.preview.file_path.clone(),
            source_ref: task.preview.source_ref.clone().filter(|r| !r.is_empty()),
            source_format: Some(task.format),
            parse_options: self.import_parse_options(task.format, &task.preview, &task.sheet_name),
            mappings,
            mode: TableImportMode::Append,
            create_table: true,
            batch_size: self.effective_batch_size(),
            date_time_format,
            prepared_source: Some(Self::prepared_source(&task.preview)),
            retain_source: true,
        })
    }

    // ---- mapping helpers (TID:394-412) ----

    /// `applyAutoMapping` (TID:394-402).
    fn apply_auto_mapping(&mut self) {
        let Some(preview) = &self.preview else { return };
        if self.target_mode == TargetMode::Create {
            self.column_mapping = preview.columns.iter().map(|c| (c.clone(), c.clone())).collect();
            return;
        }
        let targets: Vec<String> = self.target_columns.iter().map(|c| c.name.clone()).collect();
        self.column_mapping = auto_map_import_columns(&preview.columns, &targets).into_iter().collect();
    }

    /// `applySuggestedColumnDataTypes` (TID:404-412): an existing non-blank type is kept.
    fn apply_suggested_data_types(&mut self) {
        let Some(preview) = &self.preview else {
            self.column_data_types.clear();
            return;
        };
        if self.target_mode != TargetMode::Create {
            self.column_data_types.clear();
            return;
        }
        let suggested: HashMap<String, String> =
            suggest_import_target_data_types(&preview.columns, &preview.rows, self.structure_db_name())
                .into_iter()
                .collect();
        let previous = std::mem::take(&mut self.column_data_types);
        self.column_data_types = preview
            .columns
            .iter()
            .map(|column| {
                let kept = previous.get(column).filter(|t| !t.trim().is_empty()).cloned();
                let value = kept
                    .or_else(|| suggested.get(column).filter(|t| !t.is_empty()).cloned())
                    .unwrap_or_else(|| "TEXT".to_string());
                (column.clone(), value)
            })
            .collect();
    }

    // ---- loads ----

    /// `previewLoad` result (TID:564-587): dropped unless `id` is the latest preview request.
    pub fn finish_preview(&mut self, id: u64, result: Result<TableImportPreview, String>) {
        if !self.is_current(Load::Preview, id) {
            return;
        }
        match result {
            Ok(preview) => {
                if self.source_format == TableImportSourceFormat::Excel && self.selected_sheet.is_empty() {
                    if let Some(first) = preview.sheets.first() {
                        self.selected_sheet = first.clone();
                    }
                }
                self.preview = Some(preview);
                self.apply_auto_mapping();
                self.apply_suggested_data_types();
            }
            Err(message) => {
                self.preview = None;
                self.column_mapping.clear();
                self.column_data_types.clear();
                self.set_error(message);
            }
        }
        self.loading_preview = false;
    }

    /// The guard of `schedulePreviewReload` (TID:995): batch tasks own their previews, and a reload
    /// would overwrite their saved configuration.
    pub fn should_schedule_preview_reload(&self) -> bool {
        !(self.is_batch()
            || self.preview.is_none()
            || self.selected_source.is_none()
            || self.loading_preview
            || self.running)
    }

    /// A batch re-previews its sources on a parse-option change (safer than Vue, which reloads a batch
    /// for the encoding only, `TID:995`): not while a run or another load goes.
    pub fn should_schedule_batch_reload(&self) -> bool {
        self.is_batch() && !self.running && !self.loading_preview
    }

    /// `schedulePreviewReloadAfterEncodingChange` (TID:1002-1013). A single-source change makes the
    /// preview request in flight stale at once.
    pub fn on_encoding_changed(&mut self) -> EncodingReload {
        if self.is_batch() {
            return if self.running { EncodingReload::None } else { EncodingReload::Batch };
        }
        if self.selected_source.is_none() || self.running {
            return EncodingReload::None;
        }
        self.invalidate(Load::Preview);
        EncodingReload::Single
    }

    /// The guard of `loadExistingTables` (TID:500), fired by entering the options step (TID:1063).
    pub fn should_load_existing_tables(&self) -> bool {
        self.step == WizardStep::Options
            && !(self.prefill_table().is_some()
                || self.loading_existing_tables
                || !self.existing_table_names.is_empty()
                || self.prefill.connection_id.is_empty()
                || self.prefill.database.is_empty())
    }

    pub fn finish_existing_tables(&mut self, id: u64, result: Result<Vec<String>, String>) {
        if !self.is_current(Load::ExistingTables, id) {
            return;
        }
        match result {
            Ok(names) => self.existing_table_names = names,
            Err(message) => {
                self.existing_table_names.clear();
                self.set_error(message);
            }
        }
        self.loading_existing_tables = false;
    }

    /// `loadTargetColumns` start (TID:519-534): `None` means there is nothing to load and the target
    /// state is cleared; otherwise the id and table to load, with the state cleared and loading set.
    pub fn begin_target_columns(&mut self) -> Option<(u64, String)> {
        let table = self.selected_existing_table.clone();
        if self.target_mode != TargetMode::Existing
            || self.prefill.connection_id.is_empty()
            || self.prefill.database.is_empty()
            || table.is_empty()
        {
            self.invalidate(Load::TargetColumns);
            self.target_columns.clear();
            self.loaded_target_table_name.clear();
            self.column_mapping.clear();
            self.loading_target = false;
            return None;
        }
        let id = self.bump(Load::TargetColumns);
        self.target_columns.clear();
        self.loaded_target_table_name.clear();
        self.column_mapping.clear();
        self.loading_target = true;
        self.clear_error();
        Some((id, table))
    }

    /// `loadTargetColumns` result (TID:535-551): an older table's answer changes nothing.
    pub fn finish_target_columns(
        &mut self,
        id: u64,
        table: &str,
        result: Result<Vec<ColumnInfo>, (ColumnsError, String)>,
    ) {
        if !self.is_current(Load::TargetColumns, id) {
            return;
        }
        match result {
            Ok(columns) => {
                self.target_columns = columns;
                self.loaded_target_table_name = table.to_string();
                self.apply_auto_mapping();
            }
            Err((kind, message)) => {
                self.target_columns.clear();
                self.loaded_target_table_name.clear();
                self.column_mapping.clear();
                match kind {
                    ColumnsError::Timeout => {
                        self.error_message.clear();
                        self.columns_timeout = true;
                    }
                    ColumnsError::Failed => self.set_error(message),
                }
            }
        }
        self.loading_target = false;
    }

    /// The guard of `loadDataTypeOptions` (TID:473-479): only a create target lists the server's types.
    pub fn should_load_data_types(&self) -> bool {
        !self.prefill.connection_id.is_empty()
            && !self.prefill.database.is_empty()
            && self.target_mode == TargetMode::Create
    }

    pub fn finish_data_types(&mut self, id: u64, result: Result<Vec<String>, String>) {
        if !self.is_current(Load::DataTypes, id) {
            return;
        }
        self.dynamic_data_type_options = match result {
            Ok(options) => merge_type_options(&[&options]),
            Err(_) => Vec::new(),
        };
        self.loading_data_type_options = false;
    }

    // ---- transitions ----

    /// The `targetMode` watcher (TID:1068-1083); returns the loads the dialog must start. Setting the
    /// current mode again changes nothing.
    pub fn set_target_mode(&mut self, mode: TargetMode) -> Vec<Load> {
        if self.target_mode == mode {
            return Vec::new();
        }
        self.target_mode = mode;
        match mode {
            TargetMode::Existing => {
                self.column_data_types.clear();
                self.dynamic_data_type_options.clear();
                self.invalidate(Load::DataTypes);
                self.loading_data_type_options = false;
                vec![Load::TargetColumns]
            }
            TargetMode::Create => {
                self.invalidate(Load::TargetColumns);
                self.target_columns.clear();
                self.loaded_target_table_name.clear();
                self.loading_target = false;
                self.import_mode = TableImportMode::Append;
                self.apply_auto_mapping();
                self.apply_suggested_data_types();
                self.save_active_batch_task();
                vec![Load::DataTypes]
            }
        }
    }

    /// The `selectedExistingTable` watcher (TID:1084-1086): `true` means load that table's columns.
    pub fn select_existing_table(&mut self, table: &str) -> bool {
        if self.selected_existing_table == table {
            return false;
        }
        self.selected_existing_table = table.to_string();
        self.target_mode == TargetMode::Existing
    }

    /// `updateMapping` (TID:716-721); the batch task keeps the edit (TID:1066).
    pub fn update_mapping(&mut self, source: &str, value: &str) {
        let target = if value == SKIP_VALUE { "" } else { value };
        self.column_mapping.insert(source.to_string(), target.to_string());
        self.save_active_batch_task();
    }

    /// `updateColumnDataType` (TID:722-727).
    pub fn update_data_type(&mut self, source: &str, value: &str) {
        self.column_data_types.insert(source.to_string(), value.to_string());
        self.save_active_batch_task();
    }

    /// The batch-size input (`v-model.number`, `TID:1500`): the request sends `Math.max(1, Number(x) || 500)`,
    /// so an empty, zero or unparseable text is stored as 0 (which sends the default).
    pub fn set_batch_size_text(&mut self, text: &str) {
        self.batch_size = text.trim().parse::<usize>().unwrap_or(0);
    }

    /// The mode select (`TID:1487-1498`), offered for an existing target only.
    pub fn set_import_mode(&mut self, truncate: bool) {
        if self.target_mode == TargetMode::Existing {
            self.import_mode = if truncate { TableImportMode::Truncate } else { TableImportMode::Append };
        }
    }

    /// `importMode === 'truncate'` (`TID:1531`).
    pub fn is_truncate(&self) -> bool {
        matches!(self.import_mode, TableImportMode::Truncate)
    }

    /// The new-table-name input; the batch task keeps the edit.
    pub fn set_new_table_name(&mut self, name: &str) {
        self.new_table_name = name.to_string();
        self.save_active_batch_task();
    }

    /// `assignSelectedSource` (TID:589-606). It also makes a preview request in flight stale, which Vue
    /// leaves to chance.
    pub fn assign_source(&mut self, path: &str) {
        self.batch_tasks.clear();
        self.selected_source = Some(path.to_string());
        self.preview = None;
        self.column_mapping.clear();
        self.column_data_types.clear();
        self.clear_error();
        self.source_format = detect_format(path);
        self.empty_string_as_null = default_empty_string_as_null(self.source_format);
        if self.new_table_name.trim().is_empty() {
            self.new_table_name = suggested_table_name(path);
        }
        self.delimiter =
            if self.source_format == TableImportSourceFormat::Tsv { "\\t".to_string() } else { ",".to_string() };
        self.selected_sheet.clear();
        self.invalidate(Load::Preview);
        self.step = WizardStep::Options;
    }

    /// `goNext` needs a preview first on the options step (TID:778-784): the dialog loads it, then calls
    /// `go_next` once a preview exists.
    pub fn go_next_needs_preview(&self) -> bool {
        self.step == WizardStep::Options && self.preview.is_none()
    }

    pub fn go_next(&mut self) {
        self.step = self.step.next();
    }

    pub fn go_back(&mut self) {
        self.step = self.step.previous();
    }

    /// A step click (TID:741): ignored unless the step can be opened.
    pub fn open_step(&mut self, s: WizardStep) {
        if self.can_open_step(s) {
            self.step = s;
        }
    }

    // ---- batch (TID:608-683) ----

    /// `emptyStringAsNull` for a batch of sources (TID:637): the shared format's default, else `true`.
    pub fn batch_empty_string_default(formats: &[TableImportSourceFormat]) -> bool {
        match formats.first() {
            Some(first) if formats.iter().all(|format| format == first) => default_empty_string_as_null(*first),
            _ => true,
        }
    }

    /// The `(sheet, effective sheet)` pairs of one source (TID:644-646): every Excel sheet, or one blank
    /// pair; the first sheet is the one the first preview already read, so its effective name is blank.
    pub fn batch_task_sheets(format: TableImportSourceFormat, first: &TableImportPreview) -> Vec<(String, String)> {
        if format == TableImportSourceFormat::Excel && !first.sheets.is_empty() {
            first
                .sheets
                .iter()
                .map(|sheet| (sheet.clone(), if sheet == &first.sheets[0] { String::new() } else { sheet.clone() }))
                .collect()
        } else {
            vec![(String::new(), String::new())]
        }
    }

    /// Starts preparing a batch (TID:630-640): the shared `emptyStringAsNull` default and the loading flag.
    pub fn begin_batch_prepare(&mut self, formats: &[TableImportSourceFormat]) {
        self.loading_preview = true;
        self.clear_error();
        self.staged_batch.clear();
        self.empty_string_as_null = Self::batch_empty_string_default(formats);
    }

    /// One prepared task (TID:662-675). `sheet` is the Excel sheet the task came from, `effective_sheet`
    /// the sheet execution must name.
    pub fn push_batch_task(
        &mut self,
        source: &str,
        format: TableImportSourceFormat,
        sheet: &str,
        effective_sheet: &str,
        preview: TableImportPreview,
        used: &mut HashSet<String>,
    ) {
        let source_name = source_display_name(source);
        let table_base =
            if sheet.is_empty() { source_name } else { format!("{}_{sheet}", suggested_table_name(&source_name)) };
        let column_mapping = preview.columns.iter().map(|c| (c.clone(), c.clone())).collect();
        let column_data_types =
            suggest_import_target_data_types(&preview.columns, &preview.rows, self.structure_db_name())
                .into_iter()
                .collect();
        self.staged_batch.push(BatchImportTask {
            id: uuid::Uuid::new_v4().to_string(),
            source: source.to_string(),
            format,
            sheet_name: effective_sheet.to_string(),
            table_name: unique_table_name(&table_base, used),
            preview,
            column_mapping,
            column_data_types,
            status: BatchTaskStatus::Pending,
            rows_imported: 0,
            error: None,
        });
    }

    /// The end of `prepareBatchSources` (TID:676-690): publish the staged tasks and open the options step,
    /// or clear them and show the error.
    pub fn finish_batch(&mut self, result: Result<(), String>) {
        match result {
            Ok(()) => {
                self.batch_tasks = std::mem::take(&mut self.staged_batch);
                if !self.batch_tasks.is_empty() {
                    self.activate_batch_task(0);
                    self.step = WizardStep::Options;
                }
            }
            Err(message) => {
                self.staged_batch.clear();
                self.batch_tasks.clear();
                self.set_error(message);
            }
        }
        self.loading_preview = false;
    }

    /// `activateBatchTask` (TID:608-619): ignored while running.
    pub fn activate_batch_task(&mut self, index: usize) {
        if self.running {
            return;
        }
        let Some(task) = self.batch_tasks.get(index) else { return };
        let (source, format, sheet, name, preview) =
            (task.source.clone(), task.format, task.sheet_name.clone(), task.table_name.clone(), task.preview.clone());
        let (mapping, types) = (task.column_mapping.clone(), task.column_data_types.clone());
        self.active_task_index = index;
        self.selected_source = Some(source);
        self.source_format = format;
        self.selected_sheet = sheet;
        self.new_table_name = name;
        self.preview = Some(preview);
        self.column_mapping = mapping;
        self.column_data_types = types;
    }

    /// `saveActiveBatchTask` (TID:621-628): the active task keeps the table name and the mapping edits.
    pub fn save_active_batch_task(&mut self) {
        if !self.is_batch() {
            return;
        }
        let Some(task) = self.batch_tasks.get_mut(self.active_task_index) else { return };
        task.table_name = self.new_table_name.trim().to_string();
        task.column_mapping = self.column_mapping.clone();
        task.column_data_types = self.column_data_types.clone();
    }

    /// One task's preview after an encoding change (TID:1022-1036): dropped unless `id` is current.
    pub fn apply_batch_encoding_preview(&mut self, id: u64, index: usize, preview: TableImportPreview) -> bool {
        if !self.is_current(Load::BatchEncoding, id) {
            return false;
        }
        let structure = self.structure_db_name();
        let Some(task) = self.batch_tasks.get_mut(index) else { return false };
        task.column_mapping = preview.columns.iter().map(|c| (c.clone(), c.clone())).collect();
        task.column_data_types =
            suggest_import_target_data_types(&preview.columns, &preview.rows, structure).into_iter().collect();
        task.preview = preview;
        true
    }

    /// The end of `reloadBatchPreviewsForEncoding` (TID:1037-1048): re-show the active task, or fail.
    pub fn finish_batch_encoding(&mut self, id: u64, result: Result<(), String>) {
        if !self.is_current(Load::BatchEncoding, id) {
            return;
        }
        match result {
            Ok(()) => self.activate_batch_task(self.active_task_index),
            Err(message) => {
                self.preview = None;
                self.set_error(message);
            }
        }
        self.loading_preview = false;
    }

    /// `task.status = "running"` (TID:872-874): the task being imported becomes the active one.
    pub fn start_batch_task(&mut self, index: usize) {
        if let Some(task) = self.batch_tasks.get_mut(index) {
            task.status = BatchTaskStatus::Running;
            self.active_task_index = index;
        }
    }

    /// `task.rowsImported = progress.rowsImported` (TID:924).
    pub fn set_batch_task_rows(&mut self, index: usize, rows: usize) {
        if let Some(task) = self.batch_tasks.get_mut(index) {
            task.rows_imported = rows;
        }
    }

    /// A finished task (TID:941-942).
    pub fn finish_batch_task(&mut self, index: usize, rows: usize) {
        if let Some(task) = self.batch_tasks.get_mut(index) {
            task.status = BatchTaskStatus::Done;
            task.rows_imported = rows;
        }
    }

    /// The failure branch of `startBatchImport` (TID:953-960): the active task ends Error, or Cancelled
    /// when the progress said so; the message is the run's error.
    pub fn fail_active_batch_task(&mut self, cancelled: bool, message: &str) {
        if let Some(task) = self.batch_tasks.get_mut(self.active_task_index) {
            task.status = if cancelled { BatchTaskStatus::Cancelled } else { BatchTaskStatus::Error };
            task.error = Some(message.to_string());
        }
        self.set_error(message.to_string());
    }

    /// The failure branch of `startImport` (TID:850): the run's error is also shown above the progress.
    pub fn fail_import(&mut self, message: &str) {
        self.set_error(message.to_string());
    }
}

// ---------------------------------------------------------------------------------------------
// The run (TID:795-976, 1088-1094)
// ---------------------------------------------------------------------------------------------

/// The execution step's state: `running`, `cancelling`, `importId`, `progress`, `errorMessage`,
/// `progressPercentFloor` and `liveElapsedMs`. The dialog's 100 ms clock writes `live_elapsed_ms`
/// (`refreshImportElapsedClock`) before it calls a `finish_*` that reads it.
#[derive(Clone, Debug, Default)]
pub struct ImportRun {
    pub running: bool,
    pub cancelling: bool,
    pub import_id: String,
    pub progress: Option<ImportProgressView>,
    pub error: String,
    pub percent_floor: u8,
    pub live_elapsed_ms: u64,
}

impl ImportRun {
    /// The start of `startImport` / `startBatchImport` (TID:798-815, 870-882).
    pub fn begin(&mut self, import_id: String, total_rows: usize, exact: bool, total_bytes: u64) {
        self.running = true;
        self.percent_floor = 0;
        self.cancelling = false;
        self.error.clear();
        self.live_elapsed_ms = 0;
        self.progress = Some(ImportProgressView {
            status: Some(TableImportStatus::Running),
            phase: Some(TableImportPhase::Preparing),
            rows_imported: 0,
            total_rows,
            total_rows_exact: Some(exact),
            bytes_read: Some(0),
            total_bytes: Some(total_bytes),
            elapsed_ms: Some(0),
            error: None,
        });
        self.import_id = import_id;
    }

    /// The `rawProgressPercent` watcher (TID:1088-1094): the shown percent never drops while running.
    fn update_floor(&mut self) {
        match self.progress.as_ref().and_then(|p| p.status) {
            Some(TableImportStatus::Running) => {
                self.percent_floor = self.percent_floor.max(import_progress_percent(self.progress.as_ref()))
            }
            Some(TableImportStatus::Done) => self.percent_floor = 100,
            _ => {}
        }
    }

    fn end(&mut self) {
        self.running = false;
        self.cancelling = false;
    }

    /// A progress event of a single import (TID:838).
    pub fn apply(&mut self, p: &TableImportProgress) {
        self.progress = Some(ImportProgressView::from(p));
        self.update_floor();
    }

    /// A progress event of batch task `index` (TID:923-939): a task's `Done` between files reads as
    /// `Running` / `Preparing`, and the totals are the batch's.
    #[allow(clippy::too_many_arguments)]
    pub fn apply_batch(
        &mut self,
        p: &TableImportProgress,
        has_remaining: bool,
        completed_rows: usize,
        completed_bytes: u64,
        total_rows: usize,
        total_exact: bool,
        total_bytes: u64,
    ) {
        let between_files = p.status == TableImportStatus::Done && has_remaining;
        self.progress = Some(ImportProgressView {
            status: Some(if between_files { TableImportStatus::Running } else { p.status }),
            phase: Some(if between_files { TableImportPhase::Preparing } else { p.phase }),
            rows_imported: completed_rows + p.rows_imported,
            total_rows,
            total_rows_exact: Some(total_exact),
            bytes_read: Some(completed_bytes + p.bytes_read),
            total_bytes: Some(total_bytes),
            elapsed_ms: Some(u128::from(self.live_elapsed_ms)),
            error: p.error.clone(),
        });
        self.update_floor();
    }

    /// The single import's summary (TID:841), then `finally` (TID:869-873).
    pub fn finish_done(&mut self, summary: &TableImportSummary) {
        self.progress = Some(ImportProgressView {
            status: Some(TableImportStatus::Done),
            rows_imported: summary.rows_imported,
            total_rows: summary.total_rows,
            elapsed_ms: Some(summary.elapsed_ms),
            ..Default::default()
        });
        self.update_floor();
        self.end();
    }

    /// The batch's end (TID:948), then `finally`.
    pub fn finish_batch_done(&mut self, completed_rows: usize, total_bytes: u64) {
        self.progress = Some(ImportProgressView {
            status: Some(TableImportStatus::Done),
            phase: Some(TableImportPhase::Done),
            rows_imported: completed_rows,
            total_rows: completed_rows,
            total_rows_exact: Some(true),
            bytes_read: Some(total_bytes),
            total_bytes: Some(total_bytes),
            elapsed_ms: Some(u128::from(self.live_elapsed_ms)),
            error: None,
        });
        self.update_floor();
        self.end();
    }

    /// The catch of `startImport` / `startBatchImport` (TID:849-859, 953-968), then `finally`: a run the
    /// backend reported cancelled stays `Cancelled`.
    pub fn fail(&mut self, message: String, fallback_total: usize) {
        let previous = self.progress.take().unwrap_or_default();
        let status = if previous.status == Some(TableImportStatus::Cancelled) {
            TableImportStatus::Cancelled
        } else {
            TableImportStatus::Error
        };
        self.progress = Some(ImportProgressView {
            status: Some(status),
            rows_imported: previous.rows_imported,
            total_rows: if previous.status.is_some() { previous.total_rows } else { fallback_total },
            elapsed_ms: Some(previous.elapsed_ms.unwrap_or(u128::from(self.live_elapsed_ms))),
            error: Some(message.clone()),
            ..Default::default()
        });
        self.error = message;
        self.end();
    }

    /// `cancelImport` (TID:987-991): the id to cancel, or `None` before any run started.
    pub fn request_cancel(&mut self) -> Option<String> {
        if self.import_id.is_empty() {
            return None;
        }
        self.cancelling = true;
        Some(self.import_id.clone())
    }

    /// `progressPercent` (TID:196-198): the raw percent, never below the floor.
    pub fn percent(&self) -> u8 {
        import_progress_percent(self.progress.as_ref()).max(self.percent_floor)
    }

    /// `terminalStatus` (TID:222).
    pub fn is_terminal(&self) -> bool {
        matches!(
            self.progress.as_ref().and_then(|p| p.status),
            Some(TableImportStatus::Done | TableImportStatus::Error | TableImportStatus::Cancelled)
        )
    }

    /// `displayedElapsedMs` (TID:223).
    pub fn displayed_elapsed_ms(&self) -> f64 {
        resolve_import_elapsed(
            self.live_elapsed_ms as f64,
            self.progress.as_ref().and_then(|p| p.elapsed_ms).map(|ms| ms as f64),
            self.is_terminal(),
        )
    }

    /// `progressLabelKey` (TID:225-228): the status once terminal, else the phase.
    pub fn progress_label_key(&self) -> String {
        let progress = self.progress.as_ref();
        if self.is_terminal() {
            let status = match progress.and_then(|p| p.status) {
                Some(TableImportStatus::Done) => "done",
                Some(TableImportStatus::Error) => "error",
                Some(TableImportStatus::Cancelled) => "cancelled",
                _ => "idle",
            };
            return format!("tableImport.status_{status}");
        }
        let phase = match progress.and_then(|p| p.phase) {
            Some(TableImportPhase::Preparing) => "preparing",
            Some(TableImportPhase::DetectingEncoding) => "detectingEncoding",
            Some(TableImportPhase::Reading) => "reading",
            Some(TableImportPhase::Finalizing) => "finalizing",
            Some(TableImportPhase::Done) => "done",
            Some(TableImportPhase::Writing) | None => "writing",
        };
        format!("tableImport.phase_{phase}")
    }

    /// The execution step's rows text (TID:1553): `rows / total` when the total is exact and known,
    /// else `rows` and "rows imported".
    pub fn rows_text_exact(&self) -> bool {
        self.progress.as_ref().is_some_and(|p| p.total_rows_exact != Some(false) && p.total_rows > 0)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn config(db_type: &str) -> ConnectionConfig {
        serde_json::from_value(json!({ "id": "c", "name": "n", "host": "", "port": 0, "username": "", "password": "", "db_type": db_type })).unwrap()
    }

    fn preview(columns: &[&str], rows: Vec<Vec<Value>>) -> TableImportPreview {
        TableImportPreview {
            file_name: "rows.csv".into(),
            file_path: "/tmp/rows.csv".into(),
            source_ref: None,
            file_type: "csv".into(),
            size_bytes: 24,
            columns: columns.iter().map(|c| c.to_string()).collect(),
            total_rows: rows.len(),
            rows,
            total_rows_exact: true,
            source_fingerprint: "fp".into(),
            effective_encoding: None,
            sheets: Vec::new(),
        }
    }

    fn column(name: &str, nullable: bool) -> ColumnInfo {
        serde_json::from_value(json!({
            "name": name, "data_type": "TEXT", "is_nullable": nullable, "column_default": null,
            "is_primary_key": false, "extra": null, "comment": null,
            "numeric_precision": null, "numeric_scale": null, "character_maximum_length": null
        }))
        .unwrap()
    }

    fn prefill(table: Option<&str>) -> TableImportPrefill {
        TableImportPrefill {
            connection_id: "connection-1".into(),
            database: "main".into(),
            schema: Some("main".into()),
            table: table.map(str::to_string),
        }
    }

    fn wizard(table: Option<&str>) -> ImportWizard {
        ImportWizard::new(prefill(table), Some(&config("sqlite")))
    }

    fn progress(status: TableImportStatus, phase: TableImportPhase, rows: usize, total: usize) -> TableImportProgress {
        TableImportProgress {
            import_id: "i".into(),
            status,
            phase,
            rows_imported: rows,
            total_rows: total,
            total_rows_exact: true,
            bytes_read: 0,
            total_bytes: 0,
            elapsed_ms: 5,
            error: None,
        }
    }

    fn view(
        status: TableImportStatus,
        phase: Option<TableImportPhase>,
        rows: usize,
        total: usize,
        exact: Option<bool>,
        bytes: Option<u64>,
        total_bytes: Option<u64>,
    ) -> ImportProgressView {
        ImportProgressView {
            status: Some(status),
            phase,
            rows_imported: rows,
            total_rows: total,
            total_rows_exact: exact,
            bytes_read: bytes,
            total_bytes,
            elapsed_ms: None,
            error: None,
        }
    }

    /// A wizard past the source step with a two-column preview (`id`, `name`).
    fn wizard_with_preview(table: Option<&str>) -> ImportWizard {
        let mut w = wizard(table);
        w.assign_source("/tmp/rows.csv");
        let id = w.begin(Load::Preview);
        w.finish_preview(id, Ok(preview(&["id", "name"], vec![vec![json!(1), json!("Alice")]])));
        w
    }

    // ---- TIS ports ----

    #[test]
    fn excel_keeps_empty_strings_by_default() {
        assert!(!default_empty_string_as_null(TableImportSourceFormat::Excel));
        for format in [
            TableImportSourceFormat::Csv,
            TableImportSourceFormat::Tsv,
            TableImportSourceFormat::Delimited,
            TableImportSourceFormat::Json,
        ] {
            assert!(default_empty_string_as_null(format));
        }
    }

    #[test]
    fn formats_elapsed_for_progress_and_summaries() {
        assert_eq!(format_import_elapsed(0.0), "0 ms");
        assert_eq!(format_import_elapsed(999.0), "999 ms");
        assert_eq!(format_import_elapsed(1_250.0), "1.3 s");
        assert_eq!(format_import_elapsed(61_000.0), "1m 1s");
        assert_eq!(format_import_elapsed(f64::NAN), "0 ms");
        assert_eq!(format_import_elapsed(-5.0), "0 ms");
    }

    #[test]
    fn backend_elapsed_is_terminal_truth() {
        assert_eq!(resolve_import_elapsed(1_500.0, Some(1_000.0), false), 1_500.0);
        assert_eq!(resolve_import_elapsed(1_500.0, Some(2_000.0), false), 2_000.0);
        assert_eq!(resolve_import_elapsed(2_500.0, Some(2_000.0), true), 2_000.0);
        assert_eq!(resolve_import_elapsed(2_500.0, None, true), 2_500.0);
    }

    #[test]
    fn byte_progress_for_unknown_totals_and_100_reserved_for_done() {
        use TableImportPhase::{DetectingEncoding, Finalizing, Reading, Writing};
        use TableImportStatus::{Done, Running};
        let running = |phase, rows, total, exact, bytes, total_bytes| {
            view(Running, phase, rows, total, Some(exact), Some(bytes), Some(total_bytes))
        };
        assert_eq!(import_progress_percent(Some(&running(None, 500, 0, false, 50, 100))), 50);
        assert_eq!(import_progress_percent(Some(&running(None, 1000, 0, false, 100, 100))), 99);
        assert_eq!(import_progress_percent(Some(&view(Done, None, 1000, 1000, Some(true), None, None))), 100);
        assert_eq!(import_progress_percent(Some(&running(Some(DetectingEncoding), 0, 1000, true, 100, 100))), 10);
        assert_eq!(import_progress_percent(Some(&running(Some(Reading), 0, 0, false, 0, 100))), 0);
        assert_eq!(import_progress_percent(Some(&running(Some(Writing), 500, 1000, true, 50, 100))), 55);
        assert_eq!(import_progress_percent(Some(&running(Some(Finalizing), 1000, 1000, true, 100, 100))), 99);
        assert_eq!(import_progress_percent(None), 0);
    }

    #[test]
    fn auto_maps_exact_and_normalized_names() {
        let sources: Vec<String> = ["id", "user name", "ignored"].iter().map(|s| s.to_string()).collect();
        let targets: Vec<String> = ["id", "user_name"].iter().map(|s| s.to_string()).collect();
        assert_eq!(
            auto_map_import_columns(&sources, &targets),
            vec![
                ("id".to_string(), "id".to_string()),
                ("user name".to_string(), "user_name".to_string()),
                ("ignored".to_string(), String::new())
            ]
        );
        assert_eq!(normalize_import_column_name("  User__Name-x  "), "user name x");
        assert_eq!(normalize_import_column_name("_a"), " a");
    }

    fn mapping(source: &str, target: &str, data_type: Option<&str>) -> TableImportColumnMapping {
        TableImportColumnMapping {
            source_column: source.into(),
            target_column: target.into(),
            target_data_type: data_type.map(str::to_string),
        }
    }

    #[test]
    fn rejects_empty_and_duplicate_targets() {
        let empty = validate_import_mappings(&[]);
        assert!(!empty.valid);
        assert_eq!(empty.errors, vec!["No columns mapped for import".to_string()]);
        assert!(empty.duplicate_targets.is_empty());

        let result = validate_import_mappings(&[mapping("a", "name", None), mapping("b", "NAME", None)]);
        assert!(!result.valid);
        assert_eq!(result.duplicate_targets, vec!["NAME".to_string()]);
        assert!(result.errors[0].contains("Target column mapped more than once"));
    }

    #[test]
    fn rejects_empty_create_table_type() {
        let result = validate_import_mappings(&[mapping("code", "code", Some(""))]);
        assert!(!result.valid);
        assert_eq!(result.errors, vec!["Target data type cannot be empty: code".to_string()]);
    }

    #[test]
    fn detects_unmapped_required_columns() {
        let mut id = column("id", false);
        id.extra = Some("auto_increment".into());
        let name = column("name", false);
        let mut created = column("created_at", false);
        created.column_default = Some("CURRENT_TIMESTAMP".into());
        assert_eq!(required_import_target_columns(&[id, name, created], &["id".to_string()]), vec!["name".to_string()]);
    }

    #[test]
    fn wizard_steps_are_bounded() {
        assert_eq!(WizardStep::Source.next(), WizardStep::Options);
        assert_eq!(WizardStep::Execution.next(), WizardStep::Execution);
        assert_eq!(WizardStep::Review.previous(), WizardStep::Mapping);
        assert_eq!(WizardStep::Source.previous(), WizardStep::Source);
        assert_eq!(WizardStep::Mapping.index(), 2);
        assert_eq!(WizardStep::Review.label_key(), "tableImport.stepReview");
    }

    fn settings(encoding: TableImportTextEncoding) -> ParseSettings {
        ParseSettings {
            delimiter: ",".into(),
            encoding,
            title_row: 1,
            data_start_row: 2,
            last_data_row: 0,
            trim_values: false,
            empty_string_as_null: true,
            json_shape: TableImportJsonShape::Auto,
        }
    }

    #[test]
    fn excel_sheet_kept_in_parse_options() {
        let s = settings(TableImportTextEncoding::Auto);
        assert_eq!(
            build_parse_options(TableImportSourceFormat::Excel, &s, "Second", None).sheet_name.as_deref(),
            Some("Second")
        );
        assert_eq!(build_parse_options(TableImportSourceFormat::Csv, &s, "Second", None).sheet_name, None);
        assert_eq!(build_parse_options(TableImportSourceFormat::Excel, &s, "", None).sheet_name, None);
    }

    #[test]
    fn sql_sources_carry_encoding_and_dialect() {
        let s = settings(TableImportTextEncoding::Gbk);
        let mysql = Some(DatabaseType::Mysql);
        let sql = build_parse_options(TableImportSourceFormat::Sql, &s, "", mysql);
        assert_eq!(sql.encoding, Some(TableImportTextEncoding::Gbk));
        assert_eq!(sql.sql_dialect, Some(DatabaseType::Mysql));
        let delimited = build_parse_options(TableImportSourceFormat::Delimited, &s, "", mysql);
        assert_eq!(delimited.encoding, Some(TableImportTextEncoding::Gbk));
        assert_eq!(delimited.sql_dialect, None);
        assert_eq!(build_parse_options(TableImportSourceFormat::Excel, &s, "", mysql).encoding, None);
        assert_eq!(
            build_parse_options(TableImportSourceFormat::Json, &s, "", mysql).json_shape,
            Some(TableImportJsonShape::Auto)
        );
        assert_eq!(build_parse_options(TableImportSourceFormat::Csv, &s, "", mysql).json_shape, None);
    }

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn suggests_types_from_preview_rows() {
        let rows = vec![
            vec![json!("1001"), json!("00123"), json!("12.5"), json!("2026-07-07 08:15:00")],
            vec![json!("1002"), json!("00456"), json!("13.75"), json!("2026-07-07 09:15:00")],
        ];
        let result =
            suggest_import_target_data_types(&strings(&["id", "code", "amount", "created_at"]), &rows, Some("mysql"));
        assert_eq!(
            result,
            vec![
                ("id".to_string(), "BIGINT".to_string()),
                ("code".to_string(), "TEXT".to_string()),
                ("amount".to_string(), "DOUBLE".to_string()),
                ("created_at".to_string(), "DATETIME".to_string()),
            ]
        );
    }

    #[test]
    fn sqlserver_uses_float_for_decimals() {
        let rows = vec![vec![json!(1001), json!(true), json!("12.5"), json!("2026-07-07 08:15:00"), json!("invoice")]];
        let result = suggest_import_target_data_types(
            &strings(&["id", "active", "amount", "created_at", "notes"]),
            &rows,
            Some("sqlserver"),
        );
        let types: Vec<&str> = result.iter().map(|(_, t)| t.as_str()).collect();
        assert_eq!(types, vec!["BIGINT", "BIT", "FLOAT", "DATETIME2", "NVARCHAR(MAX)"]);
        assert_eq!(import_data_type_for_database(InferredType::Decimal, Some("mysql")), "DOUBLE");
        assert_eq!(import_data_type_for_database(InferredType::Decimal, Some("postgres")), "DOUBLE PRECISION");
        assert_eq!(import_data_type_for_database(InferredType::Decimal, Some("sqlite")), "REAL");
        assert_eq!(import_data_type_for_database(InferredType::Decimal, Some("oracle")), "BINARY_DOUBLE");
    }

    #[test]
    fn string_type_inference_follows_the_vue_regexes() {
        use InferredType::*;
        for (text, expected) in [
            ("2026-01-02", Date),
            ("2026/01/02", Date),
            ("2026-01-02 03:04:05", Timestamp),
            ("2026-01-02T03:04:05.123", Timestamp),
            ("2026-01-02T03:04:05Z", Timestamp),
            ("2026-01-02T03:04:05+08:00", Timestamp),
            ("2026/01/02T03:04:05Z", Text),
            ("00123", Text),
            ("-007", Text),
            ("0", Integer),
            ("+12", Integer),
            ("0.5", Decimal),
            (".5", Decimal),
            ("1.", Decimal),
            ("5e3", Decimal),
            ("2E-2", Decimal),
            ("1e999", Text),
            ("1e", Text),
            ("e5", Text),
            (".", Text),
            ("", Text),
            ("  ", Text),
        ] {
            assert_eq!(infer_string_type(text), expected, "{text:?}");
        }
        assert_eq!(infer_value_type(Some(&json!(3.0))), Some(Integer));
        assert_eq!(infer_value_type(Some(&json!(2.5))), Some(Decimal));
        assert_eq!(infer_value_type(Some(&json!({ "a": 1 }))), Some(Json));
        assert_eq!(infer_value_type(Some(&Value::Null)), None);
        assert_eq!(infer_value_type(None), None);
        assert_eq!(merge_inferred_type(Some(Date), Timestamp), Timestamp);
        assert_eq!(merge_inferred_type(Some(Integer), Date), Text);
    }

    // ---- parse options ----

    #[test]
    fn tsv_delimiter_is_backslash_t_literal() {
        let s = settings(TableImportTextEncoding::Auto);
        let delimiter = build_parse_options(TableImportSourceFormat::Tsv, &s, "", None).delimiter.unwrap();
        assert_eq!(delimiter, "\\t");
        assert_eq!(delimiter.chars().count(), 2);
        assert_eq!(
            build_parse_options(TableImportSourceFormat::Csv, &settings(TableImportTextEncoding::Auto), "", None)
                .delimiter
                .as_deref(),
            Some(",")
        );
    }

    #[test]
    fn delimited_uses_custom_delimiter() {
        let mut s = settings(TableImportTextEncoding::Auto);
        s.delimiter = ";".into();
        assert_eq!(
            build_parse_options(TableImportSourceFormat::Delimited, &s, "", None).delimiter.as_deref(),
            Some(";")
        );
        // csv and tsv ignore the field.
        assert_eq!(build_parse_options(TableImportSourceFormat::Csv, &s, "", None).delimiter.as_deref(), Some(","));
    }

    // ---- Review Focus 3 ----

    #[test]
    fn execution_options_keep_sheet_and_detected_encoding() {
        let mut w = wizard_with_preview(None);
        let mut p = preview(&["id", "name"], vec![vec![json!(1), json!("a")]]);
        p.effective_encoding = Some(TableImportTextEncoding::Gbk);
        assert_eq!(w.text_encoding, TableImportTextEncoding::Auto);
        let options = w.import_parse_options(TableImportSourceFormat::Csv, &p, "");
        assert_eq!(options.encoding, Some(TableImportTextEncoding::Gbk));
        // SQL scripts reuse it too; an explicit choice is kept.
        assert_eq!(
            w.import_parse_options(TableImportSourceFormat::Sql, &p, "").encoding,
            Some(TableImportTextEncoding::Gbk)
        );
        w.text_encoding = TableImportTextEncoding::Utf8;
        assert_eq!(
            w.import_parse_options(TableImportSourceFormat::Csv, &p, "").encoding,
            Some(TableImportTextEncoding::Utf8)
        );
        // Excel has no text encoding to reuse, and its request keeps the chosen sheet.
        w.source_format = TableImportSourceFormat::Excel;
        w.selected_sheet = "Second".into();
        assert_eq!(w.import_parse_options(TableImportSourceFormat::Excel, &p, "Second").encoding, None);
        w.step = WizardStep::Review;
        let request = w.single_request("imp", None).expect("ready");
        assert_eq!(request.parse_options.sheet_name.as_deref(), Some("Second"));
    }

    #[test]
    fn partial_preview_keeps_auto_encoding() {
        let w = wizard(None);
        let mut p = preview(&["id"], vec![vec![json!(1)]]);
        p.effective_encoding = Some(TableImportTextEncoding::Gbk);
        p.total_rows_exact = false;
        assert_eq!(
            w.import_parse_options(TableImportSourceFormat::Csv, &p, "").encoding,
            Some(TableImportTextEncoding::Auto)
        );
        assert!(!ImportWizard::prepared_source(&p).total_rows_exact);
        assert_eq!(ImportWizard::prepared_source(&p).effective_encoding, Some(TableImportTextEncoding::Gbk));
    }

    // ---- TIE model cases ----

    #[test]
    fn database_level_import_lists_tables_after_source() {
        let mut w = wizard(None);
        assert!(!w.should_load_existing_tables(), "no table list before a source");
        w.assign_source("/tmp/rows.xlsx");
        assert_eq!(w.step, WizardStep::Options);
        assert!(w.should_load_existing_tables());
        let id = w.begin(Load::ExistingTables);
        assert!(w.loading_existing_tables);
        assert!(w.has_existing_target());
        assert!(!w.should_load_existing_tables(), "a load is in flight");
        w.finish_existing_tables(id, Ok(strings(&["existing_target", "archived_target"])));
        assert!(!w.loading_existing_tables);
        assert_eq!(w.existing_table_names.len(), 2);
        assert!(!w.should_load_existing_tables(), "already listed");
        // A failure empties the list and shows the message.
        let mut failing = wizard(None);
        failing.assign_source("/tmp/rows.xlsx");
        let id = failing.begin(Load::ExistingTables);
        failing.finish_existing_tables(id, Err("boom".into()));
        assert_eq!(failing.error_message, "boom");
        assert!(!failing.has_existing_target());
    }

    #[test]
    fn prefilled_table_never_lists_tables() {
        let mut w = wizard(Some("existing_target"));
        assert_eq!(w.target_mode, TargetMode::Existing);
        assert_eq!(w.selected_existing_table, "existing_target");
        w.assign_source("/tmp/rows.csv");
        assert!(!w.should_load_existing_tables());
        assert!(w.has_existing_target());
        // The prefilled table's columns load at open.
        let (_, table) = w.begin_target_columns().expect("loads");
        assert_eq!(table, "existing_target");
        assert!(w.loading_target);
    }

    #[test]
    fn postgres_database_level_schema_is_empty() {
        assert_eq!(metadata_schema_for_connection(&config("postgres"), "dbx_test", None), "");
        assert_eq!(metadata_schema_for_connection(&config("postgres"), "dbx_test", Some("public")), "public");
        assert_eq!(metadata_schema_for_connection(&config("sqlite"), "main", None), "main");
        assert_eq!(metadata_schema_for_connection(&config("sqlserver"), "db", None), "dbo");
        assert_eq!(metadata_schema_for_connection(&config("sqlserver"), "db", Some("sales")), "sales");
        assert_eq!(metadata_schema_for_connection(&config("mysql"), "shop", None), "shop");
        // The wizard carries it as the target schema.
        let w = ImportWizard::new(
            TableImportPrefill { connection_id: "p".into(), database: "dbx_test".into(), ..Default::default() },
            Some(&config("postgres")),
        );
        assert_eq!(w.target_schema, "");
        assert_eq!(wizard(None).target_schema, "main");
    }

    #[test]
    fn failed_columns_keep_navigation_disabled() {
        let mut w = wizard_with_preview(None);
        w.set_target_mode(TargetMode::Existing);
        w.select_existing_table("existing_target");
        let (id, table) = w.begin_target_columns().expect("loads");
        w.finish_target_columns(id, &table, Err((ColumnsError::Failed, "metadata unavailable".into())));
        assert_eq!(w.error_message, "metadata unavailable");
        assert!(!w.loading_target);
        assert!(!w.can_go_next());
        assert!(!w.can_open_step(WizardStep::Mapping));
        // A timeout reads as its own message.
        let (id, table) = w.begin_target_columns().expect("loads");
        w.finish_target_columns(id, &table, Err((ColumnsError::Timeout, String::new())));
        assert!(w.columns_timeout);
        assert!(!w.can_go_next());
    }

    #[test]
    fn existing_mapping_offers_skip_plus_target_columns() {
        let mut w = wizard_with_preview(None);
        w.set_target_mode(TargetMode::Existing);
        w.select_existing_table("existing_target");
        let (id, table) = w.begin_target_columns().unwrap();
        w.finish_target_columns(id, &table, Ok(vec![column("id", false), column("name", true)]));
        assert_eq!(w.mapping_options(), strings(&["__skip__", "id", "name"]));
        assert_eq!(w.column_mapping.get("id").map(String::as_str), Some("id"));
        assert_eq!(w.column_mapping.get("name").map(String::as_str), Some("name"));
        assert!(w.can_go_next());
        w.update_mapping("name", SKIP_VALUE);
        assert_eq!(w.column_mapping.get("name").map(String::as_str), Some(""));
    }

    // ---- Review Focus 1 ----

    #[test]
    fn older_target_columns_response_is_ignored() {
        let mut w = wizard_with_preview(None);
        w.set_target_mode(TargetMode::Existing);
        assert!(w.select_existing_table("existing_target"));
        let (existing_id, existing) = w.begin_target_columns().unwrap();
        assert!(!w.can_go_next(), "waiting for the columns");
        assert!(w.select_existing_table("archived_target"));
        let (archived_id, archived) = w.begin_target_columns().unwrap();

        w.finish_target_columns(archived_id, &archived, Ok(vec![column("name", true)]));
        assert!(w.can_go_next());
        assert_eq!(w.loaded_target_table_name, "archived_target");

        w.finish_target_columns(existing_id, &existing, Ok(vec![column("id", false)]));
        assert_eq!(w.loaded_target_table_name, "archived_target");
        assert_eq!(w.target_columns.len(), 1);
        assert_eq!(w.column_mapping.get("id").map(String::as_str), Some(""));
        assert_eq!(w.column_mapping.get("name").map(String::as_str), Some("name"));
        assert_eq!(w.mapping_options(), strings(&["__skip__", "name"]));
        assert!(w.can_go_next());
    }

    #[test]
    fn encoding_change_invalidates_inflight_preview() {
        let mut w = wizard(None);
        w.assign_source("/tmp/rows.csv");
        let id = w.begin(Load::Preview);
        assert!(w.is_current(Load::Preview, id));
        assert_eq!(w.on_encoding_changed(), EncodingReload::Single);
        assert!(!w.is_current(Load::Preview, id));
        w.finish_preview(id, Ok(preview(&["id"], vec![])));
        assert!(w.preview.is_none(), "the stale preview is dropped");
        // No source, or a running import: nothing to reload.
        assert_eq!(wizard(None).on_encoding_changed(), EncodingReload::None);
        w.running = true;
        assert_eq!(w.on_encoding_changed(), EncodingReload::None);
    }

    #[test]
    fn switch_to_create_invalidates_column_load() {
        let mut w = wizard_with_preview(None);
        w.set_target_mode(TargetMode::Existing);
        w.import_mode = TableImportMode::Truncate;
        w.select_existing_table("existing_target");
        let (id, table) = w.begin_target_columns().unwrap();
        assert_eq!(w.set_target_mode(TargetMode::Create), vec![Load::DataTypes]);
        assert!(matches!(w.import_mode, TableImportMode::Append));
        w.finish_target_columns(id, &table, Ok(vec![column("id", false)]));
        assert!(w.target_columns.is_empty());
        assert!(w.loaded_target_table_name.is_empty());
        assert!(!w.loading_target);
        assert_eq!(w.column_mapping.get("id").map(String::as_str), Some("id"), "identity mapping of create mode");
    }

    // ---- importSource (desktop) ----

    #[test]
    fn source_display_name_and_tsv_delimiter() {
        assert_eq!(source_display_name("/tmp/dir/orders.csv"), "orders.csv");
        assert_eq!(source_display_name("C:\\dir\\orders.csv"), "orders.csv");
        assert_eq!(source_display_name("plain"), "plain");
        let mut w = wizard(None);
        w.assign_source("/tmp/dir/orders.tsv");
        assert_eq!(w.delimiter, "\\t");
        w.assign_source("/tmp/dir/orders.csv");
        assert_eq!(w.delimiter, ",");
    }

    // ---- wizard ----

    #[test]
    fn assign_source_detects_format_and_suggests_name() {
        let mut w = wizard(None);
        w.assign_source("/home/me/My Data-2024.TSV");
        assert_eq!(w.source_format, TableImportSourceFormat::Tsv);
        assert_eq!(w.delimiter, "\\t");
        assert_eq!(w.new_table_name, "My_Data_2024");
        assert_eq!(w.step, WizardStep::Options);
        assert!(w.empty_string_as_null);
        // A typed name is kept.
        w.set_new_table_name("typed");
        w.assign_source("/tmp/other.xlsx");
        assert_eq!(w.new_table_name, "typed");
        assert_eq!(w.source_format, TableImportSourceFormat::Excel);
        assert!(!w.empty_string_as_null);
        assert_eq!(detect_format("a.txt"), TableImportSourceFormat::Delimited);
        assert_eq!(detect_format("a.json"), TableImportSourceFormat::Json);
        assert_eq!(detect_format("a.XLSM"), TableImportSourceFormat::Excel);
        assert_eq!(detect_format("a.sql"), TableImportSourceFormat::Sql);
        assert_eq!(detect_format("a.dat"), TableImportSourceFormat::Csv);
        assert_eq!(suggested_table_name("/x/.hidden"), "imported_data");
        assert_eq!(suggested_table_name("archive.tar.gz"), "archive.tar");
    }

    #[test]
    fn create_mode_maps_identity_and_suggests_types() {
        let mut w = wizard(None);
        w.assign_source("/tmp/rows.csv");
        let id = w.begin(Load::Preview);
        w.finish_preview(id, Ok(preview(&["id", "code"], vec![vec![json!("1"), json!("00123")]])));
        assert_eq!(w.column_mapping.get("id").map(String::as_str), Some("id"));
        assert_eq!(w.column_data_types.get("id").map(String::as_str), Some("INTEGER"));
        assert_eq!(w.column_data_types.get("code").map(String::as_str), Some("TEXT"));
        let mapped = w.mapped_columns();
        assert_eq!(mapped[0].target_data_type.as_deref(), Some("INTEGER"));
        // An existing non-blank type is kept across a reload; a blank one is re-suggested.
        w.update_data_type("id", "BIGINT");
        w.update_data_type("code", "  ");
        let id = w.begin(Load::Preview);
        w.finish_preview(id, Ok(preview(&["id", "code"], vec![vec![json!("1"), json!("00123")]])));
        assert_eq!(w.column_data_types.get("id").map(String::as_str), Some("BIGINT"));
        assert_eq!(w.column_data_types.get("code").map(String::as_str), Some("TEXT"));
        assert!(w.data_type_options().contains(&"BIGINT".to_string()));
        // A failed preview clears the mapping and shows the error.
        let id = w.begin(Load::Preview);
        assert!(w.loading_preview);
        w.finish_preview(id, Err("bad file".into()));
        assert!(w.preview.is_none() && w.column_mapping.is_empty() && w.column_data_types.is_empty());
        assert_eq!(w.error_message, "bad file");
        assert!(!w.loading_preview);
    }

    #[test]
    fn excel_preview_picks_the_first_sheet() {
        let mut w = wizard(None);
        w.assign_source("/tmp/rows.xlsx");
        let id = w.begin(Load::Preview);
        let mut p = preview(&["id"], vec![]);
        p.sheets = strings(&["Data", "More"]);
        w.finish_preview(id, Ok(p));
        assert_eq!(w.selected_sheet, "Data");
    }

    #[test]
    fn can_open_step_rules() {
        let mut w = wizard(None);
        assert!(w.can_open_step(WizardStep::Source));
        assert!(!w.can_open_step(WizardStep::Options));
        assert!(!w.can_open_step(WizardStep::Execution));
        assert!(!w.can_go_back());
        w.assign_source("/tmp/rows.csv");
        assert!(w.can_open_step(WizardStep::Options));
        assert!(!w.can_open_step(WizardStep::Mapping), "no preview yet");
        let id = w.begin(Load::Preview);
        w.finish_preview(id, Ok(preview(&["id"], vec![vec![json!(1)]])));
        assert!(w.can_open_step(WizardStep::Mapping));
        assert!(w.can_open_step(WizardStep::Review));
        assert!(w.can_go_back());
        w.running = true;
        assert!(!w.can_open_step(WizardStep::Source));
        assert!(!w.can_go_back());
        w.running = false;
        w.update_mapping("id", SKIP_VALUE);
        assert!(!w.can_open_step(WizardStep::Review), "no column mapped");
        assert!(!w.can_open_step(WizardStep::Execution));
        w.open_step(WizardStep::Review);
        assert_eq!(w.step, WizardStep::Options, "an unavailable step is ignored");
        w.step = WizardStep::Execution;
        assert!(!w.can_go_back());
        assert!(!w.can_go_next());
    }

    #[test]
    fn go_next_on_options_without_preview_needs_preview() {
        let mut w = wizard(None);
        w.assign_source("/tmp/rows.csv");
        assert!(w.go_next_needs_preview());
        assert!(!w.can_go_next());
        let id = w.begin(Load::Preview);
        w.finish_preview(id, Ok(preview(&["id"], vec![vec![json!(1)]])));
        assert!(!w.go_next_needs_preview());
        assert!(w.can_go_next());
        w.go_next();
        assert_eq!(w.step, WizardStep::Mapping);
        w.go_back();
        assert_eq!(w.step, WizardStep::Options);
    }

    #[test]
    fn reload_skipped_for_batch_and_while_running() {
        let mut w = wizard_with_preview(None);
        assert!(w.should_schedule_preview_reload());
        w.running = true;
        assert!(!w.should_schedule_preview_reload());
        w.running = false;
        w.loading_preview = true;
        assert!(!w.should_schedule_preview_reload());
        w.loading_preview = false;
        // A batch of two tasks owns its previews.
        let mut used = HashSet::new();
        w.begin_batch_prepare(&[TableImportSourceFormat::Csv, TableImportSourceFormat::Csv]);
        for name in ["/a/one.csv", "/a/two.csv"] {
            w.push_batch_task(name, TableImportSourceFormat::Csv, "", "", preview(&["id"], vec![]), &mut used);
        }
        w.finish_batch(Ok(()));
        assert!(w.is_batch());
        assert!(!w.should_schedule_preview_reload());
        assert_eq!(w.on_encoding_changed(), EncodingReload::Batch);
        w.running = true;
        assert_eq!(w.on_encoding_changed(), EncodingReload::None);
    }

    // ---- batch ----

    #[test]
    fn batch_names_are_unique_and_sheet_suffixed() {
        let mut w = wizard(None);
        let mut used = HashSet::new();
        w.begin_batch_prepare(&[
            TableImportSourceFormat::Csv,
            TableImportSourceFormat::Csv,
            TableImportSourceFormat::Excel,
        ]);
        w.push_batch_task("/a/data.csv", TableImportSourceFormat::Csv, "", "", preview(&["id"], vec![]), &mut used);
        w.push_batch_task("/b/data.csv", TableImportSourceFormat::Csv, "", "", preview(&["id"], vec![]), &mut used);
        let mut book = preview(&["id"], vec![]);
        book.sheets = strings(&["Users", "Orders"]);
        let sheets = ImportWizard::batch_task_sheets(TableImportSourceFormat::Excel, &book);
        assert_eq!(sheets, vec![("Users".to_string(), String::new()), ("Orders".to_string(), "Orders".to_string())]);
        for (sheet, effective) in &sheets {
            w.push_batch_task(
                "/c/book.xlsx",
                TableImportSourceFormat::Excel,
                sheet,
                effective,
                book.clone(),
                &mut used,
            );
        }
        assert!(w.batch_tasks.is_empty(), "tasks are published when the batch finishes");
        w.finish_batch(Ok(()));
        let names: Vec<&str> = w.batch_tasks.iter().map(|t| t.table_name.as_str()).collect();
        assert_eq!(names, vec!["data", "data_2", "book_Users", "book_Orders"]);
        let effective: Vec<&str> = w.batch_tasks.iter().map(|t| t.sheet_name.as_str()).collect();
        assert_eq!(effective, vec!["", "", "", "Orders"]);
        assert_eq!(w.step, WizardStep::Options);
        assert_eq!(w.active_task_index, 0);
        assert_eq!(w.new_table_name, "data");
        assert!(w.is_batch());
        assert_eq!(
            ImportWizard::batch_task_sheets(TableImportSourceFormat::Csv, &book),
            vec![(String::new(), String::new())]
        );
        let mut taken = HashSet::new();
        assert_eq!(unique_table_name("Data.csv", &mut taken), "Data");
        assert_eq!(unique_table_name("data.csv", &mut taken), "data_2");
    }

    #[test]
    fn mixed_formats_default_empty_string_to_null() {
        use TableImportSourceFormat::*;
        assert!(ImportWizard::batch_empty_string_default(&[Csv, Excel]));
        assert!(!ImportWizard::batch_empty_string_default(&[Excel, Excel]));
        assert!(ImportWizard::batch_empty_string_default(&[Csv, Csv]));
        assert!(ImportWizard::batch_empty_string_default(&[]));
        let mut w = wizard(None);
        w.begin_batch_prepare(&[Excel, Excel]);
        assert!(!w.empty_string_as_null);
        w.begin_batch_prepare(&[Excel, Csv]);
        assert!(w.empty_string_as_null);
    }

    fn batch_wizard() -> ImportWizard {
        let mut w = wizard(None);
        let mut used = HashSet::new();
        w.begin_batch_prepare(&[TableImportSourceFormat::Csv, TableImportSourceFormat::Csv]);
        for name in ["/a/one.csv", "/a/two.csv"] {
            w.push_batch_task(
                name,
                TableImportSourceFormat::Csv,
                "",
                "",
                preview(&["id", "code"], vec![vec![json!("1"), json!("x")]]),
                &mut used,
            );
        }
        w.finish_batch(Ok(()));
        w
    }

    #[test]
    fn batch_request_rejects_invalid_mapping_with_first_error() {
        let mut w = batch_wizard();
        assert!(w.can_import());
        let request = w.batch_request(1, "imp", Some("yyyy".into())).expect("valid");
        assert_eq!(request.table, "two");
        assert!(request.create_table && request.retain_source);
        assert!(matches!(request.mode, TableImportMode::Append));
        assert_eq!(request.date_time_format.as_deref(), Some("yyyy"));
        assert!(request.prepared_source.is_some());
        assert_eq!(request.mappings.len(), 2);

        // A blank data type is the first error.
        w.batch_tasks[1].column_data_types.insert("id".into(), " ".into());
        assert!(!w.can_import());
        assert_eq!(w.batch_request(1, "imp", None).unwrap_err(), "Target data type cannot be empty: id");
        w.batch_tasks[1].column_data_types.insert("id".into(), "BIGINT".into());
        // No mapped columns: "No columns mapped for import".
        w.batch_tasks[1].column_mapping.insert("id".into(), String::new());
        w.batch_tasks[1].column_mapping.insert("code".into(), String::new());
        assert_eq!(w.batch_request(1, "imp", None).unwrap_err(), "No columns mapped for import");
        w.batch_tasks[1].column_mapping.insert("id".into(), "id".into());
        // Duplicate table names are rejected before any task.
        w.batch_tasks[1].table_name = "ONE".into();
        assert!(!w.can_import());
        assert_eq!(w.batch_request(0, "imp", None).unwrap_err(), "Target table names must be unique");
        assert!(w.single_request("imp", None).is_none());
    }

    #[test]
    fn active_task_edits_are_saved() {
        let mut w = batch_wizard();
        w.set_new_table_name("  renamed ");
        w.update_mapping("code", SKIP_VALUE);
        w.update_data_type("id", "INT");
        let task = &w.batch_tasks[0];
        assert_eq!(task.table_name, "renamed");
        assert_eq!(task.column_mapping.get("code").map(String::as_str), Some(""));
        assert_eq!(task.column_data_types.get("id").map(String::as_str), Some("INT"));
        // Activating another task loads its own state; the first keeps its edits.
        w.activate_batch_task(1);
        assert_eq!(w.new_table_name, "two");
        assert_eq!(w.column_mapping.get("code").map(String::as_str), Some("code"));
        w.activate_batch_task(0);
        assert_eq!(w.new_table_name, "renamed");
        assert_eq!(w.column_mapping.get("code").map(String::as_str), Some(""));
        // A running import does not switch tasks.
        w.running = true;
        w.activate_batch_task(1);
        assert_eq!(w.active_task_index, 0);
    }

    #[test]
    fn batch_encoding_reload_replaces_previews_only_when_current() {
        let mut w = batch_wizard();
        let id = w.begin(Load::BatchEncoding);
        assert!(w.apply_batch_encoding_preview(id, 1, preview(&["a"], vec![vec![json!(1)]])));
        assert_eq!(w.batch_tasks[1].column_mapping.get("a").map(String::as_str), Some("a"));
        assert_eq!(w.batch_tasks[1].column_data_types.get("a").map(String::as_str), Some("INTEGER"));
        let newer = w.begin(Load::BatchEncoding);
        assert!(!w.apply_batch_encoding_preview(id, 0, preview(&["z"], vec![])));
        assert_eq!(w.batch_tasks[0].preview.columns, strings(&["id", "code"]));
        w.finish_batch_encoding(id, Err("stale".into()));
        assert!(w.error_message.is_empty() && w.loading_preview);
        w.finish_batch_encoding(newer, Ok(()));
        assert!(!w.loading_preview);
        let failed = w.begin(Load::BatchEncoding);
        w.finish_batch_encoding(failed, Err("bad".into()));
        assert!(w.preview.is_none());
        assert_eq!(w.error_message, "bad");
        // A failed batch clears the tasks.
        w.begin_batch_prepare(&[TableImportSourceFormat::Csv]);
        w.finish_batch(Err("nope".into()));
        assert!(w.batch_tasks.is_empty());
        assert_eq!(w.error_message, "nope");
    }

    #[test]
    fn single_request_is_append_with_create_table_in_create_mode() {
        let mut w = wizard_with_preview(None);
        w.set_new_table_name("target");
        w.import_mode = TableImportMode::Truncate;
        w.batch_size = 0;
        let request = w.single_request("imp", None).expect("ready");
        assert!(request.create_table);
        assert!(matches!(request.mode, TableImportMode::Append));
        assert_eq!(request.batch_size, 500);
        assert_eq!(request.table, "target");
        assert_eq!(request.schema, "main");
        assert_eq!(request.file_path, "/tmp/rows.csv");
        assert!(request.mappings.iter().all(|m| m.target_data_type.is_some()));
        assert!(!request.retain_source);
        // The existing target keeps the chosen mode and sends no data types.
        w.set_target_mode(TargetMode::Existing);
        w.select_existing_table("t");
        let (id, table) = w.begin_target_columns().unwrap();
        w.finish_target_columns(id, &table, Ok(vec![column("id", false), column("name", true)]));
        w.import_mode = TableImportMode::Truncate;
        w.batch_size = 10;
        let request = w.single_request("imp", None).expect("ready");
        assert!(!request.create_table);
        assert!(matches!(request.mode, TableImportMode::Truncate));
        assert_eq!(request.batch_size, 10);
        assert!(request.mappings.iter().all(|m| m.target_data_type.is_none()));
        assert_eq!(w.target_label("Conn"), "Conn / main / main / t");
    }

    #[test]
    fn preview_request_reuses_an_uploaded_source() {
        let mut w = wizard_with_preview(None);
        w.preview_limit = 0;
        let request = w.preview_request("/tmp/rows.csv", TableImportSourceFormat::Csv, "");
        assert_eq!(request.file_path, "/tmp/rows.csv");
        assert_eq!(request.source_ref, None);
        assert_eq!(request.preview_limit, Some(50));
        let mut uploaded = preview(&["id"], vec![]);
        uploaded.source_ref = Some("ref-1".into());
        uploaded.file_path = "/srv/upload".into();
        w.preview = Some(uploaded);
        let request = w.preview_request("/tmp/rows.csv", TableImportSourceFormat::Csv, "");
        assert_eq!(request.file_path, "/srv/upload");
        assert_eq!(request.source_ref.as_deref(), Some("ref-1"));
    }

    #[test]
    fn data_types_load_only_for_a_create_target() {
        let mut w = wizard(None);
        assert!(w.should_load_data_types());
        let id = w.begin(Load::DataTypes);
        assert!(w.loading_data_type_options);
        w.finish_data_types(id, Ok(strings(&[" varchar ", "VARCHAR", ""])));
        assert_eq!(w.dynamic_data_type_options, strings(&["varchar"]));
        assert!(!w.loading_data_type_options);
        w.set_target_mode(TargetMode::Existing);
        assert!(!w.should_load_data_types());
        assert!(w.dynamic_data_type_options.is_empty());
        let stale = w.begin(Load::DataTypes);
        assert!(!w.loading_data_type_options);
        w.finish_data_types(stale, Ok(strings(&["x"])));
        assert_eq!(w.dynamic_data_type_options, strings(&["x"]), "the current id applies");
        let old = id;
        w.finish_data_types(old, Err("late".into()));
        assert_eq!(w.dynamic_data_type_options, strings(&["x"]));
    }

    #[test]
    fn merge_type_options_and_format_cell() {
        let a = strings(&[" INT ", "text", ""]);
        let b = strings(&["Text", "BLOB"]);
        assert_eq!(merge_type_options(&[a.as_slice(), b.as_slice()]), strings(&["INT", "text", "BLOB"]));
        assert_eq!(format_cell(&Value::Null), "NULL");
        assert_eq!(format_cell(&json!("a")), "a");
        assert_eq!(format_cell(&json!(1.0)), "1");
        assert_eq!(format_cell(&json!(2.5)), "2.5");
        assert_eq!(format_cell(&json!(true)), "true");
        assert_eq!(format_cell(&json!({ "a": [1] })), "{\"a\":[1]}");
    }

    // ---- run ----

    fn running_run() -> ImportRun {
        let mut run = ImportRun::default();
        run.begin("imp".into(), 100, true, 1000);
        run
    }

    #[test]
    fn percent_floor_never_drops_while_running() {
        let mut run = running_run();
        assert!(run.running && !run.cancelling);
        assert_eq!(run.percent(), 0);
        run.apply(&progress(TableImportStatus::Running, TableImportPhase::Reading, 60, 100));
        assert_eq!(run.percent(), 60);
        run.apply(&progress(TableImportStatus::Running, TableImportPhase::Reading, 40, 100));
        assert_eq!(run.percent(), 60);
        run.apply(&progress(TableImportStatus::Done, TableImportPhase::Done, 100, 100));
        assert_eq!(run.percent(), 100);
        // A new run starts from zero again.
        run.begin("imp2".into(), 10, true, 0);
        assert_eq!(run.percent(), 0);
    }

    #[test]
    fn batch_progress_reports_running_preparing_between_files() {
        let mut run = running_run();
        let mut done = progress(TableImportStatus::Done, TableImportPhase::Done, 30, 30);
        done.bytes_read = 7;
        run.apply_batch(&done, true, 100, 50, 200, true, 400);
        let p = run.progress.clone().unwrap();
        assert_eq!(p.status, Some(TableImportStatus::Running));
        assert_eq!(p.phase, Some(TableImportPhase::Preparing));
        assert_eq!(p.rows_imported, 130);
        assert_eq!(p.bytes_read, Some(57));
        assert_eq!((p.total_rows, p.total_bytes), (200, Some(400)));
        // The last file's Done stays Done.
        run.apply_batch(&done, false, 100, 50, 200, true, 400);
        assert_eq!(run.progress.as_ref().unwrap().status, Some(TableImportStatus::Done));
        assert_eq!(run.percent(), 100);
        // The elapsed time is the batch's own clock.
        run.live_elapsed_ms = 1234;
        run.apply_batch(
            &progress(TableImportStatus::Running, TableImportPhase::Writing, 5, 30),
            true,
            0,
            0,
            30,
            true,
            10,
        );
        assert_eq!(run.progress.as_ref().unwrap().elapsed_ms, Some(1234));
    }

    #[test]
    fn fail_keeps_cancelled_status() {
        let mut run = running_run();
        run.apply(&progress(TableImportStatus::Cancelled, TableImportPhase::Writing, 12, 100));
        run.fail("cancelled by user".into(), 99);
        let p = run.progress.clone().unwrap();
        assert_eq!(p.status, Some(TableImportStatus::Cancelled));
        assert_eq!((p.rows_imported, p.total_rows), (12, 100));
        assert_eq!(p.error.as_deref(), Some("cancelled by user"));
        assert_eq!(run.error, "cancelled by user");
        assert!(!run.running && !run.cancelling && run.is_terminal());

        let mut run = running_run();
        run.live_elapsed_ms = 9;
        run.progress = None;
        run.fail("boom".into(), 77);
        let p = run.progress.clone().unwrap();
        assert_eq!(p.status, Some(TableImportStatus::Error));
        assert_eq!((p.rows_imported, p.total_rows, p.elapsed_ms), (0, 77, Some(9)));
        assert_eq!(run.progress_label_key(), "tableImport.status_error");
    }

    #[test]
    fn label_key_follows_phase_then_status() {
        let mut run = ImportRun::default();
        assert_eq!(run.progress_label_key(), "tableImport.phase_writing");
        run.begin("i".into(), 1, true, 0);
        assert_eq!(run.progress_label_key(), "tableImport.phase_preparing");
        run.apply(&progress(TableImportStatus::Running, TableImportPhase::DetectingEncoding, 0, 1));
        assert_eq!(run.progress_label_key(), "tableImport.phase_detectingEncoding");
        run.apply(&progress(TableImportStatus::Running, TableImportPhase::Finalizing, 1, 1));
        assert_eq!(run.progress_label_key(), "tableImport.phase_finalizing");
        run.finish_done(&TableImportSummary { import_id: "i".into(), rows_imported: 1, total_rows: 1, elapsed_ms: 40 });
        assert_eq!(run.progress_label_key(), "tableImport.status_done");
        assert!(!run.running && run.is_terminal());
        assert_eq!(run.percent(), 100);
    }

    #[test]
    fn terminal_elapsed_comes_from_the_backend() {
        let mut run = running_run();
        run.live_elapsed_ms = 2_500;
        assert_eq!(run.displayed_elapsed_ms(), 2_500.0);
        run.finish_done(&TableImportSummary {
            import_id: "i".into(),
            rows_imported: 1,
            total_rows: 1,
            elapsed_ms: 2_000,
        });
        assert_eq!(run.displayed_elapsed_ms(), 2_000.0);
        let mut batch = running_run();
        batch.live_elapsed_ms = 3_000;
        batch.finish_batch_done(40, 900);
        let p = batch.progress.as_ref().unwrap();
        assert_eq!((p.rows_imported, p.total_rows, p.bytes_read), (40, 40, Some(900)));
        assert_eq!(batch.displayed_elapsed_ms(), 3_000.0);
    }

    #[test]
    fn cancel_needs_a_started_run_and_rows_text_follows_exactness() {
        let mut run = ImportRun::default();
        assert_eq!(run.request_cancel(), None);
        assert!(!run.rows_text_exact());
        run.begin("imp".into(), 10, true, 0);
        assert!(run.rows_text_exact());
        assert_eq!(run.request_cancel().as_deref(), Some("imp"));
        assert!(run.cancelling);
        run.begin("imp2".into(), 10, false, 0);
        assert!(!run.rows_text_exact());
        run.begin("imp3".into(), 0, true, 0);
        assert!(!run.rows_text_exact());
    }

    #[test]
    fn option_tables_match_vue() {
        assert_eq!(ENCODING_OPTIONS.len(), 5);
        assert_eq!(ENCODING_OPTIONS[2], (TableImportTextEncoding::Gbk, "tableImport.encodingGbk"));
        assert_eq!(FORMAT_OPTIONS[4].0, TableImportSourceFormat::Excel);
        assert_eq!(FORMAT_OPTIONS[5].2, "tableImport.formatSqlDescription");
        assert_eq!(WizardStep::ALL.len(), 5);
    }
}
