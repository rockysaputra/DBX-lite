//! UI scale and the zoom shortcuts (P2.8 Task 3, Ruling R1).
//!
//! Tauri zooms the whole webview (`App.vue:1158-1176`, `getCurrentWebview().setZoom(scale)`).
//! GPUI has no window zoom; its documented equivalent is the window rem
//! (`Window::set_rem_size`). At scale `s` the rem is `16 * s` px, and every design size is written
//! with [`ds`](super::metrics::ds), so it follows.
//!
//! - [`apply_ui_scale`] sets the rem (through the component theme's `font_size`, which the root
//!   view copies into the window every frame) and tells the views that cache measured widths
//!   ([`UiScaleApplied`], Vue's `dbx:ui-scale-applied` event: the grid, the result toolbar and the
//!   condition editor listen).
//! - [`request_ui_scale`] is `createUiScaleApplyQueue` (`lib/app/uiScaleApplyQueue.ts`): requests
//!   made while one is pending replace each other, and the scale that is already applied is not
//!   applied again.
//! - `zoomInUi` / `zoomOutUi` / `resetUiZoom` (`App.vue:1180-1196`, bound at `App.vue:3234-3252`)
//!   change `uiScale` by +-0.1 or back to 1 through the store clamp, save at once (Ruling R3, not
//!   through the settings draft) and toast the percent for 1.5 s. They only fire for a "global UI
//!   zoom target" (`isGlobalUiZoomTarget`, `App.vue:1233`): not while a text input has the focus,
//!   except the SQL editor.
//! - The stored scale is applied when the workspace starts ([`apply_stored`], `App.vue:3407`).

use std::time::Duration;

use gpui_kit::{px, App, Global, Window};
use serde_json::json;

use super::shortcuts::CurrentWorkspace;
use crate::settings::editor::{normalize_ui_scale, EditorSettingsView};
use crate::shortcuts::actions::{ResetUiZoom, ZoomInUi, ZoomOutUi};
use crate::theme::UiScale;

/// The window rem at scale 1 (P2.2 Ruling R1).
pub use crate::theme::BASE_REM;
/// `zoomInUi` / `zoomOutUi` step (`App.vue:1180`).
pub const ZOOM_STEP: f32 = 0.1;
/// `toast(..., 1500)` (`App.vue:1180`).
pub const ZOOM_TOAST: Duration = Duration::from_millis(1500);

/// `setGlobalUiScale(current + delta)`: `normalizeEditorSettings({ uiScale })`, i.e. rounded to
/// two decimals and clamped to 0.7..=2.
pub fn zoom_step(current: f32, delta: f32) -> f32 {
    let mut stored = serde_json::Map::new();
    stored.insert("uiScale".into(), json!(f64::from(current) + f64::from(delta)));
    normalize_ui_scale(&stored) as f32
}

/// `Math.round(scale * 100)%`, the toast and the select label.
pub fn percent_label(scale: f32) -> String {
    format!("{}%", (f64::from(scale) * 100.).round() as i64)
}

/// The window rem at `scale`.
pub fn rem_for_scale(scale: f32) -> f32 {
    BASE_REM * scale
}

/// The scale applied to the window now (1 before the first [`apply_ui_scale`]).
pub fn current(cx: &App) -> f32 {
    crate::theme::ui_scale(cx)
}

/// Set after every [`apply_ui_scale`]: observers re-measure what they cached
/// (`dbx:ui-scale-applied`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UiScaleApplied {
    pub scale: f32,
    pub revision: u64,
}

impl Global for UiScaleApplied {}

/// Sets the window rem to `16 * scale` and notifies the width-caching views.
pub fn apply_ui_scale(scale: f32, window: &mut Window, cx: &mut App) {
    cx.set_global(UiScale(scale));
    // The theme overlay carries the rem (`Theme::font_size`, copied into the window every frame by
    // the root view) and the editor text size.
    crate::theme::apply_current(window, cx);
    window.set_rem_size(px(rem_for_scale(scale)));
    let revision = cx.try_global::<UiScaleApplied>().map_or(0, |applied| applied.revision) + 1;
    cx.set_global(UiScaleApplied { scale, revision });
    cx.refresh_windows();
}

/// `applyUiScale(settingsStore.editorSettings.uiScale)` at start (`App.vue:3407`).
pub fn apply_stored(window: &mut Window, cx: &mut App) {
    let scale = cx.try_global::<EditorSettingsView>().map_or(1., EditorSettingsView::ui_scale);
    apply_ui_scale(scale, window, cx);
    cx.default_global::<UiScaleQueue>().last_applied = Some(scale);
    // `applyUiFontFamily(uiFontFamilyPreview || settingsStore.editorSettings.uiFontFamily)`.
    crate::theme::apply_ui_font(window, cx);
}

