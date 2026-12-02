//! Cmd / Ctrl + wheel zoom of the SQL editor (P2.8 Task 3): `lib/editor/editorZoom.ts` and the
//! `wheel` handler of `QueryEditor.vue:6627`.
//!
//! The font size follows the wheel live (`applyLiveFontSize`, the editor repaints at once) and is
//! saved 160 ms after the last tick (`createEditorZoomCommitScheduler`), so a long gesture is one
//! write. A gesture that starts without the modifier never zooms, even if the key goes down halfway
//! (`createEditorWheelZoomGestureGuard`, 180 ms of idle ends a gesture).
//!
//! `tests/settings_parity.rs` replays the `zoom.editorZoom` fixture.

use std::time::{Duration, Instant};

/// `EDITOR_MIN_FONT_SIZE`.
pub const EDITOR_MIN_FONT_SIZE: f32 = 10.;
/// `EDITOR_MAX_FONT_SIZE`.
pub const EDITOR_MAX_FONT_SIZE: f32 = 24.;
/// `WHEEL_FONT_ZOOM_SENSITIVITY`.
pub const WHEEL_FONT_ZOOM_SENSITIVITY: f32 = 0.0015;
/// `WHEEL_GESTURE_IDLE_MS`.
pub const WHEEL_GESTURE_IDLE: Duration = Duration::from_millis(180);
/// The commit delay of `createEditorZoomCommitScheduler`.
pub const ZOOM_COMMIT_DELAY: Duration = Duration::from_millis(160);

/// `clampEditorFontSize`: 10..=24, rounded to two decimals (`Number(clamped.toFixed(2))`).
pub fn clamp_editor_font_size(value: f64) -> f64 {
    let clamped = value.clamp(f64::from(EDITOR_MIN_FONT_SIZE), f64::from(EDITOR_MAX_FONT_SIZE));
    // `toFixed(2)` rounds half away from zero on the decimal expansion; `round` on x100 agrees
    // for the values the wheel produces.
    (clamped * 100.).round() / 100.
}

/// `fontSizeFromWheelDelta`: `clamp(current * exp(-deltaY * 0.0015))`. `delta_y` is the DOM
/// `deltaY` (positive scrolls down).
pub fn font_size_from_wheel_delta(current: f64, delta_y: f64) -> f64 {
    clamp_editor_font_size(current * (-delta_y * f64::from(WHEEL_FONT_ZOOM_SENSITIVITY)).exp())
}

/// `fontSizeFromGestureScale`.
pub fn font_size_from_gesture_scale(start: f64, scale: f64) -> f64 {
    clamp_editor_font_size(start * scale)
}

/// The DOM `deltaY` of a GPUI scroll delta: GPUI follows AppKit (`scrollingDeltaY` is positive when
/// the content moves down), the DOM the other way round.
pub fn dom_delta_y(gpui_delta_y: f32) -> f64 {
    -f64::from(gpui_delta_y)
}

/// `createEditorWheelZoomGestureGuard`.
#[derive(Debug, Default)]
pub struct WheelZoomGuard {
    last_event: Option<Instant>,
    started_with_modifier: bool,
}

