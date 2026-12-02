//! The connection dialog's drawn controls, from the Vue classes they mirror:
//! `components/ui/button/index.ts` (variants and sizes), `components/ui/input/Input.vue`,
//! `components/ui/PasswordInput.vue`, the form row grid and labels (CD:5996-7848, r2 §1.3),
//! the segmented control and the small-button pair (r2 §2.3) and the browse button.
//!
//! Inside the config step inputs, selects and tabs use the 4 px radius (CD:9361).

use crate::workspace::metrics::{ds, ds_px_cx};
use gpui_kit::component::h_flex;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::{
    div, prelude::*, px, svg, App, BoxShadow, ClickEvent, Div, Entity, FontWeight, Hsla, IntoElement, Rgba,
    SharedString, Stateful, Window,
};

use crate::icons::IconName;
use crate::theme::{with_opacity, DbxTheme};
use crate::workspace::with_tooltip;

/// Tailwind v4.3.0 palette colours the dialog uses, as sRGB: `node_modules/tailwindcss/theme.css`
/// oklch → OKLab → linear sRGB, gamma-encoded, clipped per channel and rounded.
pub const RED_300: u32 = 0xffa2a2; // oklch(80.8% 0.114 19.571)
pub const RED_500: u32 = 0xfb2c36; // oklch(63.7% 0.237 25.331)
pub const RED_600: u32 = 0xe7000b; // oklch(57.7% 0.245 27.325)
pub const RED_700: u32 = 0xc10007; // oklch(50.5% 0.213 27.518)
pub const GREEN_600: u32 = 0x00a63e; // oklch(62.7% 0.194 149.214)
pub const AMBER_400: u32 = 0xffb900; // oklch(82.8% 0.189 84.429)
pub const AMBER_500: u32 = 0xfe9a00; // oklch(76.9% 0.188 70.08)
pub const AMBER_700: u32 = 0xbb4d00; // oklch(55.5% 0.163 48.998)

/// A `DialogClose` around `button`, in its own element-id scope and sized to the button.
///
/// `DialogClose` always renders `div().id("dialog-close")` (with keyed focus state) inside a
/// `size_full` block, so siblings without their own id scope share one interactive state (only
/// the first one's click fires) and each button stretches to the footer width. Vue's footers
/// keep compact buttons (`DialogFooter sm:justify-end gap-2`).
pub fn dialog_close_slot(id: &'static str, button: impl IntoElement) -> Stateful<Div> {
    div().id(id).flex_none().child(gpui_kit::component::dialog::DialogClose::new().child(button))
}

/// CD:9361: inputs, selects and tabs in the config step are `rounded-[4px]`.
pub const CONTROL_RADIUS: f32 = 4.;
/// `Input` `h-8`.
pub const INPUT_HEIGHT: f32 = 32.;
/// `h-9` (search box, URL / browse buttons, JDBC button).
pub const TALL_CONTROL: f32 = 36.;
/// Row grid `gap-4` (both axes).
pub const ROW_GAP: f32 = 16.;

/// `Button` variants used by the dialog.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ButtonVariant {
    /// `bg-primary text-primary-foreground` (no hover change on a `<button>`).
    Default,
    /// `border-border bg-background hover:bg-muted` (`dark:bg-input/30 dark:border-input
    /// dark:hover:bg-input/50`).
    Outline,
    /// `hover:bg-muted hover:text-foreground` (`dark:hover:bg-muted/50`).
    Ghost,
    /// `bg-destructive/10 hover:bg-destructive/20 text-destructive` (`dark:bg-destructive/20
    /// dark:hover:bg-destructive/30`), `components/ui/button/index.ts:15`.
    Destructive,
}

/// A `0 0 0 1px` ring of `ring` (`.dbx-tile-selected`, `globals.css:242-251`). The class is
/// unlayered CSS, so its `box-shadow` replaces the `shadow-sm` utility next to it.
pub fn ring_shadow(ring: Rgba, cx: &App) -> Vec<BoxShadow> {
    vec![BoxShadow::new(px(0.), px(0.), Hsla::from(ring)).spread_radius(ds_px_cx(1., cx))]
}

