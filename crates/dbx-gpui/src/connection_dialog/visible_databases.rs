//! The visible-databases picker: `components/sidebar/VisibleDatabasesDialog.vue` (a saved connection:
//! search, a patterns box, select all / filtered / clear / show all, the system-objects checkbox) and
//! the connection dialog's own copy of it (`ConnectionDialog.vue:9131-9206`, the footer button of
//! `openVisibleDatabasesPicker` CD:4533-4568: a draft connection is connected, listed and
//! disconnected, and the dialog edits the form's `visible_databases` / `visible_schemas`).
//!
//! The model [`VisibleModel`] holds every computed of the two Vue dialogs; [`VisibleDatabasesDialog`]
//! draws it in the prompt layer and reports [`VisibleDatabasesEvent`]s; the `impl ConnectionDialog`
//! at the end is the footer button: its label (`visibleObjectSummary`), the load and the form writes.
//! Oracle-like connections (`connectionUsesVisibleSchemaFilter`) filter schemas instead: the same
//! dialog with the `visibleSchemas.*` texts, "Configure Visible Objects" on the button.
//!
//! The name rules live in [`crate::sidebar::visible`] (`lib/database/visibleDatabases.ts`); this file
//! adds the picker-only pieces: [`parse_patterns_input`], [`normalize_selection`], [`can_save`] and
//! the draft connection ids.

use std::collections::HashMap;

use crate::workspace::metrics::ds;
use dbx_core::models::connection::ConnectionConfig;
use dbx_core::schema as core;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    div, prelude::*, AnyElement, App, ClickEvent, Context, Div, Entity, EventEmitter, FocusHandle, FontWeight,
    IntoElement, KeyDownEvent, Render, SharedString, Stateful, Subscription, Window,
};

use super::dialog::ConnectionDialog;
use super::footer::{mongodb_auth_failure_hint, on_runtime};
use super::modal_queue::{button, footer, ButtonKind};
use super::overlay;
use super::widgets::{checkbox_label, icon};
use crate::connections::rules::{connection_uses_connection_root_schema_mode, effective_database_type};
use crate::icons::IconName;
use crate::services::Services;
use crate::sidebar::visible::{
    filter_database_names, filter_schema_names, filter_visible_database_names, is_system_database_name,
    visible_database_patterns_are_enabled,
};

/// Opt-in for `preloadVisibleDatabaseNames`'s background draft connect when Edit opens (Vue does
/// it, `ConnectionDialog.vue:5149-5153`). The app sets it at startup; tests leave it unset, so
/// opening a saved config with a filter never reaches a server.
pub struct AllowVisiblePreconnect;

impl gpui_kit::Global for AllowVisiblePreconnect {}
use crate::theme::{with_opacity, DbxTheme};

/// `DialogContent class="sm:max-w-[520px]"` of the connection dialog's copy.
pub const DRAFT_DIALOG_WIDTH: f32 = 520.;
/// `DialogContent class="sm:max-w-[460px]"` of `VisibleDatabasesDialog.vue`.
pub const SAVED_DIALOG_WIDTH: f32 = 460.;
/// `DRAFT_VISIBLE_DATABASES_PREFIX` (`connectionVisibleDatabases.ts:4`).
const DRAFT_VISIBLE_DATABASES_PREFIX: &str = "__visible_draft_";
/// `DRAFT_VISIBLE_SCHEMAS_PREFIX` (`visibleDatabases.ts:298`).
const DRAFT_VISIBLE_SCHEMAS_PREFIX: &str = "__visible_schema_draft_";

// ------------------------------------------------------------------------------ name rules

/// `buildDraftVisibleDatabasesConnectionId`.
pub fn draft_visible_databases_connection_id(seed: &str) -> String {
    format!("{DRAFT_VISIBLE_DATABASES_PREFIX}{seed}")
}

/// `buildDraftVisibleSchemasConnectionId`.
pub fn draft_visible_schemas_connection_id(seed: &str) -> String {
    format!("{DRAFT_VISIBLE_SCHEMAS_PREFIX}{seed}")
}

/// `parseVisibleDatabasePatternsInput`: patterns split on newlines, commas and semicolons (also the
/// full-width `，` and `；`), trimmed, empty ones and repeats dropped.
pub fn parse_patterns_input(value: &str) -> Vec<String> {
    let mut patterns: Vec<String> = Vec::new();
    for part in value.split(['\n', ',', '，', ';', '；']) {
        let pattern = crate::connections::js::trim(part);
        if pattern.is_empty() || patterns.iter().any(|seen| *seen == pattern) {
            continue;
        }
        patterns.push(pattern.to_string());
    }
    patterns
}

/// `databaseNameMatchesVisiblePatterns`: SQL LIKE over any of the patterns (blank ones count for
/// nothing).
pub fn name_matches_patterns(name: &str, patterns: &[String]) -> bool {
    let patterns = patterns.to_vec();
    // Without a usable pattern the sidebar filter lets every name through; a name matches nothing then.
    visible_database_patterns_are_enabled(Some(&patterns))
        && !filter_visible_database_names(vec![name.to_string()], None, Some(&patterns)).is_empty()
}

/// `normalizeVisibleDatabaseSelection` / `normalizeVisibleSchemaSelection`: the selected names that
/// exist, once each, in selection order.
pub fn normalize_selection(selected: &[String], names: &[String]) -> Vec<String> {
    let mut seen: Vec<&String> = Vec::new();
    selected
        .iter()
        .filter(|name| {
            let keep = names.contains(name) && !seen.contains(name);
            if keep {
                seen.push(name);
            }
            keep
        })
        .cloned()
        .collect()
}

/// `canSaveVisibleDatabaseSelection`.
pub fn can_save(selected: &[String]) -> bool {
    !selected.is_empty()
}

/// `connectionCanChooseVisibleDatabases` (`UNSUPPORTED_VISIBLE_DATABASE_TYPES`).
pub fn can_choose_visible_databases(config: &ConnectionConfig) -> bool {
    super::dialog::can_choose_visible_databases(config.db_type.as_str())
}

