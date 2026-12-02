//! The header menus of the result grid as data (`lib/dataGrid/dataGridContextMenu.ts`, "CM"):
//! the sort dropdown (`createDataGridSortMenuItems`, `CM:215-228`), the compact column actions
//! (`createDataGridCompactColumnActionItems`, `CM:231-245`) and the column context menu
//! (`createDataGridColumnContextMenuItems`, `CM:73-120`) plus the groups `DataGrid.vue`
//! appends to it for a header right-click (`DG:11298-11470`).
//!
//! The builders follow Vue exactly (`tests/grid_parity.rs` replays them); the controls whose
//! feature belongs to a later plan are switched off afterwards by [`gate_later_plans`] (R5).

use gpui_kit::{App, SharedString};

use crate::i18n::{t, t_args};
use crate::icons::IconName;
use crate::widgets::context_menu::MenuItem;

use super::edit::row_actions::InsertPosition;
use super::filter::rules::FilterMode;
use super::sort::{SortDir, SortMode, SortState};

/// What a header menu row does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GridMenuAction {
    SortLocal(SortDir),
    SortDatabase(SortDir),
    ClearSort,
    Formatter,
    ClearFormatter,
    LocalFilter,
    ServerFilter,
    CopyColumnName,
    CopyColumnNames,
    ColumnDetails,
    CopyAlterSql,
    FreezeToColumn,
    FreezeSelected,
    Unfreeze,
    /// The filter submenu parent (`createDataGridFilterSubmenu`); it has children and no action.
    Filter,
    /// One mode of the cell Filter submenu (`applyContextFilter(mode)`, P2.6 Task 8).
    FilterBy(FilterMode),
    /// Clear Filter of the cell Filter submenu (`clearContextFilter`).
    ClearFilter,
    ClearSelection,
    /// `gridSnapshot.open*` (`openGridSnapshot`).
    Snapshot,
    /// One export of the Export submenu (its i18n key).
    Export(&'static str),
    Refresh,
    /// `setSelectionNull` (P2.6 Task 5).
    SetNull,
    /// `openBulkEditDialog` (R7: disabled).
    BulkEdit,
    /// The Generate Value submenu (R7: disabled).
    GenerateValue,
    /// `openContextCellDetailDialog` (R7: disabled).
    CellDetails,
    /// `openContextRowDetailDialog` (R7: disabled).
    RowDetails,
    /// `openContextTranspose` (R7: disabled).
    Transpose,
    /// "Configure Data Extractors…" (P2.5 R4: disabled).
    ConfigureExtractors,
    /// The checked default-format row of the Copy submenu (`copyWithPreference(preference)`).
    CopyDefault,
    /// One-off copy as an extractor (`copyWithExtractor(extractor)`), not saved as the default.
    CopyAs(&'static str),
    /// The SQL INSERT rows with / without primary keys (`sqlInsertExtractorOptions`).
    CopySqlInsert {
        exclude_primary_keys: bool,
    },
    /// `copyCell`.
    CopyCell,
    /// `copyRow`: the targeted rows as JSON.
    CopyRowsJson,
    /// `copyAll`: every shown row as TSV.
    CopyAll,
    /// `openCopyAllColumnNamesDialog`.
    CopyColumnNamesDialog,
    /// Clone as New Row(s).
    CloneRows,
    /// Restore Row(s).
    RestoreRows,
    /// Delete Row(s).
    DeleteRows,
    /// The Add Row menu: Insert Multiple Rows…
    InsertMultiple,
    /// The Add Row menu: the position radio.
    InsertAt(InsertPosition),
    /// `Mod+V` (a shortcut; Vue's menus have no Paste row).
    Paste,
}

/// One menu row: `key` is its i18n key (`grid.*`), `count` fills `{count}` when set.
#[derive(Clone, Debug, PartialEq)]
pub struct GridMenuEntry {
    pub key: &'static str,
    pub icon: Option<IconName>,
    pub action: Option<GridMenuAction>,
    pub enabled: bool,
    /// `checked` (the dropdowns highlight the row; no check mark is drawn).
    pub selected: bool,
    pub separator_before: bool,
    pub count: Option<usize>,
    pub shortcut: Option<&'static str>,
    pub children: Vec<GridMenuEntry>,
    /// `variant: "destructive"`.
    pub destructive: bool,
    /// A copy-format row: its label is the extractor's own text (`copyPreferenceLabel`), not an
    /// i18n key.
    pub extractor: Option<&'static str>,
}

impl GridMenuEntry {
    pub(crate) fn new(key: &'static str, icon: Option<IconName>, action: GridMenuAction) -> Self {
        Self {
            key,
            icon,
            action: Some(action),
            enabled: true,
            selected: false,
            separator_before: false,
            count: None,
            shortcut: None,
            children: Vec::new(),
            destructive: false,
            extractor: None,
        }
    }

    fn destructive(mut self) -> Self {
        self.destructive = true;
        self
    }

    fn extractor(mut self, extractor: &'static str) -> Self {
        self.extractor = Some(extractor);
        self
    }

    pub(crate) fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    pub(crate) fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    pub(crate) fn separated(mut self, separator_before: bool) -> Self {
        self.separator_before = separator_before;
        self
    }

    /// The row's text.
    pub fn label(&self, cx: &App) -> SharedString {
        if let Some(extractor) = self.extractor {
            return super::data_grid::copy_preference_label(extractor, &super::current_grid_settings(cx), cx);
        }
        match self.count {
            Some(count) => t_args(cx, self.key, &[("count", &count.to_string())]),
            None => t(cx, self.key),
        }
    }
}

/// `createDataGridSortMenuItems` (`CM:215-228`) for result column `col`. `db_sort_supported` is
/// `databaseSortSupportedForDatabase` (every type but Cassandra).
pub fn sort_menu(sort: &SortState, col: usize, db_sort_supported: bool) -> Vec<GridMenuEntry> {
    let sorted = sort.is_sorted(col);
    let is = |direction: SortDir, mode: SortMode| sorted && sort.direction == Some(direction) && sort.mode == mode;
    let mut items = Vec::new();
    if db_sort_supported {
        items.push(
            GridMenuEntry::new(
                "grid.sortDatabaseAscending",
                Some(IconName::Database),
                GridMenuAction::SortDatabase(SortDir::Asc),
            )
            .selected(is(SortDir::Asc, SortMode::Database)),
        );
        items.push(
            GridMenuEntry::new(
                "grid.sortDatabaseDescending",
                Some(IconName::Database),
                GridMenuAction::SortDatabase(SortDir::Desc),
            )
            .selected(is(SortDir::Desc, SortMode::Database)),
        );
    }
    items.push(
        GridMenuEntry::new(
            "grid.sortCurrentPageAscending",
            Some(IconName::ArrowUp),
            GridMenuAction::SortLocal(SortDir::Asc),
        )
        .selected(is(SortDir::Asc, SortMode::Local))
        .separated(db_sort_supported),
    );
    items.push(
        GridMenuEntry::new(
            "grid.sortCurrentPageDescending",
            Some(IconName::ArrowDown),
            GridMenuAction::SortLocal(SortDir::Desc),
        )
        .selected(is(SortDir::Desc, SortMode::Local)),
    );
    items.push(
        GridMenuEntry::new("grid.clearSort", Some(IconName::Eraser), GridMenuAction::ClearSort)
            .enabled(sorted)
            .separated(true),
    );
    items
}

/// `createDataGridCompactColumnActionItems` (`CM:231-245`): the chevron menu.
pub fn compact_column_menu(
    formatter_available: bool,
    formatter_active: bool,
    server_filter: bool,
) -> Vec<GridMenuEntry> {
    let mut items = vec![
        GridMenuEntry::new("grid.columnFormatter", Some(IconName::CodeXml), GridMenuAction::Formatter)
            .enabled(formatter_available)
            .selected(formatter_active),
        GridMenuEntry::new("grid.localFilter", Some(IconName::Funnel), GridMenuAction::LocalFilter),
    ];
    if server_filter {
        items.push(GridMenuEntry::new(
            "grid.databaseValueFilter",
            Some(IconName::Database),
            GridMenuAction::ServerFilter,
        ));
    }
    items.push(
        GridMenuEntry::new("grid.clearFormatter", Some(IconName::Eraser), GridMenuAction::ClearFormatter)
            .enabled(formatter_active)
            .separated(true),
    );
    items
}

/// `createDataGridFilterSubmenu` (`CM:46-71`, labels `DG:11150-11168`): the cell Filter submenu.
/// The parent has no action; the rows apply a mode to the cell the menu opened on.
pub fn filter_submenu() -> GridMenuEntry {
    let row = |key: &'static str, mode: FilterMode| GridMenuEntry::new(key, None, GridMenuAction::FilterBy(mode));
    let mut menu = GridMenuEntry::new("grid.filter", Some(IconName::Funnel), GridMenuAction::Filter);
    menu.action = None;
    menu.children = vec![
        row("grid.filterByValue", FilterMode::Equals),
        row("grid.filterExcludeValue", FilterMode::NotEquals),
        row("grid.filterLike", FilterMode::Like),
        row("grid.filterNotLike", FilterMode::NotLike),
        row("grid.filterLessThan", FilterMode::LessThan),
        row("grid.filterGreaterThan", FilterMode::GreaterThan),
        row("grid.filterIsNull", FilterMode::IsNull).separated(true),
        row("grid.filterIsNotNull", FilterMode::IsNotNull),
        GridMenuEntry::new("grid.clearFilter", None, GridMenuAction::ClearFilter).separated(true),
    ];
    menu
}

/// The options of `createDataGridColumnContextMenuItems` (`CM:73-88`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HeaderMenuContext {
    /// `headerColumn`: the menu opened on a column header.
    pub header_column: bool,
    /// `contextColumn`: the menu opened on a body cell of a column.
    pub context_column: bool,
    pub can_copy_alter_sql: bool,
    pub can_filter: bool,
    pub has_sort: bool,
    pub sort_mode: SortMode,
    /// `databaseSortEnabled` (`undefined` counts as enabled).
    pub database_sort_enabled: bool,
    pub frozen_count: usize,
    /// `contextVisibleColIdx`.
    pub context_visible_col: Option<usize>,
    pub has_column_selection: bool,
    /// `selectedColumnNamesForCopy.length`: above 1, Copy Column Name copies the selection.
    pub selected_column_names: usize,
}

