//! The form grid view: [`FormGrid<D>`] over a [`FormGridDelegate`].
//!
//! Spike decisions (ledger, P3.3 Task 8 Step 1), as amended by the end-review fix round:
//! 1. One shared editor: a single `InputState` is drawn in the focused Text cell; every other Text
//!    cell is a painted copy of the control (`structure-grid-control` is transparent, `TSE:5390`).
//!    Every keystroke emits [`FormGridEvent::TextChanged`] (Vue's `v-model` updates the draft on
//!    each one); the edit commits on Enter, Tab or blur. Escape leaves the text alone and
//!    propagates, as it does on a Vue `<Input>`.
//! 2. Plain rows in one scroll container (Vue's grid is a plain `<table>`), not a `uniform_list`.
//!    The header is a sticky overlay (`thead sticky top-0`): it sits at `-scroll.y` inside the
//!    scrolled content, so it scrolls sideways with the cells and stays at the top. The grid draws
//!    the scroller's 8 px vertical scrollbar and Vue's fixed horizontal bar under it
//!    (`structure-horizontal-scrollbar`, `TSE:4973`, `:5355-5387`).
//! 3. One shared [`SearchableSelect`] per grid with an owner anchor ([`SearchableSelect::set_anchor`]):
//!    its card opens through `popover_layer` under the painted cell's control bounds (row bounds from
//!    the last paint plus the column offsets). A non-searchable Select (reka `<Select>`) opens the
//!    grid's own list card through the same layer. Both close on an outside press without eating
//!    it (reka's non-modal popover).
//! 4. One `FocusHandle` for the grid (key context `FormGrid`) and a model-driven cell focus kept by
//!    row key, so it follows its row when rows are inserted, removed or moved. The editor's, the
//!    select's and the Custom cells' handles live inside it, so "focus within" covers them.
//!    Tab / Shift+Tab / Escape are bound in the `FormGrid` context, under the `Input` context's own
//!    bindings (unhandled `IndentInline` falls through to them) and above `Root`'s Tab; past the
//!    last (first) stop they propagate, so the focus leaves the grid.
//! 5. Header resize, row drag and scrollbar drag follow window-level mouse move / up listeners
//!    registered while the gesture runs (`splitter.rs` `probe`; Vue listens on `document` /
//!    `window`).
//!
//! Re-entrancy: the delegate is called inside the grid's update. It must change only its own data;
//! owners learn about edits from the events, which arrive after the update unwinds.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    canvas, div, point, prelude::*, px, relative, size, svg, AnyElement, App, Bounds, ClickEvent, Context, CursorStyle,
    Empty, Entity, EventEmitter, FocusHandle, Focusable, FontWeight, Global, KeyBinding, KeyDownEvent, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, PlatformInput, Point, ScrollEvent, ScrollHandle,
    SharedString, Subscription, Window,
};
use serde_json::Value;

use super::model::{
    can_drop_generic, insertion_index_from_point, is_synthetic_context_menu_click, load_widths, next_focus,
    option_label, resize_width, save_widths_payload, scrollbar_drag_scroll, scrollbar_grab, scrollbar_thumb, CellKind,
    CellRef, CellState, CellValue, ClickMods, ColumnSpec, FormGridMetrics, RowFlags, RowSelection, WidthPersistence,
};
use crate::i18n::t;
use crate::icons::IconName;
use crate::settings::SettingsStore;
use crate::theme::{with_opacity, DbxTheme};
use crate::widgets::searchable_select::{popover_layer_with, SearchableSelect, SearchableSelectEvent};
use crate::workspace::metrics::{ds, rem_scale};

gpui_kit::actions!(form_grid, [FocusNextCell, FocusPrevCell, CancelCellEdit]);

/// The key context of the grid root.
pub const CONTEXT: &str = "FormGrid";
/// The resize handle (`w-1`).
pub const RESIZE_HANDLE_WIDTH: f32 = 4.;
/// The search-match bar on the first cell (`inset 3px 0 0`).
pub const MATCH_BAR_WIDTH: f32 = 3.;
/// The opacity of a dimmed row (`opacity-60`) and of the dragged row (`opacity-55`).
pub const DIMMED_OPACITY: f32 = 0.6;
pub const DRAGGED_OPACITY: f32 = 0.55;
/// `.structure-horizontal-scrollbar` `height: 10px` (`TSE:5360-5367`).
pub const HORIZONTAL_SCROLLBAR_HEIGHT: f32 = 10.;
/// `.structure-table-scroller::-webkit-scrollbar` `width: 8px` (`TSE:5355-5358`).
pub const VERTICAL_SCROLLBAR_WIDTH: f32 = 8.;
/// `.structure-horizontal-scrollbar__thumb` `min-width: 24px`.
pub const SCROLLBAR_THUMB_MIN: f32 = 24.;
/// The monospace face of `font-mono` controls.
pub const MONO_FAMILY: &str = "Menlo";
/// A reka `SelectItem` (`py-1` around a 20 px line) and the `min-w-[8rem]` of its content.
const PLAIN_OPTION_HEIGHT: f32 = 28.;
const PLAIN_MIN_WIDTH: f32 = 128.;
/// How many frames a scroll to a row that has no painted height yet retries on its own; after
/// that it waits for the next render (a hidden grid must not redraw every frame).
pub const SCROLL_RETRY_FRAMES: u8 = 3;

/// What the grid asks of its owner.
///
/// Every method runs inside the grid's own update. A delegate changes only the data it owns and
/// never updates another entity synchronously (that entity may be the one updating the grid, as
/// when an owner calls [`FormGrid::focus_cell`], and GPUI panics on the re-entry). Owners subscribe
/// to [`FormGridEvent`] instead.
pub trait FormGridDelegate: Sized + 'static {
    fn columns(&self) -> &[ColumnSpec];
    fn row_count(&self) -> usize;
    fn row_key(&self, row: usize) -> String;
    fn row_flags(&self, row: usize) -> RowFlags;
    fn cell(&self, row: usize, col: usize) -> CellState;
    /// A committed edit: text on Enter, Tab or blur; checkbox on toggle; select on choice. Change
    /// the delegate's own rows only; [`FormGridEvent::CellCommitted`] follows for owners.
    fn commit(
        &mut self,
        row: usize,
        col: usize,
        value: CellValue,
        window: &mut Window,
        cx: &mut Context<FormGrid<Self>>,
    );
    fn render_custom(
        &mut self,
        _row: usize,
        _col: usize,
        _window: &mut Window,
        _cx: &mut Context<FormGrid<Self>>,
    ) -> AnyElement {
        Empty.into_any_element()
    }
    /// The Tab stops inside a Custom cell, in DOM order (the inputs, selects and buttons the cell
    /// draws). The grid moves Tab / Shift+Tab through them, notes the cell when one takes the
    /// focus, and selects its row as keyboard focus does (`@focusin`, `TSE:2419`).
    fn custom_focus(&self, _row: usize, _col: usize, _cx: &App) -> Vec<FocusHandle> {
        Vec::new()
    }
    /// A header cell's content in place of the translated label (the actions column's "#" box,
    /// `TSE:4420-4424`). The cell keeps its padding, border and resize handle.
    fn render_header(
        &self,
        _col: usize,
        _window: &mut Window,
        _cx: &mut Context<FormGrid<Self>>,
    ) -> Option<AnyElement> {
        None
    }
    /// Per-field setup of the shared searchable select, run on each open after the grid's own
    /// (options, value, labels, texts; the hover callback and the option face are reset first):
    /// `set_on_option_hover` for the type help (`:option-tooltip`, `TSE:4505`), `set_face`, ...
    fn configure_select(
        &self,
        _row: usize,
        _col: usize,
        _select: &mut SearchableSelect,
        _window: &mut Window,
        _cx: &mut Context<SearchableSelect>,
    ) {
    }
    /// The delegate's own drop rule, on top of [`super::model::can_drop_generic`] (`TSE:2660-2662`).
    fn can_drop(&self, _source: usize, _insertion: usize) -> bool {
        false
    }
    /// `moveColumnTo(source, insertion)`; `insertion` indexes the rows before the move.
    fn move_row(&mut self, _source: usize, _insertion: usize, _window: &mut Window, _cx: &mut Context<FormGrid<Self>>) {
    }
    fn row_context_menu(
        &mut self,
        _row: usize,
        _at: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<FormGrid<Self>>,
    ) {
    }
    /// The search box placeholder and empty text of a Select column's card (`search-placeholder`,
    /// `empty-text`). By default the cell placeholder (else `grid.search`) and `common.noResults`.
    fn select_texts(&self, _col: usize) -> SelectTexts {
        SelectTexts::default()
    }
}

/// A Select column's card texts, translated; `None` takes the default.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SelectTexts {
    pub search_placeholder: Option<SharedString>,
    pub empty_text: Option<SharedString>,
}

/// The look of a row-drag grip (`TSE:4452-4466`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GripStyle {
    /// `hasLocalColumnOrderChange`: `border-primary/30 bg-primary/10 text-primary`.
    pub active: bool,
    /// `title` / `aria-label` (`structureEditor.dragColumn`), translated; empty: none.
    pub title: SharedString,
}

#[derive(Clone, Debug, PartialEq)]
pub enum FormGridEvent {
    SelectionChanged,
    /// Every column's width after a header resize (on mouse up).
    WidthsChanged(Vec<f32>),
    /// A row drag dropped: `to` is the insertion index given to `move_row`.
    RowMoved {
        from: usize,
        to: usize,
    },
    /// After [`FormGridDelegate::commit`]: the row (by key), the column and the committed value.
    CellCommitted {
        row_key: String,
        col: usize,
        value: CellValue,
    },
    /// The shared editor's text after each keystroke (`v-model`), before any commit.
    TextChanged {
        row_key: String,
        col: usize,
        text: String,
    },
    /// A drag of the grid's own scrollbar moved the rows (the scroller's `scroll` event); the wheel
    /// reaches the owner's own scroll listener.
    Scrolled,
}

/// A cell held by row key: its index follows the row when rows change.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Pin {
    cell: CellRef,
    key: String,
}

