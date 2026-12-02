//! `components/ui/searchable-select/SearchableSelect.vue` (P2.4 Task 5): a ghost trigger that opens a
//! card with a search box and a list. Not gpui-component's `Select`.
//!
//! Metrics (SearchableSelect.vue:255-330):
//! - trigger (`trigger-variant="ghost"`): `h-6 w-auto max-w-56 min-w-0 justify-between gap-1.5 border-0
//!   px-1 text-xs font-normal hover:bg-muted/50`, then a 12 px `ChevronDown` at 60 % opacity;
//! - card: `rounded-md border bg-popover p-1.5 shadow-md` 4 px under the trigger, left edges aligned;
//! - search: `relative rounded-md border bg-background`, `Search` 12 px at `left-2`, input `h-6 pl-6 pr-2 text-sm`;
//! - list: `max-h-64 overflow-y-auto py-1`; rows `h-8 gap-2 rounded-md px-2 text-sm`, `hover:bg-accent`, the
//!   highlighted row is accent too, a 14 px `Check` marks the selected option (an `X` while hovered when
//!   `clearSelectedOption`);
//! - empty text and loading text: `px-2 py-2 text-sm text-muted-foreground`.
//!
//! Keyboard (`handleKeydown`): ArrowDown / ArrowUp move the highlight with wrap, Enter selects it, Escape
//! closes. Typing resets the highlight to the first row. Opening highlights the selected option, else the
//! first.
//!
//! The help panel (`optionTooltip`, [`SearchableSelect::set_option_help`]) is the `OptionHelpPanel` beside
//! the list card. [`SearchableSelect::set_searchable`]`(false)` is reka's `Select` (no search box): the
//! trigger is focusable and opens on Enter, Space, ArrowDown or ArrowUp; the open list takes the arrows,
//! Home / End, Enter / Space and typeahead; a closed trigger's typeahead selects the next match; leaving
//! the list closes it.

use crate::workspace::metrics::{ds, ds_px_cx, rem_scale};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::component::input::{Input, InputEvent, InputState, MoveDown, MoveEnd, MoveHome, MoveUp};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    anchored, canvas, deferred, div, point, prelude::*, px, relative, svg, Action, App, Bounds, BoxShadow, Context,
    Entity, EventEmitter, FocusHandle, Focusable, FontWeight, Hsla, KeyDownEvent, MouseButton, MouseDownEvent, Pixels,
    ScrollHandle, SharedString, Size, Subscription, Window,
};

use crate::icons::IconName;
use crate::theme::{tailwind, with_opacity, DbxTheme};

/// `PopoverContent` `sideOffset` (4 px).
pub const POPOVER_SIDE_OFFSET: f32 = 4.;
/// `max-h-64` of the list.
pub const LIST_MAX_HEIGHT: f32 = 256.;
/// Option row `h-8`.
pub const OPTION_HEIGHT: f32 = 32.;
/// Trigger `h-6`.
pub const TRIGGER_HEIGHT: f32 = 24.;

/// The font family GPUI draws an option's text in, `None` for the default face.
pub type Face = Rc<dyn Fn(&str) -> Option<SharedString>>;
/// `option-hover` (`Some(option)`) and `option-leave` (`None`).
pub type OptionHover = Rc<dyn Fn(Option<String>, &mut App)>;
/// `optionTooltip`: an option's help text, translated; `None` when it has none.
pub type OptionHelp = Rc<dyn Fn(&str, &App) -> Option<SharedString>>;

/// `typeaheadTimeout` of reka's `useTypeahead`: the typed text resets after a pause.
pub const TYPEAHEAD_RESET: Duration = Duration::from_millis(1000);
/// The help panel's `gap-2` beside the list card.
pub const HELP_PANEL_GAP: f32 = 8.;
/// The help panel's `w-[min(26rem,calc(100vw-5rem))]`.
pub const HELP_PANEL_WIDTH: f32 = 416.;

/// `getNextMatch` of reka's `useTypeahead`: the first label after `current` (wrapping) that starts
/// with `search`, ignoring case. A search of one repeated character cycles through the labels that
/// start with it; a single character never matches the current label again.
pub fn typeahead_match(labels: &[String], search: &str, current: Option<usize>) -> Option<usize> {
    if labels.is_empty() || search.is_empty() {
        return None;
    }
    let mut chars = search.chars();
    let first = chars.next()?;
    let repeated = search.chars().count() > 1 && chars.all(|c| c == first);
    let normalized = if repeated { first.to_string() } else { search.to_string() };
    let normalized = normalized.to_lowercase();
    let start = current.filter(|index| *index < labels.len()).unwrap_or(0);
    let exclude_current = normalized.chars().count() == 1;
    let found = (0..labels.len())
        .map(|offset| (start + offset) % labels.len())
        .filter(|index| !(exclude_current && Some(*index) == current))
        .find(|index| labels[*index].to_lowercase().starts_with(&normalized))?;
    (Some(found) != current).then_some(found)
}

/// `optionHelpPanelOffsetTop` (`lib/common/optionHelpPanelOffset.ts`): the panel follows the active
/// option down the card and stops at the card's bottom.
pub fn help_panel_offset(active_item_top: f32, list_card_height: f32, panel_height: f32) -> f32 {
    if ![active_item_top, list_card_height, panel_height].iter().all(|value| value.is_finite()) {
        return 0.;
    }
    let desired = active_item_top.max(0.);
    let max_top = (list_card_height - panel_height.max(0.)).max(0.);
    desired.min(max_top)
}

/// `searchableSelectSelectedOrFirstHelpOption`: the selected option when it has help, else the first
/// one that does.
fn selected_or_first_help(options: &[String], value: &str, has_help: &dyn Fn(&str) -> bool) -> Option<String> {
    if options.iter().any(|option| option == value) && has_help(value) {
        return Some(value.to_string());
    }
    options.iter().find(|option| has_help(option)).cloned()
}

/// The help panel's painted geometry (window px), from the last frame.
#[derive(Default)]
struct HelpGeometry {
    /// The active option's row.
    item: Cell<Bounds<Pixels>>,
    /// The card's content box.
    content: Cell<Bounds<Pixels>>,
    panel: Cell<Bounds<Pixels>>,
    /// The offset the panel was last drawn at (design px).
    used: Cell<f32>,
}

/// An owner-set trigger box (`trigger-class`, e.g. the structure editor's engine and owner selects:
/// `h-[var(--structure-control-height)] w-[220px] px-[var(--structure-control-px)] font-mono`), in
/// design px. It applies to the outline trigger and replaces its full-width box; a `width` of 0 keeps
/// the full width (`w-full`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TriggerStyle {
    pub height: f32,
    pub width: f32,
    pub padding_x: f32,
    pub text_size: f32,
    pub radius: f32,
    pub mono: bool,
}

/// What the select tells its owner.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SearchableSelectEvent {
    /// `update:modelValue`: the chosen option (`""` when the selected option was cleared).
    Selected(String),
    /// `update:open` true: the owner loads the options.
    Opened,
    /// `update:open` false.
    Closed,
}

/// `filterDatabaseOptions`: keeps the options whose raw text or label contains the trimmed,
/// lower-cased query.
pub fn filter_options(options: &[String], query: &str, display: &dyn Fn(&str) -> String) -> Vec<String> {
    let query = crate::connections::js::trim(query).to_lowercase();
    if query.is_empty() {
        return options.to_vec();
    }
    options
        .iter()
        .filter(|option| option.to_lowercase().contains(&query) || display(option).to_lowercase().contains(&query))
        .cloned()
        .collect()
}

/// The next highlight for ArrowDown (`+1`, wrapping to the first) or ArrowUp (`-1`, wrapping to the
/// last); `None` when the list is empty.
pub fn step_highlight(current: Option<usize>, total: usize, forward: bool) -> Option<usize> {
    if total == 0 {
        return None;
    }
    Some(match (current, forward) {
        (Some(index), true) if index + 1 < total => index + 1,
        (_, true) => 0,
        (Some(index), false) if index > 0 && index < total => index - 1,
        (_, false) => total - 1,
    })
}

/// A list key that a focused single-line `Input` would take for itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListKey {
    Up,
    Down,
    Home,
    End,
}

impl ListKey {
    /// The keystroke name: `up`, `down`, `home` or `end`.
    pub fn as_str(self) -> &'static str {
        match self {
            ListKey::Up => "up",
            ListKey::Down => "down",
            ListKey::Home => "home",
            ListKey::End => "end",
        }
    }
}

type ListKeyHandler<T> = Rc<dyn Fn(&mut T, ListKey, &mut Window, &mut Context<T>) -> bool>;

fn list_key_listener<T: 'static, A: Action>(
    key: ListKey,
    handler: ListKeyHandler<T>,
    cx: &Context<T>,
) -> impl Fn(&A, &mut Window, &mut App) + 'static + use<T, A> {
    let entity = cx.entity().downgrade();
    move |_: &A, window: &mut Window, cx: &mut App| {
        let Some(entity) = entity.upgrade() else { return };
        if entity.update(cx, |this, cx| handler(this, key, window, cx)) {
            cx.stop_propagation();
        }
    }
}

/// Lets a popover with a search box handle Up, Down, Home and End while the search box has the focus.
///
/// gpui-base binds those keys in the `Input` context (`MoveUp`, `MoveDown`, `MoveHome`, `MoveEnd`). A
/// single-line input ends the action without propagating it, and GPUI runs bound actions before key-down
/// listeners, so an `on_key_down` on the popover never sees them. These capture-phase action listeners run
/// before the input's own handler. `handler` returns `true` to keep the key (propagation stops) or `false`
/// to leave it to the input (Home and End then move the caret).
pub fn capture_list_keys<T: 'static, E: InteractiveElement>(
    element: E,
    cx: &Context<T>,
    handler: impl Fn(&mut T, ListKey, &mut Window, &mut Context<T>) -> bool + 'static,
) -> E {
    let handler: ListKeyHandler<T> = Rc::new(handler);
    element
        .capture_action(list_key_listener::<T, MoveUp>(ListKey::Up, handler.clone(), cx))
        .capture_action(list_key_listener::<T, MoveDown>(ListKey::Down, handler.clone(), cx))
        .capture_action(list_key_listener::<T, MoveHome>(ListKey::Home, handler.clone(), cx))
        .capture_action(list_key_listener::<T, MoveEnd>(ListKey::End, handler, cx))
}

