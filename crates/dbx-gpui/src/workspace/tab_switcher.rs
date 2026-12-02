//! Tab history and the Ctrl+Tab switcher (P2.7 Task 3).
//!
//! - History (`App.vue:412-413`, `:1245-1262`, `:2997-3009`): the workspace records every active
//!   tab change in a [`TabNavigationHistory`] (100 entries); `TabHistoryBack` / `TabHistoryForward`
//!   walk it, skipping closed tabs and the active one.
//! - The switcher (`components/tabs/TabSwitcherDialog.vue`, `App.vue:3011-3069`): the shortcut
//!   (`tabSwitcher`, default `Ctrl+Tab`) opens an overlay of the tabs in most-recently-used order
//!   with the previous tab highlighted. While it is open the shortcut (Shift reverses), the arrows,
//!   Enter and Escape are consumed before any other binding (Vue's capture-phase keydown), and
//!   releasing the keys that opened it, losing the window's focus or an outside press ends it:
//!   release commits, Escape, blur and the backdrop cancel.
//!
//! The pure rules are in [`crate::tabs::navigation`].

use crate::workspace::metrics::{ds, ds_px};
use std::collections::BTreeSet;

use gpui_kit::base::{Root, RootPlugin};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    anchored, deferred, div, point, prelude::*, px, rgb, App, BoxShadow, Context, Div, Entity, EventEmitter,
    FontWeight, Global, Hsla, MouseButton, ScrollHandle, SharedString, Stateful, Subscription, WeakEntity, Window,
};

use super::Workspace;
use crate::database_icon::{connection_icon_type, database_icon};
use crate::i18n::{t, t_args};
use crate::query::target::connection_display_name;
use crate::settings::editor::{EditorSettingsView, Platform};
use crate::sidebar::actions::KeyInput;
use crate::sidebar::view::parse_connection_color;
use crate::tabs::model::{TabId, TabStore};
use crate::tabs::navigation::{
    initial_selection, move_selection, switcher_order, SwitcherCommand, SwitcherKeyboard, TabNavigationHistory,
};
use crate::tabs::presentation::{display_title, mode_label, TabCtx};
use crate::theme::{with_opacity, DbxTheme};

/// `w-[420px]`.
pub const CARD_WIDTH: f32 = 420.;
/// `pt-[18vh]`.
pub const TOP_FRACTION: f32 = 0.18;

/// The history of visited tabs, with the observer that records them (`watch(activeTabId)`).
pub(super) struct TabNav {
    pub history: TabNavigationHistory,
    last_active: Option<TabId>,
    _observer: Subscription,
}

impl TabNav {
    pub fn new(store: &Entity<TabStore>, cx: &mut Context<Workspace>) -> Self {
        let observer = cx.observe(store, |this: &mut Workspace, store, cx| {
            let active = store.read(cx).active_tab_id().map(str::to_string);
            if active != this.tab_nav.last_active {
                this.tab_nav.last_active = active.clone();
                this.tab_nav.history.on_active_changed(active.as_deref());
            }
        });
        TabNav { history: TabNavigationHistory::new(), last_active: None, _observer: observer }
    }
}

/// One row of the overlay.
#[derive(Clone, Debug, PartialEq)]
pub struct SwitcherRow {
    pub id: TabId,
    pub title: String,
    /// `connectionDisplayName` and, with a database, ` · database`.
    pub subtitle: String,
    pub mode_label: String,
    /// `connectionIconType(getConfig(tab.connectionId))`.
    pub icon_type: String,
    /// `connectionColor(tab.connectionId)` as `rgb`.
    pub color: Option<[u8; 3]>,
}

/// The keys of an open switcher, as the modifiers GPUI reports: which of the remembered release
/// keys are no longer held (`handleKeyup`, for a modifier the key-up is a modifiers change).
pub fn modifier_released(release: &BTreeSet<String>, control: bool, meta: bool, alt: bool, shift: bool) -> bool {
    release.iter().any(|key| match key.as_str() {
        "Control" => !control,
        "Meta" => !meta,
        "Alt" => !alt,
        "Shift" => !shift,
        _ => false,
    })
}

/// What the switcher asks of the workspace. The workspace subscribes and handles it after the
/// switcher's update has finished, so a commit never updates the workspace while it (or the
/// switcher) is still leased: a commit can start inside a workspace listener (P2.7 review B1).
#[derive(Clone, Debug, PartialEq)]
pub enum TabSwitcherEvent {
    /// `activateTab(id)` for the committed or clicked row.
    Activate(TabId),
}

