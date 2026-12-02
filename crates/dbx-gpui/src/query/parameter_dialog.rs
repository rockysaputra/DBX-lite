//! The SQL parameter step of a run and its dialog.
//!
//! - [`prepare_execution`] is `resolvedExecutableSql` + `supportsSqlTemplateParameters` +
//!   `prepareSqlParameterDialog` (`useSqlExecution.ts:193-207`, `:318-338`, `:809`): the `@set`
//!   expansion (gated on the connection's raw `db_type`), then the placeholders of the enabled
//!   syntaxes (gated on the effective type). Pure; the query surface runs it off the foreground
//!   thread.
//! - [`DialogModel`] is the state of `SqlParameterDialog.vue`: the open-time seeding from the
//!   history, the kind / value / history edits, Clear values, Use raw for all, and Execute, which
//!   remembers the values and runs exactly the previewed SQL.
//! - [`ParameterDialog`] draws it (`sm:max-w-[720px]`) in the prompt layer; [`ask_parameters`]
//!   queues it and answers the SQL to run (`Execute` or `Ignore`) or `None` (Cancel, Esc).

use crate::workspace::metrics::ds;
use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;
use std::time::Duration;

use dbx_core::models::connection::{ConnectionConfig, DatabaseType};
use futures::channel::mpsc;
use futures::StreamExt as _;
use gpui_kit::component::highlighter::SyntaxHighlighter;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{h_flex, v_flex, ActiveTheme as _, Rope};
use gpui_kit::{
    deferred, div, prelude::*, px, svg, App, AsyncApp, ClickEvent, Context, Div, Entity, EventEmitter, FocusHandle,
    FontWeight, HighlightStyle, KeyDownEvent, Render, SharedString, Stateful, StyledText, Subscription, Task,
    WeakEntity, Window,
};
use serde_json::{Map, Value};

use crate::connection_dialog::modal_queue::{self, footer, ActiveModal, PendingPrompt};
use crate::connection_dialog::overlay;
use crate::connections::rules::effective_database_type;
use crate::editor::themes::{EditorLook, ResolvedEditorTheme};
use crate::i18n::t;
use crate::icons::IconName;
use crate::settings::editor::EditorSettingsView;
use crate::sql::parameter_history;
use crate::sql::parameters::{
    extract_parameters, substitute_parameters, supports_template_parameters, ParamDescriptor, ParamKind, ParamSyntax,
    ParamValue,
};
use crate::sql::variable_syntax::{enabled_parameter_syntaxes, resolve_toggles};
use crate::sql::variables::expand_variables_with;
use crate::theme::{with_opacity, DbxTheme};
use crate::workspace::title_bar::Toast;

/// `sm:max-w-[720px]`.
pub const PARAMETER_DIALOG_WIDTH: f32 = 720.;
/// `closeParameterHistory`'s `setTimeout(…, 120)`.
pub const HISTORY_CLOSE_DELAY: Duration = Duration::from_millis(120);

// ---------------------------------------------------------------------------------------------
// The parameter step (pure)
// ---------------------------------------------------------------------------------------------

/// The settings the step reads: `sqlVariableSubstitutionEnabled` and `sqlVariableSyntaxOverrides`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SubstitutionSettings {
    pub enabled: bool,
    pub overrides: Map<String, Value>,
}

impl SubstitutionSettings {
    /// The normalized values of the applied editor settings.
    pub fn from_view(view: &EditorSettingsView) -> Self {
        SubstitutionSettings {
            enabled: view.editor_tab_value("sqlVariableSubstitutionEnabled").as_bool().unwrap_or(true),
            overrides: view.sql_variable_syntax_overrides(),
        }
    }

    pub fn read(cx: &App) -> Self {
        match cx.try_global::<EditorSettingsView>() {
            Some(view) => Self::from_view(view),
            None => SubstitutionSettings { enabled: true, overrides: Map::new() },
        }
    }
}

/// What a run executes before the dialog: the SQL Vue resolved and where it came from.
#[derive(Debug, Clone, Copy)]
pub struct ExecutionInput<'a> {
    /// The resolved SQL (the trimmed selection or statement, or a string override).
    pub resolved: &'a str,
    /// `fullSql.slice(0, selectionTo)` for an editor snapshot; `None` for a string override (the
    /// SQL is its own declaration context).
    pub declaration_sql: Option<&'a str>,
    /// `selectionFrom` + the selection's leading white space, for a snapshot with a non-blank
    /// selection (a statement range counts as one).
    pub selection_offset: Option<usize>,
}

