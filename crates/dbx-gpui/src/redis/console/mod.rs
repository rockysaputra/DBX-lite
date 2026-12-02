//! The Redis command console (P5.4): the transcript and its input history, the run loop and the Command panel of the
//! browser. Completion and diagnostics (Task 3) extend `view`.

pub mod command_pane;
pub mod completion_menu;
pub mod history;
pub mod model;
pub mod palette;
pub mod plan;
pub mod session;
pub mod view;
