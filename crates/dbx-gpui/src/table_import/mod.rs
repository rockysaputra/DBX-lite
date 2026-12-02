//! The table import wizard (plan P3.9): Vue's `TableImportDialog.vue` and `lib/table/tableImport.ts`.
//!
//! `model` is the pure layer (no GPUI types): the `tableImport.ts` rules, the wizard state with its
//! stale-answer guards, the multi-file batch plan and the run reduction. `backend` is the port to
//! dbx-app (a fake in tests), `dialog` the dialog entity and `steps` the step bodies it draws.

pub mod backend;
pub mod dialog;
pub mod mapping;
pub mod model;
pub mod run;
pub mod steps;