pub struct TabSwitcher {
    open: bool,
    rows: Vec<SwitcherRow>,
    selected: isize,
    /// `formatShortcutDisplay(shortcuts.tabSwitcher)`.
    hint: String,
    shortcut: String,
    mac: bool,
    keyboard: SwitcherKeyboard,
    scroll: ScrollHandle,
    _activation: Subscription,
}

impl EventEmitter<TabSwitcherEvent> for TabSwitcher {}

impl TabSwitcher {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        // `window.addEventListener("blur", ...)`: losing the window cancels.
        let activation = cx.observe_window_activation(window, |this, window, cx| {
            if !window.is_window_active() {
                this.deactivate(cx);
            }
        });
        TabSwitcher {
            open: false,
            rows: Vec::new(),
            selected: 0,
            hint: String::new(),
            shortcut: String::new(),
            mac: true,
            keyboard: SwitcherKeyboard::default(),
            scroll: ScrollHandle::new(),
            _activation: activation,
        }
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn rows(&self) -> &[SwitcherRow] {
        &self.rows
    }

    pub fn selected(&self) -> isize {
        self.selected
    }

    pub fn hint(&self) -> &str {
        &self.hint
    }

    /// `handleTabSwitcherShortcut`: opens with the previous tab highlighted, or, when open, moves.
    /// `false` without tabs.
    pub fn open_or_move(
        &mut self,
        direction: isize,
        opening: &KeyInput,
        rows: Vec<SwitcherRow>,
        shortcut: String,
        hint: String,
        mac: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        if rows.is_empty() && !self.open {
            return false;
        }
        if self.open {
            self.selected = move_selection(self.selected, direction, self.rows.len());
        } else {
            self.keyboard.remember_opening(&shortcut, opening, mac);
            self.selected = initial_selection(rows.len()) as isize;
            self.rows = rows;
            self.shortcut = shortcut;
            self.hint = hint;
            self.mac = mac;
            self.open = true;
        }
        self.scroll_to_selection();
        cx.notify();
        true
    }

    fn scroll_to_selection(&self) {
        if let Ok(index) = usize::try_from(self.selected) {
            self.scroll.scroll_to_item(index);
        }
    }

    /// `closeTabSwitcher(commit)`.
    pub fn close(&mut self, commit: bool, cx: &mut Context<Self>) {
        self.keyboard.reset();
        if !self.open {
            return;
        }
        self.open = false;
        cx.notify();
        if !commit {
            return;
        }
        let Some(row) = usize::try_from(self.selected).ok().and_then(|index| self.rows.get(index)) else { return };
        self.activate(row.id.clone(), cx);
    }

    fn activate(&self, id: TabId, cx: &mut Context<Self>) {
        cx.emit(TabSwitcherEvent::Activate(id));
    }

    /// `handleTabSwitcherSelect`: a click on a row activates it.
    pub fn select(&mut self, id: TabId, cx: &mut Context<Self>) {
        self.keyboard.reset();
        self.open = false;
        cx.notify();
        self.activate(id, cx);
    }

    /// A key press while open (Vue's capture-phase handler). `true` when it was consumed.
    pub fn keydown(&mut self, input: &KeyInput, cx: &mut Context<Self>) -> bool {
        if !self.open {
            return false;
        }
        let Some(command) = self.keyboard.keydown(input, &self.shortcut, self.mac) else { return false };
        self.run(command, cx);
        true
    }

    fn run(&mut self, command: SwitcherCommand, cx: &mut Context<Self>) {
        match command {
            SwitcherCommand::Move(direction) => {
                self.selected = move_selection(self.selected, direction, self.rows.len());
                self.scroll_to_selection();
                cx.notify();
            }
            SwitcherCommand::Commit => self.close(true, cx),
            SwitcherCommand::Cancel => self.close(false, cx),
        }
    }

    /// `handleKeyup`: a key-up of one of the remembered keys commits.
    pub fn keyup(&mut self, key: &str, cx: &mut Context<Self>) {
        if !self.open {
            return;
        }
        if let Some(command) = self.keyboard.keyup(key) {
            self.run(command, cx);
        }
    }

    /// A modifiers change: a remembered modifier was released.
    pub fn modifiers_changed(&mut self, control: bool, meta: bool, alt: bool, shift: bool, cx: &mut Context<Self>) {
        if self.open && modifier_released(self.keyboard.release_set(), control, meta, alt, shift) {
            self.keyboard.reset();
            self.run(SwitcherCommand::Commit, cx);
        }
    }

    /// Blur or a hidden window (`cancelForDeactivation`).
    pub fn deactivate(&mut self, cx: &mut Context<Self>) {
        if let Some(command) = self.keyboard.deactivate(self.open) {
            self.run(command, cx);
        }
    }
}