/// `ring-2 ring-ring ring-offset-2 ring-offset-background`: a 2 px gap in `offset` and a 2 px
/// ring of `ring` outside it. GPUI paints later shadows on top, so the wider ring goes first.
pub fn offset_ring_shadow(ring: Rgba, offset: Rgba, cx: &App) -> Vec<BoxShadow> {
    vec![
        BoxShadow::new(px(0.), px(0.), Hsla::from(ring)).spread_radius(ds_px_cx(4., cx)),
        BoxShadow::new(px(0.), px(0.), Hsla::from(offset)).spread_radius(ds_px_cx(2., cx)),
    ]
}

/// The `Button` frame: `rounded-md border border-transparent text-sm font-medium inline-flex
/// items-center justify-center whitespace-nowrap`, `disabled:opacity-50` (and no handler).
/// Callers set the size (`h-*`, `px-*`, `gap-*`) and add children and the click handler.
pub fn button_frame(
    id: impl Into<SharedString>,
    variant: ButtonVariant,
    disabled: bool,
    theme: &DbxTheme,
) -> Stateful<Div> {
    let id: SharedString = id.into();
    let selector = id.clone();
    let (bg, fg, border) = match variant {
        ButtonVariant::Default => (theme.primary, theme.primary_foreground, gpui_kit::rgba(0x00000000)),
        ButtonVariant::Outline if theme.dark => (with_opacity(theme.input, 0.3), theme.foreground, theme.input),
        ButtonVariant::Outline => (theme.background, theme.foreground, theme.border),
        ButtonVariant::Ghost => (gpui_kit::rgba(0x00000000), theme.popover_foreground, gpui_kit::rgba(0x00000000)),
        ButtonVariant::Destructive => (
            with_opacity(theme.destructive, if theme.dark { 0.2 } else { 0.1 }),
            theme.destructive,
            gpui_kit::rgba(0x00000000),
        ),
    };
    let hover = match variant {
        ButtonVariant::Default => None,
        ButtonVariant::Outline if theme.dark => Some(with_opacity(theme.input, 0.5)),
        ButtonVariant::Outline => Some(theme.muted),
        ButtonVariant::Ghost if theme.dark => Some(with_opacity(theme.muted, 0.5)),
        ButtonVariant::Ghost => Some(theme.muted),
        ButtonVariant::Destructive => Some(with_opacity(theme.destructive, if theme.dark { 0.3 } else { 0.2 })),
    };
    let hover_fg = if variant == ButtonVariant::Destructive { theme.destructive } else { theme.foreground };
    div()
        .id(id)
        .debug_selector(move || selector.to_string())
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .rounded(theme.radius_md)
        .border_1()
        .border_color(border)
        .bg(bg)
        .text_color(fg)
        .text_size(ds(14.))
        .line_height(ds(20.))
        .font_weight(FontWeight::MEDIUM)
        .whitespace_nowrap()
        .map(|button| match (disabled, hover) {
            (true, _) => button.opacity(0.5),
            (false, Some(hover)) => button.cursor_pointer().hover(move |style| style.bg(hover).text_color(hover_fg)),
            (false, None) => button.cursor_pointer(),
        })
}

/// A Lucide icon `size` square in `color`.
pub fn icon(name: IconName, size: f32, color: Rgba) -> gpui_kit::Svg {
    svg().path(name.path()).size(ds(size)).flex_shrink_0().text_color(color)
}

/// An icon-only button (`size="icon-sm"` 28 px, `icon` 32 px, `h-9 w-9` 36 px).
pub fn icon_button(
    id: impl Into<SharedString>,
    name: IconName,
    size: f32,
    icon_size: f32,
    variant: ButtonVariant,
    disabled: bool,
    theme: &DbxTheme,
) -> Stateful<Div> {
    let color = match variant {
        ButtonVariant::Default => theme.primary_foreground,
        _ => theme.foreground,
    };
    button_frame(id, variant, disabled, theme).size(ds(size)).child(icon(name, icon_size, color))
}

/// `Button` size default: `h-8 gap-1.5 px-2.5`.
pub fn text_button(
    id: impl Into<SharedString>,
    label: SharedString,
    variant: ButtonVariant,
    disabled: bool,
    theme: &DbxTheme,
) -> Stateful<Div> {
    button_frame(id, variant, disabled, theme).h(ds(32.)).px(ds(10.)).gap(ds(6.)).child(label)
}

