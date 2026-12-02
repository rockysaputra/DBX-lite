//! `components/ui/CustomContextMenu.vue`: the menu that opens at the pointer.
//!
//! One [`ContextMenu`] entity per screen is opened with [`ContextMenu::open`]. Generic over the
//! action a row carries, so the grid and the tabs can reuse it. The metrics are Vue's, not
//! gpui-component's `PopupMenu`:
//! - main panel: `min-w-40` (160 px), `rounded-md p-1`, `ring-1 ring-foreground/10`, `shadow-lg`;
//! - submenu panel: `min-w-56` (224 px), at most `min(420px, 100vh - 16px)` tall;
//! - rows: `gap-2 rounded-md px-2 py-1 text-[13px] leading-4`, a 16 px icon slot, `Check` replacing
//!   the icon when `checked`, 50% opacity when disabled, `text-destructive` +
//!   `hover:bg-destructive/10` for destructive rows, `hover:bg-accent` for the others;
//! - separators: `-mx-1 my-1`, a 1 px line at `bg-border/70`, drawn as listed;
//! - shortcut keys: `ml-8`, each in a `font-mono text-[10px]` kbd.
//!
//! Behaviour (CCM:92-240): the menu opens at the pointer and moves inside the viewport with an 8 px
//! margin; it closes on a left pointer-down outside, on any key, on a scroll outside and on a window
//! resize. A submenu opens on hover at `right + 4` (flipping left when it does not fit) and closes
//! 150 ms after the pointer leaves its trigger unless the pointer is over it; clicking a trigger
//! does nothing; a disabled row ignores the pointer.

use crate::workspace::metrics::{ds, ds_px, ds_px_cx, rem_px};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    anchored, canvas, deferred, div, point, prelude::*, px, svg, App, Bounds, BoxShadow, Context, EventEmitter,
    MouseButton, Pixels, Point, Rgba, ScrollEvent, SharedString, Size, Subscription, Window,
};

use crate::icons::IconName;
use crate::settings::editor::{EditorSettingsView, Platform};
use crate::theme::{with_opacity, DbxTheme};

/// The viewport margin and the gap to a submenu (`margin = 8`, `gap = 4`, CCM:211-212).
const MARGIN: f32 = 8.;
const SUBMENU_GAP: f32 = 4.;
/// `setTimeout(…, 150)` of `scheduleSubClose` (CCM:183-190).
pub const SUBMENU_CLOSE_DELAY: Duration = Duration::from_millis(150);

/// Bumped when a keystroke interceptor takes a key (`cx.stop_propagation()`), which keeps the key
/// from the keystroke observers an open menu closes on. Open menus observe this global instead, so
/// any key still closes them (CCM:79-92).
#[derive(Default)]
pub struct InterceptedKeystroke(pub u64);

impl gpui_kit::Global for InterceptedKeystroke {}

/// Closes every open [`ContextMenu`]: a keystroke interceptor that took a key calls it.
pub fn close_menus_for_intercepted_key(cx: &mut App) {
    let next = cx.try_global::<InterceptedKeystroke>().map_or(1, |seen| seen.0.wrapping_add(1));
    cx.set_global(InterceptedKeystroke(next));
}

/// A row of a menu (`ContextMenuItem`).
#[derive(Clone, Debug, PartialEq)]
pub struct MenuItem<A> {
    pub label: SharedString,
    pub icon: Option<IconName>,
    pub shortcut: Option<String>,
    pub action: Option<A>,
    pub disabled: bool,
    pub destructive: bool,
    pub checked: bool,
    pub children: Vec<MenuItem<A>>,
    pub separator: bool,
    /// `indentLevel` (submenu rows only): `padding-inline-start = 0.5rem + level * 0.75rem`.
    pub indent: usize,
    /// The `title` attribute.
    pub title: Option<SharedString>,
}

impl<A> MenuItem<A> {
    pub fn new(label: impl Into<SharedString>) -> Self {
        MenuItem {
            label: label.into(),
            icon: None,
            shortcut: None,
            action: None,
            disabled: false,
            destructive: false,
            checked: false,
            children: Vec::new(),
            separator: false,
            indent: 0,
            title: None,
        }
    }

    pub fn separator() -> Self {
        MenuItem { separator: true, ..MenuItem::new("") }
    }
}

/// What the menu tells its owner.
#[derive(Clone, Debug, PartialEq)]
pub enum ContextMenuEvent<A> {
    /// An enabled leaf row was clicked (the menu is already closed).
    Activated(A),
    /// The menu closed without activating a row, or after one.
    Closed,
}

struct SubMenu {
    index: usize,
    anchor: Bounds<Pixels>,
    position: Point<Pixels>,
    adjusted: bool,
}

struct OpenMenu<A> {
    position: Point<Pixels>,
    items: Vec<MenuItem<A>>,
    adjusted: bool,
    sub: Option<SubMenu>,
}

pub struct ContextMenu<A: Clone + 'static> {
    open: Option<OpenMenu<A>>,
    /// The main panel and the submenu panel as last painted.
    main_bounds: Rc<Cell<Bounds<Pixels>>>,
    sub_bounds: Rc<Cell<Bounds<Pixels>>>,
    /// Each trigger row as last painted (the submenu anchor).
    row_bounds: Rc<RefCell<Vec<Bounds<Pixels>>>>,
    /// The pointer is over the submenu panel.
    sub_hovered: bool,
    /// Bumped to cancel a pending `scheduleSubClose`.
    close_generation: u64,
    /// The main panel's minimum width in design px (`min-w-40`, 160, unless set).
    min_width: Option<f32>,
    /// `align="end"`: the panel's right edge sits at the open position's x.
    align_end: bool,
    _open_subscriptions: Vec<Subscription>,
}