/// The switcher the keystroke interceptor feeds.
struct CurrentSwitcher(WeakEntity<TabSwitcher>);

impl Global for CurrentSwitcher {}

/// The last non-modifier key press (Vue's `rememberOpeningEvent(e)` reads the keydown event; the
/// action that opens the switcher does not carry it).
#[derive(Default)]
struct LastKey(Option<KeyInput>);

impl Global for LastKey {}

pub(super) fn register(switcher: &Entity<TabSwitcher>, cx: &mut App) {
    cx.set_global(CurrentSwitcher(switcher.downgrade()));
}

/// The open switcher, if any (no entity of the caller is leased while it is updated).
fn with_open_switcher(cx: &mut App, f: impl FnOnce(&mut TabSwitcher, &mut Context<TabSwitcher>)) {
    let Some(switcher) = cx.try_global::<CurrentSwitcher>().and_then(|current| current.0.upgrade()) else {
        return;
    };
    if switcher.read(cx).is_open() {
        switcher.update(cx, f);
    }
}

/// Vue's window-level `keyup` (`App.vue:3411`, `handleKeyup`): the release listeners sit on the
/// window `Root`'s surface, the ancestor of the workspace and of every dialog layer, so a release
/// commits wherever the focus is — also inside a modal dialog (P2.7 review B6). A `RootPlugin`'s
/// `style` hook is the only place an app can add listeners to that surface; the plugin renders
/// nothing. The listeners lease no view: the switcher is updated directly and it hands the commit
/// to the workspace through [`TabSwitcherEvent`].
struct SwitcherRelease;

impl Render for SwitcherRelease {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

impl RootPlugin for SwitcherRelease {
    fn style(&self, surface: &mut Stateful<Div>, _: &mut Window, _: &mut App) {
        let interactivity = surface.interactivity();
        interactivity.on_modifiers_changed(|event, _, cx| {
            let modifiers = event.modifiers;
            with_open_switcher(cx, |switcher, cx| {
                switcher.modifiers_changed(modifiers.control, modifiers.platform, modifiers.alt, modifiers.shift, cx)
            });
        });
        interactivity.on_key_up(|event, _, cx| {
            let key = KeyInput::from_keystroke(&event.keystroke).key;
            with_open_switcher(cx, |switcher, cx| switcher.keyup(&key, cx));
        });
    }
}

/// Registers the window-level release listeners. Roots capture plugins when they are built, so this
/// runs before the window opens (`main` calls `workspace::init` first).
pub(crate) fn register_release_listeners(cx: &mut App) {
    Root::register_plugin::<SwitcherRelease>(cx, |_, _| SwitcherRelease);
}

/// The capture-phase `keydown` (`handleTabSwitcherKeydownCapture`): while the switcher is open its
/// keys are consumed before any binding runs.
pub(super) fn init(cx: &mut App) {
    register_release_listeners(cx);
    cx.set_global(LastKey::default());
    cx.intercept_keystrokes(|event, _, cx| {
        if event.keystroke.is_modifier_key() {
            return;
        }
        let input = KeyInput::from_keystroke(&event.keystroke);
        cx.set_global(LastKey(Some(input.clone())));
        let Some(switcher) = cx.try_global::<CurrentSwitcher>().and_then(|current| current.0.upgrade()) else {
            return;
        };
        if !switcher.read(cx).is_open() {
            return;
        }
        if switcher.update(cx, |switcher, cx| switcher.keydown(&input, cx)) {
            cx.stop_propagation();
        }
    })
    .detach();
}

impl Workspace {
    /// The switcher overlay.
    pub fn tab_switcher(&self) -> &Entity<TabSwitcher> {
        &self.tab_switcher
    }

    /// `activateTabFromHistory` (`App.vue:2997-3009`): `-1` back, `1` forward.
    pub fn navigate_tab_history(&mut self, direction: isize, cx: &mut Context<Self>) -> bool {
        let (ids, current) = {
            let store = self.tab_store.read(cx);
            (
                store.tabs().iter().map(|tab| tab.id.clone()).collect::<BTreeSet<_>>(),
                store.active_tab_id().map(str::to_string),
            )
        };
        let Some((id, before)) = self.tab_nav.history.navigate(direction, &|id| ids.contains(id), current.as_deref())
        else {
            return false;
        };
        if self.contents.contains_key(&id) {
            self.focus_tab(&id, cx);
            true
        } else {
            self.tab_nav.history.rollback(before);
            false
        }
    }

