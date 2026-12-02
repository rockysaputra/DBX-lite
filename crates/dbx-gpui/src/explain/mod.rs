//! Explain Plan (plan P4.1): the plan parsers, the plan-canvas layout, the per-type explain run
//! and the viewer. It mirrors `lib/diagram/{explainPlan, planCanvas, mysqlExplainCompatibility}.ts`
//! and `components/explain/*` in Vue.
//!
//! Every module is declared here so later tasks never edit this file. `model`, `js`, `parse` and
//! `mysql_compat` are pure and free of `gpui_kit` types; the rest are filled in by their own tasks.

pub mod diagram;
pub mod js;
pub mod layout;
pub mod model;
pub mod mysql_compat;
pub mod oracle;
pub mod parse;
pub mod run;
pub mod sqlserver;
pub mod state;
pub mod tree;
pub mod viewer;
