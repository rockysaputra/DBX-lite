//! The sidebar dialogs of P2.8 Task 10b:
//!
//! - [`VisibleSchemasDialog`] (`components/sidebar/VisibleSchemasDialog.vue`, 460 px): which
//!   schemas of a database the tree lists (`visible_schemas[database]`);
//! - [`TableNameFilterDialog`] (`ConnectionTree.vue:2759-2794`, 576 px): the include / exclude
//!   `LIKE` patterns of an object folder;
//! - [`SecretCopyConfirm`] (`SidebarTreeRuntimeHost.vue:4717-4727`): the confirm in front of
//!   "Copy Connection Info" formats that carry the stored password.
//!
//! Threading and secrets: schema lists load and saves run through the [`SidebarBackend`] (the
//! dbx-core runtime), the dialogs only draw and apply results. The copy confirm holds the
//! connection config (with its password) until it closes; nothing here logs or prints it.

use crate::workspace::metrics::{ds, ds_px};
use std::time::Duration;

use dbx_core::models::connection::ConnectionConfig;
use gpui_kit::component::dialog::DialogEntrance;
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::{h_flex, v_flex, WindowExt as _};
use gpui_kit::{
    div, prelude::*, svg, uniform_list, Context, Entity, FontWeight, IntoElement, Render, SharedString, Subscription,
    WeakEntity, Window,
};
use std::ops::Range;

use super::dialogs::frame;
use super::tree::SidebarTree;
use crate::connection_dialog::widgets::{
    button_frame, checkbox_label, dialog_close_slot, icon, icon_button, text_button, ButtonVariant,
};
use crate::i18n::{t, t_args};
use crate::icons::IconName;
use crate::sidebar::copy_connection_info::UrlCopyFormat;
use crate::sidebar::table_name_filter::{patterns_from_draft, TableNameFilter};
use crate::sidebar::visible::filter_schema_names_for_picker;
use crate::sidebar::visible_schemas::{
    add_schemas, initial_selection, normalize_selection, resolve_save_action, select_all, SaveAction,
};
use crate::theme::{with_opacity, DbxTheme};
use crate::workspace::title_bar::Toast;

/// `VisibleSchemasDialog.vue`: `sm:max-w-[460px]`.
pub const VISIBLE_SCHEMAS_DIALOG_WIDTH: f32 = 460.;
/// `ConnectionTree.vue:2760`: `max-w-xl`.
pub const TABLE_NAME_FILTER_DIALOG_WIDTH: f32 = 576.;
/// `SidebarDangerConfirmDialog`: the default dialog width.
pub const SECRET_COPY_DIALOG_WIDTH: f32 = 400.;
/// The list rows are `h-8`.
const SCHEMA_ROW_HEIGHT: f32 = 32.;
/// The list is `h-72`.
const SCHEMA_LIST_HEIGHT: f32 = 288.;
const COPIED_TOAST_MS: u64 = 2_000;
const FAILED_TOAST_MS: u64 = 5_000;

// ------------------------------------------------------------------------- visible schemas

/// `VisibleSchemasDialog.vue` (non-draft mode).
pub struct VisibleSchemasDialog {
    tree: WeakEntity<SidebarTree>,
    connection_id: String,
    connection_name: SharedString,
    database: String,
    /// The connection as the tree holds it: the schema picker rules read its type and user.
    config: Option<ConnectionConfig>,
    /// `schemaNames`.
    schema_names: Vec<String>,
    /// `selectedNames`, in selection order.
    selected: Vec<String>,
    search: Entity<InputState>,
    is_loading: bool,
    is_saving: bool,
    error: String,
    show_system: bool,
    /// Bumped by every load; a result of an older one is dropped.
    load_epoch: u64,
    _search_subscription: Subscription,
}

impl VisibleSchemasDialog {
    fn new(
        tree: WeakEntity<SidebarTree>,
        connection_id: String,
        connection_name: String,
        database: String,
        config: Option<ConnectionConfig>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let placeholder = t(cx, "visibleSchemas.searchPlaceholder");
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let subscription = cx.subscribe_in(&search, window, |_, _, event: &InputEvent, _, cx| {
            if let InputEvent::Change = event {
                cx.notify();
            }
        });
        let mut dialog = VisibleSchemasDialog {
            tree,
            connection_id,
            connection_name: connection_name.into(),
            database,
            config,
            schema_names: Vec::new(),
            selected: Vec::new(),
            search,
            is_loading: false,
            is_saving: false,
            error: String::new(),
            show_system: false,
            load_epoch: 0,
            _search_subscription: subscription,
        };
        dialog.load(window, cx);
        dialog
    }

    // ------------------------------------------------------------------ state (Vue computeds)

    /// `listedSchemaNames`: every schema, or those the picker shows without "show system".
    pub fn listed(&self) -> Vec<String> {
        match (&self.config, self.show_system) {
            (_, true) | (None, _) => self.schema_names.clone(),
            (Some(config), false) => filter_schema_names_for_picker(self.schema_names.clone(), config, false),
        }
    }

