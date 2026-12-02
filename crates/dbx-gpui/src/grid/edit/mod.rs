//! Editing the result grid (P2.6): the pending-change model and its pure rules, the editing state
//! the grid owns and the inline cell editors.

pub mod clipboard;
pub mod coercion;
pub mod custom_save;
pub mod editors;
pub mod insert_rows_dialog;
pub mod pending;
pub mod placement;
pub mod row_actions;
pub mod save;
pub mod save_options;
pub mod sql_preview;
pub mod state;
pub mod temporal;

pub use editors::{CellEditor, EditorBounds};
pub use state::{EditState, EditTarget, EditView, EditorKind};