/// CD:9378: in the wide dialog the label column is `minmax(5.5rem, 0.7fr)`.
pub const WIDE_LABEL_MIN: f32 = 88.;

/// Sets `flex-grow` to `grow` (GPUI's `flex_grow` helper only sets 1).
fn grow<E: Styled>(mut element: E, grow: f32) -> E {
    element.style().flex_grow = Some(grow);
    element
}

/// The label column and the control columns of a `grid grid-cols-4 gap-4` row, as flex items:
/// gpui grids only repeat `minmax(0, 1fr)`, and the wide dialog needs `minmax(5.5rem, 0.7fr)
/// repeat(3, minmax(0, 1fr))` (CD:9377-9379). The control area starts from the two inner gaps
/// (32 px) and grows 3 to the label's 1 (0.7 wide), so the free space splits like the fr units.
///
/// The label column is a block, not a flex container. A gpui text measured for its min-content
/// width is laid out unwrapped (`TextElement` passes no wrap width then), so a text that is a
/// flex item has an automatic minimum size of its whole line and never shrinks to the column.
/// Vue's `Label` (`flex items-center`, `justify-self-start`) is a grid item that is
/// `fit-content`: at most the track wide, its text wrapping inside it. As a block child the label
/// is laid out at the column's width and wraps the same way ("Database information" is two lines
/// in the 98 px column of the 660 px dialog, FB6).
fn row_columns(row: Div, id: &SharedString, wide: bool, label: impl IntoElement, control: impl IntoElement) -> Div {
    let (label_id, control_id) = (format!("{id}:label"), format!("{id}:control"));
    let label_column = div().debug_selector(move || label_id).flex_basis(px(0.)).flex_shrink_0().min_w(ds(if wide {
        WIDE_LABEL_MIN
    } else {
        0.
    }));
    let label_column = grow(label_column, if wide { 0.7 } else { 1. }).child(label);
    let control_column = div().debug_selector(move || control_id).flex_basis(ds(ROW_GAP * 2.)).min_w_0();
    let control_column = grow(control_column, 3.).child(control);
    row.child(label_column).child(control_column)
}

/// A form row: `grid grid-cols-4 items-center gap-4` (`items-start` when `top`), the label in
/// column 1 (`justify-self-start text-left`) and the control spanning columns 2-4
/// (`col-span-3`). `wide` is the 660 px dialog's column template (`data-wide="true"`).
pub fn form_row(
    id: impl Into<SharedString>,
    wide: bool,
    top: bool,
    label: impl IntoElement,
    control: impl IntoElement,
) -> Div {
    let id: SharedString = id.into();
    let selector = id.clone();
    let row = div()
        .debug_selector(move || selector.to_string())
        .flex()
        .flex_row()
        .flex_shrink_0()
        .gap(ds(ROW_GAP))
        .w_full()
        .map(|row| if top { row.items_start() } else { row.items_center() });
    row_columns(row, &id, wide, label, control)
}

/// A row whose controls are `col-span-2` + `col-span-1` (Host and Port, CD:7514-7515).
pub fn split_controls(wide_part: impl IntoElement, narrow_part: impl IntoElement) -> Div {
    let wide_part = grow(div().flex_basis(ds(ROW_GAP)).min_w_0(), 2.).child(wide_part);
    let narrow_part = grow(div().flex_basis(px(0.)).min_w_0(), 1.).child(narrow_part);
    div().flex().flex_row().items_center().gap(ds(ROW_GAP)).w_full().child(wide_part).child(narrow_part)
}

/// A hint row: an empty `<span />` in column 1, then `col-span-3 text-xs leading-5
/// text-muted-foreground`.
pub fn hint_row(id: impl Into<SharedString>, wide: bool, text: SharedString, theme: &DbxTheme) -> Div {
    let text = div().text_size(ds(12.)).line_height(ds(20.)).text_color(theme.muted_foreground).child(text);
    form_row(id, wide, true, div(), text)
}