    /// `hasSystemSchemas`.
    pub fn has_system_schemas(&self) -> bool {
        self.config.as_ref().is_some_and(|config| {
            filter_schema_names_for_picker(self.schema_names.clone(), config, false).len() < self.schema_names.len()
        })
    }

    fn query(&self, cx: &gpui_kit::App) -> String {
        crate::connections::js::trim(self.search.read(cx).value().as_ref()).to_lowercase()
    }

    /// `filteredSchemaNames`.
    pub fn filtered(&self, cx: &gpui_kit::App) -> Vec<String> {
        let query = self.query(cx);
        let names = self.listed();
        if query.is_empty() {
            return names;
        }
        names.into_iter().filter(|name| name.to_lowercase().contains(&query)).collect()
    }

    pub fn selected(&self) -> &[String] {
        &self.selected
    }

    pub fn is_loading(&self) -> bool {
        self.is_loading
    }

    pub fn error(&self) -> &str {
        &self.error
    }

    pub fn show_system(&self) -> bool {
        self.show_system
    }

    /// `canSaveSelection`.
    pub fn can_save(&self) -> bool {
        !self.selected.is_empty()
    }

    /// The configured `visible_schemas[database]` of the connection.
    fn configured(&self, cx: &gpui_kit::App) -> Option<Vec<String>> {
        let tree = self.tree.upgrade()?;
        let config = tree.read(cx).config_of(&self.connection_id)?;
        config.visible_schemas.as_ref().and_then(|map| map.get(&self.database).cloned())
    }

    // -------------------------------------------------------------------------- loading

