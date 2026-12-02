//! The String body of the Redis value viewer (P5.3 Task 3, `RedisValueViewer.vue:2814-2948`): the codec row, the
//! view row, the one editor surface, the decode states, the hints and the Discard / Save footer, with the draft
//! and save rules of `:578-628`, `:1281-1345` and `:1629-1651`.
//!
//! R4 and R5: every text surface is a `JsonEditor` (read-only for decoded text, a hint-less viewer
//! presentation), so decoded JSON shows its formatted text there and the find selects a range in it.
//!
//! Async and state rules: a codec run is on the background executor under `decode_gen` (rule 1 and 3); a late
//! result writes nothing. Calls into the viewer entity go through `cx.defer`, because the viewer is leased while
//! it calls `on_loaded`, `has_draft` and `pause_inputs`.

use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use dbx_app::redis::{RedisValue, RedisValueData};
use dbx_core::db::redis_driver::RedisBlobEncoding;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    div, prelude::*, AnyView, AnyWindowHandle, App, ClickEvent, Context, Entity, FontWeight, MouseButton,
    MouseDownEvent, SharedString, Stateful, Subscription, WeakEntity, Window,
};

use super::backend::{KeyRef, RedisValueBackend};
use super::codec::{Algorithm, Codec, DecompressFail, CODEC_ORDER};
use super::decoded::{can_render_view, decoded_text, gzip_badge, run_codec, CodecOutput, DecodeState};
use super::find::{FindHost, FindSession, SearchText};
use super::json_draft::{
    convert_json_draft_across_mode, json_draft_baseline, json_draft_for_editor, json_draft_for_save,
    normalize_json_draft,
};
use super::model::{blob_bytes, format_bytes};
use super::prefs::{
    read_prefs, remember_codec, remember_json_mode, remember_value_format, remember_word_wrap, update_store,
    ViewerPrefs,
};
use super::refresh::PauseInputs;
use super::viewer::{RedisValueViewer, ValueBodyView, ValueViewerEvent};
use crate::connection_dialog::widgets::{button_frame, icon, switch, ButtonVariant};
use crate::i18n::{t, t_args};
use crate::icons::IconName;
use crate::theme::{with_opacity, DbxTheme};
use crate::widgets::hex_viewer::{hex_caption, hex_row, hex_row_count, HexViewer};
use crate::widgets::json_editor::{JsonEditor, JsonEditorEvent, JsonEditorOptions, Presentation, TextMode};
use crate::widgets::value_view::{
    preferred_view, DetailOptions, JsonTextMode, ValueDetail, ValueSwitcher, ValueSwitcherEvent, ValueView,
};
use crate::workspace::metrics::ds;
use crate::workspace::with_tooltip;

/// The toast length of an error (`toast(..., 3000)`).
const ERROR_TOAST_MS: u64 = 3_000;

/// `stringDraftFormat`: the comparison semantics of the last editable view.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DraftFormat {
    Utf8,
    Json,
}

/// What the loaded string is: the blob's detail and bytes, shared and not copied again.
struct StringData {
    detail: ValueDetail,
    bytes: Arc<[u8]>,
    truncated: bool,
    total_bytes: Option<u64>,
    /// `originalStringEditValue`: the raw text of the blob.
    original: String,
}

/// The panel under a read-only text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Panel {
    None,
    /// `redis.codecMismatch`.
    Mismatch,
    /// `redis.decompressedFailed` / `decompressedLimitExceeded`.
    Failed(DecompressFail),
}

/// A codec output's text in one view; `text` is none for an output with nothing to show.
struct DecodedText {
    view: ValueView,
    text: Option<Arc<str>>,
}

struct ShownText {
    text: Arc<str>,
    json: bool,
    panel: Panel,
}

/// What the body area draws now.
enum Shown {
    None,
    Edit { json: bool },
    Text(ShownText),
    Hex,
    Loading,
}

pub struct StringPane {
    viewer: WeakEntity<RedisValueViewer>,
    backend: Rc<dyn RedisValueBackend>,
    key: KeyRef,
    data: Option<StringData>,
    prefs: ViewerPrefs,
    view: ValueView,
    codec: Codec,
    /// `editValue`: the draft while the editor does not show it. The editor holds it while `Shown::Edit`.
    edit_value: String,
    draft_format: DraftFormat,
    json_raw_baseline: String,
    json_draft_baseline: String,
    decode: DecodeState,
    /// What the active codec produced for the current bytes; `running` while it is on its way.
    output: Option<Arc<CodecOutput>>,
    /// The output's text in `decoded.view`, built in the background.
    decoded: Option<DecodedText>,
    running: bool,
    decode_gen: u64,
    saving: bool,
    /// `stringValueChanged` and `hasRetainedStringDraft`, kept current by [`Self::recompute_dirty`].
    changed: bool,
    retained_dirty: bool,
    shown: Shown,
    editor: Entity<JsonEditor>,
    switcher: Entity<ValueSwitcher>,
    hex: Entity<HexViewer>,
    find: FindSession,
    _subscriptions: Vec<Subscription>,
}