/// The dialog's props (`sqlParameterSourceSql`, `sqlParameterNames`, ...).
#[derive(Debug, Clone, PartialEq)]
pub struct ParameterRequest {
    pub sql: String,
    pub parameters: Vec<ParamDescriptor>,
    /// The effective database type name (`effectiveDatabaseTypeForConnection ?? db_type`).
    pub database_type: Option<String>,
    pub db: Option<DatabaseType>,
    /// `enabledSqlParameterSyntaxes(toggles)`; `None` (all) only for a request built by hand.
    pub enabled: Option<Vec<ParamSyntax>>,
    pub source_offset: Option<usize>,
}

/// The outcome of the step.
#[derive(Debug, Clone, PartialEq)]
pub struct PreparedExecution {
    /// The SQL after the `@set` expansion.
    pub sql: String,
    pub source_offset: Option<usize>,
    pub supports_template_parameters: bool,
    /// The dialog to show; `None` runs `sql` directly.
    pub dialog: Option<ParameterRequest>,
}

/// `resolvedExecutableSql` then `prepareSqlParameterDialog`.
pub fn prepare_execution(
    input: ExecutionInput<'_>,
    connection: Option<&ConnectionConfig>,
    settings: &SubstitutionSettings,
) -> PreparedExecution {
    let raw_type = connection.map(|config| config.db_type.as_str());
    let effective = connection.map(|config| effective_database_type(config).to_string());
    let db = effective.as_deref().and_then(crate::sql::completion::parse_database_type);
    // `atSet` is gated on the raw `db_type`, the parameter toggles on the effective type (Vue).
    let at_set = resolve_toggles(Some(&settings.overrides), raw_type, settings.enabled).at_set;
    let sql = if at_set {
        expand_variables_with(input.resolved, input.declaration_sql.or(Some(input.resolved)), db).sql
    } else {
        input.resolved.to_string()
    };
    let source_offset = input.selection_offset.filter(|_| sql == input.resolved);
    let supports = supports_template_parameters(raw_type, &sql);
    let dialog = if supports && !sql.trim().is_empty() {
        let toggles = resolve_toggles(Some(&settings.overrides), effective.as_deref(), settings.enabled);
        let enabled = enabled_parameter_syntaxes(&toggles);
        let parameters = extract_parameters(&sql, db, Some(&enabled));
        (!parameters.is_empty()).then(|| ParameterRequest {
            sql: sql.clone(),
            parameters,
            database_type: effective.clone(),
            db,
            enabled: Some(enabled),
            source_offset,
        })
    } else {
        None
    };
    PreparedExecution { sql, source_offset, supports_template_parameters: supports, dialog }
}

// ---------------------------------------------------------------------------------------------
// The dialog state (pure)
// ---------------------------------------------------------------------------------------------

fn set_entry<T>(list: &mut Vec<(String, T)>, key: &str, value: T) {
    match list.iter_mut().find(|(name, _)| name == key) {
        Some(entry) => entry.1 = value,
        None => list.push((key.to_string(), value)),
    }
}

fn get_entry<'a, T>(list: &'a [(String, T)], key: &str) -> Option<&'a T> {
    list.iter().find(|(name, _)| name == key).map(|(_, value)| value)
}

/// `SqlParameterDialog.vue`'s state. `values` and `histories` keep Vue's object key order.
#[derive(Debug, Clone, PartialEq)]
pub struct DialogModel {
    pub request: ParameterRequest,
    pub values: Vec<(String, ParamValue)>,
    pub histories: Vec<(String, Vec<ParamValue>)>,
    /// `activeHistoryName`: the input whose history list may show.
    pub active_history: String,
}

impl DialogModel {
    /// The open `watch`: each parameter starts from its newest history entry, else an empty string.
    pub fn open(request: ParameterRequest, load: impl Fn(&str) -> Vec<ParamValue>) -> Self {
        let mut values = Vec::new();
        let mut histories = Vec::new();
        for parameter in &request.parameters {
            let history = load(&parameter.key);
            let seed = history.first().cloned().unwrap_or_else(ParamValue::empty);
            set_entry(&mut values, &parameter.key, seed);
            set_entry(&mut histories, &parameter.key, history);
        }
        DialogModel { request, values, histories, active_history: String::new() }
    }

    pub fn value(&self, key: &str) -> Option<&ParamValue> {
        get_entry(&self.values, key)
    }

    pub fn history(&self, key: &str) -> &[ParamValue] {
        get_entry(&self.histories, key).map_or(&[], Vec::as_slice)
    }