/// A copy of `config` without any saved filter, so the sidebar's filters see the unfiltered rules.
fn unfiltered(config: &ConnectionConfig) -> ConnectionConfig {
    let mut copy = config.clone();
    copy.visible_databases = None;
    copy.visible_database_patterns = None;
    copy.visible_schemas = None;
    copy
}

/// `filterDatabaseNamesForVisiblePicker`: the names without the system databases of the type.
pub fn picker_database_names(names: Vec<String>, config: &ConnectionConfig) -> Vec<String> {
    filter_database_names(names, &unfiltered(config))
}

/// `filterSchemaNamesForVisiblePicker`: the schemas without the system ones (unless the connection
/// shows them); the login schema stays.
pub fn picker_schema_names(names: Vec<String>, config: &ConnectionConfig) -> Vec<String> {
    filter_schema_names(names, &unfiltered(config), "", config.show_system_schemas)
}

/// `initialVisibleDatabaseSelection`: the saved list as far as it exists, else the names without the
/// system databases.
pub fn initial_database_selection(
    names: &[String],
    configured: Option<&Vec<String>>,
    config: &ConnectionConfig,
) -> Vec<String> {
    match configured {
        Some(configured) => normalize_selection(configured, names),
        None => picker_database_names(names.to_vec(), config),
    }
}

/// `isSystemDatabaseName` for the dialogs' tests.
pub fn is_system_name(config: &ConnectionConfig, name: &str) -> bool {
    is_system_database_name(effective_database_type(config), name)
}

// ------------------------------------------------------------------------------ the model

/// Where the dialog is opened from.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum VisibleMode {
    /// The connection dialog's footer button: a draft connection (no patterns box).
    Draft,
    /// The sidebar's `VisibleDatabasesDialog.vue`: a saved connection (a patterns box, "select
    /// filtered", "show all" only when something is set).
    Saved,
}

/// The state and computeds of the two Vue dialogs.
#[derive(Clone)]
pub struct VisibleModel {
    pub mode: VisibleMode,
    /// `filterMode === "schema"`.
    pub schema_mode: bool,
    /// The connection the system-name rules read (`connectionConfigSnapshotForVisibleDatabases`).
    pub config: ConnectionConfig,
    /// `objectNames` / `visibleDatabaseNames`.
    pub names: Vec<String>,
    /// `selectedNames`, in selection order (a `Set`).
    pub selected: Vec<String>,
    /// `searchText`.
    pub search: String,
    /// `patternInput`.
    pub patterns_input: String,
    /// `showSystemDatabases`.
    pub show_system: bool,
    /// `isLoading`.
    pub loading: bool,
    /// `errorMessage`.
    pub error: String,
}

impl VisibleModel {
    pub fn new(mode: VisibleMode, config: ConnectionConfig) -> VisibleModel {
        VisibleModel {
            mode,
            schema_mode: connection_uses_connection_root_schema_mode(&config),
            config,
            names: Vec::new(),
            selected: Vec::new(),
            search: String::new(),
            patterns_input: String::new(),
            show_system: false,
            loading: false,
            error: String::new(),
        }
    }

    /// `databaseKey`: the database the schema filter is stored under.
    pub fn database_key(&self) -> String {
        self.config.database.clone().unwrap_or_default()
    }

    /// The `visibleSchemas.*` keys for schemas, the `visibleDatabases.*` ones for databases.
    pub fn key(&self, name: &str) -> String {
        format!("{}.{name}", if self.schema_mode { "visibleSchemas" } else { "visibleDatabases" })
    }

    /// `defaultObjectNames`.
    pub fn default_names(&self) -> Vec<String> {
        if self.schema_mode {
            picker_schema_names(self.names.clone(), &self.config)
        } else {
            picker_database_names(self.names.clone(), &self.config)
        }
    }

    /// `listedObjectNames`.
    pub fn listed(&self) -> Vec<String> {
        if self.show_system {
            self.names.clone()
        } else {
            self.default_names()
        }
    }

    /// `filteredObjectNames`: the listed names that contain the search text (case-insensitive).
    pub fn filtered(&self) -> Vec<String> {
        let query = crate::connections::js::trim(&self.search).to_lowercase();
        let listed = self.listed();
        if query.is_empty() {
            return listed;
        }
        listed.into_iter().filter(|name| name.to_lowercase().contains(&query)).collect()
    }

    pub fn is_searching(&self) -> bool {
        !crate::connections::js::trim(&self.search).is_empty()
    }

    /// `parsedPatterns`.
    pub fn parsed_patterns(&self) -> Vec<String> {
        parse_patterns_input(&self.patterns_input)
    }

    /// `patternMatchCount`: the loaded names the patterns match.
    pub fn pattern_match_count(&self) -> usize {
        let patterns = self.parsed_patterns();
        if patterns.is_empty() {
            return 0;
        }
        self.names.iter().filter(|name| name_matches_patterns(name, &patterns)).count()
    }

    pub fn selected_count(&self) -> usize {
        self.selected.len()
    }

    pub fn total_count(&self) -> usize {
        self.listed().len()
    }

    /// `canSaveSelection`.
    pub fn can_save(&self) -> bool {
        can_save(&self.selected)
    }

    /// `hasSystemObjects`.
    pub fn has_system_objects(&self) -> bool {
        self.default_names().len() < self.names.len()
    }

    /// `showAllDisabled` (the sidebar's "Show all"): nothing is configured to show all of.
    pub fn show_all_disabled(&self) -> bool {
        if self.mode == VisibleMode::Draft {
            return self.loading;
        }
        if self.schema_mode {
            return self.loading
                || !self
                    .config
                    .visible_schemas
                    .as_ref()
                    .is_some_and(|schemas| schemas.contains_key(&self.database_key()));
        }
        self.loading || (self.config.visible_databases.is_none() && self.parsed_patterns().is_empty())
    }

    pub fn is_selected(&self, name: &str) -> bool {
        self.selected.iter().any(|selected| selected == name)
    }

    /// `toggleObject`.
    pub fn toggle(&mut self, name: &str) {
        match self.selected.iter().position(|selected| selected == name) {
            Some(at) => {
                self.selected.remove(at);
            }
            None => self.selected.push(name.to_string()),
        }
    }

