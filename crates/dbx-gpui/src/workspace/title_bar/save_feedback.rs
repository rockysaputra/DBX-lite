//! The SQL Library toolbar icon's save feedback (Ruling R7, `AppToolbar.vue:85-118`, `:652-655`).
//!
//! After a save the icon's bookmark morphs into a check in 180 ms, holds for the rest of 850 ms
//! (`text-primary` while active), then morphs back in 180 ms. Vue animates the SVG path
//! `M10 2 L10 10 L13 7 L16 10 L16 2` (bookmark) into `M9 9.5 L9 9.5 L11 11.5 L15 7.5 L15 7.5` (check)
//! with `calcMode="spline" keySplines="0.22 1 0.36 1"`. GPUI cannot animate an SVG `d`, so the icon
//! is the book outline (`icons/brand/sql-library-book.svg`) plus one stroked 5-point polyline whose
//! points are interpolated here. Reduced motion jumps to the end shape ([`crate::platform::reduce_motion`]).
//!
//! The flying ghost from the dialog's confirm button (`App.vue:1551-1590`) is not ported.

use std::time::Duration;

/// `dur="180ms"` of both `<animate>` elements.
pub const MORPH_MS: u64 = 180;
/// `setTimeout(.., 850)`: the check stays until the feedback flag clears.
pub const ACTIVE_MS: u64 = 850;
/// The animation is over this long after the save (hold, then the morph back).
pub const TOTAL_MS: u64 = ACTIVE_MS + MORPH_MS;

/// `SQL_LIBRARY_BOOKMARK_PATH`, in the 24-unit viewBox.
pub const BOOKMARK: [(f32, f32); 5] = [(10., 2.), (10., 10.), (13., 7.), (16., 10.), (16., 2.)];
/// `SQL_LIBRARY_CHECK_PATH`.
pub const CHECK: [(f32, f32); 5] = [(9., 9.5), (9., 9.5), (11., 11.5), (15., 7.5), (15., 7.5)];

/// `keySplines="0.22 1 0.36 1"`: the unit cubic Bezier easing at progress `x`.
pub fn ease(x: f32) -> f32 {
    let x = x.clamp(0., 1.);
    let (x1, y1, x2, y2) = (0.22_f32, 1.0_f32, 0.36_f32, 1.0_f32);
    let sample = |t: f32, a: f32, b: f32| 3. * (1. - t).powi(2) * t * a + 3. * (1. - t) * t * t * b + t.powi(3);
    // Solve sample_x(t) = x by bisection.
    let (mut low, mut high) = (0.0_f32, 1.0_f32);
    for _ in 0..32 {
        let mid = (low + high) / 2.;
        if sample(mid, x1, x2) < x {
            low = mid;
        } else {
            high = mid;
        }
    }
    sample((low + high) / 2., y1, y2)
}

/// Where the icon's polyline is, `elapsed` after the save.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Phase {
    /// Before a save and after the animation: the bookmark.
    Bookmark,
    /// Morphing to the check; the eased progress.
    ToCheck(f32),
    Check,
    /// Morphing back; the eased progress.
    ToBookmark(f32),
}

/// The phase at `elapsed` (`reduced`: no in-between shapes, `prefers-reduced-motion`).
pub fn phase_at(elapsed: Duration, reduced: bool) -> Phase {
    let ms = elapsed.as_millis() as u64;
    if reduced {
        return if ms < ACTIVE_MS { Phase::Check } else { Phase::Bookmark };
    }
    if ms < MORPH_MS {
        Phase::ToCheck(ease(ms as f32 / MORPH_MS as f32))
    } else if ms < ACTIVE_MS {
        Phase::Check
    } else if ms < TOTAL_MS {
        Phase::ToBookmark(ease((ms - ACTIVE_MS) as f32 / MORPH_MS as f32))
    } else {
        Phase::Bookmark
    }
}

/// `sqlLibrarySaveFeedbackActive`: the icon is `text-primary` for [`ACTIVE_MS`].
pub fn is_active(elapsed: Duration) -> bool {
    (elapsed.as_millis() as u64) < ACTIVE_MS
}

/// The animation still needs frames.
pub fn is_running(elapsed: Duration) -> bool {
    (elapsed.as_millis() as u64) < TOTAL_MS
}

fn lerp(from: [(f32, f32); 5], to: [(f32, f32); 5], t: f32) -> [(f32, f32); 5] {
    let mut out = from;
    for (slot, (a, b)) in out.iter_mut().zip(from.iter().zip(to.iter())) {
        *slot = (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t);
    }
    out
}

/// The polyline's points for `phase`.
pub fn points(phase: Phase) -> [(f32, f32); 5] {
    match phase {
        Phase::Bookmark => BOOKMARK,
        Phase::Check => CHECK,
        Phase::ToCheck(t) => lerp(BOOKMARK, CHECK, t),
        Phase::ToBookmark(t) => lerp(CHECK, BOOKMARK, t),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn save_feedback_morph_timing_180_850_180() {
        assert!(matches!(phase_at(ms(0), false), Phase::ToCheck(t) if t < 1e-3));
        assert!(matches!(phase_at(ms(90), false), Phase::ToCheck(t) if t > 0. && t < 1.));
        assert_eq!(phase_at(ms(180), false), Phase::Check);
        assert_eq!(phase_at(ms(849), false), Phase::Check);
        assert!(matches!(phase_at(ms(850), false), Phase::ToBookmark(t) if t < 1e-3));
        assert!(matches!(phase_at(ms(940), false), Phase::ToBookmark(t) if t > 0. && t < 1.));
        assert_eq!(phase_at(ms(1030), false), Phase::Bookmark);
        assert!(is_active(ms(849)) && !is_active(ms(850)));
        assert!(is_running(ms(1029)) && !is_running(ms(1030)));
        assert_eq!(points(Phase::ToCheck(0.)), BOOKMARK);
        assert_eq!(points(Phase::Check), CHECK);
    }

    #[test]
    fn reduced_motion_skips_animation() {
        assert_eq!(phase_at(ms(0), true), Phase::Check);
        assert_eq!(phase_at(ms(400), true), Phase::Check);
        assert_eq!(phase_at(ms(850), true), Phase::Bookmark);
        assert!(!is_running(ms(1030)));
    }

    #[test]
    fn easing_is_monotonic_and_fast_at_the_start() {
        assert!((ease(0.) - 0.).abs() < 1e-3 && (ease(1.) - 1.).abs() < 1e-3);
        assert!(ease(0.25) > 0.6, "the spline (0.22 1 0.36 1) rises quickly");
        let mut previous = 0.;
        for step in 0..=20 {
            let value = ease(step as f32 / 20.);
            assert!(value + 1e-4 >= previous);
            previous = value;
        }
    }
}