    /// `loadSchemas`: connects, lists, and starts from the configured selection.
    fn load(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tree) = self.tree.upgrade() else { return };
        let Some(config) = tree.read(cx).config_of(&self.connection_id).cloned() else { return };
        self.is_loading = true;
        self.error.clear();
        self.load_epoch += 1;
        let epoch = self.load_epoch;
        let database =
            if self.database.is_empty() { config.database.clone().unwrap_or_default() } else { self.database.clone() };
        let task = tree.read(cx).backend_list_schemas(config, database);
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, _, cx| {
                if this.load_epoch != epoch {
                    return;
                }
                this.is_loading = false;
                match result {
                    Ok(names) => {
                        this.schema_names = names;
                        let configured = this.configured(cx);
                        this.initialize_selection(configured, false);
                    }
                    Err(message) => {
                        this.schema_names.clear();
                        this.selected.clear();
                        this.error = message;
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Test seam: the schemas arrive as if listed (no backend).
    pub fn set_schemas(&mut self, names: Vec<String>, cx: &mut Context<Self>) {
        self.is_loading = false;
        self.error.clear();
        self.schema_names = names;
        let configured = self.configured(cx);
        self.initialize_selection(configured, false);
        cx.notify();
    }

    /// `initializeSelection`.
    fn initialize_selection(&mut self, configured: Option<Vec<String>>, empty_means_all: bool) {
        self.show_system = false;
        let explicit = configured.as_ref().is_some_and(|list| !(empty_means_all && list.is_empty()));
        let picker_names = match &self.config {
            Some(config) => filter_schema_names_for_picker(self.schema_names.clone(), config, false),
            None => self.schema_names.clone(),
        };
        let initial = if explicit {
            initial_selection(&self.schema_names, configured.as_deref(), false)
        } else {
            select_all(&picker_names)
        };
        self.show_system = explicit && initial.iter().any(|name| !picker_names.contains(name));
        self.selected = initial;
    }

    // -------------------------------------------------------------------------- actions

    pub fn toggle(&mut self, name: &str, cx: &mut Context<Self>) {
        match self.selected.iter().position(|selected| selected == name) {
            Some(at) => {
                self.selected.remove(at);
            }
            None => self.selected.push(name.to_string()),
        }
        cx.notify();
    }

    pub fn select_all(&mut self, cx: &mut Context<Self>) {
        self.selected = select_all(&self.listed());
        cx.notify();
    }

    /// `selectFiltered`.
    pub fn select_filtered(&mut self, cx: &mut Context<Self>) {
        let filtered = self.filtered(cx);
        self.selected = add_schemas(&self.selected, &filtered);
        cx.notify();
    }

    pub fn clear_selection(&mut self, cx: &mut Context<Self>) {
        self.selected.clear();
        cx.notify();
    }

    /// The "Show system schemas" checkbox: hiding them drops the selected system names.
    pub fn set_show_system(&mut self, show: bool, cx: &mut Context<Self>) {
        self.show_system = show;
        if !show {
            let visible = self.listed();
            self.selected.retain(|name| visible.contains(name));
        }
        cx.notify();
    }

    /// `showAllSchemas`: selects everything, closes, and clears the filter when one is configured.
    pub fn show_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_saving {
            return;
        }
        self.selected = select_all(&self.schema_names);
        let configured = self.configured(cx);
        window.close_dialog(cx);
        if configured.is_some() {
            self.persist(None, cx);
        }
    }

    /// `saveSelection`: persists only a real change, then closes.
    pub fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_save() || self.is_saving {
            return;
        }
        let names = self.listed();
        let configured = self.configured(cx);
        let action = resolve_save_action(&self.selected, &names, configured.as_deref());
        window.close_dialog(cx);
        match action {
            SaveAction::None => {}
            SaveAction::Clear => self.persist(None, cx),
            SaveAction::Set(list) => self.persist(Some(normalize_selection(&list, &names)), cx),
        }
    }

    fn persist(&mut self, schemas: Option<Vec<String>>, cx: &mut Context<Self>) {
        self.is_saving = true;
        let connection_id = self.connection_id.clone();
        let database = self.database.clone();
        let _ = self.tree.update(cx, |tree, cx| tree.apply_visible_schemas(&connection_id, &database, schemas, cx));
    }
}

impl Render for VisibleSchemasDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let loading = self.is_loading;
        let busy = loading || self.is_saving;
        let failed = !self.error.is_empty();
        let filtered = self.filtered(cx);
        let total = self.listed().len();
        let searching = !self.query(cx).is_empty();
        let link = |id: &'static str, label: SharedString, enabled: bool| {
            div()
                .id(id)
                .debug_selector(move || id.to_string())
                .text_size(ds(12.))
                .line_height(ds(16.))
                .when(!enabled, |this| this.opacity(0.5))
                .when(enabled, |this| {
                    this.cursor_pointer().hover(|style| style.text_color(gpui_kit::Hsla::from(gpui_kit::black())))
                })
                .child(label)
        };

        let description = div()
            .debug_selector(|| "visible-schemas-description".into())
            .text_size(ds(14.))
            .line_height(ds(20.))
            .text_color(theme.muted_foreground)
            .child(t_args(cx, "visibleSchemas.description", &[("connection", &self.connection_name)]));

        let search_box = h_flex()
            .debug_selector(|| "visible-schemas-search".into())
            .items_center()
            .gap(ds(8.))
            .px(ds(8.))
            .rounded(theme.radius_md)
            .border_1()
            .border_color(theme.border)
            .bg(theme.background)
            .child(icon(IconName::Search, 16., theme.muted_foreground))
            .child(Input::new(&self.search).appearance(false).bordered(false).disabled(busy || failed).h(ds(32.)));

        let selected_count = self.selected.len().to_string();
        let controls = h_flex()
            .items_center()
            .justify_between()
            .text_size(ds(12.))
            .line_height(ds(16.))
            .text_color(theme.muted_foreground)
            .child(div().debug_selector(|| "visible-schemas-count".into()).child(t_args(
                cx,
                "visibleSchemas.selectedCount",
                &[("selected", &selected_count), ("total", &total.to_string())],
            )))
            .child(
                h_flex()
                    .items_center()
                    .gap(ds(8.))
                    .child(
                        link("visible-schemas-select-all", t(cx, "visibleSchemas.selectAll"), !busy)
                            .on_click(cx.listener(|this, _, _, cx| this.select_all(cx))),
                    )
                    .children(searching.then(|| {
                        link("visible-schemas-select-filtered", t(cx, "visibleSchemas.selectFiltered"), !busy)
                            .on_click(cx.listener(|this, _, _, cx| this.select_filtered(cx)))
                    }))
                    .child(
                        link("visible-schemas-clear", t(cx, "visibleSchemas.clear"), !busy)
                            .on_click(cx.listener(|this, _, _, cx| this.clear_selection(cx))),
                    )
                    .child(
                        link("visible-schemas-show-all", t(cx, "visibleSchemas.showAll"), !busy)
                            .on_click(cx.listener(|this, _, window, cx| this.show_all(window, cx))),
                    ),
            );

        let empty_hint = (!loading && !failed && !self.can_save()).then(|| {
            div()
                .debug_selector(|| "visible-schemas-empty-selection".into())
                .text_size(ds(12.))
                .line_height(ds(16.))
                .text_color(theme.destructive)
                .child(t(cx, "visibleSchemas.emptySelection"))
        });

        let system_toggle = self.has_system_schemas().then(|| {
            checkbox_label(
                "visible-schemas-show-system",
                self.show_system,
                loading || failed,
                false,
                t(cx, "visibleSchemas.showSystemSchemas"),
                &theme,
                {
                    let dialog = cx.entity();
                    move |_, cx| {
                        dialog.update(cx, |this, cx| {
                            let show = !this.show_system;
                            this.set_show_system(show, cx);
                        })
                    }
                },
            )
            .h(ds(32.))
            .px(ds(4.))
        });

        let list_box = || {
            div()
                .id("visible-schemas-list-box")
                .debug_selector(|| "visible-schemas-list".into())
                .h(ds(SCHEMA_LIST_HEIGHT))
                .rounded(theme.radius_md)
                .border_1()
                .border_color(theme.border)
                .bg(with_opacity(theme.background, 0.5))
                .p(ds(4.))
        };
        let message = |selector: &'static str, color, text: SharedString| {
            div()
                .debug_selector(move || selector.to_string())
                .p(ds(12.))
                .text_size(ds(14.))
                .line_height(ds(20.))
                .text_color(color)
                .child(text)
        };
        let list: gpui_kit::AnyElement = if loading {
            list_box()
                .flex()
                .items_center()
                .justify_center()
                .gap(ds(8.))
                .text_size(ds(14.))
                .text_color(theme.muted_foreground)
                .child(icon(IconName::LoaderCircle, 16., theme.muted_foreground))
                .child(t(cx, "common.loading"))
                .into_any_element()
        } else if failed {
            list_box()
                .overflow_y_scroll()
                .child(message(
                    "visible-schemas-error",
                    theme.destructive,
                    t_args(cx, "visibleSchemas.loadFailed", &[("message", &self.error)]),
                ))
                .into_any_element()
        } else if filtered.is_empty() {
            list_box()
                .overflow_y_scroll()
                .child(message("visible-schemas-no-results", theme.muted_foreground, t(cx, "grid.noSearchResults")))
                .into_any_element()
        } else {
            let rows = filtered.clone();
            list_box()
                .child(
                    uniform_list(
                        "visible-schemas-rows",
                        rows.len(),
                        cx.processor(move |this: &mut VisibleSchemasDialog, range: Range<usize>, _, cx| {
                            let theme = DbxTheme::get(cx);
                            range
                                .map(|index| {
                                    let name = rows[index].clone();
                                    let checked = this.selected.contains(&name);
                                    let selector = format!("visible-schemas-row-{name}");
                                    let toggle_name = name.clone();
                                    let accent = theme.accent;
                                    let accent_foreground = theme.accent_foreground;
                                    h_flex()
                                        .id(SharedString::from(selector.clone()))
                                        .debug_selector(move || selector.clone())
                                        .h(ds(SCHEMA_ROW_HEIGHT))
                                        .w_full()
                                        .min_w_0()
                                        .items_center()
                                        .gap(ds(8.))
                                        .px(ds(8.))
                                        .rounded(ds(2.))
                                        .text_size(ds(14.))
                                        .cursor_pointer()
                                        .hover(move |style| style.bg(accent).text_color(accent_foreground))
                                        .child(
                                            svg()
                                                .path(if checked {
                                                    IconName::SquareCheckBig.path()
                                                } else {
                                                    IconName::Square.path()
                                                })
                                                .size(ds(16.))
                                                .flex_shrink_0()
                                                .text_color(if checked {
                                                    theme.primary
                                                } else {
                                                    theme.muted_foreground
                                                }),
                                        )
                                        .child(div().truncate().child(name))
                                        .on_click(cx.listener(move |this, _, _, cx| this.toggle(&toggle_name, cx)))
                                })
                                .collect::<Vec<_>>()
                        }),
                    )
                    .size_full(),
                )
                .into_any_element()
        };

        let body = v_flex()
            .gap(ds(16.))
            .child(search_box)
            .child(controls)
            .children(empty_hint)
            .children(system_toggle)
            .child(list);

        let cancel = if self.is_saving {
            text_button("visible-schemas-cancel", t(cx, "dangerDialog.cancel"), ButtonVariant::Outline, true, &theme)
                .into_any_element()
        } else {
            dialog_close_slot(
                "visible-schemas-cancel-slot",
                text_button(
                    "visible-schemas-cancel",
                    t(cx, "dangerDialog.cancel"),
                    ButtonVariant::Outline,
                    false,
                    &theme,
                ),
            )
            .into_any_element()
        };
        let save_disabled = loading || self.is_saving || failed || !self.can_save();
        let save = button_frame("visible-schemas-save", ButtonVariant::Default, save_disabled, &theme)
            .h(ds(32.))
            .px(ds(10.))
            .child(t(cx, "visibleSchemas.save"))
            .when(!save_disabled, |button| button.on_click(cx.listener(|this, _, window, cx| this.save(window, cx))));
        let x = dialog_close_slot(
            "visible-schemas-x-slot",
            icon_button("visible-schemas-x", IconName::X, 28., 16., ButtonVariant::Ghost, false, &theme),
        );
        frame(
            "visible-schemas-dialog",
            &theme,
            "visible-schemas-title",
            t(cx, "visibleSchemas.title"),
            v_flex().gap(ds(16.)).child(description).child(body),
            h_flex().gap(ds(8.)).child(cancel).child(save),
            Some(x),
        )
    }
}

