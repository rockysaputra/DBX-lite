//! The Redis browser (P5.2): database aliases and labels, the sidebar's database rows, the key-stats
//! and flush event bus, the alias and flush dialogs and the tab shells. Later tasks add the key list
//! and the key pane.

pub mod alias;
pub mod alias_dialog;
pub mod backend;
pub mod batch_expiry;
pub mod browser;
pub mod bus;
pub mod command_table;
pub mod completion;
pub mod completion_cache;
pub mod console;
pub mod console_backend;
pub mod console_tables_generated;
pub mod create_key;
pub mod dashboard;
pub mod dashboard_shell;
pub mod diagnostics;
pub mod docs;
pub mod expiry;
pub mod flush;
pub mod format;
pub mod key_pane;
pub mod keylist;
pub mod monitor;
pub mod query_result;
pub mod query_run;
pub mod safety;
pub mod search;
pub mod shield;
pub mod sidebar;
pub mod tree;
pub mod value;