struct Editing {
    at: Pin,
    /// The text when the edit began (or was last committed by Enter): a commit happens only when
    /// the text differs.
    original: String,
    /// The text last sent as [`FormGridEvent::TextChanged`].
    live: String,
}

#[derive(Clone, Copy)]
struct ResizeDrag {
    col: usize,
    /// The pointer x at mouse down, window px.
    start_x: f32,
    /// `Math.max(width, min)`, design px.
    start_w: f32,
}

#[derive(Clone, Copy)]
struct RowDrag {
    source: usize,
    insertion: Option<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BarAxis {
    X,
    Y,
}

/// A scrollbar thumb drag (`structureHorizontalScrollbarDragState`).
#[derive(Clone, Copy)]
struct BarDrag {
    axis: BarAxis,
    /// Where the pointer holds the thumb, window px from its leading edge.
    grab: f32,
}

struct PlainSelect {
    at: Pin,
    highlight: Option<usize>,
}

/// R8: one InputState + one SearchableSelect per grid, moved to the focused cell.
pub struct FormGrid<D: FormGridDelegate> {
    delegate: D,
    metrics: FormGridMetrics,
    persistence: Option<WidthPersistence>,
    /// The persisted width list (`colWidths`), one entry per slot; empty without persistence.
    stored: Vec<f32>,
    /// Widths of columns without a persisted slot that the user resized, by column key.
    resized: HashMap<&'static str, f32>,
    /// One per column, design px.
    widths: Vec<f32>,
    selection: RowSelection,
    focus: FocusHandle,
    focus_at: Option<Pin>,
    editor: Entity<InputState>,
    editing: Option<Editing>,
    select: Entity<SearchableSelect>,
    select_at: Option<Pin>,
    plain: Option<PlainSelect>,
    scroll: ScrollHandle,
    resize: Option<ResizeDrag>,
    drag: Option<RowDrag>,
    bar_drag: Option<BarDrag>,
    /// The scrollbar tracks' window bounds, from the last paint.
    h_track: Rc<Cell<Bounds<Pixels>>>,
    v_track: Rc<Cell<Bounds<Pixels>>>,
    /// (horizontal, vertical) overflow as last rendered (`hasStructureHorizontalOverflow`).
    overflow: (bool, bool),
    /// `columnPointerSelectionActive`.
    pointer_active: bool,
    /// `columnContextMenuButton` / `columnContextMenuCtrlKey`.
    context_button: Option<u8>,
    context_ctrl: bool,
    /// A press reached a cell that took it; the grid root then keeps the cell focus.
    press_claimed: bool,
    /// The popover cell that was open when the current press began (a press on its own trigger
    /// closes it and must not reopen it).
    press_while_open: Option<Pin>,
    /// A press that opened the editor in a cell: replayed once the editor is drawn there, so the
    /// caret lands under the pointer and a drag selects.
    pending_caret: Option<(CellRef, MouseDownEvent)>,
    /// Each row's window bounds and the scroll offset it was painted at, from the last paint.
    painted_rows: Rc<RefCell<Vec<(Bounds<Pixels>, Point<Pixels>)>>>,
    pending_scroll_row: Option<usize>,
    scroll_retries: u8,
    /// The Custom cells' focus handles seen in the last render, and their focus listeners.
    frame_custom_handles: Vec<FocusHandle>,
    custom_focus_subs: Vec<(FocusHandle, Subscription)>,
    /// An edit was dropped because its cell turned disabled: the focus leaves the hidden editor for
    /// the grid at the next render.
    refocus_root: bool,
    _subscriptions: Vec<Subscription>,
}

impl<D: FormGridDelegate> EventEmitter<FormGridEvent> for FormGrid<D> {}

fn bind_keys_once(cx: &mut App) {
    struct Bound;
    impl Global for Bound {}
    if cx.has_global::<Bound>() {
        return;
    }
    cx.bind_keys([
        KeyBinding::new("tab", FocusNextCell, Some(CONTEXT)),
        KeyBinding::new("shift-tab", FocusPrevCell, Some(CONTEXT)),
        KeyBinding::new("escape", CancelCellEdit, Some(CONTEXT)),
    ]);
    cx.set_global(Bound);
}

fn mouse_button_number(button: MouseButton) -> u8 {
    match button {
        MouseButton::Left => 0,
        MouseButton::Middle => 1,
        MouseButton::Right => 2,
        _ => 3,
    }
}

impl<D: FormGridDelegate> FormGrid<D> {
    pub fn new(
        delegate: D,
        metrics: FormGridMetrics,
        persistence: Option<WidthPersistence>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        bind_keys_once(cx);
        let editor = cx.new(|cx| InputState::new(window, cx));
        let loading = t(cx, "common.loading");
        let empty = t(cx, "common.noResults");
        let search = t(cx, "grid.search");
        let select = cx.new(|cx| {
            let mut select =
                SearchableSelect::new("form-grid-select", SharedString::default(), search, empty, loading, window, cx);
            select.set_outside_press_passes(true);
            select
        });
        let subscriptions =
            vec![
                cx.subscribe_in(&editor, window, |this: &mut Self, _, event: &InputEvent, window, cx| match event {
                    InputEvent::Change => this.editor_changed(cx),
                    InputEvent::PressEnter { .. } => this.commit_edit(true, window, cx),
                    InputEvent::Blur => {
                        if !this.editor.read(cx).focus_handle(cx).is_focused(window) {
                            this.commit_edit(false, window, cx);
                        }
                    }
                    _ => {}
                }),
                // Select events arrive after the dispatch that caused them. The focus returns to the
                // cell (the trigger) unless that dispatch moved it on (a Tab into a Text cell).
                cx.subscribe_in(&select, window, |this: &mut Self, _, event: &SearchableSelectEvent, window, cx| {
                    match event {
                        SearchableSelectEvent::Selected(value) => {
                            if let Some(cell) = this.select_at.as_ref().and_then(|at| this.locate(at)) {
                                this.commit_cell(cell, CellValue::Choice(value.clone()), window, cx);
                            }
                            this.refocus_after_popover(window, cx);
                        }
                        SearchableSelectEvent::Closed => this.refocus_after_popover(window, cx),
                        SearchableSelectEvent::Opened => {}
                    }
                }),
            ];
        let mut grid = FormGrid {
            delegate,
            metrics,
            persistence: None,
            stored: Vec::new(),
            resized: HashMap::new(),
            widths: Vec::new(),
            selection: RowSelection::default(),
            focus: cx.focus_handle(),
            focus_at: None,
            editor,
            editing: None,
            select,
            select_at: None,
            plain: None,
            scroll: ScrollHandle::new(),
            resize: None,
            drag: None,
            bar_drag: None,
            h_track: Rc::default(),
            v_track: Rc::default(),
            overflow: (false, false),
            pointer_active: false,
            context_button: None,
            context_ctrl: false,
            press_claimed: false,
            press_while_open: None,
            pending_caret: None,
            painted_rows: Rc::default(),
            pending_scroll_row: None,
            scroll_retries: 0,
            frame_custom_handles: Vec::new(),
            custom_focus_subs: Vec::new(),
            refocus_root: false,
            _subscriptions: subscriptions,
        };
        grid.load_persistence(persistence, cx);
        grid
    }

    pub fn delegate(&self) -> &D {
        &self.delegate
    }

    pub fn delegate_mut(&mut self) -> &mut D {
        &mut self.delegate
    }

    /// Redraw after the delegate's rows or cells changed. The open edit, the focused cell and an
    /// open select follow their rows by key; one whose row is gone is dropped.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        self.sync_pins(cx);
        self.sync_widths();
        cx.notify();
    }

    /// A density switch (`applyStructureDensityWidths`, `TSE:730-733`): the new sizes, and the widths
    /// read again for the new density. Update the delegate's columns first.
    pub fn set_metrics(
        &mut self,
        metrics: FormGridMetrics,
        persistence: Option<WidthPersistence>,
        cx: &mut Context<Self>,
    ) {
        self.metrics = metrics;
        self.resized.clear();
        self.load_persistence(persistence, cx);
        cx.notify();
    }

    pub fn metrics(&self) -> &FormGridMetrics {
        &self.metrics
    }

    pub fn selection(&self) -> &RowSelection {
        &self.selection
    }

    pub fn set_selection(&mut self, s: RowSelection, cx: &mut Context<Self>) {
        if self.selection != s {
            self.selection = s;
            cx.emit(FormGridEvent::SelectionChanged);
            cx.notify();
        }
    }

    /// Brings `row` into view (`scrollIntoView({ block: "nearest" })`) once it has been painted.
    pub fn scroll_to_row(&mut self, row: usize, cx: &mut Context<Self>) {
        self.pending_scroll_row = Some(row);
        self.scroll_retries = 0;
        cx.notify();
    }

    /// Per-tab scroll restore (P3.4 Task 2).
    pub fn scroll_offset(&self) -> Point<Pixels> {
        self.scroll.offset()
    }

    pub fn set_scroll_offset(&mut self, offset: Point<Pixels>, cx: &mut Context<Self>) {
        self.scroll.set_offset(offset);
        cx.notify();
    }

    /// Moves the focus to `cell` as the keyboard does: a Text cell opens the editor with its text
    /// selected, a Custom cell focuses its first Tab stop, the row is selected
    /// (`onColumnRowActivate`), and the row scrolls into view.
    pub fn focus_cell(&mut self, cell: CellRef, window: &mut Window, cx: &mut Context<Self>) {
        self.focus_cell_from(cell, false, window, cx);
    }

    /// The grid learns that `cell` holds the focus (a Custom cell's own control took it): the
    /// open edit commits, the cell becomes the focused cell, and its row is selected unless a
    /// pointer selection is in flight. The grid calls this itself for the handles of
    /// [`FormGridDelegate::custom_focus`].
    pub fn note_focus(&mut self, cell: CellRef, window: &mut Window, cx: &mut Context<Self>) {
        if cell.row >= self.delegate.row_count() || cell.col >= self.delegate.columns().len() {
            return;
        }
        if self.editing.as_ref().is_some_and(|edit| edit.at.cell != cell) {
            self.commit_edit(false, window, cx);
        }
        self.focus_at = Some(self.pin(cell));
        self.focus_in_row(cell.row, cx);
        cx.notify();
    }

