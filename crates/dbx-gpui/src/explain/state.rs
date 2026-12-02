//! The per-tab explain state and the app-wide explain mode (plan P4.1 Task 5; the QueryTab explain
//! fields of `QS:6959-6967`, `clearExplain` `QS:4612-4623`, `cancelTabExplain` `QS:7366-7379`).

use std::rc::Rc;

use dbx_core::db::QueryResult;
use gpui_kit::{App, Global};

use super::model::ParsedExplainPlan;

/// The QueryTab explain fields (QS:6959-6967). Not persisted (R5). No `PartialEq`: `QueryResult`
/// has none.
#[derive(Clone, Debug, Default)]
pub struct ExplainState {
    pub plan: Option<Rc<ParsedExplainPlan>>,
    pub error: Option<String>,
    pub table_result: Option<Rc<QueryResult>>,
    pub table_error: Option<String>,
    pub explain_sql: Option<String>,
    pub table_sql: Option<String>,
    pub last_explained_sql: Option<String>,
    /// Canonical "explaining" flag (R14).
    pub explaining: bool,
    pub execution_id: Option<String>,
    pub client_session: Option<String>,
    /// Bumped whenever `plan` is replaced: the diagram resets its selection and refits
    /// (EPD:190-197).
    pub plan_generation: u64,
}

impl ExplainState {
    /// Replaces the plan and bumps `plan_generation`.
    pub fn set_plan(&mut self, plan: Option<Rc<ParsedExplainPlan>>) {
        self.plan = plan;
        self.plan_generation = self.plan_generation.wrapping_add(1);
    }

    /// The start of `explainTabSql` (QS:6959-6967). `client_session` is not touched: the previous
    /// run's own `finally` clears it.
    pub fn begin(&mut self, execution_id: String, sql: &str) {
        self.explaining = true;
        self.execution_id = Some(execution_id);
        self.set_plan(None);
        self.table_result = None;
        self.error = None;
        self.table_error = None;
        self.explain_sql = None;
        self.table_sql = None;
        self.last_explained_sql = Some(sql.to_string());
    }

    /// `clearExplain` (QS:4612-4623).
    pub fn clear(&mut self) {
        self.set_plan(None);
        self.table_result = None;
        self.error = None;
        self.table_error = None;
        self.explain_sql = None;
        self.table_sql = None;
        self.last_explained_sql = None;
        self.explaining = false;
        self.execution_id = None;
        self.client_session = None;
    }

    /// `cancelTabExplain`'s local half (QS:7368-7373): `Some(id)` when one was running. A finished
    /// run has no id, so a cancel after completion changes nothing.
    pub fn invalidate(&mut self) -> Option<String> {
        if !self.explaining {
            return None;
        }
        let id = self.execution_id.take()?;
        self.explaining = false;
        Some(id)
    }

    /// `tab.explainExecutionId === executionId`.
    pub fn is_current(&self, execution_id: &str) -> bool {
        self.execution_id.as_deref() == Some(execution_id)
    }

    /// `canShowExplainOutput` (CA:575).
    pub fn can_show(&self) -> bool {
        self.has_output()
    }

    /// The explain half of `hasQueryOutput` (QO:6).
    pub fn has_output(&self) -> bool {
        self.plan.is_some()
            || self.error.is_some()
            || self.table_result.is_some()
            || self.table_error.is_some()
            || self.explaining
    }
}

/// `explainMode` (SE:147, R6): Explain, or the Autotrace toggle (PostgreSQL ANALYZE, SQL Server
/// STATISTICS XML).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ExplainMode {
    #[default]
    Explain,
    Autotrace,
}

#[derive(Default)]
pub struct ExplainModeState(pub ExplainMode);

impl Global for ExplainModeState {}

pub fn explain_mode(cx: &App) -> ExplainMode {
    cx.try_global::<ExplainModeState>().map(|state| state.0).unwrap_or_default()
}

/// Flips Explain and Autotrace, then redraws every window that shows the toggle.
pub fn toggle_explain_mode(cx: &mut App) {
    let next = match explain_mode(cx) {
        ExplainMode::Explain => ExplainMode::Autotrace,
        ExplainMode::Autotrace => ExplainMode::Explain,
    };
    cx.set_global(ExplainModeState(next));
    cx.refresh_windows();
}
