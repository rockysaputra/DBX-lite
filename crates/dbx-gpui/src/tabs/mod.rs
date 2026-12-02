//! Tabs (P2.7): the tab store and its presentation, menu and navigation, all pure.
//!
//! - `model`: `TabRecord`, `TabStore`, groups, activation history, close sets, dirty rule
//!   (`stores/queryStore.ts`);
//! - `presentation`: titles, tooltips, labels, icons, colour wash and dirty style
//!   (`lib/tabs/tabPresentation.ts`);
//! - `menu`: the tab context menu (`getTabMenuItems`, `lib/tabs/tabMenu.ts`);
//! - `navigation`: tab history and the Ctrl+Tab switcher (`lib/tabs/tabNavigationHistory.ts`,
//!   `tabSwitcher.ts`, `tabSwitcherKeyboard.ts`).
//!
//! The fixture replay is `tests/tabs_parity.rs`.

pub mod groups;
pub mod menu;
pub mod model;
pub mod navigation;
pub mod organize;
pub mod persist;
pub mod presentation;
pub mod result_cache;
pub mod result_cache_service;
pub mod saver;