/// Tailwind `shadow-md`.
pub fn shadow_md(cx: &App) -> Vec<BoxShadow> {
    let color: Hsla = gpui_kit::rgba(0x0000001a).into();
    vec![
        BoxShadow {
            color,
            offset: point(px(0.), ds_px_cx(4., cx)),
            blur_radius: ds_px_cx(6., cx),
            spread_radius: ds_px_cx(-1., cx),
            inset: false,
        },
        BoxShadow {
            color,
            offset: point(px(0.), ds_px_cx(2., cx)),
            blur_radius: ds_px_cx(4., cx),
            spread_radius: ds_px_cx(-2., cx),
            inset: false,
        },
    ]
}

/// `ProductionContextBadge compact`: `h-5 gap-1 rounded-[4px] border border-red-500/40 bg-red-500/10 px-1
/// font-mono text-[10px] font-semibold text-red-700 dark:text-red-300`, a 12 px `ShieldAlert` and `PROD`.
pub fn production_badge(id: impl Into<SharedString>, theme: &DbxTheme) -> impl IntoElement {
    let id: SharedString = id.into();
    let red = tailwind("red-500");
    let text = if theme.dark { tailwind("red-300") } else { tailwind("red-700") };
    h_flex()
        .debug_selector(move || id.to_string())
        .h(ds(20.))
        .flex_shrink_0()
        .items_center()
        .gap_1()
        .px_1()
        .rounded(ds(4.))
        .border_1()
        .border_color(with_opacity(red, 0.4))
        .bg(with_opacity(red, 0.1))
        .font_family("Menlo")
        .text_size(ds(10.))
        .line_height(ds(10.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(text)
        .child(svg().path(IconName::ShieldAlert.path()).size(ds(12.)).flex_shrink_0().text_color(text))
        .child("PROD")
}

/// The popup layer of a `Popover`: a full-window backdrop that closes on a click, and a card at
/// `anchor.left`, `anchor.bottom + 4` (`align="start"`), `rounded-md border bg-popover p-1.5 shadow-md`.
/// `width` is the card's fixed width (`w-96`), else its content's, with `min_width` as a floor.
/// `on_list_key` gets the list keys the search box would swallow ([`capture_list_keys`]).
pub fn popover_layer<T: 'static>(
    id: &'static str,
    anchor: Bounds<Pixels>,
    viewport: Size<Pixels>,
    width: Option<f32>,
    min_width: f32,
    theme: &DbxTheme,
    cx: &mut Context<T>,
    close: impl Fn(&mut T, &mut Window, &mut Context<T>) + 'static,
    on_key: impl Fn(&mut T, &KeyDownEvent, &mut Window, &mut Context<T>) + 'static,
    on_list_key: impl Fn(&mut T, ListKey, &mut Window, &mut Context<T>) -> bool + 'static,
    content: impl IntoElement,
) -> impl IntoElement {
    popover_layer_with(id, anchor, viewport, width, min_width, false, theme, cx, close, on_key, on_list_key, content)
}

/// [`popover_layer`] whose outside press closes the card without consuming the press when
/// `pass_through` (reka's non-modal `Popover` / `Select`: the press still reaches its target, the
/// form grid's cells). The close runs in the capture phase, before the target sees the press.
#[allow(clippy::too_many_arguments)]
pub fn popover_layer_with<T: 'static>(
    id: &'static str,
    anchor: Bounds<Pixels>,
    viewport: Size<Pixels>,
    width: Option<f32>,
    min_width: f32,
    pass_through: bool,
    theme: &DbxTheme,
    cx: &mut Context<T>,
    close: impl Fn(&mut T, &mut Window, &mut Context<T>) + 'static,
    on_key: impl Fn(&mut T, &KeyDownEvent, &mut Window, &mut Context<T>) + 'static,
    on_list_key: impl Fn(&mut T, ListKey, &mut Window, &mut Context<T>) -> bool + 'static,
    content: impl IntoElement,
) -> impl IntoElement {
    popover_layer_core(
        id,
        anchor,
        viewport,
        width,
        min_width,
        pass_through,
        false,
        Rc::default(),
        theme,
        cx,
        close,
        on_key,
        on_list_key,
        content,
    )
}

/// The unframed popover (`PopoverContent` around content that is already a card, such as
/// `DateTimePicker.vue:361`): the same positioning, occlusion, non-modal outside press and list keys as
/// [`popover_layer_with`] with `pass_through`, but no padding, border, background or shadow, so the
/// content is the one card. `card_bounds` is the host's cell for the card's last measured bounds; the
/// layer reads it to avoid the window edge the way reka's `:collision-padding="8"` does: it flips above
/// the anchor when the card does not fit below and there is more room above, and caps the card's height
/// at the room on the chosen side (`max-h-[var(--reka-popover-content-available-height)] overflow-y-auto`).
/// A change in the measured height requests one more render, so the placement settles.
#[allow(clippy::too_many_arguments)]
pub fn popover_layer_unframed<T: 'static>(
    id: &'static str,
    anchor: Bounds<Pixels>,
    viewport: Size<Pixels>,
    width: f32,
    card_bounds: Rc<Cell<Bounds<Pixels>>>,
    theme: &DbxTheme,
    cx: &mut Context<T>,
    close: impl Fn(&mut T, &mut Window, &mut Context<T>) + 'static,
    on_key: impl Fn(&mut T, &KeyDownEvent, &mut Window, &mut Context<T>) + 'static,
    on_list_key: impl Fn(&mut T, ListKey, &mut Window, &mut Context<T>) -> bool + 'static,
    content: impl IntoElement,
) -> impl IntoElement {
    popover_layer_core(
        id,
        anchor,
        viewport,
        Some(width),
        width,
        true,
        true,
        card_bounds,
        theme,
        cx,
        close,
        on_key,
        on_list_key,
        content,
    )
}

#[allow(clippy::too_many_arguments)]
fn popover_layer_core<T: 'static>(
    id: &'static str,
    anchor: Bounds<Pixels>,
    viewport: Size<Pixels>,
    width: Option<f32>,
    min_width: f32,
    pass_through: bool,
    bare: bool,
    card_bounds: Rc<Cell<Bounds<Pixels>>>,
    theme: &DbxTheme,
    cx: &mut Context<T>,
    close: impl Fn(&mut T, &mut Window, &mut Context<T>) + 'static,
    on_key: impl Fn(&mut T, &KeyDownEvent, &mut Window, &mut Context<T>) + 'static,
    on_list_key: impl Fn(&mut T, ListKey, &mut Window, &mut Context<T>) -> bool + 'static,
    content: impl IntoElement,
) -> impl IntoElement {
    // Window px: the design widths times the UI scale (R1).
    let s = rem_scale(cx);
    let card_width = width.unwrap_or(min_width) * s;
    let max_left = (f32::from(viewport.width) - card_width - 8. * s).max(0.);
    let left = f32::from(anchor.left()).min(max_left);
    let close = Rc::new(close);
    // Vertical collision (bare layers only): the room on each side of the anchor, 8 px from the edge.
    let gap = f32::from(ds_px_cx(POPOVER_SIDE_OFFSET, cx));
    let below = (f32::from(viewport.height) - f32::from(anchor.bottom()) - gap - 8. * s).max(0.);
    let above = (f32::from(anchor.top()) - gap - 8. * s).max(0.);
    let measured = f32::from(card_bounds.get().size.height);
    let flip = bare && measured > below && above > below;
    let available = if flip { above } else { below };
    let capped = bare && measured >= available - 0.5 && measured > 0.;
    let backdrop = div().id(id).w(viewport.width).h(viewport.height);
    let backdrop = if pass_through {
        let entity = cx.weak_entity();
        let close = close.clone();
        let card = card_bounds.clone();
        backdrop.child(
            canvas(
                |_, _, _| {},
                move |_, _, window, _| {
                    window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                        if phase.capture() && !card.get().contains(&event.position) {
                            let close = close.clone();
                            let _ = entity.update(cx, |this, cx| close(this, window, cx));
                        }
                    });
                },
            )
            .absolute()
            .top_0()
            .left_0()
            .size_full(),
        )
    } else {
        backdrop.occlude().on_mouse_down(MouseButton::Left, {
            let close = close.clone();
            cx.listener(move |this, _, window, cx| close(this, window, cx))
        })
    };
    let measure_entity = cx.weak_entity();
    deferred(
        anchored().position(point(px(0.), px(0.))).child(
            backdrop.child(
                capture_list_keys(v_flex().id((id, 1usize)), cx, on_list_key)
                    .debug_selector(move || format!("{id}-card"))
                    .absolute()
                    .left(px(left))
                    .map(|card| {
                        if flip {
                            card.bottom(px(f32::from(viewport.height) - f32::from(anchor.top()) + gap))
                        } else {
                            card.top(anchor.bottom() + px(gap))
                        }
                    })
                    .map(|card| match width {
                        Some(width) => card.w(ds(width)),
                        None => card.min_w(ds(min_width)),
                    })
                    .max_w(viewport.width - ds_px_cx(16., cx))
                    // The first frame is unmeasured: lay the card out at its natural height to learn it.
                    .when(bare && measured > 0., |card| card.max_h(px(available)))
                    .when(capped, |card| card.overflow_y_scroll())
                    .when(!bare, |card| {
                        card.p(ds(6.))
                            .rounded(theme.radius_md)
                            .border_1()
                            .border_color(theme.border)
                            .bg(theme.popover)
                            .shadow(shadow_md(cx))
                    })
                    .text_color(theme.popover_foreground)
                    .text_size(ds(14.))
                    .line_height(ds(20.))
                    .occlude()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_key_down(
                        cx.listener(move |this, event: &KeyDownEvent, window, cx| on_key(this, event, window, cx)),
                    )
                    .when(pass_through || bare, |card| {
                        card.child(
                            canvas(
                                move |bounds, _, cx| {
                                    let before = card_bounds.get();
                                    card_bounds.set(bounds);
                                    // A new height can change the side or the cap: render once more.
                                    if bare
                                        && (f32::from(before.size.height) - f32::from(bounds.size.height)).abs() > 0.5
                                    {
                                        let _ = measure_entity.update(cx, |_, cx| cx.notify());
                                    }
                                },
                                |_, _, _, _| {},
                            )
                            .absolute()
                            .top_0()
                            .left_0()
                            .size_full(),
                        )
                    })
                    .child(content),
            ),
        ),
    )
    .with_priority(1)
}

