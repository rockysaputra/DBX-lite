//! The editable form grid (`TableStructureEditor.vue`'s `structure-edit-grid`, P3.3 Task 8): a
//! plain `<table>` of inputs, checkboxes and selects, with row selection, row drag, column resize and
//! per-density width persistence. The view is the structure editor's grid (P3.4) only. The import
//! mapping (P3.9), the diagram inspector (P4.6) and the Mongo index fields (P5.8) are plain forms
//! that match their own Vue layouts and reuse only the pure model helpers (`RowSelection`,
//! `moved_order`, `can_drop_generic`; P3.3 end-review I7 ruling).
//!
//! Ruling R8 (kept by the spike): one active text editor and one shared searchable select per grid,
//! every other cell painted as a static element that looks like its control, no virtualization.

pub mod model;
pub mod view;

#[cfg(test)]
mod tests;

pub use model::*;
pub use view::*;