    /// `syntaxLabel`: `<foreach>` for a collection, else the syntax's symbol.
    pub fn syntax_label(parameter: &ParamDescriptor) -> &'static str {
        if parameter.collection {
            "<foreach>"
        } else {
            parameter.syntax.label()
        }
    }

    /// `updateKind`.
    pub fn update_kind(&mut self, key: &str, kind: ParamKind) {
        let current = self.value(key).cloned();
        let value = if kind == ParamKind::Null {
            "NULL".to_string()
        } else {
            match &current {
                Some(current) if current.kind == ParamKind::Null => String::new(),
                Some(current) => current.value.clone(),
                None => String::new(),
            }
        };
        set_entry(&mut self.values, key, ParamValue::new(kind, value));
    }

    /// `setAllParametersToRaw`.
    pub fn set_all_raw(&mut self) {
        for parameter in self.request.parameters.clone() {
            let current = self.value(&parameter.key).cloned().unwrap_or_else(ParamValue::empty);
            set_entry(&mut self.values, &parameter.key, ParamValue::new(ParamKind::Raw, current.value));
        }
    }

    /// `clearParameterValues`.
    pub fn clear_values(&mut self) {
        for parameter in self.request.parameters.clone() {
            let current = self.value(&parameter.key).cloned().unwrap_or_else(ParamValue::empty);
            set_entry(&mut self.values, &parameter.key, ParamValue::new(current.kind, ""));
        }
        self.active_history.clear();
    }

    /// `updateValue`: typing a value of the history adopts that entry's kind.
    pub fn update_value(&mut self, key: &str, value: &str) {
        let matched = self.history(key).iter().find(|entry| entry.value == value).map(|entry| entry.kind);
        let kind = matched.or_else(|| self.value(key).map(|current| current.kind)).unwrap_or(ParamKind::String);
        set_entry(&mut self.values, key, ParamValue::new(kind, value));
    }

    /// `filteredSqlParameterHistory`.
    pub fn filtered_history(&self, key: &str) -> Vec<ParamValue> {
        let history = self.history(key);
        let query = self.value(key).map(|value| crate::sql::parameters::js_trim(&value.value).to_lowercase());
        match query.filter(|query| !query.is_empty()) {
            None => history.to_vec(),
            Some(query) => {
                history.iter().filter(|entry| entry.value.to_lowercase().contains(&query)).cloned().collect()
            }
        }
    }

    /// `selectHistoryEntry`.
    pub fn select_history_entry(&mut self, key: &str, entry: &ParamValue) {
        set_entry(&mut self.values, key, entry.clone());
        self.active_history.clear();
    }

    /// `resolvedSql`: what the preview shows and Execute runs.
    pub fn resolved_sql(&self) -> String {
        substitute_parameters(&self.request.sql, &self.values, self.request.db, self.request.enabled.as_deref())
    }

    /// `execute`: remembers the values (`remember` is `rememberSqlParameterValues`) and returns the
    /// SQL to run.
    pub fn execute(
        &mut self,
        remember: impl FnOnce(&[(String, ParamValue)]) -> Vec<(String, Vec<ParamValue>)>,
    ) -> String {
        for (key, history) in remember(&self.values) {
            set_entry(&mut self.histories, &key, history);
        }
        self.resolved_sql()
    }
}

// ---------------------------------------------------------------------------------------------
// The dialog view
// ---------------------------------------------------------------------------------------------

/// What the dialog answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParameterDialogEvent {
    /// Execute (the previewed SQL) or Ignore (the source SQL): `emit("execute", sql)`.
    Execute(String),
    /// Cancel, Esc or the dialog closing (`open = false`).
    Cancelled,
}

struct Field {
    key: String,
    input: Entity<InputState>,
}

pub struct ParameterDialog {
    model: DialogModel,
    fields: Vec<Field>,
    /// The parameter whose kind list is open.
    kind_open: Option<String>,
    /// The preview's highlight runs, for (SQL, dark).
    preview_cache: Option<(String, bool, Vec<(Range<usize>, HighlightStyle)>)>,
    close_history: Option<Task<()>>,
    closed: bool,
    focus: FocusHandle,
    answers: Option<mpsc::UnboundedSender<ParameterDialogEvent>>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<ParameterDialogEvent> for ParameterDialog {}

impl ParameterDialog {
    pub fn new(request: ParameterRequest, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let model = DialogModel::open(request, |name| parameter_history::load(name, cx));
        let mut fields = Vec::new();
        let mut subscriptions = Vec::new();
        for parameter in &model.request.parameters {
            let placeholder = if parameter.collection {
                t(cx, "sqlParameters.collectionValuePlaceholder")
            } else {
                t(cx, "sqlParameters.valuePlaceholder")
            };
            let initial = model.value(&parameter.key).map(|value| value.value.clone()).unwrap_or_default();
            let input = cx.new(|cx| {
                let mut state = InputState::new(window, cx).placeholder(placeholder);
                state.set_value(initial, window, cx);
                state
            });
            let key = parameter.key.clone();
            subscriptions.push(cx.subscribe_in(
                &input,
                window,
                move |this, input, event: &InputEvent, _, cx| match event {
                    InputEvent::Change => {
                        let text = input.read(cx).value().to_string();
                        this.model.update_value(&key, &text);
                        cx.notify();
                    }
                    InputEvent::Focus => {
                        this.close_history = None;
                        this.model.active_history = key.clone();
                        cx.notify();
                    }
                    InputEvent::Blur => this.schedule_history_close(key.clone(), cx),
                    InputEvent::PressEnter { .. } => {}
                },
            ));
            fields.push(Field { key: parameter.key.clone(), input });
        }
        ParameterDialog {
            model,
            fields,
            kind_open: None,
            preview_cache: None,
            close_history: None,
            closed: false,
            focus: cx.focus_handle(),
            answers: None,
            _subscriptions: subscriptions,
        }
    }