/// The search box of a popover card (`relative rounded-md border bg-background`).
pub fn search_box(input: &Entity<InputState>, theme: &DbxTheme) -> impl IntoElement {
    div()
        .relative()
        .rounded(theme.radius_md)
        .border_1()
        .border_color(theme.border)
        .bg(theme.background)
        .child(
            div()
                .absolute()
                .left(ds(8.))
                .top(ds(5.))
                .child(svg().path(IconName::Search.path()).size(ds(12.)).text_color(theme.muted_foreground)),
        )
        .child(
            Input::new(input)
                .appearance(false)
                .bordered(false)
                .focus_bordered(false)
                .h(ds(22.))
                .pl(ds(24.))
                .pr(ds(8.))
                .text_size(ds(14.)),
        )
}

pub struct SearchableSelect {
    id: SharedString,
    value: String,
    options: Vec<String>,
    placeholder: SharedString,
    empty_text: SharedString,
    loading_text: SharedString,
    loading: bool,
    disabled: bool,
    trigger_icon: Option<IconName>,
    clear_selected_option: bool,
    /// The trigger turns destructive (`.database-required-prompt`).
    destructive: bool,
    /// `displayName`.
    labels: Rc<dyn Fn(&str) -> String>,
    /// The compact production badge after the trigger label.
    trigger_badge: bool,
    /// Options that carry the production badge (`databaseOptionIsProduction`).
    option_badge: Rc<dyn Fn(&str) -> bool>,
    /// `SelectItem :disabled`: a disabled option is drawn at half opacity and cannot be chosen.
    option_disabled: Rc<dyn Fn(&str) -> bool>,
    /// `trigger-variant="outline"` (`h-8 w-full ... border border-input ... text-sm`).
    outline: bool,
    /// [`Self::set_trigger_style`].
    trigger_style: Option<TriggerStyle>,
    /// `trimCustom` (default true).
    trim_custom: bool,
    /// `allowCustom`: the typed text is offered as one more option (`canSelectCustom`).
    allow_custom: bool,
    /// `normalizeCustom`.
    normalize_custom: Rc<dyn Fn(&str) -> String>,
    /// [`Self::set_commit_typed`]: every change of the search text is reported as `Selected`.
    commit_typed: bool,
    /// The search text last reported (or the empty text the list opened with), so a reset is not a keystroke.
    typed_baseline: String,
    /// The `custom-option-label` slot.
    custom_label: Rc<dyn Fn(&str) -> String>,
    /// The wrench popover's outline trigger (`h-6 w-48 max-w-48 bg-muted/40 px-2 text-xs`).
    compact: bool,
    /// The font family an option (and the trigger, for the selected one) is drawn in (`fontOptionStyle`).
    face: Option<Face>,
    /// `option-hover` / `option-highlight` (the option) and `option-leave` (`None`).
    on_option_hover: Option<OptionHover>,
    open: bool,
    highlight: Option<usize>,
    search: Entity<InputState>,
    list_scroll: ScrollHandle,
    /// Scroll the highlight into view once the rows have been laid out: `scroll_to_item` measures
    /// against the list's bounds from the previous frame, which are stale on open and after loading.
    pending_scroll: bool,
    /// The option row the pointer is over, for the hover callback.
    hovered_option: Rc<RefCell<Option<String>>>,
    trigger_bounds: Rc<Cell<Bounds<Pixels>>>,
    /// An owner-drawn trigger (the form grid's painted cell): no trigger is drawn and the card
    /// opens under these window bounds.
    anchor: Option<Bounds<Pixels>>,
    /// [`Self::set_outside_press_passes`].
    outside_press_passes: bool,
    /// [`Self::set_searchable`]: `false` is reka's `Select` (no search box, the list takes the keys).
    searchable: bool,
    /// The own trigger's focus handle ([`Self::trigger_focus_handle`]).
    trigger_focus: FocusHandle,
    /// The open card's focus handle while not searchable.
    list_focus: FocusHandle,
    /// [`Self::set_return_focus`]; the close asks for it on the next render.
    return_focus: Option<FocusHandle>,
    refocus_pending: bool,
    /// The typeahead text and the generation of its reset timer.
    typeahead: String,
    typeahead_generation: u64,
    /// [`Self::set_show_check`].
    show_check: bool,
    /// [`Self::set_option_help`] and the option whose help shows (`activeHelpOption`).
    option_help: Option<OptionHelp>,
    active_help: Option<String>,
    help_geometry: Rc<HelpGeometry>,
    _subscription: Subscription,
    _focus_out: Subscription,
}

impl EventEmitter<SearchableSelectEvent> for SearchableSelect {}

impl SearchableSelect {
    /// `id` is the debug selector of the trigger (`toolbar-database`).
    pub fn new(
        id: impl Into<SharedString>,
        placeholder: SharedString,
        search_placeholder: SharedString,
        empty_text: SharedString,
        loading_text: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(search_placeholder));
        let subscription =
            cx.subscribe_in(&search, window, |this: &mut Self, input, event: &InputEvent, window, cx| match event {
                InputEvent::Change if this.open => {
                    if this.commit_typed {
                        let text = input.read(cx).value().to_string();
                        if text != this.typed_baseline {
                            this.typed_baseline = text.clone();
                            cx.emit(SearchableSelectEvent::Selected(text));
                        }
                    }
                    this.highlight = if this.option_count(cx) == 0 { None } else { Some(0) };
                    this.scroll_to_highlight();
                    // `watch(searchText)`: the help follows the first row.
                    this.active_help = this.keyboard_help(Some(0), cx);
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => this.choose_highlighted(window, cx),
                _ => {}
            });
        let list_focus = cx.focus_handle();
        // Leaving reka's `Select` list (a Tab, a click elsewhere) closes it without moving the focus.
        let focus_out = cx.on_focus_out(&list_focus, window, |this: &mut Self, _, _, cx| {
            if this.open && !this.searchable {
                this.close(cx);
                this.refocus_pending = false;
            }
        });
        Self {
            id: id.into(),
            value: String::new(),
            options: Vec::new(),
            placeholder,
            empty_text,
            loading_text,
            loading: false,
            disabled: false,
            trigger_icon: None,
            clear_selected_option: false,
            destructive: false,
            labels: Rc::new(|option| option.to_string()),
            trigger_badge: false,
            option_badge: Rc::new(|_| false),
            option_disabled: Rc::new(|_| false),
            outline: false,
            trigger_style: None,
            trim_custom: true,
            allow_custom: false,
            normalize_custom: Rc::new(|value| value.to_string()),
            commit_typed: false,
            typed_baseline: String::new(),
            custom_label: Rc::new(|value| value.to_string()),
            compact: false,
            face: None,
            on_option_hover: None,
            open: false,
            highlight: None,
            search,
            list_scroll: ScrollHandle::new(),
            pending_scroll: false,
            hovered_option: Rc::default(),
            trigger_bounds: Rc::default(),
            anchor: None,
            outside_press_passes: false,
            searchable: true,
            trigger_focus: cx.focus_handle(),
            list_focus,
            return_focus: None,
            refocus_pending: false,
            typeahead: String::new(),
            typeahead_generation: 0,
            show_check: true,
            option_help: None,
            active_help: None,
            help_geometry: Rc::default(),
            _subscription: subscription,
            _focus_out: focus_out,
        }
    }

    // ---- reka `Select` mode, focus and help (additive, P3.4 fix round) -----------------------------

    /// `false`: reka's `Select` / `DropdownMenu` (no search box). The list takes ArrowUp / ArrowDown,
    /// Home / End, Enter / Space and typeahead; a focus leaving it closes it.
    pub fn set_searchable(&mut self, searchable: bool) {
        self.searchable = searchable;
    }

    pub fn is_searchable(&self) -> bool {
        self.searchable
    }

    /// The own trigger's focus handle: a press focuses it, Enter or Space (and the arrows when not
    /// searchable) open the card. Owners list it as a Tab stop (the form grid's `custom_focus`).
    pub fn trigger_focus_handle(&self) -> &FocusHandle {
        &self.trigger_focus
    }

    /// Makes the own trigger a Tab stop of the window's tab order (`<button>`).
    pub fn set_tab_stop(&mut self, tab_stop: bool) {
        self.trigger_focus = self.trigger_focus.clone().tab_stop(tab_stop);
    }

    /// The open list's focus handle while not searchable.
    pub fn list_focus_handle(&self) -> &FocusHandle {
        &self.list_focus
    }

    /// Where the focus goes back when the card closes by a choice or Escape (reka's `onCloseAutoFocus`
    /// to the trigger); not after an outside press or a focus that left the card.
    pub fn set_return_focus(&mut self, handle: Option<FocusHandle>) {
        self.return_focus = handle;
    }

    /// `false` drops the check slot in front of each option (a `DropdownMenu`'s items).
    pub fn set_show_check(&mut self, show: bool) {
        self.show_check = show;
    }

    /// `optionTooltip`: the help panel beside the card shows the active option's help.
    pub fn set_option_help(&mut self, help: Option<OptionHelp>) {
        self.option_help = help;
    }

    /// The option whose help shows (`activeHelpOption`), while open.
    pub fn active_help_option(&self) -> Option<&str> {
        self.active_help.as_deref().filter(|_| self.open)
    }

    fn has_help(&self, option: &str, cx: &App) -> bool {
        self.option_help.as_ref().is_some_and(|help| help(option, cx).is_some())
    }

