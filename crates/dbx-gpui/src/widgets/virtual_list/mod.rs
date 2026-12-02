//! The virtualised tree/list for up to 200,000 rows (`RKB:3349-3426`, the plain `RecycleScroller`).
//! Rows are read from the host's [`RowSource`] on demand; the selection is a bounded [`CheckSet`].
//! No sticky group headers (plan R1).

pub mod check_set;
pub mod chrome;
pub mod model;
pub mod view;

pub use check_set::CheckSet;
pub use chrome::{chevron, tri_checkbox};
pub use model::*;
pub use view::*;
