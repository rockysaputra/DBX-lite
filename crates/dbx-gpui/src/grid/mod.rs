//! Result grid: the [`DataGrid`] entity over a gpui-component `DataTable`, rendered straight
//! from a shared `Arc<CompactResult>` (the rows as bytes, see `compact`). Cell text and paint
//! are computed per visible cell at paint time; nothing is materialized per row.

pub mod cell_detail;
mod cell_text;
pub mod columns;
pub mod columns_popover;
mod compact;
pub mod condition_editor;
pub mod copy;
pub mod copy_column_names_dialog;
pub mod data_grid;
mod delegate;
pub mod edit;
pub mod export;
pub mod filter;
pub mod footer;
pub mod go_to_column;
pub mod header;
pub mod layout_store;
pub mod menus;
pub mod pagination;
pub mod query_controls;
mod refresh_state;
pub mod row_view;
pub mod search;
pub mod selection;
pub mod settings;
pub mod sort;
pub mod text_filter_workbench;
pub mod toolbar;
pub mod toolbar_rules;
pub mod type_kind;
pub mod widths;

pub use cell_text::{cell_text, cell_text_for_column, cell_text_for_ref, CELL_MAX_CHARS};
pub use columns::{all_null_columns, column_order_keys, ColumnModel};
pub use compact::{CellRef, CompactResult, CompactRows, RowCells};
pub use data_grid::{
    CellBorder, CrosshairTarget, DataGrid, DataGridEvent, GridContext, GridMarks, GridOverlay, GridSource, HeaderMeta,
    IndexKind, SummaryText,
};
pub(crate) use delegate::current_grid_settings;
pub use delegate::{
    header_cell_height, header_type_text, reserve_header_line, result_table, CellAlign, CellPaint, ResultGridDelegate,
    BOOLEAN_CHECKBOX_SIZE, GRID_CELL_PADDING_X, GRID_FONT_SIZE, GRID_HEADER_HEIGHT, GRID_HEADER_PADDING_X,
    GRID_ROW_HEIGHT, GRID_TABLE_SIZE,
};
pub use footer::{CountProvider, FooterMenu, FooterProps};
pub use layout_store::{scope_key, LayoutScope, StoredLayout};
pub use menus::{GridMenuAction, GridMenuEntry, HeaderMenuContext};
pub use selection::{CellPos, GridSelection, Mods, NavDirection, SelectionKind, SelectionSummary};
pub use settings::{update_grid_setting, Density, GridSettings, SearchMode, TypeColorOverride};
pub use sort::{sorted_row_indexes, SortDir, SortMode, SortState};
pub use toolbar::{AnyViewSlot, ToolbarPopover};
pub use type_kind::{cell_text_role, is_numeric_column_type, resolve_type_kind, CellTextRole, CellTextState, TypeKind};

#[cfg(test)]
mod edit_tests;
#[cfg(test)]
mod query_controls_tests;
#[cfg(test)]
mod save_tests;
#[cfg(test)]
mod search_tests;
#[cfg(test)]
mod toolbar_tests;
#[cfg(test)]
mod view_options_tests;
