//! The production database picker of the Advanced tab's PROD block: the "Select Databases" button
//! (`ConnectionDialog.vue:8643-8653`), its summary (`productionDatabaseSummary`, CD:3304-3309) and the
//! dialog (CD:9208-9274, state CD:328-333, logic CD:4753-4845).
//!
//! The button opens the dialog at once in its loading state and loads the names of a draft
//! connection (connect, list, disconnect; Redis and MongoDB list their own databases). A failure
//! shows the error text with a Retry button; a selection is never empty (`productionDatabaseCanSave`).
//! Save turns protection on, makes it database-scoped (`is_production = false`) and stores the
//! selection as `production_databases`, matched case-insensitively to the loaded names. Nacos
//! namespaces (`usesNacosProductionNamespaces`) are not offered in Lite.

use crate::workspace::metrics::ds;
use dbx_core::models::connection::ConnectionConfig;
use dbx_core::schema as core;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::v_flex;
use gpui_kit::{
    div, prelude::*, AnyElement, App, ClickEvent, Context, Entity, EventEmitter, FocusHandle, IntoElement, Render,
    SharedString, Subscription, Window,
};

use super::dialog::ConnectionDialog;
use super::footer::{mongodb_auth_failure_hint, on_runtime};
use super::modal_queue::{button, footer, ButtonKind};
use super::overlay;
use super::visible_databases::{
    counts_row, dialog_frame, dialog_header, link_button, list_frame, list_message, loading_state, name_row,
    search_box, search_icon, warning, with_draft_connection,
};
use super::widgets::{button_frame, icon, ButtonVariant};
use crate::icons::IconName;
use crate::services::Services;
use crate::theme::DbxTheme;

/// `DialogContent class="sm:max-w-[460px]"` (CD:9209).
pub const DIALOG_WIDTH: f32 = 460.;

// ------------------------------------------------------------------------------ rules

/// `normalizeProductionDatabaseSelection` (CD:4753-4770): each selected name that matches a loaded one
/// case-insensitively becomes the loaded spelling, once, in selection order.
pub fn normalize_selection(selected: &[String], names: &[String]) -> Vec<String> {
    let mut chosen: Vec<String> = Vec::new();
    for name in selected {
        let lower = name.to_lowercase();
        // `new Map(names.map(...))`: a later name of the same spelling replaces an earlier one.
        if let Some(canonical) = names.iter().rev().find(|candidate| candidate.to_lowercase() == lower) {
            if !chosen.contains(canonical) {
                chosen.push(canonical.clone());
            }
        }
    }
    chosen
}

/// `initialProductionDatabaseSelection` (CD:4772-4776): the configured databases as far as they exist,
/// and every name when nothing is configured (a new safeguard starts broad).
pub fn initial_selection(names: &[String], configured: &[String]) -> Vec<String> {
    if configured.is_empty() {
        names.to_vec()
    } else {
        normalize_selection(configured, names)
    }
}

/// `productionDatabaseSummary`: the text beside the picker's label. `total` is the number of names
/// loaded for the target (0 before any load).
pub fn summary_args(selected: usize, total: usize) -> SummaryKind {
    if selected == 0 {
        SummaryKind::None
    } else if total == 0 {
        SummaryKind::Configured { count: selected }
    } else {
        SummaryKind::Selected { selected, total }
    }
}

/// Which `production.*` text the summary is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SummaryKind {
    /// `production.noDatabasesSelected`.
    None,
    /// `production.databasesConfiguredCount`.
    Configured { count: usize },
    /// `production.databasesSelectedCount`.
    Selected { selected: usize, total: usize },
}

