//! SQL completion: a port of `lib/sql/sqlCompletion.ts` (SC) driven the way `QueryEditor.vue`
//! drives it (QE:4789-4800): the legacy context (`getSqlCompletionContext`) merged with the semantic
//! model (`sqlCompletionContextFromSemantic`), the item builders (`buildSqlCompletionItemsFromContext`)
//! and the replacement range (`prepareSqlCompletionReplacement`).
//!
//! Everything here is pure and reads one statement window, so it can run on every keystroke.

pub mod batch;
pub mod context;
mod data;
pub mod functions;
pub mod items;
pub mod keywords;
pub mod namespace;
pub mod popup;
pub mod presentation;
pub mod quoting;
pub mod ranking;
pub mod star;
pub mod trigger;

use std::collections::HashMap;
use std::ops::Range;
use std::sync::OnceLock;

use dbx_core::models::connection::DatabaseType;
use regex::Regex;

pub use context::{Context, ContextKind, ReferencedTable, SqlStatementKind};
pub use ranking::{global_history, CompletionHistory};
pub use star::select_star_expansion;
pub use trigger::{should_auto_open, TriggerMode};

/// A JS regex source translated to the `regex` crate: `\b` and `\w` / `\d` are ASCII, as in JS
/// without the `u` flag.
pub(crate) fn js_re(pattern: &str) -> Regex {
    let translated = pattern.replace(r"\b", r"(?-u:\b)").replace(r"\w", "[0-9A-Za-z_]").replace(r"\d", "[0-9]");
    Regex::new(&translated).unwrap_or_else(|error| panic!("invalid completion regex {pattern}: {error}"))
}

/// A lazily compiled [`js_re`].
macro_rules! js_regex {
    ($pattern:expr) => {{
        static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
        RE.get_or_init(|| $crate::sql::completion::js_re($pattern))
    }};
}
pub(crate) use js_regex;

/// The Vue name of a database type (`DatabaseType` serializes to it).
pub fn database_type_name(db: DatabaseType) -> &'static str {
    db.as_str()
}

/// The `DatabaseType` behind a Vue name.
pub fn parse_database_type(name: &str) -> Option<DatabaseType> {
    static CACHE: OnceLock<std::sync::Mutex<HashMap<String, Option<DatabaseType>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    let mut cache = cache.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    *cache
        .entry(name.to_string())
        .or_insert_with(|| serde_json::from_value(serde_json::Value::String(name.to_string())).ok())
}

/// `SqlCompletionItem["type"]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ItemKind {
    Keyword,
    Table,
    Column,
    Snippet,
    Function,
    Schema,
    Variable,
    Text,
}

impl ItemKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ItemKind::Keyword => "keyword",
            ItemKind::Table => "table",
            ItemKind::Column => "column",
            ItemKind::Snippet => "snippet",
            ItemKind::Function => "function",
            ItemKind::Schema => "schema",
            ItemKind::Variable => "variable",
            ItemKind::Text => "text",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "keyword" => ItemKind::Keyword,
            "table" => ItemKind::Table,
            "column" => ItemKind::Column,
            "snippet" => ItemKind::Snippet,
            "function" => ItemKind::Function,
            "schema" => ItemKind::Schema,
            "variable" => ItemKind::Variable,
            "text" => ItemKind::Text,
            _ => return None,
        })
    }
}

/// `batchSelectionMode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BatchSelectionMode {
    Select,
    Insert,
}

impl BatchSelectionMode {
    pub fn as_str(self) -> &'static str {
        match self {
            BatchSelectionMode::Select => "select",
            BatchSelectionMode::Insert => "insert",
        }
    }
}

/// `insertAllColumns`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InsertAllColumns {
    pub columns: String,
    pub count: usize,
}

/// `SqlCompletionItem`, plus where it goes once accepted.
#[derive(Debug, Clone, PartialEq)]
pub struct CompletionItem {
    pub label: String,
    pub kind: ItemKind,
    pub filter_text: Option<String>,
    pub detail: Option<String>,
    /// The string form of `info` (Vue's callback forms are UI only).
    pub info: Option<String>,
    /// The text to insert when it differs from the label (`apply`).
    pub apply: Option<String>,
    /// `replaceClosingQuote`: the closing quote the accept replaces instead of doubling.
    pub replace_closing_quote: Option<char>,
    /// Vue's `boost` (fractional for loose fuzzy matches).
    pub boost: f64,
    pub exact_match: Option<bool>,
    pub dedupe_key: Option<String>,
    pub batch_selection_mode: Option<BatchSelectionMode>,
    pub batch_selection_qualifier: Option<String>,
    pub insert_all_columns: Option<InsertAllColumns>,
    /// `apply ?? label` (set by [`complete`]).
    pub insert: String,
    /// The text range the accept replaces (`from..cursor`, set by [`complete`]).
    pub replace: Range<usize>,
    /// `shouldChainSqlCompletionAfterAccept`: accepting reopens the menu (a `schema.` item).
    pub chain: bool,
}

