//! SQL editor: gpui-component code editor in SQL mode with schema completion.
//!
//! Editing behavior follows the Vue/CodeMirror query editor; see [`behavior`] and [`fold`].

pub mod behavior;
mod command_actions;
#[cfg(test)]
mod command_tests;
pub mod commands;
pub mod completion;
mod completion_popup;
pub mod context_menu;
pub mod delimited_list_dialog;
pub mod fold;
mod format;
mod hover;
pub mod hover_sql;
pub mod insert_hints;
mod intention_menu;
mod multi_cursor;
#[cfg(test)]
mod multi_cursor_tests;
pub mod navigation;
#[cfg(test)]
mod navigation_tests;
pub mod redis_completion;
mod search_panel;
mod semantic;
mod signature_popover;
pub mod snippet_session;
pub mod sql_completion;
pub mod statement_ui;
mod table_drop;
pub mod themes;
pub mod vim;
pub mod zoom;

use std::{cell::RefCell, rc::Rc};

use dbx_core::models::connection::DatabaseType;

use crate::settings::editor::EditorSettingsView;

use gpui_kit::component::input::{set_language_config, set_language_provider, Editor, EditorState, Enter, InputEvent};
use gpui_kit::{
    actions, div, prelude::*, App, Context, DispatchPhase, Entity, EntityInputHandler, EventEmitter, FocusHandle,
    Focusable, KeyBinding, ScrollEvent, Subscription, Task, Window,
};

pub use behavior::EditorBehavior;
pub use completion::{CompletionItem, ItemKind, SchemaCache};

actions!(sql_editor, [RunQuery, RunQueryInNewResult, SqlSingleQuote]);

const CONTEXT: &str = "SqlEditor";
/// The key context the execute shortcuts live in (`SqlEditor` around gpui-component's `Input`).
const EXECUTE_CONTEXT: &str = "SqlEditor > Input";
/// Built into gpui-component's highlighter by the `tree-sitter-sql` feature
/// (tree-sitter-sequel), so no runtime registration is needed.
const LANGUAGE: &str = "sql";

/// Registers the `'` binding, the registry's key bindings (`workspace::shortcuts::rebind`: the
/// editor scope lives in `SqlEditor > Input`), the SQL bracket-pairing rules and DBX's language
/// service (replacing gpui-component's; see [`behavior::DbxLanguages`]).
///
/// Call once after `gpui_kit::init(cx)`: the bindings must be registered after gpui-component's
/// `Input` bindings so they beat `secondary-enter` (newline) at the same key-context depth. The
/// keys follow `EditorSettings.shortcuts`: the registry defaults until the settings exist, and
/// rebound whenever they change.
pub fn init(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("'", SqlSingleQuote, Some(EXECUTE_CONTEXT))]);
    // `createQueryEditorSearchKeymap`: `Mod-h` opens the replace row (on macOS `Cmd-H` hides the app).
    #[cfg(not(target_os = "macos"))]
    cx.bind_keys([KeyBinding::new("ctrl-h", gpui_kit::component::input::Replace, Some(EXECUTE_CONTEXT))]);
    crate::workspace::shortcuts::rebind(cx);
    cx.observe_global::<EditorSettingsView>(crate::workspace::shortcuts::rebind).detach();
    set_language_provider(Rc::new(behavior::DbxLanguages), cx);
    set_language_config(LANGUAGE, behavior::sql_language_config(), cx);
}

/// SQL code editor. Emits [`RunQuery`] on `executeSql` (`Mod+Enter`) and [`RunQueryInNewResult`]
/// on `executeSqlInNewResultTab` (`Mod+\`).
pub struct SqlEditor {
    input: Entity<EditorState>,
    /// What SQL completion reads (schema, database type, settings), shared with the provider.
    completion: Rc<RefCell<sql_completion::CompletionShared>>,
    /// The running snippet session ([`snippet_session`]): Tab / Shift+Tab move between its fields.
    snippet: Option<snippet_session::ActiveSnippet>,
    /// The DBX completion popup ([`completion_popup`]) and where it is anchored.
    completion_popup: Option<crate::sql::completion::popup::PopupModel>,
    completion_anchor: Option<completion_popup::PopupAnchor>,
    completion_scroll: gpui_kit::ScrollHandle,
    /// Other databases' schemas and tables completion is loading ([`completion_popup`]).
    namespace_loads: completion_popup::NamespaceLoads,
    /// A popup update is queued for the end of the current update.
    completion_update_scheduled: bool,
    /// The next typed edit does not open the popup (QE's 750 ms `suppressNextSqlCompletionAutoStart`
    /// after Enter closed it, QE:2402).
    suppress_next_typed_completion: bool,
    auto_close_brackets: bool,
    /// Background fold computation for documents over [`fold::SYNC_MAX_BYTES`].
    fold_task: Option<Task<()>>,
    /// Font, size and theme from the editor settings ([`Self::apply_settings`]).
    look: themes::EditorLook,
    /// The resolved theme for the current look, app appearance and palette.
    theme_cache: Option<themes::ResolvedEditorTheme>,
    /// Behavior from [`Self::apply_settings`], applied at the next render (it needs the window).
    pending_behavior: Option<EditorBehavior>,
    /// The connection's type: QueryEditor's `props.databaseType` (the Enter rule).
    database_type: Option<DatabaseType>,
    read_only: bool,
    /// Cmd / Ctrl + wheel zoom (`QueryEditor.vue:6627`): the gesture guard, the size waiting to be
    /// saved and the 160 ms commit timer ([`zoom`]).
    wheel_guard: zoom::WheelZoomGuard,
    zoom_commit: zoom::ZoomCommit,
    zoom_timer: Option<Task<()>>,
    /// Format / compress requests in flight: a result is applied only while its ticket is current (Ruling R4).
    format_requests: crate::sql_format::FormatRequests,
    /// The selection the last input notify saw: a move makes a format in flight stale (B7).
    format_selection: std::ops::Range<usize>,
    /// The completion-metadata load the editor waits for (Ruling R4: an older load never lands).
    schema_generation: u64,
    /// Semantic diagnostics and alias highlights ([`semantic`], Task 7c).
    semantic: semantic::SemanticState,
    /// The Redis completion source and its request counter ([`redis_completion`]).
    redis: redis_completion::RedisState,
    /// The open intention menu ([`intention_menu`]).
    intention_menu: Option<intention_menu::IntentionMenu>,
    /// INSERT value hints ([`insert_hints`], Task 7b) and the metadata they and the hover load from.
    insert_hints: insert_hints::HintsState,
    metadata: Option<insert_hints::MetadataSource>,
    /// Signature help ([`signature_popover`]) and the table hover ([`hover`]).
    signature: signature_popover::SignatureState,
    hover: hover::HoverState,
    /// The find and replace panel ([`search_panel`], Task 9a).
    search_panel: search_panel::SearchPanel,
    /// The whole selection of a multi-range command while it is still the editor's ([`command_actions`]).
    multi_selection: Option<commands::Selection>,
    /// Pointer gestures, the mirror's text and the selection-match highlight ([`multi_cursor`], Task 9b).
    multi_cursor: multi_cursor::MultiCursorState,
    /// Mod+click object navigation: the pointing-hand state ([`navigation`]).
    navigation: navigation::NavigationState,
    /// Vim mode while `vimModeEnabled` is on ([`vim`], Task 9b).
    vim: Option<Box<vim::editor::EditorVim>>,
    /// Run buttons, the current statement frame and the range highlights ([`statement_ui`], Task 8).
    statement_ui: statement_ui::StatementUi,
    /// The editor context menu ([`context_menu`], Task 8).
    context_menu: context_menu::ContextMenuState,
    /// The drop caret of a table reference dragged over the editor, relative to the editor box
    /// ([`table_drop`]).
    table_drop_caret: Option<gpui_kit::Bounds<gpui_kit::Pixels>>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<RunQuery> for SqlEditor {}
impl EventEmitter<RunQueryInNewResult> for SqlEditor {}

/// A user SQL shortcut fired: `emitExecutionRequest(sql)` (`QueryEditor.vue:2214`).
pub struct RunSqlShortcutRequest(pub String);

impl EventEmitter<RunSqlShortcutRequest> for SqlEditor {}

/// The `explainSql` shortcut fired (`Mod+E`, `emit("explain")`, `QueryEditor.vue:2232-2241`). The owner
/// decides whether it may run (`canExplain`, `ContentArea.vue:1344`).
pub struct ExplainSqlRequest;

impl EventEmitter<ExplainSqlRequest> for SqlEditor {}

/// One entry of the editor context menu (`QueryEditor.vue` `contextMenuItems`): the i18n label,
/// the icon, the shortcut registry id and whether it can run now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditorMenuEntry {
    pub label_key: &'static str,
    pub icon: crate::icons::IconName,
    pub shortcut_id: &'static str,
    pub enabled: bool,
}

/// The text changed by typing, pasting or undo (`set_text` emits none): the query tab refreshes its toolbar.
pub struct TextChanged;

impl EventEmitter<TextChanged> for SqlEditor {}

