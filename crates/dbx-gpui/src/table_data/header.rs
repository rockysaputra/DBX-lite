//! The data header row of a data tab (`ContentArea.vue:2035-2325`, `CA`):
//!
//! `h-9 shrink-0 border-b bg-background/80 px-3 flex items-center gap-2 text-xs overflow-hidden`
//! holding the connection, table, `schema@database` and column-count chips
//! (`inline-flex min-w-12 truncate rounded border px-2 py-0.5`), a spacer, the grid's Columns
//! trigger, the Edit Table Structure / View DDL / Table Info / Table Toolbox buttons (`h-5 text-xs
//! px-1.5`), the view-options wrench (`h-6 w-7`, `Wrench` 16 px) and, when the row is condensed, the
//! overflow menu trigger. Edit Structure and View DDL are real since P3.4 Task 9 (`CA:338-357`,
//! gated by [`data_table_actions`]; View DDL needs the `ViewDdlHook`, R3); Table Info stays drawn
//! disabled (owner scope cut, ruling R7). The Table Toolbox opens a minimal dropdown with the Import
//! Data row only (P3.9 Task 4; Generate Data and Export Data are not built here).
//!
//! The condensing follows `useToolbarOverflow` (`composables/useToolbarOverflow.ts`): tier 1 hides
//! the button labels (`dataToolbarCompact`), tier 2 also hides the info buttons and the column
//! chip and shows the overflow trigger. The row's content width is estimated from the measured
//! action group plus the chips at their `min-w-12` floor (Vue measures `scrollWidth`).

use crate::workspace::metrics::{ds, rem_scale};
use std::cell::Cell;
use std::rc::Rc;

use dbx_core::models::connection::ConnectionConfig;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    canvas, div, prelude::*, AnyElement, App, Bounds, Context, Div, Entity, FontWeight, Pixels, SharedString, Stateful,
    Subscription, Window,
};

use super::meta::TableMeta;
use super::surface::{TableDataEvent, TableDataSurface};
use crate::i18n::t;
use crate::icons::IconName;
use crate::query::result_pane::{bounds_probe, icon, spinner};
use crate::query::toolbar::toolbar_tier;
use crate::sidebar::tables::table_metadata_capabilities;
use crate::structure::capabilities::{can_edit_table_structure, TableInfoTab};
use crate::structure_editor::ddl_hook::{view_ddl_available, ViewDdlRequest};
use crate::structure_editor::tab::StructureTabRequest;
use crate::theme::{with_opacity, DbxTheme};
use crate::widgets::context_menu::{ContextMenu, ContextMenuEvent, MenuItem};

/// `h-9`.
pub const DATA_HEADER_HEIGHT: f32 = 36.;
/// `text-xs`.
pub const DATA_HEADER_TEXT_SIZE: f32 = 12.;
/// `px-2 py-0.5` of a chip.
pub const CHIP_PADDING_X: f32 = 8.;
pub const CHIP_PADDING_Y: f32 = 2.;
/// `min-w-12`.
const CHIP_MIN_WIDTH: f32 = 48.;
/// `ToolbarOverflowMenu`: the trigger is `h-6 w-6`, the content `w-56`.
pub const OVERFLOW_TRIGGER_SIZE: f32 = 24.;
pub const OVERFLOW_MENU_WIDTH: f32 = 224.;
/// `px-3`, `gap-2`.
const ROW_PADDING_X: f32 = 12.;
const ROW_GAP: f32 = 8.;

/// The measured state of the row (`useToolbarOverflow`'s `tier` and `condensedAtWidth`).
#[derive(Default)]
pub struct HeaderState {
    pub tier: u8,
    condensed_at: f32,
    row: Rc<Cell<Bounds<Pixels>>>,
    actions: Rc<Cell<Bounds<Pixels>>>,
    /// The overflow trigger as last painted (the menu opens under it).
    overflow_trigger: Rc<Cell<Bounds<Pixels>>>,
    /// The toolbox button as last painted (its menu opens under it).
    toolbox_trigger: Rc<Cell<Bounds<Pixels>>>,
    /// The `ToolbarOverflowMenu` (`CA:2311-2324`), made on first use.
    menu: Option<Entity<ContextMenu<HeaderMenuAction>>>,
    _menu_subscription: Option<Subscription>,
}

/// A row of the overflow menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeaderMenuAction {
    EditStructure,
    ViewDdl,
    /// `grid.tableInfo`: drawn disabled (the table-info panel is an owner scope cut).
    TableInfo,
    /// The toolbox's `tableToolbox.importData` row (`CA:2084-2087`, P3.9 Task 4).
    ImportData,
}

/// `SqlObjectNavigationType` of a table type (`sqlObjectNavigationTypeFromTableType`,
/// `sqlNavigation.ts:272-284`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NavigationType {
    Table,
    View,
    MaterializedView,
    Procedure,
    Function,
    Package,
    Trigger,
}

impl NavigationType {
    /// Trim, upper-case, and collapse runs of whitespace and hyphens to `_`.
    pub fn from_table_type(table_type: &str) -> NavigationType {
        let mut normalized = String::new();
        let mut separator = false;
        for ch in table_type.trim().to_uppercase().chars() {
            if ch.is_whitespace() || ch == '-' {
                separator = true;
                continue;
            }
            if std::mem::take(&mut separator) {
                normalized.push('_');
            }
            normalized.push(ch);
        }
        match normalized.as_str() {
            "MATERIALIZED_VIEW" => NavigationType::MaterializedView,
            "VIEW" => NavigationType::View,
            "PROCEDURE" => NavigationType::Procedure,
            "FUNCTION" => NavigationType::Function,
            "PACKAGE" | "PACKAGE_BODY" => NavigationType::Package,
            "TRIGGER" => NavigationType::Trigger,
            _ => NavigationType::Table,
        }
    }

