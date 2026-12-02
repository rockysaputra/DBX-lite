//! The table structure engine (plan P3.3): capability gates, Vue-shaped drafts and their diffing,
//! the data-type model and help, the metadata load service and facet cache, the preview and apply
//! services, draft persistence and the form-grid layout tables. It mirrors
//! `components/structure/TableStructureEditor.vue` and `lib/table/*` in Vue; the editor tab that
//! uses it arrives in P3.4.
//!
//! Every module except `runtime` is free of `gpui_kit` types; async services take a backend or
//! ports trait object, and `runtime` supplies the core-backed implementations.

pub mod apply;
pub mod capabilities;
pub mod concurrent;
pub mod data_types;
pub mod draft;
pub mod grid_layout;
pub mod metadata;
pub mod mysql;
pub mod persist;
pub mod preview;
pub mod runtime;
pub mod templates;
pub mod type_help;
