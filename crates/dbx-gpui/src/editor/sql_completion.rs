//! The bridge from [`crate::sql::completion`] to the editor: the trigger policy (QE
//! `shouldTriggerSqlCompletionForPosition`), the items in SC order with their final insert text
//! (`insertSpaceAfterCompletion`, closing-quote replacement) and the hook that tells the editor
//! when gpui-component saw a completion trigger.
//!
//! gpui-component's own completion menu is not used (26 px rows, always the first row selected,
//! no refilter, and an accept the provider never hears of). The provider below always answers
//! with no items, so that menu never opens; it only records the request for [`super::SqlEditor`],
//! which owns the popup ([`crate::sql::completion::popup`], `editor/completion_popup.rs`).

use std::cell::RefCell;
use std::rc::Rc;

use dbx_core::models::connection::DatabaseType;
use gpui_kit::component::{input::CompletionProvider, Rope};
use gpui_kit::{App, Task, WeakEntity, Window};
use lsp_types::{CompletionContext, CompletionResponse, CompletionTriggerKind};

use super::completion::SchemaCache;
use crate::settings::editor::EditorSettingsView;
use crate::sql::completion::presentation::append_completion_space;
use crate::sql::completion::{
    self, code_mirror_dialect, complete_at, database_type_name, global_history, namespace, trigger, CompletionItem,
    CompletionSettings, KeywordCase, ProviderInput, Snippet, Translations, TriggerMode,
};

/// What completion reads (schema, database type, settings), shared by the editor and its provider
/// (foreground only), plus the request the provider last saw.
#[derive(Debug, Default)]
pub struct CompletionShared {
    pub schema: SchemaCache,
    pub database_type: Option<DatabaseType>,
    pub settings: CompletionSettings,
    pub translations: Translations,
    /// `editorSettings.snippets` (`snippets: settingsStore.editorSettings.snippets`, QE:4800).
    pub snippets: Vec<Snippet>,
    /// `editorIndentUnit()` (QE:895): what a snippet's tab characters expand to.
    pub indent_unit: String,
    /// Schemas and tables of other databases and schemas, loaded when completion asks
    /// (`editor/completion.rs` `load_namespace`); cleared with [`Self::schema`].
    pub namespaces: namespace::NamespaceCache,
    /// A trigger gpui-component reported since the editor last looked: `Some(explicit)`.
    pub(crate) request: Option<bool>,
}

impl CompletionShared {
    pub fn new() -> Self {
        CompletionShared {
            translations: Translations::english(),
            snippets: crate::sql::snippets::default_snippets(),
            indent_unit: "  ".into(),
            ..Default::default()
        }
    }
}

/// `editorIndentUnit()`: a tab with `sqlFormatter.useTabs`, else `tabWidth` spaces.
pub fn indent_unit_from_view(view: &EditorSettingsView) -> String {
    let formatter = view.get("sqlFormatter");
    if formatter.and_then(|f| f.get("useTabs")).and_then(serde_json::Value::as_bool).unwrap_or(false) {
        return "\t".into();
    }
    let width = formatter.and_then(|f| f.get("tabWidth")).and_then(serde_json::Value::as_u64).unwrap_or(2);
    " ".repeat(width.min(16) as usize)
}

/// The snippets list (`editorSettings.snippets`) and the indent unit snippets expand with.
pub fn apply_snippet_settings(shared: &mut CompletionShared, view: &EditorSettingsView) {
    shared.snippets = view.snippets();
    shared.indent_unit = indent_unit_from_view(view);
}

/// The completion settings from the applied editor settings.
pub fn settings_from_view(view: &EditorSettingsView) -> CompletionSettings {
    let flag = |key: &str, default: bool| view.get(key).and_then(serde_json::Value::as_bool).unwrap_or(default);
    let formatter = view.get("sqlFormatter");
    let case = |key: &str, default: &str| {
        KeywordCase::parse(formatter.and_then(|f| f.get(key)).and_then(serde_json::Value::as_str).unwrap_or(default))
    };
    CompletionSettings {
        trigger: TriggerMode::normalize(Some(view.completion_trigger_mode())),
        select_first: flag("selectFirstCompletionOnOpen", true),
        insert_space: flag("insertSpaceAfterCompletion", true),
        sort_columns: flag("sortCompletionColumnsAlphabetically", true),
        auto_alias: view.flag_or_default("autoAliasTables"),
        keyword_case: case("keywordCase", "upper"),
        function_case: case("functionCase", "preserve"),
    }
}