    /// `selectAll`.
    pub fn select_all(&mut self) {
        self.selected = self.listed();
    }

    /// `selectFiltered`.
    pub fn select_filtered(&mut self) {
        self.selected = self.filtered();
    }

    /// `clearSelection`.
    pub fn clear(&mut self) {
        self.selected.clear();
    }

    /// The `showSystemDatabases` checkbox and its watcher: switching it off drops the selected
    /// system names.
    pub fn set_show_system(&mut self, show: bool) {
        self.show_system = show;
        if !show {
            let visible = self.listed();
            self.selected.retain(|name| visible.contains(name));
        }
    }

    /// The saved selection of the connection this model describes (`configured`).
    pub fn configured_selection(&self) -> Option<Vec<String>> {
        if self.schema_mode {
            let saved = self.config.visible_schemas.as_ref().and_then(|schemas| schemas.get(&self.database_key()));
            match (self.mode, saved) {
                (_, Some(saved)) => Some(saved.clone()),
                // `visibleSchemaObjectSelection` (CD:3335-3340): the draft form falls back to the
                // database list an Oracle-like connection filters with.
                (VisibleMode::Draft, None) => self.config.visible_databases.clone(),
                (VisibleMode::Saved, None) => None,
            }
        } else {
            self.config.visible_databases.clone()
        }
    }

    /// The end of `loadDatabases` / `openVisibleDatabasesPicker`: the names, the initial selection
    /// (the saved one as far as it exists, else everything listed) and whether the system objects
    /// show (when the selection holds one); an error empties everything.
    pub fn finish_load(&mut self, result: Result<Vec<String>, String>) {
        self.loading = false;
        match result {
            Ok(names) => {
                self.names = names;
                self.show_system = false;
                if self.mode == VisibleMode::Saved && !self.schema_mode {
                    self.patterns_input = self.config.visible_database_patterns.clone().unwrap_or_default().join(", ");
                }
                let configured = self.configured_selection();
                let initial = match (&configured, self.mode) {
                    (Some(configured), _) => normalize_selection(configured, &self.names),
                    // The draft dialog starts from the picker's default list, the sidebar's from
                    // what the list shows.
                    (None, VisibleMode::Draft) => self.default_names(),
                    (None, VisibleMode::Saved) => self.listed(),
                };
                let default_visible = self.default_names();
                self.show_system = initial.iter().any(|name| !default_visible.contains(name));
                self.selected = initial;
                self.error.clear();
            }
            Err(message) => {
                self.names.clear();
                self.selected.clear();
                self.show_system = false;
                self.error = message;
            }
        }
    }
}

// ------------------------------------------------------------------------------ the dialog

/// What the dialog reports; it closes itself before.
#[derive(Clone, Debug, PartialEq)]
pub enum VisibleDatabasesEvent {
    /// Save: the selection in selection order (the host normalizes it against the loaded names) and the
    /// parsed patterns (always empty for schemas and for the draft dialog).
    Save {
        selected: Vec<String>,
        patterns: Vec<String>,
    },
    /// "Show all": clear the filter.
    ShowAll,
    Cancel,
}

pub struct VisibleDatabasesDialog {
    model: VisibleModel,
    /// `connectionName` / `form.name || selectedProfile().label`.
    connection_name: String,
    search: Entity<InputState>,
    patterns: Option<Entity<InputState>>,
    done: bool,
    focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<VisibleDatabasesEvent> for VisibleDatabasesDialog {}

impl VisibleDatabasesDialog {
    /// A dialog over `model` (`finish_load` already applied for a draft dialog; a saved one starts
    /// loading and calls [`Self::finish_load`]).
    pub fn new(model: VisibleModel, connection_name: String, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search_placeholder = crate::i18n::t(cx, &model.key("searchPlaceholder"));
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(search_placeholder));
        let mut subscriptions = vec![cx.subscribe(&search, |this, input, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.model.search = input.read(cx).value().to_string();
                cx.notify();
            }
        })];
        let patterns = (!model.schema_mode && model.mode == VisibleMode::Saved).then(|| {
            let placeholder = crate::i18n::t(cx, "visibleDatabases.patternsPlaceholder");
            let value = model.patterns_input.clone();
            let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder).default_value(value));
            subscriptions.push(cx.subscribe(&input, |this, input, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.model.patterns_input = input.read(cx).value().to_string();
                    cx.notify();
                }
            }));
            input
        });
        VisibleDatabasesDialog {
            model,
            connection_name,
            search,
            patterns,
            done: false,
            focus: cx.focus_handle(),
            _subscriptions: subscriptions,
        }
    }

    pub fn model(&self) -> &VisibleModel {
        &self.model
    }

    pub fn model_mut(&mut self) -> &mut VisibleModel {
        &mut self.model
    }

    pub fn focus_handle(&self) -> &FocusHandle {
        &self.focus
    }

    pub fn search_input(&self) -> &Entity<InputState> {
        &self.search
    }

    pub fn patterns_input(&self) -> Option<&Entity<InputState>> {
        self.patterns.as_ref()
    }

    /// The saved dialog's load finished (`loadDatabases`); the patterns box takes the saved patterns.
    pub fn finish_load(&mut self, result: Result<Vec<String>, String>, window: &mut Window, cx: &mut Context<Self>) {
        self.model.finish_load(result);
        if let Some(patterns) = &self.patterns {
            let value = self.model.patterns_input.clone();
            patterns.update(cx, |input, cx| input.set_value(value, window, cx));
        }
        self.search.update(cx, |input, cx| input.set_value("", window, cx));
        self.model.search.clear();
        cx.notify();
    }

    /// Shows the dialog in the prompt layer. False when a prompt is already shown.
    pub fn open(dialog: &Entity<Self>, window: &mut Window, cx: &mut App) -> bool {
        let width = match dialog.read(cx).model.mode {
            VisibleMode::Draft => DRAFT_DIALOG_WIDTH,
            VisibleMode::Saved => SAVED_DIALOG_WIDTH,
        };
        let focus = dialog.read(cx).focus.clone();
        if !overlay::show_prompt(dialog.clone().into(), ds(width), window, cx) {
            return false;
        }
        focus.focus(window, cx);
        true
    }

    fn finish(&mut self, event: VisibleDatabasesEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.done {
            return;
        }
        self.done = true;
        overlay::close_prompt(cx.entity_id(), window, cx);
        cx.emit(event);
    }

    pub fn cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.finish(VisibleDatabasesEvent::Cancel, window, cx);
    }

    /// `saveSelection`: nothing happens while the selection is empty or loading.
    pub fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.model.loading || !self.model.error.is_empty() || !self.model.can_save() {
            return;
        }
        let patterns = if self.model.schema_mode || self.model.mode == VisibleMode::Draft {
            Vec::new()
        } else {
            self.model.parsed_patterns()
        };
        let selected = self.model.selected.clone();
        self.finish(VisibleDatabasesEvent::Save { selected, patterns }, window, cx);
    }

    /// `showAllDatabases`.
    pub fn show_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.model.loading || self.model.show_all_disabled() {
            return;
        }
        self.finish(VisibleDatabasesEvent::ShowAll, window, cx);
    }
}