impl WheelZoomGuard {
    /// Whether a wheel tick at `now` zooms: its gesture started with the modifier and it has it.
    pub fn accepts(&mut self, has_modifier: bool, now: Instant) -> bool {
        let new_gesture = match self.last_event {
            None => true,
            Some(last) => now < last || now.duration_since(last) > WHEEL_GESTURE_IDLE,
        };
        if new_gesture {
            self.started_with_modifier = has_modifier;
        }
        self.last_event = Some(now);
        self.started_with_modifier && has_modifier
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

/// What `createEditorZoomCommitScheduler` keeps between ticks: the size waiting to be saved and a
/// generation that identifies the timer that may commit it.
#[derive(Debug, Default)]
pub struct ZoomCommit {
    pending: Option<f64>,
    generation: u64,
}

impl ZoomCommit {
    /// `schedule(fontSize)`: the size to save and the generation of the timer to start (an older
    /// timer finds a newer generation and does nothing).
    pub fn schedule(&mut self, font_size: f64) -> u64 {
        self.pending = Some(clamp_editor_font_size(font_size));
        self.generation += 1;
        self.generation
    }

    /// The timer of `generation` fired: the size to commit, if it is still the latest.
    pub fn fire(&mut self, generation: u64) -> Option<f64> {
        if generation != self.generation {
            return None;
        }
        self.pending.take()
    }

    /// `hasPendingCommit()`.
    pub fn has_pending(&self) -> bool {
        self.pending.is_some()
    }

    /// `flush(fontSize)`: commits now (the gesture ended, or the editor goes away).
    pub fn flush(&mut self) -> Option<f64> {
        self.generation += 1;
        self.pending.take()
    }
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::*;

    fn fixture() -> Value {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/settings-parity.json");
        serde_json::from_str::<Value>(&std::fs::read_to_string(path).unwrap()).unwrap()["zoom"]["editorZoom"].clone()
    }

    #[test]
    fn editor_wheel_zoom_clamps_and_debounces() {
        let zoom = fixture();
        assert_eq!(zoom["min"].as_f64().unwrap(), f64::from(EDITOR_MIN_FONT_SIZE));
        assert_eq!(zoom["max"].as_f64().unwrap(), f64::from(EDITOR_MAX_FONT_SIZE));
        for case in zoom["clamp"].as_array().unwrap() {
            assert_eq!(
                clamp_editor_font_size(case["value"].as_f64().unwrap()),
                case["result"].as_f64().unwrap(),
                "clamp {case}"
            );
        }
        for case in zoom["wheel"].as_array().unwrap() {
            let got = font_size_from_wheel_delta(case["current"].as_f64().unwrap(), case["deltaY"].as_f64().unwrap());
            assert!((got - case["result"].as_f64().unwrap()).abs() < 1e-9, "wheel {case}: {got}");
        }
        for case in zoom["gesture"].as_array().unwrap() {
            let got = font_size_from_gesture_scale(case["start"].as_f64().unwrap(), case["scale"].as_f64().unwrap());
            assert!((got - case["result"].as_f64().unwrap()).abs() < 1e-9, "gesture {case}: {got}");
        }
        // The commit waits for the last tick: only the newest timer commits, with the clamped size.
        let mut commit = ZoomCommit::default();
        let first = commit.schedule(14.);
        let second = commit.schedule(99.);
        assert!(commit.has_pending());
        assert_eq!(commit.fire(first), None, "an older timer does nothing");
        assert_eq!(commit.fire(second), Some(f64::from(EDITOR_MAX_FONT_SIZE)));
        assert!(!commit.has_pending());
        assert_eq!(ZOOM_COMMIT_DELAY, Duration::from_millis(160));
        // A flush commits at once and cancels the timer.
        let timer = commit.schedule(12.);
        assert_eq!(commit.flush(), Some(12.));
        assert_eq!(commit.fire(timer), None);
        // A wheel tick shrinks on scroll down and grows on scroll up, within bounds.
        assert!(font_size_from_wheel_delta(13., 100.) < 13.);
        assert!(font_size_from_wheel_delta(13., -100.) > 13.);
        assert_eq!(font_size_from_wheel_delta(24., -1000.), 24.);
        assert_eq!(font_size_from_wheel_delta(10., 1000.), 10.);
        assert_eq!(dom_delta_y(5.), -5.);
    }

    #[test]
    fn wheel_gesture_guard_follows_vue() {
        let start = Instant::now();
        let ms = |n: u64| start + Duration::from_millis(n);
        let mut guard = WheelZoomGuard::default();
        // A gesture that starts with the modifier zooms while it is held.
        assert!(guard.accepts(true, ms(0)));
        assert!(guard.accepts(true, ms(50)));
        // Releasing the key mid-gesture stops it; pressing it again within the gesture resumes it.
        assert!(!guard.accepts(false, ms(100)));
        assert!(guard.accepts(true, ms(120)));
        // After 180 ms of idle a new gesture decides again: without the modifier it never zooms ...
        assert!(!guard.accepts(false, ms(400)));
        // ... even if the key goes down halfway.
        assert!(!guard.accepts(true, ms(450)));
        // Idle again, and a gesture with the modifier works.
        assert!(guard.accepts(true, ms(700)));
        guard.reset();
        assert!(!guard.accepts(false, ms(710)));
    }
}
