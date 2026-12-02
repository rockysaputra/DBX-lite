//! The thin progress bar: `h-2 overflow-hidden rounded-full bg-muted` with a filled track.
//!
//! - The sidebar batch drop's bar (`ConnectionTree.vue:2818-2820`): the fill is `bg-primary` at
//!   `Math.round(completed / total * 100)%`.
//! - The database export's bar (`DatabaseExportDialog.vue:990-993`): the fill takes the tone of the run
//!   (`bg-primary`, `bg-destructive`, `bg-yellow-500`, `bg-green-500`), and while preparing it is the
//!   indeterminate slide (`DED:1056-1071`: a 42 % segment moving from `-110%` to `250%` of its own
//!   width in 1.15 s, ease-in-out, forever).
//!
//! P3.8 (SQL file, database export) and P3.9 (import, transfer) draw the same bar.

use std::time::Duration;

use gpui_kit::{div, prelude::*, relative, Animation, AnimationExt as _, AnyElement, IntoElement, Rgba};

use crate::theme::{tailwind, DbxTheme};
use crate::workspace::metrics::ds;

/// `h-2`.
const BAR_HEIGHT: f32 = 8.;
/// `.database-export-progress-indeterminate { width: 42% }`.
const SLIDE_WIDTH: f32 = 0.42;
/// `animation: … 1.15s ease-in-out infinite`.
const SLIDE_PERIOD: Duration = Duration::from_millis(1_150);

/// The fill's colour.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BarTone {
    /// `bg-primary`: running.
    Primary,
    /// `bg-destructive`: failed.
    Destructive,
    /// `bg-yellow-500`: cancelled.
    Warning,
    /// `bg-green-500`: done.
    Success,
}

impl BarTone {
    pub fn color(self, theme: &DbxTheme) -> Rgba {
        match self {
            BarTone::Primary => theme.primary,
            BarTone::Destructive => theme.destructive,
            BarTone::Warning => tailwind("yellow-500"),
            BarTone::Success => tailwind("green-500"),
        }
    }
}

/// The fill's width as a fraction of the track: `percent / 100` (clamped to 100), `None` for the
/// indeterminate slide, whose segment has a fixed width and moves instead.
pub fn fill_fraction(percent: Option<u8>) -> Option<f32> {
    percent.map(|percent| f32::from(percent.min(100)) / 100.)
}

/// CSS `ease-in-out` (`cubic-bezier(0.42, 0, 0.58, 1)`), close enough as a smoothstep.
fn ease_in_out(t: f32) -> f32 {
    let t = t.clamp(0., 1.);
    t * t * (3. - 2. * t)
}

/// The slide's left edge, as a fraction of the track, at `delta` of one period: the keyframes
/// `translateX(-110%)`, `70%` and `250%` of the 42 % segment, each half eased.
pub fn slide_left(delta: f32) -> f32 {
    let at = |translate: f32| translate * SLIDE_WIDTH;
    let (from, to, t) =
        if delta < 0.5 { (at(-1.1), at(0.7), delta * 2.) } else { (at(0.7), at(2.5), (delta - 0.5) * 2.) };
    from + (to - from) * ease_in_out(t)
}

/// The bar. `id` names the element (`{id}` for the track, `{id}-fill` for a determinate fill,
/// `{id}-slide` for the indeterminate segment, as debug selectors); `percent: None` is the
/// indeterminate slide.
pub fn progress_bar(id: &'static str, percent: Option<u8>, tone: BarTone, theme: &DbxTheme) -> AnyElement {
    let color = tone.color(theme);
    let fill = match fill_fraction(percent) {
        // `h-full rounded-full transition-[width]`.
        Some(fraction) => div()
            .debug_selector(move || format!("{id}-fill"))
            .h_full()
            .w(relative(fraction))
            .rounded_full()
            .bg(color)
            .into_any_element(),
        None => div()
            .debug_selector(move || format!("{id}-slide"))
            .absolute()
            .top_0()
            .h_full()
            .w(relative(SLIDE_WIDTH))
            .left(relative(slide_left(0.)))
            .rounded_full()
            .bg(color)
            .with_animation(
                gpui_kit::ElementId::Name(format!("{id}-slide").into()),
                Animation::new(SLIDE_PERIOD).repeat(),
                |segment, delta| segment.left(relative(slide_left(delta))),
            )
            .into_any_element(),
    };
    // `w-full bg-muted rounded-full h-2 overflow-hidden`.
    div()
        .id(id)
        .debug_selector(move || id.to_string())
        .relative()
        .w_full()
        .h(ds(BAR_HEIGHT))
        .rounded_full()
        .overflow_hidden()
        .bg(theme.muted)
        .child(fill)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_bar_indeterminate_has_no_width_percent() {
        assert_eq!(fill_fraction(None), None, "the slide has no percent width");
        assert_eq!(fill_fraction(Some(50)), Some(0.5));
        assert_eq!(fill_fraction(Some(0)), Some(0.));
        assert_eq!(fill_fraction(Some(250)), Some(1.), "clamped to the track");
    }

    #[test]
    fn slide_follows_the_keyframes() {
        let close = |a: f32, b: f32| (a - b).abs() < 1e-4;
        assert!(close(slide_left(0.), -1.1 * SLIDE_WIDTH));
        assert!(close(slide_left(0.5), 0.7 * SLIDE_WIDTH));
        assert!(close(slide_left(1.), 2.5 * SLIDE_WIDTH));
    }
}
