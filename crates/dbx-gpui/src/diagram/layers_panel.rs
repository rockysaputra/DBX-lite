//! layers_panel: P4.5 Task 6 (`LayerPanel.vue`, "LP", with its `ResizerHandle`, `SDD:2117-2131`).
//!
//! The left panel: a header with the Add button, one card per layer (collapse caret, colour dot, name with
//! rename, lock, eye, delete; when expanded the layer's tables and the "select existing" picker with its
//! filter box, multi-select, "Add N selected" and the collapsible "tables in other layers" list). The
//! panel's actions are `DiagramDialog` methods so the tests drive them directly; each one runs
//! `beforeMutate` (history) and `handleLayerChanged` (`SDD:564-568`: fit every layer, persist, reset the
//! scene) where Vue does.
//!
//! R4: there is no "New table" tab (draft tables are P4.6), so the tab strip shows "Select existing" alone,
//! and the per-table delete (`diagram.deleteLiveTable`) is absent. Auto-layout on switching a layer to
//! `auto` is not run (the mode is stored only).

use std::collections::{HashMap, HashSet};
use std::time::{SystemTime, UNIX_EPOCH};

use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    div, prelude::*, rgba, AnyElement, App, ClickEvent, Context, CursorStyle, Entity, Focusable, FontWeight,
    MouseButton, MouseDownEvent, SharedString, Subscription, WeakEntity, Window,
};

use super::dialog::DiagramDialog;
use super::layer_ops::{self, RenameError};
use super::layout::place_new_layer;
use super::model::{DiagramTable, LayerLayoutMode};
use crate::connection_dialog::widgets::{icon, text_input};
use crate::i18n::{t, t_args};
use crate::icons::IconName;
use crate::theme::{with_opacity, DbxTheme};
use crate::widgets::canvas::window_drag;
use crate::workspace::metrics::ds;

/// `leftPanelWidth = ref(224)`, `MIN_LEFT_WIDTH`, `MAX_LEFT_WIDTH` (`SDD:375-384`).
pub const PANEL_WIDTH: f32 = 224.;
pub const MIN_PANEL_WIDTH: f32 = 120.;
pub const MAX_PANEL_WIDTH: f32 = 400.;
/// `toast(.., 3000)` for the layer messages.
const LAYER_TOAST_MS: u64 = 3_000;

/// The panel's own state (the refs of `LP:35-46`, `store.activeLayerId`, `leftPanelWidth`).
pub(super) struct LayersUi {
    /// `store.activeLayerId`; unset or stale reads as the first layer (`loadLayers`, `removeLayer`).
    active: Option<String>,
    /// `editingLayerId`.
    editing: Option<String>,
    rename_input: Entity<InputState>,
    /// `addTableFilter`: one value, shown in every expanded layer's box.
    filter: String,
    /// The filter box of every expanded layer, with the subscription that reads its text (dropped together).
    filter_inputs: HashMap<String, (Entity<InputState>, Subscription)>,
    /// `selectedTableNames`: the picked table keys per layer, in pick order.
    selected: HashMap<String, Vec<String>>,
    /// `otherLayersExpandedByLayer`.
    others_open: HashSet<String>,
    width: f32,
    /// The pointer x (window px) of a running resize.
    resize_from: Option<f32>,
    _subscriptions: Vec<Subscription>,
}

impl LayersUi {
    pub(super) fn new(window: &mut Window, cx: &mut Context<DiagramDialog>) -> Self {
        let rename_input = cx.new(|cx| InputState::new(window, cx));
        let subscription = cx.subscribe(&rename_input, |dialog, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                dialog.commit_rename(cx);
            }
        });
        Self {
            active: None,
            editing: None,
            rename_input,
            filter: String::new(),
            filter_inputs: HashMap::new(),
            selected: HashMap::new(),
            others_open: HashSet::new(),
            width: PANEL_WIDTH,
            resize_from: None,
            _subscriptions: vec![subscription],
        }
    }

    /// A new load or `initialize`: the transient state goes (`clearLayers`).
    pub(super) fn reset(&mut self) {
        self.active = None;
        self.editing = None;
        self.filter.clear();
        self.selected.clear();
        self.others_open.clear();
    }

    /// `loadLayers` after a history step: the active layer is the first one again.
    pub(super) fn after_layers_replaced(&mut self) {
        self.active = None;
    }

    /// Whether a text box of the panel has the keyboard focus.
    pub(super) fn input_focused(&self, window: &Window, cx: &App) -> bool {
        self.rename_input.read(cx).focus_handle(cx).is_focused(window)
            || self.filter_inputs.values().any(|(input, _)| input.read(cx).focus_handle(cx).is_focused(window))
    }
}

/// An `on_click` handler that stops the click reaching the card header (`@click.stop`).
fn click(
    weak: &WeakEntity<DiagramDialog>,
    action: impl Fn(&mut DiagramDialog, &mut Window, &mut gpui_kit::Context<DiagramDialog>) + 'static,
) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    let weak = weak.clone();
    move |_, window, cx| {
        cx.stop_propagation();
        let _ = weak.update(cx, |dialog, cx| action(dialog, window, cx));
    }
}