    pub fn model(&self) -> &DialogModel {
        &self.model
    }

    pub fn is_closed(&self) -> bool {
        self.closed
    }

    /// `closeParameterHistory`: the list closes 120 ms after the input loses focus.
    fn schedule_history_close(&mut self, key: String, cx: &mut Context<Self>) {
        self.close_history = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(HISTORY_CLOSE_DELAY).await;
            let _ = this.update(cx, |this, cx| {
                if this.model.active_history == key {
                    this.model.active_history.clear();
                    cx.notify();
                }
            });
        }));
    }

    /// Pushes the model's values into the inputs after a change the inputs did not make.
    fn sync_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for field in &self.fields {
            let value = self.model.value(&field.key).map(|value| value.value.clone()).unwrap_or_default();
            if field.input.read(cx).value().as_ref() != value.as_str() {
                field.input.update(cx, |input, cx| input.set_value(value, window, cx));
            }
        }
        cx.notify();
    }

    pub fn set_kind(&mut self, key: &str, kind: ParamKind, window: &mut Window, cx: &mut Context<Self>) {
        self.kind_open = None;
        self.model.update_kind(key, kind);
        self.sync_inputs(window, cx);
    }

    pub fn use_raw_for_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.model.set_all_raw();
        self.sync_inputs(window, cx);
    }

    pub fn clear_values(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.model.clear_values();
        self.sync_inputs(window, cx);
    }

    /// Types `value` into the parameter's input (the path a keystroke takes).
    pub fn set_value(&mut self, key: &str, value: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.model.update_value(key, value);
        self.sync_inputs(window, cx);
    }

    pub fn select_history(&mut self, key: &str, entry: ParamValue, window: &mut Window, cx: &mut Context<Self>) {
        self.close_history = None;
        self.model.select_history_entry(key, &entry);
        self.sync_inputs(window, cx);
    }

    fn answer(&mut self, event: ParameterDialogEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.closed {
            return;
        }
        self.closed = true;
        if let Some(answers) = &self.answers {
            let _ = answers.unbounded_send(event.clone());
        }
        overlay::close_prompt(cx.entity_id(), window, cx);
        cx.emit(event);
        cx.notify();
    }

    /// `execute`: remember the values, close, run the previewed SQL.
    pub fn execute(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let sql = self.model.execute(|values| parameter_history::remember_all(values, cx));
        self.answer(ParameterDialogEvent::Execute(sql), window, cx);
    }

    /// `ignoreParameters`: close and run the source SQL as it is.
    pub fn ignore(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let sql = self.model.request.sql.clone();
        self.answer(ParameterDialogEvent::Execute(sql), window, cx);
    }

    pub fn cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.answer(ParameterDialogEvent::Cancelled, window, cx);
    }

    /// `copyResolvedSql`.
    pub fn copy(&mut self, cx: &mut Context<Self>) {
        cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(self.model.resolved_sql()));
        Toast::show(t(cx, "grid.copied"), Duration::from_millis(2_000), cx);
    }

    fn preview_runs(&mut self, sql: &str, dark: bool, cx: &App) -> Vec<(Range<usize>, HighlightStyle)> {
        if let Some((cached, cached_dark, runs)) = &self.preview_cache {
            if cached == sql && *cached_dark == dark {
                return runs.clone();
            }
        }
        let look = cx.try_global::<EditorSettingsView>().map_or_else(EditorLook::defaults, EditorLook::from_settings);
        let theme = ResolvedEditorTheme::current(&look, None, cx);
        let runs = if sql.is_empty() {
            Vec::new()
        } else {
            let mut highlighter = SyntaxHighlighter::new("sql");
            let rope = Rope::from(sql);
            highlighter.update(None, &rope, None);
            highlighter.styles(&(0..rope.len()), theme.highlight.as_ref())
        };
        self.preview_cache = Some((sql.to_string(), dark, runs.clone()));
        runs
    }
}