/// `createDataGridColumnContextMenuItems` (`CM:73-120`). A Vue separator item becomes
/// `separator_before` on the next row.
pub fn header_context_menu(ctx: &HeaderMenuContext) -> Vec<GridMenuEntry> {
    let mut items: Vec<GridMenuEntry> = Vec::new();
    let mut separator = false;
    let push = |items: &mut Vec<GridMenuEntry>, separator: &mut bool, entry: GridMenuEntry| {
        let separated = std::mem::take(separator);
        items.push(entry.separated(separated));
    };
    if ctx.header_column {
        let mut copy_name =
            GridMenuEntry::new("grid.copyColumnName", Some(IconName::Copy), GridMenuAction::CopyColumnName);
        if ctx.selected_column_names > 1 {
            copy_name.key = "grid.copyColumnNamesSelected";
            copy_name.count = Some(ctx.selected_column_names);
        }
        push(&mut items, &mut separator, copy_name);
        push(
            &mut items,
            &mut separator,
            GridMenuEntry::new("grid.copyColumnNames", Some(IconName::Copy), GridMenuAction::CopyColumnNames),
        );
        push(
            &mut items,
            &mut separator,
            GridMenuEntry::new(
                "grid.openColumnDetailsDialog",
                Some(IconName::TableProperties),
                GridMenuAction::ColumnDetails,
            ),
        );
        if ctx.can_copy_alter_sql {
            push(
                &mut items,
                &mut separator,
                GridMenuEntry::new("grid.copyAlterColumnSql", Some(IconName::Copy), GridMenuAction::CopyAlterSql),
            );
        }
    }
    if !ctx.context_column && !ctx.header_column {
        return items;
    }
    if ctx.context_column {
        if ctx.database_sort_enabled {
            push(
                &mut items,
                &mut separator,
                GridMenuEntry::new(
                    "grid.sortDatabaseAscending",
                    Some(IconName::Database),
                    GridMenuAction::SortDatabase(SortDir::Asc),
                ),
            );
            push(
                &mut items,
                &mut separator,
                GridMenuEntry::new(
                    "grid.sortDatabaseDescending",
                    Some(IconName::Database),
                    GridMenuAction::SortDatabase(SortDir::Desc),
                ),
            );
            separator = true;
        }
        push(
            &mut items,
            &mut separator,
            GridMenuEntry::new(
                "grid.sortCurrentPageAscending",
                Some(IconName::ArrowUp),
                GridMenuAction::SortLocal(SortDir::Asc),
            ),
        );
        push(
            &mut items,
            &mut separator,
            GridMenuEntry::new(
                "grid.sortCurrentPageDescending",
                Some(IconName::ArrowDown),
                GridMenuAction::SortLocal(SortDir::Desc),
            ),
        );
        if ctx.has_sort {
            push(
                &mut items,
                &mut separator,
                GridMenuEntry::new("grid.clearSort", Some(IconName::Eraser), GridMenuAction::ClearSort),
            );
        }
        if ctx.can_filter {
            separator = true;
            push(&mut items, &mut separator, filter_submenu());
        }
    }
    if ctx.context_visible_col.is_some() {
        separator = true;
        if ctx.frozen_count > 0 {
            push(
                &mut items,
                &mut separator,
                GridMenuEntry::new("grid.unfreezeColumns", None, GridMenuAction::Unfreeze),
            );
        }
        if ctx.has_column_selection {
            push(
                &mut items,
                &mut separator,
                GridMenuEntry::new("grid.freezeSelectedColumns", None, GridMenuAction::FreezeSelected),
            );
        }
        push(
            &mut items,
            &mut separator,
            GridMenuEntry::new("grid.freezeToColumn", None, GridMenuAction::FreezeToColumn),
        );
    }
    items
}