impl StringPane {
    pub fn new(
        viewer: WeakEntity<RedisValueViewer>,
        backend: Rc<dyn RedisValueBackend>,
        key: KeyRef,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let prefs = read_prefs(cx);
        let options = JsonEditorOptions {
            mode: TextMode::Plain,
            read_only: true,
            word_wrap: prefs.word_wrap,
            builtin_find: false,
            ..JsonEditorOptions::default()
        };
        let editor = cx.new(|cx| JsonEditor::new(options, window, cx));
        let switcher = cx.new(ValueSwitcher::new);
        let hex = cx.new(|cx| HexViewer::new(Arc::from(Vec::new()), cx));
        let subscriptions = vec![
            cx.subscribe_in(&editor, window, |this, _, event: &JsonEditorEvent, window, cx| match event {
                JsonEditorEvent::Changed => this.editor_changed(window, cx),
                JsonEditorEvent::Save => this.save(window, cx),
            }),
            cx.subscribe_in(&switcher, window, |this, _, event: &ValueSwitcherEvent, window, cx| match event {
                ValueSwitcherEvent::ViewChanged(view) => this.set_view(*view, window, cx),
                ValueSwitcherEvent::JsonModeChanged(mode) => this.set_json_mode(*mode, window, cx),
            }),
        ];
        StringPane {
            viewer,
            backend,
            key,
            data: None,
            view: prefs.value_format,
            codec: prefs.codec,
            prefs,
            edit_value: String::new(),
            draft_format: DraftFormat::Utf8,
            json_raw_baseline: String::new(),
            json_draft_baseline: String::new(),
            decode: DecodeState::Idle,
            output: None,
            decoded: None,
            running: false,
            decode_gen: 0,
            saving: false,
            changed: false,
            retained_dirty: false,
            shown: Shown::None,
            editor,
            switcher,
            hex,
            find: FindSession::default(),
            _subscriptions: subscriptions,
        }
    }

    // ----------------------------------------------------------------------------------------------- reads

    pub fn view(&self) -> ValueView {
        self.view
    }

    pub fn codec(&self) -> Codec {
        self.codec
    }

    pub fn decode_state(&self) -> &DecodeState {
        &self.decode
    }

    pub fn output(&self) -> Option<&CodecOutput> {
        self.output.as_deref()
    }

    pub fn is_saving(&self) -> bool {
        self.saving
    }

    pub fn word_wrap(&self) -> bool {
        self.prefs.word_wrap
    }

    pub fn json_mode(&self) -> JsonTextMode {
        self.prefs.json_mode
    }

    pub fn draft_format(&self) -> DraftFormat {
        self.draft_format
    }

    pub fn json_raw_baseline(&self) -> &str {
        &self.json_raw_baseline
    }

    pub fn json_draft_baseline(&self) -> &str {
        &self.json_draft_baseline
    }

    /// The draft: the editor's text while it shows the draft, else the retained one.
    pub fn edit_text(&self, cx: &App) -> String {
        match self.shown {
            Shown::Edit { .. } => self.editor.read(cx).text(cx),
            _ => self.edit_value.clone(),
        }
    }

    pub fn is_truncated(&self) -> bool {
        self.data.as_ref().is_some_and(|data| data.truncated)
    }

    pub fn is_binary(&self) -> bool {
        self.data.as_ref().is_some_and(|data| data.detail.binary)
    }

    pub fn is_editing(&self) -> bool {
        matches!(self.shown, Shown::Edit { .. })
    }

    /// `stringValueChanged`.
    pub fn value_changed(&self) -> bool {
        self.changed
    }

    /// `hasRetainedStringDraft` (rule 5: the retained draft, not the Save flag).
    pub fn has_retained_draft(&self) -> bool {
        self.retained_dirty
    }

    /// The text shown in a read-only surface, and the panel under it.
    pub fn shown_text(&self) -> Option<&str> {
        match &self.shown {
            Shown::Text(shown) => Some(&shown.text),
            _ => None,
        }
    }

    /// Whether the read-only text is in the JSON language (decoded JSON in the JSON view, R4).
    pub fn shows_json_text(&self) -> bool {
        matches!(&self.shown, Shown::Text(shown) if shown.json)
    }

    pub fn shows_hex(&self) -> bool {
        matches!(self.shown, Shown::Hex)
    }

    pub fn is_loading_decode(&self) -> bool {
        matches!(self.shown, Shown::Loading)
    }

    pub fn shows_mismatch(&self) -> bool {
        matches!(&self.shown, Shown::Text(shown) if shown.panel == Panel::Mismatch)
    }

    pub fn failed_reason(&self) -> Option<DecompressFail> {
        match &self.shown {
            Shown::Text(ShownText { panel: Panel::Failed(reason), .. }) => Some(*reason),
            _ => None,
        }
    }

    pub fn editor(&self) -> &Entity<JsonEditor> {
        &self.editor
    }

    pub fn switcher(&self) -> &Entity<ValueSwitcher> {
        &self.switcher
    }

    /// `canEditCurrentStringFormat`.
    pub fn can_edit_current_format(&self) -> bool {
        self.data.as_ref().is_some_and(|data| !data.truncated && data.detail.editable)
            && matches!(self.view, ValueView::Utf8 | ValueView::Json)
    }

    // ------------------------------------------------------------------------------------- dirty state

    /// `editValue === baseline`, without copying the editor's rope.
    fn draft_equals(&self, baseline: &str, cx: &App) -> bool {
        match self.shown {
            Shown::Edit { .. } => *self.editor.read(cx).input().read(cx).text() == baseline,
            _ => self.edit_value == baseline,
        }
    }

    /// `isStringDraftDirty` (`RVV:592-596`).
    fn is_draft_dirty(&self, format: DraftFormat, cx: &App) -> bool {
        let Some(data) = &self.data else { return false };
        if !data.detail.editable {
            return false;
        }
        if format == DraftFormat::Json && data.detail.json.is_some() {
            return !self.draft_equals(&self.json_draft_baseline, cx);
        }
        !self.draft_equals(&data.original, cx)
    }

    fn recompute_dirty(&mut self, cx: &App) {
        let view_format = if self.view == ValueView::Json { DraftFormat::Json } else { DraftFormat::Utf8 };
        self.changed = self.can_edit_current_format() && self.is_draft_dirty(view_format, cx);
        self.retained_dirty = self.is_draft_dirty(self.draft_format, cx);
    }

    /// Takes the editor's text into `edit_value` while it shows the draft.
    fn snapshot_draft(&mut self, cx: &App) {
        if matches!(self.shown, Shown::Edit { .. }) {
            self.edit_value = self.editor.read(cx).text(cx);
        }
    }

