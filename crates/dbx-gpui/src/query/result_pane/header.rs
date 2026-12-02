//! The result header (`CA:1391-1484`, `CA:1722-1727`): pin, close, run tabs or run list, the
//! result-set chips, the wrench (View options) and the hide chevron.

use crate::workspace::metrics::{ds, ds_px_cx};
use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    anchored, deferred, div, point, prelude::*, Anchor, AnyElement, Bounds, Context, FocusHandle, FontWeight, Hsla,
    KeyDownEvent, MouseButton, MouseDownEvent, Pixels, SharedString, Svg, Window,
};

use super::views::vue_button;
use super::{
    bounds_probe, header_icon_button_custom_hover, icon, muted_20, ResultPane, RunInfo, Snapshot, Variant,
    HEADER_HEIGHT,
};
use crate::i18n::{t, t_args};
use crate::icons::IconName;
use crate::query::results::RunDisplayMode;
use crate::theme::{with_opacity, DbxTheme};
use crate::widgets::context_menu::MenuItem;
use crate::workspace::with_tooltip;

/// What a run-menu row does (`resultRunContextMenuItems`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunAction {
    TogglePin(u64),
    UnpinAll,
    CloseOthers(u64),
    CloseLeft(u64),
    CloseRight(u64),
}

/// The items of the run context menu, in Vue's order with its disabled rules (`CA:1066-1100`).
pub fn run_menu_items(runs: &[RunInfo], run_id: u64, cx: &gpui_kit::App) -> Vec<MenuItem<RunAction>> {
    let Some(position) = runs.iter().position(|run| run.id == run_id) else { return Vec::new() };
    let run = &runs[position];
    let item = |key: &str, action: RunAction, glyph: IconName, disabled: bool| {
        let mut item = MenuItem::new(t(cx, key));
        item.icon = Some(glyph);
        item.action = Some(action);
        item.disabled = disabled;
        item
    };
    vec![
        item(
            if run.pinned { "tabs.unpinResultRun" } else { "tabs.pinResultRun" },
            RunAction::TogglePin(run_id),
            IconName::Pin,
            false,
        ),
        item("tabs.unpinAllResultRuns", RunAction::UnpinAll, IconName::Pin, !runs.iter().any(|run| run.pinned)),
        MenuItem::separator(),
        item("tabs.closeOtherResultRuns", RunAction::CloseOthers(run_id), IconName::X, runs.len() <= 1),
        item("tabs.closeResultRunsToLeft", RunAction::CloseLeft(run_id), IconName::X, position == 0),
        item("tabs.closeResultRunsToRight", RunAction::CloseRight(run_id), IconName::X, position + 1 >= runs.len()),
    ]
}

/// `onResultRunTabKeydown` (`CA:1130-1141`): the run to focus for a key, wrapping at the ends.
pub fn run_key_target(key: &str, current: usize, len: usize) -> Option<usize> {
    if len == 0 {
        return None;
    }
    let last = len - 1;
    match key {
        "left" => Some(if current > 0 { current - 1 } else { last }),
        "right" => Some(if current < last { current + 1 } else { 0 }),
        "home" => Some(0),
        "end" => Some(last),
        _ => None,
    }
}

/// The run-list dropdown (`DropdownMenu`) state.
#[derive(Default)]
pub(super) struct RunListState {
    pub open: bool,
    pub trigger: Rc<Cell<Bounds<Pixels>>>,
    /// The menu takes the focus while open, so Escape reaches it (Reka closes on Escape).
    pub focus: Option<FocusHandle>,
    /// Where the focus was before the menu opened; it goes back there on Escape.
    pub restore: Option<FocusHandle>,
}

/// An icon that turns `hover` while the pointer is over `group` (the button around it): an SVG
/// does not inherit the button's `hover:text-foreground`.
fn hover_icon(name: IconName, size: f32, color: impl Into<Hsla>, hover: Hsla, group: impl Into<SharedString>) -> Svg {
    icon(name, size, color).group_hover(group, move |style| style.text_color(hover))
}

impl ResultPane {
    /// Whether the run-list menu is open.
    pub fn run_list_open(&self) -> bool {
        self.run_list.open
    }

    fn open_run_list(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.run_list.open = true;
        self.run_list.restore = window.focused(cx);
        let handle = self.run_list.focus.get_or_insert_with(|| cx.focus_handle()).clone();
        window.focus(&handle, cx);
        cx.notify();
    }

    /// Closes the run-list menu; `restore_focus` gives the focus back (Escape).
    fn close_run_list(&mut self, restore_focus: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.run_list.open = false;
        if let Some(handle) = self.run_list.restore.take().filter(|_| restore_focus) {
            window.focus(&handle, cx);
        }
        cx.notify();
    }