// ------------------------------------------------------------------------ table name filters

/// `ConnectionTree.vue:2759-2794`.
pub struct TableNameFilterDialog {
    tree: WeakEntity<SidebarTree>,
    node_id: String,
    scope_key: String,
    include: Entity<TextareaState>,
    exclude: Entity<TextareaState>,
}

impl TableNameFilterDialog {
    fn new(
        tree: WeakEntity<SidebarTree>,
        node_id: String,
        scope_key: String,
        filter: Option<TableNameFilter>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let include_text = filter.as_ref().map(|f| f.include_patterns.join("\n")).unwrap_or_default();
        let exclude_text = filter.as_ref().map(|f| f.exclude_patterns.join("\n")).unwrap_or_default();
        let include_placeholder = t(cx, "contextMenu.tableNameFilterIncludePlaceholder");
        let exclude_placeholder = t(cx, "contextMenu.tableNameFilterExcludePlaceholder");
        let include = cx.new(|cx| {
            TextareaState::new(window, cx).auto_grow(5, 5).default_value(include_text).placeholder(include_placeholder)
        });
        let exclude = cx.new(|cx| {
            TextareaState::new(window, cx).auto_grow(5, 5).default_value(exclude_text).placeholder(exclude_placeholder)
        });
        TableNameFilterDialog { tree, node_id, scope_key, include, exclude }
    }