/// A footer `Button` (`h-8 px-2.5 text-sm font-medium`), `outline` or `default`, with an icon.
fn footer_button(
    id: &'static str,
    label: SharedString,
    primary: bool,
    icon: Option<IconName>,
    theme: &DbxTheme,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let (bg, fg, border, hover) = if primary {
        (theme.primary, theme.primary_foreground, gpui_kit::rgba(0x00000000), with_opacity(theme.primary, 0.8))
    } else if theme.dark {
        (with_opacity(theme.input, 0.3), theme.foreground, theme.input, with_opacity(theme.input, 0.5))
    } else {
        (theme.background, theme.foreground, theme.border, theme.muted)
    };
    div()
        .id(id)
        .debug_selector(move || id.to_string())
        .h(ds(32.))
        .px(ds(10.))
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .rounded(theme.radius_md)
        .border_1()
        .border_color(border)
        .bg(bg)
        .text_color(fg)
        .text_size(ds(14.))
        .line_height(ds(20.))
        .font_weight(FontWeight::MEDIUM)
        .whitespace_nowrap()
        .cursor_pointer()
        .hover(move |style| style.bg(hover))
        .when_some(icon, |button, icon| button.child(svg().path(icon.path()).size(ds(16.)).mr(ds(6.)).text_color(fg)))
        .child(label)
        .on_click(on_click)
}

/// The four columns `grid-cols-[minmax(140px,1fr)_104px_132px_minmax(180px,1.5fr)]`.
fn columns(name: impl IntoElement, syntax: impl IntoElement, kind: impl IntoElement, value: impl IntoElement) -> Div {
    h_flex()
        .w_full()
        .items_center()
        .gap_2()
        .child(div().min_w(ds(140.)).flex_1().flex_basis(px(0.)).overflow_hidden().child(name))
        .child(div().w(ds(104.)).flex_shrink_0().overflow_hidden().child(syntax))
        .child(div().w(ds(132.)).flex_shrink_0().child(kind))
        .child({
            // `minmax(180px, 1.5fr)`.
            let mut cell = div().min_w(ds(180.)).flex_basis(px(0.)).child(value);
            cell.style().flex_grow = Some(1.5);
            cell
        })
}