    /// `searchableSelectKeyboardTooltipOption`: the option at `index` when it has help.
    fn keyboard_help(&self, index: Option<usize>, cx: &App) -> Option<String> {
        self.option_help.as_ref()?;
        let option = self.filtered(cx).get(index?)?.clone();
        self.has_help(&option, cx).then_some(option)
    }

    /// The options' display names, in list order (typeahead reads them).
    fn option_labels(&self, cx: &App) -> Vec<String> {
        self.filtered(cx).iter().map(|option| (self.labels)(option)).collect()
    }

    /// A typed character: the text grows, its reset timer restarts, and the next match is returned.
    fn typeahead_step(&mut self, ch: &str, current: Option<usize>, cx: &mut Context<Self>) -> Option<usize> {
        self.typeahead.push_str(ch);
        self.typeahead_generation += 1;
        let generation = self.typeahead_generation;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(TYPEAHEAD_RESET).await;
            let _ = this.update(cx, |this, _| {
                if this.typeahead_generation == generation {
                    this.typeahead.clear();
                }
            });
        })
        .detach();
        typeahead_match(&self.option_labels(cx), &self.typeahead, current)
    }

    /// A printable key without Cmd / Ctrl / Alt, as typeahead text.
    fn typed_char(event: &KeyDownEvent) -> Option<String> {
        let m = &event.keystroke.modifiers;
        if m.control || m.platform || m.alt || m.function {
            return None;
        }
        let ch = event.keystroke.key_char.clone()?;
        (ch.chars().count() == 1 && !ch.chars().all(char::is_control)).then_some(ch)
    }

    /// Keys on the focused trigger: Enter or Space open the card (and the arrows when not searchable,
    /// `OPEN_KEYS`); a closed `Select` trigger's typeahead selects the next match.
    fn trigger_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.disabled || self.open {
            return;
        }
        let key = event.keystroke.key.as_str();
        let typing = Self::typed_char(event).filter(|_| !self.searchable);
        if key == "space" && !self.typeahead.is_empty() && typing.is_some() {
            // A space inside a typeahead word is text.
        } else if matches!(key, "enter" | "space") || (!self.searchable && matches!(key, "down" | "up")) {
            self.open(window, cx);
            cx.stop_propagation();
            return;
        }
        let Some(ch) = typing else { return };
        let filtered = self.filtered(cx);
        let current = filtered.iter().position(|option| *option == self.value);
        if let Some(index) = self.typeahead_step(&ch, current, cx) {
            let option = filtered[index].clone();
            self.value = option.clone();
            cx.emit(SearchableSelectEvent::Selected(option));
            cx.notify();
        }
        cx.stop_propagation();
    }

    // ---- props -------------------------------------------------------------------------------

    pub fn set_value(&mut self, value: impl Into<String>, cx: &mut Context<Self>) {
        let value = value.into();
        if self.value != value {
            self.value = value;
            cx.notify();
        }
    }

    pub fn set_options(&mut self, options: Vec<String>, cx: &mut Context<Self>) {
        if self.options != options {
            self.options = options;
            cx.notify();
        }
    }

    pub fn set_loading(&mut self, loading: bool, cx: &mut Context<Self>) {
        if self.loading != loading {
            self.loading = loading;
            // The rows arrive now: bring the highlighted one into view from the top.
            if !loading && self.open {
                self.list_scroll.set_offset(Default::default());
                self.pending_scroll = true;
            }
            cx.notify();
        }
    }

    pub fn set_disabled(&mut self, disabled: bool, cx: &mut Context<Self>) {
        if self.disabled != disabled {
            self.disabled = disabled;
            cx.notify();
        }
    }

    pub fn set_trigger_icon(&mut self, icon: Option<IconName>) {
        self.trigger_icon = icon;
    }

    pub fn set_clear_selected_option(&mut self, clear: bool) {
        self.clear_selected_option = clear;
    }

    pub fn set_destructive(&mut self, destructive: bool, cx: &mut Context<Self>) {
        if self.destructive != destructive {
            self.destructive = destructive;
            cx.notify();
        }
    }

    pub fn set_display_name(&mut self, labels: Rc<dyn Fn(&str) -> String>, cx: &mut Context<Self>) {
        self.labels = labels;
        cx.notify();
    }

    pub fn set_trigger_badge(&mut self, show: bool, cx: &mut Context<Self>) {
        if self.trigger_badge != show {
            self.trigger_badge = show;
            cx.notify();
        }
    }

    pub fn set_option_badge(&mut self, badge: Rc<dyn Fn(&str) -> bool>, cx: &mut Context<Self>) {
        self.option_badge = badge;
        cx.notify();
    }

    /// Per-option disable: the options for which `disabled` answers true are greyed and unselectable.
    pub fn set_option_disabled(&mut self, disabled: Rc<dyn Fn(&str) -> bool>, cx: &mut Context<Self>) {
        self.option_disabled = disabled;
        cx.notify();
    }

    pub fn is_option_disabled(&self, option: &str) -> bool {
        (self.option_disabled)(option)
    }

    /// `trigger-variant="outline"`: the bordered full-width trigger of dialogs.
    pub fn set_outline(&mut self, outline: bool) {
        self.outline = outline;
    }

    /// `trigger-class` sizing for the outline trigger; `None` restores the default box.
    pub fn set_trigger_style(&mut self, style: Option<TriggerStyle>) {
        self.trigger_style = style;
    }

    /// `trim-custom` (default true): with false the typed text is offered as typed.
    pub fn set_trim_custom(&mut self, trim: bool) {
        self.trim_custom = trim;
    }

    /// `allow-custom` with its `normalize-custom` and the `custom-option-label` text.
    pub fn set_allow_custom(&mut self, normalize: Rc<dyn Fn(&str) -> String>, label: Rc<dyn Fn(&str) -> String>) {
        self.allow_custom = true;
        self.normalize_custom = normalize;
        self.custom_label = label;
    }

    /// A field whose text is its value (the import dialog's data-type input, `@input` at `TID:1433`): each
    /// change of the search text is reported as `Selected` with the list left open.
    pub fn set_commit_typed(&mut self, commit: bool) {
        self.commit_typed = commit;
    }

    /// Types `text` into the search box. `set_value` does not emit a change, so the event a keystroke
    /// sends is emitted here.
    #[cfg(test)]
    pub(crate) fn set_search_for_test(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let text = text.to_string();
        self.search.update(cx, |input, cx| {
            input.set_value(text, window, cx);
            cx.emit(InputEvent::Change);
        });
    }

    #[cfg(test)]
    pub(crate) fn empty_text_for_test(&self) -> &str {
        &self.empty_text
    }

    /// Turns `allow-custom` on or off (one select shared by cells that differ, the form grid).
    pub fn set_custom_allowed(&mut self, allowed: bool) {
        self.allow_custom = allowed;
    }

    /// `placeholder`, `search-placeholder` and `empty-text`, for a select shared by several fields.
    pub fn set_texts(
        &mut self,
        placeholder: SharedString,
        search_placeholder: SharedString,
        empty_text: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.placeholder = placeholder;
        self.empty_text = empty_text;
        self.search.update(cx, |input, cx| input.set_placeholder(search_placeholder, window, cx));
        cx.notify();
    }

    /// An owner-drawn trigger: with `Some(bounds)` the select draws no trigger of its own and its
    /// card opens under `bounds` (window coordinates), as under its own trigger.
    pub fn set_anchor(&mut self, anchor: Option<Bounds<Pixels>>) {
        self.anchor = anchor;
    }

    /// The compact outline trigger of the grid wrench popover (implies `outline`).
    pub fn set_compact(&mut self, compact: bool) {
        self.compact = compact;
        self.outline |= compact;
    }

    /// The font family options and the trigger are drawn in (`#option-label` / `#trigger-label` slots).
    pub fn set_face(&mut self, face: Face) {
        self.face = Some(face);
    }

    /// `@option-hover` / `@option-highlight` / `@option-leave`.
    pub fn set_on_option_hover(&mut self, hover: OptionHover) {
        self.on_option_hover = Some(hover);
    }

    /// Drops the hover callback and the option face (one select shared by several fields, the form
    /// grid, resets them before each field configures its own).
    pub fn reset_field_hooks(&mut self) {
        self.on_option_hover = None;
        self.face = None;
        self.option_help = None;
    }

    /// Whether an option-hover callback is set.
    pub fn has_option_hover(&self) -> bool {
        self.on_option_hover.is_some()
    }

    /// An outside press closes the card without consuming the press (reka's non-modal popover):
    /// the press still reaches what is under it. Off by default.
    pub fn set_outside_press_passes(&mut self, passes: bool) {
        self.outside_press_passes = passes;
    }

    /// `customOptionValue` when `canSelectCustom`: the trimmed, normalized text that is not an option.
    pub fn custom_value(&self, cx: &App) -> Option<String> {
        if !self.allow_custom {
            return None;
        }
        let typed = self.search.read(cx).value().to_string();
        let value = (self.normalize_custom)(if self.trim_custom { typed.trim() } else { typed.as_str() });
        (!value.is_empty() && !self.options.contains(&value)).then_some(value)
    }

    /// `optionCount`: the filtered options plus the custom one.
    fn option_count(&self, cx: &App) -> usize {
        self.filtered(cx).len() + usize::from(self.custom_value(cx).is_some())
    }

    // ---- state -------------------------------------------------------------------------------

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn value(&self) -> &str {
        &self.value
    }

    pub fn highlight(&self) -> Option<usize> {
        self.highlight
    }

    /// `selectedLabel`: the placeholder when nothing is selected and `""` is not an option.
    pub fn selected_label(&self) -> String {
        if self.value.is_empty() && !self.options.iter().any(String::is_empty) {
            return self.placeholder.to_string();
        }
        (self.labels)(&self.value)
    }

    /// `filteredOptions` for the current search text.
    pub fn filtered(&self, cx: &App) -> Vec<String> {
        let query = self.search.read(cx).value().to_string();
        filter_options(&self.options, &query, &*self.labels)
    }

    pub fn open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.open || self.disabled {
            return;
        }
        self.open = true;
        self.typed_baseline.clear();
        self.search.update(cx, |input, cx| input.set_value("", window, cx));
        let filtered = self.filtered(cx);
        self.highlight = filtered.iter().position(|option| *option == self.value).or(if filtered.is_empty() {
            None
        } else {
            Some(0)
        });
        self.list_scroll.set_offset(Default::default());
        self.pending_scroll = true;
        self.typeahead.clear();
        // `activateInitialHelpOption`.
        self.active_help = match &self.option_help {
            Some(help) => {
                let help = help.clone();
                selected_or_first_help(&filtered, &self.value, &|option| help(option, cx).is_some())
            }
            None => None,
        };
        if self.searchable {
            self.search.update(cx, |input, cx| input.focus(window, cx));
        } else {
            window.focus(&self.list_focus, cx);
        }
        cx.emit(SearchableSelectEvent::Opened);
        cx.notify();
    }

    pub fn close(&mut self, cx: &mut Context<Self>) {
        if !self.open {
            return;
        }
        self.open = false;
        self.highlight = None;
        self.active_help = None;
        self.typeahead.clear();
        self.refocus_pending = self.return_focus.is_some();
        cx.emit(SearchableSelectEvent::Closed);
        cx.notify();
    }

    fn toggle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.open {
            self.close(cx);
        } else {
            self.open(window, cx);
        }
    }

    /// `selectOrClearOption`.
    pub fn select(&mut self, option: &str, cx: &mut Context<Self>) {
        if (self.option_disabled)(option) {
            return;
        }
        let chosen =
            if self.clear_selected_option && option == self.value { String::new() } else { option.to_string() };
        self.close(cx);
        cx.emit(SearchableSelectEvent::Selected(chosen));
    }

    fn choose_highlighted(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        if !self.open {
            return;
        }
        let filtered = self.filtered(cx);
        if let Some(option) = self.highlight.and_then(|index| filtered.get(index)) {
            let option = option.clone();
            self.select(&option, cx);
        } else if self.highlight == Some(filtered.len()) {
            // `selectCustomOption`.
            if let Some(custom) = self.custom_value(cx) {
                self.close(cx);
                cx.emit(SearchableSelectEvent::Selected(custom));
            }
        }
    }

    /// ArrowDown / ArrowUp of `handleKeydown`: move the highlight with wrap and keep it in view
    /// (`scrollHighlightedOptionIntoView`). Home and End stay with the search box.
    fn list_key(&mut self, key: ListKey, cx: &mut Context<Self>) -> bool {
        if !matches!(key, ListKey::Up | ListKey::Down) {
            return false;
        }
        let total = self.option_count(cx);
        self.highlight = step_highlight(self.highlight, total, key == ListKey::Down);
        // A disabled option cannot take the highlight: step on past it (at most one lap).
        let filtered = self.filtered(cx);
        for _ in 0..total {
            let disabled = self
                .highlight
                .and_then(|index| filtered.get(index))
                .is_some_and(|option| (self.option_disabled)(option));
            if !disabled {
                break;
            }
            self.highlight = step_highlight(self.highlight, total, key == ListKey::Down);
        }
        self.scroll_to_highlight();
        // `activateHelpForHighlightedOption`.
        if self.option_help.is_some() {
            self.active_help = self.keyboard_help(self.highlight, cx);
        }
        // `option-highlight`.
        if let (Some(hover), Some(index)) = (self.on_option_hover.clone(), self.highlight) {
            if let Some(option) = self.filtered(cx).get(index) {
                hover(Some(option.clone()), cx);
            }
        }
        cx.notify();
        true
    }

    /// The list's children are the option rows, so the highlight is the child index.
    fn scroll_to_highlight(&self) {
        if let Some(index) = self.highlight {
            self.list_scroll.scroll_to_item(index);
        }
    }

    /// `handleKeydown` for the keys the search box lets through (and every key while the focus is
    /// elsewhere in the card).
    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !self.searchable && self.list_key_down(event, window, cx) {
            cx.stop_propagation();
            return;
        }
        match event.keystroke.key.as_str() {
            "down" | "up" => {
                let key = if event.keystroke.key == "down" { ListKey::Down } else { ListKey::Up };
                if self.list_key(key, cx) {
                    cx.stop_propagation();
                }
            }
            "enter" => {
                self.choose_highlighted(window, cx);
                cx.stop_propagation();
            }
            "escape" => {
                self.close(cx);
                cx.stop_propagation();
            }
            _ => {}
        }
    }

    /// The keys reka's `SelectContent` adds while not searchable: Space chooses (or is typeahead
    /// text inside a word), Home / End jump, a printable key moves to the next match. True when
    /// taken.
    fn list_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.open {
            return false;
        }
        let key = event.keystroke.key.as_str();
        let typed = Self::typed_char(event);
        match key {
            "space" if self.typeahead.is_empty() => {
                self.choose_highlighted(window, cx);
                true
            }
            "home" | "end" => {
                let total = self.option_count(cx);
                if total > 0 {
                    self.highlight = Some(if key == "home" { 0 } else { total - 1 });
                    self.scroll_to_highlight();
                    if self.option_help.is_some() {
                        self.active_help = self.keyboard_help(self.highlight, cx);
                    }
                    cx.notify();
                }
                true
            }
            _ => match typed {
                Some(ch) => {
                    if let Some(index) = self.typeahead_step(&ch, self.highlight, cx) {
                        self.highlight = Some(index);
                        self.scroll_to_highlight();
                        if self.option_help.is_some() {
                            self.active_help = self.keyboard_help(self.highlight, cx);
                        }
                        cx.notify();
                    }
                    true
                }
                None => false,
            },
        }
    }

    /// The `OptionHelpPanel` beside the card (`sm:flex-row gap-2`), at the active option's height
    /// (`optionHelpPanelOffsetTop`), `w-[min(26rem,calc(100vw-5rem))] max-h-64 rounded-lg border
    /// bg-popover px-3 py-2 text-xs leading-relaxed text-muted-foreground shadow-md`.
    fn render_help_panel(
        &self,
        viewport: Size<Pixels>,
        theme: &DbxTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui_kit::AnyElement> {
        let option = self.active_help.clone()?;
        let help = self.option_help.clone()?;
        let text = help(&option, cx)?;
        let s = rem_scale(cx);
        let geometry = self.help_geometry.clone();
        // The card's border and `p-1.5` around the content box this panel is placed in.
        let inset = 7.;
        let offset = {
            let (item, content, panel) = (geometry.item.get(), geometry.content.get(), geometry.panel.get());
            let card_top = f32::from(content.top()) / s - inset;
            help_panel_offset(
                f32::from(item.top()) / s - card_top,
                f32::from(content.size.height) / s + 12.,
                (f32::from(panel.size.height) / s - 2.).max(0.),
            )
        };
        geometry.used.set(offset);
        let width = (f32::from(viewport.width) / s - 80.).min(HELP_PANEL_WIDTH).max(0.);
        let id = self.id.clone();
        let _ = window;
        Some(
            div()
                .id(SharedString::from(format!("{id}-help")))
                .debug_selector(move || format!("{id}-help"))
                .absolute()
                .left(relative(1.))
                .ml(ds(inset + HELP_PANEL_GAP))
                .top(ds(offset - inset))
                .w(ds(width))
                .max_h(ds(LIST_MAX_HEIGHT))
                .overflow_y_scroll()
                .px(ds(12.))
                .py(ds(8.))
                .rounded(theme.radius_lg)
                .border_1()
                .border_color(theme.border)
                .bg(theme.popover)
                .text_color(theme.muted_foreground)
                .text_size(ds(12.))
                .line_height(ds(19.5))
                .shadow(shadow_md(cx))
                .occlude()
                .child(
                    canvas(
                        {
                            let geometry = geometry.clone();
                            move |bounds, _, _| geometry.panel.set(bounds)
                        },
                        {
                            let geometry = geometry.clone();
                            move |_, _, window, cx| {
                                // The geometry this frame painted moves the panel: draw again.
                                let s = rem_scale(cx);
                                let (item, content, panel) =
                                    (geometry.item.get(), geometry.content.get(), geometry.panel.get());
                                let card_top = f32::from(content.top()) / s - inset;
                                let next = help_panel_offset(
                                    f32::from(item.top()) / s - card_top,
                                    f32::from(content.size.height) / s + 12.,
                                    (f32::from(panel.size.height) / s - 2.).max(0.),
                                );
                                if (next - geometry.used.get()).abs() > 0.5 {
                                    window.refresh();
                                }
                            }
                        },
                    )
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full(),
                )
                .child(text)
                .into_any_element(),
        )
    }

    /// The pointer entered an option row: `activateHelpForOption` and `option-hover`.
    fn option_entered(&mut self, option: &str, cx: &mut Context<Self>) {
        if self.option_help.is_some() {
            let has = self.has_help(option, cx);
            let next = has.then(|| option.to_string());
            if self.active_help != next {
                self.active_help = next;
                cx.notify();
            }
        }
    }
}