    pub fn include_text(&self, cx: &gpui_kit::App) -> String {
        self.include.read(cx).value().to_string()
    }

    pub fn exclude_text(&self, cx: &gpui_kit::App) -> String {
        self.exclude.read(cx).value().to_string()
    }

    /// Types both drafts (test seam).
    pub fn set_drafts(&mut self, include: &str, exclude: &str, window: &mut Window, cx: &mut Context<Self>) {
        let (include, exclude) = (include.to_string(), exclude.to_string());
        self.include.update(cx, |state, cx| state.set_value(include, window, cx));
        self.exclude.update(cx, |state, cx| state.set_value(exclude, window, cx));
        cx.notify();
    }

    /// `clearSidebarTableNameFilters`: both drafts are emptied (not saved yet).
    pub fn clear(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_drafts("", "", window, cx);
    }

    /// `saveSidebarTableNameFilters`: the filter from the drafts is stored (an empty one deletes
    /// the entry), the dialog closes, and the folder reloads.
    pub fn save(&mut self, cx: &mut Context<Self>) {
        let filter = TableNameFilter {
            include_patterns: patterns_from_draft(&self.include_text(cx)),
            exclude_patterns: patterns_from_draft(&self.exclude_text(cx)),
        };
        let (node_id, scope_key) = (self.node_id.clone(), self.scope_key.clone());
        let _ = self.tree.update(cx, |tree, cx| tree.apply_table_name_filter(&node_id, &scope_key, filter, cx));
    }
}

impl Render for TableNameFilterDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let section = |selector: &'static str, label: SharedString, state: &Entity<TextareaState>| {
            v_flex()
                .debug_selector(move || selector.to_string())
                .gap(ds(10.))
                .p(ds(14.))
                .rounded(theme.radius_lg)
                .border_1()
                .border_color(theme.border)
                .bg(with_opacity(theme.muted, 0.2))
                .child(div().text_size(ds(14.)).line_height(ds(14.)).font_weight(FontWeight::MEDIUM).child(label))
                .child(
                    div().w_full().min_h(ds(128.)).child(Textarea::new(state).text_size(ds(12.)).font_family("Menlo")),
                )
        };
        let description = div()
            .text_size(ds(14.))
            .line_height(ds(20.))
            .text_color(theme.muted_foreground)
            .child(t(cx, "contextMenu.tableNameFiltersDescription"));
        let body = v_flex()
            .gap(ds(20.))
            .child(description)
            .child(section("table-name-filter-include", t(cx, "contextMenu.tableNameFilterInclude"), &self.include))
            .child(section("table-name-filter-exclude", t(cx, "contextMenu.tableNameFilterExclude"), &self.exclude))
            .child(
                div()
                    .debug_selector(|| "table-name-filter-hint".into())
                    .rounded(theme.radius_md)
                    .bg(with_opacity(theme.muted, 0.5))
                    .px(ds(12.))
                    .py(ds(8.))
                    .text_size(ds(12.))
                    .line_height(ds(20.))
                    .text_color(theme.muted_foreground)
                    .child(t(cx, "contextMenu.tableNameFilterLikeHint")),
            );
        let clear = text_button("table-name-filter-clear", t(cx, "common.clear"), ButtonVariant::Ghost, false, &theme)
            .on_click(cx.listener(|this, _, window, cx| this.clear(window, cx)));
        let cancel = dialog_close_slot(
            "table-name-filter-cancel-slot",
            text_button(
                "table-name-filter-cancel",
                t(cx, "dangerDialog.cancel"),
                ButtonVariant::Outline,
                false,
                &theme,
            ),
        );
        let save = dialog_close_slot(
            "table-name-filter-save-slot",
            text_button("table-name-filter-save", t(cx, "common.save"), ButtonVariant::Default, false, &theme)
                .on_click(cx.listener(|this, _, _, cx| this.save(cx))),
        );
        let x = dialog_close_slot(
            "table-name-filter-x-slot",
            icon_button("table-name-filter-x", IconName::X, 28., 16., ButtonVariant::Ghost, false, &theme),
        );
        // `DialogFooter` with `sm:justify-between`: Clear on the left, Cancel and Save on the right.
        let footer =
            h_flex().w_full().justify_between().child(clear).child(h_flex().gap(ds(8.)).child(cancel).child(save));
        frame(
            "table-name-filter-dialog",
            &theme,
            "table-name-filter-title",
            t(cx, "contextMenu.tableNameFilters"),
            body,
            footer,
            Some(x),
        )
    }
}

