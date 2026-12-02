//! The collection frame of the Redis value viewer (P5.3 Task 4): paging, search and the member detail dialog of a
//! list, set, hash or zset. Tasks 5 and 6 install their rows through [`frame::CollectionRowKind`].
//!
//! - [`state`]: the pure model of a page set (items, cursor, total, filter, sort).
//! - [`member_model`]: the selected member and its draft.
//! - [`member_dialog`]: the member detail dialog.
//! - [`frame`]: the pane (toolbar, header, rows, footer) and the body the viewer installs.
//! - [`add_row`]: the add-row bar widget.
//! - [`default_rows`]: the row kind dispatch and the cell helpers the kinds share.
//! - [`copy_menu`]: the per-row copy buttons (plain, and the hash split menu).
//! - [`zset`]: the Task 6 zset rows, inline edit, sort and member saver.
//! - [`list`], [`set`], [`hash`], [`hash_ttl_dialog`]: the Task 5 row kinds, their member savers and the hash
//!   field TTL dialog.

pub mod add_row;
pub mod copy_menu;
pub mod default_rows;
pub mod frame;
pub mod hash;
pub mod hash_ttl_dialog;
pub mod list;
pub mod member_dialog;
pub mod member_model;
pub mod set;
pub mod state;
pub mod zset;