impl CompletionItem {
    pub(crate) fn new(label: impl Into<String>, kind: ItemKind, boost: f64) -> Self {
        CompletionItem {
            label: label.into(),
            kind,
            filter_text: None,
            detail: None,
            info: None,
            apply: None,
            replace_closing_quote: None,
            boost,
            exact_match: None,
            dedupe_key: None,
            batch_selection_mode: None,
            batch_selection_qualifier: None,
            insert_all_columns: None,
            insert: String::new(),
            replace: 0..0,
            chain: false,
        }
    }

    pub(crate) fn detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    pub(crate) fn detail_opt(mut self, detail: Option<String>) -> Self {
        self.detail = detail;
        self
    }

    pub(crate) fn apply(mut self, apply: impl Into<String>) -> Self {
        self.apply = Some(apply.into());
        self
    }
}

/// `SqlCompletionTable`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Table {
    pub name: String,
    pub catalog: Option<String>,
    pub database: Option<String>,
    pub schema: Option<String>,
    /// `type`: "table", "view", ... (`None` = unknown).
    pub kind: Option<String>,
    pub table_type: Option<String>,
    /// A comment shown as the detail.
    pub detail: Option<String>,
    pub apply_name: Option<String>,
    pub boost: Option<f64>,
}

/// `SqlCompletionObject`: a routine, trigger, package or sequence.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Routine {
    pub name: String,
    pub schema: Option<String>,
    /// "procedure" | "function" | "trigger" | "package" | "sequence".
    pub kind: String,
    pub parent_schema: Option<String>,
    pub parent_name: Option<String>,
    pub data_type: Option<String>,
    pub signature: Option<String>,
    pub comment: Option<String>,
    pub apply_name: Option<String>,
    pub boost: Option<f64>,
}

/// `SqlCompletionColumn`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Column {
    pub name: String,
    pub table: String,
    pub source_alias: Option<String>,
    pub source_qualifier_sql: Option<String>,
    pub schema: Option<String>,
    pub data_type: Option<String>,
    pub is_nullable: Option<bool>,
    pub comment: Option<String>,
}

/// `SqlCompletionForeignKey`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ForeignKey {
    pub name: String,
    pub column: String,
    pub ref_schema: Option<String>,
    pub ref_table: String,
    pub ref_column: String,
}

/// A JS `Map` with string keys: lookups by key, iteration in insertion order.
#[derive(Debug, Clone, PartialEq)]
pub struct OrderedMap<V> {
    entries: Vec<(String, V)>,
    index: HashMap<String, usize>,
}

impl<V> Default for OrderedMap<V> {
    fn default() -> Self {
        OrderedMap { entries: Vec::new(), index: HashMap::new() }
    }
}

impl<V> OrderedMap<V> {
    pub fn new() -> Self {
        Self::default()
    }

    /// `map.set(key, value)`: a known key keeps its position.
    pub fn insert(&mut self, key: impl Into<String>, value: V) {
        let key = key.into();
        match self.index.get(&key) {
            Some(&position) => self.entries[position].1 = value,
            None => {
                self.index.insert(key.clone(), self.entries.len());
                self.entries.push((key, value));
            }
        }
    }

    pub fn get(&self, key: &str) -> Option<&V> {
        self.index.get(key).map(|&position| &self.entries[position].1)
    }

    pub fn contains_key(&self, key: &str) -> bool {
        self.index.contains_key(key)
    }

    pub fn iter(&self) -> impl Iterator<Item = (&String, &V)> {
        self.entries.iter().map(|(key, value)| (key, value))
    }

    pub fn values(&self) -> impl Iterator<Item = &V> {
        self.entries.iter().map(|(_, value)| value)
    }

    pub fn keys(&self) -> impl Iterator<Item = &String> {
        self.entries.iter().map(|(key, _)| key)
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

impl<V> FromIterator<(String, V)> for OrderedMap<V> {
    fn from_iter<T: IntoIterator<Item = (String, V)>>(iter: T) -> Self {
        let mut map = OrderedMap::new();
        for (key, value) in iter {
            map.insert(key, value);
        }
        map
    }
}

/// The schema metadata completion reads: tables and views, columns per table (keyed by
/// `schema.table` and, in the current schema, by the bare name), routines, schemas and catalogs.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SchemaSnapshot {
    pub tables: Vec<Table>,
    pub routines: Vec<Routine>,
    pub columns_by_table: OrderedMap<Vec<Column>>,
    pub foreign_keys_by_table: OrderedMap<Vec<ForeignKey>>,
    pub schemas: Vec<String>,
    pub catalogs: Vec<String>,
    pub current_schema: Option<String>,
    /// The connection's databases (`listCompletionDatabases`), for engines that complete other
    /// databases as qualifiers ([`namespace::supports_database_name_completion`]).
    pub databases: Vec<String>,
    /// The database the snapshot was loaded for.
    pub current_database: Option<String>,
}

/// `SqlCompletionTranslations` (QE:382 `completionTranslations`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Translations {
    pub null_value: String,
    pub is_null: String,
    pub is_not_null: String,
    pub string_literal: String,
    pub numeric_literal: String,
    pub boolean_value: String,
    pub star_expansion_columns: String,
    pub table_alias: String,
    pub function_descriptions: HashMap<String, String>,
}