/// The items for one caret: the replacement start, the typed prefix SC saw (`completionContext.prefix`)
/// and the items with their final `insert` and `replace` range.
#[derive(Debug, Clone)]
pub struct Computed {
    pub from: usize,
    pub cursor: usize,
    pub prefix: String,
    pub items: Vec<CompletionItem>,
}

/// The completions for `sql` at `offset` (`explicit`: the completion shortcut). `None` when the
/// trigger policy says no or nothing is offered.
pub fn compute(shared: &CompletionShared, sql: &str, offset: usize, explicit: bool) -> Option<Computed> {
    compute_with_requests(shared, sql, offset, explicit).0
}

/// [`compute`], plus the metadata of other databases and schemas the position needs and
/// [`CompletionShared::namespaces`] does not have yet (QE's background refresh, QE:5225).
pub fn compute_with_requests(
    shared: &CompletionShared,
    sql: &str,
    offset: usize,
    explicit: bool,
) -> (Option<Computed>, Vec<namespace::Request>) {
    let mut offset = offset.min(sql.len());
    while !sql.is_char_boundary(offset) {
        offset -= 1;
    }
    let db = shared.database_type.map(database_type_name);
    // QE `shouldTriggerSqlCompletionForPosition`; the shortcut opens anywhere but a comment or string.
    let allowed = if explicit {
        !completion::context::is_suppressed(sql, offset, db, None)
            || completion::context::sequence_literal_context(sql, offset, db).is_some()
    } else {
        trigger::should_auto_open(sql, offset, "", shared.settings.trigger, shared.database_type)
    };
    if !allowed {
        return (None, Vec::new());
    }
    let input = ProviderInput {
        schema: &shared.schema.0,
        translations: &shared.translations,
        snippets: Some(&shared.snippets),
        dialect: Some(code_mirror_dialect(db)),
        database_type: db,
        keyword_case: shared.settings.keyword_case,
        function_case: shared.settings.function_case,
        auto_alias_tables: shared.settings.auto_alias,
        namespaces: Some(&shared.namespaces),
    };
    let history = global_history().lock().map(|history| history.clone()).unwrap_or_default();
    let mut result = complete_at(sql, offset, &input, &history);
    let requests = std::mem::take(&mut result.requests);
    if result.items.is_empty() {
        return (None, requests);
    }
    let prefix = result.context.as_ref().map(|context| context.prefix.clone()).unwrap_or_default();
    let next = sql[offset..].chars().next();
    let insert_space = shared.settings.insert_space;
    let items = result
        .items
        .into_iter()
        .map(|mut item| {
            let mut end = offset;
            // `replaceClosingQuote`: the accept overwrites the quote the user already has (QE:4522).
            if item.replace_closing_quote.is_some() && next == item.replace_closing_quote {
                end += next.map_or(0, char::len_utf8);
            }
            let following = sql[end..].chars().next();
            item.insert = append_completion_space(&item.insert, insert_space, item.kind.as_str(), following);
            item.replace = result.from..end;
            item
        })
        .collect();
    (Some(Computed { from: result.from, cursor: offset, prefix, items }), requests)
}

/// The provider installed on the editor input. It answers no items; it records the trigger and
/// hands it to the editor once the input's update is over.
pub struct SqlCompletionProvider {
    pub shared: Rc<RefCell<CompletionShared>>,
    pub editor: WeakEntity<super::SqlEditor>,
}

impl CompletionProvider for SqlCompletionProvider {
    fn completions(
        &self,
        _: &Rope,
        _: usize,
        trigger: CompletionContext,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<gpui_kit::Result<CompletionResponse>> {
        let explicit = trigger.trigger_kind == CompletionTriggerKind::INVOKED;
        {
            let mut shared = self.shared.borrow_mut();
            shared.request = Some(shared.request.unwrap_or(false) || explicit);
        }
        let editor = self.editor.clone();
        cx.defer(move |cx| {
            let _ = editor.update(cx, |editor, cx| editor.schedule_completion_update(cx));
        });
        Task::ready(Ok(CompletionResponse::Array(Vec::new())))
    }

    /// Always ask: the editor applies the trigger policy itself.
    fn is_completion_trigger(&self, _: usize, _: &str, _: &mut App) -> bool {
        true
    }
}

/// Records an accepted item in the app-wide history (`recordCompletionSelection`, QE:4491).
pub(crate) fn record_accept(item: &CompletionItem) {
    if let Ok(mut history) = global_history().lock() {
        history.record_selection(&item.label, item.kind.as_str());
    }
}
