//! The ReJSON body of the Redis value viewer (P5.3 Task 3, `RedisValueViewer.vue:2950-2968`): the Raw / Decoded
//! chip, the word-wrap switch, the JSON editor and the Discard / Save footer, with `saveJson` and `discardRedisJsonEdit`
//! (`:1654-1676`).
//!
//! ReJSON is uncapped (`RedisValueData::Json { value }` is the whole `JSON.GET` document), so its formatted
//! baselines and every Raw / Decoded conversion are built on the background executor under a generation
//! (`baseline_gen`, rule 3), and the pane shows `common.loading` until they land. `has_draft` is false meanwhile.

use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use dbx_app::redis::{RedisValue, RedisValueData};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    div, prelude::*, AnyElement, AnyView, AnyWindowHandle, App, ClickEvent, Context, Entity, MouseButton,
    MouseDownEvent, SharedString, Subscription, WeakEntity, Window,
};

use super::backend::{KeyRef, RedisValueBackend};
use super::find::{FindHost, FindSession, SearchText};
use super::json_draft::{
    convert_json_draft_across_mode, json_draft_baseline, json_draft_for_save, json_draft_pair, normalize_json_draft,
};
use super::prefs::{read_prefs, remember_json_mode, remember_word_wrap, update_store};
use super::refresh::PauseInputs;
use super::string_pane::{footer, pill, row, wrap_switch};
use super::viewer::{RedisValueViewer, ValueBodyView, ValueViewerEvent};
use crate::i18n::t;
use crate::theme::{with_opacity, DbxTheme};
use crate::widgets::json_editor::{JsonEditor, JsonEditorEvent, JsonEditorOptions, Presentation, TextMode};
use crate::widgets::value_view::JsonTextMode;
use crate::workspace::metrics::ds;

const ERROR_TOAST_MS: u64 = 3_000;

/// What the background builds for a load or a mode switch.
struct Built {
    raw_baseline: String,
    display_baseline: String,
    draft: String,
}

enum Rebuild {
    /// A loaded document: both baselines from its text, the draft is the display baseline.
    Load { value: Arc<RedisValue>, decoded: bool },
    /// The Raw / Decoded switch: the baselines again, the draft converted.
    Mode { raw_baseline: String, draft: String, decoded: bool },
}

impl Rebuild {
    fn run(self) -> Built {
        match self {
            Rebuild::Load { value, decoded } => {
                let RedisValueData::Json { value: text } = &value.data else {
                    return Built {
                        raw_baseline: String::new(),
                        display_baseline: String::new(),
                        draft: String::new(),
                    };
                };
                let (raw_baseline, display) = json_draft_pair(text, decoded);
                Built { raw_baseline, draft: display.clone(), display_baseline: display }
            }
            Rebuild::Mode { raw_baseline, draft, decoded } => Built {
                display_baseline: json_draft_baseline(&raw_baseline, decoded),
                draft: convert_json_draft_across_mode(&draft, &raw_baseline, decoded),
                raw_baseline,
            },
        }
    }
}

pub struct JsonPane {
    viewer: WeakEntity<RedisValueViewer>,
    backend: Rc<dyn RedisValueBackend>,
    key: KeyRef,
    /// The document the baselines were last built from.
    value: Option<Arc<RedisValue>>,
    word_wrap: bool,
    json_mode: JsonTextMode,
    /// `redisJsonRawBaseline` and `redisJsonDraftBaseline`.
    raw_baseline: String,
    display_baseline: String,
    /// True until the first baselines land, and while a conversion runs.
    loading: bool,
    baseline_gen: u64,
    saving: bool,
    /// `redisJsonValueChanged`, kept current by [`Self::recompute_dirty`].
    changed: bool,
    /// A Raw / Decoded switch of a dirty draft is converting on the background executor. Vue's switch is
    /// synchronous, so the draft never reads as clean: this keeps `has_draft` true until the conversion lands.
    draft_in_flight: bool,
    /// A mode chosen while that conversion ran; applied to its result.
    pending_mode: Option<JsonTextMode>,
    editor: Entity<JsonEditor>,
    find: FindSession,
    _subscriptions: Vec<Subscription>,
}

