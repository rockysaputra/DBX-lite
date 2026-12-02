//! `mongo` tabs of the workspace (P5.5 Task 3): a `mongo-collection` row opens its collection browser
//! (`openMongoTreeData`, `RH:1515-1553`), the restore builds it, and the front tab starts it.
//!
//! Seam for Task 6: [`Workspace::build_document_browser`] is the one place a [`DocumentBrowser`] is made (new
//! tab and restore); Task 6 fills the browser's body and slots behind that constructor. The browser starts
//! through [`Workspace::start_document_browser`] (connect, then `DocumentBrowser::start`), exactly once per
//! tab. R4: the entity lives as long as its tab; only the memory bound of a hidden tab remains of the state cache
//! (`HiddenPayloads`, wired in [`Workspace::sync_document_front`]).

use std::collections::HashSet;

use gpui_kit::{AppContext as _, Context, Entity, Subscription, Window};

use super::editor_group::TabContent;
use super::tab_host::now_ms;
use super::Workspace;
use crate::document::browser::{DocumentBrowser, DocumentBrowserEvent};
use crate::document::state_rules::HiddenPayloads;
use crate::document::tab::{document_tab_record, find_document_tab, target_of_record, DocumentTarget};
use crate::services::Services;
use crate::sidebar::node::{NodeType, TreeNode};
use crate::tabs::model::{new_tab_id, RegisterOptions, TabActivity, TabId, TabRecord};

/// The workspace's `mongo`-tab state.
#[derive(Default)]
pub(super) struct DocumentTabs {
    /// The collection tabs visible (the active tab of a group) at the last tab change.
    front: HashSet<TabId>,
    /// The tabs whose browser was started (or is connecting to start).
    started: HashSet<TabId>,
    /// The hidden tabs that still hold their rows (R4, `DSC:50-56, 80-90`): at most 8, each at most 2,000 rows.
    hidden: HiddenPayloads,
}

impl DocumentTabs {
    /// A closed tab leaves every set.
    pub(super) fn forget(&mut self, id: &str) {
        self.front.remove(id);
        self.started.remove(id);
        self.hidden.forget(id);
    }
}