impl Translations {
    /// SC's built-in English fallbacks (`t?.x ?? "..."`).
    pub fn english() -> Self {
        Translations {
            null_value: "NULL value".into(),
            is_null: "Checks whether the value is NULL".into(),
            is_not_null: "Checks whether the value is not NULL".into(),
            string_literal: "String literal".into(),
            numeric_literal: "Numeric literal".into(),
            boolean_value: "Boolean value".into(),
            star_expansion_columns: "{count} columns".into(),
            table_alias: "Table alias".into(),
            function_descriptions: HashMap::new(),
        }
    }
}

/// `SqlKeywordCase`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum KeywordCase {
    #[default]
    Preserve,
    Upper,
    Lower,
}

impl KeywordCase {
    pub fn parse(value: &str) -> Self {
        match value {
            "upper" => KeywordCase::Upper,
            "lower" => KeywordCase::Lower,
            _ => KeywordCase::Preserve,
        }
    }
}

/// A user snippet (Task 7 fills these; the slice is empty until then).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snippet {
    pub id: String,
    pub prefix: String,
    pub label: String,
    pub body: String,
    pub enabled: bool,
}

/// The editor settings completion follows.
#[derive(Debug, Clone, PartialEq)]
pub struct CompletionSettings {
    /// `completionTriggerMode`.
    pub trigger: TriggerMode,
    /// `selectFirstCompletionOnOpen`.
    pub select_first: bool,
    /// `insertSpaceAfterCompletion`.
    pub insert_space: bool,
    /// `sortCompletionColumnsAlphabetically`.
    pub sort_columns: bool,
    /// `autoAliasTables`.
    pub auto_alias: bool,
    /// `keywordCase` (QE passes the formatter's keyword case).
    pub keyword_case: KeywordCase,
    /// `functionCase`.
    pub function_case: KeywordCase,
}

impl Default for CompletionSettings {
    fn default() -> Self {
        CompletionSettings {
            // `DEFAULT_EDITOR_SETTINGS` (settingsStore.ts:1006-1133) and the formatter defaults
            // (sqlFormatterConfig.ts:69-71).
            trigger: TriggerMode::Positional,
            select_first: true,
            insert_space: true,
            sort_columns: true,
            auto_alias: true,
            keyword_case: KeywordCase::Upper,
            function_case: KeywordCase::Preserve,
        }
    }
}

/// One completion request.
#[derive(Debug, Clone)]
pub struct CompletionRequest<'a> {
    pub sql: &'a str,
    /// Byte offset of the caret.
    pub cursor: usize,
    pub db: Option<DatabaseType>,
    /// The completion shortcut (`Alt+/`) rather than typing.
    pub explicit: bool,
    pub schema: &'a SchemaSnapshot,
    pub snippets: &'a [Snippet],
    pub settings: &'a CompletionSettings,
}

/// Everything the item builders read (`SqlCompletionProviderInput`).
#[derive(Debug, Clone, Copy)]
pub struct ProviderInput<'a> {
    pub schema: &'a SchemaSnapshot,
    pub translations: &'a Translations,
    /// `snippets` (`None` = Vue's DEFAULT_SQL_SNIPPETS, `Some([])` = none).
    pub snippets: Option<&'a [Snippet]>,
    /// QE `props.dialect` (`codeMirrorSqlDialect`): "mysql", "postgres" or "sqlserver".
    pub dialect: Option<&'a str>,
    pub database_type: Option<&'a str>,
    pub keyword_case: KeywordCase,
    pub function_case: KeywordCase,
    pub auto_alias_tables: bool,
    /// Other databases' and schemas' metadata (the editor's lookups, [`namespace`]). `None` keeps
    /// the snapshot's tables and schemas everywhere.
    pub namespaces: Option<&'a namespace::NamespaceCache>,
}

/// `codeMirrorSqlDialect(dbType)`.
pub fn code_mirror_dialect(database_type: Option<&str>) -> &'static str {
    match database_type {
        Some("postgres" | "gaussdb" | "kwdb" | "opengauss") => "postgres",
        Some("sqlserver") => "sqlserver",
        _ => "mysql",
    }
}

