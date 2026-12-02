//! zoom_controls: P4.5 Task 6 (`ZoomControls.vue`, "ZC"; undo and redo; fullscreen).
//!
//! The column at the bottom left of the canvas pane (`absolute bottom-3 left-3 z-50 flex-col gap-1`): Undo,
//! Redo, a divider, Zoom in, Zoom out, a divider, Fit view, Reset zoom. The history is `graph-store.ts:55-80`
//! through [`DiagramHistory`]; the keys are `SDD:1957-1975`; fullscreen is `SDD:1660-1815` over
//! `window.toggle_fullscreen()` (R9).

use gpui_kit::component::v_flex;
use gpui_kit::{div, prelude::*, AnyElement, Context, Focusable as _, KeyDownEvent, Window};

use super::dialog::DiagramDialog;
use super::history::HistorySnapshot;
use super::layout::fit_all_free_layers;
use crate::connection_dialog::widgets::{button_frame, icon, ButtonVariant};
use crate::icons::IconName;
use crate::theme::DbxTheme;
use crate::workspace::metrics::ds;

/// The fullscreen bookkeeping of `SDD:1660-1668`.
#[derive(Debug, Default)]
pub(super) struct FullscreenState {
    /// `isFullscreen`.
    on: bool,
    /// `diagramOwnedFullscreen`: this dialog entered fullscreen, so closing leaves it.
    owned: bool,
    /// `fullscreenTransitionTarget`: the state a started transition is heading for.
    target: Option<bool>,
    /// `viewportBeforeFullscreen`: zoom and scroll, restored on exit (`SDD:1735-1745`).
    saved_view: Option<(f32, f32, f32)>,
}

impl DiagramDialog {
    // ------------------------------------------------------------------------------ fullscreen

    /// `isFullscreen` (`SDD:1660`).
    pub fn is_fullscreen(&self) -> bool {
        self.fullscreen.on
    }

    /// Whether this dialog entered fullscreen (`diagramOwnedFullscreen`).
    pub fn entered_fullscreen(&self) -> bool {
        self.fullscreen.owned
    }