    /// The overlay's rows in most-recently-used order (`tabSwitcherTabs`).
    fn switcher_rows(&self, cx: &App) -> Vec<SwitcherRow> {
        let store = self.tab_store.read(cx);
        let translate = |key: &str, args: &[(&str, &str)]| t_args(cx, key, args).to_string();
        let compact = cx.try_global::<EditorSettingsView>().is_some_and(EditorSettingsView::compact_tab_title);
        switcher_order(store.recent_tab_ids(), store.tabs())
            .iter()
            .filter_map(|id| store.tab(id))
            .map(|tab| {
                let connection = self.saved_connection(&tab.connection_id);
                let ctx = TabCtx { tab, connection, group_path: None };
                let name = connection_display_name(connection, &tab.connection_id);
                let subtitle = if tab.database.is_empty() { name } else { format!("{name} · {}", tab.database) };
                SwitcherRow {
                    id: tab.id.clone(),
                    title: display_title(&ctx, compact, &translate),
                    subtitle,
                    mode_label: mode_label(&ctx, &translate),
                    icon_type: connection
                        .map(|config| connection_icon_type(config.db_type.as_str(), config.driver_profile.as_deref()))
                        .unwrap_or_default()
                        .to_string(),
                    color: connection
                        .and_then(|config| config.color.as_deref())
                        .filter(|color| !color.is_empty())
                        .and_then(parse_connection_color),
                }
            })
            .collect()
    }