/// The rest of `gridContextMenuItems` for a header right-click (`DG:11298-11470`): the column
/// group, then `createDataGridCellContextMenuItems` with no cell (only Clear Selection), the grid
/// snapshot of the selected columns, the Export submenu (`exportSubmenu`, `DG:11253-11295`) and
/// Refresh. Read-only results add no row items.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HeaderGridMenu {
    pub column: HeaderMenuContext,
    /// `hasCellSelection`.
    pub has_cell_selection: bool,
    /// `props.context === "results" && (exportSql || sql).trim()`.
    pub results_with_sql: bool,
    /// `isMultiRow`.
    pub multi_row: bool,
    /// `props.editable`.
    pub editable: bool,
    /// `selectionHasEditableCells()`.
    pub has_editable_selection: bool,
    /// `contextCell`: the menu opened on a body cell (`onCellContext`).
    pub cell: bool,
    /// The Copy submenu row (`copySubmenu()`); body cells only.
    pub copy: Option<GridMenuEntry>,
    /// `createDataGridRowContextMenuItems`, empty without an editable row under the pointer.
    pub rows: Vec<GridMenuEntry>,
    /// The row group ends with a separator even when it has no rows (`CM:177`).
    pub rows_trailing_separator: bool,
}

/// The options of `createDataGridCellContextMenuItems` (`CM:122-139`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CellMenu {
    pub has_cell: bool,
    pub has_column: bool,
    pub header_column: bool,
    pub editable: bool,
    pub has_cell_selection: bool,
    pub has_editable_selection: bool,
}

/// `createDataGridCellContextMenuItems` (`CM:122-160`, labels and icons from `DG:11346-11431`).
/// The copy submenu, the binary import / download items and the foreign-key jump are Task 7 and
/// later plans; they are not listed here.
pub fn cell_menu_items(menu: &CellMenu) -> Vec<GridMenuEntry> {
    cell_menu_items_with(menu, None)
}

