//! The regular tab's context menu (`CustomContextMenu` around each pill and each overflow row,
//! `EditorGroupTabBar.vue:1530`, `:1690`): the entries come from [`crate::tabs::menu::tab_menu`],
//! the rows are the shared [`ContextMenu`] widget.
//!
//! Every close runs through `Workspace::request_close_tabs` (the batch dirty prompt), by way of
//! [`EditorGroupEvent`].

use std::time::Duration;

use gpui_kit::{Context, Pixels, Point, Window};

use super::super::editor_group::{EditorGroup, EditorGroupEvent};
use super::super::title_bar::Toast;
use crate::i18n::{t, t_args};
use crate::settings::editor::EditorSettingsView;
use crate::sidebar::layout::SidebarLayout;
use crate::tabs::groups::SplitDirection;
use crate::tabs::menu::{sidebar_target, tab_menu, TabMenuAction, TabMenuCtx, TabMenuEntry};
use crate::tabs::model::{CloseKind, TabId};
use crate::tabs::presentation::connection_group_path;
use crate::tabs::presentation::{display_title, TabCtx};
use crate::widgets::context_menu::MenuItem;

/// What a row carries: the tab it was opened on and the action.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TabMenuRequest {
    pub tab: TabId,
    pub action: TabMenuAction,
}

/// `toast(t("connection.copied"), 2000)`.
const COPIED_TOAST: Duration = Duration::from_millis(2000);

/// The rows of `entries` for `tab`.
pub fn menu_items(
    tab: &TabId,
    entries: &[TabMenuEntry],
    label: &dyn Fn(&str) -> String,
) -> Vec<MenuItem<TabMenuRequest>> {
    entries
        .iter()
        .map(|entry| {
            if entry.separator {
                return MenuItem::separator();
            }
            let mut item = MenuItem::new(label(entry.label_key));
            item.icon = entry.icon;
            item.disabled = !entry.is_enabled();
            item.destructive = entry.destructive;
            item.action = entry.action.map(|action| TabMenuRequest { tab: tab.clone(), action });
            item
        })
        .collect()
}

impl EditorGroup {
    /// The entries `getTabMenuItems(tab)` returns for a tab of this group.
    pub fn tab_menu_entries(&self, tab_id: &str, cx: &gpui_kit::App) -> Vec<TabMenuEntry> {
        // `hasTabsToLeft` / `hasTabsToRight` read the display order (`TB:1043-1061`).
        let order = self.display_order(cx);
        let store = self.store().read(cx);
        let Some(tab) = store.tab(tab_id) else { return Vec::new() };
        let group_index = store.groups().iter().position(|group| group.id == self.group_id()).unwrap_or(0);
        let settings = cx.try_global::<EditorSettingsView>();
        let ctx = TabMenuCtx {
            store,
            tab,
            display_order: &order,
            compact: settings.is_some_and(EditorSettingsView::compact_tab_title),
            can_locate: sidebar_target(tab).is_some(),
            group_mode_on: settings.is_some_and(|settings| settings.tab_group_mode() != "none"),
            group_index,
        };
        tab_menu(&ctx)
    }

    /// `onContextMenu`: opens the menu for `tab_id` at the pointer.
    pub fn open_tab_menu(
        &mut self,
        tab_id: &str,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let entries = self.tab_menu_entries(tab_id, cx);
        let items = menu_items(&tab_id.to_string(), &entries, &|key| t(cx, key).to_string());
        self.tab_menu_entity().update(cx, |menu, cx| menu.open(position, items, window, cx));
    }