    // ------------------------------------------------------------------------------ viewer plumbing

    /// Runs `f` on the viewer once the current effect cycle ends: the viewer is leased while it calls this pane.
    fn with_viewer(
        &self,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut RedisValueViewer, &mut Context<RedisValueViewer>) + 'static,
    ) {
        let viewer = self.viewer.clone();
        cx.defer(move |cx| {
            let _ = viewer.update(cx, f);
        });
    }

    fn toast(&self, text: impl Into<SharedString>, ms: u64, cx: &mut Context<Self>) {
        let text = text.into();
        self.with_viewer(cx, move |_, cx| cx.emit(ValueViewerEvent::Toast(text, ms)));
    }

    /// `stringDecodedText`, for copy value (`copyValue` copies the decoded text while a codec decodes).
    fn push_copy_text(&self, cx: &mut Context<Self>) {
        let text = match &self.decoded {
            Some(decoded) if self.codec != Codec::None && decoded.view == self.view => decoded.text.clone(),
            _ => None,
        };
        self.with_viewer(cx, move |viewer, _| viewer.set_decoded_copy_text(text));
    }

    // ------------------------------------------------------------------------------------------- load

    /// The loaded value (a foreground load or a poll that was not held back by a draft): `RVV:1566-1580`.
    pub fn apply_value(&mut self, value: &Arc<RedisValue>, window: &mut Window, cx: &mut Context<Self>) {
        let RedisValueData::String { content, total_bytes, truncated } = &value.data else { return };
        // An applied load closes the find bar and forgets its matches (`resetValueSearch`, `RVV:1556`); the open
        // bar would otherwise keep the polls paused and its ranges would point into the old text.
        self.close_find(cx);
        let prefs = read_prefs(cx);
        let bytes: Arc<[u8]> = Arc::from(blob_bytes(content).unwrap_or_default());
        let binary = content.encoding == RedisBlobEncoding::Binary;
        let detail = ValueDetail::from_blob_shared(bytes.clone(), binary, DetailOptions { allow_json_text: true });
        if *truncated {
            self.codec = Codec::None;
        }
        self.view = preferred_view(&detail, Some(prefs.value_format));
        self.json_raw_baseline = detail.json.as_ref().map(|json| json.formatted_text().to_owned()).unwrap_or_default();
        let decoded = self.prefs.json_mode == JsonTextMode::Decoded;
        self.json_draft_baseline = json_draft_baseline(&self.json_raw_baseline, decoded);
        let original = detail.raw_text().to_owned();
        self.edit_value = if self.view == ValueView::Json && detail.json.is_some() {
            self.json_draft_baseline.clone()
        } else {
            original.clone()
        };
        self.draft_format = if self.view == ValueView::Json { DraftFormat::Json } else { DraftFormat::Utf8 };
        // A poll that brings the same bytes keeps the codec output: no run, no loading row on every tick.
        let same = self
            .data
            .as_ref()
            .is_some_and(|old| *old.bytes == *bytes && old.detail.binary == binary && old.truncated == *truncated);
        self.hex.update(cx, |hex, cx| hex.set_bytes(bytes.clone(), cx));
        self.data = Some(StringData { detail, bytes, truncated: *truncated, total_bytes: *total_bytes, original });
        if same && (self.output.is_some() || self.running) {
            // The viewer cleared its copy text with this load: the decoded one goes back.
            self.ensure_decoded(window, cx);
            self.push_copy_text(cx);
        } else {
            // Every applied load with other bytes runs the codec again (`watch([stringValueCodec, stringBlob])`).
            self.start_decode(None, window, cx);
        }
        self.refresh_surface(true, window, cx);
    }

    // ----------------------------------------------------------------------------------------- decode

    /// `refreshDecompressedView` for every codec: one run on the background executor under a new generation.
    fn start_decode(&mut self, forced: Option<Algorithm>, window: &mut Window, cx: &mut Context<Self>) {
        self.decode_gen += 1;
        self.output = None;
        self.decoded = None;
        self.running = false;
        self.decode = DecodeState::Idle;
        let Some(data) = &self.data else { return };
        let codec = self.codec;
        if codec == Codec::None || !codec.is_enabled() {
            return;
        }
        let bytes = data.bytes.clone();
        let generation = self.decode_gen;
        if codec.is_decompress() {
            self.decode = DecodeState::Loading;
        }
        self.running = true;
        cx.spawn_in(window, async move |this, cx| {
            let out = cx.background_executor().spawn(async move { run_codec(codec, &bytes, forced) }).await;
            let _ = this.update_in(cx, |this, window, cx| this.apply_decode(generation, out, window, cx));
        })
        .detach();
    }

    fn apply_decode(&mut self, generation: u64, out: CodecOutput, window: &mut Window, cx: &mut Context<Self>) {
        // A late result of an older run writes nothing (rule 1).
        if generation != self.decode_gen {
            return;
        }
        self.running = false;
        self.decode = match &out {
            CodecOutput::Decompressed { text, algorithm, .. } => {
                DecodeState::Success { text: text.clone(), algorithm: *algorithm }
            }
            CodecOutput::Failed(reason) => DecodeState::Error(*reason),
            _ => DecodeState::Idle,
        };
        self.output = Some(Arc::new(out));
        self.decoded = None;
        self.snapshot_draft(cx);
        self.ensure_decoded(window, cx);
        self.refresh_surface(false, window, cx);
        self.push_copy_text(cx);
        self.find_refresh(window, cx);
    }

    /// The decoded text of the output in the current view (`stringDecodedText`) is built on the background
    /// executor (YAML, XML and Unicode JSON of a 50 MiB document are not UI work, rule 3) and cached per view, so a
    /// wrap or save toggle reuses it. Until it lands the surface shows the loading row.
    fn ensure_decoded(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(out) = self.output.clone() else { return };
        let view = self.view;
        if self.decoded.as_ref().is_some_and(|decoded| decoded.view == view) {
            return;
        }
        if matches!(*out, CodecOutput::Mismatch | CodecOutput::Failed(_)) {
            self.decoded = Some(DecodedText { view, text: None });
            return;
        }
        let generation = self.decode_gen;
        cx.spawn_in(window, async move |this, cx| {
            let text =
                cx.background_executor().spawn(async move { decoded_text(&out, view).map(Arc::<str>::from) }).await;
            let _ = this.update_in(cx, |this, window, cx| {
                // A newer run, or another view, makes this text stale (rule 1).
                if generation != this.decode_gen || this.view != view {
                    return;
                }
                this.decoded = Some(DecodedText { view, text });
                this.refresh_surface(false, window, cx);
                this.push_copy_text(cx);
                this.find_refresh(window, cx);
            });
        })
        .detach();
    }

    /// `retryDecompressAsDeflate` (`RVV:250-252`): a run forced to raw DEFLATE.
    pub fn retry_as_deflate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !matches!(self.decode, DecodeState::Error(DecompressFail::Corrupt)) {
            return;
        }
        self.start_decode(Some(Algorithm::Deflate), window, cx);
        self.refresh_surface(false, window, cx);
    }

    // ----------------------------------------------------------------------------------------- surface

    /// Where the codec output is shown: the decoded text, or what to show instead (`RVV:2888-2935`).
    fn codec_target(&self) -> Option<Target> {
        let data = self.data.as_ref()?;
        let codec = self.codec;
        if !(codec.is_structured() || codec == Codec::Base64 || codec.is_decompress()) {
            return None;
        }
        // The Hex and Base64 views of a decoded value, and of a decompress codec, are the raw surfaces.
        let raw_view = matches!(self.view, ValueView::Hex | ValueView::Base64);
        if raw_view && (codec.is_decompress() || self.output_is_structured()) {
            return None;
        }
        if self.running {
            return Some(Target::Loading);
        }
        // The raw content stays visible when the codec cannot decode (`detailTextForFormat(defaultFormat)`).
        let fallback = |panel: Panel| {
            let text = data.detail.text_for(data.detail.default_view).unwrap_or_else(|| hex_text(&data.bytes));
            Some(Target::Text { text: Arc::from(text), json: false, panel })
        };
        // What the codec produced, decoded for the current view in the background (`ensure_decoded`).
        let decoded = |out: &CodecOutput| {
            let json = self.view == ValueView::Json
                && matches!(
                    out,
                    CodecOutput::Text { json: Some(_), .. }
                        | CodecOutput::Decompressed { json: Some(_), .. }
                        | CodecOutput::Structured { .. }
                );
            match &self.decoded {
                Some(decoded) if decoded.view == self.view => {
                    decoded.text.clone().map(|text| Target::Text { text, json, panel: Panel::None })
                }
                _ => Some(Target::Loading),
            }
        };
        match self.output.as_deref()? {
            out @ CodecOutput::Structured { .. } => decoded(out),
            out @ CodecOutput::Text { .. } => decoded(out),
            CodecOutput::Mismatch => fallback(Panel::Mismatch),
            out @ CodecOutput::Decompressed { .. } => decoded(out),
            CodecOutput::Failed(reason) => fallback(Panel::Failed(*reason)),
        }
    }

    /// Chooses the surface (`RVV:2878-2935` in order) and pushes it to the editor, the switcher, the hex table and
    /// the find. `force` puts `edit_value` into the editor again (a load, a discard, a mode switch).
    fn refresh_surface(&mut self, force: bool, window: &mut Window, cx: &mut Context<Self>) {
        let target = self.compute_target();
        let same_edit = matches!((&self.shown, &target), (Shown::Edit { json: a }, Target::Edit { json: b }) if a == b);
        if !force && !same_edit {
            self.snapshot_draft(cx);
        }
        let word_wrap = self.prefs.word_wrap;
        match target {
            Target::None => {
                self.shown = Shown::None;
            }
            Target::Edit { json } => {
                let options = JsonEditorOptions {
                    mode: if json { TextMode::Json } else { TextMode::Plain },
                    read_only: self.saving,
                    save_disabled: self.saving,
                    word_wrap,
                    line_numbers: json,
                    presentation: Presentation::Editor,
                    builtin_find: false,
                };
                let text = (force || !same_edit).then(|| self.edit_value.clone());
                self.editor.update(cx, |editor, cx| {
                    editor.set_options(options, window, cx);
                    if let Some(text) = text {
                        editor.set_text(&text, window, cx);
                    }
                });
                self.shown = Shown::Edit { json };
            }
            Target::Text { text, json, panel } => {
                let options = JsonEditorOptions {
                    mode: if json { TextMode::Json } else { TextMode::Plain },
                    read_only: true,
                    save_disabled: true,
                    word_wrap,
                    line_numbers: false,
                    presentation: Presentation::Viewer,
                    builtin_find: false,
                };
                let shown_text = text.clone();
                self.editor.update(cx, |editor, cx| {
                    editor.set_options(options, window, cx);
                    editor.set_text(&shown_text, window, cx);
                });
                self.shown = Shown::Text(ShownText { text, json, panel });
            }
            Target::Hex => self.shown = Shown::Hex,
            Target::Loading => self.shown = Shown::Loading,
        }
        self.recompute_dirty(cx);
        self.sync_switcher(cx);
        cx.notify();
    }

    fn compute_target(&self) -> Target {
        let Some(data) = &self.data else { return Target::None };
        let codec_active = self.codec != Codec::None;
        // 1. The JSON editor.
        if self.view == ValueView::Json && data.detail.json.is_some() && !codec_active {
            return Target::Edit { json: true };
        }
        // 2-4 and 7: what the codec shows.
        if let Some(target) = self.codec_target() {
            return target;
        }
        if self.view == ValueView::Hex {
            return Target::Hex;
        }
        if self.view == ValueView::Base64 {
            return Target::Text {
                text: data.detail.text_for(ValueView::Base64).unwrap_or_default().into(),
                json: false,
                panel: Panel::None,
            };
        }
        if self.view == ValueView::Utf8 && self.can_edit_current_format() && !codec_active {
            return Target::Edit { json: false };
        }
        let text = data.detail.text_for(self.view).unwrap_or_else(|| data.detail.raw_text().to_owned());
        Target::Text { text: text.into(), json: false, panel: Panel::None }
    }

    /// The switcher's state: the enabled views come from `can_render_view` (`RVV:2851`).
    fn sync_switcher(&mut self, cx: &mut Context<Self>) {
        let Some(data) = &self.data else { return };
        let show_json_mode = self.view == ValueView::Json && data.detail.json.is_some() && self.codec == Codec::None;
        let enabled: Vec<ValueView> = crate::widgets::value_view::VALUE_VIEW_DISPLAY_ORDER
            .into_iter()
            .filter(|view| can_render_view(&data.detail, self.codec, self.output.as_deref(), *view))
            .collect();
        let (view, mode) = (self.view, self.prefs.json_mode);
        let detail = &data.detail;
        self.switcher.update(cx, |switcher, cx| {
            switcher.set_state(detail, view, show_json_mode, mode, cx);
            switcher.set_enabled(enabled, cx);
        });
    }

    // ------------------------------------------------------------------------------------- the setters

    /// `setStringValueFormat` (`RVV:1323-1339`).
    pub fn set_view(&mut self, format: ValueView, window: &mut Window, cx: &mut Context<Self>) {
        if self.data.is_none() {
            return;
        }
        self.snapshot_draft(cx);
        let has_json = self.data.as_ref().is_some_and(|data| data.detail.json.is_some());
        let original = self.data.as_ref().map(|data| data.original.clone()).unwrap_or_default();
        let decoded = self.prefs.json_mode == JsonTextMode::Decoded;
        if self.view == ValueView::Json
            && format != ValueView::Json
            && has_json
            && self.edit_value == self.json_draft_baseline
        {
            self.edit_value = original.clone();
            self.draft_format = DraftFormat::Utf8;
        }
        self.view = format;
        if !format.is_json_derived() || has_json {
            match format {
                ValueView::Json => {
                    self.edit_value = if self.edit_value == original {
                        self.json_draft_baseline.clone()
                    } else {
                        json_draft_for_editor(&self.edit_value, decoded)
                    };
                    self.draft_format = DraftFormat::Json;
                }
                ValueView::Utf8 => {
                    // A dirty JSON draft stays JSON, so Save still compacts after a tab switch.
                    self.recompute_dirty_with_retained(cx);
                    if !(self.draft_format == DraftFormat::Json && self.is_draft_dirty(DraftFormat::Json, cx)) {
                        self.draft_format = DraftFormat::Utf8;
                    }
                }
                _ => {}
            }
            update_store(cx, |store| remember_value_format(store, format));
        }
        self.ensure_decoded(window, cx);
        self.refresh_surface(true, window, cx);
        self.push_copy_text(cx);
        self.find_refresh(window, cx);
    }

    fn recompute_dirty_with_retained(&mut self, cx: &App) {
        self.recompute_dirty(cx);
    }

    /// `setStringValueCodec` (`RVV:1341-1345`): the codec buttons refuse a truncated value.
    pub fn set_codec(&mut self, codec: Codec, window: &mut Window, cx: &mut Context<Self>) {
        if !codec.is_enabled() || (self.is_truncated() && codec != Codec::None) {
            return;
        }
        self.snapshot_draft(cx);
        self.codec = codec;
        update_store(cx, |store| remember_codec(store, codec));
        self.start_decode(None, window, cx);
        self.refresh_surface(true, window, cx);
        self.push_copy_text(cx);
        self.find_refresh(window, cx);
    }

    /// `setRedisJsonWordWrap`.
    pub fn set_word_wrap(&mut self, wrap: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.prefs.word_wrap = wrap;
        update_store(cx, |store| remember_word_wrap(store, wrap));
        self.refresh_surface(false, window, cx);
    }

    /// `setRedisJsonUnicodeMode` (`RVV:1281-1309`): the baselines are recomputed and the active JSON draft is
    /// converted, not reset.
    pub fn set_json_mode(&mut self, mode: JsonTextMode, window: &mut Window, cx: &mut Context<Self>) {
        self.snapshot_draft(cx);
        self.prefs.json_mode = mode;
        update_store(cx, |store| remember_json_mode(store, mode));
        let decoded = mode == JsonTextMode::Decoded;
        self.json_draft_baseline = json_draft_baseline(&self.json_raw_baseline, decoded);
        let has_json = self.data.as_ref().is_some_and(|data| data.detail.json.is_some());
        if self.view == ValueView::Json && has_json {
            self.edit_value = convert_json_draft_across_mode(&self.edit_value, &self.json_raw_baseline, decoded);
        }
        self.refresh_surface(true, window, cx);
    }

    /// `discardStringEdit`.
    pub fn discard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(data) = &self.data else { return };
        let json = self.view == ValueView::Json;
        self.edit_value = if json { self.json_draft_baseline.clone() } else { data.original.clone() };
        self.draft_format = if json { DraftFormat::Json } else { DraftFormat::Utf8 };
        self.refresh_surface(true, window, cx);
        self.find_refresh(window, cx);
    }

    /// Puts `text` into the draft as typing would (the editor's text, the dirty state, the find). A test seam and
    /// the paste target.
    pub fn set_draft_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        if !matches!(self.shown, Shown::Edit { .. }) {
            return;
        }
        self.editor.update(cx, |editor, cx| editor.set_text(text, window, cx));
        self.editor_changed(window, cx);
    }

    /// The editor's text changed by typing: the dirty state, the footer and the find follow.
    fn editor_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !matches!(self.shown, Shown::Edit { .. }) {
            return;
        }
        self.recompute_dirty(cx);
        cx.notify();
        self.find_refresh(window, cx);
    }

    // -------------------------------------------------------------------------------------------- save

    /// `saveString` (`RVV:1629-1651`): ignored when truncated, binary, unchanged or already saving.
    pub fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(data) = &self.data else { return };
        if data.truncated || data.detail.binary || self.saving {
            return;
        }
        self.snapshot_draft(cx);
        self.recompute_dirty(cx);
        if !self.changed {
            return;
        }
        let mut value = self.edit_value.clone();
        // Compact whenever this draft is or was JSON-edited, even after a tab switch.
        if self.view == ValueView::Json || self.draft_format == DraftFormat::Json {
            let decoded = self.prefs.json_mode == JsonTextMode::Decoded;
            let raw = json_draft_for_save(&self.json_raw_baseline, &value, decoded);
            match normalize_json_draft(&raw) {
                Some(compact) => value = compact,
                None => {
                    let message = t(cx, "redis.jsonFormatError");
                    self.toast(message, ERROR_TOAST_MS, cx);
                    return;
                }
            }
        }
        self.saving = true;
        self.refresh_surface(false, window, cx);
        let write = self.backend.set_string(self.key.clone(), value);
        let viewer = self.viewer.clone();
        cx.spawn_in(window, async move |this, cx| {
            let written = write.await;
            let reloaded = match &written {
                // `await load()`: the value that lands resets the draft and the baselines.
                Ok(()) => Some(RedisValueViewer::reload_foreground(&viewer, cx).await),
                Err(_) => None,
            };
            let _ = this.update_in(cx, |this, window, cx| {
                this.saving = false;
                if let (Err(message), None) = (&written, &reloaded) {
                    // A backend error keeps the draft and shows the message.
                    this.toast(message.clone(), ERROR_TOAST_MS, cx);
                }
                this.refresh_surface(false, window, cx);
            });
        })
        .detach();
    }
}

