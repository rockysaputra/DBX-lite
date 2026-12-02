//! Database object actions shared by the sidebar and the Object Browser: the SQL of each
//! single-object write (`ops`), its confirm (`confirm`, `handoff`) and the tree-node decisions
//! (`sidebar`). The guarded executor (`query::guarded`) runs it.

pub mod batch;
pub mod charset;
pub mod clipboard;
pub mod confirm;
pub mod db_admin;
pub mod dialogs;
pub mod duplicate;
pub mod handoff;
pub mod ops;
pub mod rename;
pub mod sidebar;