impl SqlEditor {
    /// An editor with the default editor settings.
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::with_behavior(&EditorBehavior::defaults(), window, cx)
    }

    pub fn with_behavior(behavior: &EditorBehavior, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let completion = Rc::new(RefCell::new(sql_completion::CompletionShared::new()));
        if let Some(view) = cx.try_global::<EditorSettingsView>() {
            completion.borrow_mut().settings = sql_completion::settings_from_view(view);
            sql_completion::apply_snippet_settings(&mut completion.borrow_mut(), view);
        }
        let hover_provider = Rc::new(hover::SqlHoverProvider { editor: cx.weak_entity() });
        let provider =
            Rc::new(sql_completion::SqlCompletionProvider { shared: completion.clone(), editor: cx.weak_entity() });
        let search_panel = search_panel::SearchPanel::new(window, cx);
        let input = cx.new(|cx| {
            // The find and replace panel is DBX's own ([`search_panel`]), not gpui-base's.
            let mut state =
                behavior::configure(EditorState::new(window, cx).language(LANGUAGE).searchable(false), behavior);
            state.set_highlighter_factory(fold::SqlHighlighter::factory(), cx);
            state.lsp_mut().completion_provider = Some(provider);
            state.lsp_mut().hover_provider = Some(hover_provider);
            state
        });
        let mut subscriptions = vec![cx.subscribe(&input, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.format_requests.invalidate();
                this.refresh_folds(cx);
                if std::mem::take(&mut this.suppress_next_typed_completion) {
                    this.completion.borrow_mut().request.take_if(|explicit| !*explicit);
                }
                // An open popup follows every edit (typing refilters, deleting too).
                if this.completion_popup.is_some() {
                    this.schedule_completion_update(cx);
                }
                this.semantic_text_changed(cx);
                this.insert_hints_text_changed(cx);
                this.signature_text_changed(cx);
                this.search_text_changed(cx);
                this.dismiss_hover(cx);
                this.statement_ui_text_changed(cx);
                cx.emit(TextChanged);
            }
        })];
        // Task 9b: the multi-selection mirror and vim follow every edit the input reports.
        subscriptions.push(cx.subscribe(&input, |this, _, event: &gpui_kit::component::input::InputEditsEvent, cx| {
            this.multi_cursor_edits(event, cx);
            this.vim_input_edits(event, cx);
        }));
        subscriptions.push(cx.observe_in(&input, window, |this, _, window, cx| {
            this.multi_cursor_notified(cx);
            this.vim_input_notified(window, cx);
        }));
        // Vim takes every key of a focused editor before any binding (codemirror-vim at `Prec.highest`).
        {
            let weak = cx.entity().downgrade();
            subscriptions.push(cx.intercept_keystrokes(move |event, window, cx| {
                let taken =
                    weak.update(cx, |this, cx| this.vim_intercept(&event.keystroke, window, cx)).unwrap_or(false);
                if taken {
                    cx.stop_propagation();
                }
            }));
        }
        subscriptions.push(cx.observe(&input, |this, _, cx| {
            this.snippet_follow(cx);
            this.completion_caret_moved(cx);
            this.semantic_input_notified(cx);
            this.insert_hints_input_notified(cx);
            this.signature_input_notified(cx);
            this.statement_ui_input_notified(cx);
            // `currentView.state !== originalState` (QE:3626, 3653): a caret or selection move drops
            // a format / compress result still on its way.
            let selection = this.input.read(cx).selected_range();
            if selection != this.format_selection {
                this.format_selection = selection;
                this.format_requests.invalidate();
            }
        }));
        subscriptions.extend(semantic::subscriptions(&input, window, cx));
        subscriptions.extend(insert_hints::subscriptions(cx));
        subscriptions.extend(signature_popover::subscriptions(&input, window, cx));
        subscriptions.push(cx.on_blur(&input.focus_handle(cx), window, |this, _, cx| {
            this.dismiss_hover(cx);
            this.set_navigation_hover(false, cx);
        }));
        // `closeOnBlur`.
        let input_focus = input.focus_handle(cx);
        subscriptions.push(cx.on_blur(&input_focus, window, |this, _, cx| this.close_completion(cx)));
        // QueryEditor reconfigures its compartments when the applied `EditorSettings` change.
        let look = match cx.try_global::<EditorSettingsView>().map(themes::EditorLook::from_settings) {
            Some(look) => {
                subscriptions.push(cx.observe_global::<EditorSettingsView>(|this, cx| {
                    let view = cx.global::<EditorSettingsView>().clone();
                    this.apply_settings(&view, cx);
                }));
                look
            }
            None => themes::EditorLook::defaults(),
        };
        let context_menu = context_menu::ContextMenuState::new(cx);
        let vim_on = cx.try_global::<EditorSettingsView>().is_some_and(EditorSettingsView::vim_mode_enabled);
        let mut editor = Self {
            input,
            completion,
            snippet: None,
            completion_popup: None,
            completion_anchor: None,
            completion_scroll: gpui_kit::ScrollHandle::new(),
            namespace_loads: Default::default(),
            completion_update_scheduled: false,
            suppress_next_typed_completion: false,
            auto_close_brackets: behavior.auto_close_brackets,
            fold_task: None,
            look,
            theme_cache: None,
            pending_behavior: None,
            database_type: None,
            read_only: false,
            wheel_guard: zoom::WheelZoomGuard::default(),
            zoom_commit: zoom::ZoomCommit::default(),
            zoom_timer: None,
            format_requests: crate::sql_format::FormatRequests::default(),
            format_selection: 0..0,
            schema_generation: 0,
            semantic: semantic::SemanticState::default(),
            redis: redis_completion::RedisState::default(),
            intention_menu: None,
            insert_hints: Default::default(),
            metadata: None,
            signature: Default::default(),
            hover: Default::default(),
            search_panel,
            multi_selection: None,
            multi_cursor: Default::default(),
            navigation: Default::default(),
            vim: None,
            statement_ui: Default::default(),
            context_menu,
            table_drop_caret: None,
            _subscriptions: subscriptions,
        };
        // Task 8: the run-statement gutter and the context menu.
        editor.install_statement_gutter(cx);
        let menu = editor.install_context_menu(window, cx);
        editor._subscriptions.push(menu);
        editor.set_vim_enabled(vim_on, cx);
        editor
    }

    /// The `wheel` handler of `QueryEditor.vue:6627`: with Cmd / Ctrl held for the whole gesture the
    /// font size follows the wheel live and is saved 160 ms after the last tick. Returns whether
    /// the tick was taken (the editor then does not scroll).
    fn wheel_zoom(&mut self, event: &ScrollEvent, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.read_only {
            return false;
        }
        let has_modifier = event.modifiers.platform || event.modifiers.control;
        if !self.wheel_guard.accepts(has_modifier, std::time::Instant::now()) {
            return false;
        }
        let delta_y = zoom::dom_delta_y(f32::from(event.delta.pixel_delta(window.rem_size()).y));
        let next = zoom::font_size_from_wheel_delta(f64::from(self.look.font_size), delta_y) as f32;
        // `applyLiveFontSize`.
        if self.look.font_size != next {
            self.look.font_size = next;
            cx.notify();
        }
        // `scheduleFontSizeCommit`: only the newest timer commits.
        let generation = self.zoom_commit.schedule(f64::from(next));
        self.zoom_timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(zoom::ZOOM_COMMIT_DELAY).await;
            let _ = this.update(cx, |this, cx| this.commit_zoom(generation, cx));
        }));
        true
    }

    /// The commit of `createEditorZoomCommitScheduler`: `updateEditorSettings({ fontSize })` unless
    /// the stored size already is it.
    fn commit_zoom(&mut self, generation: u64, cx: &mut Context<Self>) {
        let Some(size) = self.zoom_commit.fire(generation) else { return };
        self.zoom_timer = None;
        let stored = cx.try_global::<EditorSettingsView>().map(EditorSettingsView::font_size);
        if stored == Some(size as f32) {
            return;
        }
        crate::grid::update_grid_setting("fontSize", serde_json::json!(size), cx);
    }

    /// The Settings page's live preview (`EditorSettingsDialog.vue:5143`): read-only, and styled
    /// only by the draft it is given ([`Self::apply_settings`]), not by the applied settings.
    pub fn preview(settings: &EditorSettingsView, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut editor = Self::with_behavior(&EditorBehavior::from_settings(settings), window, cx);
        editor._subscriptions.truncate(1);
        editor.look = themes::EditorLook::from_settings(settings);
        editor.read_only = true;
        editor
    }

    /// `EditorState.readOnly.of(true)` (`DdlViewDialog.vue:228`): a read-only editor takes no edit,
    /// replace or format command, but still selects, copies and searches. `set_text` still works.
    pub fn set_read_only(&mut self, read_only: bool, cx: &mut Context<Self>) {
        self.read_only = read_only;
        self.input.update(cx, |input, cx| input.set_readonly(read_only, cx));
        cx.notify();
    }

    pub fn is_read_only(&self) -> bool {
        self.read_only
    }

    /// Reconfigures font family, size, line numbers, word wrap, auto-close brackets and theme from
    /// `s` (QueryEditor's font / theme / line-number / wrap / closeBrackets compartments). Rows are
    /// `fontSize * 1.6` (`buildEditorFontThemeRules`).
    pub fn apply_settings(&mut self, s: &EditorSettingsView, cx: &mut Context<Self>) {
        let behavior = EditorBehavior::from_settings(s);
        self.auto_close_brackets = behavior.auto_close_brackets;
        self.pending_behavior = Some(behavior);
        self.completion.borrow_mut().settings = sql_completion::settings_from_view(s);
        sql_completion::apply_snippet_settings(&mut self.completion.borrow_mut(), s);
        self.set_vim_enabled(s.vim_mode_enabled(), cx);
        let live_size = self.look.font_size;
        self.look = themes::EditorLook::from_settings(s);
        // A wheel zoom waiting to be saved keeps its live size (`QueryEditor.vue:7193`).
        if self.zoom_commit.has_pending() {
            self.look.font_size = live_size;
        }
        cx.notify();
    }

    /// The connection's database type (QueryEditor's `props.databaseType`), used by Enter.
    pub fn set_database_type(&mut self, db: Option<DatabaseType>, cx: &mut Context<Self>) {
        self.database_type = db;
        self.completion.borrow_mut().database_type = db;
        self.schedule_semantic_diagnostics(semantic::DIAGNOSTICS_DELAY_MS, cx);
        self.schedule_statement_split(cx);
        cx.notify();
    }

    pub fn database_type(&self) -> Option<DatabaseType> {
        self.database_type
    }

    /// The font, size and theme last applied.
    pub fn look(&self) -> &themes::EditorLook {
        &self.look
    }

    /// Applies changed editor settings (line numbers, word wrap, auto-close).
    pub fn set_behavior(&mut self, behavior: &EditorBehavior, window: &mut Window, cx: &mut Context<Self>) {
        self.auto_close_brackets = behavior.auto_close_brackets;
        self.input.update(cx, |input, cx| behavior::apply(input, behavior, window, cx));
    }

    pub fn text(&self, cx: &App) -> String {
        self.input.read(cx).value().to_string()
    }

    /// The laid-out editor row height (tests outside this module).
    #[cfg(test)]
    pub(crate) fn row_height(&self, cx: &App) -> Option<gpui_kit::Pixels> {
        self.input.read(cx).line_height()
    }

    pub fn set_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.input.update(cx, |input, cx| input.set_value(text.to_string(), window, cx));
        // The statement split (run buttons, the current-statement frame) follows the text too.
        self.statement_ui_text_changed(cx);
        // `set_value` emits no Change. A small document gets its folds from the highlighter
        // on the next render; a large one from the background.
        if text.len() > fold::SYNC_MAX_BYTES {
            self.refresh_folds(cx);
        }
    }

    /// Installs the full fold-candidate list (gpui-base only refreshes the edited lines).
    /// Synchronous up to [`fold::SYNC_MAX_BYTES`]; larger documents are folded in the
    /// background once edits pause, so a keystroke never waits for a full scan.
    fn refresh_folds(&mut self, cx: &mut Context<Self>) {
        let text = self.input.read(cx).text().clone();
        if text.len() <= fold::SYNC_MAX_BYTES {
            self.fold_task = None;
            let candidates = fold::fold_candidates(&text.to_string());
            self.input.update(cx, |input, cx| input.apply_highlighter_fold_candidates(candidates, cx));
            return;
        }
        // Replacing the task drops (cancels) the previous one.
        self.fold_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(fold::BACKGROUND_DEBOUNCE).await;
            let candidates =
                cx.background_executor().spawn(async move { fold::fold_candidates(&text.to_string()) }).await;
            let _ = this.update(cx, |this, cx| {
                this.input.update(cx, |input, cx| input.apply_highlighter_fold_candidates(candidates, cx));
            });
        }));
    }

    /// Caret byte offset.
    pub fn cursor(&self, cx: &App) -> usize {
        self.input.read(cx).cursor()
    }

    /// The selection as byte offsets (empty at the caret).
    pub fn selection(&self, cx: &App) -> std::ops::Range<usize> {
        self.input.read(cx).selected_range()
    }

    /// The selected text (empty without a selection).
    pub fn selected_text(&self, cx: &App) -> String {
        let text = self.input.read(cx).value().to_string();
        text.get(self.selection(cx)).unwrap_or_default().to_string()
    }

    /// Selects `range` (byte offsets); an empty range places the caret.
    pub fn select(&self, range: std::ops::Range<usize>, cx: &mut Context<Self>) {
        self.input.update(cx, |input, cx| input.set_selected_range(range, cx));
    }

    /// The scroll position as `(scrollTop, scrollLeft)` in pixels (`EditorView.scrollDOM`, saved with
    /// the open tab).
    pub fn viewport(&self, cx: &App) -> (f64, f64) {
        let offset = self.input.read(cx).scroll_offset();
        // GPUI scrolls with a negative offset. Saved in design px (R1), as Vue's zoomed CSS px.
        let s = crate::workspace::metrics::rem_scale(cx);
        (f64::from((-f32::from(offset.y)).max(0.0) / s), f64::from((-f32::from(offset.x)).max(0.0) / s))
    }

    /// Scrolls to `(scrollTop, scrollLeft)`; applied after the next layout and clamped by it.
    pub fn set_viewport(&self, scroll_top: f64, scroll_left: f64, cx: &mut Context<Self>) {
        // Design px (R1) to window px.
        let s = crate::workspace::metrics::rem_scale(cx);
        let offset = gpui_kit::point(
            gpui_kit::px(-(scroll_left.max(0.0) as f32) * s),
            gpui_kit::px(-(scroll_top.max(0.0) as f32) * s),
        );

        self.input.update(cx, |input, cx| input.set_scroll_offset(offset, cx));
    }

    /// Replaces the schema used for completion (e.g. after `SchemaCache::load`).
    pub fn set_schema(&mut self, schema: SchemaCache) {
        self.clear_namespace_loads();
        self.completion.borrow_mut().schema = schema;
        self.semantic.schema_changed();
    }

    /// Starts a completion-metadata load: the returned generation is the one
    /// [`Self::set_schema_for`] accepts (Ruling R4).
    pub fn begin_schema_load(&mut self) -> u64 {
        self.schema_generation += 1;
        self.schema_generation
    }

    /// Installs a loaded schema unless a newer load started since. Returns whether it landed.
    pub fn set_schema_for(&mut self, generation: u64, schema: SchemaCache) -> bool {
        if generation != self.schema_generation {
            return false;
        }
        self.set_schema(schema);
        true
    }

    /// The completion translations (`editor.completion.*` in the app language).
    pub fn set_completion_translations(&mut self, translations: crate::sql::completion::Translations) {
        self.completion.borrow_mut().translations = translations;
    }

    /// `acceptCompletion` (Tab, QE:2429 `acceptCompletionOrNextSnippetField`): accepts the selected
    /// (or first) row while the popup is open; otherwise the key goes on (indentation).
    fn accept_completion(
        &mut self,
        _: &crate::shortcuts::actions::AcceptCompletion,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A non-empty selection belongs to snippet navigation or block indentation, not to word
        // completion (QE:2431).
        let selection_empty = self.input.read(cx).selected_range().is_empty();
        if selection_empty && self.completion_tab(window, cx) {
            return;
        }
        if !self.snippet_move(true, cx) {
            cx.propagate();
        }
    }

    /// `expandSelectStar` (`Mod+Shift+X`): the `*` at the caret becomes the column list of its
    /// tables (QE:2887). Nothing happens when the columns are not known.
    fn expand_select_star(
        &mut self,
        _: &crate::shortcuts::actions::ExpandSelectStar,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let cursor = self.cursor(cx);
        if !self.read_only && !self.expand_select_star_at(cursor, window, cx) {
            cx.propagate();
        }
    }

    /// `starExpansionTarget` at `offset` (the caret, or the right-click position): the `*` range
    /// and its column list, when the columns are known.
    pub fn star_expansion_target(&self, offset: usize, cx: &App) -> Option<(std::ops::Range<usize>, String)> {
        let text = self.text(cx);
        let shared = self.completion.borrow();
        let at = |position: usize| {
            crate::sql::completion::select_star_expansion(&text, position, &shared.schema.0, shared.database_type)
        };
        at(offset).or_else(|| (text.get(offset..offset + 1) == Some("*")).then(|| at(offset + 1)).flatten())
    }

    /// Expands the `*` at `offset` (`expandSelectStar(target)`). `false` when there is none.
    pub fn expand_select_star_at(&mut self, offset: usize, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.read_only {
            return false;
        }
        let Some((range, columns)) = self.star_expansion_target(offset, cx) else { return false };
        self.input.update(cx, |input, cx| {
            input.set_selected_range(range.clone(), cx);
            // The silent, atomic path: no auto-close, no completion start, its own undo step (C-3).
            input.replace(columns, window, cx);
        });
        true
    }

    /// The editor context menu's "Expand SELECT *" entry (QE:2029-2035), for Task 8's menu: it
    /// sits after the object actions and before the separator above "Comment selection"; its
    /// action is [`Self::expand_select_star_at`] with the same `offset`.
    pub fn expand_select_star_menu_entry(&self, offset: usize, cx: &App) -> EditorMenuEntry {
        EditorMenuEntry {
            label_key: "editor.contextMenu.expandSelectStar",
            icon: crate::icons::IconName::Table2,
            shortcut_id: "expandSelectStar",
            enabled: self.star_expansion_target(offset, cx).is_some(),
        }
    }

    fn run_query(&mut self, _: &RunQuery, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(RunQuery);
    }

    fn run_query_in_new_result(&mut self, _: &RunQueryInNewResult, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(RunQueryInNewResult);
    }

    /// `insertLineBelow` (default `Shift+Enter`, bound by the registry in `SqlEditor > Input`).
    fn insert_line_below(
        &mut self,
        _: &crate::shortcuts::actions::InsertLineBelow,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let handled = self.input.update(cx, |input, cx| {
            if !input.is_editable() {
                return false;
            }
            let (at, insertion) = behavior::line_below_insertion(input.text(), input.cursor());
            input.set_selected_range(at..at, cx);
            input.replace_text_in_range(None, &insertion, window, cx);
            true
        });
        if !handled {
            cx.propagate();
        }
    }

    /// `runSqlShortcutAction` (`QueryEditor.vue:2206-2216`): with a non-empty selection, the
    /// shortcut's SQL with `${table}` replaced by the trimmed selection is executed; without one
    /// the key goes on. A read-only editor swallows it.
    fn run_sql_shortcut(
        &mut self,
        action: &crate::shortcuts::actions::RunSqlShortcut,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.read_only {
            return;
        }
        let Some(settings) = cx.try_global::<EditorSettingsView>() else {
            cx.propagate();
            return;
        };
        let Some(item) = settings.sql_shortcuts().into_iter().find(|item| item.id == action.0) else {
            cx.propagate();
            return;
        };
        let selected = self.selected_text(cx);
        if selected.trim().is_empty() {
            cx.propagate();
            return;
        }
        let sql = crate::shortcuts::sql_shortcuts::resolve_template(&item.sql, &selected);
        cx.emit(RunSqlShortcutRequest(sql));
    }

    /// `explainSql` (default `Mod+E`): asks the owner to explain. A read-only editor has no explain
    /// handler in Vue (`enableExplainShortcut` is set only by the content area), so it asks anyway;
    /// the owner's `canExplain` gate decides.
    fn explain_sql_action(
        &mut self,
        _: &crate::shortcuts::actions::ExplainSql,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.emit(ExplainSqlRequest);
    }

    /// QueryEditor's Enter, taken before gpui-base's own Enter handler:
    /// - plain Enter: `handleEnter` -> `insertQueryEditorNewline`, unless a completion or
    ///   code-action menu is open (CodeMirror accepts the completion first too);
    /// - Shift+Enter reaches here only when `insertLineBelow` is bound elsewhere; CodeMirror's
    ///   default keymap then inserts a newline, as plain Enter does.
    ///
    /// The secondary Enter stays with gpui-base.
    fn enter(&mut self, action: &Enter, window: &mut Window, cx: &mut Context<Self>) {
        if action.secondary {
            return;
        }
        // `handleEnter` (QE:2360): an open popup takes Enter first.
        if self.completion_enter(window, cx) == Some(true) {
            cx.stop_propagation();
            return;
        }
        let database_type = self.database_type;
        let handled = self.input.update(cx, |input, cx| {
            if !input.is_editable() {
                return false;
            }
            if input.code_action_menu_state().open {
                return false;
            }
            let insertion = behavior::newline_insertion_for(input.text(), input.selected_range(), database_type);
            // The typing path: replaces every cursor's selection as one undo step.
            input.replace_text_in_range(None, &insertion, window, cx);
            true
        });
        if handled {
            cx.stop_propagation();
        }
    }

    /// An Enter the input lets bubble (its code-action menu accepts and propagates) inserts no
    /// newline afterwards, as CodeMirror's accept inserts none: the bubbling Enter ends here.
    fn swallow_enter(&mut self, _: &Enter, _: &mut Window, _: &mut Context<Self>) {}

    /// QueryEditor's `Prec.highest` `'` binding (`handleSqlSingleQuote`). Anything it does not
    /// handle propagates and is typed normally.
    fn single_quote(&mut self, _: &SqlSingleQuote, window: &mut Window, cx: &mut Context<Self>) {
        let auto_close = self.auto_close_brackets;
        let handled = self.input.update(cx, |input, cx| {
            if !input.is_editable() || !input.selected_range().is_empty() {
                return false;
            }
            let caret = input.cursor();
            match behavior::single_quote_action(input.text(), caret, auto_close) {
                behavior::SingleQuoteAction::Pass => false,
                behavior::SingleQuoteAction::SkipClosingQuote => {
                    input.set_selected_range(caret + 1..caret + 1, cx);
                    true
                }
                behavior::SingleQuoteAction::InsertEscapedQuote => {
                    // `insert` is the silent path: no pairing.
                    input.insert("'", window, cx);
                    true
                }
            }
        });
        if !handled {
            cx.propagate();
        }
    }
}