/// QE `sqlBehaviorDialect()`: the dialect the semantic layer is given.
pub fn behavior_dialect(database_type: Option<&str>) -> &'static str {
    code_mirror_dialect(database_type)
}

/// The translations the app shows (`editor.completion.*`).
pub fn translations_from_i18n(lookup: impl Fn(&str) -> Option<String>) -> Translations {
    let english = Translations::english();
    let pick = |key: &str, fallback: String| lookup(&format!("editor.completion.{key}")).unwrap_or(fallback);
    let mut function_descriptions = HashMap::new();
    for name in functions::description_names() {
        if let Some(text) = lookup(&format!("editor.completion.functionDescriptions.{name}")) {
            function_descriptions.insert(name.to_string(), text);
        }
    }
    Translations {
        null_value: pick("nullValue", english.null_value),
        is_null: pick("isNull", english.is_null),
        is_not_null: pick("isNotNull", english.is_not_null),
        string_literal: pick("stringLiteral", english.string_literal),
        numeric_literal: pick("numericLiteral", english.numeric_literal),
        boolean_value: pick("booleanValue", english.boolean_value),
        star_expansion_columns: pick("starExpansionColumns", english.star_expansion_columns),
        table_alias: pick("tableAlias", english.table_alias),
        function_descriptions,
    }
}

/// The result of one position: the items in SC order and the replacement start.
#[derive(Debug, Clone)]
pub struct Completions {
    pub suppressed: bool,
    pub context: Option<Context>,
    pub from: usize,
    pub items: Vec<CompletionItem>,
    /// Metadata the position needs that [`ProviderInput::namespaces`] does not have yet.
    pub requests: Vec<namespace::Request>,
}

/// QE:4789-4800 for one position: suppression, the merged context, the items, the replacement.
pub fn complete_at(sql: &str, cursor: usize, input: &ProviderInput, history: &CompletionHistory) -> Completions {
    let mut cursor = cursor.min(sql.len());
    while !sql.is_char_boundary(cursor) {
        cursor -= 1;
    }
    let db = input.database_type;
    if context::is_suppressed(sql, cursor, db, None) {
        return Completions { suppressed: true, context: None, from: cursor, items: Vec::new(), requests: Vec::new() };
    }
    let behavior = behavior_dialect(db);
    let legacy = context::get_context(sql, cursor, db, Some(behavior));
    let model = crate::sql::semantic::build_model(sql, cursor, db, Some(behavior));
    let merged = context::context_from_semantic(&model, legacy);
    let resolution =
        input.namespaces.map(|cache| namespace::resolve(&merged, db, input.schema, cache)).unwrap_or_default();
    let items =
        items::build_items_scoped(&merged, input, history, resolution.tables.as_deref(), resolution.schemas.as_deref());
    let (from, mut items) = context::prepare_replacement(sql, cursor, &merged, items);
    for item in &mut items {
        item.insert = item.apply.clone().unwrap_or_else(|| item.label.clone());
        item.replace = from..cursor;
        item.chain = presentation::should_chain_after_accept(item.kind, item.apply.as_deref());
    }
    Completions { suppressed: false, context: Some(merged), from, items, requests: resolution.requests }
}

/// The completions at `req.cursor`, in Vue's order, each with its insert text and range.
pub fn complete(req: &CompletionRequest, history: &CompletionHistory) -> Vec<CompletionItem> {
    let db = req.db.map(database_type_name);
    let translations = default_translations();
    let input = ProviderInput {
        schema: req.schema,
        translations: &translations,
        snippets: Some(req.snippets),
        dialect: Some(code_mirror_dialect(db)),
        database_type: db,
        keyword_case: req.settings.keyword_case,
        function_case: req.settings.function_case,
        auto_alias_tables: req.settings.auto_alias,
        namespaces: None,
    };
    complete_at(req.sql, req.cursor, &input, history).items
}

fn default_translations() -> Translations {
    static ENGLISH: OnceLock<Translations> = OnceLock::new();
    ENGLISH.get_or_init(Translations::english).clone()
}

/// The data-grid condition editor's two inputs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConditionMode {
    Where,
    OrderBy,
}

/// `useDataGridConditionEditor` suggestions for `text` at `cursor`, as completion items (columns
/// and AND / OR; the replacement range is the token under the caret). See
/// [`crate::grid::condition_editor`].
pub fn complete_condition(
    text: &str,
    cursor: usize,
    mode: ConditionMode,
    columns: &[dbx_core::db::ColumnInfo],
    db: Option<DatabaseType>,
) -> Vec<CompletionItem> {
    crate::grid::condition_editor::complete_condition(text, cursor, mode, columns, db)
}
