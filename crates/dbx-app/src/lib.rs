//! UI-agnostic service layer shared by the Tauri app (`src-tauri`) and the
//! GPUI app (`crates/dbx-gpui`).
//!
//! Each module mirrors one Tauri command file. Functions take `&AppState`
//! plus plain arguments or a request struct, and a progress callback
//! (`impl Fn(Payload)`) when they report progress (`query` uses
//! `Arc<dyn EventSink>` instead). The callback runs on the tokio task, so GPUI
//! callers forward it through a channel. Error types are the ones the Tauri commands return
//! (`String` or `BackendError`), so the Tauri commands stay thin adapters with
//! an unchanged wire format.

pub mod connect;
pub mod connections;
pub mod database_export;
pub mod documents;
pub mod events;
pub mod export;
pub mod locale_labels;
pub mod query;
pub mod redis;
pub mod redis_monitor;
pub mod saved_sql_sync;
pub mod sql_file_exec;
pub mod sql_files;
pub mod sqlite_backup;
pub mod support_info;
pub mod table_import;
pub mod transfer;