/// [`cell_menu_items`] with the Copy submenu (`copySubmenu`) that `createDataGridCellContextMenuItems`
/// places after the details group, unless the menu opened on a header (`CM:151`).
pub fn cell_menu_items_with(menu: &CellMenu, copy: Option<GridMenuEntry>) -> Vec<GridMenuEntry> {
    let mut items: Vec<GridMenuEntry> = Vec::new();
    let mut separator = false;
    let push = |items: &mut Vec<GridMenuEntry>, separator: &mut bool, entry: GridMenuEntry| {
        let separated = std::mem::take(separator);
        items.push(entry.separated(separated));
    };
    if menu.has_cell {
        if menu.has_column {
            push(
                &mut items,
                &mut separator,
                GridMenuEntry::new(
                    "grid.openCellDetailsDialog",
                    Some(IconName::Maximize2),
                    GridMenuAction::CellDetails,
                ),
            );
            push(
                &mut items,
                &mut separator,
                GridMenuEntry::new(
                    "grid.openColumnDetailsDialog",
                    Some(IconName::TableProperties),
                    GridMenuAction::ColumnDetails,
                ),
            );
        }
        push(
            &mut items,
            &mut separator,
            GridMenuEntry::new("grid.openRowDetailsDialog", Some(IconName::ListTree), GridMenuAction::RowDetails),
        );
        separator = true;
    }
    if !menu.header_column {
        if let Some(copy) = copy {
            push(&mut items, &mut separator, copy);
        }
    }
    if menu.editable && menu.has_cell_selection {
        if !menu.header_column {
            push(
                &mut items,
                &mut separator,
                GridMenuEntry::new("grid.setNull", Some(IconName::X), GridMenuAction::SetNull)
                    .enabled(menu.has_editable_selection),
            );
        }
        push(
            &mut items,
            &mut separator,
            GridMenuEntry::new("grid.bulkEditSelection", Some(IconName::Pencil), GridMenuAction::BulkEdit)
                .enabled(menu.has_editable_selection),
        );
        push(
            &mut items,
            &mut separator,
            GridMenuEntry::new("grid.generateValue", Some(IconName::WandSparkles), GridMenuAction::GenerateValue)
                .enabled(menu.has_editable_selection),
        );
    }
    if menu.has_cell {
        push(
            &mut items,
            &mut separator,
            GridMenuEntry::new("grid.transpose", Some(IconName::Rows3), GridMenuAction::Transpose),
        );
    }
    if menu.has_cell_selection {
        push(
            &mut items,
            &mut separator,
            GridMenuEntry::new("grid.clearSelection", Some(IconName::SquareDashed), GridMenuAction::ClearSelection),
        );
    }
    items
}

pub fn header_grid_menu(menu: &HeaderGridMenu) -> Vec<GridMenuEntry> {
    let mut items = header_context_menu(&menu.column);
    items.extend(cell_menu_items_with(
        &CellMenu {
            has_cell: menu.cell,
            has_column: menu.cell,
            header_column: menu.column.header_column,
            editable: menu.editable,
            has_cell_selection: menu.has_cell_selection,
            has_editable_selection: menu.has_editable_selection,
        },
        menu.copy.clone(),
    ));
    // `gridSnapshotContext === "cells"`: a body cell with a cell selection.
    if menu.cell && menu.has_cell_selection {
        items.push(
            GridMenuEntry::new("gridSnapshot.open", Some(IconName::Camera), GridMenuAction::Snapshot).separated(true),
        );
    }
    // `gridSnapshotContext`: a header with a column selection is "columns".
    if menu.column.header_column && menu.column.has_column_selection {
        items.push(
            GridMenuEntry::new("gridSnapshot.openColumns", Some(IconName::Camera), GridMenuAction::Snapshot)
                .separated(true),
        );
    }
    // The row group (`DG:11442`): Clone / Restore / Delete between two separators.
    items.extend(menu.rows.iter().cloned());
    let export = |key: &'static str| GridMenuEntry::new(key, None, GridMenuAction::Export(key));
    let mut children = vec![
        export("grid.exportCsv"),
        export("grid.exportXlsx"),
        export("grid.exportJson"),
        export("grid.exportMarkdown"),
        export("grid.exportSql"),
        export("grid.exportTxt"),
    ];
    if menu.results_with_sql {
        children.insert(2, export("grid.exportXlsxWithSql"));
    }
    if menu.multi_row {
        children.push(export("grid.exportSelectedRowsCsv").separated(true));
        children.push(export("grid.exportSelectedRowsXlsx"));
        if menu.results_with_sql {
            children.push(export("grid.exportSelectedRowsXlsxWithSql"));
        }
        for key in [
            "grid.exportSelectedRowsJson",
            "grid.exportSelectedRowsMarkdown",
            "grid.exportSelectedRowsSql",
            "grid.exportSelectedRowsTxt",
        ] {
            children.push(export(key));
        }
    }
    let mut export_menu =
        GridMenuEntry::new("grid.export", Some(IconName::Upload), GridMenuAction::Export("grid.export"));
    export_menu.action = None;
    export_menu.children = children;
    export_menu.separator_before = menu.rows_trailing_separator;
    items.push(export_menu);
    let mut refresh =
        GridMenuEntry::new("grid.refresh", Some(IconName::RefreshCw), GridMenuAction::Refresh).separated(true);
    refresh.shortcut = Some("Mod+R");
    items.push(refresh);
    items
}

/// `DATA_GRID_COPY_EXTRACTOR_IDS` in the order the Copy submenu lists them.
pub use super::copy::EXTRACTOR_IDS;