impl gpui_kit::Render for SearchableSelect {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // `onCloseAutoFocus`: a choice or Escape gives the focus back, unless it already moved on.
        if std::mem::take(&mut self.refocus_pending) {
            if let Some(target) = self.return_focus.clone() {
                let inside = self.list_focus.is_focused(window)
                    || self.search.read(cx).focus_handle(cx).is_focused(window)
                    || window.focused(cx).is_none();
                if inside {
                    window.focus(&target, cx);
                }
            }
        }
        let theme = DbxTheme::get(cx);
        let selector = self.id.clone();
        let label = if self.loading { self.loading_text.to_string() } else { self.selected_label() };
        let muted_label = self.value.is_empty() && !self.options.iter().any(String::is_empty);
        let disabled = self.disabled;
        let hover_bg = with_opacity(theme.muted, 0.5);
        let bounds_cell = self.trigger_bounds.clone();
        let (text_color, background) = if self.destructive {
            (Some(theme.destructive), Some(with_opacity(theme.destructive, 0.1)))
        } else {
            (None, None)
        };

        let trigger = h_flex()
            .id(SharedString::from(format!("{}-trigger", self.id)))
            .debug_selector(move || selector.to_string())
            .relative()
            .min_w_0()
            .flex_shrink(1.)
            .items_center()
            .justify_between()
            .rounded(theme.radius_md)
            .font_weight(FontWeight::NORMAL)
            // Ghost: `h-6 max-w-56 gap-1 px-1 text-xs`; outline: `h-8 w-full gap-1.5 border border-input px-2.5 text-sm`.
            .when(!self.outline, |trigger| {
                trigger.h(ds(TRIGGER_HEIGHT)).max_w(ds(224.)).gap(ds(6.)).px_1().text_size(ds(12.)).line_height(ds(16.))
            })
            .when(self.outline, |trigger| {
                trigger
                    .h(ds(32.))
                    .w_full()
                    .gap(ds(6.))
                    .px(ds(10.))
                    .border_1()
                    .border_color(theme.input)
                    .text_size(ds(14.))
                    .line_height(ds(20.))
                    .when(theme.dark, |trigger| trigger.bg(with_opacity(theme.input, 0.3)))
            })
            .when(self.compact, |trigger| {
                trigger
                    .h(ds(24.))
                    .w(ds(192.))
                    .max_w(ds(192.))
                    .gap_1()
                    .px_2()
                    .text_size(ds(12.))
                    .line_height(ds(16.))
                    .bg(with_opacity(theme.muted, 0.4))
            })
            .when_some(self.trigger_style.filter(|_| self.outline && !self.compact), |trigger, style| {
                trigger
                    .h(ds(style.height))
                    .when(style.width > 0., |trigger| trigger.w(ds(style.width)).max_w(ds(style.width)))
                    .when(style.width <= 0., |trigger| trigger.w_full())
                    .px(ds(style.padding_x))
                    .rounded(ds(style.radius))
                    .text_size(ds(style.text_size))
                    .when(style.mono, |trigger| trigger.font_family("Menlo"))
            })
            .when_some(text_color, |trigger, color| trigger.text_color(color))
            .when_some(background, |trigger, color| trigger.bg(color))
            .when(disabled, |trigger| trigger.opacity(0.5))
            .when(!disabled, |trigger| {
                let ring = with_opacity(theme.ring, 0.5);
                trigger
                    .cursor_pointer()
                    .hover(move |style| style.bg(hover_bg))
                    // A `<button>`: focusable, `focus-visible:border-ring/50`.
                    .track_focus(&self.trigger_focus)
                    .focus(move |style| style.border_color(ring))
                    .on_key_down(cx.listener(Self::trigger_key))
                    .on_click(cx.listener(|this, _, window, cx| this.toggle(window, cx)))
            })
            .child(
                // `left_0`/`top_0`: an absolute child with no inset starts inside the `px_1` padding.
                canvas(move |bounds, _, _| bounds_cell.set(bounds), |_, _, _, _| {})
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full(),
            )
            .when_some(self.trigger_icon, |trigger, icon| {
                trigger.child(svg().path(icon.path()).size(ds(14.)).flex_shrink_0())
            })
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .when(muted_label && !self.loading, |label| label.text_color(theme.muted_foreground))
                    .when_some(face_of(&self.face, &self.value).filter(|_| !self.loading), |label, face| {
                        label.font_family(face)
                    })
                    .child(label),
            )
            .when(self.trigger_badge, |trigger| {
                trigger.child(production_badge(format!("{}-production", self.id), &theme))
            })
            .child(svg().path(IconName::ChevronDown.path()).size(ds(12.)).flex_shrink_0().opacity(0.6));

        let popup = self.open.then(|| self.render_popup(window, &theme, cx));
        let own_trigger = self.anchor.is_none();
        div()
            .flex()
            .min_w_0()
            .flex_shrink(1.)
            .when(self.outline && !self.compact && self.trigger_style.is_none_or(|style| style.width <= 0.), |root| {
                root.w_full()
            })
            .when(own_trigger, |root| root.child(trigger))
            .children(popup)
    }
}