impl Workspace {
    /// `openMongoTreeData` for a `mongo-collection` row (`SidebarEvent::OpenDocument`): an open tab of the
    /// same mode, connection, database and collection comes to the front (`RH:1539`), else a new active tab
    /// opens with its browser; then the connection is ensured and the browser starts. `None` when the row
    /// has no connection or database, or the connection is not a saved MongoDB one.
    pub fn open_document_browser(
        &mut self,
        node: TreeNode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<TabId> {
        if node.node_type != NodeType::Other("mongo-collection".into()) {
            return None;
        }
        let target = DocumentTarget::from_node(&node)?;
        let config = self.saved_config(&target.connection_id)?;
        if config.db_type.as_str() != "mongodb" {
            return None;
        }
        let existing = find_document_tab(self.tab_store.read(cx).tabs(), &target);
        if let Some(id) = existing.filter(|id| self.contents.contains_key(id)) {
            self.focus_tab(&id, cx);
            // A click on the collection remounts it in Vue (`RH:1538-1541` switches to the tab, whose
            // `onMounted` connects and loads again, `DB:2269-2290`): a tab that failed to connect or stopped
            // before its first page tries again.
            if let Some(browser) = self.document_browser(&id) {
                self.revive_document_browser(&id, &browser, window, cx);
            }
            return Some(id);
        }
        let services = cx.try_global::<Services>()?.clone();
        let id = new_tab_id();
        let record = document_tab_record(id.clone(), now_ms(), &target);
        let (browser, subscriptions) = self.build_document_browser(&id, target, services, window, cx);
        // Marked before the tab is registered: the front sync must not start it a second time.
        self.document_tabs.started.insert(id.clone());
        self.register_tab(
            record,
            TabContent::Document(browser.clone()),
            RegisterOptions { activate: true, insert_after: None },
            subscriptions,
            cx,
        );
        self.start_document_browser(&id, &browser, window, cx);
        Some(id)
    }

    /// `onMounted` for a tab that comes (back) to the front (`DB:2269-2290`): a browser that never started
    /// connects and starts, one that failed to connect does it again, and a started one whose rows are not the
    /// ones its query would load (never loaded, stopped, failed, dropped) loads again. A tab that is
    /// connecting or loading is left alone.
    fn revive_document_browser(
        &mut self,
        id: &str,
        browser: &Entity<DocumentBrowser>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.document_tabs.started.insert(id.to_string()) {
            self.start_document_browser(id, browser, window, cx);
            return;
        }
        let reload = {
            let browser = browser.read(cx);
            browser.is_started() && !browser.is_loading() && !browser.is_closed() && browser.activation_needs_load()
        };
        if reload {
            browser.update(cx, |browser, cx| browser.refresh(cx).detach());
        }
    }

    /// The browser's Retry before any page loaded: connect and start again unless that is already running.
    fn retry_document_browser(
        &mut self,
        id: &str,
        browser: &Entity<DocumentBrowser>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        browser.update(cx, |browser, cx| browser.clear_error(cx));
        if self.document_tabs.started.insert(id.to_string()) {
            self.start_document_browser(id, browser, window, cx);
        }
    }

    /// A restored `mongo` record the browser cannot show stays parked, written back untouched: a DynamoDB table
    /// (Vue writes `mongo`-mode tabs for them too, `RH:1527-1536`) or a connection that is no longer MongoDB.
    pub(super) fn is_parked_document_record(&self, record: &TabRecord) -> bool {
        if record.mode.as_str() != crate::document::tab::MONGO_TAB_MODE {
            return false;
        }
        if record.table_type() == Some("DYNAMODB TABLE") {
            return true;
        }
        self.saved_config(&record.connection_id).is_some_and(|config| config.db_type.as_str() != "mongodb")
    }

    /// The browser of tab `id`, if it is a `mongo` tab.
    pub fn document_browser(&self, id: &str) -> Option<Entity<DocumentBrowser>> {
        self.contents.get(id).and_then(|content| content.document().cloned())
    }

    /// The one place a [`DocumentBrowser`] is made (a new tab and the restore). Its saved connection
    /// is applied; the tab's activity follows it (`sync_data_tab`'s counterpart) and its state changes
    /// arm the open-tabs save.
    fn build_document_browser(
        &mut self,
        id: &str,
        target: DocumentTarget,
        services: Services,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Entity<DocumentBrowser>, Vec<Subscription>) {
        let config = self.saved_config(&target.connection_id);
        let executor = self.executor_for(cx);
        let browser = cx.new(|cx| DocumentBrowser::new(target, services, executor, window, cx));
        browser.update(cx, |browser, cx| browser.set_connection(config, cx));
        let tab_id = id.to_string();
        let observe = cx.observe(&browser, move |this, browser, cx| this.sync_document_tab(&tab_id, &browser, cx));
        let retry_id = id.to_string();
        let events =
            cx.subscribe_in(&browser, window, move |this, browser, event: &DocumentBrowserEvent, window, cx| {
                if matches!(event, DocumentBrowserEvent::RetryRequested) {
                    this.retry_document_browser(&retry_id, browser, window, cx);
                }
                this.schedule_open_tabs_save(cx);
            });
        (browser, vec![observe, events])
    }

    /// `ensureConnected`, then the first load. A connection that did not open shows its error in the
    /// browser, translated as `connect_and_open_data` does.
    fn start_document_browser(
        &mut self,
        id: &str,
        browser: &Entity<DocumentBrowser>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let connection_id = browser.read(cx).target().connection_id.clone();
        let weak = browser.downgrade();
        let tab_id = id.to_string();
        self.when_connected(
            &connection_id,
            move |this, result, _, cx| {
                if result.is_err() {
                    // Not started: the next activation, a click on the collection or Retry connects again.
                    this.document_tabs.started.remove(&tab_id);
                }
                let _ = weak.update(cx, |browser, cx| match result {
                    Ok(()) => browser.start(cx).detach(),
                    Err(message) => {
                        let text = match cx.try_global::<crate::i18n::I18n>().cloned() {
                            Some(i18n) => crate::i18n::backend_errors::translate_backend_error(
                                &|key: &str, args: &[(&str, &str)]| i18n.translate(key, args),
                                &message,
                            ),
                            None => message,
                        };
                        browser.show_error(&text, cx);
                    }
                });
            },
            window,
            cx,
        );
    }

    /// The tab's activity follows its browser: the run flag and the grid's pending edit count.
    fn sync_document_tab(&mut self, id: &str, browser: &Entity<DocumentBrowser>, cx: &mut Context<Self>) {
        let (is_executing, pending_changes) = {
            let browser = browser.read(cx);
            (browser.is_executing(), browser.pending_change_count(cx))
        };
        let changed = self.tab_store.read(cx).tab(id).is_some_and(|tab| {
            tab.activity.is_executing != is_executing || tab.activity.pending_changes != pending_changes
        });
        if !changed {
            return;
        }
        self.tab_store.update(cx, |store, cx| {
            if let Some(tab) = store.tab_mut(id) {
                tab.activity = TabActivity { is_executing, pending_changes, ..tab.activity.clone() };
            }
            cx.notify();
        });
    }

    /// A restored `mongo` tab (`applyRestoredOpenTabs`): the browser is built now and starts on its first
    /// activation (R6 of P3.4, [`Self::sync_document_front`]). `None` when the connection is gone or the
    /// record names no collection.
    pub(super) fn restore_document_content(
        &mut self,
        record: &TabRecord,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<(TabContent, Vec<Subscription>)> {
        self.saved_config(&record.connection_id)?;
        let target = target_of_record(record)?;
        let services = cx.try_global::<Services>()?.clone();
        let (browser, subscriptions) = self.build_document_browser(&record.id, target, services, window, cx);
        Some((TabContent::Document(browser), subscriptions))
    }

    /// `onActivated` / `onDeactivated` of the collection tabs, and the first start of a restored one. A tab
    /// is visible while it is the active tab of any group and the settings page is not covering the editor
    /// area.
    pub(super) fn sync_document_front(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let is_document = |id: &TabId, this: &Self| matches!(this.contents.get(id), Some(TabContent::Document(_)));
        let mut front: HashSet<TabId> = HashSet::new();
        if !self.settings.active {
            for group in self.tab_store.read(cx).groups() {
                if let Some(id) = group.active_tab_id.as_ref().filter(|id| is_document(id, self)) {
                    front.insert(id.clone());
                }
            }
            if let Some(id) = self.active_tab_id(cx).filter(|id| is_document(id, self)) {
                front.insert(id);
            }
        }
        let previous = std::mem::replace(&mut self.document_tabs.front, front.clone());
        let mut leaving: Vec<TabId> = previous.difference(&front).cloned().collect();
        leaving.sort();
        for id in leaving {
            let Some(browser) = self.document_browser(&id) else { continue };
            browser.update(cx, |browser, cx| browser.on_deactivated(cx));
            // The tab is hidden now: it joins the tabs that keep rows, and the least recent ones beyond the bound
            // (or this one, over 2,000 rows) let go of theirs.
            let rows = {
                let browser = browser.read(cx);
                browser.holds_payload().then(|| browser.documents().len())
            };
            let Some(rows) = rows else { continue };
            for dropped in self.document_tabs.hidden.keep(&id, rows) {
                if let Some(browser) = self.document_browser(&dropped) {
                    browser.update(cx, |browser, cx| browser.drop_payload(cx));
                }
            }
        }
        let mut entering: Vec<TabId> = front.difference(&previous).cloned().collect();
        entering.sort();
        for id in entering {
            let Some(browser) = self.document_browser(&id) else { continue };
            // A visible tab is not a hidden payload: its entry returns when it is hidden again.
            self.document_tabs.hidden.forget(&id);
            browser.update(cx, |browser, cx| browser.on_activated(cx));
            self.revive_document_browser(&id, &browser, window, cx);
        }
    }
}