// ------------------------------------------------------------------------------ shared controls

/// `flex items-center gap-2 rounded-md border bg-background px-2` around a borderless `Input`.
pub(super) fn search_box(
    id: &'static str,
    leading: impl IntoElement,
    input: &Entity<InputState>,
    disabled: bool,
    theme: &DbxTheme,
) -> Div {
    h_flex()
        .debug_selector(move || id.into())
        .h(ds(34.))
        .gap_2()
        .px_2()
        .rounded(theme.radius_md)
        .border_1()
        .border_color(theme.border)
        .bg(theme.background)
        .child(leading)
        .child(div().flex_1().min_w_0().child(Input::new(input).appearance(false).bordered(false).disabled(disabled)))
}

/// The `Search` icon of a search box.
pub(super) fn search_icon(theme: &DbxTheme) -> gpui_kit::Svg {
    icon(IconName::Search, 16., theme.muted_foreground)
}

/// `button.hover:text-foreground disabled:opacity-50` in a `text-xs text-muted-foreground` row.
pub(super) fn link_button(
    id: &'static str,
    label: SharedString,
    disabled: bool,
    theme: &DbxTheme,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let foreground = theme.foreground;
    div().id(id).debug_selector(move || id.into()).child(label).map(|link| {
        if disabled {
            link.opacity(0.5)
        } else {
            link.cursor_pointer().hover(move |style| style.text_color(foreground)).on_click(on_click)
        }
    })
}

/// The `text-xs text-muted-foreground` row above the list: the count, then the links.
pub(super) fn counts_row(count: Div, links: Vec<Stateful<Div>>, theme: &DbxTheme) -> Div {
    h_flex()
        .justify_between()
        .text_size(ds(12.))
        .line_height(ds(16.))
        .text_color(theme.muted_foreground)
        .child(count)
        .child(h_flex().gap_2().children(links))
}

/// `<p class="text-xs text-destructive">`.
pub(super) fn warning(id: &'static str, text: SharedString, theme: &DbxTheme) -> Div {
    div()
        .debug_selector(move || id.into())
        .text_size(ds(12.))
        .line_height(ds(16.))
        .text_color(theme.destructive)
        .child(text)
}

/// The list frame: `h-72 overflow-y-auto rounded-md border bg-background/50 p-1`.
pub(super) fn list_frame(id: &'static str, theme: &DbxTheme) -> Stateful<Div> {
    div()
        .id(id)
        .debug_selector(move || id.into())
        .h(ds(288.))
        .overflow_y_scroll()
        .rounded(theme.radius_md)
        .border_1()
        .border_color(theme.border)
        .bg(with_opacity(theme.background, 0.5))
        .p_1()
}

/// `flex h-full items-center justify-center gap-2 text-sm text-muted-foreground` with the spinner.
pub(super) fn loading_state(id: &'static str, text: SharedString, theme: &DbxTheme) -> Div {
    h_flex()
        .debug_selector(move || id.into())
        .size_full()
        .justify_center()
        .gap_2()
        .text_size(ds(14.))
        .line_height(ds(20.))
        .text_color(theme.muted_foreground)
        .child(icon(IconName::LoaderCircle, 16., theme.muted_foreground))
        .child(text)
}

/// `p-3 text-sm` text in the list (`text-muted-foreground` or `text-destructive`).
pub(super) fn list_message(id: &'static str, text: SharedString, destructive: bool, theme: &DbxTheme) -> Div {
    div()
        .debug_selector(move || id.into())
        .p_3()
        .text_size(ds(14.))
        .line_height(ds(20.))
        .text_color(if destructive { theme.destructive } else { theme.muted_foreground })
        .child(text)
}

/// One name: `flex h-8 w-full min-w-0 items-center gap-2 rounded-sm px-2 text-left text-sm
/// hover:bg-accent hover:text-accent-foreground` with the check box icon.
pub(super) fn name_row(
    prefix: &'static str,
    ix: usize,
    name: &str,
    selected: bool,
    theme: &DbxTheme,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let selector = format!("{prefix}-{ix}");
    let (hover, hover_fg) = (theme.accent, theme.accent_foreground);
    h_flex()
        .id((prefix, ix))
        .debug_selector(move || selector.clone())
        .h(ds(32.))
        .w_full()
        .min_w_0()
        .gap_2()
        .px_2()
        .rounded(theme.radius_sm)
        .text_size(ds(14.))
        .line_height(ds(20.))
        .cursor_pointer()
        .hover(move |style| style.bg(hover).text_color(hover_fg))
        .on_click(on_click)
        .child(if selected {
            icon(IconName::SquareCheck, 16., theme.primary)
        } else {
            icon(IconName::Square, 16., theme.muted_foreground)
        })
        .child(div().min_w_0().truncate().child(name.to_string()))
}

/// The dialog header: `DialogTitle` (`text-base leading-none font-medium`) and the muted description.
pub(super) fn dialog_header(title: SharedString, description: SharedString, theme: &DbxTheme) -> Div {
    v_flex()
        .px_4()
        .gap_2()
        .child(div().text_size(ds(16.)).line_height(ds(16.)).font_weight(FontWeight::MEDIUM).child(title))
        .child(div().text_size(ds(14.)).line_height(ds(20.)).text_color(theme.muted_foreground).child(description))
}

