//! The connection sidebar tree (P2.3). Pure layer: node model, sidebar layout (groups and order),
//! pins, name ordering, the flattened tree, per-database folder rules, icon table and row actions,
//! replayed against the Vue modules by `tests/sidebar_parity.rs`.

pub mod actions;
pub mod cache;
pub mod children;
pub mod copy_connection_info;
pub mod detail_tooltip;
pub mod export_targets;
pub mod layout;
pub mod loader;
pub mod menus;
pub mod model;
pub mod node;
pub mod ordering;
pub mod pins;
pub mod search;
pub mod table_name_filter;
pub mod table_reference_drag;
pub mod tables;
pub mod template_data;
pub mod view;
pub mod visible;
pub mod visible_schemas;
#[rustfmt::skip]
mod tables_generated;
