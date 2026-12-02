//! Data transfer (P3.9 lane B). `crate::data_transfer`, not `transfer`: `connections/transfer/` is the
//! connection importer (plan ruling R1).
//!
//! - [`model`]: the pure form, scope and submission rules (`DataTransferDialog.vue`, `transferStrategy.ts`,
//!   `transferSelections.ts`, `taskLoadTracker.ts`, `transferObjectKinds.ts`, `dataTransferSelection.ts`).
//! - [`library`]: the pure saved-task library (`stores/transferTaskStore.ts`).
//! - [`library_store`]: the store entity over `Storage` (the `transfer_task_library` app-state row).
//! - [`backend`]: [`backend::TransferBackend`], what the dialog asks of the app, and its runtime implementation.
//! - [`object_tree`]: `ObjectSelectionTree.vue`, the checkbox tree of the source's objects.
//! - [`dialog`]: `DataTransferDialog.vue`, the pickers, the swap, the objects and the options.
//! - [`submit`]: the submission chain of the dialog (target unlock, ownership preview and prompt, review,
//!   production prompt) and the saved-task save and load.
//! - [`runner`]: `startDataTransferTask`, the tracker-registered run.
//! - [`task_tree`]: `TransferTaskTree.vue`, the saved-task tree of the dialog's left pane.

pub mod backend;
pub mod dialog;
pub mod library;
pub mod library_raw;
pub mod library_store;
pub mod model;
pub mod object_tree;
pub mod runner;
mod side_loader;
pub mod submit;
pub mod task_tree;
#[cfg(test)]
pub(crate) mod test_support;