/// The prompt frame every picker dialog shares: Esc and a click outside cancel.
pub(super) fn dialog_frame<T: 'static>(
    id: &'static str,
    focus: &FocusHandle,
    theme: &DbxTheme,
    cx: &mut Context<T>,
    cancel: impl Fn(&mut T, &mut Window, &mut Context<T>) + Clone + 'static,
) -> Stateful<gpui_kit::Div> {
    let escape = cancel.clone();
    let this = cx.entity().downgrade();
    let outside = this.clone();
    v_flex()
        .id(id)
        .debug_selector(move || id.into())
        .track_focus(focus)
        .relative()
        .w_full()
        .pt_4()
        .gap_4()
        .text_size(ds(14.))
        .line_height(ds(20.))
        .text_color(theme.popover_foreground)
        .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
            if event.keystroke.key == "escape" {
                escape(this, window, cx);
                cx.stop_propagation();
            }
        }))
        .on_mouse_down_out(move |_, window, cx| {
            let _ = outside.update(cx, |this, cx| cancel(this, window, cx));
        })
}

impl Render for VisibleDatabasesDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let model = &self.model;
        let busy = model.loading || !model.error.is_empty();
        let loading = model.loading;
        let this = cx.entity().downgrade();

        let title = crate::i18n::t(cx, &model.key("title"));
        let description = crate::i18n::t_args(cx, &model.key("description"), &[("connection", &self.connection_name)]);

        let search = search_box("visible-databases-search", search_icon(&theme), &self.search, busy, &theme);
        // `Asterisk` is not a bundled icon: the same glyph as text.
        let patterns = self.patterns.as_ref().map(|input| {
            let hint = crate::i18n::t(cx, "visibleDatabases.patternsHint");
            let hint = if model.parsed_patterns().is_empty() {
                hint.to_string()
            } else {
                format!(
                    "{hint} · {}",
                    crate::i18n::t_args(
                        cx,
                        "visibleDatabases.patternsMatchCount",
                        &[("count", &model.pattern_match_count().to_string())]
                    )
                )
            };
            v_flex()
                .gap_1()
                .child(search_box(
                    "visible-databases-patterns",
                    div().w(ds(16.)).flex_shrink_0().text_center().text_color(theme.muted_foreground).child("*"),
                    input,
                    busy,
                    &theme,
                ))
                .child(
                    div()
                        .debug_selector(|| "visible-databases-patterns-hint".into())
                        .px_1()
                        .text_size(ds(12.))
                        .line_height(ds(16.))
                        .text_color(theme.muted_foreground)
                        .child(hint),
                )
        });

        let count = div().debug_selector(|| "visible-databases-count".into()).child(crate::i18n::t_args(
            cx,
            "visibleDatabases.selectedCount",
            &[("selected", &model.selected_count().to_string()), ("total", &model.total_count().to_string())],
        ));
        let act = |f: fn(&mut VisibleModel)| {
            let this = this.clone();
            move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                let _ = this.update(cx, |dialog, cx| {
                    f(&mut dialog.model);
                    cx.notify();
                });
            }
        };
        let mut links = vec![link_button(
            "visible-databases-select-all",
            crate::i18n::t(cx, "visibleDatabases.selectAll"),
            loading,
            &theme,
            act(VisibleModel::select_all),
        )];
        if model.mode == VisibleMode::Saved && model.is_searching() {
            links.push(link_button(
                "visible-databases-select-filtered",
                crate::i18n::t(cx, "visibleDatabases.selectFiltered"),
                loading,
                &theme,
                act(VisibleModel::select_filtered),
            ));
        }
        links.push(link_button(
            "visible-databases-clear",
            crate::i18n::t(cx, "visibleDatabases.clear"),
            loading,
            &theme,
            act(VisibleModel::clear),
        ));
        let show_all = this.clone();
        links.push(link_button(
            "visible-databases-show-all",
            crate::i18n::t(cx, "visibleDatabases.showAll"),
            model.show_all_disabled(),
            &theme,
            move |_, window, cx| {
                let _ = show_all.update(cx, |dialog, cx| dialog.show_all(window, cx));
            },
        ));

        let empty_warning = (!loading && model.error.is_empty() && !model.can_save()).then(|| {
            warning("visible-databases-empty-selection", crate::i18n::t(cx, &model.key("emptySelection")), &theme)
        });
        let system = model.has_system_objects().then(|| {
            let toggle = this.clone();
            let shown = model.show_system;
            h_flex().h(ds(32.)).px_1().rounded(theme.radius_md).child(checkbox_label(
                "visible-databases-show-system",
                shown,
                busy,
                false,
                crate::i18n::t(
                    cx,
                    &model.key(if model.schema_mode { "showSystemSchemas" } else { "showSystemDatabases" }),
                ),
                &theme,
                move |_, cx| {
                    let _ = toggle.update(cx, |dialog, cx| {
                        dialog.model.set_show_system(!shown);
                        cx.notify();
                    });
                },
            ))
        });

        let list = if loading {
            list_frame("visible-databases-list", &theme).child(loading_state(
                "visible-databases-loading",
                crate::i18n::t(cx, "common.loading"),
                &theme,
            ))
        } else if !model.error.is_empty() {
            list_frame("visible-databases-list", &theme).child(list_message(
                "visible-databases-error",
                crate::i18n::t_args(cx, &model.key("loadFailed"), &[("message", &model.error)]),
                true,
                &theme,
            ))
        } else {
            let names = model.filtered();
            if names.is_empty() {
                list_frame("visible-databases-list", &theme).child(list_message(
                    "visible-databases-none",
                    crate::i18n::t(cx, "grid.noSearchResults"),
                    false,
                    &theme,
                ))
            } else {
                let rows: Vec<AnyElement> = names
                    .iter()
                    .enumerate()
                    .map(|(ix, name)| {
                        let toggle = this.clone();
                        let target = name.clone();
                        name_row("visible-database-row", ix, name, model.is_selected(name), &theme, move |_, _, cx| {
                            let _ = toggle.update(cx, |dialog, cx| {
                                dialog.model.toggle(&target);
                                cx.notify();
                            });
                        })
                        .into_any_element()
                    })
                    .collect();
                list_frame("visible-databases-list", &theme).children(rows)
            }
        };

        let save_disabled = busy || !model.can_save();
        let cancel = this.clone();
        let save = this.clone();
        let body = v_flex()
            .px_4()
            .gap_4()
            .child(search)
            .children(patterns)
            .child(counts_row(count, links, &theme))
            .children(empty_warning)
            .children(system)
            .child(list);
        dialog_frame("visible-databases-dialog", &self.focus, &theme, cx, |this: &mut Self, window, cx| {
            this.cancel(window, cx)
        })
        .child(dialog_header(title, description, &theme))
        .child(body)
        .child(
            footer(&theme)
                .child(button(
                    "visible-databases-cancel",
                    crate::i18n::t(cx, "dangerDialog.cancel"),
                    ButtonKind::Outline,
                    false,
                    &theme,
                    move |_, window, cx| {
                        let _ = cancel.update(cx, |dialog, cx| dialog.cancel(window, cx));
                    },
                ))
                .child(button(
                    "visible-databases-save",
                    crate::i18n::t(cx, &model.key("save")),
                    ButtonKind::Primary,
                    save_disabled,
                    &theme,
                    move |_, window, cx| {
                        let _ = save.update(cx, |dialog, cx| dialog.save(window, cx));
                    },
                )),
        )
    }
}

