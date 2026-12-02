//! The SQL semantic layer (`lib/sql/semantic/*`): the model ([`model`], Task 6), shared row-source
//! references ([`references`]), alias highlight groups ([`aliases`]) and the editor diagnostics
//! ([`diagnostics`], with the dialect syntax checks in [`syntax`]).

pub mod aliases;
pub mod diagnostics;
mod model;
pub mod references;
pub mod syntax;

pub use model::*;