// -------------------------------------------------------------------------- secret copy confirm

/// The confirm of the password-carrying "Copy Connection Info" formats.
pub struct SecretCopyConfirm {
    tree: WeakEntity<SidebarTree>,
    config: ConnectionConfig,
    format: UrlCopyFormat,
    database: Option<String>,
}

impl SecretCopyConfirm {
    pub fn format(&self) -> UrlCopyFormat {
        self.format
    }

    /// The confirm's action: copies (the dialog closes through its close slot).
    pub fn confirm(&mut self, cx: &mut Context<Self>) {
        let (config, format, database) = (self.config.clone(), self.format, self.database.clone());
        let _ = self.tree.update(cx, |tree, cx| tree.perform_url_copy(&config, format, database.as_deref(), cx));
    }
}

impl Render for SecretCopyConfirm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let cancel = dialog_close_slot(
            "secret-copy-cancel-slot",
            text_button("secret-copy-cancel", t(cx, "dangerDialog.cancel"), ButtonVariant::Outline, false, &theme),
        );
        let confirm = dialog_close_slot(
            "secret-copy-confirm-slot",
            text_button(
                "secret-copy-confirm",
                t(cx, "contextMenu.copyPasswordConfirmAction"),
                ButtonVariant::Destructive,
                false,
                &theme,
            )
            .on_click(cx.listener(|this, _, _, cx| this.confirm(cx))),
        );
        let x = dialog_close_slot(
            "secret-copy-x-slot",
            icon_button("secret-copy-x", IconName::X, 28., 16., ButtonVariant::Ghost, false, &theme),
        );
        frame(
            "secret-copy-dialog",
            &theme,
            "secret-copy-title",
            t(cx, "contextMenu.copyPasswordConfirmTitle"),
            div()
                .debug_selector(|| "secret-copy-message".into())
                .text_color(theme.muted_foreground)
                .child(t(cx, "contextMenu.copyPasswordConfirmMessage")),
            h_flex().gap(ds(8.)).child(cancel).child(confirm),
            Some(x),
        )
    }
}

// ----------------------------------------------------------------------------- opening them