/// What the Copy submenu depends on (`copySubmenu`, `DG:11224-11251`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CopyMenuContext {
    /// `contextColumn`: the menu opened on a body cell, which adds Copy Cell.
    pub context_column: bool,
    /// `copyRowCount`: the rows Copy Row(s) would take.
    pub row_count: usize,
    /// `selectedCopyPreference`: `smart` or an extractor id.
    pub preference: String,
    /// `dataGridExtractorOptions.sql.excludePrimaryKeysFromInsert`.
    pub exclude_primary_keys: bool,
    /// The default-format row is not disabled.
    pub default_enabled: bool,
    /// The extractors `canCopyWithExtractor` allows.
    pub enabled: Vec<&'static str>,
}

/// `DataGridExtractorDescriptor.separatorBefore`.
fn extractor_separator_before(extractor: &str) -> bool {
    matches!(extractor, "json" | "sql-in-list" | "markdown")
}

/// The rows of the Copy submenu in Vue's order (`copySubmenu`): Configure Data Extractors… (off),
/// the default format (checked), a separator, Copy Cell (on a cell) and Copy Row(s), a separator,
/// the one-off formats (`buildExtractorContextItems`), a separator, Copy All and Copy Column Names.
pub fn copy_submenu(ctx: &CopyMenuContext) -> Vec<GridMenuEntry> {
    let on = |id: &str| ctx.enabled.contains(&id);
    let mut items = vec![GridMenuEntry::new(
        "grid.copyExtractorConfigure",
        Some(IconName::Settings2),
        GridMenuAction::ConfigureExtractors,
    )
    .enabled(false)];
    let preference: &'static str = if ctx.preference == "smart" {
        "smart"
    } else {
        EXTRACTOR_IDS.iter().copied().find(|id| *id == ctx.preference).unwrap_or("smart")
    };
    items.push(
        GridMenuEntry::new(preference, None, GridMenuAction::CopyDefault)
            .extractor(preference)
            .selected(true)
            .enabled(ctx.default_enabled),
    );
    let mut first = true;
    let mut push = |items: &mut Vec<GridMenuEntry>, entry: GridMenuEntry, separated: bool| {
        items.push(entry.separated(separated && std::mem::take(&mut first)));
    };
    if ctx.context_column {
        push(&mut items, GridMenuEntry::new("grid.copyCell", None, GridMenuAction::CopyCell), true);
    }
    let mut row = GridMenuEntry::new("grid.copyRow", None, GridMenuAction::CopyRowsJson).enabled(ctx.row_count > 0);
    if ctx.row_count > 1 {
        row.key = "grid.copyRows";
        row.count = Some(ctx.row_count);
    }
    push(&mut items, row, true);

    let mut extractors: Vec<GridMenuEntry> = Vec::new();
    let mut separator_pending = false;
    for id in EXTRACTOR_IDS {
        if id == "raw" && !on(id) {
            continue;
        }
        if extractor_separator_before(id) {
            separator_pending = !extractors.is_empty();
        }
        let selected = id == ctx.preference;
        let mut rows: Vec<GridMenuEntry> = Vec::new();
        if id == "sql-inserts" {
            for exclude in [false, true] {
                if selected && ctx.exclude_primary_keys == exclude {
                    continue;
                }
                let key = if exclude {
                    "grid.copyExtractorSqlInsertsWithoutPrimaryKeys"
                } else {
                    "grid.copyExtractorSqlInsertsWithPrimaryKeys"
                };
                rows.push(
                    GridMenuEntry::new(key, None, GridMenuAction::CopySqlInsert { exclude_primary_keys: exclude })
                        .enabled(on(id)),
                );
            }
        } else if !selected {
            rows.push(GridMenuEntry::new(id, None, GridMenuAction::CopyAs(id)).extractor(id).enabled(on(id)));
        }
        if rows.is_empty() {
            continue;
        }
        if separator_pending {
            rows[0].separator_before = true;
            separator_pending = false;
        }
        extractors.extend(rows);
    }
    if let Some(first_extractor) = extractors.first_mut() {
        first_extractor.separator_before = true;
    }
    items.extend(extractors);
    items.push(GridMenuEntry::new("grid.copyAll", None, GridMenuAction::CopyAll).separated(true));
    items.push(GridMenuEntry::new("grid.copyColumnNames", None, GridMenuAction::CopyColumnNamesDialog));
    items
}

/// The Copy row itself, with its submenu (`{ label: t("grid.copy"), icon: Copy, children }`).
pub fn copy_menu_entry(ctx: &CopyMenuContext) -> GridMenuEntry {
    let mut entry = GridMenuEntry::new("grid.copy", Some(IconName::Copy), GridMenuAction::CopyAll);
    entry.action = None;
    entry.children = copy_submenu(ctx);
    entry
}

/// `createDataGridRowContextMenuItems` (`CM:162-179`) without its trailing separator (the next
/// group draws it): Clone as New Row(s), then Restore (a deleted row) or Delete Row(s).
pub fn row_menu(
    editable: bool,
    has_row: bool,
    can_clone: bool,
    deleted: bool,
    can_delete: bool,
    count: usize,
) -> Vec<GridMenuEntry> {
    if !editable || !has_row {
        return Vec::new();
    }
    let many = count > 1;
    let labelled = |single: &'static str, plural: &'static str, icon, action| {
        let mut entry = GridMenuEntry::new(if many { plural } else { single }, Some(icon), action);
        if many {
            entry.count = Some(count);
        }
        entry
    };
    let mut items = Vec::new();
    if can_clone {
        items.push(labelled("grid.cloneRow", "grid.cloneRows", IconName::CopyPlus, GridMenuAction::CloneRows));
    }
    if deleted {
        items.push(labelled("grid.restoreRow", "grid.restoreRows", IconName::Undo2, GridMenuAction::RestoreRows));
    } else if can_delete {
        items.push(
            labelled("grid.deleteRow", "grid.deleteRows", IconName::Trash2, GridMenuAction::DeleteRows).destructive(),
        );
    }
    if let Some(first) = items.first_mut() {
        first.separator_before = true;
    }
    items
}