/// `loadProductionDatabaseNames` (CD:4778-4789) over an open connection.
pub async fn list_production_names(services: &Services, config: &ConnectionConfig) -> Result<Vec<String>, String> {
    let state = &services.state;
    let id = &config.id;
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

// ------------------------------------------------------------------------------ the model

/// The dialog's state and computeds.
#[derive(Clone, Default)]
pub struct ProductionModel {
    /// `productionDatabaseNames`.
    pub names: Vec<String>,
    /// `productionDatabaseSelection`, in selection order.
    pub selected: Vec<String>,
    /// `productionDatabaseSearchText`.
    pub search: String,
    /// `isLoadingProductionDatabases`.
    pub loading: bool,
    /// `productionDatabaseError`.
    pub error: String,
    /// `form.production_databases` when the dialog opened.
    pub configured: Vec<String>,
}

impl ProductionModel {
    pub fn new(configured: Vec<String>) -> ProductionModel {
        ProductionModel { loading: true, configured, ..Default::default() }
    }

    /// `filteredProductionDatabaseNames`.
    pub fn filtered(&self) -> Vec<String> {
        let query = crate::connections::js::trim(&self.search).to_lowercase();
        if query.is_empty() {
            return self.names.clone();
        }
        self.names.iter().filter(|name| name.to_lowercase().contains(&query)).cloned().collect()
    }

    /// `productionDatabaseCanSave`.
    pub fn can_save(&self) -> bool {
        !self.names.is_empty() && !self.selected.is_empty()
    }

    pub fn is_selected(&self, name: &str) -> bool {
        self.selected.iter().any(|selected| selected == name)
    }

    /// `toggleProductionDatabase`.
    pub fn toggle(&mut self, name: &str) {
        match self.selected.iter().position(|selected| selected == name) {
            Some(at) => {
                self.selected.remove(at);
            }
            None => self.selected.push(name.to_string()),
        }
    }

    /// `selectAllProductionDatabases`.
    pub fn select_all(&mut self) {
        self.selected = self.names.clone();
    }

    /// `clearProductionDatabaseSelection`.
    pub fn clear(&mut self) {
        self.selected.clear();
    }

    /// The start of `reloadProductionDatabases`.
    pub fn begin_load(&mut self) {
        self.loading = true;
        self.error.clear();
        self.search.clear();
    }

    /// The end of `reloadProductionDatabases`: the names and the initial selection, or the error with
    /// everything emptied.
    pub fn finish_load(&mut self, result: Result<Vec<String>, String>) {
        self.loading = false;
        match result {
            Ok(names) => {
                self.selected = initial_selection(&names, &self.configured);
                self.names = names;
                self.error.clear();
            }
            Err(message) => {
                self.names.clear();
                self.selected.clear();
                self.error = message;
            }
        }
    }
}

// ------------------------------------------------------------------------------ the dialog

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProductionDatabasesEvent {
    /// Save (the dialog closed): the selection, still to normalize against the names.
    Save {
        selected: Vec<String>,
    },
    Cancel,
    /// `reloadProductionDatabases` (the Retry button): the host loads again.
    Retry,
}

pub struct ProductionDatabasesDialog {
    model: ProductionModel,
    connection_name: String,
    search: Entity<InputState>,
    done: bool,
    focus: FocusHandle,
    _subscription: Subscription,
}

impl EventEmitter<ProductionDatabasesEvent> for ProductionDatabasesDialog {}

impl ProductionDatabasesDialog {
    pub fn new(model: ProductionModel, connection_name: String, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let placeholder = crate::i18n::t(cx, "production.databaseSearchPlaceholder");
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let subscription = cx.subscribe(&search, |this, input, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.model.search = input.read(cx).value().to_string();
                cx.notify();
            }
        });
        ProductionDatabasesDialog {
            model,
            connection_name,
            search,
            done: false,
            focus: cx.focus_handle(),
            _subscription: subscription,
        }
    }

    pub fn model(&self) -> &ProductionModel {
        &self.model
    }

    pub fn focus_handle(&self) -> &FocusHandle {
        &self.focus
    }

    pub fn search_input(&self) -> &Entity<InputState> {
        &self.search
    }

    /// Shows the dialog in the prompt layer. False when a prompt is already shown.
    pub fn open(dialog: &Entity<Self>, window: &mut Window, cx: &mut App) -> bool {
        let focus = dialog.read(cx).focus.clone();
        if !overlay::show_prompt(dialog.clone().into(), ds(DIALOG_WIDTH), window, cx) {
            return false;
        }
        focus.focus(window, cx);
        true
    }

    /// The load started (or restarted): the spinner, the search cleared.
    pub fn begin_load(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.model.begin_load();
        self.search.update(cx, |input, cx| input.set_value("", window, cx));
        cx.notify();
    }

    pub fn finish_load(&mut self, result: Result<Vec<String>, String>, cx: &mut Context<Self>) {
        self.model.finish_load(result);
        cx.notify();
    }

    fn finish(&mut self, event: ProductionDatabasesEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.done {
            return;
        }
        self.done = true;
        overlay::close_prompt(cx.entity_id(), window, cx);
        cx.emit(event);
    }

    pub fn cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.finish(ProductionDatabasesEvent::Cancel, window, cx);
    }

    /// `saveProductionDatabaseSelection`: nothing happens while it cannot save.
    pub fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.model.loading || !self.model.error.is_empty() || !self.model.can_save() {
            return;
        }
        let selected = self.model.selected.clone();
        self.finish(ProductionDatabasesEvent::Save { selected }, window, cx);
    }

    pub fn retry(&mut self, cx: &mut Context<Self>) {
        if !self.model.loading {
            cx.emit(ProductionDatabasesEvent::Retry);
        }
    }
}