    /// `ViewDdlRequest.object_type`.
    fn object_type(self) -> &'static str {
        match self {
            NavigationType::View => "VIEW",
            NavigationType::MaterializedView => "MATERIALIZED_VIEW",
            _ => "TABLE",
        }
    }
}

/// `dataTableActionTarget` (`CA:338-347`): the table the toolbar acts on. The name is passed
/// through untouched (it may hold dots or quotes).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DataTableTarget {
    pub name: String,
    pub database: String,
    pub schema: Option<String>,
    /// `tab.tableMeta?.catalog` (`tableTargetFromActiveTab`, `App.vue:2456`).
    pub catalog: Option<String>,
    pub kind: NavigationType,
}

/// Which toolbar actions a data tab offers (`CA:351-357`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DataTableActions {
    /// `showEditTableStructureAction`.
    pub edit: bool,
    /// `showViewTableDdlAction`.
    pub ddl: bool,
    /// `None` when no table identity is known: no buttons.
    pub target: Option<DataTableTarget>,
}

/// `dataTableActionTarget`, `dataTableActionsAvailable`, `showViewTableDdlAction` and
/// `showEditTableStructureAction` (`CA:338-357`). `config` is the tab's own connection (App routes the
/// actions by it), read through the effective type; an unresolved config offers nothing.
pub fn data_table_actions(
    meta: &TableMeta,
    tab_database: &str,
    tab_schema: Option<&str>,
    config: Option<&ConnectionConfig>,
    has_result: bool,
) -> DataTableActions {
    if meta.table_name.trim().is_empty() {
        return DataTableActions::default();
    }
    let database = if meta.database.is_empty() { tab_database } else { meta.database.as_str() };
    let target = DataTableTarget {
        name: meta.table_name.clone(),
        database: database.to_owned(),
        schema: meta.schema.clone().or_else(|| tab_schema.map(str::to_owned)),
        catalog: meta.catalog.clone(),
        kind: NavigationType::from_table_type(&meta.table_type),
    };
    let db = config.and_then(crate::workspace::query_tabs::effective_type);
    let available = has_result && db.is_some();
    let relation =
        matches!(target.kind, NavigationType::Table | NavigationType::View | NavigationType::MaterializedView);
    let ddl = available && relation && db.is_some_and(|db| table_metadata_capabilities(db.as_str()).ddl);
    let edit = available && target.kind == NavigationType::Table && can_edit_table_structure(db);
    DataTableActions { edit, ddl, target: Some(target) }
}

/// `onViewTableDdl` through `tableTargetFromActiveTab` (`APP:2452-2462`): the toolbar's target with
/// `tab.tableMeta?.catalog || tab.catalog` (`APP:2456`), as the Edit Structure request falls back.
pub fn view_ddl_request(connection_id: &str, table: DataTableTarget, tab_catalog: Option<&str>) -> ViewDdlRequest {
    let catalog = table.catalog.filter(|catalog| !catalog.is_empty()).or_else(|| tab_catalog.map(str::to_owned));
    ViewDdlRequest {
        connection_id: connection_id.to_owned(),
        database: table.database,
        schema: table.schema,
        catalog,
        name: table.name,
        object_type: table.kind.object_type().to_owned(),
    }
}

/// The structure tab the grid's `editTableStructure` shortcut opens (`openTableStructureEditor`,
/// `DG:10747-10750`), which differs from the header button's target: the tab's own database
/// (`props.database` is `activeTab.database`, `CA:2346`), `tableMeta.schema` and `tableMeta.catalog`
/// with no tab fallback, except that `tableMetaForDataTab` takes the tab's schema while the columns
/// have not loaded (`tableDataTabMeta.ts:31-38`). `None` without a table name or a database
/// (`DG:10748`).
pub fn grid_shortcut_structure_request(
    meta: &TableMeta,
    connection_id: &str,
    tab_database: &str,
    tab_schema: Option<&str>,
    initial_tab: Option<TableInfoTab>,
) -> Option<StructureTabRequest> {
    if connection_id.is_empty() || tab_database.is_empty() || meta.table_name.trim().is_empty() {
        return None;
    }
    let schema = match &meta.schema {
        Some(schema) => Some(schema.clone()),
        None if meta.columns.is_empty() => tab_schema.map(str::to_owned),
        None => None,
    };
    Some(StructureTabRequest {
        connection_id: connection_id.to_owned(),
        database: tab_database.to_owned(),
        schema,
        catalog: meta.catalog.clone(),
        table_name: meta.table_name.clone(),
        initial_tab,
        initial_target: None,
    })
}

/// One of the toolbar's info buttons as drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HeaderButton {
    pub id: &'static str,
    pub label_key: &'static str,
    /// `v-if="!dataToolbarCompact"`: the visible text.
    pub show_label: bool,
    /// The button has a `title`: Edit Structure and View DDL always, Table Info only when compact
    /// (`CA:2058, :2062, :2071`).
    pub tooltip: bool,
}