// ------------------------------------------------------------------------------ loading names

/// `loadVisibleDatabaseNames` (CD:4740-4751) over an open connection: the schemas of an Oracle-like
/// connection, the Redis databases, the MongoDB databases, else `list_databases`.
pub async fn list_object_names(services: &Services, config: &ConnectionConfig) -> Result<Vec<String>, String> {
    let state = &services.state;
    let id = &config.id;
    if connection_uses_connection_root_schema_mode(config) {
        return core::list_schemas_core(state, id, config.database.as_deref().unwrap_or_default()).await;
    }
    match config.db_type.as_str() {
        "redis" => Ok(dbx_core::redis_ops::redis_list_databases_core(state, id)
            .await?
            .into_iter()
            .map(|database| database.db.to_string())
            .collect()),
        "mongodb" => dbx_core::mongo_ops::mongo_list_databases_core(state, id).await,
        _ => Ok(core::list_databases_core(state, id).await?.into_iter().map(|database| database.name).collect()),
    }
}

/// The draft connection of a picker: connected, listed ([`list_object_names`], or
/// [`super::production_databases::list_production_names`] with `production`), and disconnected
/// whatever happened (`finally { api.disconnectDb(draftId) }`). Run it on the runtime.
pub async fn with_draft_connection(
    services: &Services,
    config: ConnectionConfig,
    production: bool,
) -> Result<Vec<String>, String> {
    let id = config.id.clone();
    let result = match dbx_app::connect::connect(&services.state, config.clone(), None).await {
        Ok(_) if production => super::production_databases::list_production_names(services, &config).await,
        Ok(_) => list_object_names(services, &config).await,
        Err(error) => Err(error),
    };
    let _ = dbx_app::connect::disconnect(&services.state, &id, None).await;
    result
}

// ------------------------------------------------------------------------------ the footer button

/// The connection dialog's picker state (`visibleDatabaseNames`, `isLoadingVisibleDatabases`, the open
/// dialog).
#[derive(Default)]
pub struct VisiblePickerState {
    /// `visibleDatabaseNames`, with the connection fingerprint they were loaded for: names of another
    /// target are stale (`resetVisibleDatabaseDraftState`).
    names: Vec<String>,
    names_key: String,
    /// `isLoadingVisibleDatabases`.
    pub(crate) loading: bool,
    /// Bumped by every load: an older one is dropped.
    run: u64,
    dialog: Option<(Entity<VisibleDatabasesDialog>, Subscription)>,
}

impl VisiblePickerState {
    pub fn dialog(&self) -> Option<&Entity<VisibleDatabasesDialog>> {
        self.dialog.as_ref().map(|(dialog, _)| dialog)
    }
}

/// The form write of Save (`saveVisibleDatabaseSelection`, CD:4874-4887): the database list, or for
/// schemas the list under the database key (and no database list).
pub fn apply_selection(config: &mut ConnectionConfig, schema_mode: bool, names: &[String], selected: &[String]) {
    let selected = normalize_selection(selected, names);
    if schema_mode {
        let key = config.database.clone().unwrap_or_default();
        config.visible_databases = None;
        config.visible_schemas.get_or_insert_with(HashMap::new).insert(key, selected);
    } else {
        config.visible_databases = Some(selected);
    }
}

/// The form write of "Show all" (`showAllVisibleDatabases`, CD:4862-4872 and
/// `handleDraftSchemasShowAll`).
pub fn apply_show_all(config: &mut ConnectionConfig, schema_mode: bool) {
    if schema_mode {
        let key = config.database.clone().unwrap_or_default();
        if let Some(schemas) = config.visible_schemas.as_mut() {
            schemas.remove(&key);
            if schemas.is_empty() {
                config.visible_schemas = None;
            }
        }
    }
    config.visible_databases = None;
}

impl ConnectionDialog {
    /// `canChooseVisibleDatabases`.
    pub fn can_choose_visible_databases(&self) -> bool {
        can_choose_visible_databases(&self.form.config)
    }

    /// `isLoadingVisibleDatabases`.
    pub fn is_loading_visible_databases(&self) -> bool {
        self.visible.loading
    }

    /// The names loaded for the current target (`visibleDatabaseNames`).
    fn current_visible_names(&self) -> &[String] {
        if self.visible.names_key == self.form.visible_names_key() {
            &self.visible.names
        } else {
            &[]
        }
    }

    /// Tests: the names a picker loaded for the current target.
    #[cfg(test)]
    pub(crate) fn set_visible_names_for_test(&mut self, names: &[&str]) {
        self.visible.names = names.iter().map(|name| name.to_string()).collect();
        self.visible.names_key = self.form.visible_names_key();
    }

