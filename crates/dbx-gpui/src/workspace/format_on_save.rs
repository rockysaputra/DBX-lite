//! `formatSqlOnSqlFileSave` (`App.vue:1758-1796` `formattedSqlForSave`, `lib/sql/sqlFormatOnSave.ts`
//! `formatSqlSnapshotForSave`): every save of a query tab (library file, external file, Save As,
//! the save dialog, Save All) first formats the SQL when the setting is on.
//!
//! - Only for SQL files: an external file whose path is not a SQL file saves as written.
//! - The same pipeline as the editor's Format (structured JSON / XML detection, then
//!   `formatSqlForEditing`); a database that cannot format keeps its text. MongoDB and the REST
//!   request families have formatters of their own in P5 and save unformatted until then.
//! - The formatted text is what is written; when it differs from the snapshot the tab text becomes
//!   it, so the editor shows exactly what was saved. A tab edited while formatting writes its
//!   current text and keeps it (`formatSqlSnapshotForSave`, Ruling R4).
//! - A formatter failure saves the current text (Vue's `catch { return tab.sql }`). Vue formats
//!   synchronously, so its save always ends; here the wait is bounded by [`SAVE_FORMAT_TIMEOUT`]
//!   (the engine's own per-request deadline), and a timeout counts as a failure.

use std::future::Future;
use std::time::Duration;

use gpui_kit::{Context, Task};

use super::editor_group::TabContent;
use super::shortcuts::CurrentWorkspace;
use super::Workspace;
use crate::connections::rules::effective_database_type;
use crate::panels::sql_files::model::is_sql_file_path;
use crate::settings::editor::EditorSettingsView;
use crate::sql_format::dialect::{can_format_db_type, dialect_for_db_type};
use crate::sql_format::editing::{self, EditFormat};
use crate::sql_format::FormatDialect;

/// The longest a save waits for the formatter, queue time included.
pub(crate) const SAVE_FORMAT_TIMEOUT: Duration = crate::sql_format::JOB_DEADLINE;

/// `work`'s output, or `None` when `deadline` finishes first.
pub(crate) async fn within<T>(work: impl Future<Output = T>, deadline: impl Future<Output = ()>) -> Option<T> {
    use futures::future::{select, Either};
    let work = std::pin::pin!(work);
    let deadline = std::pin::pin!(deadline);
    match select(work, deadline).await {
        Either::Left((output, _)) => Some(output),
        Either::Right(_) => None,
    }
}

impl Workspace {
    /// What `formattedSqlForSave(tab)` resolves to for the query tab `id`.
    pub(super) fn formatted_sql_for_save(&mut self, id: &str, cx: &mut Context<Self>) -> Task<String> {
        let snapshot = self.tab_sql(id, cx);
        let Some((dialect, settings)) = self.save_format_plan(id, &snapshot, cx) else {
            return Task::ready(snapshot);
        };
        let reply = editing::format_for_editor(snapshot.clone(), dialect, settings);
        let id = id.to_string();
        let timeout = cx.background_executor().timer(SAVE_FORMAT_TIMEOUT);
        cx.spawn(async move |this, cx| {
            let formatted = match within(reply, timeout).await {
                Some(Ok(EditFormat::Formatted(text))) => text,
                // An invalid JSON / XML text is saved as it is.
                Some(Ok(EditFormat::Unsupported)) => snapshot.clone(),
                // A failure or a timeout saves the current text; dropping the reply stops the job.
                Some(Err(_)) | None => {
                    return this.update(cx, |this, cx| this.tab_sql(&id, cx)).unwrap_or(snapshot);
                }
            };
            this.update(cx, |this, cx| {
                let current = this.tab_sql(&id, cx);
                let outcome = editing::save_format(&snapshot, &current, &formatted);
                if let Some(text) = outcome.apply {
                    this.apply_formatted_sql(&id, &text, cx);
                }
                outcome.text
            })
            .unwrap_or(snapshot)
        })
    }

    /// The dialect and settings to format with, or `None` when the save keeps the text.
    fn save_format_plan(
        &self,
        id: &str,
        snapshot: &str,
        cx: &gpui_kit::App,
    ) -> Option<(FormatDialect, serde_json::Value)> {
        let enabled =
            cx.try_global::<EditorSettingsView>().is_some_and(EditorSettingsView::format_sql_on_sql_file_save);
        if !enabled || snapshot.trim().is_empty() {
            return None;
        }
        let tab = self.tab_store.read(cx).tab(id)?;
        if tab.external_path().is_some_and(|path| !is_sql_file_path(path)) {
            return None;
        }
        let db_type = self.saved_config(&tab.connection_id).map(|config| effective_database_type(&config).to_string());
        let db_type = db_type.as_deref();
        if !can_format_db_type(db_type) || !editing::handles_text_of(db_type) {
            return None;
        }
        Some((dialect_for_db_type(db_type), editing::applied_settings(cx.try_global::<EditorSettingsView>())))
    }

    /// `queryStore.updateSql(tab.id, formatted)`: the editor shows what was saved.
    fn apply_formatted_sql(&mut self, id: &str, text: &str, cx: &mut Context<Self>) {
        let Some(TabContent::Query(surface)) = self.contents.get(id).cloned() else { return };
        let Some(handle) = cx.try_global::<CurrentWorkspace>().map(|current| current.1) else { return };
        let text = text.to_string();
        // `set_sql` needs the window; the update runs after this call returns.
        cx.defer(move |cx| {
            let _ = handle.update(cx, |_, window, cx| {
                surface.update(cx, |surface, cx| surface.set_sql(&text, window, cx));
            });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::within;
    use futures::executor::block_on;
    use futures::future::{pending, ready};

    /// B2: a formatter that never answers does not hold the save; the deadline wins.
    #[test]
    fn save_completes_when_formatter_never_answers() {
        assert_eq!(block_on(within(pending::<String>(), ready(()))), None);
        assert_eq!(block_on(within(ready("formatted".to_string()), pending::<()>())), Some("formatted".to_string()));
    }
}
