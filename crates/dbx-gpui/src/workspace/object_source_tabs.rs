//! The `Source - name` query-tab mode (plan P3.5 Task 6): opening an object's source in a query tab
//! and saving the edit back to the object.
//!
//! - Open: [`Workspace::open_object_source_tab`]. A sidebar request with an editable source reuses
//!   the tab already showing that object (`openObjectSourceTab`, `QS:2563-2589`): it is marked
//!   `sourceView`, comes to the front and takes the new source only when it is clean. Every other
//!   request opens a new tab (`createTab(.., { forceNew: true, sourceView: true })`, `RH:2547`,
//!   `APP:2573`), with `objectSource` only when the source is editable (`APP:2575-2583`).
//! - Save: [`Workspace::save_object_source_tab`] (`saveActiveObjectSource`, `APP:1952-1989`), through
//!   the object-source service (Task 4), so the tab and the dialog take the same gate. Mod+S, the
//!   unsaved-changes dialog's Save and Save All route a tab with `objectSource` here
//!   (`saved_sql.rs`, `APP:1809`, `:1870-1874`, `:1919-1922`).

use std::rc::Rc;
use std::time::Duration;

use gpui_kit::{Context, Global, Task, Window};

use super::editor_group::TabContent;
use super::query_tabs::OpenQueryOptions;
use super::title_bar::Toast;
use super::Workspace;
use crate::i18n::{t, t_args};
use crate::object_source::dialog::SavePortsFactory;
use crate::object_source::service::{save_object_source, CoreSavePorts, SaveOutcome, SourceOrigin};
use crate::object_source::tab::{
    find_object_source_tab, save_request_for_tab, SourceTabRequest, TabObjectSource, OBJECT_SOURCE_KEY,
};
use crate::tabs::model::TabId;

/// `toast(t("objects.sourceSaved"), 2000)` (`APP:1983`).
const SAVED_TOAST_MS: u64 = 2_000;
/// `toast(t("objects.sourceSaveFailed", ..), 5000)` (`APP:1986`).
const FAILED_TOAST_MS: u64 = 5_000;

/// Replaces the save ports of a source tab's save (tests). Without it the save runs through
/// [`CoreSavePorts`] on the workspace's executor.
#[derive(Clone)]
pub struct ObjectSourceTabPorts(pub SavePortsFactory);

impl Global for ObjectSourceTabPorts {}

impl Workspace {
    /// Opens `req` in a query tab. A sidebar request with an object source finds its tab again
    /// (`QS:2563-2589`); an editor request or a read-only source always opens a new tab
    /// (`APP:2573`, `RH:2547`). Returns the tab.
    pub fn open_object_source_tab(
        &mut self,
        req: SourceTabRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<TabId> {
        if req.origin == SourceOrigin::Sidebar {
            let existing = find_object_source_tab(self.tab_store.read(cx).tabs(), &req);
            if let Some(id) = existing.filter(|id| self.contents.contains_key(id)) {
                // `existing.sourceView = true; switchTab(existing.id)`.
                self.mark_source_view(&id, cx);
                self.focus_tab(&id, cx);
                // Only a clean tab takes the new source, and stays clean (`QS:2578-2581`).
                if !self.tab_store.read(cx).is_dirty(&id) {
                    if let Some(TabContent::Query(surface)) = self.contents.get(&id).cloned() {
                        surface.update(cx, |surface, cx| {
                            surface.set_sql(&req.sql, window, cx);
                            surface.mark_clean(cx);
                        });
                    }
                }
                return Some(id);
            }
        }
        let options = OpenQueryOptions { force_new: true, source_view: true };
        let surface = self.open_query_tab_with(req.target, Some(req.sql), Some(req.title), options, window, cx);
        let id = surface.read(cx).tab_id().to_string();
        if let Some(source) = req.object_source {
            self.set_tab_object_source(&id, source, cx);
        }
        Some(id)
    }

    /// `setObjectSource` (`QS:165-173`): writes `extra["objectSource"]`, so the tab's saves go to the
    /// object. P3.6's Create View (a plain tab, then this) uses it too.
    pub fn set_tab_object_source(&mut self, id: &str, source: TabObjectSource, cx: &mut Context<Self>) {
        let Ok(value) = serde_json::to_value(&source) else { return };
        self.tab_store.update(cx, |store, cx| {
            if let Some(tab) = store.tab_mut(id) {
                tab.extra.insert(OBJECT_SOURCE_KEY.into(), value);
                cx.notify();
            }
        });
        self.repaint_tabs(cx);
    }

    /// `saveActiveObjectSource` (`APP:1952-1989`): builds the save from the tab's SQL and its
    /// `objectSource`, runs it through the guarded service, then marks the tab clean and toasts
    /// `objects.sourceSaved` (2000 ms), or toasts `objects.sourceSaveFailed` (5000 ms, no PostgreSQL
    /// hint). A refused guard says nothing. Resolves true when saved.
    pub fn save_object_source_tab(&mut self, id: &str, _window: &mut Window, cx: &mut Context<Self>) -> Task<bool> {
        let Some(mut tab) = self.tab_store.read(cx).tab(id).cloned() else { return Task::ready(false) };
        // `if (!connection || !source) return false`.
        let (Some(source), Some(config)) = (tab.object_source(), self.saved_config(&tab.connection_id)) else {
            return Task::ready(false);
        };
        tab.sql = self.tab_sql(id, cx);
        let request = save_request_for_tab(&tab, &source, &config);
        let factory: SavePortsFactory = match cx.try_global::<ObjectSourceTabPorts>() {
            Some(ports) => ports.0.clone(),
            None => {
                let executor = self.executor_for(cx);
                Rc::new(move |request, cx| Box::new(CoreSavePorts::new(executor.clone(), request, cx)))
            }
        };
        let tab_id = id.to_string();
        cx.spawn(async move |this, cx| {
            let mut ports = factory(&request, cx.clone());
            let outcome = save_object_source(request, &mut *ports).await;
            this.update(cx, |this, cx| this.finish_object_source_save(&tab_id, outcome, cx)).unwrap_or(false)
        })
    }

    fn finish_object_source_save(&mut self, id: &str, outcome: SaveOutcome, cx: &mut Context<Self>) -> bool {
        match outcome {
            SaveOutcome::Saved => {
                // `queryStore.markTabClean(tab)`.
                match self.contents.get(id).cloned() {
                    Some(TabContent::Query(surface)) => surface.update(cx, |surface, cx| surface.mark_clean(cx)),
                    _ => self.tab_store.update(cx, |store, cx| {
                        if let Some(tab) = store.tab_mut(id) {
                            tab.original_sql = Some(tab.sql.clone());
                            cx.notify();
                        }
                    }),
                }
                Toast::show(t(cx, "objects.sourceSaved"), Duration::from_millis(SAVED_TOAST_MS), cx);
                true
            }
            SaveOutcome::Cancelled => false,
            SaveOutcome::Failed(message) => {
                Toast::show(
                    t_args(cx, "objects.sourceSaveFailed", &[("message", &message)]),
                    Duration::from_millis(FAILED_TOAST_MS),
                    cx,
                );
                false
            }
        }
    }
}