impl Render for ParameterDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let mono = cx.theme().mono_font_family.clone();
        let this = cx.entity().downgrade();
        let call = |action: fn(&mut ParameterDialog, &mut Window, &mut Context<ParameterDialog>)| {
            let this = this.clone();
            move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                let _ = this.update(cx, |dialog, cx| action(dialog, window, cx));
            }
        };

        let header = div().px_4().child(
            h_flex()
                .debug_selector(|| "sql-parameters-title".into())
                .gap_2()
                .text_size(ds(16.))
                .line_height(ds(16.))
                .font_weight(FontWeight::MEDIUM)
                .child(svg().path(IconName::Braces.path()).size(ds(20.)).text_color(theme.primary))
                .child(t(cx, "sqlParameters.title")),
        );

        let actions = h_flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .text_size(ds(14.))
                    .line_height(ds(20.))
                    .text_color(theme.muted_foreground)
                    .child(t(cx, "sqlParameters.description")),
            )
            .child(
                footer_button(
                    "sql-parameters-clear-values",
                    t(cx, "sqlParameters.clearValues"),
                    false,
                    None,
                    &theme,
                    call(ParameterDialog::clear_values),
                )
                .h(ds(28.)),
            )
            .child(
                footer_button(
                    "sql-parameters-use-raw-all",
                    t(cx, "sqlParameters.useRawForAll"),
                    false,
                    None,
                    &theme,
                    call(ParameterDialog::use_raw_for_all),
                )
                .h(ds(28.))
                .ml_auto(),
            );

        let head = columns(
            t(cx, "sqlParameters.name"),
            t(cx, "sqlParameters.syntax"),
            t(cx, "sqlParameters.type"),
            t(cx, "sqlParameters.value"),
        )
        .px_3()
        .py_2()
        .border_b_1()
        .border_color(theme.border)
        .bg(theme.muted)
        .text_size(ds(12.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme.muted_foreground);

        let mut rows = v_flex().w_full();
        let count = self.fields.len();
        for (index, field) in self.fields.iter().enumerate() {
            let Some(parameter) = self.model.request.parameters.iter().find(|p| p.key == field.key).cloned() else {
                continue;
            };
            let value = self.model.value(&field.key).cloned().unwrap_or_else(ParamValue::empty);
            let key = field.key.clone();
            let kind_label = t(cx, &format!("sqlParameters.kind.{}", value.kind.as_str()));
            let toggle = this.clone();
            let toggle_key = key.clone();
            let trigger = h_flex()
                .id(("sql-parameter-kind", index))
                .debug_selector(move || format!("sql-parameter-kind-{index}"))
                .h(ds(32.))
                .w_full()
                .px_2()
                .items_center()
                .justify_between()
                .rounded(theme.radius_md)
                .border_1()
                .border_color(theme.input)
                .bg(theme.background)
                .text_size(ds(12.))
                .cursor_pointer()
                .child(div().child(kind_label))
                .child(svg().path(IconName::ChevronDown.path()).size(ds(16.)).text_color(theme.muted_foreground))
                .on_click(move |_, _, cx| {
                    let _ = toggle.update(cx, |dialog, cx| {
                        dialog.kind_open = if dialog.kind_open.as_deref() == Some(toggle_key.as_str()) {
                            None
                        } else {
                            Some(toggle_key.clone())
                        };
                        cx.notify();
                    });
                });
            let kind_list = (self.kind_open.as_deref() == Some(key.as_str())).then(|| {
                let mut list = v_flex()
                    .id(("sql-parameter-kind-list", index))
                    .occlude()
                    .absolute()
                    .top(ds(36.))
                    .left(px(0.))
                    .w(ds(132.))
                    .p(ds(4.))
                    .rounded(theme.radius_md)
                    .border_1()
                    .border_color(with_opacity(theme.foreground, 0.1))
                    .bg(theme.popover)
                    .text_color(theme.popover_foreground)
                    .shadow_md();
                for kind in ParamKind::ALL {
                    let pick = this.clone();
                    let pick_key = key.clone();
                    list = list.child(
                        h_flex()
                            .id(kind.as_str())
                            .debug_selector(move || format!("sql-parameter-kind-{index}-{}", kind.as_str()))
                            .px_2()
                            .py(ds(6.))
                            .rounded(ds(6.))
                            .text_size(ds(12.))
                            .cursor_pointer()
                            .hover(move |style| style.bg(theme.accent).text_color(theme.accent_foreground))
                            .when(value.kind == kind, |row| row.bg(theme.accent))
                            .child(t(cx, &format!("sqlParameters.kind.{}", kind.as_str())))
                            .on_click(move |_, window, cx| {
                                let _ = pick.update(cx, |dialog, cx| dialog.set_kind(&pick_key, kind, window, cx));
                            }),
                    );
                }
                deferred(list).with_priority(1)
            });

            let history = if self.model.active_history == key { self.model.filtered_history(&key) } else { Vec::new() };
            let history_list = (!history.is_empty()).then(|| {
                let mut list = v_flex()
                    .id(("sql-parameter-history", index))
                    .debug_selector(move || format!("sql-parameter-history-{index}"))
                    .occlude()
                    .absolute()
                    .top(ds(36.))
                    .left(px(0.))
                    .w_full()
                    .max_h(ds(160.))
                    .overflow_y_scroll()
                    .p(ds(4.))
                    .rounded(theme.radius_md)
                    .border_1()
                    .border_color(with_opacity(theme.foreground, 0.1))
                    .bg(theme.popover)
                    .text_color(theme.popover_foreground)
                    .shadow_md();
                for (row, entry) in history.into_iter().enumerate() {
                    let pick = this.clone();
                    let pick_key = key.clone();
                    let kind = t(cx, &format!("sqlParameters.kind.{}", entry.kind.as_str()));
                    let text = entry.value.clone();
                    list = list.child(
                        h_flex()
                            .id(("entry", row))
                            .debug_selector(move || format!("sql-parameter-history-{index}-{row}"))
                            .w_full()
                            .min_w_0()
                            .justify_between()
                            .gap_2()
                            .px_2()
                            .py_1()
                            .rounded(ds(4.))
                            .text_size(ds(12.))
                            .cursor_pointer()
                            .hover(move |style| style.bg(theme.accent).text_color(theme.accent_foreground))
                            .child(div().min_w_0().flex_1().truncate().font_family(mono.clone()).child(text))
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_size(ds(10.))
                                    .text_color(theme.muted_foreground)
                                    .child(kind.to_uppercase()),
                            )
                            // `@mousedown.prevent`: picking keeps the input focused.
                            .on_mouse_down(gpui_kit::MouseButton::Left, move |_, window, cx| {
                                cx.stop_propagation();
                                let entry = entry.clone();
                                let _ =
                                    pick.update(cx, |dialog, cx| dialog.select_history(&pick_key, entry, window, cx));
                            }),
                    );
                }
                deferred(list).with_priority(1)
            });

            let disabled = value.kind == ParamKind::Null;
            let input = Input::new(&field.input).disabled(disabled).font_family(mono.clone()).text_size(ds(12.));
            let row = columns(
                div().truncate().font_family(mono.clone()).text_size(ds(12.)).child(parameter.name.clone()),
                div()
                    .truncate()
                    .font_family(mono.clone())
                    .text_size(ds(11.))
                    .text_color(theme.muted_foreground)
                    .child(DialogModel::syntax_label(&parameter)),
                div().relative().child(trigger).children(kind_list),
                div()
                    .relative()
                    .min_w_0()
                    .debug_selector(move || format!("sql-parameter-value-{index}"))
                    .child(Styled::h(input, ds(32.)))
                    .children(history_list),
            )
            .px_3()
            .py_2()
            .text_size(ds(14.))
            .when(index + 1 < count, |row| row.border_b_1().border_color(theme.border));
            rows = rows.child(row);
        }

        let table = div()
            .id("sql-parameters-table")
            .relative()
            .max_h(ds(302.))
            .overflow_y_scroll()
            .rounded(theme.radius_md)
            .border_1()
            .border_color(theme.border)
            .bg(theme.background)
            .child(v_flex().min_w(ds(680.)).child(head).child(rows));

        let resolved = self.model.resolved_sql();
        let runs = self.preview_runs(&resolved, theme.dark, cx);
        let preview = v_flex()
            .gap_2()
            .child(
                div()
                    .text_size(ds(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.muted_foreground)
                    .child(t(cx, "sqlParameters.preview")),
            )
            .child(
                div()
                    .id("sql-parameters-preview")
                    .debug_selector(|| "sql-parameters-preview".into())
                    .max_h(ds(192.))
                    .min_w_0()
                    .overflow_scroll()
                    .rounded(theme.radius_md)
                    .bg(theme.muted)
                    .px_3()
                    .py_3()
                    .font_family(mono.clone())
                    .text_size(ds(12.))
                    .line_height(ds(16.))
                    .whitespace_nowrap()
                    .child(StyledText::new(resolved).with_highlights(runs)),
            );

        let body = v_flex()
            .id("sql-parameters-body")
            .px_4()
            .gap_4()
            .max_h(gpui_kit::relative(1.))
            .overflow_y_scroll()
            .child(actions)
            .child(table)
            .child(preview);

        let ignore = call(ParameterDialog::ignore);
        let cancel = call(ParameterDialog::cancel);
        let execute = call(ParameterDialog::execute);
        let copy_this = this.clone();
        let escape = this.clone();
        let _ = window;
        v_flex()
            .id("sql-parameters-dialog")
            .debug_selector(|| "sql-parameters-dialog".into())
            .track_focus(&self.focus)
            .relative()
            .w_full()
            .pt_4()
            .gap_4()
            .text_size(ds(14.))
            .text_color(theme.foreground)
            .on_key_down(move |event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    let _ = escape.update(cx, |dialog, cx| dialog.cancel(window, cx));
                    cx.stop_propagation();
                }
            })
            .child(header)
            .child(body)
            .child(
                footer(&theme)
                    .child(footer_button(
                        "sql-parameters-ignore",
                        t(cx, "sqlParameters.ignore"),
                        false,
                        None,
                        &theme,
                        ignore,
                    ))
                    .child(footer_button(
                        "sql-parameters-cancel",
                        t(cx, "dangerDialog.cancel"),
                        false,
                        None,
                        &theme,
                        cancel,
                    ))
                    .child(footer_button(
                        "sql-parameters-copy",
                        t(cx, "grid.copy"),
                        false,
                        Some(IconName::Copy),
                        &theme,
                        move |_, _, cx| {
                            let _ = copy_this.update(cx, |dialog, cx| dialog.copy(cx));
                        },
                    ))
                    .child(footer_button(
                        "sql-parameters-execute",
                        t(cx, "sqlParameters.execute"),
                        true,
                        None,
                        &theme,
                        execute,
                    )),
            )
    }
}