impl JsonPane {
    pub fn new(
        viewer: WeakEntity<RedisValueViewer>,
        backend: Rc<dyn RedisValueBackend>,
        key: KeyRef,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let prefs = read_prefs(cx);
        let options = Self::options(prefs.word_wrap, false);
        let editor = cx.new(|cx| JsonEditor::new(options, window, cx));
        let subscriptions =
            vec![cx.subscribe_in(&editor, window, |this, _, event: &JsonEditorEvent, window, cx| match event {
                JsonEditorEvent::Changed => this.editor_changed(window, cx),
                JsonEditorEvent::Save => this.save(window, cx),
            })];
        JsonPane {
            viewer,
            backend,
            key,
            value: None,
            word_wrap: prefs.word_wrap,
            json_mode: prefs.json_mode,
            raw_baseline: String::new(),
            display_baseline: String::new(),
            loading: true,
            baseline_gen: 0,
            saving: false,
            changed: false,
            draft_in_flight: false,
            pending_mode: None,
            editor,
            find: FindSession::default(),
            _subscriptions: subscriptions,
        }
    }

    fn options(word_wrap: bool, saving: bool) -> JsonEditorOptions {
        JsonEditorOptions {
            mode: TextMode::Json,
            read_only: saving,
            save_disabled: saving,
            word_wrap,
            line_numbers: true,
            presentation: Presentation::Editor,
            builtin_find: false,
        }
    }

    // ------------------------------------------------------------------------------------------- reads

    pub fn is_loading(&self) -> bool {
        self.loading
    }

    pub fn is_saving(&self) -> bool {
        self.saving
    }

    pub fn word_wrap(&self) -> bool {
        self.word_wrap
    }

    pub fn json_mode(&self) -> JsonTextMode {
        self.json_mode
    }

    pub fn raw_baseline(&self) -> &str {
        &self.raw_baseline
    }

    pub fn display_baseline(&self) -> &str {
        &self.display_baseline
    }

    pub fn editor(&self) -> &Entity<JsonEditor> {
        &self.editor
    }

    pub fn text(&self, cx: &App) -> String {
        self.editor.read(cx).text(cx)
    }

    /// `redisJsonValueChanged`; also the draft rule 5 reads. A load still building its baselines is no draft, but a
    /// dirty draft that a mode switch is converting stays one.
    pub fn value_changed(&self) -> bool {
        (self.changed && !self.loading) || self.draft_in_flight
    }

    fn recompute_dirty(&mut self, cx: &App) {
        self.changed = !self.loading && *self.editor.read(cx).input().read(cx).text() != self.display_baseline.as_str();
    }

    // ------------------------------------------------------------------------------ viewer plumbing

    fn toast(&self, text: impl Into<SharedString>, ms: u64, cx: &mut Context<Self>) {
        let (viewer, text) = (self.viewer.clone(), text.into());
        cx.defer(move |cx| {
            let _ = viewer.update(cx, |_, cx| cx.emit(ValueViewerEvent::Toast(text, ms)));
        });
    }

    // ------------------------------------------------------------------------------------------ rebuild