    /// The focused cell, if any.
    pub fn focused_cell(&self) -> Option<CellRef> {
        self.focus_at.as_ref().and_then(|at| self.locate(at))
    }

    /// The cell the shared editor is open in.
    pub fn editing_cell(&self) -> Option<CellRef> {
        self.editing.as_ref().and_then(|edit| self.locate(&edit.at))
    }

    pub fn widths(&self) -> &[f32] {
        &self.widths
    }

    pub fn focus_handle(&self) -> &FocusHandle {
        &self.focus
    }

    /// The shared editor (tests type into it; owners follow it through
    /// [`FormGridEvent::TextChanged`]).
    pub fn editor(&self) -> &Entity<InputState> {
        &self.editor
    }

    /// The shared searchable select.
    pub fn shared_select(&self) -> &Entity<SearchableSelect> {
        &self.select
    }

    /// The row-drag grip for a Custom cell (`TSE:4452-4466`): a ghost icon button
    /// (`h/w-[control-height]`, `cursor-grab active:cursor-grabbing`, `cursor-not-allowed` while it
    /// cannot drag, the `hasLocalColumnOrderChange` look when `style.active`) whose press starts the
    /// drag. Debug selector `form-grid-grip-{row}`.
    pub fn grip(
        row: usize,
        enabled: bool,
        icon: IconName,
        style: GripStyle,
        metrics: &FormGridMetrics,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = DbxTheme::get(cx);
        let (hover_bg, icon_color) = if style.active {
            (with_opacity(theme.primary, 0.15), theme.primary)
        } else {
            (theme.accent, theme.foreground)
        };
        let title = style.title.clone();
        div()
            .id(SharedString::from(format!("form-grid-grip-{row}")))
            .debug_selector(move || format!("form-grid-grip-{row}"))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .size(ds(metrics.control_height))
            .rounded(theme.radius_md)
            .border_1()
            .border_color(gpui_kit::transparent_black())
            .when(style.active, |grip| {
                grip.border_color(with_opacity(theme.primary, 0.3)).bg(with_opacity(theme.primary, 0.1))
            })
            .when(enabled, |grip| {
                grip.cursor_grab()
                    .active(|style| style.cursor_grabbing())
                    .hover(move |style| style.bg(hover_bg))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this: &mut Self, event: &MouseDownEvent, window, cx| {
                            this.begin_row_drag(row, event.position, window, cx);
                            cx.stop_propagation();
                            window.prevent_default();
                        }),
                    )
            })
            .when(!enabled, |grip| grip.cursor(CursorStyle::OperationNotAllowed).opacity(0.5))
            .when(!title.is_empty(), |grip| {
                grip.tooltip(move |window, cx| Tooltip::new(title.clone()).build(window, cx))
            })
            .child(svg().path(icon.path()).size(ds(metrics.icon_size)).text_color(icon_color))
            .into_any_element()
    }

    // ---- row keys ----------------------------------------------------------------------------

    fn pin(&self, cell: CellRef) -> Pin {
        Pin { cell, key: self.delegate.row_key(cell.row) }
    }

    /// Where a pinned cell is now: its last index when the key still sits there, else the key's
    /// new index; `None` when the row (or the column) is gone.
    fn locate(&self, at: &Pin) -> Option<CellRef> {
        let count = self.delegate.row_count();
        if at.cell.col >= self.delegate.columns().len() {
            return None;
        }
        let row = if at.cell.row < count && self.delegate.row_key(at.cell.row) == at.key {
            at.cell.row
        } else {
            (0..count).find(|row| self.delegate.row_key(*row) == at.key)?
        };
        Some(CellRef { row, col: at.cell.col })
    }

    fn relocate(&self, at: Option<Pin>) -> Option<Pin> {
        let at = at?;
        self.locate(&at).map(|cell| Pin { cell, key: at.key })
    }

    /// Moves the focused cell, the open edit and the open popovers to their rows' current indexes,
    /// and drops the ones whose row is gone.
    fn sync_pins(&mut self, cx: &mut Context<Self>) {
        let focus_at = self.focus_at.take();
        self.focus_at = self.relocate(focus_at);
        // A cell that turned disabled (`:disabled`, e.g. its row was marked for drop) takes no more
        // input: its open edit is dropped uncommitted and its open list closes.
        let disabled = |this: &Self, cell: CellRef| this.delegate.cell(cell.row, cell.col).disabled;
        if let Some(mut edit) = self.editing.take() {
            if let Some(cell) = self.locate(&edit.at) {
                if disabled(self, cell) {
                    self.refocus_root = true;
                } else {
                    edit.at.cell = cell;
                    self.editing = Some(edit);
                }
            }
        }
        if let Some(at) = self.select_at.take() {
            match self.relocate(Some(at)).filter(|at| !disabled(self, at.cell)) {
                Some(at) => self.select_at = Some(at),
                None => {
                    if self.select.read(cx).is_open() {
                        self.select.update(cx, |select, cx| select.close(cx));
                    }
                }
            }
        }
        if let Some(mut plain) = self.plain.take() {
            if let Some(cell) = self.locate(&plain.at).filter(|cell| !disabled(self, *cell)) {
                plain.at.cell = cell;
                self.plain = Some(plain);
            }
        }
    }

    // ---- widths ------------------------------------------------------------------------------

    fn load_persistence(&mut self, persistence: Option<WidthPersistence>, cx: &mut Context<Self>) {
        self.stored = match &persistence {
            Some(p) => {
                let row = cx
                    .try_global::<SettingsStore>()
                    .and_then(|store| store.raw(p.storage_key).cloned())
                    .unwrap_or(Value::Null);
                load_widths(&row, p, p.fallback)
            }
            None => Vec::new(),
        };
        self.persistence = persistence;
        self.sync_widths();
    }

    /// `visibleColWidths` (`TSE:1051-1057`): a slotted column shows its stored width (at least its
    /// min), any other column its resized or default width.
    fn sync_widths(&mut self) {
        let persisted = self.persistence.is_some();
        self.widths = self
            .delegate
            .columns()
            .iter()
            .map(|spec| match spec.slot.and_then(|slot| self.stored.get(slot)).filter(|_| persisted) {
                Some(width) => width.max(spec.min_width),
                None => self.resized.get(spec.key).copied().unwrap_or(spec.width),
            })
            .collect();
    }

    fn begin_resize(&mut self, col: usize, x: Pixels, cx: &mut Context<Self>) {
        let Some(spec) = self.delegate.columns().get(col) else { return };
        let width = self.widths.get(col).copied().unwrap_or(spec.width);
        self.resize = Some(ResizeDrag { col, start_x: f32::from(x), start_w: width.max(spec.min_width) });
        cx.notify();
    }

    /// `onMove` of `onColResize` (`TSE:832-836`).
    fn resize_to(&mut self, x: Pixels, cx: &mut Context<Self>) {
        let Some(drag) = self.resize else { return };
        let Some(spec) = self.delegate.columns().get(drag.col).cloned() else { return };
        let dx = (f32::from(x) - drag.start_x) / rem_scale(cx);
        let width = resize_width(drag.start_w, dx, spec.min_width);
        match spec.slot.filter(|slot| self.persistence.is_some() && *slot < self.stored.len()) {
            Some(slot) => self.stored[slot] = width,
            None => {
                self.resized.insert(spec.key, width);
            }
        }
        self.sync_widths();
        cx.notify();
    }

    /// `onUp` of `onColResize` / `onIndexColResize` (`TSE:837-846`, `:857-865`): the widths are saved
    /// once, on release, and only for a persisted slot.
    fn end_resize(&mut self, cx: &mut Context<Self>) {
        let Some(drag) = self.resize.take() else { return };
        let slot = self.delegate.columns().get(drag.col).and_then(|spec| spec.slot);
        if let (Some(p), Some(slot)) = (self.persistence.clone(), slot) {
            if p.persisted.is_none_or(|slots| slots.contains(&slot)) {
                self.save_widths(&p, cx);
            }
        }
        cx.emit(FormGridEvent::WidthsChanged(self.widths.clone()));
        cx.notify();
    }

    fn save_widths(&self, p: &WidthPersistence, cx: &mut Context<Self>) {
        if !cx.has_global::<SettingsStore>() {
            return;
        }
        let row = cx.global::<SettingsStore>().raw(p.storage_key).cloned().unwrap_or(Value::Null);
        let Some(payload) = save_widths_payload(&row, p, &self.stored, p.fallback) else { return };
        let key = p.storage_key;
        if let Err(error) = cx.update_global::<SettingsStore, _>(|store, _| store.set_raw(key, payload)) {
            eprintln!("DBX_GPUI form-grid:save {key}: {error}");
        }
    }

    // ---- rows --------------------------------------------------------------------------------

    fn row_keys(&self) -> Vec<(String, bool)> {
        (0..self.delegate.row_count())
            .map(|row| (self.delegate.row_key(row), self.delegate.row_flags(row).selectable))
            .collect()
    }

    fn row_flags_all(&self) -> Vec<RowFlags> {
        (0..self.delegate.row_count()).map(|row| self.delegate.row_flags(row)).collect()
    }

    /// `onColumnRowActivate` (`TSE:2419-2424`).
    fn focus_in_row(&mut self, row: usize, cx: &mut Context<Self>) {
        let key = self.delegate.row_key(row);
        let before = self.selection.clone();
        self.selection.focus_in(&self.row_keys(), &key, self.pointer_active);
        if self.selection != before {
            cx.emit(FormGridEvent::SelectionChanged);
        }
    }

    /// `onColumnRowMouseDown` (`TSE:2382-2391`).
    fn row_mouse_down(&mut self, button: MouseButton, ctrl: bool) {
        self.pointer_active = true;
        if button == MouseButton::Left {
            self.context_button = None;
            self.context_ctrl = false;
        } else {
            self.context_button = Some(mouse_button_number(button));
            self.context_ctrl = ctrl;
        }
    }

    /// `onColumnRowClick` (`TSE:2397-2417`).
    fn row_click(&mut self, row: usize, mods: ClickMods, cx: &mut Context<Self>) {
        let synthetic = is_synthetic_context_menu_click(self.context_button, self.context_ctrl, 0);
        self.context_button = None;
        self.context_ctrl = false;
        self.pointer_active = false;
        if synthetic || row >= self.delegate.row_count() {
            return;
        }
        let key = self.delegate.row_key(row);
        let before = self.selection.clone();
        self.selection.click(&self.row_keys(), &key, mods);
        if self.selection != before {
            cx.emit(FormGridEvent::SelectionChanged);
        }
        cx.notify();
    }

    // ---- row drag ----------------------------------------------------------------------------

    /// `onColumnDragPointerDown` (`TSE:2900-2920`).
    fn begin_row_drag(&mut self, row: usize, position: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let flags = self.row_flags_all();
        if !flags.get(row).is_some_and(|flag| flag.draggable && !flag.dimmed) {
            return;
        }
        self.commit_edit(false, window, cx);
        self.close_popovers(window, cx);
        self.drag = Some(RowDrag { source: row, insertion: None });
        self.drag_to(position, cx);
        cx.notify();
    }

    /// `updateColumnDragInsertion` (`TSE:2952-2958`): the insertion under the pointer, kept only when
    /// the drop is allowed.
    fn drag_to(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(drag) = self.drag else { return };
        let rows: Vec<(f32, f32)> = self
            .painted_rows
            .borrow()
            .iter()
            .map(|(bounds, _)| (f32::from(bounds.top()), f32::from(bounds.size.height)))
            .collect();
        let insertion = insertion_index_from_point(&rows, f32::from(position.y))
            .filter(|insertion| self.can_drop(drag.source, *insertion));
        if insertion != drag.insertion {
            self.drag = Some(RowDrag { insertion, ..drag });
            cx.notify();
        }
    }

    /// `canDropColumnAt`: the generic rule and the delegate's.
    fn can_drop(&self, source: usize, insertion: usize) -> bool {
        can_drop_generic(&self.row_flags_all(), source, insertion) && self.delegate.can_drop(source, insertion)
    }

    /// `onColumnDragPointerUp` (`TSE:2928-2936`).
    fn end_row_drag(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(drag) = self.drag.take() else { return };
        if let Some(insertion) = drag.insertion.filter(|insertion| self.can_drop(drag.source, *insertion)) {
            self.delegate.move_row(drag.source, insertion, window, cx);
            cx.emit(FormGridEvent::RowMoved { from: drag.source, to: insertion });
            self.sync_pins(cx);
        }
        cx.notify();
    }

    // ---- editing -----------------------------------------------------------------------------

    fn kind_of(&self, col: usize) -> Option<CellKind> {
        self.delegate.columns().get(col).map(|spec| spec.kind.clone())
    }

    fn is_focusable(&self, cell: CellRef, cx: &App) -> bool {
        match self.kind_of(cell.col) {
            Some(CellKind::Text { .. } | CellKind::Checkbox | CellKind::Select { .. }) => {
                !self.delegate.cell(cell.row, cell.col).disabled
            }
            Some(CellKind::Custom) => !self.delegate.custom_focus(cell.row, cell.col, cx).is_empty(),
            Some(CellKind::Label) | None => false,
        }
    }

    /// The delegate's commit, then [`FormGridEvent::CellCommitted`] for owners.
    fn commit_cell(&mut self, cell: CellRef, value: CellValue, window: &mut Window, cx: &mut Context<Self>) {
        if cell.row >= self.delegate.row_count() {
            return;
        }
        let row_key = self.delegate.row_key(cell.row);
        self.delegate.commit(cell.row, cell.col, value.clone(), window, cx);
        cx.emit(FormGridEvent::CellCommitted { row_key, col: cell.col, value });
    }

    /// Opens the shared editor in `cell`; `false` when it already was.
    fn begin_edit(&mut self, cell: CellRef, select_all: bool, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.editing_cell() == Some(cell) {
            return false;
        }
        self.pending_caret = None;
        self.commit_edit(false, window, cx);
        if cell.row >= self.delegate.row_count() {
            return false;
        }
        let state = self.delegate.cell(cell.row, cell.col);
        let text = state.value.text().to_string();
        let at = self.pin(cell);
        self.editing = Some(Editing { at: at.clone(), original: text.clone(), live: text.clone() });
        self.focus_at = Some(at);
        let placeholder = state.placeholder.unwrap_or_default();
        self.editor.update(cx, |input, cx| {
            input.set_value(text, window, cx);
            input.set_placeholder(placeholder, window, cx);
            if select_all {
                input.select_all(window, cx);
            }
            input.focus(window, cx);
        });
        cx.notify();
        true
    }

    /// `v-model`: the editor's text after a keystroke goes out as [`FormGridEvent::TextChanged`].
    fn editor_changed(&mut self, cx: &mut Context<Self>) {
        let text = self.editor.read(cx).value().to_string();
        let Some(edit) = self.editing.as_ref() else { return };
        if edit.live == text {
            return;
        }
        let Some(cell) = self.locate(&edit.at) else { return };
        let row_key = edit.at.key.clone();
        if let Some(edit) = self.editing.as_mut() {
            edit.live = text.clone();
        }
        cx.emit(FormGridEvent::TextChanged { row_key, col: cell.col, text });
    }

    /// Commits the open edit when its text changed. `keep` (Enter) leaves the editor open.
    fn commit_edit(&mut self, keep: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(edit) = self.editing.take() else { return };
        let text = self.editor.read(cx).value().to_string();
        let cell = self.locate(&edit.at);
        if keep {
            if let Some(cell) = cell {
                let at = Pin { cell, key: edit.at.key.clone() };
                self.editing = Some(Editing { at, original: text.clone(), live: text.clone() });
            }
        }
        if let Some(cell) = cell.filter(|_| text != edit.original) {
            self.commit_cell(cell, CellValue::Text(text), window, cx);
        }
        cx.notify();
    }

    fn toggle_checkbox(&mut self, cell: CellRef, window: &mut Window, cx: &mut Context<Self>) {
        let state = self.delegate.cell(cell.row, cell.col);
        if state.disabled {
            return;
        }
        self.focus_at = Some(self.pin(cell));
        self.commit_cell(cell, CellValue::Bool(!state.value.checked()), window, cx);
        cx.notify();
    }

    /// A press on an interactive cell: the open edit commits and the cell takes the focus. A Text
    /// cell opens the editor and replays the press into it once drawn.
    fn press_cell(&mut self, cell: CellRef, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.pointer_active = true;
        self.press_claimed = true;
        let Some(kind) = self.kind_of(cell.col) else { return };
        let state = self.delegate.cell(cell.row, cell.col);
        if state.disabled || matches!(kind, CellKind::Label | CellKind::Custom) {
            return;
        }
        match kind {
            CellKind::Text { .. } => {
                if self.begin_edit(cell, false, window, cx) {
                    self.pending_caret = Some((cell, event.clone()));
                }
                // The editor has the focus; the grid root must not take it back on this press.
                window.prevent_default();
            }
            _ => {
                self.commit_edit(false, window, cx);
                self.focus_at = Some(self.pin(cell));
                cx.notify();
            }
        }
    }

    /// A press in a Custom cell: when it focused one of the cell's own Tab stops (its input took
    /// the press), the cell keeps the grid's cell focus; otherwise the press is like any other
    /// press no cell takes.
    fn press_custom(&mut self, cell: CellRef, window: &mut Window, cx: &mut Context<Self>) {
        let handles = self.delegate.custom_focus(cell.row, cell.col, cx);
        if handles.iter().any(|handle| handle.contains_focused(window, cx)) {
            self.pointer_active = true;
            self.press_claimed = true;
            if self.editing.as_ref().is_some_and(|edit| edit.at.cell != cell) {
                self.commit_edit(false, window, cx);
            }
            self.focus_at = Some(self.pin(cell));
            cx.notify();
        }
    }

    /// A left press in the grid that no cell took (a label, a disabled cell, padding, the empty
    /// area): the open edit commits and no cell keeps the focus, as a DOM input blurs.
    fn release_cell_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.commit_edit(false, window, cx);
        if self.focus_at.take().is_some() {
            cx.notify();
        }
    }

    /// The popover cell open right now, if any.
    fn open_popover(&self, cx: &App) -> Option<Pin> {
        if self.select.read(cx).is_open() {
            return self.select_at.clone();
        }
        self.plain.as_ref().map(|plain| plain.at.clone())
    }

    // ---- selects -----------------------------------------------------------------------------

    /// The control's window bounds inside `cell` (`px-[cell-px] py-[cell-py]`), from the last paint.
    fn control_bounds(&self, cell: CellRef, cx: &App) -> Bounds<Pixels> {
        let painted = self.painted_rows.borrow();
        let Some((row, _)) = painted.get(cell.row) else { return Bounds::default() };
        let s = rem_scale(cx);
        let m = &self.metrics;
        let left: f32 = self.widths.iter().take(cell.col).sum();
        let width = self.widths.get(cell.col).copied().unwrap_or_default();
        Bounds::new(
            point(row.left() + px((left + m.cell_px) * s), row.top() + px(m.cell_py * s)),
            size(px(((width - 2. * m.cell_px - 1.) * s).max(0.)), px(m.control_height * s)),
        )
    }

    fn open_select(&mut self, cell: CellRef, window: &mut Window, cx: &mut Context<Self>) {
        let Some(CellKind::Select { searchable, allow_custom, .. }) = self.kind_of(cell.col) else { return };
        if cell.row >= self.delegate.row_count() {
            return;
        }
        let state = self.delegate.cell(cell.row, cell.col);
        if state.disabled {
            return;
        }
        self.commit_edit(false, window, cx);
        self.close_popovers(window, cx);
        let at = self.pin(cell);
        self.focus_at = Some(at.clone());
        let value = state.value.text().to_string();
        if !searchable {
            let highlight =
                state.options.iter().position(|option| *option == value).or((!state.options.is_empty()).then_some(0));
            self.plain = Some(PlainSelect { at, highlight });
            window.focus(&self.focus, cx);
            cx.notify();
            return;
        }
        let texts = self.delegate.select_texts(cell.col);
        let placeholder: SharedString = state.placeholder.clone().unwrap_or_default().into();
        let search_placeholder = texts
            .search_placeholder
            .or_else(|| state.placeholder.clone().map(SharedString::from))
            .unwrap_or_else(|| t(cx, "grid.search"));
        let empty = texts.empty_text.unwrap_or_else(|| t(cx, "common.noResults"));
        let labels = state.option_labels.clone();
        let anchor = self.control_bounds(cell, cx);
        self.select_at = Some(at);
        let select = self.select.clone();
        let delegate = &self.delegate;
        select.update(cx, |select, cx| {
            select.set_options(state.options.to_vec(), cx);
            select.set_value(value, cx);
            select.set_display_name(Rc::new(move |option| option_label(&labels, option)), cx);
            select.set_custom_allowed(allow_custom);
            select.set_texts(placeholder, search_placeholder, empty, window, cx);
            select.set_anchor(Some(anchor));
            select.reset_field_hooks();
            delegate.configure_select(cell.row, cell.col, select, window, cx);
            select.open(window, cx);
        });
        cx.notify();
    }

    fn refocus_after_popover(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let editor_focused = self.editor.read(cx).focus_handle(cx).is_focused(window);
        if !editor_focused && !self.select.read(cx).is_open() {
            window.focus(&self.focus, cx);
        }
        cx.notify();
    }

    fn close_popovers(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.select.read(cx).is_open() {
            self.select.update(cx, |select, cx| select.close(cx));
            window.focus(&self.focus, cx);
        }
        if self.plain.take().is_some() {
            cx.notify();
        }
    }

    fn choose_plain(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(plain) = self.plain.take() else { return };
        if let Some(cell) = self.locate(&plain.at) {
            let state = self.delegate.cell(cell.row, cell.col);
            if let Some(option) = state.options.get(index) {
                self.commit_cell(cell, CellValue::Choice(option.clone()), window, cx);
            }
        }
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// A click on a Select cell opens its list, unless the same press just closed it (a press on
    /// an open trigger closes it).
    fn click_select(&mut self, cell: CellRef, window: &mut Window, cx: &mut Context<Self>) {
        let was_open = self.press_while_open.take().is_some_and(|at| self.locate(&at) == Some(cell));
        if !was_open {
            self.open_select(cell, window, cx);
        }
    }

    // ---- keys --------------------------------------------------------------------------------

    /// Focuses `cell`; a Custom cell takes its first Tab stop, or its last one when the focus
    /// arrives backwards.
    fn focus_cell_from(&mut self, cell: CellRef, backward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(kind) = self.kind_of(cell.col) else { return };
        if cell.row >= self.delegate.row_count() {
            return;
        }
        self.close_popovers(window, cx);
        match kind {
            CellKind::Text { .. } if !self.delegate.cell(cell.row, cell.col).disabled => {
                self.begin_edit(cell, true, window, cx);
            }
            CellKind::Custom => {
                self.commit_edit(false, window, cx);
                self.focus_at = Some(self.pin(cell));
                let handles = self.delegate.custom_focus(cell.row, cell.col, cx);
                match if backward { handles.last() } else { handles.first() } {
                    Some(handle) => window.focus(handle, cx),
                    None => window.focus(&self.focus, cx),
                }
            }
            _ => {
                self.commit_edit(false, window, cx);
                self.focus_at = Some(self.pin(cell));
                window.focus(&self.focus, cx);
            }
        }
        self.focus_in_row(cell.row, cx);
        self.scroll_to_row(cell.row, cx);
    }

    /// Tab / Shift+Tab: the open edit commits and the focus moves along the DOM tab order: through
    /// a Custom cell's own stops, then to the next focusable cell; past either end the key
    /// propagates and the focus leaves the grid.
    fn move_focus(&mut self, backward: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.close_popovers(window, cx);
        self.commit_edit(false, window, cx);
        let from = self.focused_cell();
        if let Some(cell) = from.filter(|cell| self.kind_of(cell.col) == Some(CellKind::Custom)) {
            let handles = self.delegate.custom_focus(cell.row, cell.col, cx);
            if let Some(at) = handles.iter().position(|handle| handle.contains_focused(window, cx)) {
                let next = if backward { at.checked_sub(1) } else { Some(at + 1).filter(|next| *next < handles.len()) };
                if let Some(next) = next {
                    window.focus(&handles[next], cx);
                    return;
                }
            }
        }
        let (rows, cols) = (self.delegate.row_count(), self.delegate.columns().len());
        let next = {
            let this = &*self;
            let app: &App = cx;
            next_focus(rows, cols, &|cell| this.is_focusable(cell, app), from, backward)
        };
        match next {
            Some(next) => {
                self.pointer_active = false;
                self.focus_cell_from(next, backward, window, cx);
            }
            None => {
                self.focus_at = None;
                cx.notify();
                cx.propagate();
            }
        }
    }

    /// Escape closes an open select. In a text edit it does nothing to the text (every keystroke
    /// already reached the owner) and propagates, as on a Vue `<Input>` (a dialog may close).
    fn on_cancel(&mut self, _: &CancelCellEdit, window: &mut Window, cx: &mut Context<Self>) {
        if self.select.read(cx).is_open() || self.plain.is_some() {
            self.close_popovers(window, cx);
            window.focus(&self.focus, cx);
            return;
        }
        cx.propagate();
    }

    /// Keys on the grid itself (no editor open): Space toggles a checkbox; Enter, Space or ArrowDown
    /// opens a select; Enter opens the editor; the plain list's arrows and Enter.
    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        if let Some(plain) = &self.plain {
            let total = self.locate(&plain.at).map_or(0, |cell| self.delegate.cell(cell.row, cell.col).options.len());
            match key {
                "down" | "up" => {
                    if let Some(plain) = self.plain.as_mut() {
                        plain.highlight =
                            crate::widgets::searchable_select::step_highlight(plain.highlight, total, key == "down");
                    }
                    cx.stop_propagation();
                    cx.notify();
                }
                "enter" | "space" => {
                    if let Some(index) = self.plain.as_ref().and_then(|plain| plain.highlight) {
                        self.choose_plain(index, window, cx);
                    }
                    cx.stop_propagation();
                }
                _ => {}
            }
            return;
        }
        if self.editing.is_some() || !self.focus.is_focused(window) {
            return;
        }
        let Some(cell) = self.focused_cell() else { return };
        match (self.kind_of(cell.col), key) {
            (Some(CellKind::Checkbox), "space") => self.toggle_checkbox(cell, window, cx),
            (Some(CellKind::Select { .. }), "enter" | "space" | "down") => self.open_select(cell, window, cx),
            (Some(CellKind::Text { .. }), "enter") if !self.delegate.cell(cell.row, cell.col).disabled => {
                self.begin_edit(cell, true, window, cx);
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    // ---- custom focus ------------------------------------------------------------------------

    /// A Custom cell's handle took the focus: find its cell and note it.
    fn custom_handle_focused(&mut self, handle: &FocusHandle, window: &mut Window, cx: &mut Context<Self>) {
        let custom_cols: Vec<usize> =
            (0..self.delegate.columns().len()).filter(|col| self.kind_of(*col) == Some(CellKind::Custom)).collect();
        let app: &App = cx;
        let found = (0..self.delegate.row_count()).find_map(|row| {
            custom_cols
                .iter()
                .find(|col| self.delegate.custom_focus(row, **col, app).contains(handle))
                .map(|col| CellRef { row, col: *col })
        });
        if let Some(cell) = found {
            self.note_focus(cell, window, cx);
        }
    }

    /// Keeps one focus listener per Custom handle drawn this frame.
    fn sync_custom_focus_listeners(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let seen = std::mem::take(&mut self.frame_custom_handles);
        self.custom_focus_subs.retain(|(handle, _)| seen.contains(handle));
        for handle in seen {
            if self.custom_focus_subs.iter().any(|(known, _)| *known == handle) {
                continue;
            }
            let target = handle.clone();
            let subscription =
                cx.on_focus(&handle, window, move |this, window, cx| this.custom_handle_focused(&target, window, cx));
            self.custom_focus_subs.push((handle, subscription));
        }
    }

    // ---- scroll ------------------------------------------------------------------------------

    /// `scrollIntoView({ block: "nearest" })` with the painted bounds; the header covers the top.
    fn apply_pending_scroll(&mut self, cx: &mut Context<Self>) {
        let Some(row) = self.pending_scroll_row.take() else { return };
        let Some((bounds, painted_offset)) = self.painted_rows.borrow().get(row).copied() else { return };
        if bounds.size.height <= px(0.) {
            // Not painted yet (or hidden): retry for a few frames, then wait for the next render.
            self.pending_scroll_row = Some(row);
            if self.scroll_retries < SCROLL_RETRY_FRAMES {
                self.scroll_retries += 1;
                cx.notify();
            }
            return;
        }
        self.scroll_retries = 0;
        let viewport = self.scroll.bounds();
        let s = rem_scale(cx);
        let header = self.metrics.header_height() * s;
        let top = f32::from(bounds.top() - viewport.top() - painted_offset.y);
        let height = f32::from(bounds.size.height);
        let view_h = f32::from(viewport.size.height);
        let mut offset = self.scroll.offset();
        let y = f32::from(offset.y);
        let new_y = if top + y < header {
            header - top
        } else if top + height + y > view_h {
            view_h - top - height
        } else {
            y
        };
        let max = f32::from(self.scroll.max_offset().y);
        offset.y = px(new_y.min(0.).max(-max));
        if offset != self.scroll.offset() {
            self.scroll.set_offset(offset);
            cx.notify();
        }
    }

    fn overflow_now(&self) -> (bool, bool) {
        let max = self.scroll.max_offset();
        (f32::from(max.x) > 1., f32::from(max.y) > 1.)
    }

    /// The track, the visible length, the scroll range, the scrolled distance and the pointer
    /// along `axis` (window px; the pointer from the track's start).
    fn bar_geometry(&self, axis: BarAxis, position: Point<Pixels>) -> (f32, f32, f32, f32, f32) {
        let viewport = self.scroll.bounds();
        let max = self.scroll.max_offset();
        let offset = self.scroll.offset();
        match axis {
            BarAxis::X => {
                let track = self.h_track.get();
                (
                    f32::from(track.size.width),
                    f32::from(viewport.size.width),
                    f32::from(max.x),
                    -f32::from(offset.x),
                    f32::from(position.x - track.left()),
                )
            }
            BarAxis::Y => {
                let track = self.v_track.get();
                (
                    f32::from(track.size.height),
                    f32::from(viewport.size.height),
                    f32::from(max.y),
                    -f32::from(offset.y),
                    f32::from(position.y - track.top()),
                )
            }
        }
    }

    /// `startStructureHorizontalScrollbarDrag` (`TSE:1310-1335`).
    fn start_bar_drag(&mut self, axis: BarAxis, position: Point<Pixels>, cx: &mut Context<Self>) {
        let (track, client, max, scrolled, pointer) = self.bar_geometry(axis, position);
        if max <= 1. || track <= 0. {
            return;
        }
        let (left, width) = scrollbar_thumb(client, max, scrolled);
        self.bar_drag = Some(BarDrag { axis, grab: scrollbar_grab(track, left, width, pointer) });
        self.bar_drag_to(position, cx);
    }

    /// `applyStructureHorizontalScrollbarDrag` (`TSE:1283-1291`).
    fn bar_drag_to(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(drag) = self.bar_drag else { return };
        let (track, client, max, scrolled, pointer) = self.bar_geometry(drag.axis, position);
        let (_, width) = scrollbar_thumb(client, max, scrolled);
        let to = -scrollbar_drag_scroll(track, width, pointer, drag.grab, max);
        let mut offset = self.scroll.offset();
        match drag.axis {
            BarAxis::X => offset.x = px(to),
            BarAxis::Y => offset.y = px(to),
        }
        if offset != self.scroll.offset() {
            self.scroll.set_offset(offset);
            // The scroller's `scroll` event (`onStructureContentScroll`, `TSE:1354`).
            cx.emit(FormGridEvent::Scrolled);
        }
        cx.notify();
    }

    /// The wheel over the vertical scrollbar scrolls the rows, as over the native one.
    fn wheel_bar(&mut self, event: &ScrollEvent, cx: &mut Context<Self>) {
        let line = px(self.metrics.line_px() * rem_scale(cx));
        let delta = event.delta.pixel_delta(line);
        let max = self.scroll.max_offset();
        let offset = self.scroll.offset();
        let clamp = |at: Pixels, by: Pixels, max: Pixels| px(f32::from(at + by).clamp(-f32::from(max), 0.));
        let next = point(clamp(offset.x, delta.x, max.x), clamp(offset.y, delta.y, max.y));
        if next != offset {
            self.scroll.set_offset(next);
            cx.notify();
        }
    }
}

impl<D: FormGridDelegate> Render for FormGrid<D> {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_pins(cx);
        self.sync_widths();
        if std::mem::take(&mut self.refocus_root) && self.editor.read(cx).focus_handle(cx).is_focused(window) {
            window.focus(&self.focus, cx);
        }
        let theme = DbxTheme::get(cx);
        let m = self.metrics;
        let columns: Vec<ColumnSpec> = self.delegate.columns().to_vec();
        let row_count = self.delegate.row_count();
        if self.pending_scroll_row.is_some() {
            // Runs once this frame is drawn (the row's bounds are then known) and redraws.
            cx.defer_in(window, |this, _, cx| this.apply_pending_scroll(cx));
        }
        // The scrollbars follow the layout this frame produces (`ResizeObserver`, `TSE:1267-1281`).
        self.overflow = self.overflow_now();
        cx.defer_in(window, |this, _, cx| {
            if this.overflow_now() != this.overflow {
                cx.notify();
            }
        });
        // The shared select follows its cell while open (a scroll moves the cell).
        if let Some(cell) = self.select_at.as_ref().map(|at| at.cell).filter(|_| self.select.read(cx).is_open()) {
            let anchor = self.control_bounds(cell, cx);
            self.select.update(cx, |select, _| select.set_anchor(Some(anchor)));
        }
        self.painted_rows.borrow_mut().resize(row_count, Default::default());

        let focus_within = self.focus.contains_focused(window, cx);
        let total: f32 = self.widths.iter().sum();
        let offset = self.scroll.offset();
        let flags = self.row_flags_all();
        self.frame_custom_handles.clear();
        let rows: Vec<AnyElement> = (0..row_count)
            .map(|row| self.render_row(row, &columns, &flags, focus_within, &theme, window, cx))
            .collect();
        self.sync_custom_focus_listeners(window, cx);
        let header = self.render_header(&columns, offset, total, &theme, window, cx);
        let plain = self.render_plain_select(window, &theme, cx);
        let vbar = self.render_vertical_bar(&theme, cx);
        let hbar = self.render_horizontal_bar(&theme, cx);
        let gesture = self.resize.is_some() || self.drag.is_some() || self.bar_drag.is_some();
        let cursor = if self.resize.is_some() {
            CursorStyle::ResizeColumn
        } else if self.bar_drag.is_some() {
            CursorStyle::PointingHand
        } else {
            CursorStyle::ClosedHand
        };
        let entity = cx.entity().downgrade();

        div()
            .id("form-grid")
            .debug_selector(|| "form-grid".into())
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .relative()
            .size_full()
            .overflow_hidden()
            .flex()
            .flex_col()
            .text_size(ds(m.font_size))
            .line_height(ds(m.line_px()))
            .text_color(theme.foreground)
            .on_action(cx.listener(|this, _: &FocusNextCell, window, cx| this.move_focus(false, window, cx)))
            .on_action(cx.listener(|this, _: &FocusPrevCell, window, cx| this.move_focus(true, window, cx)))
            .on_action(cx.listener(Self::on_cancel))
            .on_key_down(cx.listener(Self::on_key_down))
            .capture_any_mouse_down(cx.listener(|this, _: &MouseDownEvent, _, cx| {
                this.press_claimed = false;
                this.press_while_open = this.open_popover(cx);
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _: &MouseDownEvent, window, cx| {
                    if !std::mem::take(&mut this.press_claimed) {
                        this.release_cell_focus(window, cx);
                    }
                }),
            )
            .capture_any_mouse_up(cx.listener(|this, _: &MouseUpEvent, _, _| this.pointer_active = false))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(
                        div()
                            .id("form-grid-scroll")
                            .debug_selector(|| "form-grid-scroll".into())
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .overflow_scroll()
                            .track_scroll(&self.scroll)
                            .on_scroll(cx.listener(|_, _: &ScrollEvent, _, cx| cx.notify()))
                            .child(
                                div()
                                    .relative()
                                    .flex()
                                    .flex_col()
                                    .flex_none()
                                    .w(ds(total))
                                    .min_w(ds(total))
                                    .pt(ds(m.header_height()))
                                    .children(rows)
                                    .child(header),
                            ),
                    )
                    .children(vbar),
            )
            .children(hbar)
            // Window-level move / up while a gesture runs (`document` / `window` listeners in Vue).
            .child(
                canvas(
                    |_, _, _| {},
                    move |_, _, window, _| {
                        if !gesture {
                            return;
                        }
                        window.set_window_cursor_style(cursor);
                        let on_move = entity.clone();
                        window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                            if phase.capture() {
                                let _ = on_move.update(cx, |grid, cx| {
                                    if grid.resize.is_some() {
                                        grid.resize_to(event.position.x, cx);
                                    } else if grid.bar_drag.is_some() {
                                        grid.bar_drag_to(event.position, cx);
                                    } else {
                                        grid.drag_to(event.position, cx);
                                    }
                                });
                            }
                        });
                        let on_up = entity.clone();
                        window.on_mouse_event(move |_: &MouseUpEvent, phase, window, cx| {
                            if phase.capture() {
                                let _ = on_up.update(cx, |grid, cx| {
                                    if grid.resize.is_some() {
                                        grid.end_resize(cx);
                                    } else if grid.bar_drag.take().is_some() {
                                        cx.notify();
                                    } else {
                                        grid.end_row_drag(window, cx);
                                    }
                                });
                            }
                        });
                    },
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            )
            .child(div().absolute().top_0().left_0().child(self.select.clone()))
            .children(plain)
    }
}