impl<A: Clone + 'static> EventEmitter<ContextMenuEvent<A>> for ContextMenu<A> {}

impl<A: Clone + 'static> Default for ContextMenu<A> {
    fn default() -> Self {
        Self::new()
    }
}

/// Moves a main panel inside the viewport (CCM:133-140). `rem` is the window rem the design
/// margin scales with.
pub fn clamp_menu_position(
    position: Point<Pixels>,
    panel: Size<Pixels>,
    viewport: Size<Pixels>,
    rem: Pixels,
) -> Point<Pixels> {
    let margin = ds(MARGIN).to_pixels(rem);
    let mut at = position;
    if at.x + panel.width > viewport.width {
        at.x = (viewport.width - panel.width - margin).max(px(0.));
    }
    if at.y + panel.height > viewport.height {
        at.y = (viewport.height - panel.height - margin).max(px(0.));
    }
    at
}

/// Places a submenu next to its trigger (`adjustSubPosition`, CCM:203-237): right of it when it
/// fits, else left of it, else clamped; then moved up/down to stay inside the viewport.
pub fn submenu_position(
    anchor: Bounds<Pixels>,
    panel: Size<Pixels>,
    viewport: Size<Pixels>,
    rem: Pixels,
) -> Point<Pixels> {
    let (margin, gap) = (ds(MARGIN).to_pixels(rem), ds(SUBMENU_GAP).to_pixels(rem));
    let right_x = anchor.right() + gap;
    let left_x = anchor.left() - panel.width - gap;
    let x = if right_x + panel.width <= viewport.width - margin {
        right_x
    } else if left_x >= margin {
        left_x
    } else {
        margin.max(right_x.min(viewport.width - panel.width - margin))
    };
    let mut y = anchor.top();
    if y + panel.height > viewport.height - margin {
        y = margin.max(viewport.height - panel.height - margin);
    } else if y < margin {
        y = margin;
    }
    point(x, y)
}