/// The buttons `showDataTableInfoButton` allows at `tier` (`CA:2053-2072`): none from tier 2, where the
/// overflow menu holds the actions. Table Toolbox is separate (it shows at every tier).
pub fn info_buttons(actions: &DataTableActions, has_result: bool, tier: u8) -> Vec<HeaderButton> {
    if tier >= 2 {
        return Vec::new();
    }
    let compact = tier >= 1;
    let mut buttons = Vec::new();
    if actions.edit {
        buttons.push(HeaderButton {
            id: "data-header-edit-structure",
            label_key: "contextMenu.editStructure",
            show_label: !compact,
            tooltip: true,
        });
    }
    if actions.ddl {
        buttons.push(HeaderButton {
            id: "data-header-view-ddl",
            label_key: "contextMenu.viewDdl",
            show_label: !compact,
            tooltip: true,
        });
    }
    if has_result {
        buttons.push(HeaderButton {
            id: "data-header-table-info",
            label_key: "grid.tableInfo",
            show_label: !compact,
            tooltip: compact,
        });
    }
    buttons
}

/// The toolbox dropdown (`CA:2073-2103`): Vue's header strip (`CA:2076-2078`, the `tableToolbox.title` in
/// `text-xs font-semibold`) as a disabled row over a separator, then the Import Data row. The strip's
/// muted fill and bold weight are not drawn (parity-gaps "Table toolbox").
pub fn toolbox_rows(title: SharedString, import_data: SharedString) -> Vec<MenuItem<HeaderMenuAction>> {
    let mut header = MenuItem::new(title);
    header.disabled = true;
    let mut item = MenuItem::new(import_data);
    item.icon = Some(IconName::Download);
    item.action = Some(HeaderMenuAction::ImportData);
    vec![header, MenuItem::separator(), item]
}

/// The rows of the overflow menu (`CA:2312-2323`): Edit Structure and View DDL under their gates (View
/// DDL drawn disabled while no hook is installed, R3), Table Info disabled.
pub fn overflow_rows(
    actions: &DataTableActions,
    has_result: bool,
    view_ddl_installed: bool,
) -> Vec<(HeaderMenuAction, IconName, &'static str, bool)> {
    let mut rows = Vec::new();
    if actions.edit {
        rows.push((HeaderMenuAction::EditStructure, IconName::PencilRuler, "contextMenu.editStructure", true));
    }
    if actions.ddl {
        rows.push((HeaderMenuAction::ViewDdl, IconName::FileCode, "contextMenu.viewDdl", view_ddl_installed));
    }
    if has_result {
        rows.push((HeaderMenuAction::TableInfo, IconName::TableProperties, "grid.tableInfo", false));
    }
    rows
}

impl HeaderState {
    /// `dataToolbarCompact`.
    pub fn compact(&self) -> bool {
        self.tier >= 1
    }

    /// `showDataToolbarOverflow`.
    pub fn overflow(&self) -> bool {
        self.tier >= 2
    }

    /// `showDataTableInfoButton` / `showDataColumnsChip`.
    pub fn show_info(&self) -> bool {
        self.tier < 2
    }
}

/// A chip: `inline-flex min-w-12 items-center truncate rounded border border-border px-2 py-0.5`.
fn chip(selector: &'static str, theme: &DbxTheme) -> Div {
    div()
        .debug_selector(move || selector.into())
        .flex()
        .items_center()
        .min_w(ds(CHIP_MIN_WIDTH))
        .overflow_hidden()
        .text_ellipsis()
        .whitespace_nowrap()
        .rounded(ds(4.))
        .border_1()
        .border_color(theme.border)
        .px(ds(CHIP_PADDING_X))
        .py(ds(CHIP_PADDING_Y))
}

/// `Button variant="ghost" size="sm" class="h-5 text-xs px-1.5 shrink-0"`: drawn at half opacity
/// without a click when `enabled` is false (the `disabled` look, R7). `tooltip` is the button's
/// `title`; a disabled button has none (`pointer-events: none`).
fn header_button(
    spec: &HeaderButton,
    glyph: IconName,
    label: SharedString,
    enabled: bool,
    theme: &DbxTheme,
) -> Stateful<Div> {
    let hover = theme.accent;
    let title = label.clone();
    h_flex()
        .id(spec.id)
        .debug_selector({
            let id = spec.id;
            move || id.into()
        })
        .h(ds(20.))
        .px(ds(6.))
        .gap(ds(6.))
        .flex_shrink_0()
        .items_center()
        .rounded(theme.radius_md)
        .when(!enabled, |button| button.opacity(0.5))
        .when(enabled, |button| button.cursor_pointer().hover(move |style| style.bg(hover)))
        .when(enabled && spec.tooltip, |button| {
            button.tooltip(move |window, cx| Tooltip::new(title.clone()).build(window, cx))
        })
        .child(icon(glyph, 14., theme.foreground))
        .children(spec.show_label.then(|| div().whitespace_nowrap().child(label)))
}