impl Focusable for SqlEditor {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.input.focus_handle(cx)
    }
}

impl Render for SqlEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(behavior) = self.pending_behavior.take() {
            self.input.update(cx, |input, cx| behavior::apply(input, &behavior, window, cx));
        }
        let theme = themes::ResolvedEditorTheme::current(&self.look, self.theme_cache.take(), cx);
        let style = theme.input_style(cx);
        let chrome = theme.chrome;
        self.theme_cache = Some(theme);
        let input = self.input.clone();
        let popup = self.render_completion_popup(window, cx);
        let intention_menu = self.render_intention_menu(window, cx);
        let hints = self.render_insert_hints(window, cx);
        let signature = self.render_signature_popover(window, cx);
        let hover = self.render_hover(window, cx);
        let statement_ui = self.render_statement_ui(window, cx);
        // The find panel sits beside the editor element, not inside it: the editor's key context and
        // action listeners (Enter, Tab, Escape ...) never see keys typed into its fields.
        let search = self.render_search_panel(window, cx);
        let editor = div()
            .key_context(CONTEXT)
            // The intention menu's keys come first while it is open (Task 7c).
            .capture_action(cx.listener(Self::capture_intention_up))
            .capture_action(cx.listener(Self::capture_intention_down))
            .capture_action(cx.listener(Self::capture_intention_enter))
            .capture_action(cx.listener(Self::capture_intention_escape))
            // Escape order (`queryEditorEscape.ts`): the find panel closes before the completion.
            .capture_action(cx.listener(Self::capture_search_escape))
            .on_action(cx.listener(Self::sql_intention_actions))
            .children(intention_menu)
            .on_action(cx.listener(Self::run_query))
            .on_action(cx.listener(Self::run_query_in_new_result))
            .capture_action(cx.listener(Self::enter))
            .on_action(cx.listener(Self::swallow_enter))
            .on_action(cx.listener(Self::single_quote))
            .on_action(cx.listener(Self::insert_line_below))
            .on_action(cx.listener(Self::run_sql_shortcut))
            .on_action(cx.listener(Self::explain_sql_action))
            .on_action(cx.listener(Self::format_sql_action))
            .on_action(cx.listener(Self::accept_completion))
            .on_action(cx.listener(Self::expand_select_star))
            // The editing commands (`command_actions`) and the find panel's shortcuts.
            .on_action(cx.listener(Self::on_toggle_line_comment))
            .on_action(cx.listener(Self::on_toggle_block_comment))
            .on_action(cx.listener(Self::on_join_lines))
            .on_action(cx.listener(Self::on_duplicate_line))
            .on_action(cx.listener(Self::on_delete_line))
            .on_action(cx.listener(Self::on_move_line_up))
            .on_action(cx.listener(Self::on_move_line_down))
            .on_action(cx.listener(Self::on_copy_line_up))
            .on_action(cx.listener(Self::on_copy_line_down))
            .on_action(cx.listener(Self::on_uppercase_selection))
            .on_action(cx.listener(Self::on_lowercase_selection))
            .on_action(cx.listener(Self::on_convert_naming_style))
            .on_action(cx.listener(Self::on_ex_paste))
            .on_action(cx.listener(Self::on_extend_selection))
            .on_action(cx.listener(Self::on_add_next_occurrence))
            .on_action(cx.listener(Self::on_select_all_occurrences))
            .on_action(cx.listener(Self::on_toggle_fold))
            .on_action(cx.listener(Self::on_find))
            .on_action(cx.listener(Self::on_replace))
            .capture_action(cx.listener(Self::capture_paste))
            // The completion popup's keys, ahead of the input's caret keys while it is open.
            .capture_action(cx.listener(Self::capture_completion_up))
            .capture_action(cx.listener(Self::capture_completion_down))
            .capture_action(cx.listener(Self::capture_completion_page_up))
            .capture_action(cx.listener(Self::capture_completion_page_down))
            .capture_action(cx.listener(Self::capture_completion_escape))
            // The cursors collapse only on an Escape that search, completion and snippet let
            // through (`queryEditorEscape.ts`; C-1): registered after them.
            .capture_action(cx.listener(Self::multi_cursor_escape))
            // The pointing hand of the Mod+click navigation leaves with the modifier (`QE:1347`).
            .on_modifiers_changed(cx.listener(|this, event: &gpui_kit::ModifiersChangedEvent, _, cx| {
                this.navigation_modifiers_changed(&event.modifiers, cx)
            }))
            // Tab / Shift+Tab walk the snippet fields when Tab is not `acceptCompletion` (QE:903-926).
            .capture_action(cx.listener(Self::snippet_indent))
            .capture_action(cx.listener(Self::snippet_outdent))
            .relative()
            .size_full()
            .children(popup)
            .children(hints)
            .children(signature)
            .children(hover)
            .children(statement_ui)
            .child(self.context_menu.menu.clone())
            // gpui-component's `Input` projects the app theme's editor style while rendering; this
            // canvas comes first in prepaint order, so the editor paints with the editor theme.
            .child(
                gpui_kit::canvas(
                    move |_, _, cx| input.update(cx, |input, _| input.set_editor_style(style)),
                    |_, _, _, _| {},
                )
                .absolute()
                .size_0(),
            )
            // Cmd / Ctrl + wheel zooms the font. The capture phase runs before the editor's own
            // scrolling, which then does not see the tick.
            .child({
                let weak = cx.entity().downgrade();
                gpui_kit::canvas(
                    |_, _, _| {},
                    move |bounds, _, window, _| {
                        let weak = weak.clone();
                        window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
                            if phase != DispatchPhase::Capture || !bounds.contains(&event.position) {
                                return;
                            }
                            let taken = weak.update(cx, |this, cx| this.wheel_zoom(event, window, cx)).unwrap_or(false);
                            if taken {
                                cx.stop_propagation();
                            }
                        });
                    },
                )
                .absolute()
                .size_full()
            })
            .child(
                Editor::new(&self.input)
                    .readonly(self.read_only)
                    .h_full()
                    .font_family(self.look.resolved_font_family(cx))
                    .text_size(crate::workspace::metrics::ds(self.look.font_size))
                    .line_height(gpui_kit::relative(themes::EDITOR_LINE_HEIGHT))
                    .text_color(chrome.foreground)
                    .bg(chrome.background),
            );
        // Ruling R8 pointer gestures (Cmd-click, Alt-click, Alt-drag), ahead of gpui-base's own.
        let editor = editor.child({
            let weak = cx.entity().downgrade();
            gpui_kit::canvas(
                |_, _, _| {},
                move |_, _, window, cx| {
                    let _ = weak.update(cx, |this, cx| this.install_pointer_gestures(window, cx));
                },
            )
            .absolute()
            .size_0()
        });
        // The vim status line under the editor (`vim({ status: true })`).
        let vim_status = self.render_vim_status(cx);
        // A sidebar row dragged over the editor (`table_drop`): the caret line follows the pointer,
        // the drop inserts the reference there.
        let drop_caret = self.table_drop_caret.filter(|_| cx.has_active_drag()).map(|caret| {
            div()
                .id("sql-editor-drop-caret")
                .debug_selector(|| "sql-editor-drop-caret".into())
                .absolute()
                .left(caret.origin.x)
                .top(caret.origin.y)
                .w(crate::workspace::metrics::ds_px(2., window))
                .h(caret.size.height)
                .rounded_full()
                .bg(crate::theme::with_opacity(crate::theme::DbxTheme::get(cx).primary, 0.7))
        });
        let editor = div()
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .debug_selector(|| "sql-editor-drop-target".into())
            .on_drag_move(cx.listener(
                |this,
                 event: &gpui_kit::DragMoveEvent<crate::sidebar::table_reference_drag::TableReferencePayload>,
                 window,
                 cx| {
                    this.table_drag_over(event.event.position, event.bounds, window, cx);
                },
            ))
            .on_drop(cx.listener(
                |this, payload: &crate::sidebar::table_reference_drag::TableReferencePayload, window, cx| {
                    let position = Some(window.mouse_position());
                    this.drop_table_reference(payload, position, window, cx);
                },
            ))
            .child(editor)
            .children(drop_caret);
        div().relative().size_full().flex().flex_col().child(editor).children(vim_status).children(search)
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::Cell, collections::HashMap};

    use gpui_kit::component::Rope;
    use gpui_kit::{TestAppContext, VisualTestContext};

    use super::*;

    /// Window rooted in `gpui_kit::component::Root`, as the app does (Input requires it).
    fn setup(cx: &mut TestAppContext) -> (Entity<SqlEditor>, VisualTestContext) {
        cx.update(|cx| {
            gpui_kit::component::init(cx);
            init(cx);
        });
        let editor = Rc::new(RefCell::new(None));
        let slot = editor.clone();
        let window = cx.add_window(move |window, cx| {
            let view = cx.new(|cx| SqlEditor::new(window, cx));
            *slot.borrow_mut() = Some(view.clone());
            gpui_kit::component::Root::new(view, window, cx)
        });
        let editor = editor.borrow_mut().take().expect("editor view");
        (editor, VisualTestContext::from_window(window.into(), cx))
    }

    /// R1: under the DBX theme the window rem is 16 px, and the editor stays at 13 px
    /// (`settingsStore.ts` `DEFAULT_EDITOR_SETTINGS.fontSize`). Rows are 1.6 × the font size
    /// (`buildEditorFontThemeRules` `lineHeight: "1.6"`): 20.8 px at 13 px.
    #[gpui_kit::test]
    fn editor_row_height_is_20_8(cx: &mut TestAppContext) {
        let (editor, mut cx) = setup(cx);
        cx.update(|window, cx| {
            crate::theme::apply(window, cx);
            editor.update(cx, |editor, cx| editor.set_text("select 1", window, cx));
        });
        cx.simulate_resize(gpui_kit::size(gpui_kit::px(800.), gpui_kit::px(600.)));
        assert_eq!(cx.update(|window, _| window.rem_size()), gpui_kit::px(16.));
        let line_height = cx.update(|_, cx| editor.read(cx).input.read(cx).line_height()).expect("laid out");
        // GPUI rounds a resolved line height to whole pixels (`TextStyle::line_height_in_pixels`),
        // so CSS's 1.6 x 13 = 20.8 px lays out as 21 px.
        assert_eq!(f32::from(line_height), 21., "row height {line_height:?}");
        assert_eq!(cx.update(|_, cx| editor.read(cx).look().font_size), 13.);
    }

    /// `QueryEditor.vue:6627`: Cmd + wheel changes the font size at once and saves it once, 160 ms
    /// after the last tick; without the modifier the wheel is left to the editor.
    #[gpui_kit::test]
    fn wheel_zoom_follows_live_and_saves_after_160_ms(cx: &mut TestAppContext) {
        use gpui_kit::{point, px, Modifiers, ScrollDelta, TouchPhase};
        cx.update(|cx| cx.set_global(EditorSettingsView::defaults()));
        let (editor, mut cx) = setup(cx);
        let tick = |dy: f32, cmd: bool| ScrollEvent {
            position: point(px(10.), px(10.)),
            delta: ScrollDelta::Pixels(point(px(0.), px(dy))),
            modifiers: Modifiers { platform: cmd, ..Modifiers::default() },
            touch_phase: TouchPhase::Moved,
            ..ScrollEvent::default()
        };
        let stored = |cx: &mut VisualTestContext| cx.update(|_, cx| cx.global::<EditorSettingsView>().font_size());
        let live = |cx: &mut VisualTestContext| cx.update(|_, cx| editor.read(cx).look().font_size);
        assert_eq!((live(&mut cx), stored(&mut cx)), (13., 13.));
        // GPUI's positive delta is DOM `deltaY < 0` (scrolling up): the font grows.
        let taken = cx.update(|window, cx| editor.update(cx, |e, cx| e.wheel_zoom(&tick(100., true), window, cx)));
        assert!(taken);
        let first = live(&mut cx);
        assert!(first > 13.);
        let taken = cx.update(|window, cx| editor.update(cx, |e, cx| e.wheel_zoom(&tick(100., true), window, cx)));
        assert!(taken && live(&mut cx) > first, "every tick follows the wheel");
        assert_eq!(stored(&mut cx), 13., "nothing is saved while the wheel moves");
        // Nothing is saved before the delay ...
        cx.executor().advance_clock(zoom::ZOOM_COMMIT_DELAY - std::time::Duration::from_millis(10));
        cx.run_until_parked();
        assert_eq!(stored(&mut cx), 13.);
        // ... and the live size is saved once it has passed.
        let target = live(&mut cx);
        cx.executor().advance_clock(std::time::Duration::from_millis(20));
        cx.run_until_parked();
        assert_eq!(stored(&mut cx), target);
        // The size is clamped to 24 however far the wheel goes.
        for _ in 0..40 {
            cx.update(|window, cx| editor.update(cx, |e, cx| e.wheel_zoom(&tick(500., true), window, cx)));
        }
        assert_eq!(live(&mut cx), 24.);
        // Without the modifier the tick is not taken (the same gesture started with it, and lost it).
        let taken = cx.update(|window, cx| editor.update(cx, |e, cx| e.wheel_zoom(&tick(100., false), window, cx)));
        assert!(!taken);
        // A new settings value does not undo the live size while a save is waiting.
        cx.update(|_, cx| cx.set_global(EditorSettingsView::defaults()));
        assert_eq!(live(&mut cx), 24.);
    }

    /// QueryEditor's Enter takes `props.databaseType`: inside a SQL Server routine batch a `;`
    /// does not finish the statement, so Enter keeps the indentation.
    #[gpui_kit::test]
    fn enter_rule_uses_connection_database_type(cx: &mut TestAppContext) {
        let (editor, mut cx) = setup(cx);
        let cx = &mut cx;
        let doc = "CREATE PROCEDURE p AS\nBEGIN\n  SELECT 1;";
        let enter = |db: Option<DatabaseType>, cx: &mut VisualTestContext| {
            cx.update(|window, cx| {
                editor.update(cx, |editor, cx| {
                    editor.set_database_type(db, cx);
                    editor.set_text(doc, window, cx);
                    editor.select(doc.len()..doc.len(), cx);
                });
                window.focus(&editor.focus_handle(cx), cx);
            });
            cx.simulate_keystrokes("enter");
            cx.update(|_, cx| editor.read(cx).text(cx))
        };
        // No type: the `;` ends a top-level statement, so the next line starts at column 0.
        assert_eq!(enter(None, cx), format!("{doc}\n"));
        assert_eq!(enter(Some(DatabaseType::SqlServer), cx), format!("{doc}\n  "));
        assert_eq!(cx.update(|_, cx| editor.read(cx).database_type()), Some(DatabaseType::SqlServer));
        assert!(behavior::sql_server_batch_starts_routine(
            "SELECT 1\nGO\n-- note\nCREATE OR ALTER PROC p AS SELECT 1;"
        ));
        assert!(!behavior::sql_server_batch_starts_routine("CREATE PROC p AS SELECT 1;\nGO\nSELECT 1;"));
    }

    /// `apply_settings` reconfigures font, size and theme (QueryEditor's compartments).
    #[gpui_kit::test]
    fn apply_settings_sets_font_size_and_theme(cx: &mut TestAppContext) {
        let (editor, mut cx) = setup(cx);
        let view = EditorSettingsView::from_stored(
            Some(&serde_json::json!({ "fontSize": 16, "theme": "nord", "showLineNumbers": false })),
            crate::settings::editor::Platform::Other,
        );
        cx.update(|_, cx| editor.update(cx, |editor, cx| editor.apply_settings(&view, cx)));
        cx.run_until_parked();
        let look = cx.update(|_, cx| editor.read(cx).look().clone());
        assert_eq!(look.font_size, 16.);
        assert_eq!(look.theme, themes::EditorThemeId::Nord);
        let line_height = cx.update(|_, cx| editor.read(cx).input.read(cx).line_height()).expect("laid out");
        // 1.6 x 16 = 25.6 px, rounded to whole pixels by GPUI.
        assert_eq!(f32::from(line_height), 26., "row height {line_height:?}");
        let resolved = cx.update(|_, cx| editor.read(cx).theme_cache.as_ref().map(|t| t.resolved.clone()));
        assert_eq!(resolved, Some(themes::EditorThemeId::Nord));
    }

    #[test]
    fn sql_highlighting_is_registered() {
        use gpui_kit::component::highlighter::{HighlightTheme, SyntaxHighlighter};

        // SyntaxHighlighter silently falls back to plain text if the grammar or query fails.
        let mut highlighter = SyntaxHighlighter::new(LANGUAGE);
        let rope = Rope::from("select id from users");
        highlighter.update(None, &rope, None);
        let styles = highlighter.styles(&(0..rope.len()), HighlightTheme::default_dark().as_ref());
        assert!(
            styles.iter().any(|(range, style)| *range == (0..6) && style.color.is_some()),
            "`select` should be highlighted as a keyword, got {styles:?}"
        );
    }

    #[gpui_kit::test]
    fn cmd_enter_emits_run_query_without_newline(cx: &mut TestAppContext) {
        let (editor, mut cx) = setup(cx);
        let cx = &mut cx;
        let fired = Rc::new(Cell::new(0));
        cx.update(|window, cx| {
            editor.update(cx, |editor, cx| editor.set_text("select 1", window, cx));
            let fired = fired.clone();
            cx.subscribe(&editor, move |_, _: &RunQuery, _| fired.set(fired.get() + 1)).detach();
            window.focus(&editor.focus_handle(cx), cx);
        });

        cx.simulate_keystrokes("cmd-enter");

        assert_eq!(fired.get(), 1);
        assert_eq!(cx.update(|_, cx| editor.read(cx).text(cx)), "select 1");
    }

    #[gpui_kit::test]
    fn fold_candidates_come_from_the_ported_service(cx: &mut TestAppContext) {
        let (editor, mut cx) = setup(cx);
        let cx = &mut cx;
        let is_candidate = |line: usize, cx: &mut VisualTestContext| {
            cx.update(|_, cx| editor.read(cx).input.read(cx).display_map().is_fold_candidate(line))
        };

        // A two-line statement folds in CodeMirror; tree-sitter needs three rows.
        cx.update(|window, cx| {
            editor.update(cx, |editor, cx| editor.set_text("SELECT 1;\nDELETE FROM t\nWHERE id = 1;", window, cx));
        });
        cx.run_until_parked();
        assert!(is_candidate(1, cx));

        // Typing `END;` creates a fold on line 0, outside the edited line.
        cx.update(|window, cx| {
            editor.update(cx, |editor, cx| {
                editor.set_text("BEGIN;\nSELECT 1;\nSELECT 2;\n", window, cx);
                editor.select(27..27, cx);
            });
            window.focus(&editor.focus_handle(cx), cx);
        });
        cx.run_until_parked();
        assert!(!is_candidate(0, cx));
        cx.simulate_input("END;");
        cx.run_until_parked();
        assert_eq!(cx.update(|_, cx| editor.read(cx).text(cx)), "BEGIN;\nSELECT 1;\nSELECT 2;\nEND;");
        assert!(is_candidate(0, cx));
    }

    #[gpui_kit::test]
    fn large_document_folds_arrive_from_the_background(cx: &mut TestAppContext) {
        let (editor, mut cx) = setup(cx);
        let cx = &mut cx;
        let script = "SELECT a,\n  b\nFROM t;\n".repeat(fold::SYNC_MAX_BYTES / 20);
        assert!(script.len() > fold::SYNC_MAX_BYTES);
        cx.update(|window, cx| editor.update(cx, |editor, cx| editor.set_text(&script, window, cx)));
        cx.run_until_parked();
        let is_candidate = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| editor.read(cx).input.read(cx).display_map().is_fold_candidate(0))
        };
        // Nothing synchronous for a large document.
        assert!(!is_candidate(cx));
        cx.executor().advance_clock(fold::BACKGROUND_DEBOUNCE * 2);
        cx.run_until_parked();
        assert!(is_candidate(cx));
    }

    fn popup_of(
        editor: &Entity<SqlEditor>,
        cx: &mut VisualTestContext,
    ) -> Option<crate::sql::completion::popup::PopupModel> {
        cx.update(|_, cx| editor.read(cx).completion_popup().cloned())
    }

    fn selected_label(editor: &Entity<SqlEditor>, cx: &mut VisualTestContext) -> Option<String> {
        popup_of(editor, cx).and_then(|popup| popup.selected_item().map(|item| item.label.clone()))
    }

    /// Puts `text` in a focused editor with the caret at `caret`.
    fn type_into(
        editor: &Entity<SqlEditor>,
        schema: SchemaCache,
        text: &str,
        caret: usize,
        cx: &mut VisualTestContext,
    ) {
        let text = text.to_string();
        cx.update(|window, cx| {
            editor.update(cx, |editor, cx| {
                editor.set_schema(schema);
                editor.set_text(&text, window, cx);
                editor.select(caret..caret, cx);
            });
            window.focus(&editor.focus_handle(cx), cx);
        });
        cx.run_until_parked();
    }

    /// Typing opens DBX's popup (never gpui-component's menu); Enter accepts the selected row
    /// without a newline, as CodeMirror's `acceptCompletion`.
    #[gpui_kit::test]
    fn enter_accepts_the_selected_row_without_newline(cx: &mut TestAppContext) {
        let (editor, mut cx) = setup(cx);
        let cx = &mut cx;
        let schema = SchemaCache::from_parts(vec!["users".into()], HashMap::new());
        type_into(&editor, schema, "select * from us", 16, cx);
        cx.simulate_input("e");
        cx.run_until_parked();
        assert!(popup_of(&editor, cx).is_some(), "the popup opens on typing");
        assert!(
            !cx.update(|_, cx| editor.read(cx).input.read(cx).completion_menu_state().open),
            "gpui-component's menu stays closed"
        );
        assert_eq!(selected_label(&editor, cx).as_deref(), Some("users"), "selectFirstCompletionOnOpen");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(cx.update(|_, cx| editor.read(cx).text(cx)), "select * from users AS us ");
        assert!(popup_of(&editor, cx).is_none());
    }

    fn shared_of(
        editor: &Entity<SqlEditor>,
        cx: &mut VisualTestContext,
    ) -> Rc<RefCell<sql_completion::CompletionShared>> {
        cx.update(|_, cx| editor.read(cx).completion.clone())
    }

    fn compute_in(
        shared: &Rc<RefCell<sql_completion::CompletionShared>>,
        sql: &str,
        offset: usize,
        explicit: bool,
    ) -> Vec<CompletionItem> {
        sql_completion::compute(&shared.borrow(), sql, offset, explicit)
            .map(|computed| computed.items)
            .unwrap_or_default()
    }

    fn orders_schema() -> SchemaCache {
        SchemaCache::from_parts(
            vec!["orders".into(), "users".into()],
            HashMap::from([("orders".to_string(), vec!["id".to_string(), "status".to_string()])]),
        )
    }

    /// The items replace the typed prefix (`prepareSqlCompletionReplacement`); with Vue's
    /// defaults the table gets an alias and a trailing space.
    #[gpui_kit::test]
    fn items_replace_typed_prefix(cx: &mut TestAppContext) {
        let (editor, mut cx) = setup(cx);
        cx.update(|_, cx| editor.update(cx, |editor, _| editor.set_schema(orders_schema())));
        let shared = shared_of(&editor, &mut cx);
        let items = compute_in(&shared, "select * from us", 16, true);
        let users = items.iter().find(|item| item.label == "users").expect("users offered");
        assert_eq!(users.replace, 14..16);
        assert_eq!(users.insert, "users AS us ");
    }

    /// `insertSpaceAfterCompletion` off: no trailing space; before `)` never one.
    #[gpui_kit::test]
    fn insert_space_setting(cx: &mut TestAppContext) {
        let (editor, mut cx) = setup(cx);
        cx.update(|_, cx| editor.update(cx, |editor, _| editor.set_schema(orders_schema())));
        let shared = shared_of(&editor, &mut cx);
        let text_of =
            |items: &[CompletionItem], label: &str| items.iter().find(|i| i.label == label).map(|i| i.insert.clone());
        let sql = "SELECT * FROM orders WHERE sta";
        assert_eq!(text_of(&compute_in(&shared, sql, sql.len(), true), "status").as_deref(), Some("status "));
        shared.borrow_mut().settings.insert_space = false;
        assert_eq!(text_of(&compute_in(&shared, sql, sql.len(), true), "status").as_deref(), Some("status"));
        shared.borrow_mut().settings.insert_space = true;
        let sql = "SELECT * FROM orders WHERE (sta)";
        assert_eq!(text_of(&compute_in(&shared, sql, sql.len() - 1, true), "status").as_deref(), Some("status"));
    }

    /// An opened quote: the column is wrapped and the existing closing quote is replaced.
    #[gpui_kit::test]
    fn closing_quote_is_replaced(cx: &mut TestAppContext) {
        let (editor, mut cx) = setup(cx);
        cx.update(|_, cx| {
            editor.update(cx, |editor, cx| {
                editor.set_schema(orders_schema());
                editor.set_database_type(Some(DatabaseType::Postgres), cx);
            })
        });
        let shared = shared_of(&editor, &mut cx);
        let sql = "SELECT * FROM orders o WHERE o.\"st\"";
        let items = compute_in(&shared, sql, sql.len() - 1, true);
        let status = items.iter().find(|i| i.label == "status").expect("status offered");
        // `insertSpaceAfterCompletion` (on by default) looks past the replaced quote (QE:4552-4556).
        assert_eq!(status.insert, "\"status\" ");
        assert_eq!(status.replace.end, sql.len(), "the closing quote is part of the replacement");
    }

    /// Manual mode: typing never opens the popup; the shortcut still does.
    #[gpui_kit::test]
    fn manual_mode_never_auto_opens(cx: &mut TestAppContext) {
        let (editor, mut cx) = setup(cx);
        cx.update(|_, cx| editor.update(cx, |editor, _| editor.set_schema(orders_schema())));
        let shared = shared_of(&editor, &mut cx);
        shared.borrow_mut().settings.trigger = crate::sql::completion::TriggerMode::Manual;
        assert!(compute_in(&shared, "SELECT * FROM or", 16, false).is_empty());
        assert!(!compute_in(&shared, "SELECT * FROM or", 16, true).is_empty());
    }

    /// Strings and comments get nothing, typed or asked for.
    #[gpui_kit::test]
    fn nothing_in_strings_or_comments(cx: &mut TestAppContext) {
        let (editor, mut cx) = setup(cx);
        cx.update(|_, cx| editor.update(cx, |editor, _| editor.set_schema(orders_schema())));
        let shared = shared_of(&editor, &mut cx);
        for (sql, cursor) in [("SELECT 'or", 10), ("-- or", 5), ("/* or */", 5)] {
            assert!(compute_in(&shared, sql, cursor, false).is_empty(), "{sql}");
            assert!(compute_in(&shared, sql, cursor, true).is_empty(), "{sql}");
        }
    }

    /// Accepting `schema.` reopens the popup for the tables of that schema, from the accepted item
    /// itself (no guess from the text), and the accept is recorded in the history.
    #[gpui_kit::test]
    fn chain_reopens_after_schema_dot(cx: &mut TestAppContext) {
        let (editor, mut cx) = setup(cx);
        let cx = &mut cx;
        let mut schema = orders_schema();
        schema.0.schemas = vec!["sales".into()];
        schema.0.tables.push(crate::sql::completion::Table {
            name: "invoices".into(),
            schema: Some("sales".into()),
            ..Default::default()
        });
        type_into(&editor, schema, "SELECT * FROM sal", 17, cx);
        cx.simulate_input("e");
        cx.run_until_parked();
        let popup = popup_of(&editor, cx).expect("popup open");
        let row = popup
            .options
            .iter()
            .position(|o| popup.items[o.item].label == "sales" && popup.items[o.item].kind == ItemKind::Schema)
            .expect("the schema is offered");
        let before = crate::sql::completion::global_history().lock().unwrap().boost("sales", "schema");
        for _ in 0..row {
            cx.simulate_keystrokes("down");
        }
        assert_eq!(popup_of(&editor, cx).and_then(|p| p.selected), Some(row));
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(cx.update(|_, cx| editor.read(cx).text(cx)), "SELECT * FROM sales.");
        assert!(popup_of(&editor, cx).is_some(), "the popup reopens");
        let after = crate::sql::completion::global_history().lock().unwrap().boost("sales", "schema");
        assert!(after > before, "the accepted item is in the history");
    }

    /// `acceptCompletion` (Tab) accepts the open popup's row; `triggerCompletion` opens it.
    #[gpui_kit::test]
    fn tab_accepts_alt_slash_triggers(cx: &mut TestAppContext) {
        let (editor, mut cx) = setup(cx);
        let cx = &mut cx;
        type_into(&editor, orders_schema(), "SELECT * FROM ord", 17, cx);
        cx.simulate_keystrokes("alt-/");
        cx.run_until_parked();
        assert!(popup_of(&editor, cx).is_some_and(|popup| popup.explicit));
        cx.simulate_keystrokes("tab");
        cx.run_until_parked();
        assert_eq!(cx.update(|_, cx| editor.read(cx).text(cx)), "SELECT * FROM orders AS ord ");
    }

    /// `selectFirstCompletionOnOpen` off: nothing is selected, Enter closes the popup and inserts
    /// the newline (`insertNewlineWithoutCompletion`), Tab still takes the first row.
    #[gpui_kit::test]
    fn select_first_off_leaves_enter_to_the_newline(cx: &mut TestAppContext) {
        let (editor, mut cx) = setup(cx);
        let cx = &mut cx;
        type_into(&editor, orders_schema(), "SELECT * FROM ord", 17, cx);
        shared_of(&editor, cx).borrow_mut().settings.select_first = false;
        cx.simulate_keystrokes("alt-/");
        cx.run_until_parked();
        assert_eq!(popup_of(&editor, cx).map(|p| p.selected), Some(None));
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert!(popup_of(&editor, cx).is_none());
        assert_eq!(cx.update(|_, cx| editor.read(cx).text(cx)), "SELECT * FROM ord\n");
    }

    /// Up / Down wrap, Escape closes without touching the text, a caret moved out of the word closes.
    #[gpui_kit::test]
    fn keys_and_caret_drive_the_popup(cx: &mut TestAppContext) {
        let (editor, mut cx) = setup(cx);
        let cx = &mut cx;
        type_into(&editor, orders_schema(), "SELECT * FROM ", 14, cx);
        cx.simulate_keystrokes("alt-/");
        cx.run_until_parked();
        let count = popup_of(&editor, cx).expect("popup open").options.len();
        assert!(count > 1);
        cx.simulate_keystrokes("down");
        assert_eq!(popup_of(&editor, cx).and_then(|p| p.selected), Some(1));
        cx.simulate_keystrokes("up up");
        assert_eq!(popup_of(&editor, cx).and_then(|p| p.selected), Some(count - 1), "Up wraps");
        assert_eq!(cx.update(|_, cx| editor.read(cx).cursor(cx)), 14, "the caret did not move");
        cx.simulate_keystrokes("escape");
        assert!(popup_of(&editor, cx).is_none());
        assert_eq!(cx.update(|_, cx| editor.read(cx).text(cx)), "SELECT * FROM ");
        cx.simulate_keystrokes("alt-/");
        cx.run_until_parked();
        assert!(popup_of(&editor, cx).is_some());
        cx.update(|_, cx| editor.update(cx, |editor, cx| editor.select(0..0, cx)));
        cx.run_until_parked();
        assert!(popup_of(&editor, cx).is_none(), "the caret left the word");
    }

    /// `closeOnBlur`.
    #[gpui_kit::test]
    fn blur_closes_the_popup(cx: &mut TestAppContext) {
        let (editor, mut cx) = setup(cx);
        let cx = &mut cx;
        // Focus events reach their listeners only in the active window.
        cx.update(|window, _| window.activate_window());
        type_into(&editor, orders_schema(), "SELECT * FROM ord", 17, cx);
        cx.simulate_keystrokes("alt-/");
        cx.run_until_parked();
        assert!(popup_of(&editor, cx).is_some());
        cx.update(|window, cx| {
            let other = cx.focus_handle();
            window.focus(&other, cx);
        });
        cx.run_until_parked();
        assert!(popup_of(&editor, cx).is_none());
    }

    /// `expandSelectStar` (`Mod+Shift+X`) replaces the `*` with the table's columns; the context
    /// menu entry (Task 8 builds the menu) is enabled exactly when there is a target.
    #[gpui_kit::test]
    fn select_star_shortcut_and_menu_item(cx: &mut TestAppContext) {
        let (editor, mut cx) = setup(cx);
        cx.update(|window, cx| {
            editor.update(cx, |editor, cx| {
                editor.set_schema(orders_schema());
                editor.set_text("SELECT * FROM orders", window, cx);
                editor.select(8..8, cx);
            });
            window.focus(&editor.focus_handle(cx), cx);
        });
        cx.run_until_parked();
        let entry = cx.update(|_, cx| editor.read(cx).expand_select_star_menu_entry(8, cx));
        assert_eq!(entry.label_key, "editor.contextMenu.expandSelectStar");
        assert_eq!(entry.shortcut_id, "expandSelectStar");
        assert!(entry.enabled);
        assert!(!cx.update(|_, cx| editor.read(cx).expand_select_star_menu_entry(0, cx)).enabled);
        cx.update(|window, cx| window.dispatch_action(Box::new(crate::shortcuts::actions::ExpandSelectStar), cx));
        cx.run_until_parked();
        assert_eq!(cx.update(|_, cx| editor.read(cx).text(cx)), "SELECT id, status FROM orders");
    }

    /// The popup draws Vue's metrics (`buildSqlCompletionThemeRules`): 28 px rows, 13 px labels at
    /// the default editor size, the list under the caret line.
    #[gpui_kit::test]
    fn popup_rows_are_28px_13px(cx: &mut TestAppContext) {
        use crate::sql::completion::popup::metrics;
        let (editor, mut cx) = setup(cx);
        let cx = &mut cx;
        cx.simulate_resize(gpui_kit::size(gpui_kit::px(1000.), gpui_kit::px(800.)));
        type_into(&editor, orders_schema(), "SELECT * FROM ", 14, cx);
        cx.simulate_keystrokes("alt-/");
        cx.run_until_parked();
        let row = cx.debug_bounds("sql-completion-row-0").expect("row drawn");
        assert_eq!(f32::from(row.size.height), metrics::ROW_HEIGHT);
        assert_eq!(metrics::label_font_size(cx.update(|_, cx| editor.read(cx).look().font_size)), 13.);
        let popup = cx.debug_bounds("sql-completion-popup").expect("popup drawn");
        assert!(f32::from(popup.size.width) >= metrics::MIN_WIDTH);
        assert!(f32::from(popup.size.height) <= metrics::popup_height(usize::MAX / 64, 0, 800.) + 0.5);
        use crate::sql::completion::presentation::{POPUP_FONT_SIZE, POPUP_ROW_HEIGHT, POPUP_ROW_PADDING_X};
        assert_eq!((POPUP_ROW_HEIGHT, POPUP_FONT_SIZE, POPUP_ROW_PADDING_X), (28., 13., 10.));
    }

    /// Ruling R4: a completion-metadata load that a newer one superseded is dropped.
    #[gpui_kit::test]
    fn stale_schema_load_is_dropped(cx: &mut TestAppContext) {
        let (editor, mut cx) = setup(cx);
        let (old, new) = cx.update(|_, cx| {
            editor.update(cx, |editor, _| {
                let old = editor.begin_schema_load();
                (old, editor.begin_schema_load())
            })
        });
        let landed = cx.update(|_, cx| editor.update(cx, |editor, _| editor.set_schema_for(old, orders_schema())));
        assert!(!landed);
        assert!(cx.update(|_, cx| editor.read(cx).completion.borrow().schema.0.tables.is_empty()));
        let landed = cx.update(|_, cx| editor.update(cx, |editor, _| editor.set_schema_for(new, orders_schema())));
        assert!(landed);
        assert_eq!(cx.update(|_, cx| editor.read(cx).completion.borrow().schema.0.tables.len()), 2);
    }

    fn user_snippet(prefix: &str, body: &str) -> crate::sql::snippets::Snippet {
        crate::sql::snippets::Snippet {
            id: format!("user-{prefix}"),
            prefix: prefix.into(),
            label: prefix.into(),
            body: body.into(),
            enabled: true,
        }
    }

    /// Types `typed`, installs `snippet` as the only snippet and accepts it with Alt+/ then Tab.
    fn accept_snippet(
        editor: &Entity<SqlEditor>,
        typed: &str,
        snippet: crate::sql::snippets::Snippet,
        cx: &mut VisualTestContext,
    ) {
        type_into(editor, orders_schema(), typed, typed.len(), cx);
        shared_of(editor, cx).borrow_mut().snippets = vec![snippet];
        cx.simulate_keystrokes("alt-/");
        cx.run_until_parked();
        assert!(popup_of(editor, cx).is_some_and(|popup| popup.explicit));
        cx.simulate_keystrokes("tab");
        cx.run_until_parked();
    }

    fn selection_of(editor: &Entity<SqlEditor>, cx: &mut VisualTestContext) -> std::ops::Range<usize> {
        cx.update(|_, cx| editor.read(cx).selection(cx))
    }

    /// Accepting a snippet selects its first field; Tab / Shift+Tab walk the fields in order and
    /// the last field ends the session (CodeMirror's `snippet()`, QE:2429).
    #[gpui_kit::test]
    fn snippet_tab_cycles_stops_then_exits(cx: &mut TestAppContext) {
        let (editor, mut cx) = setup(cx);
        let cx = &mut cx;
        accept_snippet(&editor, "topn", user_snippet("topn", "SELECT ${1:a}, ${2:b}, ${3:c} LIMIT 10"), cx);
        assert_eq!(cx.update(|_, cx| editor.read(cx).text(cx)), "SELECT a, b, c LIMIT 10");
        assert_eq!(selection_of(&editor, cx), 7..8);
        assert!(cx.update(|_, cx| editor.read(cx).snippet_active()));
        cx.simulate_keystrokes("tab");
        assert_eq!(selection_of(&editor, cx), 10..11);
        cx.simulate_keystrokes("shift-tab");
        assert_eq!(selection_of(&editor, cx), 7..8);
        cx.simulate_keystrokes("tab tab");
        assert_eq!(selection_of(&editor, cx), 13..14, "the last field");
        assert!(!cx.update(|_, cx| editor.read(cx).snippet_active()), "the session ended on the last field");
        // Typing replaces the selected last field, as it would in CodeMirror.
        cx.simulate_input("9");
        cx.run_until_parked();
        assert_eq!(cx.update(|_, cx| editor.read(cx).text(cx)), "SELECT a, b, 9 LIMIT 10");
    }

    /// Escape ends the session and keeps the selection; Tab no longer moves.
    #[gpui_kit::test]
    fn escape_ends_snippet_session(cx: &mut TestAppContext) {
        let (editor, mut cx) = setup(cx);
        let cx = &mut cx;
        accept_snippet(&editor, "topn", user_snippet("topn", "SELECT * FROM ${1:table} LIMIT ${2:10}"), cx);
        assert_eq!(selection_of(&editor, cx), 14..19);
        assert!(cx.update(|_, cx| editor.read(cx).snippet_active()));
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(!cx.update(|_, cx| editor.read(cx).snippet_active()));
        assert_eq!(selection_of(&editor, cx), 14..19);
    }

    /// A caret outside the active field ends the session (`selectionInsideField`).
    #[gpui_kit::test]
    fn caret_outside_the_field_ends_the_session(cx: &mut TestAppContext) {
        let (editor, mut cx) = setup(cx);
        let cx = &mut cx;
        accept_snippet(&editor, "topn", user_snippet("topn", "SELECT * FROM ${1:table} LIMIT ${2:10}"), cx);
        assert!(cx.update(|_, cx| editor.read(cx).snippet_active()));
        cx.update(|_, cx| editor.update(cx, |editor, cx| editor.select(0..0, cx)));
        cx.run_until_parked();
        assert!(!cx.update(|_, cx| editor.read(cx).snippet_active()));
    }

    /// FB11: a completion row is one line. The SQL Server `select *` snippet's detail is its
    /// two-line body; it draws as `SELECT TOP 100 * FROM table;` inside the 28 px row, as CSS
    /// `white-space: nowrap` collapses the line break (`.cm-completionDetail`).
    #[gpui_kit::test]
    fn completion_detail_stays_on_its_row(cx: &mut TestAppContext) {
        use crate::sql::completion::popup::metrics;
        let (editor, mut cx) = setup(cx);
        let cx = &mut cx;
        cx.simulate_resize(gpui_kit::size(gpui_kit::px(1000.), gpui_kit::px(800.)));
        cx.update(|_, cx| editor.update(cx, |editor, cx| editor.set_database_type(Some(DatabaseType::SqlServer), cx)));
        type_into(&editor, orders_schema(), "sele", 4, cx);
        cx.simulate_keystrokes("alt-/");
        cx.run_until_parked();
        let popup = popup_of(&editor, cx).expect("popup open");
        let index = popup
            .options
            .iter()
            .position(|option| popup.items[option.item].label == "select *")
            .expect("the select * snippet");
        let detail = popup.items[popup.options[index].item].detail.clone().unwrap_or_default();
        assert!(detail.contains('\n'), "the detail is the snippet body: {detail:?}");
        let selector = |name: &str| -> &'static str { Box::leak(format!("{name}-{index}").into_boxed_str()) };
        let row = cx.debug_bounds(selector("sql-completion-row")).expect("row drawn");
        let shown = cx.debug_bounds(selector("sql-completion-detail")).expect("detail drawn");
        assert_eq!(f32::from(row.size.height), metrics::ROW_HEIGHT);
        assert!(f32::from(shown.size.height) <= metrics::ROW_HEIGHT, "one line: {shown:?}");
        // `ul { width: max-content }`: the popup grows past its minimum so the one-line detail
        // fits, as Tauri shows the whole `SELECT TOP 100 * FROM table;`.
        let surface = cx.debug_bounds("sql-completion-popup").expect("popup drawn");
        assert!(f32::from(surface.size.width) > metrics::MIN_WIDTH, "{surface:?}");
        assert!(shown.right() <= row.right(), "the detail ends inside the row: {shown:?} {row:?}");
        assert!(shown.top() >= row.top() && shown.bottom() <= row.bottom(), "inside the row: {shown:?} {row:?}");
    }

    /// FB12: a SQL Server tab on `master` offers the server's databases (as "schema") after FROM;
    /// `db.dbo.` offers that database's tables once their load lands, never master's.
    #[gpui_kit::test]
    fn sqlserver_completes_other_databases(cx: &mut TestAppContext) {
        use crate::sql::completion::namespace::Request;
        let (editor, mut cx) = setup(cx);
        let cx = &mut cx;
        let mut schema = SchemaCache::from_parts(vec!["spt_monitor".into()], HashMap::new());
        schema.0.schemas = vec!["dbo".into()];
        schema.0.databases = vec!["amplio_encrypt_dev".into(), "chubb_dp".into()];
        schema.0.current_database = Some("master".into());
        cx.update(|_, cx| {
            editor.update(cx, |editor, cx| {
                editor.set_database_type(Some(DatabaseType::SqlServer), cx);
                editor.set_schema(schema.clone());
            })
        });
        let shared = shared_of(&editor, cx);
        let sql = "select * from ";
        let items = compute_in(&shared, sql, sql.len(), true);
        let schemas: Vec<(&str, Option<&str>)> = items
            .iter()
            .filter(|item| item.kind == ItemKind::Schema)
            .map(|item| (item.label.as_str(), item.detail.as_deref()))
            .collect();
        for name in ["dbo", "amplio_encrypt_dev", "chubb_dp"] {
            assert!(schemas.contains(&(name, Some("schema"))), "{name} in {schemas:?}");
        }

        let sql = "select * from amplio_encrypt_dev.dbo.";
        type_into(&editor, schema, sql, sql.len(), cx);
        cx.simulate_keystrokes("alt-/");
        cx.run_until_parked();
        let labels = |cx: &mut VisualTestContext| {
            popup_of(&editor, cx)
                .map(|popup| popup.items.iter().map(|item| item.label.clone()).collect::<Vec<_>>())
                .unwrap_or_default()
        };
        assert!(!labels(cx).contains(&"spt_monitor".to_string()), "not master's tables");
        let epoch = cx.update(|_, cx| editor.read(cx).namespace_epoch());
        let table = |name: &str| crate::sql::completion::Table {
            name: name.into(),
            database: Some("amplio_encrypt_dev".into()),
            schema: Some("dbo".into()),
            kind: Some("table".into()),
            ..Default::default()
        };
        let request = Request::Tables { database: "amplio_encrypt_dev".into(), schema: Some("dbo".into()) };
        let loaded = completion::NamespaceLoad::Tables(vec![table("customers"), table("demo_leads")]);
        cx.update(|_, cx| editor.update(cx, |editor, cx| editor.namespace_loaded(epoch, request, Ok(loaded), cx)));
        cx.run_until_parked();
        let shown = labels(cx);
        assert!(shown.contains(&"customers".to_string()) && shown.contains(&"demo_leads".to_string()), "{shown:?}");
        assert!(!shown.contains(&"spt_monitor".to_string()));
        let customers = popup_of(&editor, cx)
            .and_then(|popup| popup.items.iter().find(|item| item.label == "customers").cloned())
            .expect("customers row");
        assert!(customers.insert.starts_with("customers"), "qualified by the typed name: {:?}", customers.insert);
    }
}