impl Render for ProductionDatabasesDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let model = &self.model;
        let loading = model.loading;
        let busy = loading || !model.error.is_empty();
        let this = cx.entity().downgrade();

        let title = crate::i18n::t(cx, "production.databasePickerTitle");
        let description = crate::i18n::t_args(
            cx,
            "production.databasePickerDescription",
            &[("connection", self.connection_name.as_str())],
        );
        let search = search_box("production-databases-search", search_icon(&theme), &self.search, busy, &theme);
        let count = div().debug_selector(|| "production-databases-count".into()).child(crate::i18n::t_args(
            cx,
            "production.databasesSelectedCount",
            &[("selected", &model.selected.len().to_string()), ("total", &model.names.len().to_string())],
        ));
        let act = |f: fn(&mut ProductionModel)| {
            let this = this.clone();
            move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                let _ = this.update(cx, |dialog, cx| {
                    f(&mut dialog.model);
                    cx.notify();
                });
            }
        };
        let links = vec![
            link_button(
                "production-databases-select-all",
                crate::i18n::t(cx, "visibleDatabases.selectAll"),
                busy,
                &theme,
                act(ProductionModel::select_all),
            ),
            link_button(
                "production-databases-clear",
                crate::i18n::t(cx, "visibleDatabases.clear"),
                busy,
                &theme,
                act(ProductionModel::clear),
            ),
        ];
        let required = (!loading && model.error.is_empty() && !model.can_save()).then(|| {
            warning(
                "production-databases-selection-required",
                crate::i18n::t(cx, "production.databaseSelectionRequired"),
                &theme,
            )
        });

        let list = if loading {
            list_frame("production-databases-list", &theme).child(loading_state(
                "production-databases-loading",
                crate::i18n::t(cx, "common.loading"),
                &theme,
            ))
        } else if !model.error.is_empty() {
            let retry = this.clone();
            let retry_button = button_frame("production-databases-retry", ButtonVariant::Outline, false, &theme)
                .h(ds(28.))
                .px(ds(10.))
                .gap(ds(4.))
                .text_size(ds(12.8))
                .line_height(ds(16.))
                .child(icon(IconName::RefreshCw, 14., theme.foreground).mr(ds(6.)))
                .child(crate::i18n::t(cx, "production.retry"))
                .on_click(move |_, _, cx| {
                    let _ = retry.update(cx, |dialog, cx| dialog.retry(cx));
                });
            list_frame("production-databases-list", &theme).child(
                v_flex()
                    .debug_selector(|| "production-databases-error".into())
                    .size_full()
                    .items_start()
                    .justify_center()
                    .gap_3()
                    .p_3()
                    .text_size(ds(14.))
                    .line_height(ds(20.))
                    .text_color(theme.destructive)
                    .child(crate::i18n::t_args(
                        cx,
                        "production.databaseLoadFailed",
                        &[("message", model.error.as_str())],
                    ))
                    .child(retry_button),
            )
        } else {
            let names = model.filtered();
            if names.is_empty() {
                let text: SharedString = if model.names.is_empty() {
                    crate::i18n::t(cx, "production.noDatabasesAvailable")
                } else {
                    crate::i18n::t(cx, "grid.noSearchResults")
                };
                list_frame("production-databases-list", &theme).child(list_message(
                    "production-databases-none",
                    text,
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
                        name_row(
                            "production-database-row",
                            ix,
                            name,
                            model.is_selected(name),
                            &theme,
                            move |_, _, cx| {
                                let _ = toggle.update(cx, |dialog, cx| {
                                    dialog.model.toggle(&target);
                                    cx.notify();
                                });
                            },
                        )
                        .into_any_element()
                    })
                    .collect();
                list_frame("production-databases-list", &theme).children(rows)
            }
        };

        let save_disabled = busy || !model.can_save();
        let cancel = this.clone();
        let save = this.clone();
        let body = v_flex()
            .px_4()
            .gap_4()
            .child(search)
            .child(counts_row(count, links, &theme))
            .children(required)
            .child(list);
        dialog_frame("production-databases-dialog", &self.focus, &theme, cx, |this: &mut Self, window, cx| {
            this.cancel(window, cx)
        })
        .child(dialog_header(title, description, &theme))
        .child(body)
        .child(
            footer(&theme)
                .child(button(
                    "production-databases-cancel",
                    crate::i18n::t(cx, "dangerDialog.cancel"),
                    ButtonKind::Outline,
                    false,
                    &theme,
                    move |_, window, cx| {
                        let _ = cancel.update(cx, |dialog, cx| dialog.cancel(window, cx));
                    },
                ))
                .child(button(
                    "production-databases-save",
                    crate::i18n::t(cx, "visibleDatabases.save"),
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

// ------------------------------------------------------------------------------ the Advanced tab

/// The connection dialog's picker state (`productionDatabaseNames`, `isLoadingProductionDatabases`, the
/// open dialog).
#[derive(Default)]
pub struct ProductionPickerState {
    names: Vec<String>,
    /// `isLoadingProductionDatabases`.
    pub(crate) loading: bool,
    /// Bumped by every load: an older one is dropped.
    run: u64,
    dialog: Option<(Entity<ProductionDatabasesDialog>, Subscription)>,
}

impl ProductionPickerState {
    pub fn dialog(&self) -> Option<&Entity<ProductionDatabasesDialog>> {
        self.dialog.as_ref().map(|(dialog, _)| dialog)
    }

    pub fn names(&self) -> &[String] {
        &self.names
    }
}

/// The form write of Save (CD:4838-4845): a database selection is always narrower than a
/// connection-wide marker.
pub fn apply_selection(config: &mut ConnectionConfig, names: &[String], selected: &[String]) {
    config.is_production = false;
    config.production_databases = normalize_selection(selected, names);
}

impl ConnectionDialog {
    /// `isLoadingProductionDatabases`.
    pub fn is_loading_production_databases(&self) -> bool {
        self.production.loading
    }

    /// The `:disabled` of the picker button (CD:8648).
    pub fn production_picker_enabled(&self) -> bool {
        !(self.is_testing() || self.saving || self.production.loading || !self.form.has_required_connection_target())
    }

    /// `productionDatabaseSummary`, as text (CD:3304-3309).
    pub fn production_summary(&self, cx: &App) -> SharedString {
        let selected = self.form.config.production_databases.len();
        match summary_args(selected, self.production.names.len()) {
            SummaryKind::None => crate::i18n::t(cx, "production.noDatabasesSelected"),
            SummaryKind::Configured { count } => {
                crate::i18n::t_args(cx, "production.databasesConfiguredCount", &[("count", &count.to_string())])
            }
            SummaryKind::Selected { selected, total } => crate::i18n::t_args(
                cx,
                "production.databasesSelectedCount",
                &[("selected", &selected.to_string()), ("total", &total.to_string())],
            ),
        }
    }

    /// The picker button (CD:8648-8652): `ListFilter`, or a spinner while loading.
    pub(crate) fn render_production_picker_button(&self, theme: &DbxTheme, cx: &mut Context<Self>) -> AnyElement {
        let loading = self.production.loading;
        let disabled = !self.production_picker_enabled();
        super::widgets::small_button(
            "connection-production-databases-picker",
            Some(if loading { IconName::LoaderCircle } else { IconName::ListFilter }),
            crate::i18n::t(cx, "production.selectDatabases"),
            disabled,
            theme,
        )
        .justify_start()
        .when(!disabled, |button| {
            button.on_click(cx.listener(|this, _, window, cx| this.open_production_databases_picker(window, cx)))
        })
        .into_any_element()
    }

    /// `openProductionDatabasesPicker` (CD:4791-4795): the dialog opens at once and loads.
    pub fn open_production_databases_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.ensure_connection_host_resolved(window, cx)
            || !self.form.production_protection_enabled
            || self.form.config.is_production
            || self.production.loading
        {
            return;
        }
        let model = ProductionModel::new(self.form.config.production_databases.clone());
        let name = self.visible_dialog_name();
        let dialog = cx.new(|cx| ProductionDatabasesDialog::new(model, name, window, cx));
        if !ProductionDatabasesDialog::open(&dialog, window, cx) {
            return;
        }
        let subscription = cx.subscribe_in(&dialog, window, |this, _, event: &ProductionDatabasesEvent, window, cx| {
            this.on_production_dialog_event(event, window, cx);
        });
        self.production.dialog = Some((dialog, subscription));
        self.reload_production_databases(window, cx);
    }

    /// `reloadProductionDatabases` (CD:4797-4821): connect a draft, list, disconnect.
    fn reload_production_databases(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.production.loading {
            return;
        }
        let Some(dialog) = self.production.dialog().cloned() else { return };
        self.production.loading = true;
        self.production.run += 1;
        let run = self.production.run;
        dialog.update(cx, |dialog, cx| dialog.begin_load(window, cx));
        let draft_id = format!("__production_database_draft_{}", uuid::Uuid::new_v4());
        let config = match self.draft_visible_config(&draft_id) {
            Ok(config) => config,
            Err(error) => {
                let translate = |key: &str, args: &[(&str, &str)]| crate::i18n::t_args(cx, key, args).to_string();
                let message = error.render(&translate);
                return self.finish_production_load(run, Err(message), cx);
            }
        };
        let Some(services) = cx.try_global::<Services>().cloned() else {
            return self.finish_production_load(run, Err("Services are not available".into()), cx);
        };
        let task = on_runtime(async move { with_draft_connection(&services, config, true).await });
        cx.spawn(async move |this, cx| {
            let result = task.await.and_then(|names| names);
            let _ = this.update(cx, |this, cx| this.finish_production_load(run, result, cx));
        })
        .detach();
        cx.notify();
    }

    fn finish_production_load(&mut self, run: u64, result: Result<Vec<String>, String>, cx: &mut Context<Self>) {
        if self.production.run != run {
            return;
        }
        self.production.loading = false;
        let result = result.map_err(|error| mongodb_auth_failure_hint(&error));
        self.production.names = result.as_ref().map(Clone::clone).unwrap_or_default();
        if let Some(dialog) = self.production.dialog().cloned() {
            dialog.update(cx, |dialog, cx| dialog.finish_load(result, cx));
        }
        cx.notify();
    }

    fn on_production_dialog_event(
        &mut self,
        event: &ProductionDatabasesEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            ProductionDatabasesEvent::Retry => return self.reload_production_databases(window, cx),
            ProductionDatabasesEvent::Save { selected } => {
                // A database selection turns protection on and narrows it to those databases.
                self.form.production_protection_enabled = true;
                let names = self.production.names.clone();
                apply_selection(&mut self.form.config, &names, selected);
            }
            ProductionDatabasesEvent::Cancel => {}
        }
        // A load still running when the dialog closed is dropped.
        self.production.run += 1;
        self.production.loading = false;
        self.production.dialog = None;
        self.focus.focus(window, cx);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|name| name.to_string()).collect()
    }

    #[test]
    fn selection_matches_loaded_names_case_insensitively() {
        let loaded = names(&["Sales", "hr", "Ops"]);
        assert_eq!(normalize_selection(&names(&["sales", "HR", "gone", "SALES"]), &loaded), ["Sales", "hr"]);
    }

    #[test]
    fn a_new_safeguard_starts_with_every_name() {
        let loaded = names(&["a", "b"]);
        assert_eq!(initial_selection(&loaded, &[]), ["a", "b"]);
        assert_eq!(initial_selection(&loaded, &names(&["B", "zz"])), ["b"]);
    }

    #[test]
    fn summary_follows_the_three_cases() {
        assert_eq!(summary_args(0, 5), SummaryKind::None);
        assert_eq!(summary_args(2, 0), SummaryKind::Configured { count: 2 });
        assert_eq!(summary_args(2, 5), SummaryKind::Selected { selected: 2, total: 5 });
    }

    #[test]
    fn model_counts_and_cannot_save_empty() {
        let mut model = ProductionModel::new(Vec::new());
        assert!(model.loading);
        model.finish_load(Ok(names(&["a", "b", "c"])));
        assert_eq!(model.selected.len(), 3);
        model.search = "B".into();
        assert_eq!(model.filtered(), ["b"]);
        model.clear();
        assert!(!model.can_save());
        model.toggle("c");
        assert!(model.can_save() && model.is_selected("c"));
        model.finish_load(Err("denied".into()));
        assert!(model.names.is_empty() && !model.can_save() && model.error == "denied");
        model.begin_load();
        assert!(model.loading && model.error.is_empty());
    }

    #[test]
    fn save_narrows_to_the_databases() {
        let mut config: ConnectionConfig = serde_json::from_value(serde_json::json!({
            "id": "c", "name": "n", "db_type": "mysql", "host": "h", "port": 0, "username": "", "password": "",
            "is_production": true
        }))
        .unwrap();
        apply_selection(&mut config, &names(&["a", "b"]), &names(&["B"]));
        assert!(!config.is_production);
        assert_eq!(config.production_databases, ["b"]);
    }
}