    /// A run-menu row was chosen.
    pub(super) fn run_action(&mut self, action: RunAction, cx: &mut Context<Self>) {
        match action {
            RunAction::TogglePin(id) => {
                self.model.update(cx, |model, cx| model.update_results(cx, |results| results.toggle_run_pinned(id)));
            }
            RunAction::UnpinAll => {
                self.model.update(cx, |model, cx| model.update_results(cx, |results| results.unpin_all()));
            }
            RunAction::CloseOthers(id) => self.close_runs(id, cx, |results, id| results.close_other_runs(id)),
            RunAction::CloseLeft(id) => self.close_runs(id, cx, |results, id| results.close_runs_left(id)),
            RunAction::CloseRight(id) => self.close_runs(id, cx, |results, id| results.close_runs_right(id)),
        }
    }

    /// `closeOtherResultRuns` and its siblings: close, then `selectResultRun`.
    fn close_runs(
        &mut self,
        id: u64,
        cx: &mut Context<Self>,
        close: impl FnOnce(&mut crate::query::results::QueryResults, u64) -> bool,
    ) {
        let closed = self.model.update(cx, |model, cx| model.update_results(cx, |results| close(results, id)));
        if closed {
            self.select_run(id, cx);
        }
    }

    /// Opens the run context menu for `run_id` at the pointer.
    fn open_run_menu(
        &mut self,
        run_id: u64,
        position: gpui_kit::Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let runs: Vec<RunInfo> = Snapshot::take(self.model.read(cx)).runs;
        let items = run_menu_items(&runs, run_id, cx);
        self.run_menu.update(cx, |menu, cx| menu.open(position, items, window, cx));
    }

    /// Arrow keys, Home and End on a run tab.
    fn run_tab_key(
        &mut self,
        runs: &[RunInfo],
        index: usize,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(target) = run_key_target(key, index, runs.len()) else { return false };
        let Some(run) = runs.get(target) else { return false };
        if self.select_run(run.id, cx) {
            let handle = self.run_focus.entry(run.id).or_insert_with(|| cx.focus_handle()).clone();
            window.focus(&handle, cx);
        }
        true
    }

    pub(super) fn render_header(
        &mut self,
        snap: &Snapshot,
        theme: &DbxTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let muted = theme.muted_foreground;
        let foreground: Hsla = theme.foreground.into();

        // Pin (auto-keep): shown when the tab has a result.
        let pin = snap.has_result.then(|| {
            let key = if snap.auto_keep { "tabs.autoKeepResultsEnabled" } else { "tabs.autoKeepResults" };
            let label = t(cx, key);
            let mut button = header_icon_button_custom_hover("result-pin", true, theme)
                .debug_selector(|| "result-pin".into())
                .group("result-pin")
                .on_click(cx.listener(|this, _, _, cx| this.toggle_auto_keep(cx)));
            let glyph = if snap.auto_keep {
                button = button
                    .bg(with_opacity(theme.primary, 0.10))
                    .text_color(theme.primary)
                    .hover(|s| s.bg(with_opacity(theme.primary, 0.15)));
                icon(IconName::Pin, 14., theme.primary)
            } else {
                button = button.text_color(muted).hover(|s| s.bg(theme.accent).text_color(theme.foreground));
                hover_icon(IconName::Pin, 14., muted, foreground, "result-pin")
            };
            with_tooltip(button.child(glyph), true, label)
        });

        let close = snap.can_close.then(|| {
            let label = t(cx, "tabs.closeResult");
            let button = header_icon_button_custom_hover("result-close", true, theme)
                .debug_selector(|| "result-close".into())
                .group("result-close")
                .text_color(muted)
                .hover(|s| s.bg(theme.accent).text_color(theme.foreground))
                .on_click(cx.listener(|this, _, _, cx| this.close_result(cx)))
                .child(hover_icon(IconName::X, 14., muted, foreground, "result-close"));
            with_tooltip(button, true, label)
        });

        let has_runs = !snap.runs.is_empty();
        let has_items = !snap.items.is_empty();
        let separator = || div().mx_1().h(ds(16.)).w(ds(1.)).flex_shrink_0().bg(theme.border);

        // Nothing at all without runs (`v-if` / `v-else-if`, `CA:1407-1479`): an empty element would
        // still take a `gap-1` slot in the row.
        let runs = match (has_runs, snap.display_mode) {
            (true, RunDisplayMode::Tabs) => Some(self.render_run_tabs(snap, theme, window, cx)),
            (true, RunDisplayMode::List) => Some(self.render_run_list(snap, theme, cx)),
            (false, _) => None,
        };

        let navigator = has_items.then(|| self.render_navigator(snap, theme, window, cx));

        // Wrench: the View options popover (P2.5 Task 7), only over a tabular result (`CA:1485`).
        let wrench = self.render_view_options(snap, theme, window, cx);

        let hide_label = t(cx, "editor.hideResultsPane");
        let hide = header_icon_button_custom_hover("result-hide-pane", true, theme)
            .debug_selector(|| "result-hide-pane".into())
            .group("result-hide-pane")
            .text_color(muted)
            .hover(|s| s.bg(theme.muted).text_color(theme.foreground))
            .on_click(cx.listener(|this, _, _, cx| this.hide_pane(cx)))
            .child(hover_icon(IconName::ChevronDown, 14., muted, foreground, "result-hide-pane"));

        h_flex()
            .id("result-header")
            .debug_selector(|| "result-header".into())
            .h(ds(HEADER_HEIGHT))
            .flex_shrink_0()
            .items_center()
            .gap_1()
            .px_2()
            .border_b_1()
            .border_color(theme.border)
            .bg(muted_20(theme))
            .children(pin)
            .children(close)
            .children((has_runs || has_items).then(|| separator().into_any_element()))
            .children(runs)
            .children((has_runs && has_items).then(|| separator().into_any_element()))
            .children(navigator)
            .child(
                h_flex().ml_auto().flex_shrink_0().gap_1().children(wrench).child(with_tooltip(hide, true, hide_label)),
            )
            .into_any_element()
    }