/// `watch([() => settingsStore.editorSettings.uiFontFamily, uiFontFamilyPreview], ...)`
/// (`App.vue:1290`): a changed stored font re-applies on the next turn.
fn refresh_ui_font(cx: &mut App) {
    let Some(window) = cx.try_global::<CurrentWorkspace>().map(|current| current.1) else { return };
    cx.defer(move |cx| {
        let _ = window.update(cx, |_, window, cx| crate::theme::apply_ui_font(window, cx));
    });
}

/// `createUiScaleApplyQueue`: the newest request wins, a scale equal to the last applied one is
/// skipped, and one flush runs per turn of the event loop.
#[derive(Default)]
pub struct UiScaleQueue {
    queued: Option<f32>,
    scheduled: bool,
    last_applied: Option<f32>,
    applies: usize,
}

impl Global for UiScaleQueue {}

impl UiScaleQueue {
    /// How many scales were applied through the queue (a test hook).
    pub fn applies(cx: &App) -> usize {
        cx.try_global::<UiScaleQueue>().map_or(0, |queue| queue.applies)
    }
}

/// `uiScaleApplyQueue.request(scale)`.
pub fn request_ui_scale(scale: f32, cx: &mut App) {
    let queue = cx.default_global::<UiScaleQueue>();
    queue.queued = Some(scale);
    if queue.scheduled {
        return;
    }
    queue.scheduled = true;
    cx.defer(flush);
}

fn flush(cx: &mut App) {
    let queue = cx.default_global::<UiScaleQueue>();
    queue.scheduled = false;
    let Some(scale) = queue.queued.take() else { return };
    if queue.last_applied == Some(scale) {
        return;
    }
    let Some(window) = cx.try_global::<CurrentWorkspace>().map(|current| current.1) else { return };
    let applied = window.update(cx, |_, window, cx| apply_ui_scale(scale, window, cx)).is_ok();
    if applied {
        let queue = cx.default_global::<UiScaleQueue>();
        queue.last_applied = Some(scale);
        queue.applies += 1;
    }
}