    /// `toggleFullscreen` (`SDD:1780-1783`, R9). Entering remembers the viewport; the fit (entering) or the
    /// restore (leaving) runs once the window has landed (`sync_fullscreen`).
    pub fn toggle_fullscreen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.fullscreen.on {
            // `exitFullscreen` (`SDD:1766-1790`).
            self.fullscreen.target = Some(false);
            if window.is_fullscreen() {
                window.toggle_fullscreen();
            }
            self.fullscreen.on = false;
            self.fullscreen.owned = false;
        } else {
            // `enterFullscreen` (`SDD:1752-1777`): `captureDiagramViewport` first.
            if self.fullscreen.saved_view.is_none() {
                let transform = self.canvas.read(cx).canvas().read(cx).viewport().transform();
                self.fullscreen.saved_view = Some((transform.zoom, transform.scroll.x, transform.scroll.y));
            }
            self.fullscreen.target = Some(true);
            if !window.is_fullscreen() {
                window.toggle_fullscreen();
            }
            self.fullscreen.on = true;
            self.fullscreen.owned = true;
        }
        cx.notify();
    }

    /// Closing leaves fullscreen only when this dialog entered it (`diagramOwnedFullscreen`, `SDD:2050`).
    pub(super) fn exit_fullscreen_if_owned(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.fullscreen.owned && window.is_fullscreen() {
            window.toggle_fullscreen();
        }
        self.fullscreen = FullscreenState::default();
        cx.notify();
    }

    /// [`Self::exit_fullscreen_if_owned`] for a close that arrives without a window (the layer closed on its
    /// own): the window is reached through its handle on the next turn.
    pub(super) fn exit_fullscreen_if_owned_deferred(&mut self, cx: &mut Context<Self>) {
        if !self.fullscreen.owned {
            return;
        }
        self.fullscreen = FullscreenState::default();
        let handle = self.window_handle;
        cx.defer(move |cx| {
            let _ = handle.update(cx, |_, window, _| {
                if window.is_fullscreen() {
                    window.toggle_fullscreen();
                }
            });
        });
    }

    /// `syncFullscreenState` and `syncFullscreenLayout` (`SDD:1688-1704`, `:1747-1757`), run each frame: a
    /// transition this dialog started wins until the window lands on its target (then the view is fitted on
    /// entering and restored on leaving); a change from outside (the OS button) is followed.
    pub(super) fn sync_fullscreen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let actual = window.is_fullscreen();
        if let Some(target) = self.fullscreen.target {
            if actual == target {
                self.fullscreen.target = None;
                self.after_fullscreen_change(actual, window, cx);
            }
            return;
        }
        if actual != self.fullscreen.on {
            self.fullscreen.on = actual;
            if !actual {
                self.fullscreen.owned = false;
            }
            self.after_fullscreen_change(actual, window, cx);
        }
    }

    fn after_fullscreen_change(&mut self, entered: bool, window: &mut Window, cx: &mut Context<Self>) {
        let canvas = self.canvas.read(cx).canvas().clone();
        if entered {
            // `fitDiagramView()` (`SDD:1775`).
            canvas.update(cx, |canvas, cx| canvas.request_fit(window, cx));
        } else if let Some((zoom, x, y)) = self.fullscreen.saved_view.take() {
            // `restoreDiagramViewport` (`SDD:1735-1745`).
            canvas.update(cx, |canvas, cx| {
                canvas.set_zoom(zoom, None, cx);
                canvas.scroll_to(x, y, cx);
            });
        }
    }

    // ------------------------------------------------------------------------------ undo and redo

    /// `captureHistorySnapshot` (`SDD:134-153`) over what P4.5 owns.
    pub(super) fn history_snapshot(&self) -> HistorySnapshot {
        HistorySnapshot { positions: self.positions.clone(), layers: self.layers.clone() }
    }

    /// `recordHistory` (`SDD:155-157`).
    pub(super) fn record_history(&mut self, cx: &mut Context<Self>) {
        let snapshot = self.history_snapshot();
        self.history.push(snapshot);
        cx.notify();
    }

    pub fn can_undo(&self) -> bool {
        self.history.can_undo()
    }

    pub fn can_redo(&self) -> bool {
        self.history.can_redo()
    }

    /// `handleUndo` (`SDD:201`).
    pub fn undo(&mut self, cx: &mut Context<Self>) {
        let current = self.history_snapshot();
        if let Some(restored) = self.history.undo(current) {
            self.apply_history_snapshot(restored, cx);
        }
    }

    /// `handleRedo` (`SDD:202-205`).
    pub fn redo(&mut self, cx: &mut Context<Self>) {
        let current = self.history_snapshot();
        if let Some(restored) = self.history.redo(current) {
            self.apply_history_snapshot(restored, cx);
        }
    }

    /// `applyHistorySnapshot` (`SDD:174`): positions and layers come back, every free layer is fitted,
    /// the rows are written and the scene is set again.
    fn apply_history_snapshot(&mut self, snapshot: HistorySnapshot, cx: &mut Context<Self>) {
        self.positions = snapshot.positions;
        self.layers = snapshot.layers;
        self.layers_ui.after_layers_replaced();
        let heights = self.heights();
        fit_all_free_layers(&mut self.layers, &self.positions, &heights);
        self.persist(cx);
        self.mark_scene(false, cx);
    }

    /// `handleKeydown` (`SDD:1957-1975`): Mod+Z undoes, Mod+Y and Mod+Shift+Z redo; ignored while a text box
    /// has the focus (the box has its own undo).
    pub(super) fn handle_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let modifiers = &event.keystroke.modifiers;
        if !(modifiers.control || modifiers.platform) || self.typing(window, cx) {
            return;
        }
        match (event.keystroke.key.to_lowercase().as_str(), modifiers.shift) {
            ("z", false) => self.undo(cx),
            ("y", _) | ("z", true) => self.redo(cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    /// `typing` (`SDD:1962`): the search box, a layer-panel box or the schema search has the focus.
    fn typing(&self, window: &Window, cx: &gpui_kit::App) -> bool {
        self.search_input.read(cx).focus_handle(cx).is_focused(window)
            || self.layers_ui.input_focused(window, cx)
            || self.schema_select.read(cx).search_focused(window, cx)
    }

    // ------------------------------------------------------------------------------ the control column

    /// `ZoomControls.vue` (`ZC:46-62`).
    pub(super) fn render_zoom_controls(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = DbxTheme::get(cx);
        let weak = cx.entity().downgrade();
        let control = |id: &'static str, name: IconName, disabled: bool| {
            // `Button variant="outline" size="icon" class="h-7 w-7"`, a 14 px icon.
            button_frame(id, ButtonVariant::Outline, disabled, &theme).size(ds(28.)).child(icon(
                name,
                14.,
                theme.foreground,
            ))
        };
        let divider = || div().w(ds(1.)).h(ds(4.)).my(ds(4.)).bg(theme.border);

        let undo = {
            let weak = weak.clone();
            let disabled = !self.can_undo();
            control("diagram-zc-undo", IconName::Undo2, disabled).when(!disabled, |button| {
                button.on_click(move |_, _, cx| {
                    let _ = weak.update(cx, |dialog, cx| dialog.undo(cx));
                })
            })
        };
        let redo = {
            let weak = weak.clone();
            let disabled = !self.can_redo();
            control("diagram-zc-redo", IconName::Redo2, disabled).when(!disabled, |button| {
                button.on_click(move |_, _, cx| {
                    let _ = weak.update(cx, |dialog, cx| dialog.redo(cx));
                })
            })
        };
        let zoom_in = {
            let canvas = self.canvas.clone();
            control("diagram-zc-zoom-in", IconName::ZoomIn, false)
                .on_click(move |_, _, cx| canvas.update(cx, |canvas, cx| canvas.zoom_in(cx)))
        };
        let zoom_out = {
            let canvas = self.canvas.clone();
            control("diagram-zc-zoom-out", IconName::ZoomOut, false)
                .on_click(move |_, _, cx| canvas.update(cx, |canvas, cx| canvas.zoom_out(cx)))
        };
        // `fitToView` and `resetZoom` both run `fitView({ padding: 0.15, minZoom: 0.05, maxZoom: 2 })`.
        let fit = {
            let canvas = self.canvas.clone();
            control("diagram-zc-fit", IconName::Maximize2, false)
                .on_click(move |_, _, cx| canvas.update(cx, |canvas, cx| canvas.fit(cx)))
        };
        let reset = {
            let canvas = self.canvas.clone();
            control("diagram-zc-reset", IconName::RotateCcw, false)
                .on_click(move |_, _, cx| canvas.update(cx, |canvas, cx| canvas.fit(cx)))
        };
        v_flex()
            .debug_selector(|| "diagram-zoom-controls".into())
            .occlude()
            .absolute()
            .bottom(ds(12.))
            .left(ds(12.))
            .items_center()
            .gap(ds(4.))
            .child(undo)
            .child(redo)
            .child(divider())
            .child(zoom_in)
            .child(zoom_out)
            .child(divider())
            .child(fit)
            .child(reset)
            .into_any_element()
    }
}