/// What the body area is told to draw.
enum Target {
    None,
    Edit { json: bool },
    Text { text: Arc<str>, json: bool, panel: Panel },
    Hex,
    Loading,
}

/// The hex rows' hex column, joined (`detailTextForFormat(detail, "hex")`).
pub(super) fn hex_text(bytes: &[u8]) -> String {
    (0..hex_row_count(bytes.len()))
        .filter_map(|ix| hex_row(bytes, ix))
        .map(|row| row.hex)
        .collect::<Vec<_>>()
        .join("\n")
}

// -------------------------------------------------------------------------------------------------- find

impl FindHost for StringPane {
    fn session(&self) -> &FindSession {
        &self.find
    }

    fn session_mut(&mut self) -> &mut FindSession {
        &mut self.find
    }

    fn find_supported(&self) -> bool {
        self.data.is_some()
    }

    /// `contentSearchText` (`RVV:745-756`).
    fn find_text(&self, cx: &App) -> Option<SearchText> {
        let data = self.data.as_ref()?;
        match &self.shown {
            Shown::Edit { .. } => Some(SearchText::Owned(self.editor.read(cx).text(cx))),
            Shown::Text(shown) if shown.panel == Panel::None => Some(SearchText::Shared(shown.text.clone())),
            // A codec that decoded nothing has no decoded text (`stringDecodedText ?? ""`).
            Shown::Text(_) | Shown::Loading | Shown::None => None,
            Shown::Hex => Some(SearchText::Owned(hex_text(&data.bytes))),
        }
    }