/// `p-0.5 rounded hover:bg-muted transition-colors` icon button.
fn small_button(id: SharedString, theme: &DbxTheme) -> gpui_kit::Stateful<gpui_kit::Div> {
    let muted = theme.muted;
    div()
        .id(id.clone())
        .debug_selector(move || id.to_string())
        .flex_shrink_0()
        .p(ds(2.))
        .rounded(theme.radius_sm)
        .cursor_pointer()
        .hover(move |style| style.bg(muted))
}

fn text_box(label: SharedString, size: f32, line: f32, color: gpui_kit::Rgba) -> gpui_kit::Div {
    div().text_size(ds(size)).line_height(ds(line)).text_color(color).child(label)
}

// ------------------------------------------------------------------------------------------------
// Actions
// ------------------------------------------------------------------------------------------------

impl DiagramDialog {
    /// `store.activeLayerId`, falling back to the first layer.
    pub fn active_layer_id(&self) -> Option<String> {
        let stored = self.layers_ui.active.as_ref().filter(|id| self.layers.iter().any(|layer| layer.id == **id));
        stored.or_else(|| self.layers.first().map(|layer| &layer.id)).cloned()
    }

    pub fn layers_panel_width(&self) -> f32 {
        self.layers_ui.width
    }

    /// `handleLayerChanged` (`SDD:564-568`): every layer is fitted to its tables, the rows are written and the
    /// scene is set again.
    pub fn layers_changed(&mut self, cx: &mut Context<Self>) {
        self.fit_all_layers();
        self.persist(cx);
        self.mark_scene(false, cx);
    }

    /// How many subscriptions the panel holds: its rename box plus one per expanded layer's filter box.
    pub fn layers_subscription_count(&self) -> usize {
        self.layers_ui._subscriptions.len() + self.layers_ui.filter_inputs.len()
    }