impl SidebarTree {
    /// `openSidebarVisibleSchemas` (ConnectionTree.vue:2109-2115): a connection row uses the
    /// connection's database, a database row its own; the dialog loads the schemas.
    pub fn open_visible_schemas_dialog(
        &mut self,
        node_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<VisibleSchemasDialog>> {
        let node = self.model.node(node_id)?.clone();
        let connection_id = node.connection_id.clone()?;
        let config = self.config(&connection_id).cloned();
        let database = match node.node_type.as_str() {
            "database" => node.database.clone(),
            "connection" => config.as_ref().and_then(|config| config.database.clone()),
            _ => return None,
        };
        // `database == null` (no default database on a connection row): nothing to filter.
        let database = database?;
        let tree = cx.weak_entity();
        let name = node.label.clone();
        let dialog = cx.new(|cx| VisibleSchemasDialog::new(tree, connection_id, name, database, config, window, cx));
        let content = dialog.clone();
        window.open_dialog(cx, move |dialog, window, _| {
            dialog
                .w(ds_px(VISIBLE_SCHEMAS_DIALOG_WIDTH, window))
                .centered()
                .p_0()
                .close_button(false)
                .entrance(DialogEntrance::None)
                .child(content.clone())
        });
        Some(dialog)
    }

    /// `openSidebarTableNameFilters` (ConnectionTree.vue:2143-2152): the stored filter of the
    /// folder's scope fills the drafts. A node without a connection or database opens nothing.
    pub fn open_table_name_filter_dialog(
        &mut self,
        node_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<TableNameFilterDialog>> {
        let node = self.model.node(node_id)?.clone();
        let scope_key = crate::sidebar::table_name_filter::scope_key_for_node(&node)?;
        let load = self.backend.load_table_name_filters();
        let tree = cx.weak_entity();
        let id = node.id.clone();
        let dialog = cx.new(|cx| TableNameFilterDialog::new(tree, id, scope_key.clone(), None, window, cx));
        let content = dialog.clone();
        window.open_dialog(cx, move |dialog, window, _| {
            dialog
                .w(ds_px(TABLE_NAME_FILTER_DIALOG_WIDTH, window))
                .centered()
                .p_0()
                .close_button(false)
                .entrance(DialogEntrance::None)
                .child(content.clone())
        });
        // The stored filter arrives off the foreground thread and fills the drafts.
        let target = dialog.clone();
        cx.spawn_in(window, async move |_, cx| {
            let filters = load.await.unwrap_or_default();
            let Some(filter) = filters.get(&scope_key).cloned() else { return };
            let _ = target.update_in(cx, |dialog, window, cx| {
                dialog.set_drafts(&filter.include_patterns.join("\n"), &filter.exclude_patterns.join("\n"), window, cx)
            });
        })
        .detach();
        Some(dialog)
    }

    /// The confirm in front of a password-carrying format (`copyConnectionUrlFormat`).
    pub fn open_secret_copy_confirm(
        &mut self,
        config: ConnectionConfig,
        format: UrlCopyFormat,
        database: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<SecretCopyConfirm> {
        let tree = cx.weak_entity();
        let dialog = cx.new(|_| SecretCopyConfirm { tree, config, format, database });
        let content = dialog.clone();
        window.open_dialog(cx, move |dialog, window, _| {
            dialog
                .w(ds_px(SECRET_COPY_DIALOG_WIDTH, window))
                .centered()
                .p_0()
                .close_button(false)
                .entrance(DialogEntrance::None)
                .child(content.clone())
        });
        dialog
    }

    /// `performConnectionUrlCopy`: the text on the clipboard and the `connection.copied` toast;
    /// nothing when the format yields no text.
    pub fn perform_url_copy(
        &mut self,
        config: &ConnectionConfig,
        format: UrlCopyFormat,
        database: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        let Some(text) = crate::sidebar::copy_connection_info::connection_url_copy_text(config, format, database)
        else {
            return;
        };
        cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(text));
        Toast::show(t(cx, "connection.copied"), Duration::from_millis(COPIED_TOAST_MS), cx);
    }

    /// `copyFinalProxyPort` (useSidebarConnectionMutationRuntime.ts:130-142): resolve the port off
    /// the UI thread, copy it, toast `finalProxyPortCopied {port}` (2000 ms); a failure toasts
    /// `grid.copyFailed {message}` (5000 ms).
    pub fn copy_final_proxy_port(&mut self, connection_id: &str, cx: &mut Context<Self>) {
        let Some(config) = self.config(connection_id).cloned() else { return };
        if !config.transport_layers.iter().any(dbx_core::models::connection::TransportLayerConfig::enabled) {
            return;
        }
        let port = self.backend.final_proxy_port(config);
        cx.spawn(async move |_, cx| {
            let result = port.await;
            cx.update(|cx| match result {
                Ok(port) => {
                    let port = port.to_string();
                    cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(port.clone()));
                    let text = t_args(cx, "contextMenu.finalProxyPortCopied", &[("port", &port)]);
                    Toast::show(text, Duration::from_millis(COPIED_TOAST_MS), cx);
                }
                Err(error) => {
                    let translate = |key: &str, args: &[(&str, &str)]| t_args(cx, key, args).to_string();
                    let message = crate::i18n::backend_errors::translate_backend_error(&translate, &error);
                    let text = t_args(cx, "grid.copyFailed", &[("message", &message)]);
                    Toast::show(text, Duration::from_millis(5_000), cx);
                }
            })
        })
        .detach();
    }

    /// `copyConnectionUrlFormat`: the password formats ask first.
    pub fn copy_connection_info(
        &mut self,
        connection_id: &str,
        format: UrlCopyFormat,
        database: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(config) = self.config(connection_id).cloned() else { return };
        if format.with_password() {
            self.open_secret_copy_confirm(config, format, database, window, cx);
        } else {
            self.perform_url_copy(&config, format, database.as_deref(), cx);
        }
    }

    /// The configured connection (tests and the dialogs).
    pub fn config_of(&self, connection_id: &str) -> Option<&ConnectionConfig> {
        self.config(connection_id)
    }

    /// `api.listSchemas` through the backend (the Visible Schemas dialog).
    pub fn backend_list_schemas(
        &self,
        config: ConnectionConfig,
        database: String,
    ) -> futures::future::BoxFuture<'static, Result<Vec<String>, String>> {
        self.backend.list_schemas(config, database)
    }

    /// `connectionStore.setVisibleSchemas` / `clearVisibleSchemas`: the saved connection changes,
    /// the tree's copy follows at once, and the connection's rows reload.
    pub fn apply_visible_schemas(
        &mut self,
        connection_id: &str,
        database: &str,
        schemas: Option<Vec<String>>,
        cx: &mut Context<Self>,
    ) {
        let save = self.backend.set_visible_schemas(connection_id.to_string(), database.to_string(), schemas.clone());
        let (connection_id, database) = (connection_id.to_string(), database.to_string());
        cx.spawn(async move |this, cx| {
            let result = save.await;
            let _ = this.update(cx, |this, cx| match result {
                Ok(()) => {
                    if let Some(config) = this.configs.iter_mut().find(|config| config.id == connection_id) {
                        let mut map = config.visible_schemas.take().unwrap_or_default();
                        match &schemas {
                            Some(names) => {
                                map.insert(database.clone(), names.clone());
                            }
                            None => {
                                map.remove(&database);
                            }
                        }
                        config.visible_schemas = (!map.is_empty()).then_some(map);
                    }
                    cx.emit(super::tree::SidebarEvent::ConnectionsChanged);
                    // `reloadSchemaChildren`: the connection's loaded rows are stale.
                    if this.state.expanded.contains(&connection_id) {
                        this.refresh_node(&connection_id, cx);
                    } else {
                        this.forget_rows_of(&connection_id);
                    }
                    this.changed(cx);
                }
                Err(message) => {
                    let text = t_args(cx, "connection.saveFailed", &[("message", &message)]);
                    Toast::show(text, Duration::from_millis(FAILED_TOAST_MS), cx);
                }
            });
        })
        .detach();
    }