/// R5 and the plan boundaries: the rows whose feature is a later plan's stay where Vue shows them,
/// disabled. The value filters and the cell Filter submenu work (P2.6 Task 8); the formatters stay later; Column Details is the Task 9
/// panel (`column_details` = whether it exists); the grid snapshot is later. The Export submenu runs (P2.6 Task 9). Database
/// sort works (P2.6 Task 3): the grid emits `SortDatabase` and its owner re-runs the statement.
pub fn gate_later_plans(items: &mut [GridMenuEntry], column_details: bool) {
    for item in items.iter_mut() {
        let later = match item.action {
            Some(
                GridMenuAction::Formatter
                | GridMenuAction::ClearFormatter
                | GridMenuAction::CopyAlterSql
                | GridMenuAction::Snapshot
                // R7: shown where Tauri shows them, disabled.
                | GridMenuAction::BulkEdit
                | GridMenuAction::GenerateValue
                | GridMenuAction::CellDetails
                | GridMenuAction::RowDetails
                | GridMenuAction::Transpose,
            ) => true,
            Some(GridMenuAction::ColumnDetails) => !column_details,
            _ => false,
        };
        if later {
            item.enabled = false;
        }
        gate_later_plans(&mut item.children, column_details);
    }
}

/// The context-menu rows (`CustomContextMenu` items) of `entries`.
pub fn to_menu_items(entries: &[GridMenuEntry], cx: &App) -> Vec<MenuItem<GridMenuAction>> {
    let mut items = Vec::new();
    for entry in entries {
        if entry.separator_before {
            items.push(MenuItem::separator());
        }
        let mut item = MenuItem::new(entry.label(cx));
        item.icon = entry.icon;
        item.action = entry.action;
        item.disabled = !entry.enabled;
        item.checked = entry.selected;
        item.destructive = entry.destructive;
        item.shortcut = entry.shortcut.map(str::to_owned);
        item.children = to_menu_items(&entry.children, cx);
        items.push(item);
    }
    items
}