impl<D: FormGridDelegate> FormGrid<D> {
    #[allow(clippy::too_many_arguments)]
    fn render_header(
        &self,
        columns: &[ColumnSpec],
        offset: Point<Pixels>,
        total: f32,
        theme: &DbxTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let m = self.metrics;
        let last = columns.len().saturating_sub(1);
        let active_bg = with_opacity(theme.primary, 0.3);
        let cells: Vec<AnyElement> = columns
            .iter()
            .enumerate()
            .map(|(col, spec)| {
                let width = self.widths.get(col).copied().unwrap_or(spec.width);
                let content = match self.delegate.render_header(col, window, cx) {
                    Some(custom) => custom,
                    None => {
                        let label =
                            if spec.label_key.is_empty() { SharedString::default() } else { t(cx, spec.label_key) };
                        div().truncate().child(label).into_any_element()
                    }
                };
                let active = self.resize.is_some_and(|drag| drag.col == col);
                // `structureHeaderCellClass`: `relative min-w-0 overflow-hidden border-b border-r
                // px-[cell-px] py-[header-py] text-left last:border-r-0`.
                div()
                    .relative()
                    .flex_none()
                    .w(ds(width))
                    .h_full()
                    .overflow_hidden()
                    .border_b_1()
                    .when(col != last, |cell| cell.border_r_1())
                    .border_color(theme.border)
                    .px(ds(m.cell_px))
                    .py(ds(m.header_py))
                    .font_weight(FontWeight::BOLD)
                    .when(spec.center, |cell| cell.flex().justify_center())
                    .child(content)
                    .when(spec.resizable && col != last, |cell| {
                        cell.child(
                            div()
                                .id(SharedString::from(format!("form-grid-resize-{col}")))
                                .debug_selector(move || format!("form-grid-resize-{col}"))
                                .absolute()
                                .right_0()
                                .top_0()
                                .h_full()
                                .w(ds(RESIZE_HANDLE_WIDTH))
                                .cursor_col_resize()
                                .hover(move |style| style.bg(active_bg))
                                .when(active, |handle| handle.bg(active_bg))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                                        this.begin_resize(col, event.position.x, cx);
                                        cx.stop_propagation();
                                        window.prevent_default();
                                    }),
                                ),
                        )
                    })
                    .into_any_element()
            })
            .collect();
        // `thead sticky top-0 z-10 bg-background`: drawn last, at the scrolled content's top. It
        // takes presses but lets the wheel through to the scroller, as a sticky `thead` does.
        h_flex()
            .id("form-grid-header")
            .debug_selector(|| "form-grid-header".into())
            .absolute()
            .left_0()
            .top(px(-f32::from(offset.y)))
            .w(ds(total))
            .h(ds(m.header_height()))
            .bg(theme.background)
            .block_mouse_except_scroll()
            // A press on a `<th>` blurs the cell control (the resize handle stops its own press).
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _: &MouseDownEvent, window, cx| {
                    this.release_cell_focus(window, cx);
                    window.focus(&this.focus, cx);
                }),
            )
            .children(cells)
    }

    #[allow(clippy::too_many_arguments)]
    fn render_row(
        &mut self,
        row: usize,
        columns: &[ColumnSpec],
        flags: &[RowFlags],
        focus_within: bool,
        theme: &DbxTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let key = self.delegate.row_key(row);
        let flag = flags.get(row).copied().unwrap_or_default();
        let selected = self.selection.contains(&key) && !flag.dimmed;
        // `structure-column-search-current` (`TSE:3025`): the selection (never a dropped row) or the
        // delegate's own flag (the search highlight, which Vue does not filter by `markedForDrop`).
        let current = selected || flag.current;
        let drag = self.drag;
        let dragged = drag.is_some_and(|drag| drag.source == row);
        let insert_before = drag.is_some_and(|drag| drag.insertion == Some(row));
        let insert_after = drag.is_some_and(|drag| drag.insertion == Some(row + 1));
        let line = with_opacity(theme.primary, 0.55);
        let last = columns.len().saturating_sub(1);

        let cells: Vec<AnyElement> = columns
            .iter()
            .enumerate()
            .map(|(col, spec)| {
                let width = self.widths.get(col).copied().unwrap_or(spec.width);
                self.render_cell(
                    CellRef { row, col },
                    spec,
                    width,
                    col == last,
                    current,
                    focus_within,
                    theme,
                    window,
                    cx,
                )
            })
            .collect();

        let painted = self.painted_rows.clone();
        let scroll = self.scroll.clone();
        let selector = format!("form-grid-row-{key}");
        let current_selector = format!("form-grid-row-current-{key}");
        div()
            .id(SharedString::from(selector.clone()))
            .debug_selector(move || selector.clone())
            .relative()
            .flex()
            .flex_row()
            .flex_none()
            // `bg-destructive/5 opacity-60` (`markedForDrop`), `opacity-55` (dragged), `bg-primary/5`
            // around the insertion (`TSE:3019-3031`).
            .when(flag.dimmed, |r| r.bg(with_opacity(theme.destructive, 0.05)).opacity(DIMMED_OPACITY))
            .when(dragged, |r| r.opacity(DRAGGED_OPACITY))
            .when(insert_before || insert_after, |r| r.bg(with_opacity(theme.primary, 0.05)))
            .when(current, |r| r.bg(with_opacity(theme.primary, 0.08)))
            .on_any_mouse_down(cx.listener(|this, event: &MouseDownEvent, _, _| {
                this.row_mouse_down(event.button, event.modifiers.control);
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    this.delegate.row_context_menu(row, event.position, window, cx);
                    cx.notify();
                }),
            )
            .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                let mods = event.modifiers();
                this.row_click(row, ClickMods { shift: mods.shift, secondary: mods.platform || mods.control }, cx);
            }))
            .children(cells)
            // `structure-column-search-current > td` inset lines, the first cell's 3 px bar
            // (`structure-column-search-match`), and the 2 px drop marker (`[&>td]:border-t-2`).
            .when(current, |r| {
                r.child(
                    div()
                        .debug_selector(move || current_selector.clone())
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full()
                        .border_t_1()
                        .border_b_1()
                        .border_color(line),
                )
            })
            .when(current || flag.search_match, |r| {
                r.child(div().absolute().top_0().left_0().h_full().w(ds(MATCH_BAR_WIDTH)).bg(if current {
                    theme.primary
                } else {
                    line
                }))
            })
            .when(insert_before, |r| {
                r.child(div().absolute().top_0().left_0().size_full().border_t_2().border_color(theme.primary))
            })
            .when(insert_after, |r| {
                r.child(div().absolute().top_0().left_0().size_full().border_b_2().border_color(theme.primary))
            })
            .child(
                canvas(
                    move |bounds, _, _| {
                        if let Some(slot) = painted.borrow_mut().get_mut(row) {
                            *slot = (bounds, scroll.offset());
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            )
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn render_cell(
        &mut self,
        cell: CellRef,
        spec: &ColumnSpec,
        width: f32,
        last: bool,
        row_current: bool,
        focus_within: bool,
        theme: &DbxTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let m = self.metrics;
        let CellRef { row, col } = cell;
        let state = if spec.kind == CellKind::Custom { CellState::default() } else { self.delegate.cell(row, col) };
        let editing = self.editing.as_ref().is_some_and(|edit| edit.at.cell == cell);
        // `td:focus-within`: a Custom cell when one of its own handles has the focus.
        let focused = if spec.kind == CellKind::Custom {
            let handles = self.delegate.custom_focus(row, col, cx);
            let focused = handles.iter().any(|handle| handle.contains_focused(window, cx));
            self.frame_custom_handles.extend(handles);
            focused
        } else {
            focus_within && self.focus_at.as_ref().is_some_and(|at| at.cell == cell)
        };
        let hover_bg = with_opacity(theme.muted, 0.36);
        let mono = spec.kind.is_mono();
        let control_selector = format!("form-grid-control-{row}-{col}");
        // `td:focus-within :deep(.structure-grid-control) { background-color: transparent }`
        // (`TSE:5407-5411`) outranks the current row's solid control (`TSE:5433`).
        let solid = row_current && !focused;

        let content: AnyElement = match &spec.kind {
            CellKind::Custom => self.delegate.render_custom(row, col, window, cx),
            CellKind::Label => {
                let label = state.display_label();
                div()
                    .min_w_0()
                    .truncate()
                    .when(label.is_none(), |text| text.text_color(theme.muted_foreground))
                    .child(label.or(state.placeholder.clone()).unwrap_or_default())
                    .into_any_element()
            }
            CellKind::Text { .. } if editing => {
                let caret = match self.pending_caret.take() {
                    Some((at, press)) if at == cell => Some(press),
                    _ => None,
                };
                div()
                    .relative()
                    .w_full()
                    .child(
                        Input::new(&self.editor)
                            .appearance(false)
                            .bordered(false)
                            .focus_bordered(false)
                            .w_full()
                            .h(ds(m.control_height))
                            .px(ds(m.control_px))
                            .text_size(ds(m.font_size))
                            .when(mono, |input| input.font_family(MONO_FAMILY)),
                    )
                    // Replays the press that opened the editor once it is drawn, so the caret goes
                    // under the pointer (and a press-drag selects), as in a Vue `<Input>`.
                    .when_some(caret, |wrap, press| {
                        wrap.child(
                            canvas(
                                |_, _, _| {},
                                move |_, _, window, cx| {
                                    window.defer(cx, move |window, cx| {
                                        let _ = window.dispatch_event(PlatformInput::MouseDown(press), cx);
                                    });
                                },
                            )
                            .absolute()
                            .top_0()
                            .left_0()
                            .size_full(),
                        )
                    })
                    .into_any_element()
            }
            CellKind::Text { .. } => {
                let label = state.display_label();
                self.control(&state, solid, theme)
                    .debug_selector(move || control_selector.clone())
                    .when(mono, |control| control.font_family(MONO_FAMILY))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .when(label.is_none(), |text| text.text_color(theme.muted_foreground))
                            .child(label.or(state.placeholder.clone()).unwrap_or_default()),
                    )
                    .into_any_element()
            }
            CellKind::Checkbox => self.checkbox(&state, theme).into_any_element(),
            CellKind::Select { searchable, .. } => {
                let label = state.display_label();
                let open = self.select_at.as_ref().is_some_and(|at| at.cell == cell) && self.select.read(cx).is_open()
                    || self.plain.as_ref().is_some_and(|plain| plain.at.cell == cell);
                // SearchableSelect's chevron is `currentColor` at 60 %; reka's is muted.
                let chevron = if *searchable { with_opacity(theme.foreground, 0.6) } else { theme.muted_foreground };
                self.control(&state, (row_current || open) && !focused, theme)
                    .debug_selector(move || control_selector.clone())
                    .when(mono, |control| control.font_family(MONO_FAMILY))
                    .justify_between()
                    .gap(ds(6.))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .when(label.is_none(), |text| text.text_color(theme.muted_foreground))
                            .child(label.or(state.placeholder.clone()).unwrap_or_default()),
                    )
                    .child(svg().path(IconName::ChevronDown.path()).size(ds(16.)).flex_shrink_0().text_color(chevron))
                    .into_any_element()
            }
        };

        let interactive = !state.disabled && !matches!(spec.kind, CellKind::Label | CellKind::Custom);
        let kind = spec.kind.clone();
        let selector = format!("form-grid-cell-{row}-{col}");
        // `structureCellClass` plus `td:hover` / `td:focus-within` (`TSE:5397-5405`); the focus tint
        // is declared after the hover one and wins over it.
        div()
            .id(SharedString::from(selector.clone()))
            .debug_selector(move || selector.clone())
            .relative()
            .flex_none()
            .flex()
            .items_center()
            .w(ds(width))
            .min_w(ds(width))
            .overflow_hidden()
            .border_b_1()
            .when(!last, |td| td.border_r_1())
            .border_color(theme.border)
            .px(ds(m.cell_px))
            .py(ds(m.cell_py))
            .when(spec.center, |td| td.justify_center())
            .when(!focused, |td| td.hover(move |style| style.bg(hover_bg)))
            .when(focused, |td| {
                td.bg(with_opacity(theme.primary, 0.07)).child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full()
                        .border_1()
                        .border_color(with_opacity(theme.primary, 0.55)),
                )
            })
            .when(kind == CellKind::Custom, |td| {
                td.on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _: &MouseDownEvent, window, cx| this.press_custom(cell, window, cx)),
                )
            })
            .when(interactive, |td| {
                td.on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                        this.press_cell(cell, event, window, cx)
                    }),
                )
                .when(matches!(kind, CellKind::Checkbox | CellKind::Select { .. }), |td| {
                    td.cursor_pointer().on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        match this.kind_of(cell.col) {
                            Some(CellKind::Checkbox) => this.toggle_checkbox(cell, window, cx),
                            Some(CellKind::Select { .. }) => this.click_select(cell, window, cx),
                            _ => {}
                        }
                    }))
                })
            })
            // The `title` attribute.
            .when_some(state.title.clone().map(SharedString::from), |td, title| {
                td.tooltip(move |window, cx| Tooltip::new(title.clone()).build(window, cx))
            })
            .child(content)
            .into_any_element()
    }

    /// A painted control (`structure-grid-control`): transparent, `h-[control-height]
    /// px-[control-px]`, `opacity-50` disabled, the search-hit border and fill, `bg-background` on a
    /// current row unless its cell has the focus (`TSE:5407-5433`).
    fn control(&self, state: &CellState, solid: bool, theme: &DbxTheme) -> gpui_kit::Div {
        let m = self.metrics;
        h_flex()
            .w_full()
            .min_w_0()
            .h(ds(m.control_height))
            .px(ds(m.control_px))
            .items_center()
            .border_1()
            .border_color(gpui_kit::transparent_black())
            .when(solid, |control| control.bg(theme.background))
            .when(state.search_hit, |control| {
                control.border_color(with_opacity(theme.primary, 0.6)).bg(with_opacity(theme.primary, 0.1))
            })
            .when(state.disabled, |control| control.opacity(0.5).cursor(CursorStyle::OperationNotAllowed))
    }

    /// `<label class="flex items-center gap-1.5"><input type="checkbox"> <span>` (`TSE:4586-4589`).
    fn checkbox(&self, state: &CellState, theme: &DbxTheme) -> impl IntoElement {
        let m = self.metrics;
        let checked = state.value.checked();
        h_flex()
            .items_center()
            .gap(ds(6.))
            .when(state.disabled, |label| label.opacity(0.5))
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(ds(m.checkbox_size))
                    .rounded(ds(3.))
                    .border_1()
                    .border_color(if checked { theme.primary } else { theme.input })
                    .when(checked, |box_| box_.bg(theme.primary))
                    .when(checked, |box_| {
                        box_.child(
                            svg()
                                .path(IconName::Check.path())
                                .size(ds(m.checkbox_size - 3.))
                                .text_color(theme.primary_foreground),
                        )
                    }),
            )
            .when_some(state.caption.clone(), |label, caption| label.child(div().truncate().child(caption)))
    }

    /// The scroller's vertical scrollbar (`::-webkit-scrollbar { width: 8px }`, `TSE:5355-5358`): an
    /// 8 px gutter beside the rows, drawn while the rows overflow, with the horizontal bar's thumb
    /// colours (the native thumb is the WebView's).
    fn render_vertical_bar(&self, theme: &DbxTheme, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.overflow.1 {
            return None;
        }
        let viewport = self.scroll.bounds();
        let (top, height) = scrollbar_thumb(
            f32::from(viewport.size.height),
            f32::from(self.scroll.max_offset().y),
            -f32::from(self.scroll.offset().y),
        );
        let hot = self.bar_drag.is_some_and(|drag| drag.axis == BarAxis::Y);
        let track = self.v_track.clone();
        let (cold_color, hot_color) = (with_opacity(theme.foreground, 0.3), with_opacity(theme.foreground, 0.48));
        Some(
            div()
                .id("form-grid-vscrollbar")
                .debug_selector(|| "form-grid-vscrollbar".into())
                .group("form-grid-vscrollbar")
                .relative()
                .flex_none()
                .w(ds(VERTICAL_SCROLLBAR_WIDTH))
                .h_full()
                .bg(theme.background)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, event: &MouseDownEvent, window, cx| {
                        this.start_bar_drag(BarAxis::Y, event.position, cx);
                        cx.stop_propagation();
                        window.prevent_default();
                    }),
                )
                .on_scroll(cx.listener(|this, event: &ScrollEvent, _, cx| this.wheel_bar(event, cx)))
                .child(
                    canvas(move |bounds, _, _| track.set(bounds), |_, _, _, _| {})
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full(),
                )
                .child(
                    div()
                        .debug_selector(|| "form-grid-vscrollbar-thumb".into())
                        .absolute()
                        .top(relative(top / 100.))
                        .h(relative(height / 100.))
                        .min_h(ds(SCROLLBAR_THUMB_MIN))
                        .left(ds(if hot { 1. } else { 2. }))
                        .w(ds(if hot { 6. } else { 4. }))
                        .rounded_full()
                        .bg(if hot { hot_color } else { cold_color })
                        .group_hover("form-grid-vscrollbar", move |style| style.left(ds(1.)).w(ds(6.)).bg(hot_color)),
                )
                .into_any_element(),
        )
    }

    /// `structure-horizontal-scrollbar` (`TSE:4973-4975`, `:5360-5387`): a 10 px track under the
    /// grid, drawn while the columns overflow; a 4 px thumb (foreground 30 %) that grows to 6 px
    /// (48 %) while hovered or dragged. A press on the track moves the thumb under the pointer.
    fn render_horizontal_bar(&self, theme: &DbxTheme, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.overflow.0 {
            return None;
        }
        let viewport = self.scroll.bounds();
        let (left, width) = scrollbar_thumb(
            f32::from(viewport.size.width),
            f32::from(self.scroll.max_offset().x),
            -f32::from(self.scroll.offset().x),
        );
        let hot = self.bar_drag.is_some_and(|drag| drag.axis == BarAxis::X);
        let track = self.h_track.clone();
        let (cold_color, hot_color) = (with_opacity(theme.foreground, 0.3), with_opacity(theme.foreground, 0.48));
        Some(
            div()
                .id("form-grid-hscrollbar")
                .debug_selector(|| "form-grid-hscrollbar".into())
                .group("form-grid-hscrollbar")
                .relative()
                .flex_none()
                .w_full()
                .h(ds(HORIZONTAL_SCROLLBAR_HEIGHT))
                .cursor_pointer()
                .bg(theme.background)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, event: &MouseDownEvent, window, cx| {
                        this.start_bar_drag(BarAxis::X, event.position, cx);
                        cx.stop_propagation();
                        window.prevent_default();
                    }),
                )
                .child(
                    canvas(move |bounds, _, _| track.set(bounds), |_, _, _, _| {})
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full(),
                )
                .child(
                    div()
                        .debug_selector(|| "form-grid-hscrollbar-thumb".into())
                        .absolute()
                        .left(relative(left / 100.))
                        .w(relative(width / 100.))
                        .min_w(ds(SCROLLBAR_THUMB_MIN))
                        .top(ds(if hot { 2. } else { 3. }))
                        .h(ds(if hot { 6. } else { 4. }))
                        .rounded_full()
                        .bg(if hot { hot_color } else { cold_color })
                        .group_hover("form-grid-hscrollbar", move |style| style.top(ds(2.)).h(ds(6.)).bg(hot_color)),
                )
                .into_any_element(),
        )
    }

    /// The reka `<Select>` list of a non-searchable Select cell.
    fn render_plain_select(&self, window: &mut Window, theme: &DbxTheme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let plain = self.plain.as_ref()?;
        let state = self.delegate.cell(plain.at.cell.row, plain.at.cell.col);
        let anchor = self.control_bounds(plain.at.cell, cx);
        let value = state.value.text().to_string();
        let accent = theme.accent;
        let accent_fg = theme.accent_foreground;
        let highlight = plain.highlight;
        let rows = state.options.iter().enumerate().map(|(index, option)| {
            let selected = *option == value;
            h_flex()
                .id(SharedString::from(format!("form-grid-plain-option-{index}")))
                .debug_selector(move || format!("form-grid-plain-option-{index}"))
                .relative()
                .h(ds(PLAIN_OPTION_HEIGHT))
                .w_full()
                .items_center()
                .pl(ds(6.))
                .pr(ds(32.))
                .rounded(theme.radius_md)
                .cursor_pointer()
                .when(highlight == Some(index), |row| row.bg(accent).text_color(accent_fg))
                .hover(move |style| style.bg(accent).text_color(accent_fg))
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| this.choose_plain(index, window, cx)))
                .child(div().truncate().child(state.label_of(option)))
                .when(selected, |row| {
                    row.child(
                        div()
                            .absolute()
                            .right(ds(8.))
                            .top_0()
                            .h_full()
                            .flex()
                            .items_center()
                            .child(svg().path(IconName::Check.path()).size(ds(16.))),
                    )
                })
        });
        let min_width = (f32::from(anchor.size.width) / rem_scale(cx)).max(PLAIN_MIN_WIDTH);
        Some(
            popover_layer_with(
                "form-grid-plain-select",
                anchor,
                window.viewport_size(),
                None,
                min_width,
                true,
                theme,
                cx,
                |this: &mut Self, window, cx| this.close_popovers(window, cx),
                |_: &mut Self, _, _, _| {},
                |_: &mut Self, _, _, _| false,
                v_flex().children(rows),
            )
            .into_any_element(),
        )
    }
}