    /// Display mode `tabs` (`CA:1410-1450`).
    fn render_run_tabs(
        &mut self,
        snap: &Snapshot,
        theme: &DbxTheme,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let runs = snap.runs.clone();
        let pills = runs.iter().enumerate().map(|(index, run)| {
            let id = run.id;
            let active = run.active;
            let focus = self.run_focus.entry(id).or_insert_with(|| cx.focus_handle()).clone();
            let label = run.label(cx);
            let remove_label = t_args(cx, "tabs.removeRun", &[("n", &run.sequence.to_string())]);
            let keys_runs = runs.clone();
            let title = h_flex()
                .id(("result-run", id))
                .debug_selector(move || format!("result-run-{id}"))
                .track_focus(&focus)
                .h_full()
                .gap_1()
                .pl(ds(10.))
                .pr_1()
                .items_center()
                .whitespace_nowrap()
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.select_run(id, cx);
                }))
                .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                    if this.run_tab_key(&keys_runs, index, event.keystroke.key.as_str(), window, cx) {
                        cx.stop_propagation();
                    }
                }))
                .children(run.pinned.then(|| icon(IconName::Pin, 12., theme.primary)))
                .child(label);
            let close_group: SharedString = format!("result-run-close-{id}").into();
            let remove = h_flex()
                .id(("result-run-close", id))
                .debug_selector(move || format!("result-run-close-{id}"))
                .group(close_group.clone())
                .size(ds(20.))
                .mr(ds(2.))
                .flex_shrink_0()
                .items_center()
                .justify_center()
                .rounded(theme.radius_sm)
                .cursor_pointer()
                .text_color(with_opacity(theme.muted_foreground, 0.7))
                .hover(|s| s.bg(theme.accent).text_color(theme.foreground))
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.remove_run(id, cx);
                }))
                // `text-muted-foreground/70 hover:text-foreground`.
                .child(hover_icon(
                    IconName::X,
                    12.,
                    with_opacity(theme.muted_foreground, 0.7),
                    theme.foreground.into(),
                    close_group,
                ));
            let pill = h_flex()
                .debug_selector(move || format!("result-run-pill-{id}"))
                .h(ds(28.))
                .flex_shrink_0()
                .items_center()
                .overflow_hidden()
                .rounded(theme.radius_md)
                .border_1()
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                        this.open_run_menu(id, event.position, window, cx)
                    }),
                );
            let pill = if active {
                pill.border_color(theme.border).bg(theme.background).text_color(theme.foreground).shadow_sm()
            } else {
                pill.border_color(gpui_kit::rgba(0)).text_color(theme.muted_foreground).hover(|s| {
                    s.border_color(with_opacity(theme.border, 0.7))
                        .bg(with_opacity(theme.background, 0.7))
                        .text_color(theme.foreground)
                })
            };
            pill.child(title).child(with_tooltip(remove, true, remove_label))
        });
        h_flex()
            .id("result-runs-region")
            .min_w_0()
            .flex_1()
            .h_full()
            .child(
                h_flex()
                    .id("result-runs-scroll")
                    .debug_selector(|| "result-runs-scroll".into())
                    .h_full()
                    .w_full()
                    .items_center()
                    .gap_1()
                    .px_1()
                    .overflow_x_scroll()
                    .children(pills),
            )
            .into_any_element()
    }

    /// Display mode `list` (`CA:1451-1478`): a dropdown trigger and a `w-48` menu.
    fn render_run_list(&mut self, snap: &Snapshot, theme: &DbxTheme, cx: &mut Context<Self>) -> AnyElement {
        let active = snap.runs.iter().find(|run| run.active);
        let trigger_label = match active {
            Some(run) => run.label(cx),
            None => t(cx, "tabs.resultRuns"),
        };
        let open = self.run_list.open;
        let trigger = vue_button("result-runs-list", Variant::Ghost, true, theme)
            .debug_selector(|| "result-runs-list".into())
            .relative()
            .h(ds(24.))
            .max_w(ds(192.))
            .px_2()
            .gap_1()
            .text_xs()
            .font_weight(FontWeight::MEDIUM)
            .on_click(cx.listener(|this, _, window, cx| {
                if this.run_list.open {
                    this.close_run_list(true, window, cx);
                } else {
                    this.open_run_list(window, cx);
                }
            }))
            .child(bounds_probe(&self.run_list.trigger))
            .child(div().min_w_0().truncate().child(trigger_label))
            .child(icon(IconName::ChevronDown, 14., theme.foreground));

        let panel = open.then(|| {
            let anchor = self.run_list.trigger.get();
            let rows = snap.runs.iter().map(|run| {
                let id = run.id;
                let remove_label = t_args(cx, "tabs.removeRun", &[("n", &run.sequence.to_string())]);
                let close_group: SharedString = format!("result-run-list-close-{id}").into();
                let remove = h_flex()
                    .id(("result-run-close", id))
                    .debug_selector(move || format!("result-run-close-{id}"))
                    .group(close_group.clone())
                    .size(ds(20.))
                    .flex_shrink_0()
                    .items_center()
                    .justify_center()
                    .rounded(theme.radius_sm)
                    .cursor_pointer()
                    .text_color(theme.muted_foreground)
                    .hover(|s| s.bg(theme.accent).text_color(theme.foreground))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.remove_run(id, cx);
                    }))
                    .child(hover_icon(IconName::X, 12., theme.muted_foreground, theme.foreground.into(), close_group));
                h_flex()
                    .id(("result-run-item", id))
                    .debug_selector(move || format!("result-run-{id}"))
                    .gap_2()
                    .pl(ds(6.))
                    .pr_1()
                    .py_1()
                    .items_center()
                    .rounded(theme.radius_md)
                    .text_sm()
                    .cursor_pointer()
                    .hover(|s| s.bg(theme.accent))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.close_run_list(true, window, cx);
                        this.select_run(id, cx);
                    }))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                            this.open_run_menu(id, event.position, window, cx)
                        }),
                    )
                    .child(
                        div()
                            .size(ds(14.))
                            .flex_shrink_0()
                            .children(run.active.then(|| icon(IconName::Check, 14., theme.foreground))),
                    )
                    .children(run.pinned.then(|| icon(IconName::Pin, 12., theme.primary)))
                    .child(div().min_w_0().flex_1().truncate().child(run.label(cx)))
                    .child(with_tooltip(remove, true, remove_label))
            });
            let trigger_bounds = self.run_list.trigger.clone();
            let focus = self.run_list.focus.get_or_insert_with(|| cx.focus_handle()).clone();
            deferred(
                anchored()
                    .position(point(anchor.left(), anchor.bottom() + ds_px_cx(4., cx)))
                    .anchor(Anchor::TopLeft)
                    .snap_to_window_with_margin(ds_px_cx(8., cx))
                    .child(
                        v_flex()
                            .id("result-runs-menu")
                            .debug_selector(|| "result-runs-menu".into())
                            .track_focus(&focus)
                            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                                if event.keystroke.key == "escape" {
                                    this.close_run_list(true, window, cx);
                                    cx.stop_propagation();
                                }
                            }))
                            .occlude()
                            .w(ds(192.))
                            .max_h(ds(320.))
                            .overflow_y_scroll()
                            .p_1()
                            .rounded(theme.radius_md)
                            .border_1()
                            .border_color(with_opacity(theme.foreground, 0.10))
                            .bg(theme.popover)
                            .text_color(theme.popover_foreground)
                            .shadow_md()
                            .on_mouse_down_out(cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                                // The trigger toggles on its own click.
                                if !trigger_bounds.get().contains(&event.position) {
                                    this.run_list.open = false;
                                    this.run_list.restore = None;
                                    cx.notify();
                                }
                            }))
                            .children(rows),
                    ),
            )
            .with_priority(1)
        });

        h_flex().min_w_0().flex_1().child(trigger).children(panel).into_any_element()
    }
}