    /// A row was chosen.
    pub(in crate::workspace) fn run_tab_menu(
        &mut self,
        request: TabMenuRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let TabMenuRequest { tab, action } = request;
        match action {
            // `toggleCompactTabTitle`.
            TabMenuAction::ToggleCompactTitles => {
                let compact = cx.try_global::<EditorSettingsView>().is_some_and(EditorSettingsView::compact_tab_title);
                super::set_compact_tab_title(!compact, cx);
            }
            TabMenuAction::Rename => {
                self.start_rename(&tab, window, cx);
            }
            TabMenuAction::Duplicate => cx.emit(EditorGroupEvent::Duplicate(tab)),
            TabMenuAction::CopyName => self.copy_tab_name(&tab, cx),
            TabMenuAction::Locate => cx.emit(EditorGroupEvent::Locate(tab)),
            TabMenuAction::TogglePin => cx.emit(EditorGroupEvent::TogglePinned(tab)),
            TabMenuAction::CloseOthers => {
                let ids = self.store().read(cx).close_set(&tab, CloseKind::Others, &[]);
                // `closeOtherTabsState`: the target stays, and is the active tab.
                cx.emit(EditorGroupEvent::CloseKeeping { ids, active: Some(tab) });
            }
            TabMenuAction::CloseLeft | TabMenuAction::CloseRight => {
                let kind = if action == TabMenuAction::CloseLeft { CloseKind::Left } else { CloseKind::Right };
                // `tabsToLeftInDisplayOrder` / `tabsToRightInDisplayOrder` (`TB:1043-1061`).
                let order = self.display_order(cx);
                let (ids, active) = {
                    let store = self.store().read(cx);
                    let ids = store.close_set(&tab, kind, &order);
                    // `finalActiveTabId`: the active tab unless it is closing, else the target.
                    let active = match store.active_tab_id() {
                        Some(active) if !ids.iter().any(|id| id == active) => active.to_string(),
                        _ => tab,
                    };
                    (ids, active)
                };
                cx.emit(EditorGroupEvent::CloseKeeping { ids, active: Some(active) });
            }
            TabMenuAction::CloseAll => {
                let ids = self.store().read(cx).close_set(&tab, CloseKind::All, &[]);
                cx.emit(EditorGroupEvent::Close(ids));
            }
            TabMenuAction::Close => cx.emit(EditorGroupEvent::Close(vec![tab])),
            // `closeTabGroup(tab)`: the pane's cluster of the tab's semantic group.
            TabMenuAction::CloseGroup => self.close_semantic_group(&tab, cx),
            // `TB:1109-1138`: straight to the store (`splitTabRight` / `splitTabDown`, `setOrientation`,
            // `unsplitTab`); the workspace's group panes follow the store.
            TabMenuAction::SplitRight | TabMenuAction::SplitDown => {
                let dir =
                    if action == TabMenuAction::SplitRight { SplitDirection::Right } else { SplitDirection::Down };
                self.store().update(cx, |store, cx| {
                    if store.split(&tab, dir, crate::tabs::model::new_tab_id()) {
                        cx.notify();
                    }
                });
            }
            TabMenuAction::ChangeSplitDirection => self.store().update(cx, |store, cx| {
                store.set_orientation(store.orientation().flipped());
                cx.notify();
            }),
            TabMenuAction::Unsplit => self.store().update(cx, |store, cx| {
                if store.unsplit(&tab) {
                    cx.notify();
                }
            }),
            // Detached windows are P7 (ruling R6): the row is drawn disabled.
            TabMenuAction::OpenInNewWindow => {}
        }
    }

    /// `copyToClipboard(tabDisplayTitle(tab, t))` then the toast `connection.copied` (2 s).
    fn copy_tab_name(&mut self, tab_id: &str, cx: &mut Context<Self>) {
        let title = {
            let store = self.store().read(cx);
            let Some(tab) = store.tab(tab_id) else { return };
            let workspace = self.workspace().upgrade();
            let workspace = workspace.as_ref().map(|workspace| workspace.read(cx));
            let connection = workspace.and_then(|workspace| workspace.saved_connection(&tab.connection_id));
            let path = workspace
                .and_then(|workspace| workspace.sidebar_layout_value())
                .map(|value| SidebarLayout::from_value(Some(value)))
                .and_then(|layout| connection_group_path(&layout, &tab.connection_id))
                .map(|path| path.join(" / "));
            let translate = |key: &str, args: &[(&str, &str)]| t_args(cx, key, args).to_string();
            let compact = cx.try_global::<EditorSettingsView>().is_some_and(EditorSettingsView::compact_tab_title);
            display_title(&TabCtx { tab, connection, group_path: path.as_deref() }, compact, &translate)
        };
        cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(title));
        Toast::show(t(cx, "connection.copied"), COPIED_TOAST, cx);
    }
}