/// A flat description of `entries` for the parity replay: `"sep"` for a separator, else
/// `key|icon|enabled|selected`.
pub fn describe(entries: &[GridMenuEntry]) -> Vec<String> {
    let mut out = Vec::new();
    for entry in entries {
        if entry.separator_before {
            out.push("sep".to_owned());
        }
        let icon = entry.icon.map_or("-".to_owned(), |icon| format!("{icon:?}"));
        out.push(format!("{}|{}|{}|{}", entry.key, icon, entry.enabled, entry.selected));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(entries: &[GridMenuEntry]) -> Vec<String> {
        describe(entries).into_iter().map(|row| row.split('|').next().unwrap_or_default().to_owned()).collect()
    }

    #[test]
    fn sort_menu_matches_vue() {
        let unsorted = SortState::default();
        assert_eq!(
            keys(&sort_menu(&unsorted, 1, true)),
            [
                "grid.sortDatabaseAscending",
                "grid.sortDatabaseDescending",
                "sep",
                "grid.sortCurrentPageAscending",
                "grid.sortCurrentPageDescending",
                "sep",
                "grid.clearSort"
            ]
        );
        let items = sort_menu(&unsorted, 1, false);
        assert_eq!(
            keys(&items),
            ["grid.sortCurrentPageAscending", "grid.sortCurrentPageDescending", "sep", "grid.clearSort"]
        );
        assert!(!items[2].enabled, "Clear Sort needs a sort on this column");
        let sorted = SortState::sorted(1, SortDir::Desc, SortMode::Local);
        let items = sort_menu(&sorted, 1, true);
        assert_eq!(items.iter().map(|i| i.selected).collect::<Vec<_>>(), [false, false, false, true, false]);
        assert!(items[4].enabled);
        assert!(sort_menu(&sorted, 0, true).iter().all(|i| !i.selected));
    }

    #[test]
    fn compact_menu_matches_vue() {
        let items = compact_column_menu(false, false, false);
        assert_eq!(keys(&items), ["grid.columnFormatter", "grid.localFilter", "sep", "grid.clearFormatter"]);
        assert_eq!(items.iter().map(|i| i.enabled).collect::<Vec<_>>(), [false, true, false]);
        let items = compact_column_menu(true, true, true);
        assert_eq!(keys(&items)[2], "grid.databaseValueFilter");
        assert!(items[0].selected && items[3].enabled);
    }

    #[test]
    fn header_menu_matches_vue() {
        // A header right-click in `DataGrid.vue`: `contextColumn` is null (no cell), so no sort rows.
        let mut ctx = HeaderMenuContext {
            header_column: true,
            database_sort_enabled: true,
            context_visible_col: Some(1),
            ..HeaderMenuContext::default()
        };
        assert_eq!(
            keys(&header_context_menu(&ctx)),
            [
                "grid.copyColumnName",
                "grid.copyColumnNames",
                "grid.openColumnDetailsDialog",
                "sep",
                "grid.freezeToColumn"
            ]
        );
        ctx.frozen_count = 2;
        ctx.has_column_selection = true;
        ctx.selected_column_names = 2;
        let items = header_context_menu(&ctx);
        assert_eq!(items[0].key, "grid.copyColumnNamesSelected");
        assert_eq!(
            &keys(&items)[3..],
            ["sep", "grid.unfreezeColumns", "grid.freezeSelectedColumns", "grid.freezeToColumn"]
        );
        // The cell variant (`contextColumn`) carries the sort rows.
        ctx.context_column = true;
        ctx.has_sort = true;
        assert!(keys(&header_context_menu(&ctx)).contains(&"grid.clearSort".to_owned()));

        let menu = HeaderGridMenu {
            column: HeaderMenuContext { context_column: false, ..ctx },
            has_cell_selection: true,
            results_with_sql: true,
            multi_row: false,
            ..HeaderGridMenu::default()
        };
        let mut items = header_grid_menu(&menu);
        gate_later_plans(&mut items, false);
        let tail = keys(&items);
        assert_eq!(
            &tail[tail.len() - 6..],
            ["grid.clearSelection", "sep", "gridSnapshot.openColumns", "grid.export", "sep", "grid.refresh"]
        );
        let export = items.iter().find(|i| i.key == "grid.export").expect("export");
        assert_eq!(export.children[2].key, "grid.exportXlsxWithSql");
        // The Export submenu works since P2.6 Task 9.
        assert!(export.enabled && export.children.iter().all(|child| child.enabled));
        assert!(!items.iter().find(|i| i.key == "grid.openColumnDetailsDialog").unwrap().enabled);
        assert!(items.iter().find(|i| i.key == "grid.refresh").unwrap().enabled);
    }

    /// `createDataGridCellContextMenuItems` (`CM:122-160`) for a body cell of an editable grid.
    #[test]
    fn cell_items_follow_vue_order_and_r7() {
        let menu = CellMenu {
            has_cell: true,
            has_column: true,
            header_column: false,
            editable: true,
            has_cell_selection: true,
            has_editable_selection: true,
        };
        let mut items = cell_menu_items(&menu);
        gate_later_plans(&mut items, true);
        assert_eq!(
            keys(&items),
            [
                "grid.openCellDetailsDialog",
                "grid.openColumnDetailsDialog",
                "grid.openRowDetailsDialog",
                "sep",
                "grid.setNull",
                "grid.bulkEditSelection",
                "grid.generateValue",
                "grid.transpose",
                "grid.clearSelection",
            ]
        );
        let enabled = |key: &str| items.iter().find(|item| item.key == key).expect(key).enabled;
        assert!(enabled("grid.setNull") && enabled("grid.clearSelection") && enabled("grid.openColumnDetailsDialog"));
        assert!(!enabled("grid.bulkEditSelection") && !enabled("grid.generateValue") && !enabled("grid.transpose"));
        // Set NULL is disabled without an editable cell in the selection; read-only grids have none.
        let none = cell_menu_items(&CellMenu { has_editable_selection: false, ..menu });
        assert!(!none.iter().find(|item| item.key == "grid.setNull").unwrap().enabled);
        let read_only = cell_menu_items(&CellMenu { editable: false, ..menu });
        assert!(!read_only.iter().any(|item| item.key == "grid.setNull"));
        // A header right-click has no Set NULL (`!headerColumn`), only Bulk Edit and Generate Value.
        let header = cell_menu_items(&CellMenu { has_cell: false, has_column: false, header_column: true, ..menu });
        assert_eq!(keys(&header), ["grid.bulkEditSelection", "grid.generateValue", "grid.clearSelection"]);
    }

    /// `createDataGridRowContextMenuItems` (`CM:162-179`).
    #[test]
    fn row_menu_matches_vue() {
        // Read-only grids and the blank area have no row items.
        assert!(row_menu(false, true, true, false, true, 1).is_empty());
        assert!(row_menu(true, false, true, false, true, 1).is_empty());
        let items = row_menu(true, true, true, false, true, 1);
        assert_eq!(describe(&items), ["sep", "grid.cloneRow|CopyPlus|true|false", "grid.deleteRow|Trash2|true|false"]);
        assert!(!items[0].destructive && items[1].destructive, "Delete is destructive");
        // Several rows: counted labels.
        let items = row_menu(true, true, true, false, true, 3);
        assert_eq!(keys(&items), ["sep", "grid.cloneRows", "grid.deleteRows"]);
        assert_eq!((items[0].count, items[1].count), (Some(3), Some(3)));
        // A deleted row is restored, not deleted.
        assert_eq!(keys(&row_menu(true, true, true, true, false, 1)), ["sep", "grid.cloneRow", "grid.restoreRow"]);
        assert_eq!(keys(&row_menu(true, true, true, true, true, 2)), ["sep", "grid.cloneRows", "grid.restoreRows"]);
        // No clone without an insert target; no delete when the row cannot be deleted.
        assert_eq!(keys(&row_menu(true, true, false, false, true, 1)), ["sep", "grid.deleteRow"]);
        assert!(row_menu(true, true, false, false, false, 1).is_empty());
    }

    fn copy_ctx(preference: &str, exclude: bool, enabled: &[&'static str]) -> CopyMenuContext {
        CopyMenuContext {
            context_column: true,
            row_count: 3,
            preference: preference.to_owned(),
            exclude_primary_keys: exclude,
            default_enabled: true,
            enabled: enabled.to_vec(),
        }
    }

    /// `copySubmenu` + `buildExtractorContextItems` (`DG:11170-11251`).
    #[test]
    fn copy_submenu_matches_vue() {
        let all = copy_submenu(&copy_ctx("smart", false, &EXTRACTOR_IDS));
        assert_eq!(
            keys(&all),
            [
                "grid.copyExtractorConfigure",
                "smart",
                "sep",
                "grid.copyCell",
                "grid.copyRows",
                "sep",
                "raw",
                "tsv",
                "tsv-with-headers",
                "csv",
                "csv-with-headers",
                "pipe-separated",
                "dsv",
                "sep",
                "json",
                "json-lines",
                "one-row",
                "sep",
                "sql-in-list",
                "grid.copyExtractorSqlInsertsWithPrimaryKeys",
                "grid.copyExtractorSqlInsertsWithoutPrimaryKeys",
                "sql-updates",
                "sql-select",
                "where-clause",
                "sep",
                "markdown",
                "html",
                "xml",
                "pretty",
                "sep",
                "grid.copyAll",
                "grid.copyColumnNames",
            ]
        );
        // Configure Data Extractors… stays off (P2.5 R4); the default format is the checked row.
        assert!(!all[0].enabled && all[1].selected && all[1].enabled);
        assert_eq!(all[0].icon, Some(IconName::Settings2));
        assert_eq!(all[3].count, Some(3));
        // One row: the singular label, no count; a header menu has no Copy Cell.
        let one =
            copy_submenu(&CopyMenuContext { row_count: 1, context_column: false, ..copy_ctx("smart", false, &[]) });
        assert_eq!(keys(&one)[2..4], ["sep".to_owned(), "grid.copyRow".to_owned()]);
        // Without a selection Copy Row is disabled; the unavailable formats are disabled, Raw is hidden.
        let none = copy_submenu(&CopyMenuContext { row_count: 0, ..copy_ctx("smart", false, &["tsv"]) });
        let row = none.iter().find(|entry| entry.key == "grid.copyRow").expect("copy row");
        assert!(!row.enabled);
        assert!(!keys(&none).contains(&"raw".to_owned()));
        assert!(none.iter().find(|entry| entry.key == "tsv").is_some_and(|entry| entry.enabled));
        assert!(none.iter().find(|entry| entry.key == "csv").is_some_and(|entry| !entry.enabled));
        // The default format is left out of the one-off list; SQL Inserts shows only the variant that
        // is not the default.
        let tsv = copy_submenu(&copy_ctx("tsv", false, &EXTRACTOR_IDS));
        assert!(!keys(&tsv)[3..].contains(&"tsv".to_owned()));
        let inserts = copy_submenu(&copy_ctx("sql-inserts", false, &EXTRACTOR_IDS));
        let list = keys(&inserts);
        assert!(list.contains(&"grid.copyExtractorSqlInsertsWithoutPrimaryKeys".to_owned()));
        assert!(!list.contains(&"grid.copyExtractorSqlInsertsWithPrimaryKeys".to_owned()));
        assert!(copy_menu_entry(&copy_ctx("smart", false, &[])).children.len() > 3);
    }

    /// The section order of a body-cell menu (`DG:11321-11470`): column items, details, Copy, the
    /// edit items, the snapshot, the row items, Export, Refresh.
    #[test]
    fn cell_menu_sections_follow_vue_order() {
        let ctx = copy_ctx("smart", false, &EXTRACTOR_IDS);
        let menu = HeaderGridMenu {
            column: HeaderMenuContext {
                context_column: true,
                database_sort_enabled: true,
                context_visible_col: Some(1),
                ..HeaderMenuContext::default()
            },
            has_cell_selection: true,
            results_with_sql: false,
            editable: true,
            has_editable_selection: true,
            cell: true,
            copy: Some(copy_menu_entry(&ctx)),
            rows: row_menu(true, true, true, false, true, 1),
            rows_trailing_separator: true,
            ..HeaderGridMenu::default()
        };
        let list = keys(&header_grid_menu(&menu));
        let at = |key: &str| list.iter().position(|entry| entry == key).unwrap_or_else(|| panic!("{key} in {list:?}"));
        let order = [
            "grid.sortDatabaseAscending",
            "grid.openCellDetailsDialog",
            "grid.openRowDetailsDialog",
            "grid.copy",
            "grid.setNull",
            "grid.transpose",
            "grid.clearSelection",
            "gridSnapshot.open",
            "grid.cloneRow",
            "grid.deleteRow",
            "grid.export",
            "grid.refresh",
        ];
        let positions: Vec<usize> = order.iter().map(|key| at(key)).collect();
        assert!(positions.windows(2).all(|pair| pair[0] < pair[1]), "{positions:?} in {list:?}");
        // The row group sits between two separators; Refresh is last, after one.
        assert_eq!(list[at("grid.cloneRow") - 1], "sep");
        assert_eq!(list[at("grid.export") - 1], "sep");
        assert_eq!(list[list.len() - 2], "sep");
        // A header right-click has no Copy submenu and no row items.
        let header =
            HeaderGridMenu { cell: false, copy: None, rows: Vec::new(), rows_trailing_separator: false, ..menu };
        assert!(!keys(&header_grid_menu(&header)).contains(&"grid.copy".to_owned()));
    }
}