    fn rebuild(&mut self, job: Rebuild, window: &mut Window, cx: &mut Context<Self>) {
        // The draft survives a mode switch, so it stays a draft meanwhile; a load replaces it by design.
        self.draft_in_flight = matches!(job, Rebuild::Mode { .. }) && self.value_changed();
        self.baseline_gen += 1;
        self.loading = true;
        self.changed = false;
        let generation = self.baseline_gen;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let built = cx.background_executor().spawn(async move { job.run() }).await;
            let _ = this.update_in(cx, |this, window, cx| this.apply_built(generation, built, window, cx));
        })
        .detach();
    }

    fn apply_built(&mut self, generation: u64, built: Built, window: &mut Window, cx: &mut Context<Self>) {
        // A newer load or switch makes this result stale (rule 1).
        if generation != self.baseline_gen {
            return;
        }
        self.raw_baseline = built.raw_baseline;
        self.display_baseline = built.display_baseline;
        self.loading = false;
        self.draft_in_flight = false;
        let options = Self::options(self.word_wrap, self.saving);
        self.editor.update(cx, |editor, cx| {
            editor.set_options(options, window, cx);
            editor.set_text(&built.draft, window, cx);
        });
        self.recompute_dirty(cx);
        self.find_refresh(window, cx);
        cx.notify();
        // A switch chosen while this one converted: run it on the result.
        if let Some(mode) = self.pending_mode.take() {
            self.set_json_mode(mode, window, cx);
        }
    }

    /// A loaded document (`RVV:1584-1592`): the baselines and the draft are rebuilt.
    pub fn apply_value(&mut self, value: &Arc<RedisValue>, window: &mut Window, cx: &mut Context<Self>) {
        if !matches!(value.data, RedisValueData::Json { .. }) {
            return;
        }
        // A dirty mode switch is still converting the draft: the viewer's draft gates hold the loads back, and one
        // that gets here anyway must not replace the draft (the same-mode check below would not catch it).
        if self.draft_in_flight {
            return;
        }
        // An applied load closes the find bar (`resetValueSearch`, `RVV:1556`).
        self.close_find(cx);
        // A poll that brings the same document keeps the editor: no rebuild, no loading flash on every tick.
        let same = |old: &Arc<RedisValue>| match (&old.data, &value.data) {
            (RedisValueData::Json { value: a }, RedisValueData::Json { value: b }) => a == b,
            _ => false,
        };
        if !self.loading && self.value.as_ref().is_some_and(same) {
            self.value = Some(value.clone());
            return;
        }
        let decoded = self.json_mode == JsonTextMode::Decoded;
        self.value = Some(value.clone());
        self.rebuild(Rebuild::Load { value: value.clone(), decoded }, window, cx);
    }

    // ------------------------------------------------------------------------------------- the setters

    /// `setRedisJsonUnicodeMode`: the draft is converted through the mode, not reset.
    pub fn set_json_mode(&mut self, mode: JsonTextMode, window: &mut Window, cx: &mut Context<Self>) {
        update_store(cx, |store| remember_json_mode(store, mode));
        if self.loading && self.draft_in_flight {
            // The draft is converting for the previous mode: convert its result once it lands.
            self.pending_mode = Some(mode);
            return;
        }
        if self.loading {
            // The load that is building decided its baselines from the old mode: start it again.
            self.json_mode = mode;
            if let Some(value) = self.value.clone() {
                self.apply_value(&value, window, cx);
            }
            return;
        }
        let draft = self.text(cx);
        self.json_mode = mode;
        let job =
            Rebuild::Mode { raw_baseline: self.raw_baseline.clone(), draft, decoded: mode == JsonTextMode::Decoded };
        self.rebuild(job, window, cx);
    }

    pub fn set_word_wrap(&mut self, wrap: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.word_wrap = wrap;
        update_store(cx, |store| remember_word_wrap(store, wrap));
        let options = Self::options(wrap, self.saving);
        self.editor.update(cx, |editor, cx| editor.set_options(options, window, cx));
        cx.notify();
    }

    /// `discardRedisJsonEdit`.
    pub fn discard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // The footer shows while a mode switch converts the draft; there is nothing to reset until it lands.
        if self.loading {
            return;
        }
        let baseline = self.display_baseline.clone();
        self.editor.update(cx, |editor, cx| editor.set_text(&baseline, window, cx));
        self.recompute_dirty(cx);
        self.find_refresh(window, cx);
        cx.notify();
    }

    /// Puts `text` into the draft as typing would (a test seam and the paste target).
    pub fn set_draft_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.loading {
            return;
        }
        self.editor.update(cx, |editor, cx| editor.set_text(text, window, cx));
        self.editor_changed(window, cx);
    }

    fn editor_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.loading {
            return;
        }
        self.recompute_dirty(cx);
        cx.notify();
        self.find_refresh(window, cx);
    }

    // -------------------------------------------------------------------------------------------- save

    /// `saveJson` (`RVV:1657-1672`): an invalid draft toasts `redis.jsonFormatError` and writes nothing; else
    /// `JSON.SET` with the compact text, then a foreground reload.
    pub fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.loading || self.saving {
            return;
        }
        self.recompute_dirty(cx);
        if !self.changed {
            return;
        }
        let decoded = self.json_mode == JsonTextMode::Decoded;
        let raw = json_draft_for_save(&self.raw_baseline, &self.text(cx), decoded);
        let Some(compact) = normalize_json_draft(&raw) else {
            let message = t(cx, "redis.jsonFormatError");
            self.toast(message, ERROR_TOAST_MS, cx);
            return;
        };
        self.saving = true;
        // The reload after a Save always rebuilds the draft, even when the server's text equals the old one (a
        // whitespace-only edit compacts to the stored text).
        self.value = None;
        let options = Self::options(self.word_wrap, true);
        self.editor.update(cx, |editor, cx| editor.set_options(options, window, cx));
        cx.notify();
        let write = self.backend.json_set(self.key.clone(), compact);
        let viewer = self.viewer.clone();
        cx.spawn_in(window, async move |this, cx| {
            let written = write.await;
            let reloaded = match &written {
                Ok(()) => Some(RedisValueViewer::reload_foreground(&viewer, cx).await),
                Err(_) => None,
            };
            let _ = this.update_in(cx, |this, window, cx| {
                this.saving = false;
                if let (Err(message), None) = (&written, &reloaded) {
                    // A backend error keeps the draft and shows the message.
                    this.toast(message.clone(), ERROR_TOAST_MS, cx);
                }
                let options = Self::options(this.word_wrap, false);
                this.editor.update(cx, |editor, cx| editor.set_options(options, window, cx));
                cx.notify();
            });
        })
        .detach();
    }
}