impl TableDataSurface {
    /// The overflow menu entity, made on first use; its picks go through the same requests as the
    /// buttons (`@select="openDataTableStructure"` / `openDataTableDdl`).
    fn overflow_menu(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> Entity<ContextMenu<HeaderMenuAction>> {
        if let Some(menu) = &self.header.menu {
            return menu.clone();
        }
        let menu = cx.new(|_| ContextMenu::new());
        self.header._menu_subscription =
            Some(cx.subscribe(&menu, |this, _, event: &ContextMenuEvent<HeaderMenuAction>, cx| {
                if let ContextMenuEvent::Activated(action) = event {
                    match action {
                        HeaderMenuAction::EditStructure => this.request_edit_structure(None, cx),
                        HeaderMenuAction::ViewDdl => this.request_view_ddl(cx),
                        HeaderMenuAction::TableInfo => {}
                        HeaderMenuAction::ImportData => this.request_table_import(cx),
                    }
                }
            }));
        self.header.menu = Some(menu.clone());
        menu
    }

    /// The overflow menu overlay, when it exists (the surface draws it over the tab).
    pub(super) fn overflow_menu_overlay(&self) -> Option<Entity<ContextMenu<HeaderMenuAction>>> {
        self.header.menu.clone()
    }

    /// `openDataTableStructure` / `openTableStructureEditor`: asks the workspace to open this table's
    /// structure tab (`CA:925-940`); nothing without a table identity or a connection.
    pub fn request_edit_structure(&mut self, initial_tab: Option<TableInfoTab>, cx: &mut Context<Self>) {
        if let Some(request) = self.structure_request(initial_tab) {
            cx.emit(TableDataEvent::EditStructure(request));
        }
    }

    /// The grid's `editTableStructure` shortcut (`openTableStructureEditor`, `DG:10747-10750`): its own
    /// target ([`grid_shortcut_structure_request`]), not the header button's.
    pub fn request_grid_edit_structure(&mut self, initial_tab: Option<TableInfoTab>, cx: &mut Context<Self>) {
        if let Some(request) = self.grid_structure_request(initial_tab) {
            cx.emit(TableDataEvent::EditStructure(request));
        }
    }

    /// [`grid_shortcut_structure_request`] for this tab; `None` without a resolved connection.
    pub fn grid_structure_request(&self, initial_tab: Option<TableInfoTab>) -> Option<StructureTabRequest> {
        self.connection()?;
        let target = self.target();
        grid_shortcut_structure_request(
            self.data_tab_meta(),
            &target.connection_id,
            &target.database,
            target.schema.as_deref(),
            initial_tab,
        )
    }

    /// `handleTableImport` (`CA:839-849`): the import wizard on this table; nothing without the table
    /// meta or a connection.
    pub fn request_table_import(&mut self, cx: &mut Context<Self>) {
        let meta = self.data_tab_meta();
        let target = self.target();
        if meta.table_name.is_empty() || self.connection().is_none() || target.connection_id.is_empty() {
            return;
        }
        let prefill = crate::table_import::model::TableImportPrefill {
            connection_id: target.connection_id.clone(),
            database: target.database.clone(),
            schema: meta.schema.clone(),
            table: Some(meta.table_name.clone()),
        };
        cx.emit(TableDataEvent::OpenTableImport(prefill));
    }

    /// `openDataTableDdl`: asks the workspace for this relation's DDL (`CA:937-940`).
    fn request_view_ddl(&mut self, cx: &mut Context<Self>) {
        let target = self.target().clone();
        let actions = data_table_actions(
            self.data_tab_meta(),
            &target.database,
            target.schema.as_deref(),
            self.connection(),
            self.grid().is_some(),
        );
        let Some(table) = actions.target.filter(|_| actions.ddl) else { return };
        cx.emit(TableDataEvent::ViewDdl(view_ddl_request(&target.connection_id, table, target.catalog.as_deref())));
    }

    /// `openTableStructure(connectionId, database, schema, tableName, tab, undefined, catalog)` for the
    /// header button and overflow row (`openDataTableStructure`, `CA:925-940` through
    /// `tableTargetFromActiveTab`, `App.vue:2538`): the table's own database, schema and catalog, each
    /// falling back to the tab's; `None` without a table name or a resolved connection.
    pub fn structure_request(&self, initial_tab: Option<TableInfoTab>) -> Option<StructureTabRequest> {
        let meta = self.data_tab_meta();
        let target = self.target();
        if meta.table_name.trim().is_empty() || self.connection().is_none() {
            return None;
        }
        Some(StructureTabRequest {
            connection_id: target.connection_id.clone(),
            database: if meta.database.is_empty() { target.database.clone() } else { meta.database.clone() },
            schema: meta.schema.clone().or_else(|| target.schema.clone()),
            catalog: meta.catalog.clone().or_else(|| target.catalog.clone()),
            table_name: meta.table_name.clone(),
            initial_tab,
            initial_target: None,
        })
    }

    /// The tier for this frame from the last frame's measurements; a change asks for one more
    /// frame so the row converges (`watch(tier, measure)`).
    fn update_header_tier(&mut self, cx: &mut Context<Self>) {
        // Design px (R1): measured widths over the UI scale, against the design constants.
        let s = rem_scale(cx);
        let available = f32::from(self.header.row.get().size.width) / s;
        let actions = f32::from(self.header.actions.get().size.width) / s;

        let chips = if self.header.show_info() { 4. } else { 3. };
        let content = ROW_PADDING_X * 2. + chips * (CHIP_MIN_WIDTH + ROW_GAP) + actions;
        let next = toolbar_tier(self.header.tier, available, content, self.header.condensed_at, &[None; 4]).min(2);
        if next != self.header.tier {
            if next > self.header.tier {
                self.header.condensed_at = available;
            }
            self.header.tier = next;
            cx.notify();
        }
    }

    pub(super) fn render_header(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        self.update_header_tier(cx);
        let theme = DbxTheme::get(cx);
        let compact = self.header.compact();
        let show_info = self.header.show_info();
        let meta = self.data_tab_meta().clone();
        let has_result = self.grid().is_some();
        let has_columns = self.grid().is_some_and(|grid| !grid.read(cx).result().columns.is_empty());
        // `dataTableActionsAvailable` (`CA:349`) and the per-action conditions (`CA:352-357`).
        let target = self.target();
        let table_actions =
            data_table_actions(&meta, &target.database, target.schema.as_deref(), self.connection(), has_result);
        let (show_edit, show_ddl) = (table_actions.edit, table_actions.ddl);
        let show_table_info = has_result;
        let show_toolbox = has_result;
        let view_ddl_installed = view_ddl_available(cx);

        let connection_name =
            self.connection().map(|config| config.name.trim().to_owned()).filter(|name| !name.is_empty());
        let database = self.database_display_name(cx);
        let schema_database = match meta.schema.as_deref().filter(|schema| !schema.is_empty()) {
            Some(schema) => format!("{schema}@{database}"),
            None => database,
        };
        let muted_30 = with_opacity(theme.muted, 0.3);
        let muted_50 = with_opacity(theme.muted, 0.5);

        let mut chips: Vec<AnyElement> = Vec::new();
        if let Some(name) = connection_name {
            chips.push(
                chip("data-header-connection", &theme)
                    .bg(muted_30)
                    .text_color(theme.muted_foreground)
                    .child(name)
                    .into_any_element(),
            );
        }
        chips.push(
            chip("data-header-table", &theme)
                .bg(muted_50)
                .font_weight(FontWeight::MEDIUM)
                .child(meta.table_name.clone())
                .into_any_element(),
        );
        chips.push(
            chip("data-header-database", &theme)
                .bg(muted_30)
                .text_color(theme.muted_foreground)
                .child(schema_database)
                .into_any_element(),
        );
        if show_info && !meta.columns.is_empty() {
            // `showDataColumnsChip && activeDataTabTableMeta` (`CA:2050`): the count and `tree.columns`
            // (Vue draws no icon in this chip, although the brief names `Table2`).
            chips.push(
                div()
                    .debug_selector(|| "data-header-columns".into())
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .rounded(ds(4.))
                    .border_1()
                    .border_color(theme.border)
                    .bg(muted_30)
                    .px(ds(CHIP_PADDING_X))
                    .py(ds(CHIP_PADDING_Y))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.muted_foreground)
                    .whitespace_nowrap()
                    .child(format!("{} {}", meta.columns.len(), t(cx, "tree.columns")))
                    .into_any_element(),
            );
        }

        let columns_trigger =
            self.grid().cloned().and_then(|grid| grid.update(cx, |grid, cx| grid.columns_trigger(cx)));
        let mut actions: Vec<AnyElement> = Vec::new();
        actions.extend(columns_trigger);
        for spec in info_buttons(&table_actions, has_result, self.header.tier) {
            let label = t(cx, spec.label_key);
            let element = match spec.id {
                "data-header-edit-structure" => header_button(&spec, IconName::PencilRuler, label, true, &theme)
                    .on_click(cx.listener(|this, _, _, cx| this.request_edit_structure(None, cx))),
                // View DDL is drawn disabled until the hook is installed (R3).
                "data-header-view-ddl" => header_button(&spec, IconName::FileCode, label, view_ddl_installed, &theme)
                    .when(view_ddl_installed, |button| {
                        button.on_click(cx.listener(|this, _, _, cx| this.request_view_ddl(cx)))
                    }),
                // The table-info panel is an owner scope cut: drawn disabled.
                _ => header_button(&spec, IconName::TableProperties, label, false, &theme),
            };
            actions.push(element.into_any_element());
        }
        if show_toolbox {
            let spec = HeaderButton {
                id: "data-header-toolbox",
                label_key: "tableToolbox.title",
                show_label: !compact,
                tooltip: false,
            };
            // The dropdown of `CA:2073-2103`. Generate Data (P3.7) and Export Data are not built here
            // (owner scope cut), so the menu is the minimal one: the Import Data row Vue shows.
            let trigger = self.header.toolbox_trigger.clone();
            let menu = self.overflow_menu(window, cx);
            let label = t(cx, "tableToolbox.importData");
            let title = t(cx, "tableToolbox.title");
            let tooltip = HeaderButton { tooltip: true, ..spec };
            actions.push(
                header_button(&tooltip, IconName::Toolbox, t(cx, "tableToolbox.title"), true, &theme)
                    .relative()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        let rows = toolbox_rows(title.clone(), label.clone());
                        let bounds = this.header.toolbox_trigger.get();
                        let position = gpui_kit::point(bounds.right(), bounds.bottom());
                        menu.update(cx, |menu, cx| {
                            menu.set_min_width(176.);
                            menu.set_align_end(true);
                            menu.open(position, rows, window, cx)
                        });
                    }))
                    .child(bounds_probe(&trigger))
                    .into_any_element(),
            );
        }
        if has_columns {
            // The view-options wrench (`CA:2105-2110`): the panel is the result pane's in P2.5 and
            // is not mounted for data tabs yet (parity-gaps "Data header wrench").
            actions.push(
                h_flex()
                    .id("data-header-view-options")
                    .debug_selector(|| "data-header-view-options".into())
                    .h(ds(24.))
                    .w(ds(28.))
                    .flex_shrink_0()
                    .items_center()
                    .justify_center()
                    .rounded(theme.radius_md)
                    .opacity(0.5)
                    .child(icon(IconName::Wrench, 16., theme.foreground))
                    .into_any_element(),
            );
        }
        let rows = overflow_rows(&table_actions, has_result, view_ddl_installed);
        if self.header.overflow() && (show_edit || show_ddl || show_table_info) {
            // `ToolbarOverflowMenu` (`CA:2311-2324`): a ghost icon button opening the dropdown,
            // `h-6 w-6 text-muted-foreground hover:text-foreground` with a 14 px icon.
            let (hover, hover_fg) = (theme.accent, theme.foreground);
            let trigger = self.header.overflow_trigger.clone();
            let menu = self.overflow_menu(window, cx);
            let label = t(cx, "toolbar.moreActions");
            actions.push(
                h_flex()
                    .id("data-header-overflow")
                    .debug_selector(|| "data-header-overflow".into())
                    .relative()
                    .size(ds(OVERFLOW_TRIGGER_SIZE))
                    .flex_shrink_0()
                    .items_center()
                    .justify_center()
                    .rounded(theme.radius_md)
                    .text_color(theme.muted_foreground)
                    .cursor_pointer()
                    .hover(move |style| style.bg(hover).text_color(hover_fg))
                    .tooltip(move |window, cx| Tooltip::new(label.clone()).build(window, cx))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        let items: Vec<MenuItem<HeaderMenuAction>> = rows
                            .iter()
                            .map(|(action, glyph, key, enabled)| {
                                let mut item = MenuItem::new(t(cx, key));
                                item.icon = Some(*glyph);
                                item.action = Some(*action);
                                item.disabled = !*enabled;
                                item
                            })
                            .collect();
                        // `DropdownMenuContent align="end" class="w-56"`: under the trigger, the
                        // menu's right edge on the trigger's right edge, 224 px wide.
                        let bounds = this.header.overflow_trigger.get();
                        let position = gpui_kit::point(bounds.right(), bounds.bottom());
                        menu.update(cx, |menu, cx| {
                            menu.set_min_width(OVERFLOW_MENU_WIDTH);
                            menu.set_align_end(true);
                            menu.open(position, items, window, cx)
                        });
                    }))
                    .child(bounds_probe(&trigger))
                    // The glyph takes the trigger's colour (`currentColor`), so the hover lightens it.
                    .child(
                        gpui_kit::svg()
                            .path(IconName::Ellipsis.path())
                            .size(ds(14.))
                            .flex_shrink_0()
                            .text_color(theme.muted_foreground)
                            .group_hover("data-header-overflow-group", move |style| style.text_color(hover_fg)),
                    )
                    .group("data-header-overflow-group")
                    .into_any_element(),
            );
        }

        let row_cell = self.header.row.clone();
        h_flex()
            .id("data-header")
            .debug_selector(|| "data-header".into())
            .relative()
            .w_full()
            .h(ds(DATA_HEADER_HEIGHT))
            .flex_shrink_0()
            .items_center()
            .gap(ds(ROW_GAP))
            .px(ds(ROW_PADDING_X))
            .overflow_hidden()
            .border_b_1()
            .border_color(theme.border)
            .bg(with_opacity(theme.background, 0.8))
            .text_size(ds(DATA_HEADER_TEXT_SIZE))
            .line_height(ds(16.))
            .child(canvas(move |bounds, _, _| row_cell.set(bounds), |_, _, _, _| {}).absolute().size_full())
            .children(chips)
            // `<span class="ml-auto" />`.
            .child(div().ml_auto())
            .child(
                h_flex()
                    .relative()
                    .flex_shrink_0()
                    .items_center()
                    .gap(ds(ROW_GAP))
                    .child(bounds_probe(&self.header.actions))
                    .children(actions),
            )
            .into_any_element()
    }
}