impl SearchableSelect {
    fn render_popup(&mut self, window: &mut Window, theme: &DbxTheme, cx: &mut Context<Self>) -> impl IntoElement {
        let filtered = self.filtered(cx);
        let anchor = self.anchor.unwrap_or_else(|| self.trigger_bounds.get());
        let viewport = window.viewport_size();
        let accent = theme.accent;
        let accent_fg = theme.accent_foreground;
        let muted = theme.muted_foreground;
        let highlight = self.highlight;
        let id = self.id.clone();
        let show_check = self.show_check;
        let with_help = self.option_help.is_some();
        let active_help = self.active_help.clone();
        let geometry = self.help_geometry.clone();
        // The active help option's row reports its bounds (the panel follows it).
        let item_probe = move |option: &str| {
            (active_help.as_deref() == Some(option)).then(|| {
                let geometry = geometry.clone();
                canvas(move |bounds, _, _| geometry.item.set(bounds), |_, _, _, _| {})
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
            })
        };

        let custom = self.custom_value(cx);
        // The custom row (`canSelectCustom`): a hidden check, then the `custom-option-label` text.
        let custom_row = custom.as_ref().map(|value| {
            let index = filtered.len();
            let (chosen, label) = (value.clone(), (self.custom_label)(value));
            let active = highlight == Some(index);
            let entered = value.clone();
            h_flex()
                .id(SharedString::from(format!("{id}-custom")))
                .relative()
                .when(with_help, |row| {
                    row.on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                        if *hovered {
                            this.option_entered(&entered, cx);
                        }
                    }))
                })
                .children(item_probe(value))
                .debug_selector({
                    let id = id.clone();
                    move || format!("{id}-custom")
                })
                .h(ds(OPTION_HEIGHT))
                .w_full()
                .min_w_0()
                .flex_shrink_0()
                .items_center()
                .gap_2()
                .px_2()
                .rounded(theme.radius_md)
                .cursor_pointer()
                .when(active, |row| row.bg(accent).text_color(accent_fg))
                .hover(move |style| style.bg(accent).text_color(accent_fg))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.close(cx);
                    cx.emit(SearchableSelectEvent::Selected(chosen.clone()));
                }))
                .child(svg().path(IconName::Check.path()).size(ds(14.)).flex_shrink_0().opacity(0.))
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .truncate()
                        .when_some(face_of(&self.face, value), |label, face| label.font_family(face))
                        .child(label),
                )
                .into_any_element()
        });
        // The rows are the tracked list's own children, so `scroll_to_item(highlight)` reaches them.
        let body: Vec<gpui_kit::AnyElement> = if self.loading {
            vec![div().px_2().py_2().text_color(muted).child(self.loading_text.clone()).into_any_element()]
        } else if filtered.is_empty() && custom_row.is_some() {
            custom_row.into_iter().collect()
        } else if filtered.is_empty() {
            vec![div()
                .debug_selector({
                    let id = id.clone();
                    move || format!("{id}-empty")
                })
                .px_2()
                .py_2()
                .text_color(muted)
                .child(self.empty_text.clone())
                .into_any_element()]
        } else {
            filtered
                .iter()
                .enumerate()
                .map(|(index, option)| {
                    let selected = *option == self.value;
                    let clearing = selected && self.clear_selected_option;
                    let label = (self.labels)(option);
                    let group: SharedString = format!("{id}-option-{index}").into();
                    let option_disabled = (self.option_disabled)(option);
                    let active = highlight == Some(index) && !option_disabled;
                    let production = (self.option_badge)(option);
                    let chosen = option.clone();
                    h_flex()
                        .id(group.clone())
                        .group(group.clone())
                        .debug_selector({
                            let id = id.clone();
                            move || format!("{id}-option-{index}")
                        })
                        .h(ds(OPTION_HEIGHT))
                        .w_full()
                        .min_w_0()
                        .flex_shrink_0()
                        .items_center()
                        .gap_2()
                        .px_2()
                        .rounded(theme.radius_md)
                        .when(option_disabled, |row| row.opacity(0.5).cursor_default())
                        .when(!option_disabled, |row| {
                            let chosen = chosen.clone();
                            row.cursor_pointer()
                                .hover(move |style| style.bg(accent).text_color(accent_fg))
                                .on_click(cx.listener(move |this, _, _, cx| this.select(&chosen, cx)))
                        })
                        .when(active, |row| row.bg(accent).text_color(accent_fg))
                        .relative()
                        .children(item_probe(option))
                        .when(self.on_option_hover.is_some() || with_help, |row| {
                            let hover = self.on_option_hover.clone();
                            let hovered_option = self.hovered_option.clone();
                            let entity = cx.weak_entity();
                            row.on_hover(move |hovered, _, cx| {
                                // `@pointerenter="activateHelpForOption(option)"`.
                                if *hovered && with_help {
                                    let entered = chosen.clone();
                                    let _ = entity.update(cx, |this, cx| this.option_entered(&entered, cx));
                                }
                                let Some(hover) = hover.clone() else { return };
                                // gpui may report entering the next row before leaving this one
                                // (the DOM sends mouseleave first): a stale leave is dropped.
                                let mut current = hovered_option.borrow_mut();
                                if *hovered {
                                    *current = Some(chosen.clone());
                                } else if current.as_deref() == Some(chosen.as_str()) {
                                    *current = None;
                                } else {
                                    return;
                                }
                                drop(current);
                                hover(hovered.then(|| chosen.clone()), cx);
                            })
                        })
                        .when(show_check, |row| {
                            row.child(
                                div()
                                    .relative()
                                    .size(ds(14.))
                                    .flex_shrink_0()
                                    .child(
                                        svg()
                                            .path(IconName::Check.path())
                                            .absolute()
                                            .size(ds(14.))
                                            .opacity(if selected { 1. } else { 0. })
                                            .when(clearing, |check| {
                                                check.group_hover(group.clone(), |s| s.opacity(0.))
                                            }),
                                    )
                                    .when(clearing, |slot| {
                                        slot.child(
                                            svg()
                                                .path(IconName::X.path())
                                                .absolute()
                                                .size(ds(14.))
                                                .opacity(0.)
                                                .group_hover(group.clone(), |s| s.opacity(1.)),
                                        )
                                    }),
                            )
                        })
                        .child(
                            h_flex()
                                .min_w_0()
                                .flex_1()
                                .items_center()
                                .gap(ds(6.))
                                .child(
                                    div()
                                        .min_w_0()
                                        .flex_1()
                                        .truncate()
                                        .when_some(face_of(&self.face, option), |label, face| label.font_family(face))
                                        .child(label),
                                )
                                .when(production, |row| {
                                    row.child(production_badge(format!("{id}-option-{index}-production"), theme))
                                }),
                        )
                        .into_any_element()
                })
                .chain(custom_row)
                .collect()
        };

        if self.pending_scroll && !self.loading {
            self.pending_scroll = false;
            cx.on_next_frame(window, |this, _, cx| {
                this.scroll_to_highlight();
                cx.notify();
            });
        }
        let list = v_flex()
            .id(SharedString::from(format!("{id}-list")))
            .debug_selector({
                let id = id.clone();
                move || format!("{id}-list")
            })
            .max_h(ds(LIST_MAX_HEIGHT))
            .overflow_y_scroll()
            .track_scroll(&self.list_scroll)
            .py_1()
            .children(body);

        let help = self.render_help_panel(viewport, theme, window, cx);
        let content_geometry = self.help_geometry.clone();
        let content = v_flex()
            .relative()
            .gap_0()
            // reka's `Select`: no search box; the list holds the focus and takes the keys.
            .when(!self.searchable, |content| {
                content.debug_selector({
                    let id = id.clone();
                    move || format!("{id}-content")
                })
            })
            .when(self.searchable, |content| content.child(search_box(&self.search, theme)))
            .child(list)
            .when(help.is_some(), |content| {
                content.child(
                    canvas(move |bounds, _, _| content_geometry.content.set(bounds), |_, _, _, _| {})
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full(),
                )
            })
            .children(help);
        let content = if self.searchable {
            content.into_any_element()
        } else {
            div().track_focus(&self.list_focus).child(content).into_any_element()
        };

        popover_layer_with(
            "searchable-select-backdrop",
            anchor,
            viewport,
            None,
            anchor_min_width(anchor, rem_scale(cx)),
            self.outside_press_passes,
            theme,
            cx,
            // An outside press keeps the focus where it went (`hasInteractedOutside`).
            |this: &mut Self, _, cx| {
                this.close(cx);
                this.refocus_pending = false;
            },
            |this: &mut Self, event, window, cx| this.key_down(event, window, cx),
            |this: &mut Self, key, _, cx| this.list_key(key, cx),
            content,
        )
    }
}

