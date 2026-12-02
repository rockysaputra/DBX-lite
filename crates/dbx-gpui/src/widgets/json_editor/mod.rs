//! `JsonEditor`: a lean JSON/text editor (the Redis value viewer, the Mongo document viewer and
//! editor, response panels) and the lossless JSON-source helpers its hosts use.
//!
//! Hosts name `widgets::json_editor::{JsonEditor, JsonEditorOptions, JsonEditorEvent, Presentation,
//! TextMode, source::*}`.

pub mod source;
mod view;

pub use view::*;