    /// `handleAddLayer` (`SDD:553-562`): history, the first free slot, the layer, persist, reset the scene.
    pub fn add_layer(&mut self, cx: &mut Context<Self>) {
        self.record_history(cx);
        let heights = self.heights();
        let (position, width, height) = place_new_layer(&self.layers, &self.positions, &heights, None, None);
        let now_ms = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |elapsed| elapsed.as_millis() as u64);
        let rand = uuid::Uuid::new_v4().as_u128() as u32;
        let id = layer_ops::add_layer(&mut self.layers, None, position, (width, height), now_ms, rand).id.clone();
        self.layers_ui.active = Some(id);
        self.persist(cx);
        self.mark_scene(false, cx);
    }

    /// `handleRemoveLayer` (`LP:194`).
    pub fn delete_layer(&mut self, layer_id: &str, cx: &mut Context<Self>) {
        self.record_history(cx);
        layer_ops::remove_layer(&mut self.layers, layer_id);
        self.layers_ui.selected.remove(layer_id);
        self.layers_ui.others_open.remove(layer_id);
        self.layers_ui.filter_inputs.remove(layer_id);
        if self.layers_ui.editing.as_deref() == Some(layer_id) {
            self.layers_ui.editing = None;
        }
        self.layers_changed(cx);
    }

    /// `handleToggleVisibility` (`LP:303-307`).
    pub fn toggle_layer_visibility(&mut self, layer_id: &str, cx: &mut Context<Self>) {
        self.record_history(cx);
        layer_ops::toggle_visibility(&mut self.layers, layer_id);
        self.layers_changed(cx);
    }

    /// `handleToggleCollapse` (`LP:316-318`): the panel only; nothing is recorded or written.
    pub fn toggle_layer_collapsed(&mut self, layer_id: &str, cx: &mut Context<Self>) {
        layer_ops::toggle_collapse(&mut self.layers, layer_id);
        cx.notify();
    }

    /// `handleToggleLayoutLock` and `handleLayerLayoutModeChanged` (`LP:293`, `SDD:658-670`): history,
    /// the mode flips.
    /// - Locking (`free`) sizes that layer to its tables and redraws. Nothing is written (Vue persists on the
    ///   next drag, add or remove, not on the toggle).
    /// - Unlocking (`auto`) is `applyAutoLayout({ skipHistory: true })` (`SDD:570-642`): it returns when no
    ///   table is on the canvas, else re-lays out (ELK, P4.6: not built, positions stay), sizes the free
    ///   layers, redraws, **fits the view** and persists.
    pub fn toggle_layer_lock(&mut self, layer_id: &str, cx: &mut Context<Self>) {
        let Some(mode) = self.layers.iter().find(|layer| layer.id == layer_id).map(|layer| layer.layout_mode) else {
            return;
        };
        self.record_history(cx);
        let next = if mode == LayerLayoutMode::Free { LayerLayoutMode::Auto } else { LayerLayoutMode::Free };
        layer_ops::set_layout_mode(&mut self.layers, layer_id, next);
        let heights = self.heights();
        if next == LayerLayoutMode::Free {
            let positions = self.positions.clone();
            if let Some(layer) = self.layers.iter_mut().find(|layer| layer.id == layer_id) {
                super::layout::size_layer_to_fit(layer, &positions, &heights);
            }
            self.mark_scene(false, cx);
            return;
        }
        if !self.has_canvas_visible_tables() {
            self.mark_scene(false, cx);
            return;
        }
        // `fitAllFreeLayers` (`SDD:564`).
        let positions = self.positions.clone();
        for layer in self.layers.iter_mut().filter(|layer| layer.layout_mode == LayerLayoutMode::Free) {
            super::layout::size_layer_to_fit(layer, &positions, &heights);
        }
        self.persist(cx);
        self.mark_scene(true, cx);
    }

    /// `handleSetActiveLayer` and `handleFocusLayer` (`LP:320-323`, `SDD:644-654`): the layer becomes the
    /// active one; a hidden layer toasts, a shown one is fitted in the view.
    pub fn focus_layer(&mut self, layer_id: &str, cx: &mut Context<Self>) {
        let Some(visible) = self.layers.iter().find(|layer| layer.id == layer_id).map(|layer| layer.visible) else {
            return;
        };
        self.layers_ui.active = Some(layer_id.to_string());
        cx.notify();
        if !visible {
            let message = t(cx, "diagram.layerHiddenCannotFocus").to_string();
            self.toast(message, LAYER_TOAST_MS, cx);
            return;
        }
        let id = layer_id.to_string();
        self.canvas.update(cx, |canvas, cx| canvas.focus_layer(&id, cx));
    }

    /// `startRename` (`LP:274-288`).
    pub fn start_rename(&mut self, layer_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(name) = self.layers.iter().find(|layer| layer.id == layer_id).map(|layer| layer.name.clone()) else {
            return;
        };
        self.layers_ui.editing = Some(layer_id.to_string());
        self.layers_ui.rename_input.update(cx, |input, cx| {
            input.set_value(name, window, cx);
            input.focus(window, cx);
        });
        cx.notify();
    }

    /// `cancelRename` (`LP:269-272`).
    pub fn cancel_rename(&mut self, cx: &mut Context<Self>) {
        self.layers_ui.editing = None;
        cx.notify();
    }

    /// The layer being renamed, if any.
    pub fn renaming_layer(&self) -> Option<&str> {
        self.layers_ui.editing.as_deref()
    }

    /// Enter in the rename box.
    fn commit_rename(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.layers_ui.editing.clone() else { return };
        let name = self.layers_ui.rename_input.read(cx).value().to_string();
        let _ = self.rename_layer(&id, &name, cx);
    }

    /// `handleRenameLayer` (`LP:208`): blank or unchanged cancels the edit; a bad name toasts 3000 ms and
    /// keeps the edit open; a good one is recorded, applied and the edit closes.
    pub fn rename_layer(&mut self, layer_id: &str, name: &str, cx: &mut Context<Self>) -> Result<(), RenameError> {
        let before = self.history_snapshot();
        match layer_ops::rename_layer(&mut self.layers, layer_id, name) {
            Ok(()) => {
                self.history.push(before);
                self.layers_ui.editing = None;
                self.layers_changed(cx);
                Ok(())
            }
            Err(error) => {
                match error.toast_key() {
                    Some(key) => {
                        let message = t(cx, key).to_string();
                        self.toast(message, LAYER_TOAST_MS, cx);
                    }
                    None => self.layers_ui.editing = None,
                }
                cx.notify();
                Err(error)
            }
        }
    }

    /// `addTableFilter`.
    pub fn set_add_table_filter(&mut self, text: &str, cx: &mut Context<Self>) {
        if self.layers_ui.filter != text {
            self.layers_ui.filter = text.to_string();
            cx.notify();
        }
    }

    pub fn add_table_filter(&self) -> &str {
        &self.layers_ui.filter
    }

    /// `availableTables` filtered by `addTableFilter` (`LP:120-134`): the keys of the tables in no layer.
    pub fn available_table_keys(&self) -> Vec<String> {
        let multi = self.multi_schema();
        layer_ops::available_tables(&self.layers, &self.tables, multi)
            .into_iter()
            .filter(|table| layer_ops::matches_add_table_filter(table, &self.layers_ui.filter, multi))
            .map(|table| table.id(multi))
            .collect()
    }

    /// `getFilteredOtherLayerTables` (`LP:140-142`): the keys of the tables that sit in another layer.
    pub fn other_layer_table_keys(&self, layer_id: &str) -> Vec<String> {
        let multi = self.multi_schema();
        layer_ops::other_layer_tables(&self.layers, &self.tables, multi, layer_id)
            .into_iter()
            .filter(|table| layer_ops::matches_add_table_filter(table, &self.layers_ui.filter, multi))
            .map(|table| table.id(multi))
            .collect()
    }

    /// `toggleSelectedTable` (`LP:84-93`).
    pub fn toggle_table_selected(&mut self, layer_id: &str, key: &str, cx: &mut Context<Self>) {
        let selected = self.layers_ui.selected.entry(layer_id.to_string()).or_default();
        if let Some(index) = selected.iter().position(|existing| existing == key) {
            selected.remove(index);
        } else {
            selected.push(key.to_string());
        }
        cx.notify();
    }

    /// `selectAllAvailableTables` (`LP:197-200`): the selection becomes the filtered available tables.
    pub fn select_all_available(&mut self, layer_id: &str, cx: &mut Context<Self>) {
        let all = self.available_table_keys();
        self.layers_ui.selected.insert(layer_id.to_string(), all);
        cx.notify();
    }

    /// `selectAllTablesFromOtherLayers` (`LP:202-208`): adds the filtered other-layer tables.
    pub fn select_all_from_other_layers(&mut self, layer_id: &str, cx: &mut Context<Self>) {
        let others = self.other_layer_table_keys(layer_id);
        let selected = self.layers_ui.selected.entry(layer_id.to_string()).or_default();
        for key in others {
            if !selected.contains(&key) {
                selected.push(key);
            }
        }
        cx.notify();
    }

    /// `clearSelection` (`LP:210-212`).
    pub fn clear_layer_selection(&mut self, layer_id: &str, cx: &mut Context<Self>) {
        self.layers_ui.selected.insert(layer_id.to_string(), Vec::new());
        cx.notify();
    }

    pub fn selected_table_count(&self, layer_id: &str) -> usize {
        self.layers_ui.selected.get(layer_id).map_or(0, Vec::len)
    }

    /// `toggleOtherLayersExpanded` (`LP:144-152`).
    pub fn toggle_other_layers(&mut self, layer_id: &str, cx: &mut Context<Self>) {
        if !self.layers_ui.others_open.remove(layer_id) {
            self.layers_ui.others_open.insert(layer_id.to_string());
        }
        cx.notify();
    }

    pub fn other_layers_open(&self, layer_id: &str) -> bool {
        self.layers_ui.others_open.contains(layer_id)
    }

    /// `handleAddSelectedTables` (`LP:149`): nothing without a selection; else history, the tables leave
    /// their other layers and join this one, the picker resets, `handleLayerChanged`.
    pub fn add_selected_tables(&mut self, layer_id: &str, cx: &mut Context<Self>) {
        let selected = self.layers_ui.selected.get(layer_id).cloned().unwrap_or_default();
        if selected.is_empty() {
            return;
        }
        self.record_history(cx);
        let multi = self.multi_schema();
        layer_ops::add_tables_to_layer(&mut self.layers, layer_id, &selected, &self.tables, multi);
        self.layers_ui.selected.remove(layer_id);
        self.layers_ui.others_open.remove(layer_id);
        self.layers_ui.filter.clear();
        self.layers_changed(cx);
    }

    /// `handleRemoveTable` (`LP:268`).
    pub fn remove_table_from_layer(&mut self, layer_id: &str, table_name: &str, cx: &mut Context<Self>) {
        self.record_history(cx);
        let multi = self.multi_schema();
        layer_ops::remove_table_everywhere_in_layer(&mut self.layers, layer_id, table_name, &self.tables, multi);
        self.layers_changed(cx);
    }

    /// The resizer (`handleLeftResize`, `SDD:378-380`): `delta` design px.
    pub fn resize_layers_panel(&mut self, delta: f32, cx: &mut Context<Self>) {
        self.layers_ui.width = (self.layers_ui.width + delta).clamp(MIN_PANEL_WIDTH, MAX_PANEL_WIDTH);
        cx.notify();
    }

    /// Creates a filter box for every expanded layer and keeps their text equal to `addTableFilter`.
    fn sync_filter_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let expanded: HashSet<String> =
            self.layers.iter().filter(|layer| !layer.collapsed).map(|layer| layer.id.clone()).collect();
        self.layers_ui.filter_inputs.retain(|id, _| expanded.contains(id));
        for id in &expanded {
            if self.layers_ui.filter_inputs.contains_key(id) {
                continue;
            }
            let placeholder = t(cx, "diagram.filterTables");
            let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
            let subscription = cx.subscribe(&input, |dialog, input, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    let text = input.read(cx).value().to_string();
                    dialog.set_add_table_filter(&text, cx);
                }
            });
            self.layers_ui.filter_inputs.insert(id.clone(), (input, subscription));
        }
        let filter = self.layers_ui.filter.clone();
        for (input, _) in self.layers_ui.filter_inputs.values() {
            input.update(cx, |input, cx| {
                if input.value().as_ref() != filter.as_str() {
                    input.set_value(filter.clone(), window, cx);
                }
            });
        }
    }

    // --------------------------------------------------------------------------------------------
    // Drawing
    // --------------------------------------------------------------------------------------------

    /// The left panel and its resizer (`SDD:2117-2131`), drawn when the layers toggle is on and the diagram is
    /// ready (the dialog decides).
    pub(super) fn render_layers_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        self.sync_filter_inputs(window, cx);
        let theme = DbxTheme::get(cx);
        let weak = cx.entity().downgrade();
        let multi = self.multi_schema();
        let layers = self.layers.clone();
        let active = self.active_layer_id();
        let tables = self.tables.clone();
        let available: Vec<DiagramTable> = layer_ops::available_tables(&layers, &tables, multi)
            .into_iter()
            .filter(|table| layer_ops::matches_add_table_filter(table, &self.layers_ui.filter, multi))
            .cloned()
            .collect();

        // The header (`flex items-center justify-between px-3 py-2 border-b`).
        let add = small_button("diagram-layers-add".into(), &theme)
            .p(ds(6.))
            .child(icon(IconName::Plus, 16., theme.foreground))
            .on_click(click(&weak, |dialog, _, cx| dialog.add_layer(cx)));
        let header = h_flex()
            .flex_shrink_0()
            .items_center()
            .justify_between()
            .px(ds(12.))
            .py(ds(8.))
            .border_b_1()
            .border_color(theme.border)
            .child(
                div()
                    .text_size(ds(14.))
                    .line_height(ds(20.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.foreground)
                    // Vue hard-codes the English word in every locale (`LayerPanel.vue:324`).
                    .child("Layers"),
            )
            .child(add);

        // The list (`flex-1 overflow-y-auto p-2 space-y-1`).
        let mut list = v_flex()
            .id("diagram-layers-list")
            .debug_selector(|| "diagram-layers-list".into())
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .p(ds(8.))
            .gap(ds(4.));
        if layers.is_empty() {
            list = list.child(
                div()
                    .debug_selector(|| "diagram-layers-empty".into())
                    .py(ds(16.))
                    .flex()
                    .justify_center()
                    .text_center()
                    .child(text_box(t(cx, "diagram.noLayersYet"), 12., 16., theme.muted_foreground)),
            );
        }
        for layer in &layers {
            let card = self.render_layer_card(layer, active.as_deref(), &available, &tables, multi, &weak, &theme, cx);
            list = list.child(card);
        }

        let panel = v_flex()
            .id("diagram-layers-panel")
            .debug_selector(|| "diagram-layers-panel".into())
            .flex_none()
            .w(ds(self.layers_ui.width))
            .h_full()
            .max_h_full()
            .min_h_0()
            .bg(theme.background)
            .border_r_1()
            .border_color(theme.border)
            .child(header)
            .child(list);

        // `ResizerHandle`: `w-1 cursor-col-resize flex items-center justify-center hover:bg-muted/50`, the
        // inner bar `w-0.5 h-8 bg-border`.
        let resizing = self.layers_ui.resize_from.is_some();
        let (down, moves, up) = (weak.clone(), weak.clone(), weak);
        let resizer = div()
            .id("diagram-layers-resizer")
            .debug_selector(|| "diagram-layers-resizer".into())
            .relative()
            .flex_none()
            .w(ds(4.))
            .h_full()
            .flex()
            .items_center()
            .justify_center()
            .cursor(CursorStyle::ResizeLeftRight)
            .when(resizing, |handle| handle.bg(theme.muted))
            .hover(|style| style.bg(with_opacity(theme.muted, 0.5)))
            .on_mouse_down(MouseButton::Left, move |event: &MouseDownEvent, _, cx| {
                let x = f32::from(event.position.x);
                let _ = down.update(cx, |dialog, cx| {
                    dialog.layers_ui.resize_from = Some(x);
                    cx.notify();
                });
            })
            .child(div().w(ds(2.)).h(ds(32.)).bg(theme.border))
            .child(window_drag(
                resizing,
                CursorStyle::ResizeLeftRight,
                move |event, window, cx| {
                    let rem = f32::from(window.rem_size());
                    let x = f32::from(event.position.x);
                    let _ = moves.update(cx, |dialog, cx| {
                        if let Some(from) = dialog.layers_ui.resize_from {
                            dialog.layers_ui.resize_from = Some(x);
                            dialog.resize_layers_panel((x - from) * 16. / rem, cx);
                        }
                    });
                },
                move |_, _, cx| {
                    let _ = up.update(cx, |dialog, cx| {
                        dialog.layers_ui.resize_from = None;
                        cx.notify();
                    });
                },
            ));

        Some(h_flex().flex_none().h_full().min_h_0().child(panel).child(resizer).into_any_element())
    }

    #[allow(clippy::too_many_arguments)]
    fn render_layer_card(
        &mut self,
        layer: &super::model::DiagramLayer,
        active: Option<&str>,
        available: &[DiagramTable],
        tables: &[DiagramTable],
        multi: bool,
        weak: &WeakEntity<DiagramDialog>,
        theme: &DbxTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = layer.id.clone();
        let is_active = active == Some(id.as_str());
        let locked = layer.layout_mode == LayerLayoutMode::Free;
        let editing = self.layers_ui.editing.as_deref() == Some(id.as_str());
        let muted = theme.muted_foreground;

        // The header row (`flex items-center gap-1 px-2 py-1.5 cursor-pointer`).
        let caret = {
            let id = id.clone();
            small_button(format!("diagram-layer-collapse-{id}").into(), theme)
                .child(icon(if layer.collapsed { IconName::ChevronRight } else { IconName::ChevronDown }, 14., muted))
                .on_click(click(weak, move |dialog, _, cx| dialog.toggle_layer_collapsed(&id, cx)))
        };
        let dot = div().flex_shrink_0().size(ds(12.)).rounded_full().bg(super::canvas::parse_hex(&layer.color));

        let mut row = h_flex()
            .id(SharedString::from(format!("diagram-layer-row-{id}")))
            .debug_selector({
                let id = id.clone();
                move || format!("diagram-layer-row-{id}")
            })
            .group("diagram-layer-row")
            .items_center()
            .gap(ds(4.))
            .px(ds(8.))
            .py(ds(6.))
            .cursor_pointer()
            .on_click({
                let id = id.clone();
                click(weak, move |dialog, _, cx| dialog.focus_layer(&id, cx))
            })
            .child(caret)
            .child(dot);

        if editing {
            let stop_mouse = |_: &MouseDownEvent, _: &mut Window, cx: &mut App| cx.stop_propagation();
            let confirm = {
                let id = id.clone();
                small_button(format!("diagram-layer-rename-ok-{id}").into(), theme)
                    .child(icon(IconName::Check, 12., rgba_green()))
                    .on_click(click(weak, move |dialog, _, cx| {
                        let name = dialog.layers_ui.rename_input.read(cx).value().to_string();
                        let _ = dialog.rename_layer(&id, &name, cx);
                    }))
            };
            let cancel = small_button("diagram-layer-rename-cancel".into(), theme)
                .child(icon(IconName::X, 12., rgba_red()))
                .on_click(click(weak, |dialog, _, cx| dialog.cancel_rename(cx)));
            row = row
                .child(
                    div()
                        .id("diagram-layer-rename-wrap")
                        .flex_1()
                        .min_w_0()
                        .debug_selector(|| "diagram-layer-rename-input".into())
                        .on_mouse_down(MouseButton::Left, stop_mouse)
                        .on_click(|_, _, cx| cx.stop_propagation())
                        .on_key_down({
                            let weak = weak.clone();
                            move |event, _, cx| {
                                if event.keystroke.key == "escape" {
                                    cx.stop_propagation();
                                    let _ = weak.update(cx, |dialog, cx| dialog.cancel_rename(cx));
                                }
                            }
                        })
                        .child(
                            gpui_kit::Styled::h(text_input(&self.layers_ui.rename_input), ds(24.))
                                .px(ds(6.))
                                .text_size(ds(12.)),
                        ),
                )
                .child(confirm)
                .child(cancel);
        } else {
            let name = {
                let id = id.clone();
                let weak = weak.clone();
                div()
                    .id(SharedString::from(format!("diagram-layer-name-{id}")))
                    .debug_selector({
                        let id = id.clone();
                        move || format!("diagram-layer-name-{id}")
                    })
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .px(ds(4.))
                    .rounded(theme.radius_sm)
                    .cursor_pointer()
                    .text_size(ds(12.))
                    .line_height(ds(16.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.foreground)
                    .hover({
                        let hover = with_opacity(theme.muted, 0.5);
                        move |style| style.bg(hover)
                    })
                    .on_click(move |event: &ClickEvent, window, cx| {
                        if event.click_count() >= 2 {
                            cx.stop_propagation();
                            let id = id.clone();
                            let _ = weak.update(cx, |dialog, cx| dialog.start_rename(&id, window, cx));
                        }
                    })
                    .child(layer.name.clone())
            };
            let pencil = {
                let id = id.clone();
                small_button(format!("diagram-layer-pencil-{id}").into(), theme)
                    .opacity(0.)
                    .group_hover("diagram-layer-row", |style| style.opacity(1.))
                    .child(icon(IconName::Pencil, 12., muted))
                    .on_click(click(weak, move |dialog, window, cx| dialog.start_rename(&id, window, cx)))
            };
            let lock = {
                let id = id.clone();
                small_button(format!("diagram-layer-lock-{id}").into(), theme)
                    .child(icon(if locked { IconName::Lock } else { IconName::LockOpen }, 12., muted))
                    .on_click(click(weak, move |dialog, _, cx| dialog.toggle_layer_lock(&id, cx)))
            };
            let eye = {
                let id = id.clone();
                small_button(format!("diagram-layer-eye-{id}").into(), theme)
                    .child(if layer.visible {
                        icon(IconName::Eye, 12., muted)
                    } else {
                        icon(IconName::EyeOff, 12., with_opacity(muted, 0.5))
                    })
                    .on_click(click(weak, move |dialog, _, cx| dialog.toggle_layer_visibility(&id, cx)))
            };
            let delete = {
                let id = id.clone();
                small_button(format!("diagram-layer-delete-{id}").into(), theme)
                    .child(icon(IconName::Trash2, 12., rgba_red()))
                    .on_click(click(weak, move |dialog, _, cx| dialog.delete_layer(&id, cx)))
            };
            row = row.child(name).child(pencil).child(lock).child(eye).child(delete);
        }

        let mut card = v_flex()
            .debug_selector({
                let id = id.clone();
                move || format!("diagram-layer-{id}")
            })
            .flex_shrink_0()
            .rounded(theme.radius_md)
            .border_1()
            .when(is_active, |card| card.border_color(theme.primary).bg(with_opacity(theme.primary, 0.05)))
            .when(!is_active, |card| card.border_color(theme.border))
            .child(row);
        if !layer.collapsed {
            card = card.child(self.render_layer_body(layer, available, tables, multi, weak, theme, cx));
        }
        card.into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn render_layer_body(
        &mut self,
        layer: &super::model::DiagramLayer,
        available: &[DiagramTable],
        tables: &[DiagramTable],
        multi: bool,
        weak: &WeakEntity<DiagramDialog>,
        theme: &DbxTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = layer.id.clone();
        let selected = self.layers_ui.selected.get(&id).cloned().unwrap_or_default();
        let muted = theme.muted_foreground;

        // The layer's tables (`space-y-0.5`, each `px-2 py-1 rounded text-xs bg-muted/50`).
        let members = layer_ops::layer_tables(layer, tables, multi).into_iter().map(|table| {
            let key = table.id(multi);
            let remove = {
                let (id, key) = (id.clone(), key.clone());
                small_button(format!("diagram-layer-remove-{id}-{key}").into(), theme)
                    .child(icon(IconName::X, 12., muted))
                    .on_click(click(weak, move |dialog, _, cx| dialog.remove_table_from_layer(&id, &key, cx)))
            };
            h_flex()
                .debug_selector({
                    let (id, key) = (id.clone(), key.clone());
                    move || format!("diagram-layer-member-{id}-{key}")
                })
                .items_center()
                .gap(ds(4.))
                .px(ds(8.))
                .py(ds(4.))
                .rounded(theme.radius_sm)
                .bg(with_opacity(theme.muted, 0.5))
                .text_size(ds(12.))
                .line_height(ds(16.))
                .child(div().flex_1().min_w_0().truncate().child(key))
                .child(remove)
        });
        let members = v_flex().gap(ds(2.)).children(members);

        // The tab strip: "Select existing" only (R4).
        let tabs = h_flex().border_b_1().border_color(theme.border).child(
            div()
                .flex_1()
                .px(ds(4.))
                .py(ds(4.))
                .flex()
                .justify_center()
                .border_b_2()
                .border_color(theme.primary)
                .text_color(theme.primary)
                .font_weight(FontWeight::MEDIUM)
                .text_size(ds(10.))
                .line_height(ds(15.))
                .child(t(cx, "diagram.tabSelectExisting")),
        );

        // Select all / Clear (`text-[9px] bg-muted py-0.5 rounded`).
        let mini =
            |sel: String, label: SharedString, action: fn(&mut DiagramDialog, &str, &mut Context<DiagramDialog>)| {
                let id = id.clone();
                div()
                    .id(SharedString::from(sel.clone()))
                    .debug_selector(move || sel.clone())
                    .flex_1()
                    .flex()
                    .justify_center()
                    .py(ds(2.))
                    .rounded(theme.radius_sm)
                    .bg(theme.muted)
                    .cursor_pointer()
                    .hover({
                        let hover = with_opacity(theme.muted, 0.8);
                        move |style| style.bg(hover)
                    })
                    .text_size(ds(9.))
                    .line_height(ds(13.))
                    .text_color(theme.foreground)
                    .child(label)
                    .on_click(click(weak, move |dialog, _, cx| action(dialog, &id, cx)))
            };
        let select_row = h_flex()
            .gap(ds(4.))
            .child(mini(
                format!("diagram-layer-select-all-{id}"),
                t(cx, "diagram.selectAll"),
                DiagramDialog::select_all_available,
            ))
            .child(mini(
                format!("diagram-layer-clear-{id}"),
                t(cx, "diagram.clearSelection"),
                DiagramDialog::clear_layer_selection,
            ));

        let filter = self.layers_ui.filter_inputs.get(&id).map(|(input, _)| {
            div()
                .id(SharedString::from(format!("diagram-layer-filter-wrap-{id}")))
                .debug_selector({
                    let id = id.clone();
                    move || format!("diagram-layer-filter-{id}")
                })
                .on_click(|_, _, cx| cx.stop_propagation())
                .child(gpui_kit::Styled::h(text_input(input), ds(28.)).px(ds(8.)).text_size(ds(11.)))
        });

        // The picker rows (`px-2 py-1 text-xs hover:bg-muted/50 cursor-pointer`).
        let pick_row = |table: &DiagramTable, other: Option<(&str, gpui_kit::Rgba)>, picked: bool| {
            let key = table.id(multi);
            let toggle = {
                let (id, key) = (id.clone(), key.clone());
                click(weak, move |dialog, _, cx| dialog.toggle_table_selected(&id, &key, cx))
            };
            let check = if picked {
                icon(IconName::SquareCheck, 12., theme.primary)
            } else {
                icon(IconName::Square, 12., muted)
            };
            let check = div().relative().flex_shrink_0().child(check).children(other.map(|(_, color)| {
                div()
                    .absolute()
                    .top(ds(-2.))
                    .right(ds(-2.))
                    .size(ds(6.))
                    .rounded_full()
                    .border_1()
                    .border_color(theme.background)
                    .bg(color)
            }));
            let mut row = h_flex()
                .id(SharedString::from(format!("diagram-layer-pick-{id}-{key}")))
                .debug_selector({
                    let (id, key) = (id.clone(), key.clone());
                    move || format!("diagram-layer-pick-{id}-{key}")
                })
                .items_center()
                .gap(ds(6.))
                .px(ds(8.))
                .py(ds(4.))
                .cursor_pointer()
                .text_size(ds(12.))
                .line_height(ds(16.))
                .hover({
                    let hover = with_opacity(theme.muted, 0.5);
                    move |style| style.bg(hover)
                })
                .on_click(toggle)
                .child(check)
                .child(div().flex_1().min_w_0().truncate().when(other.is_some(), |name| name.opacity(0.7)).child(key));
            if let Some((layer_name, _)) = other {
                row = row.child(
                    div()
                        .flex_shrink_0()
                        .px(ds(4.))
                        .py(ds(2.))
                        .rounded(theme.radius_sm)
                        .bg(with_opacity(theme.muted_foreground, 0.1))
                        .text_size(ds(9.))
                        .line_height(ds(13.))
                        .text_color(muted)
                        .child(layer_name.to_string()),
                );
            }
            row
        };
        let empty_row = |text: SharedString| {
            div().px(ds(8.)).py(ds(8.)).flex().justify_center().child(text_box(text, 10., 15., muted))
        };

        let mut avail_rows: Vec<AnyElement> = available
            .iter()
            .map(|table| pick_row(table, None, selected.contains(&table.id(multi))).into_any_element())
            .collect();
        if avail_rows.is_empty() {
            avail_rows.push(
                empty_row(t(cx, "diagram.noMatchingTables"))
                    .debug_selector({
                        let id = id.clone();
                        move || format!("diagram-layer-no-match-{id}")
                    })
                    .into_any_element(),
            );
        }
        let avail_box = v_flex()
            .id(SharedString::from(format!("diagram-layer-avail-{id}")))
            .gap(ds(2.))
            .max_h(ds(192.))
            .overflow_y_scroll()
            .border_1()
            .border_color(theme.border)
            .rounded(theme.radius_sm)
            .children(avail_rows);

        // "Tables in other layers" (shown with two or more layers).
        let others = (self.layers.len() > 1).then(|| {
            let open = self.layers_ui.others_open.contains(&id);
            let toggle = {
                let id = id.clone();
                div()
                    .id(SharedString::from(format!("diagram-layer-others-toggle-{id}")))
                    .debug_selector({
                        let id = id.clone();
                        move || format!("diagram-layer-others-toggle-{id}")
                    })
                    .flex()
                    .items_center()
                    .gap(ds(2.))
                    .min_w_0()
                    .cursor_pointer()
                    .text_size(ds(9.))
                    .line_height(ds(13.))
                    .text_color(muted)
                    .child(icon(if open { IconName::ChevronDown } else { IconName::ChevronRight }, 12., muted))
                    .child(div().truncate().child(t(cx, "diagram.tablesInOtherLayers")))
                    .on_click(click(weak, move |dialog, _, cx| dialog.toggle_other_layers(&id, cx)))
            };
            let select_all = {
                let id = id.clone();
                div()
                    .id(SharedString::from(format!("diagram-layer-others-all-{id}")))
                    .debug_selector({
                        let id = id.clone();
                        move || format!("diagram-layer-others-all-{id}")
                    })
                    .flex_shrink_0()
                    .cursor_pointer()
                    .text_size(ds(9.))
                    .line_height(ds(13.))
                    .text_color(with_opacity(theme.primary, 0.7))
                    .child(t(cx, "diagram.selectAll"))
                    .on_click(click(weak, move |dialog, _, cx| dialog.select_all_from_other_layers(&id, cx)))
            };
            let mut section = v_flex().mt(ds(4.)).child(
                h_flex().items_center().justify_between().mb(ds(4.)).gap(ds(4.)).child(toggle).child(select_all),
            );
            if open {
                let filter_text = self.layers_ui.filter.clone();
                let mut rows: Vec<AnyElement> = layer_ops::other_layer_tables(&self.layers, tables, multi, &id)
                    .into_iter()
                    .filter(|table| layer_ops::matches_add_table_filter(table, &filter_text, multi))
                    .map(|table| {
                        let owner = layer_ops::find_layer_for_table(&self.layers, table, multi, Some(&id));
                        let name = owner.map_or("", |owner| owner.name.as_str());
                        let color =
                            owner.map_or(gpui_kit::rgba(0xcccccc), |owner| super::canvas::parse_hex(&owner.color));
                        pick_row(table, Some((name, color)), selected.contains(&table.id(multi))).into_any_element()
                    })
                    .collect();
                if rows.is_empty() {
                    rows.push(empty_row(t(cx, "diagram.noMatchingTables")).into_any_element());
                }
                section = section.child(
                    v_flex()
                        .id(SharedString::from(format!("diagram-layer-others-{id}")))
                        .debug_selector({
                            let id = id.clone();
                            move || format!("diagram-layer-others-{id}")
                        })
                        .gap(ds(2.))
                        .max_h(ds(128.))
                        .overflow_y_scroll()
                        .border_1()
                        .border_color(theme.border)
                        .rounded(theme.radius_sm)
                        .bg(with_opacity(theme.muted, 0.2))
                        .children(rows),
                );
            }
            section
        });

        // "Add N selected" (`w-full mt-1 text-xs bg-primary text-primary-foreground py-1 rounded`).
        let count = selected.len();
        let add_selected = {
            let id = id.clone();
            div()
                .id(SharedString::from(format!("diagram-layer-add-selected-{id}")))
                .debug_selector({
                    let id = id.clone();
                    move || format!("diagram-layer-add-selected-{id}")
                })
                .mt(ds(4.))
                .w_full()
                .py(ds(4.))
                .flex()
                .justify_center()
                .rounded(theme.radius_sm)
                .bg(theme.primary)
                .text_color(theme.primary_foreground)
                .text_size(ds(12.))
                .line_height(ds(16.))
                .child(t_args(cx, "diagram.addSelectedCount", &[("count", &count.to_string())]))
                .map(|button| {
                    if count == 0 {
                        button.opacity(0.5)
                    } else {
                        button
                            .cursor_pointer()
                            .on_click(click(weak, move |dialog, _, cx| dialog.add_selected_tables(&id, cx)))
                    }
                })
        };

        v_flex()
            .px(ds(8.))
            .pb(ds(8.))
            .child(members)
            .child(
                v_flex().mt(ds(8.)).gap(ds(6.)).child(tabs).child(
                    v_flex()
                        .gap(ds(4.))
                        .child(select_row)
                        .children(filter)
                        .child(avail_box)
                        .children(others)
                        .child(add_selected),
                ),
            )
            .into_any_element()
    }
}

/// `text-green-500`.
fn rgba_green() -> gpui_kit::Rgba {
    rgba(0x22c55eff)
}

/// `text-red-500`.
fn rgba_red() -> gpui_kit::Rgba {
    rgba(0xef4444ff)
}