fn face_of(face: &Option<Face>, value: &str) -> Option<SharedString> {
    face.as_ref().and_then(|face| face(value))
}

/// A card is at least as wide as its trigger and 192 px (the search box and a short option fit),
/// in design px (the trigger width over the UI `scale`).
fn anchor_min_width(anchor: Bounds<Pixels>, scale: f32) -> f32 {
    (f32::from(anchor.size.width) / scale).max(192.)
}

#[cfg(test)]
mod tests {
    use gpui_kit::{TestAppContext, VisualTestContext};

    use super::*;

    fn labels(option: &str) -> String {
        option.to_string()
    }

    #[test]
    fn filter_matches_raw_text_and_label() {
        let options = ["Alpha".to_string(), "beta".to_string(), String::new()];
        assert_eq!(filter_options(&options, "", &labels), options.to_vec());
        assert_eq!(filter_options(&options, "  ALP ", &labels), vec!["Alpha".to_string()]);
        // The empty option is labelled "No database"; the label is searched too.
        let display = |option: &str| if option.is_empty() { "No database".to_string() } else { option.to_string() };
        assert_eq!(filter_options(&options, "no data", &display), vec![String::new()]);
    }

    #[test]
    fn highlight_wraps_both_ways() {
        assert_eq!(step_highlight(None, 0, true), None);
        assert_eq!(step_highlight(None, 3, true), Some(0));
        assert_eq!(step_highlight(Some(2), 3, true), Some(0));
        assert_eq!(step_highlight(Some(0), 3, false), Some(2));
        assert_eq!(step_highlight(None, 3, false), Some(2));
        assert_eq!(step_highlight(Some(1), 3, false), Some(0));
    }

    fn setup(cx: &mut TestAppContext, options: &[&str], value: &str) -> (Entity<SearchableSelect>, VisualTestContext) {
        cx.update(|cx| {
            gpui_kit::component::init(cx);
        });
        let slot: Rc<std::cell::RefCell<Option<Entity<SearchableSelect>>>> = Rc::default();
        let out = slot.clone();
        let options: Vec<String> = options.iter().map(|option| option.to_string()).collect();
        let value = value.to_string();
        let window = cx.add_window(move |window, cx| {
            let select = cx.new(|cx| {
                let mut select = SearchableSelect::new(
                    "select",
                    "Pick".into(),
                    "Search".into(),
                    "No results".into(),
                    "Loading".into(),
                    window,
                    cx,
                );
                select.value = value;
                select.options = options;
                select
            });
            *out.borrow_mut() = Some(select.clone());
            gpui_kit::component::Root::new(select, window, cx)
        });
        let select = slot.borrow_mut().take().expect("select");
        (select, VisualTestContext::from_window(window.into(), cx))
    }

    fn events(
        cx: &mut VisualTestContext,
        select: &Entity<SearchableSelect>,
    ) -> Rc<std::cell::RefCell<Vec<SearchableSelectEvent>>> {
        let log: Rc<std::cell::RefCell<Vec<SearchableSelectEvent>>> = Rc::default();
        let sink = log.clone();
        cx.update(|_, cx| {
            let subscription = cx.subscribe(select, move |_, event: &SearchableSelectEvent, _| {
                sink.borrow_mut().push(event.clone());
            });
            std::mem::forget(subscription);
        });
        log
    }

    /// Per-option disable: greyed rows cannot be chosen and the arrow keys step over them.
    #[gpui_kit::test]
    fn disabled_option_is_skipped_and_unselectable(cx: &mut TestAppContext) {
        let (select, mut cx) = setup(cx, &["one", "two", "three"], "one");
        cx.run_until_parked();
        let log = events(&mut cx, &select);
        cx.update(|window, cx| {
            select.update(cx, |select, cx| {
                select.set_option_disabled(Rc::new(|option: &str| option == "two"), cx);
                select.open(window, cx);
            })
        });
        cx.run_until_parked();
        assert_eq!(cx.update(|_, cx| select.read(cx).highlight()), Some(0));
        cx.simulate_keystrokes("down");
        assert_eq!(cx.update(|_, cx| select.read(cx).highlight()), Some(2), "steps over the disabled row");
        cx.update(|_, cx| select.update(cx, |select, cx| select.select("two", cx)));
        assert!(cx.update(|_, cx| select.read(cx).is_open()), "a disabled option does not close the list");
        assert_eq!(*log.borrow(), vec![SearchableSelectEvent::Opened]);
    }

    #[gpui_kit::test]
    fn searchable_select_keyboard(cx: &mut TestAppContext) {
        let (select, mut cx) = setup(cx, &["one", "two", "three"], "two");
        cx.run_until_parked();
        let log = events(&mut cx, &select);
        cx.update(|window, cx| select.update(cx, |select, cx| select.open(window, cx)));
        cx.run_until_parked();
        // Opening highlights the selected option.
        assert_eq!(cx.update(|_, cx| select.read(cx).highlight()), Some(1));
        cx.simulate_keystrokes("down");
        assert_eq!(cx.update(|_, cx| select.read(cx).highlight()), Some(2));
        cx.simulate_keystrokes("down");
        assert_eq!(cx.update(|_, cx| select.read(cx).highlight()), Some(0), "wraps to the first");
        cx.simulate_keystrokes("up");
        assert_eq!(cx.update(|_, cx| select.read(cx).highlight()), Some(2), "wraps to the last");
        cx.simulate_keystrokes("enter");
        assert!(!cx.update(|_, cx| select.read(cx).is_open()));
        assert_eq!(
            *log.borrow(),
            vec![
                SearchableSelectEvent::Opened,
                SearchableSelectEvent::Closed,
                SearchableSelectEvent::Selected("three".into())
            ]
        );
        // Escape closes without selecting.
        cx.update(|window, cx| select.update(cx, |select, cx| select.open(window, cx)));
        cx.simulate_keystrokes("escape");
        assert!(!cx.update(|_, cx| select.read(cx).is_open()));
        assert!(!log.borrow().iter().skip(3).any(|event| matches!(event, SearchableSelectEvent::Selected(_))));
    }

    /// `scrollHighlightedOptionIntoView`: ArrowUp from the first option wraps to the last one, which
    /// is below the `max-h-64` list, and the list scrolls to it.
    #[gpui_kit::test]
    fn keyboard_highlight_scrolls_into_view(cx: &mut TestAppContext) {
        let options: Vec<String> = (0..20).map(|n| format!("db{n}")).collect();
        let names: Vec<&str> = options.iter().map(String::as_str).collect();
        let (select, mut cx) = setup(cx, &names, "db0");
        cx.simulate_resize(gpui_kit::size(px(800.), px(900.)));
        cx.run_until_parked();
        cx.update(|window, cx| select.update(cx, |select, cx| select.open(window, cx)));
        cx.run_until_parked();
        let top = |cx: &mut VisualTestContext| f32::from(cx.update(|_, cx| select.read(cx).list_scroll.offset().y));
        assert_eq!(top(&mut cx), 0.);
        cx.simulate_keystrokes("up");
        cx.run_until_parked();
        assert_eq!(cx.update(|_, cx| select.read(cx).highlight()), Some(19));
        assert!(top(&mut cx) < 0., "the list scrolled down to the last option");
    }

    #[gpui_kit::test]
    fn typing_filters_and_resets_the_highlight(cx: &mut TestAppContext) {
        let (select, mut cx) = setup(cx, &["alpha", "beta", "gamma"], "gamma");
        cx.run_until_parked();
        cx.update(|window, cx| select.update(cx, |select, cx| select.open(window, cx)));
        cx.simulate_input("bet");
        cx.run_until_parked();
        assert_eq!(cx.update(|_, cx| select.read(cx).filtered(cx)), vec!["beta".to_string()]);
        assert_eq!(cx.update(|_, cx| select.read(cx).highlight()), Some(0));
    }