// ---------------------------------------------------------------------------------------------
// Queueing
// ---------------------------------------------------------------------------------------------

type DialogSlot = Rc<RefCell<Option<WeakEntity<ParameterDialog>>>>;

struct QueuedParameters {
    request: ParameterRequest,
    events: mpsc::UnboundedSender<ParameterDialogEvent>,
    slot: DialogSlot,
}

impl PendingPrompt for QueuedParameters {
    fn is_abandoned(&self) -> bool {
        self.events.is_closed()
    }

    fn open(self: Box<Self>, window: &mut Window, cx: &mut App) -> Option<ActiveModal> {
        let QueuedParameters { request, events, slot } = *self;
        let answers = events.clone();
        let dialog = cx.new(|cx| {
            let mut dialog = ParameterDialog::new(request, window, cx);
            dialog.answers = Some(answers);
            dialog
        });
        if !overlay::show_prompt(dialog.clone().into(), ds(PARAMETER_DIALOG_WIDTH), window, cx) {
            return None;
        }
        // Focus the first value input (Vue's dialog focuses its first focusable control).
        let first = dialog.read(cx).fields.first().map(|field| field.input.clone());
        match first {
            Some(input) => input.update(cx, |input, cx| input.focus(window, cx)),
            None => {
                let focus = dialog.read(cx).focus.clone();
                focus.focus(window, cx);
            }
        }
        *slot.borrow_mut() = Some(dialog.downgrade());
        let id = dialog.entity_id();
        cx.observe_release(&dialog, move |_, cx| cx.defer(move |cx| modal_queue::finished(id, cx))).detach();
        Some(ActiveModal { view: dialog.downgrade().into(), abandoned: Box::new(move |_| events.is_closed()) })
    }
}