// -------------------------------------------------------------------------------------------------- find

impl FindHost for JsonPane {
    fn session(&self) -> &FindSession {
        &self.find
    }

    fn session_mut(&mut self) -> &mut FindSession {
        &mut self.find
    }

    fn find_supported(&self) -> bool {
        true
    }

    /// `contentSearchText` for ReJSON: the draft (`RVV:748`).
    fn find_text(&self, cx: &App) -> Option<SearchText> {
        (!self.loading).then(|| SearchText::Owned(self.text(cx)))
    }

    fn find_select(&mut self, range: Range<usize>, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.loading {
            return false;
        }
        self.editor.update(cx, |editor, cx| editor.select_range(range, false, window, cx))
    }
}

// --------------------------------------------------------------------------------------------- the body

/// The `ValueBodyView` of a ReJSON key.
pub struct JsonBody {
    pane: Entity<JsonPane>,
    window: AnyWindowHandle,
}

impl JsonBody {
    pub fn build(
        viewer: WeakEntity<RedisValueViewer>,
        backend: Rc<dyn RedisValueBackend>,
        key: KeyRef,
        value: &Arc<RedisValue>,
        window: &mut Window,
        cx: &mut App,
    ) -> Rc<dyn ValueBodyView> {
        let pane = cx.new(|cx| JsonPane::new(viewer, backend, key, window, cx));
        pane.update(cx, |pane, cx| pane.apply_value(value, window, cx));
        Rc::new(JsonBody { pane, window: window.window_handle() })
    }

    pub fn pane(&self) -> &Entity<JsonPane> {
        &self.pane
    }
}

impl ValueBodyView for JsonBody {
    fn view(&self) -> AnyView {
        self.pane.clone().into()
    }

    fn on_loaded(&self, value: &Arc<RedisValue>, cx: &mut App) {
        let (pane, value, window) = (self.pane.clone(), value.clone(), self.window);
        cx.defer(move |cx| {
            let _ = window.update(cx, |_, window, cx| pane.update(cx, |pane, cx| pane.apply_value(&value, window, cx)));
        });
    }

    fn has_draft(&self, cx: &App) -> bool {
        self.pane.read(cx).value_changed()
    }

    fn pause_inputs(&self, cx: &App) -> PauseInputs {
        PauseInputs { find_open: self.pane.read(cx).find_is_open(), ..PauseInputs::default() }
    }

    fn overlay(&self, cx: &App) -> Option<AnyView> {
        self.pane.read(cx).find_overlay()
    }

