//! The execution target picker (`components/editor/SqlExecutionTargetPicker.vue`): shown by a
//! click-started Run without a selection when `showExecutionTargetPicker` is on and the document
//! has more than one target (`QE:1011-1023`). One row per candidate (`label` chip + the SQL);
//! ArrowUp / ArrowDown move, Enter runs, Escape and a blur cancel, hovering a row makes it active
//! and a click runs it. The active candidate's range is previewed in the editor.

use crate::workspace::metrics::ds;

use gpui_kit::component::{h_flex, v_flex, ActiveTheme as _};
use gpui_kit::{
    div, prelude::*, Context, EventEmitter, FocusHandle, FontWeight, KeyDownEvent, Render, SharedString, Window,
};

use super::rules::ExecutionCandidate;
use crate::i18n::t;
use crate::theme::{with_opacity, DbxTheme};

/// `w-[520px] max-w-[calc(100vw-32px)]`.
pub const PICKER_WIDTH: f32 = 520.;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TargetPickerEvent {
    /// `update:activeIndex`.
    ActiveChanged(usize),
    /// `confirm`.
    Confirm(ExecutionCandidate),
    /// `cancel`.
    Cancel,
}

pub struct TargetPicker {
    candidates: Vec<ExecutionCandidate>,
    active: usize,
    focus: FocusHandle,
    closed: bool,
}

impl EventEmitter<TargetPickerEvent> for TargetPicker {}

impl TargetPicker {
    pub fn new(candidates: Vec<ExecutionCandidate>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        // `@blur="emit('cancel')"`.
        cx.on_blur(&focus, window, |this: &mut Self, _, cx| this.cancel(cx)).detach();
        TargetPicker { candidates, active: 0, focus, closed: false }
    }

    pub fn focus_handle(&self) -> &FocusHandle {
        &self.focus
    }

    pub fn candidates(&self) -> &[ExecutionCandidate] {
        &self.candidates
    }

    pub fn active(&self) -> usize {
        self.active
    }

    /// `setActiveIndex`: clamped to the candidates.
    pub fn set_active(&mut self, index: isize, cx: &mut Context<Self>) {
        let last = self.candidates.len().saturating_sub(1) as isize;
        let index = index.clamp(0, last.max(0)) as usize;
        if index != self.active {
            self.active = index;
            cx.emit(TargetPickerEvent::ActiveChanged(index));
            cx.notify();
        }
    }

    /// `confirmCurrent`.
    pub fn confirm(&mut self, cx: &mut Context<Self>) {
        if self.closed {
            return;
        }
        if let Some(candidate) = self.candidates.get(self.active).cloned() {
            self.closed = true;
            cx.emit(TargetPickerEvent::Confirm(candidate));
        }
    }

    pub fn cancel(&mut self, cx: &mut Context<Self>) {
        if self.closed {
            return;
        }
        self.closed = true;
        cx.emit(TargetPickerEvent::Cancel);
    }

    /// `onKeydown`.
    pub fn key(&mut self, key: &str, cx: &mut Context<Self>) -> bool {
        match key {
            "down" => self.set_active(self.active as isize + 1, cx),
            "up" => self.set_active(self.active as isize - 1, cx),
            "enter" => self.confirm(cx),
            "escape" => self.cancel(cx),
            _ => return false,
        }
        true
    }
}

impl Render for TargetPicker {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let mono = cx.theme().mono_font_family.clone();
        let this = cx.entity().downgrade();
        let viewport = window.viewport_size();
        let mut rows = v_flex().py_1();
        for (index, candidate) in self.candidates.iter().enumerate() {
            let active = index == self.active;
            let label: SharedString = t(cx, &format!("editor.executionPicker.{}", candidate.label));
            let (chip_border, chip_bg) = if active {
                (with_opacity(theme.primary_foreground, 0.4), with_opacity(theme.primary_foreground, 0.1))
            } else {
                (theme.border, with_opacity(theme.muted, 0.5))
            };
            let hover = this.clone();
            let click = this.clone();
            rows = rows.child(
                h_flex()
                    .id(("execution-target", index))
                    .debug_selector(move || format!("execution-target-{index}"))
                    .mx_1()
                    .px_2()
                    .py(ds(6.))
                    .gap_2()
                    .items_center()
                    .rounded(ds(4.))
                    .text_size(ds(14.))
                    .cursor_pointer()
                    .when(active, |row| row.bg(theme.primary).text_color(theme.primary_foreground))
                    .when(!active, |row| {
                        row.hover(move |style| style.bg(theme.accent).text_color(theme.accent_foreground))
                    })
                    .on_mouse_move(move |_, _, cx| {
                        let _ = hover.update(cx, |picker, cx| picker.set_active(index as isize, cx));
                    })
                    .on_click(move |_, _, cx| {
                        let _ = click.update(cx, |picker, cx| {
                            picker.active = index;
                            picker.confirm(cx);
                        });
                    })
                    .child(
                        div()
                            .flex_shrink_0()
                            .px(ds(6.))
                            .py(ds(2.))
                            .rounded(ds(4.))
                            .border_1()
                            .border_color(chip_border)
                            .bg(chip_bg)
                            .text_size(ds(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .child(label),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font_family(mono.clone())
                            .text_size(ds(12.))
                            .opacity(0.8)
                            .child(candidate.sql.replace('\n', " ")),
                    ),
            );
        }
        let keys = this.clone();
        v_flex()
            .id("execution-target-picker")
            .debug_selector(|| "execution-target-picker".into())
            .track_focus(&self.focus)
            .w(ds(PICKER_WIDTH))
            .max_w(viewport.width - crate::workspace::metrics::ds_px(32., window))
            .rounded(theme.radius_md)
            .border_1()
            .border_color(theme.border)
            .bg(theme.popover)
            .text_color(theme.popover_foreground)
            .shadow_lg()
            .occlude()
            .on_key_down(move |event: &KeyDownEvent, _, cx| {
                let key = event.keystroke.key.clone();
                let handled = keys.update(cx, |picker, cx| picker.key(&key, cx)).unwrap_or(false);
                if handled {
                    cx.stop_propagation();
                }
            })
            .child(
                div().px_3().py_2().border_b_1().border_color(theme.border).bg(with_opacity(theme.muted, 0.4)).child(
                    div()
                        .text_size(ds(12.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(t(cx, "editor.executionPicker.title")),
                ),
            )
            .child(rows)
    }
}