/// Shows the dialog (behind any prompt already open) and waits for its answer: the SQL to run, or
/// `None` when it was cancelled or could not be shown (fail closed: nothing runs).
pub async fn ask_parameters(request: ParameterRequest, cx: &mut AsyncApp) -> Option<String> {
    let (events, mut receiver) = mpsc::unbounded();
    let slot: DialogSlot = Rc::new(RefCell::new(None));
    cx.update(|cx| modal_queue::enqueue(Box::new(QueuedParameters { request, events, slot: slot.clone() }), cx));
    match receiver.next().await {
        Some(ParameterDialogEvent::Execute(sql)) => Some(sql),
        _ => None,
    }
}

/// The dialog on screen (tests and the query surface's tests drive it).
#[cfg(test)]
pub(crate) fn active_dialog(cx: &App) -> Option<Entity<ParameterDialog>> {
    modal_queue::active_view::<ParameterDialog>(cx)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn connection(fields: serde_json::Value) -> ConnectionConfig {
        let mut base = serde_json::json!({
            "id": "c", "name": "c", "host": "", "port": 0, "username": "", "password": "",
        });
        if let (Some(base), Some(extra)) = (base.as_object_mut(), fields.as_object()) {
            for (key, value) in extra {
                base.insert(key.clone(), value.clone());
            }
        }
        serde_json::from_value(base).expect("connection")
    }

    fn defaults() -> SubstitutionSettings {
        SubstitutionSettings { enabled: true, overrides: Map::new() }
    }

    fn plain(sql: &str) -> ExecutionInput<'_> {
        ExecutionInput { resolved: sql, declaration_sql: None, selection_offset: None }
    }

    #[test]
    fn named_parameter_opens_the_dialog() {
        let pg = connection(serde_json::json!({ "db_type": "postgres" }));
        let prepared = prepare_execution(plain("SELECT * FROM t WHERE id = :id"), Some(&pg), &defaults());
        let dialog = prepared.dialog.expect("dialog");
        assert_eq!(dialog.parameters.len(), 1);
        assert_eq!(dialog.database_type.as_deref(), Some("postgres"));
    }

    #[test]
    fn substitution_off_skips_everything() {
        let pg = connection(serde_json::json!({ "db_type": "postgres" }));
        let settings = SubstitutionSettings { enabled: false, overrides: Map::new() };
        let prepared = prepare_execution(plain("@set a = 1;\nSELECT :id, @a"), Some(&pg), &settings);
        assert_eq!(prepared.sql, "@set a = 1;\nSELECT :id, @a");
        assert!(prepared.dialog.is_none());
    }

    #[test]
    fn redis_never_opens_the_dialog() {
        let redis = connection(serde_json::json!({ "db_type": "redis" }));
        assert!(prepare_execution(plain("GET :key"), Some(&redis), &defaults()).dialog.is_none());
    }

    #[test]
    fn dialog_model_follows_vue() {
        let request = ParameterRequest {
            sql: "SELECT :a".into(),
            parameters: extract_parameters("SELECT :a", None, None),
            database_type: None,
            db: None,
            enabled: None,
            source_offset: None,
        };
        let mut model = DialogModel::open(request, |_| vec![ParamValue::new(ParamKind::Raw, "NOW()")]);
        assert_eq!(model.resolved_sql(), "SELECT NOW()");
        model.update_kind("a", ParamKind::Null);
        assert_eq!(model.value("a"), Some(&ParamValue::new(ParamKind::Null, "NULL")));
        model.update_kind("a", ParamKind::String);
        assert_eq!(model.value("a"), Some(&ParamValue::new(ParamKind::String, "")));
        model.update_value("a", "NOW()");
        assert_eq!(model.value("a").map(|v| v.kind), Some(ParamKind::Raw), "a history value adopts its kind");
        let sql = model.execute(|values| vec![(values[0].0.clone(), vec![values[0].1.clone()])]);
        assert_eq!(sql, "SELECT NOW()");
    }
}