/// `components/ui/switch/Switch.vue` (size default) with its `.dbx-switch` rules: 32 × 18.4 px,
/// `rounded-full`, a 1 px `border/80` (dark `/90`) border on `input` (dark `input/80`); checked:
/// border and fill `primary`. The 16 px thumb is `background` (checked `primary-foreground`)
/// with `0 1px 2px foreground/18%`, moved 14 px when checked.
pub fn switch(
    id: &'static str,
    checked: bool,
    theme: &DbxTheme,
    cx: &App,
    on_toggle: impl Fn(&mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let (border, fill, thumb) = if checked {
        (theme.primary, theme.primary, theme.primary_foreground)
    } else if theme.dark {
        (with_opacity(theme.border, 0.9), with_opacity(theme.input, 0.8), theme.background)
    } else {
        (with_opacity(theme.border, 0.8), theme.input, theme.background)
    };
    let shadow = BoxShadow::new(px(0.), ds_px_cx(1., cx), Hsla::from(with_opacity(theme.foreground, 0.18)))
        .blur_radius(ds_px_cx(2., cx));
    div()
        .id(id)
        .debug_selector(move || id.to_string())
        .flex_shrink_0()
        .w(ds(32.))
        .h(ds(18.4))
        .flex()
        .items_center()
        .rounded_full()
        .border_1()
        .border_color(border)
        .bg(fill)
        .overflow_hidden()
        .cursor_pointer()
        .child(div().ml(ds(if checked { 14. } else { 0. })).size(ds(16.)).rounded_full().bg(thumb).shadow(vec![shadow]))
        .on_click(move |_: &ClickEvent, window, cx| on_toggle(window, cx))
}

/// `HelpTooltip.vue` / the inline `CircleHelp` triggers: a 14 px `CircleHelp` in
/// `text-muted-foreground` (`cursor-help`), its tooltip `text`.
pub fn help_icon(id: impl Into<SharedString>, text: SharedString, theme: &DbxTheme) -> Stateful<Div> {
    let id: SharedString = id.into();
    let selector = id.clone();
    let trigger =
        div().id(id).debug_selector(move || selector.to_string()).flex_shrink_0().flex().items_center().child(icon(
            IconName::CircleQuestionMark,
            14.,
            theme.muted_foreground,
        ));
    with_tooltip(trigger, true, text)
}

/// `Label`: `text-sm font-medium leading-none` (`text-xs` for the small labels).
pub fn form_label(text: SharedString, small: bool) -> Div {
    let size = if small { 12. } else { 14. };
    let label = div().text_size(ds(size)).line_height(ds(size)).font_weight(FontWeight::MEDIUM);
    #[cfg(test)]
    let label = label.child(label_fit::probe(text.clone(), size));
    label.child(text)
}

/// Test-only record of every painted `form_label`: the box it got and the width of its longest
/// unbreakable word, so a test can tell a label that sticks out of its column.
#[cfg(test)]
pub(crate) mod label_fit {
    use std::cell::RefCell;

    use crate::workspace::metrics::ds_px;
    use gpui_kit::{canvas, Bounds, IntoElement, Pixels, SharedString, Styled, TextRun};

    /// One painted label.
    #[derive(Clone, Debug)]
    pub(crate) struct LabelFit {
        pub text: SharedString,
        pub size: f32,
        /// The label's own box (the column's width when it wraps).
        pub bounds: Bounds<Pixels>,
        /// The widest piece between two break opportunities, set in the label's font at `size`.
        pub longest_word: f32,
    }

    thread_local! {
        static FITS: RefCell<Vec<LabelFit>> = const { RefCell::new(Vec::new()) };
    }

    /// Forgets the labels painted so far.
    pub(crate) fn clear() {
        FITS.with(|fits| fits.borrow_mut().clear());
    }

    /// The labels painted since the last [`clear`].
    pub(crate) fn painted() -> Vec<LabelFit> {
        FITS.with(|fits| fits.borrow().clone())
    }

    /// An absolute child that records its parent label when painted. It takes no space.
    pub(super) fn probe(text: SharedString, size: f32) -> impl IntoElement {
        canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                let style = window.text_style();
                let mut longest_word = 0_f32;
                // gpui wraps at UAX #14 break opportunities, like the browser: after a space and
                // after a hyphen.
                for word in text.split_whitespace().flat_map(|word| word.split_inclusive('-')) {
                    let run = TextRun {
                        len: word.len(),
                        font: style.font(),
                        color: style.color,
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    };
                    let line = window.text_system().layout_line(word, ds_px(size, window), &[run], None);
                    longest_word = longest_word.max(f32::from(line.width));
                }
                let fit = LabelFit { text: text.clone(), size, bounds, longest_word };
                FITS.with(|fits| fits.borrow_mut().push(fit));
            },
        )
        .absolute()
        .size_full()
    }
}