    /// `hasVisibleObjectFilter`.
    pub fn has_visible_object_filter(&self) -> bool {
        let model = VisibleModel::new(VisibleMode::Draft, self.form.config.clone());
        model.configured_selection().is_some()
    }

    /// The footer button's label (CD:8953): `visibleObjectSummary` while a filter is set, else
    /// "Select visible databases" / "Configure Visible Objects".
    pub fn visible_databases_label(&self, cx: &App) -> SharedString {
        let model = VisibleModel::new(VisibleMode::Draft, self.form.config.clone());
        let selected = match model.configured_selection() {
            Some(selected) => selected,
            None => {
                return crate::i18n::t(
                    cx,
                    if model.schema_mode {
                        "contextMenu.configureVisibleObjects"
                    } else {
                        "contextMenu.selectVisibleDatabases"
                    },
                )
            }
        };
        let total = self.current_visible_names().len().to_string();
        crate::i18n::t_args(
            cx,
            &model.key("selectedCount"),
            &[("selected", &selected.len().to_string()), ("total", &total)],
        )
    }

    /// The draft config a picker connects with (`{...connectionConfigForSubmit(draftId), id:
    /// draftId, one_time: true}`).
    pub(crate) fn draft_visible_config(
        &self,
        draft_id: &str,
    ) -> Result<ConnectionConfig, crate::connections::submit::SubmitError> {
        let submit = self.submit_config(draft_id, "")?;
        let mut config = submit.config;
        config.id = draft_id.to_string();
        config.one_time = true;
        Ok(config)
    }