    fn find_selects_on_refresh(&self) -> bool {
        !matches!(self.shown, Shown::Edit { json: false })
    }

    fn find_select(&mut self, range: Range<usize>, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !matches!(self.shown, Shown::Edit { .. } | Shown::Text(_)) {
            return false;
        }
        self.editor.update(cx, |editor, cx| editor.select_range(range, false, window, cx))
    }
}

// --------------------------------------------------------------------------------------------- the body

/// The `ValueBodyView` of a String key.
pub struct StringBody {
    pane: Entity<StringPane>,
    window: AnyWindowHandle,
}

impl StringBody {
    pub fn build(
        viewer: WeakEntity<RedisValueViewer>,
        backend: Rc<dyn RedisValueBackend>,
        key: KeyRef,
        value: &Arc<RedisValue>,
        window: &mut Window,
        cx: &mut App,
    ) -> Rc<dyn ValueBodyView> {
        let pane = cx.new(|cx| StringPane::new(viewer, backend, key, window, cx));
        pane.update(cx, |pane, cx| pane.apply_value(value, window, cx));
        Rc::new(StringBody { pane, window: window.window_handle() })
    }

    pub fn pane(&self) -> &Entity<StringPane> {
        &self.pane
    }
}

impl ValueBodyView for StringBody {
    fn view(&self) -> AnyView {
        self.pane.clone().into()
    }