    /// `saveSidebarTableNameFilters` after the dialog: stores the filter, then reloads the folder
    /// (`refreshTreeNodeForTableNameFilter`). A failure toasts the message.
    pub fn apply_table_name_filter(
        &mut self,
        node_id: &str,
        scope_key: &str,
        filter: TableNameFilter,
        cx: &mut Context<Self>,
    ) {
        let save = self.backend.save_table_name_filter(scope_key.to_string(), filter);
        let node_id = node_id.to_string();
        cx.spawn(async move |this, cx| {
            let result = save.await;
            let _ = this.update(cx, |this, cx| match result {
                Ok(()) => this.refresh_selected(&node_id, cx),
                Err(message) => Toast::show(message.into(), Duration::from_millis(FAILED_TOAST_MS), cx),
            });
        })
        .detach();
    }

    fn forget_rows_of(&mut self, connection_id: &str) {
        self.forget_below(connection_id, &std::collections::HashSet::new());
        self.state.loaded.remove(connection_id);
    }
}

// ------------------------------------------------------------------- visible objects (databases)

impl SidebarTree {
    /// `openSidebarVisibleDatabases` (ConnectionTree.vue:2102-2107): the connection-dialog's
    /// visible-databases dialog in its saved mode. The names load after the dialog shows; Save
    /// stores `visible_databases` (normalized against them) and the patterns, "Show all" clears both.
    pub fn open_visible_objects_dialog(
        &mut self,
        connection_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<crate::connection_dialog::visible_databases::VisibleDatabasesDialog>> {
        use crate::connection_dialog::visible_databases::{
            normalize_selection, VisibleDatabasesDialog, VisibleDatabasesEvent, VisibleMode, VisibleModel,
        };
        let config = self.config(connection_id).cloned()?;
        let name = config.name.clone();
        let model = VisibleModel::new(VisibleMode::Saved, config.clone());
        let dialog = cx.new(|cx| VisibleDatabasesDialog::new(model, name, window, cx));
        if !VisibleDatabasesDialog::open(&dialog, window, cx) {
            return None;
        }
        let names = std::rc::Rc::new(std::cell::RefCell::new(Vec::<String>::new()));
        let (saved_names, id) = (names.clone(), connection_id.to_string());
        let subscription = cx.subscribe_in(&dialog, window, move |this, _, event: &VisibleDatabasesEvent, _, cx| {
            let filter = match event {
                VisibleDatabasesEvent::Save { selected, patterns } => {
                    Some((normalize_selection(selected, &saved_names.borrow()), patterns.clone()))
                }
                VisibleDatabasesEvent::ShowAll => None,
                VisibleDatabasesEvent::Cancel => return,
            };
            this.apply_visible_databases(&id, filter, cx);
        });
        let load = self.backend.list_object_names(config);
        let target = dialog.clone();
        cx.spawn_in(window, async move |_, cx| {
            let result = load.await;
            if let Ok(loaded) = &result {
                *names.borrow_mut() = loaded.clone();
            }
            let _ = target.update_in(cx, |dialog, window, cx| dialog.finish_load(result, window, cx));
        })
        .detach();
        subscription.detach();
        Some(dialog)
    }

    /// `setVisibleDatabaseFilter` / `clearVisibleDatabases`: saved, the tree's copy follows, the
    /// connection's rows reload.
    pub fn apply_visible_databases(
        &mut self,
        connection_id: &str,
        filter: Option<(Vec<String>, Vec<String>)>,
        cx: &mut Context<Self>,
    ) {
        let save = self.backend.set_visible_databases(connection_id.to_string(), filter.clone());
        let connection_id = connection_id.to_string();
        cx.spawn(async move |this, cx| {
            let result = save.await;
            let _ = this.update(cx, |this, cx| match result {
                Ok(()) => {
                    if let Some(config) = this.configs.iter_mut().find(|config| config.id == connection_id) {
                        match &filter {
                            Some((names, patterns)) => {
                                config.visible_databases = Some(names.clone());
                                config.visible_database_patterns = (!patterns.is_empty()).then(|| patterns.clone());
                            }
                            None => {
                                config.visible_databases = None;
                                config.visible_database_patterns = None;
                            }
                        }
                    }
                    cx.emit(super::tree::SidebarEvent::ConnectionsChanged);
                    if this.state.expanded.contains(&connection_id) {
                        this.refresh_node(&connection_id, cx);
                    } else {
                        this.forget_rows_of(&connection_id);
                    }
                    this.changed(cx);
                }
                Err(message) => {
                    let text = t_args(cx, "connection.saveFailed", &[("message", &message)]);
                    Toast::show(text, Duration::from_millis(FAILED_TOAST_MS), cx);
                }
            });
        })
        .detach();
    }
}