/// `isGlobalUiZoomTarget` (`App.vue:1233`) over the key contexts of the focused element: the SQL
/// editor (and the editors Vue lists beside it) is a target; any other text input is not.
pub fn is_global_zoom_target(has_context: &dyn Fn(&str) -> bool) -> bool {
    has_context("SqlEditor") || !has_context("Input")
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Zoom {
    In,
    Out,
    Reset,
}

/// The shortcuts' side: `zoomInUi`, `zoomOutUi`, `resetUiZoom`.
fn zoom(kind: Zoom, window: &mut Window, cx: &mut App) {
    let stack = window.context_stack();
    if !is_global_zoom_target(&|key| stack.iter().any(|context| context.contains(key))) {
        return;
    }
    let configured = cx.try_global::<EditorSettingsView>().and_then(|view| view.shortcut("zoomInUi"));
    // The numpad alias is bound to `cmd-+`, which `Shift+Cmd+=` also produces; Vue only zooms on
    // it when the configured shortcut itself has Shift (`isZoomInShortcut`).
    if kind == Zoom::In
        && window.modifiers().shift
        && !configured.as_deref().is_some_and(|shortcut| shortcut.split('+').any(|part| part == "Shift"))
    {
        return;
    }
    let current = cx.try_global::<EditorSettingsView>().map_or(1., EditorSettingsView::ui_scale);
    let next = match kind {
        Zoom::In => zoom_step(current, ZOOM_STEP),
        Zoom::Out => zoom_step(current, -ZOOM_STEP),
        Zoom::Reset => 1.,
    };
    // `setGlobalUiScale` -> `updateEditorSettings({ uiScale })`: stored and saved at once.
    crate::grid::update_grid_setting("uiScale", json!(next), cx);
    let shown = cx.try_global::<EditorSettingsView>().map_or(next, EditorSettingsView::ui_scale);
    super::title_bar::Toast::show(percent_label(shown).into(), ZOOM_TOAST, cx);
}

fn on_zoom<A: gpui_kit::Action>(cx: &mut App, kind: Zoom) {
    cx.on_action(move |_: &A, cx| {
        let Some(window) = cx.try_global::<CurrentWorkspace>().map(|current| current.1) else { return };
        cx.defer(move |cx| {
            let _ = window.update(cx, |_, window, cx| zoom(kind, window, cx));
        });
    });
}

/// Registers the zoom actions and applies `uiScale` whenever the stored value changes
/// (`watch(() => settingsStore.editorSettings.uiScale, applyUiScale)`).
pub fn init(cx: &mut App) {
    on_zoom::<ZoomInUi>(cx, Zoom::In);
    on_zoom::<ZoomOutUi>(cx, Zoom::Out);
    on_zoom::<ResetUiZoom>(cx, Zoom::Reset);
    cx.observe_global::<EditorSettingsView>(|cx| {
        let scale = cx.global::<EditorSettingsView>().ui_scale();
        request_ui_scale(scale, cx);
        refresh_ui_font(cx);
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use gpui_kit::prelude::*;
    use gpui_kit::{size, Entity, TestAppContext, VisualTestContext};
    use serde_json::json;

    use super::*;
    use crate::app_paths::AppPaths;
    use crate::i18n::{I18n, Locale};
    use crate::services::{self, Services};
    use crate::settings::SettingsStore;
    use crate::workspace::title_bar::Toast;
    use crate::workspace::Workspace;

    fn setup(
        cx: &mut TestAppContext,
        dir: &tempfile::TempDir,
        stored: serde_json::Value,
    ) -> (Entity<Workspace>, VisualTestContext) {
        cx.executor().allow_parking();
        let services = services::open(AppPaths::at(dir.path().join("data"))).expect("services");
        services::runtime().unwrap().block_on(services.storage.save_editor_settings(&stored)).unwrap();
        let rt = services::runtime().unwrap();
        let settings = SettingsStore::open(services.storage.clone(), rt).expect("settings");
        let editor_settings = EditorSettingsView::load(&services.storage, rt);
        cx.update(|cx| {
            gpui_kit::component::init(cx);
            crate::editor::init(cx);
            cx.set_global(services);
            cx.set_global(settings);
            cx.set_global(editor_settings);
            cx.set_global(I18n::new(Locale::En));
            crate::workspace::init(cx);
        });
        let slot = Rc::new(RefCell::new(None));
        let out = slot.clone();
        let window = cx.add_window(move |window, cx| {
            let workspace = cx.new(|cx| Workspace::new(window, cx));
            *out.borrow_mut() = Some(workspace.clone());
            gpui_kit::component::Root::new(workspace, window, cx)
        });
        let workspace = slot.borrow_mut().take().expect("workspace view");
        let cx = VisualTestContext::from_window(window.into(), cx);
        cx.simulate_resize(size(gpui_kit::px(1280.), gpui_kit::px(800.)));
        cx.run_until_parked();
        (workspace, cx)
    }

    fn rem(cx: &mut VisualTestContext) -> f32 {
        cx.update(|window, _| f32::from(window.rem_size()))
    }

    fn stored_scale(cx: &mut VisualTestContext) -> f32 {
        cx.update(|_, cx| cx.global::<EditorSettingsView>().ui_scale())
    }

    #[test]
    fn zoom_step_follows_the_store_clamp() {
        let fixture: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/settings-parity.json"))
                .unwrap(),
        )
        .unwrap();
        let zoom_fixture = &fixture["zoom"];
        for case in zoom_fixture["uiZoom"].as_array().unwrap() {
            let current = case["current"].as_f64().unwrap() as f32;
            assert_eq!(zoom_step(current, 0.1), case["zoomIn"].as_f64().unwrap() as f32, "in {case}");
            assert_eq!(zoom_step(current, -0.1), case["zoomOut"].as_f64().unwrap() as f32, "out {case}");
            assert_eq!(percent_label(zoom_step(current, 0.1)), case["toast"].as_str().unwrap(), "toast {case}");
        }
        for chain in zoom_fixture["uiZoomChains"].as_array().unwrap() {
            let mut scale = chain["start"].as_f64().unwrap() as f32;
            let presses = chain["presses"].as_array().unwrap();
            let scales = chain["scales"].as_array().unwrap();
            for (press, expected) in presses.iter().zip(scales) {
                scale = match press.as_str().unwrap() {
                    "in" => zoom_step(scale, 0.1),
                    "out" => zoom_step(scale, -0.1),
                    _ => 1.,
                };
                assert_eq!(scale, expected.as_f64().unwrap() as f32, "chain {chain}");
            }
        }
        assert_eq!(zoom_step(2., 0.1), 2.);
        assert_eq!(zoom_step(0.7, -0.1), 0.7);
    }

    #[test]
    fn zoom_target_rule() {
        let target = |stack: &'static [&'static str]| is_global_zoom_target(&|key| stack.contains(&key));
        assert!(target(&["Workspace", "TabBar"]));
        // A text input is not a target ...
        assert!(!target(&["Workspace", "Input"]));
        // ... except inside the SQL editor.
        assert!(target(&["Workspace", "SqlEditor", "Input"]));
        assert!(!target(&["DataGrid", "Input"]));
    }

    #[gpui_kit::test]
    fn stored_scale_applied_at_start(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (_workspace, mut cx) = setup(cx, &dir, json!({ "uiScale": 1.25 }));
        assert_eq!(rem(&mut cx), 20.);
        assert_eq!(cx.update(|_, cx| current(cx)), 1.25);
        let font_size = cx.update(|_, cx| f32::from(gpui_kit::component::ActiveTheme::theme(cx).font_size));
        assert_eq!(font_size, 20., "the root view copies the theme font size into the window every frame");
        // The radii are design px: the default "large" corners (6 / 6 / 10) at 125 %.
        let theme = cx.update(|_, cx| crate::theme::DbxTheme::get(cx));
        assert_eq!(f32::from(theme.radius_md), 7.5);
        assert_eq!(f32::from(theme.radius_lg), 12.5);
        // `choice_chrome`'s 1 px ring follows the scale too.
        assert_eq!(f32::from(theme.design_px(1.)), 1.25);
        let component_radius = cx.update(|_, cx| f32::from(gpui_kit::component::ActiveTheme::theme(cx).radius));
        assert_eq!(component_radius, 7.5);
    }

    #[gpui_kit::test]
    fn zoom_in_out_reset_save_immediately_and_toast(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (_workspace, mut cx) = setup(cx, &dir, json!({}));
        cx.dispatch_action(ZoomInUi);
        cx.run_until_parked();
        assert_eq!(stored_scale(&mut cx), 1.1);
        assert_eq!(cx.update(|_, cx| Toast::message(cx)).as_deref(), Some("110%"));
        assert_eq!(rem(&mut cx), 16. * 1.1);
        // Saved at once, not through the settings draft: the row is on disk without any Apply.
        let storage = cx.update(|_, cx| cx.global::<Services>().storage.clone());
        let mut saved = 0.;
        for _ in 0..200 {
            let stored = services::runtime().unwrap().block_on(storage.load_editor_settings()).unwrap();
            saved = stored.and_then(|v| v.get("uiScale").and_then(|v| v.as_f64())).unwrap_or(0.);
            if saved == 1.1 {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(saved, 1.1);
        cx.dispatch_action(ZoomOutUi);
        cx.dispatch_action(ZoomOutUi);
        cx.run_until_parked();
        assert_eq!(stored_scale(&mut cx), 0.9);
        assert_eq!(cx.update(|_, cx| Toast::message(cx)).as_deref(), Some("90%"));
        cx.dispatch_action(ResetUiZoom);
        cx.run_until_parked();
        assert_eq!(stored_scale(&mut cx), 1.);
        assert_eq!(cx.update(|_, cx| Toast::message(cx)).as_deref(), Some("100%"));
        // The toast goes away after 1.5 s.
        cx.executor().advance_clock(ZOOM_TOAST + Duration::from_millis(50));
        cx.run_until_parked();
        assert_eq!(cx.update(|_, cx| Toast::message(cx)), None);
    }

    #[gpui_kit::test]
    fn zoom_ignored_in_grid_text_editor(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup(cx, &dir, json!({}));
        // The sidebar search box is a text input outside the SQL editor.
        cx.update(|window, cx| {
            let tree = workspace.read(cx).sidebar_tree().clone();
            tree.update(cx, |tree, cx| tree.focus_search(window, cx));
        });
        cx.run_until_parked();
        cx.dispatch_action(ZoomInUi);
        cx.run_until_parked();
        assert_eq!(stored_scale(&mut cx), 1., "a focused text input keeps the key");
        assert_eq!(cx.update(|_, cx| Toast::message(cx)), None);
    }

    #[gpui_kit::test]
    fn zoom_requests_coalesce(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (_workspace, mut cx) = setup(cx, &dir, json!({}));
        let before = cx.update(|_, cx| UiScaleQueue::applies(cx));
        cx.update(|_, cx| {
            request_ui_scale(1.1, cx);
            request_ui_scale(1.2, cx);
            request_ui_scale(1.3, cx);
        });
        cx.run_until_parked();
        assert_eq!(cx.update(|_, cx| UiScaleQueue::applies(cx)), before + 1, "one apply for three requests");
        assert_eq!(rem(&mut cx), 16. * 1.3);
        // The scale already applied is not applied again.
        cx.update(|_, cx| request_ui_scale(1.3, cx));
        cx.run_until_parked();
        assert_eq!(cx.update(|_, cx| UiScaleQueue::applies(cx)), before + 1);
        // Observers of the width caches were told once.
        let applied = cx.update(|_, cx| *cx.global::<UiScaleApplied>());
        assert_eq!(applied.scale, 1.3);
    }
}