/// `Input` in the config step: `h-8 rounded-[4px] border-input px-2.5 text-sm`.
pub fn text_input(state: &Entity<InputState>) -> Input {
    let input = Input::new(state);
    let input = Styled::h(input, ds(INPUT_HEIGHT));
    input.rounded(ds(CONTROL_RADIUS)).px(ds(10.)).text_size(ds(14.))
}

/// `PasswordInput.vue`: the input plus an Eye / EyeOff toggle at the right.
pub fn password_input(state: &Entity<InputState>) -> Input {
    text_input(state).mask_toggle()
}

/// The segmented control (Oracle mode, Spanner mode): `h-8 grid grid-cols-N rounded-md border
/// border-input bg-muted/30 p-0.5`; buttons `h-7 rounded-sm px-3 text-sm`, the active one
/// `bg-background text-foreground shadow-sm`, the others `text-muted-foreground
/// hover:text-foreground`.
pub fn segmented<V: Clone + PartialEq + 'static>(
    id: &'static str,
    options: &[(V, SharedString)],
    selected: &V,
    theme: &DbxTheme,
    on_select: impl Fn(&V, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let on_select = std::rc::Rc::new(on_select);
    let columns = options.len().max(1) as u16;
    div()
        .id(id)
        .debug_selector(move || id.to_string())
        .h(ds(32.))
        .grid()
        .grid_cols(columns)
        .rounded(theme.radius_md)
        .border_1()
        .border_color(theme.input)
        .bg(with_opacity(theme.muted, 0.3))
        .p(ds(2.))
        .children(options.iter().enumerate().map(|(ix, (value, label))| {
            let active = value == selected;
            let value = value.clone();
            let on_select = on_select.clone();
            let foreground = theme.foreground;
            div()
                .id((id, ix))
                .debug_selector(move || format!("{id}-{ix}"))
                .h(ds(28.))
                .px(ds(12.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(theme.radius_sm)
                .text_size(ds(14.))
                .line_height(ds(20.))
                .whitespace_nowrap()
                .cursor_pointer()
                .map(|button| {
                    if active {
                        button.bg(theme.background).text_color(theme.foreground).shadow_sm()
                    } else {
                        button.text_color(theme.muted_foreground).hover(move |style| style.text_color(foreground))
                    }
                })
                .on_click(move |_: &ClickEvent, window, cx| on_select(&value, window, cx))
                .child(label.clone())
        }))
}

/// The small-button pair / triple (Redis mode, Mongo driver and mode, ES mode, SQL Server
/// driver): `flex gap-2` of `Button size="sm"` (`h-7 gap-1 px-2.5 text-[0.8rem]`), the active
/// one `variant="default"`, the others `variant="outline"`.
pub fn button_pair<V: Clone + PartialEq + 'static>(
    id: &'static str,
    options: &[(V, SharedString)],
    selected: &V,
    theme: &DbxTheme,
    on_select: impl Fn(&V, &mut Window, &mut App) + 'static,
) -> Div {
    let on_select = std::rc::Rc::new(on_select);
    h_flex().debug_selector(move || id.to_string()).gap(ds(8.)).children(options.iter().enumerate().map(
        |(ix, (value, label))| {
            let variant = if value == selected { ButtonVariant::Default } else { ButtonVariant::Outline };
            let value = value.clone();
            let on_select = on_select.clone();
            button_frame(SharedString::from(format!("{id}-{ix}")), variant, false, theme)
                .h(ds(28.))
                .px(ds(10.))
                .gap(ds(4.))
                .text_size(ds(12.8))
                .line_height(ds(16.))
                .on_click(move |_: &ClickEvent, window, cx| on_select(&value, window, cx))
                .child(label.clone())
        },
    ))
}

/// A native `<input type="checkbox" class="mr-0">`, drawn: a 14 px box, `primary` when checked
/// (WebKit's `accent-color` look), 50 % when disabled.
pub fn native_checkbox(checked: bool, disabled: bool, theme: &DbxTheme) -> Div {
    div()
        .size(ds(14.))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .rounded(ds(3.))
        .border_1()
        .when(disabled, |this| this.opacity(0.5))
        .map(|this| {
            if checked {
                this.bg(theme.primary)
                    .border_color(theme.primary)
                    .child(svg().path(IconName::Check.path()).size(ds(10.)).text_color(theme.primary_foreground))
            } else {
                this.bg(theme.background).border_color(theme.input)
            }
        })
}

/// `<label class="col-span-3 flex items-center gap-2 cursor-pointer">` with a native checkbox
/// and `<span class="text-xs text-muted-foreground">` (Advanced, TLS and Tunnel rows). `top`:
/// `items-start` with the box at `mt-0.5`.
pub fn checkbox_label(
    id: impl Into<SharedString>,
    checked: bool,
    disabled: bool,
    top: bool,
    text: SharedString,
    theme: &DbxTheme,
    on_toggle: impl Fn(&mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let id: SharedString = id.into();
    let selector = id.clone();
    let text = div()
        .text_size(ds(12.))
        .line_height(ds(if top { 20. } else { 16. }))
        .text_color(theme.muted_foreground)
        .child(text);
    div()
        .id(id)
        .debug_selector(move || selector.to_string())
        .flex()
        .gap(ds(8.))
        .min_w_0()
        .map(|row| if top { row.items_start() } else { row.items_center() })
        .child(native_checkbox(checked, disabled, theme).when(top, |b| b.mt(ds(3.))))
        .child(text)
        .when(!disabled, |row| row.cursor_pointer().on_click(move |_, window, cx| on_toggle(window, cx)))
}

/// A native radio (`h-3.5 w-3.5 accent-primary`): a 14 px circle, `primary` with a white dot
/// when checked.
pub fn native_radio(checked: bool, theme: &DbxTheme) -> Div {
    div().size(ds(14.)).flex_shrink_0().flex().items_center().justify_center().rounded_full().border_1().map(|this| {
        if checked {
            this.bg(theme.primary)
                .border_color(theme.primary)
                .child(div().size(ds(6.)).rounded_full().bg(theme.primary_foreground))
        } else {
            this.bg(theme.background).border_color(theme.input)
        }
    })
}

/// `Button variant="outline" size="sm"` (`h-7 gap-1 px-2.5 text-[0.8rem]`) with an optional
/// leading 14 px icon at `mr-1.5`.
pub fn small_button(
    id: impl Into<SharedString>,
    leading: Option<IconName>,
    label: SharedString,
    disabled: bool,
    theme: &DbxTheme,
) -> Stateful<Div> {
    button_frame(id, ButtonVariant::Outline, disabled, theme)
        .h(ds(28.))
        .px(ds(10.))
        .gap(ds(4.))
        .text_size(ds(12.8))
        .line_height(ds(16.))
        .when_some(leading, |button, name| button.child(icon(name, 14., theme.foreground).mr(ds(6.))))
        .child(label)
}

/// A field hint: `<p class="text-[11px] leading-4 text-muted-foreground">`.
pub fn field_hint(text: SharedString, theme: &DbxTheme) -> Div {
    div().text_size(ds(11.)).line_height(ds(16.)).text_color(theme.muted_foreground).child(text)
}

/// The browse button: an outline icon button `h-9 w-9` with FolderOpen 16 px and a tooltip.
pub fn browse_button(
    id: &'static str,
    tooltip: SharedString,
    disabled: bool,
    theme: &DbxTheme,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let button = icon_button(id, IconName::FolderOpen, TALL_CONTROL, 16., ButtonVariant::Outline, disabled, theme);
    let button = if disabled { button } else { button.on_click(on_click) };
    with_tooltip(button, !disabled, tooltip)
}