    /// The `tabSwitcher` shortcut (`direction` 1) or its Shift variant (`-1`).
    pub fn open_tab_switcher(&mut self, direction: isize, cx: &mut Context<Self>) -> bool {
        let rows = self.switcher_rows(cx);
        let (shortcut, hint, mac) = match cx.try_global::<EditorSettingsView>() {
            Some(settings) => (
                settings.shortcut("tabSwitcher").unwrap_or_default(),
                settings.shortcut_label("tabSwitcher"),
                settings.platform() == Platform::Mac,
            ),
            None => ("Ctrl+Tab".to_string(), "Ctrl+Tab".to_string(), cfg!(target_os = "macos")),
        };
        let opening = cx.try_global::<LastKey>().and_then(|last| last.0.clone()).unwrap_or_default();
        let opening = if opening.key.is_empty() {
            KeyInput { ctrl: true, key: "Tab".into(), ..KeyInput::default() }
        } else {
            opening
        };
        self.tab_switcher
            .update(cx, |switcher, cx| switcher.open_or_move(direction, &opening, rows, shortcut, hint, mac, cx))
    }
}

/// `tabRowStyle`: the connection colour at 28 % (selected) or 7 %, with a 3 px inset bar.
fn row_wash(color: [u8; 3], selected: bool, rem: gpui_kit::Pixels) -> (gpui_kit::Rgba, BoxShadow) {
    let base = rgb(u32::from(color[0]) << 16 | u32::from(color[1]) << 8 | u32::from(color[2]));
    let shadow = BoxShadow {
        color: Hsla::from(base),
        offset: point(ds(3.).to_pixels(rem), px(0.)),
        blur_radius: px(0.),
        spread_radius: px(0.),
        inset: true,
    };
    (with_opacity(base, if selected { 0.28 } else { 0.07 }), shadow)
}

impl Render for TabSwitcher {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.open {
            return div().into_any_element();
        }
        let theme = DbxTheme::get(cx);
        let viewport = window.viewport_size();
        let muted = theme.muted_foreground;
        let selected = self.selected;
        let rows = self.rows.iter().enumerate().map(|(index, row)| {
            let active = index as isize == selected;
            let id = row.id.clone();
            let hover_id = index;
            let click_id = id.clone();
            let hover_bg = with_opacity(theme.muted, 0.6);
            let (accent, accent_fg) = (theme.accent, theme.accent_foreground);
            let wash = row.color.map(|color| row_wash(color, active, window.rem_size()));
            let selector = format!("tab-switcher-row-{id}");
            let subtitle = row.subtitle.clone();
            h_flex()
                .id(SharedString::from(selector.clone()))
                .debug_selector(move || selector.clone())
                .w_full()
                .items_center()
                .gap_2()
                .px_2()
                .py(ds(6.))
                .rounded(theme.radius_md)
                .cursor_pointer()
                .map(|row| match &wash {
                    Some((background, shadow)) => {
                        row.bg(*background).shadow(vec![shadow.clone()]).when(active, |row| row.text_color(accent_fg))
                    }
                    None if active => row.bg(accent).text_color(accent_fg),
                    None => row.hover(move |style| style.bg(hover_bg)),
                })
                .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                    // `@mouseenter="emit('update:selectedIndex', index)"`.
                    if *hovered && this.selected != hover_id as isize {
                        this.selected = hover_id as isize;
                        cx.notify();
                    }
                }))
                .on_click(cx.listener(move |this, _, _, cx| this.select(click_id.clone(), cx)))
                .child(div().size(ds(16.)).flex_shrink_0().child(database_icon(&row.icon_type, ds(16.), cx)))
                .child(
                    v_flex()
                        .min_w_0()
                        .flex_1()
                        .child(
                            div()
                                .truncate()
                                .text_size(ds(14.))
                                .line_height(ds(20.))
                                .font_weight(FontWeight::MEDIUM)
                                .child(row.title.clone()),
                        )
                        .child(
                            div().truncate().text_size(ds(12.)).line_height(ds(16.)).text_color(muted).child(subtitle),
                        ),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .rounded(ds(4.))
                        .bg(theme.muted)
                        .px(ds(6.))
                        .py(ds(2.))
                        .text_size(ds(10.))
                        .line_height(ds(15.))
                        .text_color(muted)
                        .child(row.mode_label.clone()),
                )
        });
        let kbd = |label: SharedString| {
            div()
                .rounded(ds(4.))
                .bg(theme.muted)
                .px(ds(6.))
                .py(ds(2.))
                .text_size(ds(12.))
                .line_height(ds(16.))
                .child(label)
        };
        let card = v_flex()
            .id("tab-switcher")
            .debug_selector(|| "tab-switcher".into())
            .w(ds_px(CARD_WIDTH, window).min(viewport.width - ds_px(32., window)))
            .overflow_hidden()
            .rounded(theme.radius_lg)
            .border_1()
            .border_color(theme.border)
            .bg(theme.popover)
            .text_color(theme.popover_foreground)
            .shadow_2xl()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .border_b_1()
                    .border_color(theme.border)
                    .px_3()
                    .py_2()
                    .text_size(ds(12.))
                    .line_height(ds(16.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(muted)
                    .child(t(cx, "tabs.switcherTitle")),
            )
            .child(
                v_flex()
                    .id("tab-switcher-list")
                    .max_h(viewport.height * 0.6)
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .p_1()
                    .children(rows),
            )
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .border_t_1()
                    .border_color(theme.border)
                    .px_3()
                    .py(ds(6.))
                    .text_size(ds(12.))
                    .line_height(ds(16.))
                    .text_color(muted)
                    .child(
                        h_flex()
                            .debug_selector(|| "tab-switcher-hint".into())
                            .gap_1()
                            .items_center()
                            .child(kbd(SharedString::from(self.hint.clone())))
                            .child(t(cx, "tabs.switcherHint")),
                    )
                    .child(h_flex().gap_1().items_center().child(kbd("Esc".into())).child(t(cx, "quickOpen.close"))),
            );

        deferred(
            anchored().position(point(px(0.), px(0.))).child(
                div()
                    .id("tab-switcher-backdrop")
                    .debug_selector(|| "tab-switcher-backdrop".into())
                    .w(viewport.width)
                    .h(viewport.height)
                    .occlude()
                    .flex()
                    .items_start()
                    .justify_center()
                    .pt(viewport.height * TOP_FRACTION)
                    // `@mousedown.self="emit('update:open', false)"`: an outside press cancels.
                    .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| this.close(false, cx)))
                    .child(card),
            ),
        )
        .with_priority(5)
        .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn release_of_a_remembered_modifier_commits() {
        let release: BTreeSet<String> = ["Control".to_string()].into();
        assert!(!modifier_released(&release, true, false, false, false));
        assert!(modifier_released(&release, false, false, false, false));
        let meta: BTreeSet<String> = ["Meta".to_string(), "Shift".to_string()].into();
        assert!(modifier_released(&meta, false, true, false, false), "Shift let go");
        assert!(!modifier_released(&meta, false, true, false, true));
        // A plain key (`F6`) is released by a key-up, not a modifiers change.
        let key: BTreeSet<String> = ["F6".to_string()].into();
        assert!(!modifier_released(&key, false, false, false, false));
    }

    #[test]
    fn row_wash_uses_28_and_7_percent() {
        let (selected, _) = row_wash([255, 0, 0], true, px(16.));
        let (idle, shadow) = row_wash([255, 0, 0], false, px(16.));
        assert!((selected.a - 0.28).abs() < 1e-4);
        assert!((idle.a - 0.07).abs() < 1e-4);
        assert!(shadow.inset && shadow.offset == point(px(3.), px(0.)));
    }
}