    #[gpui_kit::test]
    fn searchable_select_metrics(cx: &mut TestAppContext) {
        let (select, mut cx) = setup(cx, &["one", "two"], "two");
        cx.simulate_resize(gpui_kit::size(px(800.), px(600.)));
        cx.run_until_parked();
        let trigger = cx.debug_bounds("select").expect("trigger");
        assert_eq!(f32::from(trigger.size.height), TRIGGER_HEIGHT, "h-6");
        cx.update(|window, cx| select.update(cx, |select, cx| select.open(window, cx)));
        cx.run_until_parked();
        let card = cx.debug_bounds("searchable-select-backdrop-card").expect("card");
        assert!(
            (f32::from(card.origin.y) - (f32::from(trigger.bottom()) + POPOVER_SIDE_OFFSET)).abs() < 0.5,
            "the card sits 4 px under the trigger"
        );
        assert!((f32::from(card.origin.x) - f32::from(trigger.origin.x)).abs() < 0.5, "align start");
        let row = cx.debug_bounds("select-option-0").expect("row");
        assert_eq!(f32::from(row.size.height), OPTION_HEIGHT, "h-8 rows");
        // p-1.5 around the content.
        assert!((f32::from(row.origin.x) - f32::from(card.origin.x) - 7.).abs() < 1.5, "p-1.5 + border");
    }

    #[gpui_kit::test]
    fn clearing_the_selected_option_emits_empty(cx: &mut TestAppContext) {
        let (select, mut cx) = setup(cx, &["a", "b"], "a");
        let log = events(&mut cx, &select);
        cx.update(|_, cx| {
            select.update(cx, |select, cx| {
                select.set_clear_selected_option(true);
                select.select("a", cx);
            })
        });
        assert_eq!(*log.borrow(), vec![SearchableSelectEvent::Selected(String::new())]);
    }

    /// reka's `getNextMatch`: from the current item, wrapping; one repeated character cycles; a
    /// single character skips the current item.
    #[test]
    fn typeahead_follows_reka() {
        let labels: Vec<String> = ["Default", "BYTE", "CHAR", "char2"].map(String::from).into();
        assert_eq!(typeahead_match(&labels, "c", Some(1)), Some(2));
        assert_eq!(typeahead_match(&labels, "c", Some(2)), Some(3), "the current one is skipped");
        assert_eq!(typeahead_match(&labels, "cc", Some(3)), Some(2), "a repeated letter cycles");
        assert_eq!(typeahead_match(&labels, "char2", Some(2)), Some(3));
        assert_eq!(typeahead_match(&labels, "char", Some(2)), None, "already on the match");
        assert_eq!(typeahead_match(&labels, "z", None), None);
        assert_eq!(typeahead_match(&labels, "B", None), Some(1), "case is ignored");
    }

    /// `optionHelpPanelOffsetTop`: the active option's top, held inside the card.
    #[test]
    fn help_panel_offset_follows_vue() {
        assert_eq!(help_panel_offset(40., 300., 100.), 40.);
        assert_eq!(help_panel_offset(-5., 300., 100.), 0.);
        assert_eq!(help_panel_offset(250., 300., 100.), 200., "stops at the card's bottom");
        assert_eq!(help_panel_offset(250., 80., 100.), 0., "a taller panel stays at the top");
        assert_eq!(help_panel_offset(f32::NAN, 80., 100.), 0.);
    }

    fn non_searchable(
        cx: &mut TestAppContext,
        options: &[&str],
        value: &str,
    ) -> (Entity<SearchableSelect>, VisualTestContext) {
        let (select, mut cx) = setup(cx, options, value);
        cx.update(|_, cx| {
            select.update(cx, |select, _| {
                select.set_searchable(false);
                let trigger = select.trigger_focus_handle().clone();
                select.set_return_focus(Some(trigger));
            })
        });
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        (select, cx)
    }

    /// reka's `Select`: the trigger opens on ArrowDown, the list takes Home / End, typeahead and
    /// Space, and the focus goes back to the trigger.
    #[gpui_kit::test]
    fn select_mode_keyboard(cx: &mut TestAppContext) {
        let (select, mut cx) = non_searchable(cx, &["alpha", "beta", "gamma"], "alpha");
        let log = events(&mut cx, &select);
        let trigger = cx.update(|_, cx| select.read(cx).trigger_focus_handle().clone());
        let focus = trigger.clone();
        cx.update(move |window, cx| window.focus(&focus, cx));
        cx.simulate_keystrokes("down");
        cx.run_until_parked();
        assert!(cx.update(|_, cx| select.read(cx).is_open()));
        assert!(!cx.debug_bounds("select-list").is_none(), "the list is drawn");
        let list = cx.update(|_, cx| select.read(cx).list_focus_handle().clone());
        assert!(cx.update(|window, _| list.is_focused(window)), "the list holds the focus");
        cx.simulate_keystrokes("end");
        assert_eq!(cx.update(|_, cx| select.read(cx).highlight()), Some(2));
        cx.simulate_keystrokes("home");
        assert_eq!(cx.update(|_, cx| select.read(cx).highlight()), Some(0));
        cx.simulate_keystrokes("b");
        assert_eq!(cx.update(|_, cx| select.read(cx).highlight()), Some(1), "typeahead");
        // Inside a typeahead word a space is text; after the pause it chooses.
        cx.executor().advance_clock(TYPEAHEAD_RESET + Duration::from_millis(1));
        cx.run_until_parked();
        cx.simulate_keystrokes("space");
        cx.run_until_parked();
        assert!(!cx.update(|_, cx| select.read(cx).is_open()));
        assert_eq!(log.borrow().last(), Some(&SearchableSelectEvent::Selected("beta".into())));
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        assert!(cx.update(|window, _| trigger.is_focused(window)), "the focus is back on the trigger");
        // A closed trigger's typeahead selects the next match.
        cx.update(|_, cx| select.update(cx, |select, cx| select.set_value("beta", cx)));
        cx.simulate_keystrokes("g");
        cx.run_until_parked();
        assert_eq!(log.borrow().last(), Some(&SearchableSelectEvent::Selected("gamma".into())));
        assert!(!cx.update(|_, cx| select.read(cx).is_open()), "typeahead does not open it");
    }

    /// A focus that leaves reka's `Select` list closes it and stays where it went.
    #[gpui_kit::test]
    fn select_mode_closes_when_the_focus_leaves(cx: &mut TestAppContext) {
        let (select, mut cx) = non_searchable(cx, &["alpha", "beta"], "alpha");
        cx.update(|window, cx| select.update(cx, |select, cx| select.open(window, cx)));
        cx.run_until_parked();
        let elsewhere = cx.update(|_, cx| cx.focus_handle());
        let target = elsewhere.clone();
        cx.update(move |window, cx| window.focus(&target, cx));
        cx.run_until_parked();
        assert!(!cx.update(|_, cx| select.read(cx).is_open()), "the list closed");
        let trigger = cx.update(|_, cx| select.read(cx).trigger_focus_handle().clone());
        assert!(!cx.update(|window, _| trigger.is_focused(window)), "the focus did not come back");
    }

    /// `optionTooltip`: the help panel beside the card (`gap-2`), at the active option's height,
    /// following the highlight; it goes when the select closes.
    #[gpui_kit::test]
    fn help_panel_sits_beside_the_active_option(cx: &mut TestAppContext) {
        let (select, mut cx) = setup(cx, &["one", "two", "three"], "one");
        cx.simulate_resize(gpui_kit::size(px(1000.), px(700.)));
        cx.update(|_, cx| {
            select.update(cx, |select, _| {
                select.set_option_help(Some(Rc::new(|option: &str, _: &App| {
                    (option != "two").then(|| SharedString::from(format!("{option} help")))
                })))
            })
        });
        cx.run_until_parked();
        cx.update(|window, cx| select.update(cx, |select, cx| select.open(window, cx)));
        cx.run_until_parked();
        assert_eq!(cx.update(|_, cx| select.read(cx).active_help_option().map(str::to_string)), Some("one".into()));
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        let card = cx.debug_bounds("searchable-select-backdrop-card").expect("card");
        let panel = cx.debug_bounds("select-help").expect("help panel");
        assert!(
            (f32::from(panel.left()) - (f32::from(card.right()) + HELP_PANEL_GAP)).abs() < 1.5,
            "{panel:?} {card:?}"
        );
        let row = cx.debug_bounds("select-option-0").expect("row 0");
        assert!((f32::from(panel.top()) - f32::from(row.top())).abs() < 1.5, "level with the active option");
        // Down twice: `three` (index 2) has help; `two` has none and hides the panel.
        cx.simulate_keystrokes("down");
        cx.run_until_parked();
        assert_eq!(cx.update(|_, cx| select.read(cx).active_help_option().map(str::to_string)), None);
        assert!(cx.debug_bounds("select-help").is_none());
        cx.simulate_keystrokes("down");
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        let panel = cx.debug_bounds("select-help").expect("help panel");
        let card = cx.debug_bounds("searchable-select-backdrop-card").expect("card");
        assert!(panel.top() >= card.top() && panel.bottom() <= card.bottom() + px(1.), "held inside the card");
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(cx.debug_bounds("select-help").is_none(), "the help goes with the select");
    }

    #[gpui_kit::test]
    fn placeholder_shows_without_a_value(cx: &mut TestAppContext) {
        let (select, mut cx) = setup(cx, &["a"], "");
        assert_eq!(cx.update(|_, cx| select.read(cx).selected_label()), "Pick");
        // `""` is an option: its display name shows.
        cx.update(|_, cx| select.update(cx, |select, cx| select.set_options(vec![String::new(), "a".into()], cx)));
        cx.update(|_, cx| {
            select.update(cx, |select, cx| {
                select.set_display_name(
                    Rc::new(|option| if option.is_empty() { "Default".into() } else { option.into() }),
                    cx,
                )
            })
        });
        assert_eq!(cx.update(|_, cx| select.read(cx).selected_label()), "Default");
    }
}