    /// `preloadVisibleDatabaseNames` (CD:4512-4531): silently load the names so the summary shows a
    /// real total. Opening an edit with a filter set does it.
    pub(crate) fn preload_visible_database_names(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // A real connect: only the app (`main.rs`) opts in, so no test reaches a server by opening Edit.
        if !cx.has_global::<AllowVisiblePreconnect>()
            || !self.can_choose_visible_databases()
            || !self.has_visible_object_filter()
            || self.visible.loading
            || !self.current_visible_names().is_empty()
            || !self.ensure_connection_host_resolved(window, cx)
        {
            return;
        }
        let key = self.form.visible_names_key();
        let draft_id = draft_visible_databases_connection_id(&uuid::Uuid::new_v4().to_string());
        let Ok(config) = self.draft_visible_config(&draft_id) else { return };
        self.visible.loading = true;
        self.visible.run += 1;
        let run = self.visible.run;
        let Some(services) = cx.try_global::<Services>().cloned() else { return };
        let task = on_runtime(async move { with_draft_connection(&services, config, false).await });
        cx.spawn_in(window, async move |this, cx| {
            let names = task.await.and_then(|names| names).unwrap_or_default();
            let _ = this.update(cx, |this, cx| {
                if this.visible.run == run {
                    this.visible.loading = false;
                    // "silently fail": an error leaves the total at 0.
                    this.visible.names = names;
                    this.visible.names_key = key;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// `openVisibleDatabasesPicker` (CD:4533-4568): connect a draft, list, disconnect, then show the
    /// dialog (with the error text when any step failed).
    pub fn open_visible_databases_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.ensure_connection_host_resolved(window, cx) {
            return;
        }
        if !self.can_choose_visible_databases() || self.visible.loading {
            return;
        }
        self.visible.loading = true;
        self.visible.run += 1;
        let run = self.visible.run;
        let key = self.form.visible_names_key();
        let draft_id = draft_visible_databases_connection_id(&uuid::Uuid::new_v4().to_string());
        let config = match self.draft_visible_config(&draft_id) {
            Ok(config) => config,
            Err(error) => {
                let translate = |key: &str, args: &[(&str, &str)]| crate::i18n::t_args(cx, key, args).to_string();
                let message = error.render(&translate);
                return self.finish_visible_open(run, key, Err(message), window, cx);
            }
        };
        let Some(services) = cx.try_global::<Services>().cloned() else {
            return self.finish_visible_open(run, key, Err("Services are not available".into()), window, cx);
        };
        let task = on_runtime(async move { with_draft_connection(&services, config, false).await });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await.and_then(|names| names);
            let _ = this.update_in(cx, |this, window, cx| this.finish_visible_open(run, key, result, window, cx));
        })
        .detach();
        cx.notify();
    }

    fn finish_visible_open(
        &mut self,
        run: u64,
        key: String,
        result: Result<Vec<String>, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.visible.run != run {
            return;
        }
        self.visible.loading = false;
        let mut model = VisibleModel::new(VisibleMode::Draft, self.form.config.clone());
        let result = result.map_err(|error| mongodb_auth_failure_hint(&error));
        if let Err(message) = &result {
            // `testResult = { ok: false, message }` (CD:4562): the footer status line, no modal.
            self.test_state = super::dialog::TestState::Done {
                run_id: self.form.test_run_id,
                ok: false,
                message: message.clone(),
                scope: super::dialog::TestScope::Connection,
            };
        }
        if let Ok(names) = &result {
            self.visible.names = names.clone();
            self.visible.names_key = key;
        }
        model.finish_load(result);
        let name = self.visible_dialog_name();
        let dialog = cx.new(|cx| VisibleDatabasesDialog::new(model, name, window, cx));
        if !VisibleDatabasesDialog::open(&dialog, window, cx) {
            cx.notify();
            return;
        }
        let subscription = cx.subscribe_in(&dialog, window, |this, _, event: &VisibleDatabasesEvent, window, cx| {
            this.on_visible_dialog_event(event, window, cx);
        });
        self.visible.dialog = Some((dialog, subscription));
        cx.notify();
    }

    /// `form.name || selectedProfile().label`.
    pub(crate) fn visible_dialog_name(&self) -> String {
        if self.form.config.name.is_empty() {
            self.form.selected_profile_label().to_string()
        } else {
            self.form.config.name.clone()
        }
    }

    /// Save and "Show all" write the form; the dialog closed itself.
    fn on_visible_dialog_event(&mut self, event: &VisibleDatabasesEvent, window: &mut Window, cx: &mut Context<Self>) {
        let schema_mode = connection_uses_connection_root_schema_mode(&self.form.config);
        match event {
            VisibleDatabasesEvent::Save { selected, .. } => {
                let names = self.current_visible_names().to_vec();
                apply_selection(&mut self.form.config, schema_mode, &names, selected);
            }
            VisibleDatabasesEvent::ShowAll => {
                apply_show_all(&mut self.form.config, schema_mode);
                self.visible.names.clear();
            }
            VisibleDatabasesEvent::Cancel => {}
        }
        self.visible.dialog = None;
        // The dialog layer gives the focus back to the config step.
        self.focus.focus(window, cx);
        cx.notify();
    }

    /// The footer button (CD:8950-8954): `ListFilter` (a spinner while loading) and the label.
    pub(crate) fn render_visible_databases_button(&self, theme: &DbxTheme, cx: &mut Context<Self>) -> AnyElement {
        use super::widgets::{button_frame, ButtonVariant};
        let loading = self.visible.loading;
        let disabled = self.is_testing()
            || self.testing_ssh_tunnel()
            || self.saving
            || loading
            || !self.form.has_required_connection_target();
        button_frame("connection-footer-visible-databases", ButtonVariant::Outline, disabled, theme)
            .h(ds(32.))
            .px(ds(10.))
            .gap(ds(6.))
            .child(
                icon(if loading { IconName::LoaderCircle } else { IconName::ListFilter }, 16., theme.foreground)
                    .mr(ds(6.)),
            )
            .child(self.visible_databases_label(cx))
            .when(!disabled, |button| {
                button.on_click(cx.listener(|this, _, window, cx| this.open_visible_databases_picker(window, cx)))
            })
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn config(fields: serde_json::Value) -> ConnectionConfig {
        let mut fields = fields;
        for (key, value) in [
            ("id", json!("c1")),
            ("name", json!("Conn")),
            ("host", json!("h")),
            ("port", json!(0)),
            ("username", json!("")),
            ("password", json!("")),
        ] {
            fields.as_object_mut().unwrap().entry(key).or_insert(value);
        }
        serde_json::from_value(fields).unwrap()
    }

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|name| name.to_string()).collect()
    }

    #[test]
    fn patterns_split_on_every_separator_and_dedupe() {
        assert_eq!(parse_patterns_input("a,b\r\nc；d，e;a"), ["a", "b", "c", "d", "e"]);
        assert!(parse_patterns_input(" , ,").is_empty());
    }

    #[test]
    fn model_lists_default_names_and_system_checkbox() {
        let mut model = VisibleModel::new(VisibleMode::Draft, config(json!({ "db_type": "mysql" })));
        model.finish_load(Ok(names(&["app", "mysql", "sys", "shop"])));
        assert_eq!(model.selected, ["app", "shop"], "the system databases start unselected");
        assert!(!model.show_system && model.has_system_objects());
        assert_eq!(model.listed(), ["app", "shop"]);
        assert_eq!((model.selected_count(), model.total_count()), (2, 2));
        model.set_show_system(true);
        assert_eq!(model.total_count(), 4);
        model.toggle("sys");
        assert!(model.is_selected("sys"));
        model.set_show_system(false);
        assert!(!model.is_selected("sys"), "hiding the system names drops them from the selection");
    }

    #[test]
    fn saved_selection_showing_a_system_name_turns_the_checkbox_on() {
        let mut model = VisibleModel::new(
            VisibleMode::Saved,
            config(json!({ "db_type": "mysql", "visible_databases": ["mysql", "app", "gone"] })),
        );
        model.finish_load(Ok(names(&["app", "mysql", "shop"])));
        assert_eq!(model.selected, ["mysql", "app"]);
        assert!(model.show_system);
    }

    #[test]
    fn search_select_filtered_and_pattern_count() {
        let mut model = VisibleModel::new(
            VisibleMode::Saved,
            config(json!({ "db_type": "postgres", "visible_database_patterns": ["app%", "tmp__"] })),
        );
        model.finish_load(Ok(names(&["appdb", "app_archive", "shop", "tmp_1"])));
        assert_eq!(model.patterns_input, "app%, tmp__");
        assert_eq!(model.pattern_match_count(), 3);
        model.search = " APP ".into();
        assert_eq!(model.filtered(), ["appdb", "app_archive"]);
        model.select_filtered();
        assert_eq!(model.selected, ["appdb", "app_archive"]);
        model.clear();
        assert!(!model.can_save());
    }

    #[test]
    fn load_error_empties_the_dialog() {
        let mut model = VisibleModel::new(VisibleMode::Draft, config(json!({ "db_type": "mysql" })));
        model.loading = true;
        model.finish_load(Err("refused".into()));
        assert!(!model.loading && model.names.is_empty() && model.selected.is_empty());
        assert_eq!(model.error, "refused");
    }

    #[test]
    fn schema_mode_reads_and_writes_the_database_key() {
        let mut oracle = config(json!({ "db_type": "oracle", "database": "ORCL", "visible_databases": ["HR"] }));
        let model = VisibleModel::new(VisibleMode::Draft, oracle.clone());
        assert!(model.schema_mode);
        assert_eq!(model.configured_selection(), Some(vec!["HR".to_string()]), "the draft falls back to the list");
        apply_selection(&mut oracle, true, &names(&["HR", "SCOTT"]), &names(&["SCOTT", "missing", "SCOTT"]));
        assert!(oracle.visible_databases.is_none());
        assert_eq!(oracle.visible_schemas.as_ref().unwrap()["ORCL"], ["SCOTT"]);
        apply_show_all(&mut oracle, true);
        assert!(oracle.visible_schemas.is_none() && oracle.visible_databases.is_none());
        let mut mysql = config(json!({ "db_type": "mysql" }));
        apply_selection(&mut mysql, false, &names(&["a", "b"]), &names(&["b", "a"]));
        assert_eq!(mysql.visible_databases, Some(names(&["b", "a"])));
        apply_show_all(&mut mysql, false);
        assert!(mysql.visible_databases.is_none());
    }

    #[test]
    fn draft_ids_follow_vue() {
        assert_eq!(draft_visible_databases_connection_id("x"), "__visible_draft_x");
        assert_eq!(draft_visible_schemas_connection_id(""), "__visible_schema_draft_");
    }
}