    fn on_loaded(&self, value: &Arc<RedisValue>, cx: &mut App) {
        let (pane, value, window) = (self.pane.clone(), value.clone(), self.window);
        let apply = move |cx: &mut App| {
            let _ = window.update(cx, |_, window, cx| pane.update(cx, |pane, cx| pane.apply_value(&value, window, cx)));
        };
        // The window is leased when a load lands inside one of its updates: wait for the cycle to end.
        cx.defer(apply);
    }

    fn has_draft(&self, cx: &App) -> bool {
        self.pane.read(cx).has_retained_draft()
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

/// `ghost sm h-6 rounded-[5px] px-2 text-xs`, plus `bg-background shadow-sm` when active; a disabled button is
/// `opacity-50` and takes no click. Ghost hover is the one `.hover()` of the element.
pub(super) fn pill(
    id: SharedString,
    label: SharedString,
    active: bool,
    enabled: bool,
    theme: &DbxTheme,
) -> Stateful<gpui_kit::Div> {
    let hover = theme.muted;
    div()
        .id(id.clone())
        .debug_selector(move || id.to_string())
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .h(ds(24.))
        .px(ds(8.))
        .rounded(ds(5.))
        .whitespace_nowrap()
        .text_size(ds(12.))
        .line_height(ds(16.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme.foreground)
        .when(active, |this| this.bg(theme.background).shadow_sm())
        .when(enabled, |this| this.cursor_pointer().hover(move |style| style.bg(hover)))
        .when(!enabled, |this| this.opacity(0.5))
        .child(label)
}

/// `flex h-9 items-center gap-2 border-b px-4 text-xs shrink-0`.
pub(super) fn row(theme: &DbxTheme) -> gpui_kit::Div {
    h_flex()
        .w_full()
        .h(ds(36.))
        .flex_shrink_0()
        .items_center()
        .gap(ds(8.))
        .px(ds(16.))
        .border_b_1()
        .border_color(theme.border)
        .text_size(ds(12.))
        .line_height(ds(16.))
}

/// The word-wrap switch: `WrapText` icon, `redis.wordWrap`, a small switch.
pub(super) fn wrap_switch(
    id: &'static str,
    checked: bool,
    theme: &DbxTheme,
    cx: &App,
    on_toggle: impl Fn(&mut Window, &mut App) + 'static,
) -> impl IntoElement {
    h_flex()
        .flex_shrink_0()
        .items_center()
        .gap(ds(6.))
        .text_color(theme.muted_foreground)
        .child(icon(IconName::TextWrap, 14., theme.muted_foreground))
        .child(t(cx, "redis.wordWrap"))
        .child(switch(id, checked, theme, cx, on_toggle))
}

/// `px-4 py-2 border-t flex justify-end gap-2 shrink-0`: Discard and Save.
pub(super) fn footer(
    id: &'static str,
    discard_disabled: bool,
    save_disabled: bool,
    saving: bool,
    theme: &DbxTheme,
    cx: &App,
    on_discard: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    on_save: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let button = |id: String, variant: ButtonVariant, disabled: bool| {
        button_frame(id, variant, disabled, theme).h(ds(28.)).px(ds(10.)).gap(ds(4.)).text_size(ds(12.))
    };
    let discard = button(format!("{id}-discard"), ButtonVariant::Ghost, discard_disabled).child(t(cx, "grid.discard"));
    let discard = if discard_disabled { discard } else { discard.on_click(on_discard) };
    let save = button(format!("{id}-save"), ButtonVariant::Default, save_disabled)
        .child(icon(if saving { IconName::LoaderCircle } else { IconName::Save }, 12., theme.primary_foreground))
        .child(t(cx, "grid.save"));
    let save = if save_disabled { save } else { save.on_click(on_save) };
    h_flex()
        .id(id)
        .debug_selector(move || id.into())
        .w_full()
        .flex_shrink_0()
        .justify_end()
        .gap(ds(8.))
        .px(ds(16.))
        .py(ds(8.))
        .border_t_1()
        .border_color(theme.border)
        .child(discard)
        .child(save)
}

/// `flex shrink-0 flex-wrap items-center gap-2 border-t px-4 py-2 text-xs text-muted-foreground`.
pub(super) fn note_bar(id: &'static str, theme: &DbxTheme) -> gpui_kit::Stateful<gpui_kit::Div> {
    h_flex()
        .id(id)
        .debug_selector(move || id.into())
        .w_full()
        .flex_shrink_0()
        .flex_wrap()
        .items_center()
        .gap(ds(8.))
        .px(ds(16.))
        .py(ds(8.))
        .border_t_1()
        .border_color(theme.border)
        .text_size(ds(12.))
        .line_height(ds(16.))
        .text_color(theme.muted_foreground)
}

impl StringPane {
    fn render_codec_row(&mut self, theme: &DbxTheme, cx: &mut Context<Self>) -> impl IntoElement {
        let truncated = self.is_truncated();
        let gzip = self.data.as_ref().is_some_and(|data| !data.truncated && gzip_badge(&data.bytes))
            && self.codec == Codec::None;
        let wrap_shown = self.view_is_text_format() || self.output_is_structured() || self.codec.is_decompress();
        let pills: Vec<_> = CODEC_ORDER
            .into_iter()
            .map(|codec| {
                let blocked = truncated && codec != Codec::None;
                let enabled = codec.is_enabled() && !blocked;
                let label = codec.label(cx);
                let this = pill(
                    format!("redis-codec-{}", codec.id()).into(),
                    label.into(),
                    self.codec == codec,
                    enabled,
                    theme,
                );
                let this = if enabled {
                    this.on_click(
                        cx.listener(move |this, _: &ClickEvent, window, cx| this.set_codec(codec, window, cx)),
                    )
                } else {
                    this
                };
                with_tooltip(this, blocked, t(cx, "redis.largeStringPreviewActionUnavailable"))
            })
            .collect();
        let this = cx.entity();
        let wrap = self.prefs.word_wrap;
        row(theme)
            .id("redis-codec-row")
            .debug_selector(|| "redis-codec-row".into())
            .child(div().flex_shrink_0().text_color(theme.muted_foreground).child(t(cx, "redis.codecRowLabel")))
            .child(
                h_flex()
                    .id("redis-codec-strip")
                    .flex_auto()
                    .min_w_0()
                    .max_w_full()
                    .overflow_x_scroll()
                    .rounded(theme.radius_md)
                    .border_1()
                    .border_color(theme.border)
                    .bg(with_opacity(theme.muted, 0.2))
                    .p(ds(2.))
                    .children(pills),
            )
            .when(gzip, |row| {
                row.child(with_tooltip(
                    div()
                        .id("redis-gzip-badge")
                        .debug_selector(|| "redis-gzip-badge".into())
                        .flex_shrink_0()
                        .child(icon(IconName::Archive, 14., theme.muted_foreground)),
                    true,
                    t(cx, "redis.gzipBadgeTitle"),
                ))
            })
            .child(div().flex_1())
            .when(wrap_shown, |row| {
                row.child(wrap_switch("redis-string-wrap", wrap, theme, cx, move |window, cx| {
                    this.update(cx, |pane, cx| pane.set_word_wrap(!wrap, window, cx));
                }))
            })
    }

    /// `isTextRedisFormat(stringValueView)`.
    fn view_is_text_format(&self) -> bool {
        !matches!(self.view, ValueView::Hex | ValueView::Base64)
    }

    /// `activeStructuredStringDetail`.
    fn output_is_structured(&self) -> bool {
        matches!(self.output.as_deref(), Some(CodecOutput::Structured { .. }))
    }

    fn render_surface(&mut self, theme: &DbxTheme, cx: &mut Context<Self>) -> gpui_kit::AnyElement {
        match &self.shown {
            Shown::None => div().flex_1().into_any_element(),
            Shown::Edit { .. } | Shown::Text(_) => div()
                .id("redis-string-editor")
                .debug_selector(|| "redis-string-editor".into())
                .flex_1()
                .min_h_0()
                .w_full()
                .bg(theme.background)
                .child(self.editor.clone())
                .into_any_element(),
            Shown::Hex => {
                let byte_count = self.data.as_ref().map_or(0, |data| data.bytes.len());
                v_flex()
                    .id("redis-string-hex")
                    .debug_selector(|| "redis-string-hex".into())
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .gap(ds(12.))
                    .p(ds(16.))
                    .bg(theme.background)
                    .child(hex_caption(byte_count, cx))
                    .child(div().flex_1().min_h_0().child(self.hex.clone()))
                    .into_any_element()
            }
            Shown::Loading => {
                let key = if self.codec.is_decompress() { "redis.decompressedLoading" } else { "common.loading" };
                h_flex()
                    .id("redis-string-loading")
                    .debug_selector(|| "redis-string-loading".into())
                    .flex_1()
                    .min_h_0()
                    .items_center()
                    .justify_center()
                    .gap(ds(8.))
                    .text_color(theme.muted_foreground)
                    .child(icon(IconName::LoaderCircle, 16., theme.muted_foreground))
                    .child(t(cx, key))
                    .into_any_element()
            }
        }
    }

    fn render_panel(&mut self, theme: &DbxTheme, cx: &mut Context<Self>) -> Option<gpui_kit::AnyElement> {
        let Shown::Text(shown) = &self.shown else { return None };
        match shown.panel {
            Panel::None => None,
            Panel::Mismatch => {
                Some(note_bar("redis-codec-mismatch", theme).child(t(cx, "redis.codecMismatch")).into_any_element())
            }
            Panel::Failed(reason) => {
                let message = match reason {
                    DecompressFail::Limit => t(cx, "redis.decompressedLimitExceeded"),
                    DecompressFail::Corrupt => t(cx, "redis.decompressedFailed"),
                };
                let bar = note_bar("redis-decompress-failed", theme).child(div().child(message));
                Some(
                    bar.when(reason == DecompressFail::Corrupt, |bar| {
                        let label = t(cx, "redis.decompressedRetryAsDeflate");
                        bar.child(
                            button_frame("redis-retry-deflate", ButtonVariant::Outline, false, theme)
                                .h(ds(24.))
                                .px(ds(8.))
                                .rounded(ds(5.))
                                .text_size(ds(12.))
                                .child(label)
                                .on_click(cx.listener(|this, _, window, cx| this.retry_as_deflate(window, cx))),
                        )
                    })
                    .into_any_element(),
                )
            }
        }
    }

    fn render_hint(&mut self, theme: &DbxTheme, cx: &mut Context<Self>) -> Option<gpui_kit::AnyElement> {
        let data = self.data.as_ref()?;
        if data.truncated {
            let loaded = format_bytes(data.detail.byte_count as u64);
            let text = match data.total_bytes {
                Some(total) => {
                    t_args(cx, "redis.largeStringPreviewHint", &[("loaded", &loaded), ("total", &format_bytes(total))])
                }
                None => t_args(cx, "redis.largeStringPreviewHintUnknown", &[("loaded", &loaded)]),
            };
            return Some(
                note_bar("redis-large-string-hint", theme)
                    .bg(with_opacity(theme.muted, 0.3))
                    .child(icon(IconName::Eye, 14., theme.muted_foreground))
                    .child(div().child(text))
                    .into_any_element(),
            );
        }
        if data.detail.binary {
            return Some(
                note_bar("redis-binary-hint", theme).child(t(cx, "redis.binaryStringReadonlyHint")).into_any_element(),
            );
        }
        None
    }
}

impl Render for StringPane {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let codec_row = self.render_codec_row(&theme, cx);
        let surface = self.render_surface(&theme, cx);
        let panel = self.render_panel(&theme, cx);
        let hint = self.render_hint(&theme, cx);
        let footer_shown = self.can_edit_current_format();
        let (changed, saving) = (self.changed, self.saving);
        v_flex()
            .id("redis-string-pane")
            .debug_selector(|| "redis-string-pane".into())
            .relative()
            .size_full()
            .min_h_0()
            .overflow_hidden()
            .bg(theme.background)
            // `valueViewerSearchActive` (`RVV:2627-2631`): the last pointer-down was inside the viewer.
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
            .child(codec_row)
            .child(self.switcher.clone())
            .child(surface)
            .children(panel)
            .children(hint)
            .when(footer_shown, |pane| {
                pane.child(footer(
                    "redis-string-footer",
                    saving || !changed,
                    saving || !changed,
                    saving,
                    &theme,
                    cx,
                    cx.listener(|this, _, window, cx| this.discard(window, cx)),
                    cx.listener(|this, _, window, cx| this.save(window, cx)),
                ))
            })
    }
}
