//! The table structure editor UI (plan P3.4) on the P3.3 engine (`crate::structure`), mirroring
//! `components/structure/TableStructureEditor.vue`. The engine stays free of GPUI types (R1).
//!
//! - Pure: [`tab`] (open request, dedupe, title, initial-tab replay, saved-context matching), [`state`]
//!   (editor state, applying a load), [`column_rules`], [`index_rules`], [`relations`], [`create`].
//! - UI: [`surface`] (the [`StructureEditor`] entity), [`header`], [`tab_strip`], [`density`],
//!   [`columns_grid`], [`column_cells`], [`column_ops`], [`column_menu`], [`preview_bar`],
//!   [`copy_fields`], [`indexes_grid`], [`column_picker`], [`foreign_keys`], [`constraints`],
//!   [`triggers`], and [`ddl_hook`] (the P3.5 hand-offs, R2/R3).
//!
//! Task 1 declares every module; later tasks fill their own files and never edit this one.

pub mod column_cells;
pub mod column_menu;
pub mod column_ops;
pub mod column_picker;
pub mod column_rules;
pub mod columns_grid;
pub mod constraints;
pub mod copy_fields;
pub mod create;
pub mod ddl_hook;
pub mod density;
pub mod foreign_keys;
pub mod header;
pub mod index_rules;
pub mod indexes_grid;
pub mod preview_bar;
pub mod relations;
pub mod state;
pub mod surface;
pub mod tab;
pub mod tab_strip;
pub mod triggers;

pub use surface::{StructureEditor, StructureEditorEvent};