    fn focus_find(&self, window: &mut Window, cx: &mut App) -> bool {
        self.pane.update(cx, |pane, cx| pane.focus_find_if_active(window, cx))
    }

    fn set_surface_active(&self, cx: &mut App) {
        self.pane.update(cx, |pane, _| pane.find.surface_active = true);
    }
}

// ---------------------------------------------------------------------------------------------- the view

impl JsonPane {
    /// The Raw / Decoded chip: `flex shrink-0 overflow-hidden rounded-md border bg-muted/20 p-0.5`.
    fn render_mode_chip(&self, theme: &DbxTheme, cx: &mut Context<Self>) -> impl IntoElement {
        let decoded = self.json_mode == JsonTextMode::Decoded;
        let raw = pill("redis-json-mode-raw".into(), t(cx, "redis.jsonViewRaw"), !decoded, true, theme).on_click(
            cx.listener(|this, _: &ClickEvent, window, cx| this.set_json_mode(JsonTextMode::Raw, window, cx)),
        );
        let decoded_pill = pill("redis-json-mode-decoded".into(), t(cx, "redis.jsonViewDecoded"), decoded, true, theme)
            .on_click(
                cx.listener(|this, _: &ClickEvent, window, cx| this.set_json_mode(JsonTextMode::Decoded, window, cx)),
            );
        h_flex()
            .id("redis-json-mode")
            .debug_selector(|| "redis-json-mode".into())
            .flex_shrink_0()
            .overflow_hidden()
            .rounded(theme.radius_md)
            .border_1()
            .border_color(theme.border)
            .bg(with_opacity(theme.muted, 0.2))
            .p(ds(2.))
            .child(raw)
            .child(decoded_pill)
    }

    fn render_surface(&self, theme: &DbxTheme, cx: &mut Context<Self>) -> AnyElement {
        if self.loading {
            return div()
                .id("redis-json-loading")
                .debug_selector(|| "redis-json-loading".into())
                .flex_1()
                .min_h_0()
                .flex()
                .items_center()
                .justify_center()
                .text_color(theme.muted_foreground)
                .child(t(cx, "common.loading"))
                .into_any_element();
        }
        div()
            .id("redis-json-editor")
            .debug_selector(|| "redis-json-editor".into())
            .flex_1()
            .min_h_0()
            .w_full()
            .bg(theme.background)
            .child(self.editor.clone())
            .into_any_element()
    }
}

impl Render for JsonPane {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let chip = self.render_mode_chip(&theme, cx);
        let surface = self.render_surface(&theme, cx);
        let this = cx.entity();
        let wrap = self.word_wrap;
        let (shown_footer, saving) = (self.value_changed(), self.saving);
        v_flex()
            .id("redis-json-pane")
            .debug_selector(|| "redis-json-pane".into())
            .relative()
            .size_full()
            .min_h_0()
            .overflow_hidden()
            .bg(theme.background)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _: &MouseDownEvent, _, _| this.find.surface_active = true),
            )
            .on_mouse_down_out(cx.listener(|this, _: &MouseDownEvent, _, _| {
                // The find bar is drawn outside the pane: a click on it must not deactivate the surface, so an open
                // bar keeps it (`[data-redis-value-search]` is inside the viewer in Vue).
                if !this.find.state.open {
                    this.find.surface_active = false;
                }
            }))
            .child(
                row(&theme)
                    .id("redis-json-row")
                    .debug_selector(|| "redis-json-row".into())
                    .child(div().flex_1())
                    .child(chip)
                    .child(wrap_switch("redis-json-wrap", wrap, &theme, cx, move |window, cx| {
                        this.update(cx, |pane, cx| pane.set_word_wrap(!wrap, window, cx));
                    })),
            )
            .child(surface)
            .when(shown_footer, |pane| {
                pane.child(footer(
                    "redis-json-footer",
                    saving,
                    saving,
                    saving,
                    &theme,
                    cx,
                    cx.listener(|this, _, window, cx| this.discard(window, cx)),
                    cx.listener(|this, _, window, cx| this.save(window, cx)),
                ))
            })
    }
}