impl<A: Clone + 'static> ContextMenu<A> {
    pub fn new() -> Self {
        ContextMenu {
            open: None,
            main_bounds: Rc::default(),
            sub_bounds: Rc::default(),
            row_bounds: Rc::default(),
            sub_hovered: false,
            close_generation: 0,
            min_width: None,
            align_end: false,
            _open_subscriptions: Vec::new(),
        }
    }

    /// The main panel's minimum width in design px (a dropdown's `w-56` is 224).
    pub fn set_min_width(&mut self, width: f32) {
        self.min_width = Some(width);
    }

    /// `align="end"` (a dropdown under its trigger): [`Self::open`]'s position is the panel's top
    /// right corner, applied once the panel is measured, before the viewport clamp.
    pub fn set_align_end(&mut self, align_end: bool) {
        self.align_end = align_end;
    }

    pub fn is_open(&self) -> bool {
        self.open.is_some()
    }

    /// The panel's origin while open (after the viewport adjustment).
    pub fn position(&self) -> Option<Point<Pixels>> {
        self.open.as_ref().map(|open| open.position)
    }

    /// The row index whose submenu is showing.
    pub fn open_submenu(&self) -> Option<usize> {
        self.open.as_ref().and_then(|open| open.sub.as_ref().map(|sub| sub.index))
    }

    /// Opens the menu at `position` (`onContextMenu`). An empty list opens nothing (CCM:124) and
    /// reports `false`.
    pub fn open(
        &mut self,
        position: Point<Pixels>,
        items: Vec<MenuItem<A>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if items.is_empty() {
            return false;
        }
        self.reset_runtime();
        self.row_bounds.replace(vec![Bounds::default(); items.len()]);
        self.open = Some(OpenMenu { position, items, adjusted: false, sub: None });
        // The listeners Vue adds on `show` (CCM:79-92): any key and a window resize close the menu.
        let keys = cx.observe_keystrokes(|this, _, _, cx| this.close(cx));
        let intercepted = cx.observe_global::<InterceptedKeystroke>(|this, cx| this.close(cx));
        let resize = cx.observe_window_bounds(window, |this, _, cx| this.close(cx));
        self._open_subscriptions = vec![keys, intercepted, resize];
        cx.notify();
        true
    }

    fn reset_runtime(&mut self) {
        self.sub_hovered = false;
        self.close_generation += 1;
        self.main_bounds.set(Bounds::default());
        self.sub_bounds.set(Bounds::default());
    }

    /// Closes the menu (`close`, CCM:36-43).
    pub fn close(&mut self, cx: &mut Context<Self>) {
        if self.open.take().is_none() {
            return;
        }
        self.reset_runtime();
        self._open_subscriptions.clear();
        cx.emit(ContextMenuEvent::Closed);
        cx.notify();
    }

    /// A row was clicked (`handleItemClick` / `handleSubItemClick`).
    pub fn click_item(&mut self, index: usize, child: Option<usize>, cx: &mut Context<Self>) {
        let Some(open) = &self.open else { return };
        let item = match child {
            Some(child) => open.items.get(index).and_then(|item| item.children.get(child)),
            None => open.items.get(index),
        };
        let Some(item) = item else { return };
        if item.disabled || item.separator {
            return;
        }
        // A submenu trigger does nothing on click.
        if child.is_none() && !item.children.is_empty() {
            return;
        }
        let action = item.action.clone();
        self.close(cx);
        if let Some(action) = action {
            cx.emit(ContextMenuEvent::Activated(action));
        }
    }

    /// The pointer entered or left row `index` (`onItemMouseEnter` / `onItemMouseLeave`).
    pub fn hover_item(&mut self, index: usize, hovered: bool, cx: &mut Context<Self>) {
        let Some(open) = &mut self.open else { return };
        if !hovered {
            if open.sub.is_some() {
                self.schedule_submenu_close(cx);
            }
            return;
        }
        let has_children = open.items.get(index).is_some_and(|item| !item.children.is_empty() && !item.disabled);
        if !has_children {
            // Moving to a row without children closes the submenu at once.
            open.sub = None;
            self.sub_hovered = false;
            cx.notify();
            return;
        }
        self.close_generation += 1;
        let anchor = self.row_bounds.borrow().get(index).copied().unwrap_or_default();
        open.sub = Some(SubMenu {
            index,
            anchor,
            position: point(anchor.right() + ds_px_cx(SUBMENU_GAP, cx), anchor.top()),
            adjusted: false,
        });
        self.sub_bounds.set(Bounds::default());
        cx.notify();
    }

    /// `scheduleSubClose`: close 150 ms later unless the pointer is over the submenu by then.
    fn schedule_submenu_close(&mut self, cx: &mut Context<Self>) {
        self.close_generation += 1;
        let generation = self.close_generation;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SUBMENU_CLOSE_DELAY).await;
            let _ = this.update(cx, |this, cx| {
                if this.close_generation == generation && !this.sub_hovered {
                    if let Some(open) = &mut this.open {
                        open.sub = None;
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    /// The pointer entered or left the submenu panel (`onSubMouseEnter` / `onSubMouseLeave`).
    fn hover_submenu(&mut self, hovered: bool, cx: &mut Context<Self>) {
        self.sub_hovered = hovered;
        if hovered {
            self.close_generation += 1;
        } else if let Some(open) = &mut self.open {
            open.sub = None;
            cx.notify();
        }
    }

    /// After a paint: move the panels inside the viewport once (`nextTick` in CCM:141-148, 197).
    fn measured(&mut self, viewport: Size<Pixels>, cx: &mut Context<Self>) {
        let main = self.main_bounds.get();
        let sub = self.sub_bounds.get();
        let Some(open) = &mut self.open else { return };
        let mut changed = false;
        if !open.adjusted && main.size.width > px(0.) {
            open.adjusted = true;
            if self.align_end {
                open.position.x = (open.position.x - main.size.width).max(px(0.));
                changed = true;
            }
            let at = clamp_menu_position(open.position, main.size, viewport, rem_px(cx));
            if at != open.position {
                open.position = at;
                changed = true;
            }
        }
        if let Some(sub_menu) = &mut open.sub {
            if !sub_menu.adjusted && sub.size.width > px(0.) {
                sub_menu.adjusted = true;
                let at = submenu_position(sub_menu.anchor, sub.size, viewport, rem_px(cx));
                if at != sub_menu.position {
                    sub_menu.position = at;
                    changed = true;
                }
            }
        }
        if changed {
            cx.notify();
        }
    }

    /// A left pointer-down outside both panels closes the menu (`onPointerDownOutside`).
    fn pointer_down_outside(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        if self.main_bounds.get().contains(&position)
            || (self.open_submenu().is_some() && self.sub_bounds.get().contains(&position))
        {
            return;
        }
        self.close(cx);
    }

    /// A scroll outside both panels closes the menu (`onScroll`).
    fn scrolled(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        if self.main_bounds.get().contains(&position)
            || (self.open_submenu().is_some() && self.sub_bounds.get().contains(&position))
        {
            return;
        }
        self.close(cx);
    }
}

// ---------------------------------------------------------------------------------- shortcut keys

/// `shortcutDisplayKeys` (lib/editor/shortcutDisplay.ts:87-91): the keycap labels of a shortcut.
pub fn shortcut_display_keys(shortcut: &str, mac: bool) -> Vec<String> {
    shortcut
        .split_whitespace()
        .flat_map(|stroke| display_order(parse_parts(stroke), mac))
        .map(|part| key_label(&part, mac))
        .collect()
}

fn parse_parts(shortcut: &str) -> Vec<String> {
    if let Some(prefix) = shortcut.strip_suffix("++") {
        let mut parts: Vec<String> = prefix.split('+').filter(|p| !p.is_empty()).map(String::from).collect();
        parts.push("Plus".into());
        return parts;
    }
    shortcut.split('+').filter(|p| !p.is_empty()).map(String::from).collect()
}

/// `shortcutDisplayOrder`: off macOS, modifiers go Mod/Ctrl/Meta/Cmd, Shift, Alt before the key.
fn display_order(parts: Vec<String>, mac: bool) -> Vec<String> {
    if parts.len() <= 2 || mac {
        return parts;
    }
    let rank = |part: &str| match part {
        "Mod" | "Ctrl" | "Control" | "Meta" | "Cmd" => 0,
        "Shift" => 1,
        "Alt" => 2,
        _ => 99,
    };
    let (key, modifiers) = parts.split_last().expect("more than two parts");
    if !modifiers.iter().any(|part| rank(part) == 0) {
        return parts;
    }
    let mut sorted = modifiers.to_vec();
    sorted.sort_by_key(|part| rank(part));
    sorted.push(key.clone());
    sorted
}

/// `shortcutKeyLabel` (shortcutDisplay.ts:62-85).
fn key_label(part: &str, mac: bool) -> String {
    let label = match part {
        "Mod" => {
            if mac {
                "⌘"
            } else {
                "Ctrl"
            }
        }
        "Cmd" => {
            if mac {
                "⌘"
            } else {
                "Cmd"
            }
        }
        "Meta" => {
            if mac {
                "⌘"
            } else {
                "Meta"
            }
        }
        "Alt" => {
            if mac {
                "⌥"
            } else {
                "Alt"
            }
        }
        "Shift" => {
            if mac {
                "⇧"
            } else {
                "Shift"
            }
        }
        "Control" | "Ctrl" => {
            if mac {
                "⌃"
            } else {
                "Ctrl"
            }
        }
        "Delete" => {
            if mac {
                "⌦"
            } else {
                "Del"
            }
        }
        "Backspace" => "⌫",
        "Enter" => "↵",
        "Escape" => "Esc",
        "ArrowUp" => "↑",
        "ArrowDown" => "↓",
        "ArrowLeft" => "←",
        "ArrowRight" => "→",
        " " => "Space",
        "Plus" => "+",
        other => return if other.chars().count() == 1 { other.to_uppercase() } else { other.to_string() },
    };
    label.to_string()
}

fn is_mac(cx: &App) -> bool {
    cx.try_global::<EditorSettingsView>().map_or(Platform::current(), |view| view.platform()) == Platform::Mac
}

// ------------------------------------------------------------------------------------- rendering

fn glyph(name: IconName, color: Rgba) -> gpui_kit::Svg {
    svg().path(name.path()).size(ds(16.)).flex_shrink_0().text_color(color)
}

/// `shadow-lg` plus the `ring-1 ring-foreground/10`.
fn panel_shadow(theme: &DbxTheme, cx: &App) -> Vec<BoxShadow> {
    let ring = BoxShadow {
        color: with_opacity(theme.foreground, 0.1).into(),
        offset: point(px(0.), px(0.)),
        blur_radius: px(0.),
        spread_radius: ds_px_cx(1., cx),
        inset: false,
    };
    let shadow = |y: f32, blur: f32, spread: f32| BoxShadow {
        color: gpui_kit::rgba(0x0000001a).into(),
        offset: point(px(0.), ds_px_cx(y, cx)),
        blur_radius: ds_px_cx(blur, cx),
        spread_radius: ds_px_cx(spread, cx),
        inset: false,
    };
    vec![ring, shadow(10., 15., -3.), shadow(4., 6., -4.)]
}

impl<A: Clone + 'static> ContextMenu<A> {
    fn row(
        &self,
        id: SharedString,
        selector: String,
        item: &MenuItem<A>,
        click: impl Fn(&mut Self, &mut Context<Self>) + 'static,
        hover: Option<Box<dyn Fn(&mut Self, bool, &mut Context<Self>)>>,
        active: bool,
        trigger_bounds: Option<(Rc<RefCell<Vec<Bounds<Pixels>>>>, usize)>,
        theme: &DbxTheme,
        mac: bool,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let color = if item.destructive { theme.destructive } else { theme.popover_foreground };
        let (accent, accent_fg, destructive) = (theme.accent, theme.accent_foreground, theme.destructive);
        let hover_bg = with_opacity(destructive, 0.1);
        let muted = theme.muted_foreground;
        let disabled = item.disabled;
        let is_destructive = item.destructive;
        let mut row = h_flex()
            .id(id)
            .debug_selector(move || selector.clone())
            .relative()
            .w_full()
            .items_center()
            .gap_2()
            .pl(ds(8. + item.indent as f32 * 12.))
            .pr_2()
            .py_1()
            .rounded(theme.radius_md)
            .text_size(ds(13.))
            .line_height(ds(16.))
            .text_color(color)
            .cursor_default()
            .when(disabled, |row| row.opacity(0.5))
            .when(active, |row| if is_destructive { row.bg(hover_bg) } else { row.bg(accent).text_color(accent_fg) })
            .when(!disabled, |row| {
                if is_destructive {
                    row.hover(move |style| style.bg(hover_bg).text_color(destructive))
                } else {
                    row.hover(move |style| style.bg(accent).text_color(accent_fg))
                }
            });
        if !disabled {
            row = row.on_click(cx.listener(move |this, _, _, cx| click(this, cx)));
            if let Some(hover) = hover {
                row = row.on_hover(cx.listener(move |this, hovered: &bool, _, cx| hover(this, *hovered, cx)));
            }
        } else if let Some(hover) = hover {
            // A disabled trigger still closes a previous submenu when the pointer arrives.
            row = row.on_hover(cx.listener(move |this, hovered: &bool, _, cx| hover(this, *hovered, cx)));
        }
        if let Some((cell, index)) = trigger_bounds {
            row = row.child(
                canvas(
                    move |area, _, _| {
                        if let Some(slot) = cell.borrow_mut().get_mut(index) {
                            *slot = area;
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            );
        }
        let icon = div().flex().size(ds(16.)).flex_shrink_0().items_center().justify_center().when_some(
            if item.checked { Some((IconName::Check, theme.primary)) } else { item.icon.map(|icon| (icon, color)) },
            |slot, (icon, tint)| slot.child(glyph(icon, tint)),
        );
        row = row.child(icon).child(div().flex_1().whitespace_nowrap().child(item.label.clone()));
        if let Some(shortcut) = &item.shortcut {
            let keys = shortcut_display_keys(shortcut, mac);
            let (border, background) = (with_opacity(theme.border, 0.7), with_opacity(theme.muted, 0.6));
            row = row.child(h_flex().ml_8().flex_shrink_0().items_center().gap_1().text_color(muted).children(
                keys.into_iter().map(move |key| {
                    div()
                        .min_w(ds(16.))
                        .px_1()
                        .py(ds(2.))
                        .rounded(ds(4.))
                        .border_1()
                        .border_color(border)
                        .bg(background)
                        .flex()
                        .justify_center()
                        .font_family("Menlo")
                        .text_size(ds(10.))
                        .line_height(ds(10.))
                        .text_color(muted)
                        .child(key)
                }),
            ));
        }
        if !item.children.is_empty() {
            let chevron = if item.destructive { destructive } else { with_opacity(theme.muted_foreground, 0.8) };
            row = row.child(div().ml_auto().child(glyph(IconName::ChevronRight, chevron)));
        }
        row.into_any_element()
    }

    fn separator(theme: &DbxTheme) -> gpui_kit::AnyElement {
        // `-mx-1 my-1 flex items-center px-1` around a `h-px flex-1 bg-border/70`.
        div()
            .mx(ds(-4.))
            .my_1()
            .px_1()
            .flex()
            .items_center()
            .child(div().h(ds(1.)).flex_1().bg(with_opacity(theme.border, 0.7)))
            .into_any_element()
    }

    fn panel(theme: &DbxTheme, min_width: f32, viewport: Size<Pixels>, cx: &App) -> gpui_kit::Stateful<gpui_kit::Div> {
        v_flex()
            .id("context-menu-panel")
            .absolute()
            .min_w(ds(min_width))
            .max_w(viewport.width - ds_px_cx(16., cx))
            .p_1()
            .rounded(theme.radius_md)
            .bg(theme.popover)
            .text_color(theme.popover_foreground)
            .shadow(panel_shadow(theme, cx))
            .occlude()
    }
}

impl<A: Clone + 'static> gpui_kit::Render for ContextMenu<A> {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(open) = &self.open else { return div().into_any_element() };
        let theme = DbxTheme::get(cx);
        let mac = is_mac(cx);
        let viewport = window.viewport_size();

        let mut rows: Vec<gpui_kit::AnyElement> = Vec::new();
        for (index, item) in open.items.iter().enumerate() {
            if item.separator {
                rows.push(Self::separator(&theme));
                continue;
            }
            let active = open.sub.as_ref().is_some_and(|sub| sub.index == index);
            let has_children = !item.children.is_empty();
            rows.push(self.row(
                SharedString::from(format!("context-menu-item-{index}")),
                format!("context-menu-item-{index}"),
                item,
                move |this, cx| this.click_item(index, None, cx),
                Some(Box::new(move |this, hovered, cx| this.hover_item(index, hovered, cx))),
                active,
                has_children.then(|| (self.row_bounds.clone(), index)),
                &theme,
                mac,
                cx,
            ));
        }

        let main_cell = self.main_bounds.clone();
        let main_cell_paint = self.main_bounds.clone();
        let sub_cell = self.sub_bounds.clone();
        let entity = cx.entity().downgrade();
        let paint_entity = entity.clone();
        let scroll_entity = entity.clone();
        let out_entity = entity.clone();
        let main = Self::panel(&theme, self.min_width.unwrap_or(160.), viewport, cx)
            .debug_selector(|| "context-menu".into())
            .left(open.position.x)
            .top(open.position.y)
            .on_mouse_down_out(move |event, _, cx| {
                // Only the primary button dismisses (CCM:48-50).
                if event.button == MouseButton::Left {
                    out_entity.update(cx, |this, cx| this.pointer_down_outside(event.position, cx)).ok();
                }
            })
            .child(
                canvas(
                    move |area, _, _| main_cell.set(area),
                    move |_, _, window, cx| {
                        let weak = paint_entity.clone();
                        let size = window.viewport_size();
                        window.defer(cx, move |_, cx| {
                            weak.update(cx, |this, cx| this.measured(size, cx)).ok();
                        });
                        let scroll = scroll_entity.clone();
                        let bounds = main_cell_paint.clone();
                        window.on_mouse_event(move |event: &ScrollEvent, _, _, cx| {
                            let _ = &bounds;
                            scroll.update(cx, |this, cx| this.scrolled(event.position, cx)).ok();
                        });
                    },
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            )
            .children(rows);

        let sub_panel = open.sub.as_ref().and_then(|sub| {
            let trigger = open.items.get(sub.index)?;
            let mut children: Vec<gpui_kit::AnyElement> = Vec::new();
            for (child_index, child) in trigger.children.iter().enumerate() {
                if child.separator {
                    children.push(Self::separator(&theme));
                    continue;
                }
                let index = sub.index;
                children.push(self.row(
                    SharedString::from(format!("context-menu-sub-item-{child_index}")),
                    format!("context-menu-sub-item-{child_index}"),
                    child,
                    move |this, cx| this.click_item(index, Some(child_index), cx),
                    None,
                    false,
                    None,
                    &theme,
                    mac,
                    cx,
                ));
            }
            let sub_cell = sub_cell.clone();
            let weak = entity.clone();
            Some(
                Self::panel(&theme, 224., viewport, cx)
                    .id("context-menu-sub-panel")
                    .debug_selector(|| "context-menu-sub".into())
                    .left(sub.position.x)
                    .top(sub.position.y)
                    .max_h((viewport.height - ds_px(16., window)).min(ds_px(420., window)))
                    .overflow_y_scroll()
                    .on_hover(move |hovered, _, cx| {
                        weak.update(cx, |this, cx| this.hover_submenu(*hovered, cx)).ok();
                    })
                    .child(
                        canvas(move |area, _, _| sub_cell.set(area), |_, _, _, _| {})
                            .absolute()
                            .top_0()
                            .left_0()
                            .size_full(),
                    )
                    .children(children),
            )
        });

        deferred(
            anchored()
                .position(point(px(0.), px(0.)))
                .child(div().w(viewport.width).h(viewport.height).child(main).children(sub_panel)),
        )
        .with_priority(3)
        .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use gpui_kit::{px, size, Entity, Modifiers, MouseButton, TestAppContext, VisualTestContext};

    use super::*;
    use crate::i18n::{I18n, Locale};
    use crate::theme::DbxTheme;

    #[derive(Clone, Debug, PartialEq)]
    enum Act {
        One,
        Two,
        Three,
        Four,
    }

    fn items() -> Vec<MenuItem<Act>> {
        let mut first = MenuItem::new("First");
        first.action = Some(Act::One);
        first.icon = Some(IconName::Copy);
        first.shortcut = Some("Mod+C".into());
        let mut disabled = MenuItem::new("Disabled");
        disabled.action = Some(Act::Two);
        disabled.disabled = true;
        let mut destructive = MenuItem::new("Delete");
        destructive.action = Some(Act::Three);
        destructive.destructive = true;
        destructive.icon = Some(IconName::Trash2);
        let mut child = MenuItem::new("Child");
        child.action = Some(Act::Four);
        let mut parent = MenuItem::new("More");
        parent.children = vec![child, MenuItem::separator(), MenuItem::new("Other")];
        vec![first, disabled, MenuItem::separator(), destructive, parent]
    }

    struct Harness {
        menu: Entity<ContextMenu<Act>>,
        events: Rc<RefCell<Vec<ContextMenuEvent<Act>>>>,
        cx: VisualTestContext,
        _subscription: Subscription,
    }

    struct Host(Entity<ContextMenu<Act>>);

    impl gpui_kit::Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(self.0.clone())
        }
    }

    fn harness(cx: &mut TestAppContext, width: f32, height: f32) -> Harness {
        cx.update(|cx| {
            gpui_kit::component::init(cx);
            cx.set_global(I18n::new(Locale::En));
            cx.set_global(DbxTheme::light());
        });
        let slot = Rc::new(RefCell::new(None));
        let out = slot.clone();
        let window = cx.add_window(move |window, cx| {
            let menu = cx.new(|_| ContextMenu::<Act>::new());
            *out.borrow_mut() = Some(menu.clone());
            gpui_kit::component::Root::new(cx.new(|_| Host(menu)), window, cx)
        });
        let menu = slot.borrow_mut().take().expect("menu");
        let events = Rc::new(RefCell::new(Vec::new()));
        let sink = events.clone();
        let subscription = cx.update(|cx| {
            cx.subscribe(&menu, move |_, event: &ContextMenuEvent<Act>, _| sink.borrow_mut().push(event.clone()))
        });
        let cx = VisualTestContext::from_window(window.into(), cx);
        cx.simulate_resize(size(px(width), px(height)));
        Harness { menu, events, cx, _subscription: subscription }
    }

    impl Harness {
        fn open(&mut self, at: Point<Pixels>) {
            let menu = self.menu.clone();
            self.cx.update(|window, cx| menu.update(cx, |menu, cx| menu.open(at, items(), window, cx)));
            self.cx.run_until_parked();
            self.cx.run_until_parked();
        }

        fn bounds(&mut self, selector: &'static str) -> Bounds<Pixels> {
            self.cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is not painted"))
        }

        fn is_open(&mut self) -> bool {
            let menu = self.menu.clone();
            self.cx.update(|_, cx| menu.read(cx).is_open())
        }
    }

    #[gpui_kit::test]
    fn menu_min_width_padding_and_item_metrics(cx: &mut TestAppContext) {
        let mut h = harness(cx, 800., 600.);
        h.open(point(px(100.), px(100.)));
        let panel = h.bounds("context-menu");
        assert!(panel.size.width >= px(160.), "min-w-40");
        let first = h.bounds("context-menu-item-0");
        // `p-1` around the rows: 4 px on the left and the top.
        assert_eq!(first.origin.x - panel.origin.x, px(4.));
        assert_eq!(first.origin.y - panel.origin.y, px(4.));
        // `text-[13px] leading-4 py-1`: a 16 px line plus 4 + 4.
        assert_eq!(first.size.height, px(24.));
        assert_eq!(first.size.width, panel.size.width - px(8.));
    }

    #[gpui_kit::test]
    fn menu_clamped_to_viewport(cx: &mut TestAppContext) {
        let mut h = harness(cx, 800., 600.);
        h.open(point(px(795.), px(595.)));
        h.cx.run_until_parked();
        let panel = h.bounds("context-menu");
        // CCM:133-140: moved to `viewport - size - 8` on the overflowing axes.
        assert_eq!(panel.right(), px(800. - 8.));
        assert_eq!(panel.bottom(), px(600. - 8.));
    }

    #[test]
    fn clamp_and_submenu_positions() {
        let viewport = size(px(800.), px(600.));
        // Fits: unchanged. Overflows right/bottom: `vw - w - 8`; never below 0.
        assert_eq!(
            clamp_menu_position(point(px(10.), px(10.)), size(px(200.), px(100.)), viewport, px(16.)),
            point(px(10.), px(10.))
        );
        assert_eq!(
            clamp_menu_position(point(px(700.), px(550.)), size(px(200.), px(100.)), viewport, px(16.)),
            point(px(592.), px(492.))
        );
        assert_eq!(
            clamp_menu_position(point(px(0.), px(0.)), size(px(900.), px(700.)), viewport, px(16.)),
            point(px(0.), px(0.))
        );
        // The submenu goes right of the trigger at `right + 4` when it fits.
        let trigger = Bounds { origin: point(px(100.), px(50.)), size: size(px(160.), px(24.)) };
        assert_eq!(submenu_position(trigger, size(px(224.), px(100.)), viewport, px(16.)), point(px(264.), px(50.)));
        // Not enough room on the right: flips to `left - width - 4`.
        let near_edge = Bounds { origin: point(px(600.), px(50.)), size: size(px(160.), px(24.)) };
        assert_eq!(
            submenu_position(near_edge, size(px(224.), px(100.)), viewport, px(16.)),
            point(px(600. - 224. - 4.), px(50.))
        );
        // Neither side fits: clamped to the viewport with the margin.
        let narrow = size(px(300.), px(600.));
        let wide_trigger = Bounds { origin: point(px(20.), px(50.)), size: size(px(250.), px(24.)) };
        assert_eq!(submenu_position(wide_trigger, size(px(224.), px(100.)), narrow, px(16.)).x, px(300. - 224. - 8.));
        // Tall submenus move up inside the viewport (`vh - h - 8`), short margins stay at 8.
        let low = Bounds { origin: point(px(100.), px(500.)), size: size(px(160.), px(24.)) };
        assert_eq!(submenu_position(low, size(px(224.), px(200.)), viewport, px(16.)).y, px(600. - 200. - 8.));
    }

    #[gpui_kit::test]
    fn submenu_opens_right_and_flips_left(cx: &mut TestAppContext) {
        let mut h = harness(cx, 800., 600.);
        h.open(point(px(100.), px(100.)));
        let trigger = h.bounds("context-menu-item-4");
        h.cx.simulate_mouse_move(trigger.center(), None, Modifiers::none());
        h.cx.run_until_parked();
        h.cx.run_until_parked();
        let sub = h.bounds("context-menu");
        let _ = sub;
        let panel = h.bounds("context-menu-sub");
        assert_eq!(panel.origin.x, trigger.right() + px(4.));
        assert!(panel.size.width >= px(224.), "min-w-56");
        // Near the right edge the submenu flips to the left of the trigger.
        // 520 px wide: no room right of the trigger (right edge 409 + 4 + 224), room left of it (254 - 228).
        let mut h = harness(cx, 520., 600.);
        h.open(point(px(250.), px(100.)));
        let trigger = h.bounds("context-menu-item-4");
        h.cx.simulate_mouse_move(trigger.center(), None, Modifiers::none());
        h.cx.run_until_parked();
        h.cx.run_until_parked();
        let panel = h.bounds("context-menu-sub");
        assert!(panel.right() <= trigger.left(), "flipped left of the trigger");
    }

    #[gpui_kit::test]
    fn submenu_close_delay_150ms(cx: &mut TestAppContext) {
        let mut h = harness(cx, 800., 600.);
        h.open(point(px(100.), px(100.)));
        let trigger = h.bounds("context-menu-item-4");
        h.cx.simulate_mouse_move(trigger.center(), None, Modifiers::none());
        h.cx.run_until_parked();
        let menu = h.menu.clone();
        assert_eq!(h.cx.update(|_, cx| menu.read(cx).open_submenu()), Some(4));
        // The pointer leaves the trigger for empty space: still open at 100 ms, closed after 150 ms.
        h.cx.simulate_mouse_move(point(px(700.), px(500.)), None, Modifiers::none());
        h.cx.executor().advance_clock(Duration::from_millis(100));
        h.cx.run_until_parked();
        assert_eq!(h.cx.update(|_, cx| menu.read(cx).open_submenu()), Some(4));
        h.cx.executor().advance_clock(Duration::from_millis(60));
        h.cx.run_until_parked();
        assert_eq!(h.cx.update(|_, cx| menu.read(cx).open_submenu()), None);
        // Hovering a row without children closes at once.
        h.cx.simulate_mouse_move(trigger.center(), None, Modifiers::none());
        h.cx.run_until_parked();
        let first = h.bounds("context-menu-item-0");
        h.cx.simulate_mouse_move(first.center(), None, Modifiers::none());
        h.cx.run_until_parked();
        assert_eq!(h.cx.update(|_, cx| menu.read(cx).open_submenu()), None);
    }

    #[gpui_kit::test]
    fn closes_on_outside_click_key_scroll_resize(cx: &mut TestAppContext) {
        let mut h = harness(cx, 800., 600.);
        // An outside left pointer-down.
        h.open(point(px(100.), px(100.)));
        h.cx.simulate_mouse_down(point(px(700.), px(500.)), MouseButton::Left, Modifiers::none());
        assert!(!h.is_open());
        // A click inside the menu does not close it.
        h.open(point(px(100.), px(100.)));
        let inside = h.bounds("context-menu").center();
        h.cx.simulate_mouse_down(inside, MouseButton::Left, Modifiers::none());
        assert!(h.is_open());
        // A right button outside is ignored (CCM:48-50).
        h.cx.simulate_mouse_down(point(px(700.), px(500.)), MouseButton::Right, Modifiers::none());
        assert!(h.is_open());
        // Any key.
        h.cx.simulate_keystrokes("a");
        assert!(!h.is_open());
        // A scroll outside the menu.
        h.open(point(px(100.), px(100.)));
        h.cx.simulate_event(gpui_kit::ScrollEvent {
            position: point(px(700.), px(500.)),
            delta: gpui_kit::ScrollDelta::Pixels(point(px(0.), px(-10.))),
            ..Default::default()
        });
        assert!(!h.is_open());
        // A window resize.
        h.open(point(px(100.), px(100.)));
        h.cx.simulate_resize(size(px(640.), px(480.)));
        h.cx.run_until_parked();
        assert!(!h.is_open());
        // An empty list opens nothing.
        let menu = h.menu.clone();
        let opened = h
            .cx
            .update(|window, cx| menu.update(cx, |menu, cx| menu.open(point(px(1.), px(1.)), Vec::new(), window, cx)));
        assert!(!opened);
    }

    #[gpui_kit::test]
    fn disabled_item_ignores_click(cx: &mut TestAppContext) {
        let mut h = harness(cx, 800., 600.);
        h.open(point(px(100.), px(100.)));
        let disabled = h.bounds("context-menu-item-1");
        h.cx.simulate_click(disabled.center(), Modifiers::none());
        h.cx.run_until_parked();
        assert!(h.is_open());
        assert!(h.events.borrow().is_empty());
        // The enabled row activates and closes.
        let first = h.bounds("context-menu-item-0");
        h.cx.simulate_click(first.center(), Modifiers::none());
        h.cx.run_until_parked();
        assert!(!h.is_open());
        assert_eq!(*h.events.borrow(), vec![ContextMenuEvent::Closed, ContextMenuEvent::Activated(Act::One)]);
        // Clicking a submenu trigger does nothing; clicking a submenu row activates it.
        h.events.borrow_mut().clear();
        h.open(point(px(100.), px(100.)));
        let trigger = h.bounds("context-menu-item-4");
        h.cx.simulate_click(trigger.center(), Modifiers::none());
        h.cx.run_until_parked();
        assert!(h.is_open());
        let child = h.bounds("context-menu-sub-item-0");
        h.cx.simulate_click(child.center(), Modifiers::none());
        h.cx.run_until_parked();
        assert_eq!(h.events.borrow().last(), Some(&ContextMenuEvent::Activated(Act::Four)));
    }

    #[gpui_kit::test]
    fn destructive_item_colours(cx: &mut TestAppContext) {
        let mut h = harness(cx, 800., 600.);
        h.open(point(px(100.), px(100.)));
        // The row exists and shows the shared metrics; the colours come from the theme tokens.
        let row = h.bounds("context-menu-item-3");
        assert_eq!(row.size.height, px(24.));
        let theme = DbxTheme::light();
        assert_ne!(theme.destructive, theme.popover_foreground);
        let hover = with_opacity(theme.destructive, 0.1);
        assert!((hover.a - 0.1).abs() < 0.001, "hover:bg-destructive/10");
    }

    #[test]
    fn shortcut_kbd_rendering() {
        // macOS shows the symbols, other platforms the words; non-Mac orders the modifiers.
        assert_eq!(shortcut_display_keys("Mod+C", true), ["⌘", "C"]);
        assert_eq!(shortcut_display_keys("Mod+C", false), ["Ctrl", "C"]);
        assert_eq!(shortcut_display_keys("F2", true), ["F2"]);
        assert_eq!(shortcut_display_keys("Delete", true), ["⌦"]);
        assert_eq!(shortcut_display_keys("Delete", false), ["Del"]);
        assert_eq!(shortcut_display_keys("Alt", true), ["⌥"]);
        assert_eq!(shortcut_display_keys("Shift+Mod+D", false), ["Ctrl", "Shift", "D"]);
        assert_eq!(shortcut_display_keys("Shift+Mod+D", true), ["⇧", "⌘", "D"]);
        assert_eq!(shortcut_display_keys("Mod++", true), ["⌘", "+"]);
        assert_eq!(shortcut_display_keys("Escape", true), ["Esc"]);
        assert_eq!(shortcut_display_keys("", true), Vec::<String>::new());
    }
}