/// `QueryLoadingState` (`CA:2378-2387`) without its Stop button (parity-gaps "Data tab Stop").
pub(super) fn loading_state(theme: &DbxTheme, cx: &App) -> Stateful<Div> {
    v_flex()
        .id("table-data-loading")
        .debug_selector(|| "table-data-loading".into())
        .items_center()
        .justify_center()
        .gap(ds(12.))
        .text_size(ds(14.))
        .text_color(theme.muted_foreground)
        .child(spinner("table-data-loading-spinner", 20., theme.muted_foreground))
        .child(t(cx, "common.loading"))
}

/// The no-result state (`CA:2388-2400`): `Inbox`, `grid.dataUnavailable`, and the outline
/// Refresh button (`reloadUnavailableDataTab`). The `Mod+R` key hint line is not drawn
/// (parity-gaps "Data unavailable hint").
pub(super) fn unavailable_state(theme: &DbxTheme, cx: &mut Context<TableDataSurface>) -> Stateful<Div> {
    let hover = theme.accent;
    let refresh = h_flex()
        .id("table-data-unavailable-refresh")
        .debug_selector(|| "table-data-unavailable-refresh".into())
        .h(ds(28.))
        .px(ds(10.))
        .gap(ds(6.))
        .items_center()
        .rounded(theme.radius_md)
        .border_1()
        .border_color(theme.border)
        .bg(theme.background)
        .text_size(ds(12.))
        .text_color(theme.foreground)
        .cursor_pointer()
        .hover(move |style| style.bg(hover))
        .on_click(cx.listener(|this, _, _, cx| this.refresh(cx).detach()))
        .child(icon(IconName::RefreshCcw, 14., theme.foreground))
        .child(t(cx, "grid.refresh"));
    v_flex()
        .id("table-data-unavailable")
        .debug_selector(|| "table-data-unavailable".into())
        .items_center()
        .justify_center()
        .gap(ds(12.))
        .text_size(ds(14.))
        .text_color(theme.muted_foreground)
        .child(div().opacity(0.6).child(icon(IconName::Inbox, 32., theme.muted_foreground)))
        .child(t(cx, "grid.dataUnavailable"))
        .child(refresh)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn config(value: serde_json::Value) -> ConnectionConfig {
        serde_json::from_value(value).expect("config")
    }

    #[test]
    fn toolbox_menu_has_the_title_header_then_import_data() {
        let rows = toolbox_rows("Data Tools".into(), "Import Data".into());
        assert_eq!(rows.len(), 3);
        assert_eq!((rows[0].label.as_ref(), rows[0].disabled, rows[0].action), ("Data Tools", true, None));
        assert!(rows[1].separator);
        assert_eq!((rows[2].label.as_ref(), rows[2].action), ("Import Data", Some(HeaderMenuAction::ImportData)));
    }

    fn simple(db_type: &str) -> ConnectionConfig {
        config(json!({
            "id": "c1", "name": "Conn", "db_type": db_type, "host": "h", "port": 1, "username": "u", "password": ""
        }))
    }

    fn meta(table: &str, table_type: &str, database: &str, schema: Option<&str>) -> TableMeta {
        TableMeta {
            catalog: None,
            database: database.to_owned(),
            schema: schema.map(str::to_owned),
            table_name: table.to_owned(),
            table_type: table_type.to_owned(),
            columns: Vec::new(),
            indexes: Vec::new(),
            primary_keys: Vec::new(),
        }
    }

    fn actions(meta: &TableMeta, config: Option<&ConnectionConfig>) -> DataTableActions {
        data_table_actions(meta, "app", Some("public"), config, true)
    }

    /// `ContentArea.tableActions.spec.ts:204, :234, :246, :269, :276, :315, :326, :342, :355`.
    #[test]
    fn data_table_actions_match_vue() {
        let pg = simple("postgres");
        // :204, quoted, spaced and dotted identifiers pass through verbatim.
        let odd = data_table_actions(
            &meta("Weird \"Table\".v1", "TABLE", "My App", Some("Odd Schema")),
            "app",
            None,
            Some(&pg),
            true,
        );
        let target = odd.target.clone().unwrap();
        assert_eq!(
            (target.name.as_str(), target.database.as_str(), target.schema.as_deref()),
            ("Weird \"Table\".v1", "My App", Some("Odd Schema"))
        );
        assert!(odd.edit && odd.ddl);

        // :219, a view gets DDL only.
        for (table_type, kind) in [
            ("VIEW", NavigationType::View),
            ("MATERIALIZED VIEW", NavigationType::MaterializedView),
            ("MATERIALIZED_VIEW", NavigationType::MaterializedView),
        ] {
            let view = actions(&meta("active_users", table_type, "app", Some("public")), Some(&pg));
            assert_eq!((view.edit, view.ddl), (false, true), "{table_type}");
            assert_eq!(view.target.unwrap().kind, kind);
        }

        // :234, the target prefers the table's own database and schema over the tab's.
        let audit = actions(&meta("audit_log", "TABLE", "audit", Some("logs")), Some(&pg)).target.unwrap();
        assert_eq!((audit.database.as_str(), audit.schema.as_deref()), ("audit", Some("logs")));
        // The tab's schema stands in when the metadata has none.
        let fallback = actions(&meta("t", "TABLE", "", None), Some(&pg)).target.unwrap();
        assert_eq!((fallback.database.as_str(), fallback.schema.as_deref()), ("app", Some("public")));

        // :246, a schema-less MySQL table with the metadata's database.
        let mysql = simple("mysql");
        let orders =
            data_table_actions(&meta("orders", "TABLE", "shop_archive", None), "shop", None, Some(&mysql), true);
        let target = orders.target.unwrap();
        assert_eq!((target.database.as_str(), target.schema), ("shop_archive", None));
        assert!(orders.edit && orders.ddl);

        // :262, routines and triggers are not tables: no controls.
        for table_type in ["PROCEDURE", "FUNCTION", "TRIGGER"] {
            let other = actions(&meta("thing", table_type, "app", Some("public")), Some(&pg));
            assert_eq!((other.edit, other.ddl), (false, false), "{table_type}");
        }

        // :269, a database with neither structure editing nor DDL.
        let influx = simple("influxdb");
        let cpu = actions(&meta("cpu", "TABLE", "metrics", None), Some(&influx));
        assert_eq!((cpu.edit, cpu.ddl), (false, false));

        // :276, no table identity: no controls and no target.
        assert_eq!(actions(&meta("   ", "TABLE", "app", None), Some(&pg)), DataTableActions::default());

        // :315, an unresolved connection offers nothing.
        let orphan = actions(&meta("users", "TABLE", "app", Some("public")), None);
        assert_eq!((orphan.edit, orphan.ddl), (false, false));

        // No result yet: the same.
        let pending = data_table_actions(&meta("users", "TABLE", "app", None), "app", None, Some(&pg), false);
        assert_eq!((pending.edit, pending.ddl), (false, false));

        // :342, a generic JDBC connection follows its inferred dialect.
        let jdbc_pg = config(json!({
            "id": "j1", "name": "J", "db_type": "jdbc", "host": "h", "port": 1, "username": "u", "password": "",
            "driver_profile": "custom", "connection_string": "jdbc:postgresql://localhost:5432/app"
        }));
        let users = actions(&meta("users", "TABLE", "app", Some("public")), Some(&jdbc_pg));
        assert_eq!((users.edit, users.ddl), (true, true));

        // :355, a JDBC connection with no inferable dialect stays read-only, with the default DDL.
        let generic = config(json!({
            "id": "j2", "name": "J", "db_type": "jdbc", "host": "h", "port": 1, "username": "u", "password": "",
            "driver_profile": "acme", "connection_string": "jdbc:acme://localhost/app"
        }));
        let users = actions(&meta("users", "TABLE", "app", Some("public")), Some(&generic));
        assert_eq!((users.edit, users.ddl), (false, true));
    }

    /// `:289` the compact tier keeps the tooltip and drops the visible label; `:304` the full layout
    /// shows the labels; `:365` the narrowest tier moves the buttons into the overflow menu.
    #[test]
    fn compact_tier_keeps_tooltip() {
        let pg = simple("postgres");
        let table = actions(&meta("users", "TABLE", "app", Some("public")), Some(&pg));
        let full = info_buttons(&table, true, 0);
        let ids: Vec<_> = full.iter().map(|button| button.id).collect();
        assert_eq!(ids, ["data-header-edit-structure", "data-header-view-ddl", "data-header-table-info"]);
        assert!(full.iter().all(|button| button.show_label), "labels in the full layout");
        assert_eq!(full.iter().map(|button| button.tooltip).collect::<Vec<_>>(), [true, true, false]);

        let compact = info_buttons(&table, true, 1);
        assert!(compact.iter().all(|button| !button.show_label), "no visible text when compact");
        assert!(compact.iter().all(|button| button.tooltip), "the title stays, Table Info gains one");
    }

    /// A2 #2 (`APP:2456`, `tab.tableMeta?.catalog || tab.catalog`): View DDL falls back to the tab's
    /// catalog, as Edit Structure does; the metadata's own catalog wins when it has one.
    #[test]
    fn view_ddl_request_falls_back_to_tab_catalog() {
        let pg = simple("postgres");
        let target = |catalog: Option<&str>| {
            let mut meta = meta("orders", "TABLE", "app", Some("sales"));
            meta.catalog = catalog.map(str::to_owned);
            actions(&meta, Some(&pg)).target.expect("a target")
        };
        let request = view_ddl_request("c1", target(None), Some("cat"));
        assert_eq!(request.catalog.as_deref(), Some("cat"));
        assert_eq!(
            (request.connection_id.as_str(), request.database.as_str(), request.schema.as_deref()),
            ("c1", "app", Some("sales"))
        );
        assert_eq!((request.name.as_str(), request.object_type.as_str()), ("orders", "TABLE"));
        assert_eq!(view_ddl_request("c1", target(Some("")), Some("cat")).catalog.as_deref(), Some("cat"), "`||`");
        assert_eq!(view_ddl_request("c1", target(Some("own")), Some("cat")).catalog.as_deref(), Some("own"));
        assert_eq!(view_ddl_request("c1", target(None), None).catalog, None);
    }

    /// A2 #3 (`DG:10747-10750`): the grid shortcut opens the tab's own database with the metadata's
    /// schema and catalog, no tab fallback once the columns loaded; before that `tableMetaForDataTab`
    /// takes the tab's schema (`tableDataTabMeta.ts:38`). The header button keeps its own target.
    #[test]
    fn grid_shortcut_target_matches_dg_10747() {
        let mut loaded = meta("orders", "TABLE", "archive", None);
        loaded.columns = vec![serde_json::from_value(json!({
            "name": "id", "data_type": "int", "is_nullable": false, "column_default": null,
            "is_primary_key": true, "extra": null, "comment": null, "numeric_precision": null,
            "numeric_scale": null, "character_maximum_length": null,
        }))
        .expect("column")];
        loaded.catalog = Some("cat".into());
        let request =
            grid_shortcut_structure_request(&loaded, "c1", "main", Some("public"), Some(TableInfoTab::Indexes))
                .expect("a request");
        assert_eq!(request.database, "main", "`props.database` is the tab's database");
        assert_eq!(request.schema, None, "`props.tableMeta.schema`, no tab fallback");
        assert_eq!(request.catalog.as_deref(), Some("cat"));
        assert_eq!(request.initial_tab, Some(TableInfoTab::Indexes));
        assert_eq!(request.table_name, "orders");

        let pending = meta("orders", "TABLE", "archive", None);
        let request = grid_shortcut_structure_request(&pending, "c1", "main", Some("public"), None).expect("a request");
        assert_eq!(request.schema.as_deref(), Some("public"), "no columns yet: the tab's schema");
        assert!(grid_shortcut_structure_request(&pending, "c1", "", Some("public"), None).is_none());
        assert!(grid_shortcut_structure_request(&meta(" ", "TABLE", "a", None), "c1", "main", None, None).is_none());
    }

    #[test]
    fn data_header_buttons_move_to_overflow_at_tier_2() {
        let pg = simple("postgres");
        let table = actions(&meta("users", "TABLE", "app", Some("public")), Some(&pg));
        assert!(info_buttons(&table, true, 2).is_empty());
        // Edit Structure, View DDL (disabled while no hook is installed, R3), Table Info (disabled).
        let rows = overflow_rows(&table, true, false);
        let shape: Vec<_> = rows.iter().map(|(action, _, _, enabled)| (*action, *enabled)).collect();
        assert_eq!(
            shape,
            [
                (HeaderMenuAction::EditStructure, true),
                (HeaderMenuAction::ViewDdl, false),
                (HeaderMenuAction::TableInfo, false)
            ]
        );
        assert!(overflow_rows(&table, true, true)[1].3, "View DDL is enabled with the hook");
        // A view has no Edit Structure row.
        let view = actions(&meta("v", "VIEW", "app", Some("public")), Some(&pg));
        assert_eq!(overflow_rows(&view, true, true).first().map(|row| row.0), Some(HeaderMenuAction::ViewDdl));
    }
}
