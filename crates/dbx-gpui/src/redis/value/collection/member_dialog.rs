//! The member detail dialog (P5.3 Task 4, `RedisValueViewer.vue:3573-3740`): a centred dialog of at most 960 px
//! by `min(760 px, 85 vh)` with no padding. The header shows the member title (a field input while a hash member
//! is edited), the format badge and the Gzip badge; the body is the codec row, the view row and one surface (the
//! decoded or detail text in a read-only `JsonEditor`, the hex table, or an editor while editing); the footer has
//! Edit, Copy member and, while editing, Discard and Save.
//!
//! The selection and the draft live in [`MemberModel`] (they outlive the dialog); this entity holds what is per
//! open: the decode run, the cached view texts, the find, the editor and the surfaces.
//!
//! Async rules (1 and 3): a codec run and every view-text build over 256 KiB run on the background executor and a
//! late answer writes nothing (`decode_gen`, `text_gen`). Layout (Build 4): the surface has a definite size, the
//! body is `flex_1().min_h_0()`.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    div, prelude::*, App, ClickEvent, ClipboardItem, Context, Entity, EventEmitter, FocusHandle, FontWeight,
    IntoElement, KeyDownEvent, MouseButton, MouseDownEvent, Render, SharedString, Subscription, WeakFocusHandle,
    Window,
};

use super::member_model::{MemberModel, MemberModelEvent, BIG_MEMBER_BYTES};
use crate::connection_dialog::overlay;
use crate::connection_dialog::widgets::{button_frame, icon, icon_button, ButtonVariant};
use crate::i18n::t;
use crate::icons::IconName;
use crate::redis::value::codec::{Algorithm, Codec, DecompressFail, CODEC_ORDER};
use crate::redis::value::decoded::{can_render_view, decoded_text, gzip_badge, run_codec, CodecOutput, DecodeState};
use crate::redis::value::find::{FindHost, FindSession, SearchText};
use crate::redis::value::model::clipboard_safe_text;
use crate::redis::value::prefs::{read_prefs, remember_word_wrap, update_store, ViewerPrefs};
use crate::redis::value::string_pane::{hex_text, note_bar, pill, row, wrap_switch};
use crate::theme::{with_opacity, DbxTheme};
use crate::widgets::hex_viewer::{hex_caption, HexViewer};
use crate::widgets::json_editor::{JsonEditor, JsonEditorEvent, JsonEditorOptions, Presentation, TextMode};
use crate::widgets::value_view::{ValueSwitcher, ValueSwitcherEvent, ValueView, VALUE_VIEW_DISPLAY_ORDER};
use crate::workspace::metrics::ds;
use crate::workspace::with_tooltip;

/// `sm:max-w-[960px]`, `h-[min(760px,85vh)]`.
pub const DIALOG_MAX_WIDTH: f32 = 960.;
pub const DIALOG_MAX_HEIGHT: f32 = 760.;
/// `copyText`'s toast.
const COPIED_TOAST_MS: u64 = 2_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MemberDialogEvent {
    Closed,
}

impl EventEmitter<MemberDialogEvent> for MemberDialog {}

/// The panel under a read-only text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Panel {
    None,
    Mismatch,
    Failed(DecompressFail),
}

/// A codec output's text in one view.
struct DecodedText {
    view: ValueView,
    text: Option<Arc<str>>,
}

/// What the surface draws now.
enum Shown {
    None,
    Edit,
    Text { text: Arc<str>, panel: Panel },
    Hex,
    Loading,
}

/// What `compute_target` decides, before the editor is told.
enum Target {
    None,
    Edit { json: bool },
    Text { text: Arc<str>, json: bool, panel: Panel },
    Hex,
    Loading,
}

pub struct MemberDialog {
    model: Entity<MemberModel>,
    prefs: ViewerPrefs,
    seen_struct: u64,
    last_bytes: Option<Arc<[u8]>>,
    /// The codec the current `output` was run for.
    ran_codec: Option<Codec>,
    output: Option<Arc<CodecOutput>>,
    decoded: Option<DecodedText>,
    running: bool,
    decode: DecodeState,
    decode_gen: u64,
    /// The view texts of the member, cached per view (built in the background over 256 KiB).
    texts: HashMap<ValueView, Option<Arc<str>>>,
    text_pending: Option<ValueView>,
    text_gen: u64,
    shown: Shown,
    editor: Entity<JsonEditor>,
    switcher: Entity<ValueSwitcher>,
    hex: Entity<HexViewer>,
    name_input: Entity<InputState>,
    find: FindSession,
    focus: FocusHandle,
    restore_focus: Option<WeakFocusHandle>,
    closed: bool,
    _subscriptions: Vec<Subscription>,
}

impl MemberDialog {
    pub fn new(model: Entity<MemberModel>, window: &mut Window, cx: &mut Context<Self>) -> Self {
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
        let placeholder = t(cx, "redis.field");
        let name_input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let subscriptions = vec![
            cx.subscribe_in(&editor, window, |this, _, event: &JsonEditorEvent, window, cx| match event {
                JsonEditorEvent::Changed => this.editor_changed(window, cx),
                JsonEditorEvent::Save => this.model.update(cx, |model, cx| model.request_save(cx)),
            }),
            cx.subscribe_in(&switcher, window, |this, _, event: &ValueSwitcherEvent, window, cx| match event {
                ValueSwitcherEvent::ViewChanged(view) => {
                    let view = *view;
                    this.model.update(cx, |model, cx| model.set_view(view, cx));
                    this.sync_with_model(window, cx);
                }
                ValueSwitcherEvent::JsonModeChanged(mode) => {
                    let mode = *mode;
                    this.model.update(cx, |model, cx| model.set_json_mode(mode, cx));
                    this.prefs.json_mode = mode;
                    this.sync_with_model(window, cx);
                }
            }),
            cx.subscribe_in(&name_input, window, |this, input, event: &InputEvent, _, cx| match event {
                InputEvent::Change => {
                    let text = input.read(cx).value().to_string();
                    this.model.update(cx, |model, cx| model.set_field_edit(&text, cx));
                }
                // `@keydown.enter="saveMemberEdit"`.
                InputEvent::PressEnter { .. } => this.model.update(cx, |model, cx| model.request_save(cx)),
                _ => {}
            }),
            cx.observe_in(&model, window, |this, _, window, cx| this.model_changed(window, cx)),
        ];
        let mut dialog = MemberDialog {
            model,
            prefs,
            seen_struct: u64::MAX,
            last_bytes: None,
            ran_codec: None,
            output: None,
            decoded: None,
            running: false,
            decode: DecodeState::Idle,
            decode_gen: 0,
            texts: HashMap::new(),
            text_pending: None,
            text_gen: 0,
            shown: Shown::None,
            editor,
            switcher,
            hex,
            name_input,
            find: FindSession::default(),
            focus: cx.focus_handle(),
            restore_focus: None,
            closed: false,
            _subscriptions: subscriptions,
        };
        dialog.sync_with_model(window, cx);
        dialog
    }

    // ----------------------------------------------------------------------------------------------- reads

    pub fn model(&self) -> &Entity<MemberModel> {
        &self.model
    }

    pub fn is_closed(&self) -> bool {
        self.closed
    }

    pub fn editor(&self) -> &Entity<JsonEditor> {
        &self.editor
    }

    pub fn switcher(&self) -> &Entity<ValueSwitcher> {
        &self.switcher
    }

    pub fn name_input(&self) -> &Entity<InputState> {
        &self.name_input
    }

    pub fn decode_state(&self) -> &DecodeState {
        &self.decode
    }

    pub fn output(&self) -> Option<&CodecOutput> {
        self.output.as_deref()
    }

    pub fn is_loading(&self) -> bool {
        matches!(self.shown, Shown::Loading)
    }

    pub fn shows_hex(&self) -> bool {
        matches!(self.shown, Shown::Hex)
    }

    pub fn shows_editor(&self) -> bool {
        matches!(self.shown, Shown::Edit)
    }

    /// The read-only text on the surface.
    pub fn shown_text(&self) -> Option<&str> {
        match &self.shown {
            Shown::Text { text, .. } => Some(text),
            _ => None,
        }
    }

    pub fn shows_mismatch(&self) -> bool {
        matches!(self.shown, Shown::Text { panel: Panel::Mismatch, .. })
    }

    pub fn failed_reason(&self) -> Option<DecompressFail> {
        match self.shown {
            Shown::Text { panel: Panel::Failed(reason), .. } => Some(reason),
            _ => None,
        }
    }

    pub fn word_wrap(&self) -> bool {
        self.prefs.word_wrap
    }

    // ------------------------------------------------------------------------------------------ model sync

    fn model_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let generation = self.model.read(cx).struct_gen();
        if generation != self.seen_struct {
            self.sync_with_model(window, cx);
        } else {
            cx.notify();
        }
    }

    /// The model's selection, view, codec or editing changed: rebuild the surface. New bytes (a selection whose
    /// detail landed) restart the decode run, as `watch([memberValueCodec, selectedMemberRaw])` does.
    fn sync_with_model(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (generation, detail, codec, field) = {
            let model = self.model.read(cx);
            (model.struct_gen(), model.detail().cloned(), model.codec(), model.field_edit().to_owned())
        };
        self.seen_struct = generation;
        let new_bytes = detail.as_ref().map(|detail| detail.bytes().clone());
        let bytes_changed = match (&new_bytes, &self.last_bytes) {
            (Some(new), Some(last)) => !Arc::ptr_eq(new, last),
            (None, None) => false,
            _ => true,
        };
        if bytes_changed {
            self.texts.clear();
            self.text_pending = None;
            self.text_gen += 1;
            self.find.matches.clear();
            if let Some(bytes) = new_bytes.clone() {
                self.hex.update(cx, |hex, cx| hex.set_bytes(bytes, cx));
            }
            self.last_bytes = new_bytes;
        }
        if bytes_changed || self.ran_codec != Some(codec) {
            self.start_decode(None, window, cx);
        }
        self.ensure_decoded(window, cx);
        self.refresh_surface(window, cx);
        if self.name_input.read(cx).value().as_ref() != field {
            self.name_input.update(cx, |state, cx| state.set_value(field, window, cx));
        }
        self.find_refresh(window, cx);
    }

    // ----------------------------------------------------------------------------------------- decode

    /// `refreshDecompressedView` for every codec: one run on the background executor under a new generation.
    fn start_decode(&mut self, forced: Option<Algorithm>, window: &mut Window, cx: &mut Context<Self>) {
        self.decode_gen += 1;
        self.output = None;
        self.decoded = None;
        self.running = false;
        self.decode = DecodeState::Idle;
        let (detail, codec) = {
            let model = self.model.read(cx);
            (model.detail().cloned(), model.codec())
        };
        self.ran_codec = Some(codec);
        let Some(detail) = detail else { return };
        if codec == Codec::None || !codec.is_enabled() {
            return;
        }
        let bytes = detail.bytes().clone();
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
        self.ensure_decoded(window, cx);
        self.refresh_surface(window, cx);
        self.find_refresh(window, cx);
    }

    /// The decoded text of the output in the current view (`memberDecodedText`), built in the background.
    fn ensure_decoded(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(out) = self.output.clone() else { return };
        let view = self.model.read(cx).view();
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
                if generation != this.decode_gen || this.model.read(cx).view() != view {
                    return;
                }
                this.decoded = Some(DecodedText { view, text });
                this.refresh_surface(window, cx);
                this.find_refresh(window, cx);
            });
        })
        .detach();
    }

    /// `retryDecompressAsDeflate`: a run forced to raw DEFLATE (only after a corrupt result).
    pub fn retry_as_deflate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !matches!(self.decode, DecodeState::Error(DecompressFail::Corrupt)) {
            return;
        }
        self.start_decode(Some(Algorithm::Deflate), window, cx);
        self.refresh_surface(window, cx);
    }

    /// The text of the member in `view` (`detailTextForFormat`): built now for a small member, in the background
    /// for one over 256 KiB (`None` until it lands). The inner option is the text the view has, if any.
    fn view_text(
        &mut self,
        view: ValueView,
        detail: &Arc<crate::widgets::value_view::ValueDetail>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Option<Arc<str>>> {
        if let Some(text) = self.texts.get(&view) {
            return Some(text.clone());
        }
        if detail.byte_count <= BIG_MEMBER_BYTES {
            let text = detail.text_for(view).map(Arc::<str>::from);
            self.texts.insert(view, text.clone());
            return Some(text);
        }
        if self.text_pending != Some(view) {
            self.text_pending = Some(view);
            let (generation, detail) = (self.text_gen, detail.clone());
            cx.spawn_in(window, async move |this, cx| {
                let text =
                    cx.background_executor().spawn(async move { detail.text_for(view).map(Arc::<str>::from) }).await;
                let _ = this.update_in(cx, |this, window, cx| {
                    if generation != this.text_gen {
                        return;
                    }
                    this.texts.insert(view, text);
                    this.text_pending = None;
                    this.refresh_surface(window, cx);
                    this.find_refresh(window, cx);
                });
            })
            .detach();
        }
        None
    }

    // ----------------------------------------------------------------------------------------- surface

    /// Where the codec output is shown: the decoded text, or what to show instead (`RVV:3652-3690`).
    fn codec_target(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<Target> {
        let (detail, view, codec) = {
            let model = self.model.read(cx);
            (model.detail().cloned()?, model.view(), model.codec())
        };
        if !(codec.is_structured() || codec == Codec::Base64 || codec.is_decompress()) {
            return None;
        }
        let structured = matches!(self.output.as_deref(), Some(CodecOutput::Structured { .. }));
        // The Hex and Base64 views of a decoded value, and of a decompress codec, are the raw surfaces.
        let raw_view = matches!(view, ValueView::Hex | ValueView::Base64);
        if raw_view && (codec.is_decompress() || structured) {
            return None;
        }
        if self.running {
            return Some(Target::Loading);
        }
        // The raw content stays visible when the codec cannot decode (`detailTextForFormat(defaultFormat)`).
        let fallback = |dialog: &mut Self, panel: Panel, window: &mut Window, cx: &mut Context<Self>| {
            let text = dialog.view_text(detail.default_view, &detail, window, cx);
            match text {
                None => Target::Loading,
                Some(text) => {
                    let text = text.unwrap_or_else(|| Arc::from(hex_text(detail.bytes())));
                    Target::Text { text, json: false, panel }
                }
            }
        };
        let out = self.output.clone()?;
        Some(match &*out {
            CodecOutput::Mismatch => fallback(self, Panel::Mismatch, window, cx),
            CodecOutput::Failed(reason) => fallback(self, Panel::Failed(*reason), window, cx),
            out => {
                let json = view == ValueView::Json
                    && matches!(
                        out,
                        CodecOutput::Text { json: Some(_), .. }
                            | CodecOutput::Decompressed { json: Some(_), .. }
                            | CodecOutput::Structured { .. }
                    );
                match &self.decoded {
                    Some(decoded) if decoded.view == view => match &decoded.text {
                        Some(text) => Target::Text { text: text.clone(), json, panel: Panel::None },
                        None => return None,
                    },
                    _ => Target::Loading,
                }
            }
        })
    }

    /// Chooses the surface in the order of the template (`RVV:3625-3706`).
    fn compute_target(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Target {
        let (detail, view, codec, editing, hash_json, loading) = {
            let model = self.model.read(cx);
            (
                model.detail().cloned(),
                model.view(),
                model.codec(),
                model.is_editing(),
                model.is_editing_hash_json(),
                model.is_detail_loading(),
            )
        };
        let Some(detail) = detail else {
            return if loading { Target::Loading } else { Target::None };
        };
        if editing {
            return Target::Edit { json: false };
        }
        if hash_json {
            return Target::Edit { json: true };
        }
        let codec_active = codec != Codec::None;
        if view == ValueView::Json && detail.json.is_some() && !codec_active {
            let text: Arc<str> = Arc::from(self.model.read(cx).json_draft_baseline());
            return Target::Text { text, json: true, panel: Panel::None };
        }
        if let Some(target) = self.codec_target(window, cx) {
            return target;
        }
        if view == ValueView::Hex {
            return Target::Hex;
        }
        let Some(text) = self.view_text(view, &detail, window, cx) else { return Target::Loading };
        let text = text.unwrap_or_else(|| Arc::from(detail.raw_text()));
        Target::Text { text, json: false, panel: Panel::None }
    }

    fn refresh_surface(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let target = self.compute_target(window, cx);
        let word_wrap = self.prefs.word_wrap;
        let saving = self.model.read(cx).is_saving();
        match target {
            Target::None => self.shown = Shown::None,
            Target::Edit { json } => {
                let options = JsonEditorOptions {
                    mode: if json { TextMode::Json } else { TextMode::Plain },
                    read_only: saving,
                    save_disabled: saving,
                    word_wrap,
                    line_numbers: json,
                    presentation: Presentation::Editor,
                    builtin_find: false,
                };
                let text = self.model.read(cx).edit_value().to_owned();
                self.editor.update(cx, |editor, cx| {
                    editor.set_options(options, window, cx);
                    if editor.text(cx) != text {
                        editor.set_text(&text, window, cx);
                    }
                });
                self.shown = Shown::Edit;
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
                let shown = text.clone();
                self.editor.update(cx, |editor, cx| {
                    editor.set_options(options, window, cx);
                    editor.set_text(&shown, window, cx);
                });
                self.shown = Shown::Text { text, panel };
            }
            Target::Hex => self.shown = Shown::Hex,
            Target::Loading => self.shown = Shown::Loading,
        }
        self.sync_switcher(cx);
        cx.notify();
    }

    /// The switcher's state: the enabled views come from `can_render_view` (`canRenderMemberValueView`).
    fn sync_switcher(&mut self, cx: &mut Context<Self>) {
        let (detail, view, codec, mode) = {
            let model = self.model.read(cx);
            (model.detail().cloned(), model.view(), model.codec(), model.json_mode())
        };
        let Some(detail) = detail else { return };
        let show_json_mode = view == ValueView::Json && detail.json.is_some() && codec == Codec::None;
        let enabled: Vec<ValueView> = VALUE_VIEW_DISPLAY_ORDER
            .into_iter()
            .filter(|candidate| can_render_view(&detail, codec, self.output.as_deref(), *candidate))
            .collect();
        self.switcher.update(cx, |switcher, cx| {
            switcher.set_state(&detail, view, show_json_mode, mode, cx);
            switcher.set_enabled(enabled, cx);
        });
    }

    /// The editor's text changed by typing: the draft follows (only while an editing surface is shown).
    fn editor_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !matches!(self.shown, Shown::Edit) {
            return;
        }
        let text = self.editor.read(cx).text(cx);
        self.model.update(cx, |model, cx| model.set_edit_value(&text, cx));
        self.find_refresh(window, cx);
    }

    /// Puts `text` into the draft as typing would. A test seam and the paste target.
    pub fn set_draft_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        if !matches!(self.shown, Shown::Edit) {
            return;
        }
        self.editor.update(cx, |editor, cx| editor.set_text(text, window, cx));
        self.editor_changed(window, cx);
    }

    pub fn set_word_wrap(&mut self, wrap: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.prefs.word_wrap = wrap;
        update_store(cx, |store| remember_word_wrap(store, wrap));
        self.refresh_surface(window, cx);
    }

    // ------------------------------------------------------------------------------------------- actions

    /// `memberCopyText`: the decoded text while a codec decodes, else the text of the shown view.
    pub fn copy_text(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<String> {
        let (detail, view, codec) = {
            let model = self.model.read(cx);
            (model.detail().cloned()?, model.view(), model.codec())
        };
        let decoded = match &self.decoded {
            Some(decoded) if codec != Codec::None && decoded.view == view => decoded.text.clone(),
            _ => None,
        };
        let text = match decoded {
            Some(text) => text.to_string(),
            None if view == ValueView::Hex => hex_text(detail.bytes()),
            None => match self.view_text(view, &detail, window, cx) {
                Some(text) => text.map(|text| text.to_string()).unwrap_or_else(|| detail.raw_text().to_owned()),
                // A big member whose text is still on its way: build it now, the user asked for it.
                None => detail.text_for(view).unwrap_or_else(|| detail.raw_text().to_owned()),
            },
        };
        Some(clipboard_safe_text(&text))
    }

    /// The Copy member button: the text goes to the clipboard and `redis.copied` shows.
    pub fn copy_member(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(text) = self.copy_text(window, cx) else { return };
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        let message = t(cx, "redis.copied");
        self.model.update(cx, |_, cx| cx.emit(MemberModelEvent::Toast(message, COPIED_TOAST_MS)));
    }

    pub fn start_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.model.update(cx, |model, cx| model.start_edit(cx));
        self.sync_with_model(window, cx);
        if self.shows_editor() {
            let input = self.editor.read(cx).input().clone();
            input.update(cx, |state, cx| state.focus(window, cx));
        }
    }

    pub fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.closed {
            return;
        }
        self.closed = true;
        self.close_find(cx);
        overlay::close_dialog(cx.entity_id(), window, cx);
        overlay::restore_focus(&self.focus, self.restore_focus.take(), window, cx);
        self.model.update(cx, |model, cx| model.set_dialog_open(false, cx));
        cx.emit(MemberDialogEvent::Closed);
        let keep = cx.entity();
        cx.defer(move |cx| cx.defer(move |_| drop(keep)));
        cx.notify();
    }

    /// Escape: the dialog closes unless the find bar takes it (it handles Escape in the capture phase).
    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        let modifiers = event.keystroke.modifiers;
        if key == "escape" {
            self.close(window, cx);
            cx.stop_propagation();
        } else if key == "f" && (modifiers.platform || modifiers.control) {
            self.open_find(window, cx);
            cx.stop_propagation();
        }
    }
}

// ------------------------------------------------------------------------------------------------ find

impl FindHost for MemberDialog {
    fn session(&self) -> &FindSession {
        &self.find
    }

    fn session_mut(&mut self) -> &mut FindSession {
        &mut self.find
    }

    /// `valueSearchSupported`: the open member detail.
    fn find_supported(&self) -> bool {
        !self.closed
    }

    fn find_text(&self, cx: &App) -> Option<SearchText> {
        match &self.shown {
            Shown::Edit => Some(SearchText::Owned(self.editor.read(cx).text(cx))),
            Shown::Text { text, panel: Panel::None } => Some(SearchText::Shared(text.clone())),
            Shown::Text { .. } | Shown::Loading | Shown::None => None,
            Shown::Hex => self.last_bytes.as_ref().map(|bytes| SearchText::Owned(hex_text(bytes))),
        }
    }

    fn find_select(&mut self, range: Range<usize>, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !matches!(self.shown, Shown::Edit | Shown::Text { .. }) {
            return false;
        }
        self.editor.update(cx, |editor, cx| editor.select_range(range, false, window, cx))
    }
}

// ---------------------------------------------------------------------------------------------- the view

impl MemberDialog {
    /// The codec row: the label, the ten codec buttons, the Gzip badge and the word-wrap switch.
    fn render_codec_row(&mut self, theme: &DbxTheme, cx: &mut Context<Self>) -> impl IntoElement {
        let (codec_now, view) = {
            let model = self.model.read(cx);
            (model.codec(), model.view())
        };
        let structured = matches!(self.output.as_deref(), Some(CodecOutput::Structured { .. }));
        let wrap_shown = !matches!(view, ValueView::Hex | ValueView::Base64) || structured || codec_now.is_decompress();
        let pills: Vec<_> = CODEC_ORDER
            .into_iter()
            .map(|codec| {
                let enabled = codec.is_enabled();
                let this = pill(
                    format!("member-codec-{}", codec.id()).into(),
                    codec.label(cx).into(),
                    codec_now == codec,
                    enabled,
                    theme,
                );
                if enabled {
                    this.on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.model.update(cx, |model, cx| model.set_codec(codec, cx));
                        this.sync_with_model(window, cx);
                    }))
                    .into_any_element()
                } else {
                    this.into_any_element()
                }
            })
            .collect();
        let this = cx.entity();
        let wrap = self.prefs.word_wrap;
        row(theme)
            .id("member-codec-row")
            .debug_selector(|| "member-codec-row".into())
            .child(div().flex_shrink_0().text_color(theme.muted_foreground).child(t(cx, "redis.codecRowLabel")))
            .child(
                h_flex()
                    .id("member-codec-strip")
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
            .child(div().flex_1())
            .when(wrap_shown, |row| {
                row.child(wrap_switch("member-wrap", wrap, theme, cx, move |window, cx| {
                    this.update(cx, |dialog, cx| dialog.set_word_wrap(!wrap, window, cx));
                }))
            })
    }

    fn render_header(&mut self, theme: &DbxTheme, cx: &mut Context<Self>) -> impl IntoElement {
        let (title, label, gzip, editing_hash) = {
            let model = self.model.read(cx);
            let title = model.selected().map(|selected| selected.title.clone());
            let label = model.detail().map(|detail| ValueSwitcher::label(model.view(), detail.raw_label, cx));
            let gzip = model.detail().is_some_and(|detail| gzip_badge(detail.bytes())) && model.codec() == Codec::None;
            let editing_hash =
                model.is_editing() && model.selected().is_some_and(|selected| selected.context.is_hash());
            (title, label, gzip, editing_hash)
        };
        let title_text: SharedString = match title {
            Some(title) if !title.is_empty() => title,
            _ => t(cx, "redis.memberDetail"),
        };
        let badge = |id: &'static str, text: SharedString| {
            div()
                .id(id)
                .debug_selector(move || id.into())
                .flex_shrink_0()
                .rounded(theme.radius_md)
                .border_1()
                .border_color(theme.border)
                .px(ds(8.))
                .text_size(ds(12.))
                .line_height(ds(16.))
                .font_weight(FontWeight::MEDIUM)
                .child(text)
        };
        h_flex()
            .id("member-dialog-header")
            .debug_selector(|| "member-dialog-header".into())
            .w_full()
            .flex_shrink_0()
            .items_center()
            .gap(ds(8.))
            .pl(ds(20.))
            .pr(ds(48.))
            .py(ds(16.))
            .border_b_1()
            .border_color(theme.border)
            .text_size(ds(18.))
            .line_height(ds(18.))
            .font_weight(FontWeight::SEMIBOLD)
            .child(if editing_hash {
                div()
                    .id("member-field-input")
                    .debug_selector(|| "member-field-input".into())
                    .flex_1()
                    .min_w_0()
                    .h(ds(28.))
                    .child(gpui_kit::Styled::h(Input::new(&self.name_input), ds(28.)).text_size(ds(14.)))
                    .into_any_element()
            } else {
                div()
                    .id("member-title")
                    .debug_selector(|| "member-title".into())
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(title_text)
                    .into_any_element()
            })
            .children(label.map(|label| badge("member-format-badge", label.into())))
            .when(gzip, |row| {
                let title = t(cx, "redis.gzipBadgeTitle");
                row.child(with_tooltip(
                    badge("member-gzip-badge", "Gzip".into())
                        .flex()
                        .items_center()
                        .gap(ds(4.))
                        .text_color(theme.muted_foreground)
                        .child(icon(IconName::Archive, 12., theme.muted_foreground)),
                    true,
                    title,
                ))
            })
    }

    fn render_surface(&mut self, theme: &DbxTheme, cx: &mut Context<Self>) -> gpui_kit::AnyElement {
        let editable_text = {
            let model = self.model.read(cx);
            model.can_edit_current_format() && model.codec() == Codec::None && !model.is_editing()
        };
        match &self.shown {
            Shown::None => div().flex_1().into_any_element(),
            Shown::Edit => div()
                .id("member-editor")
                .debug_selector(|| "member-editor".into())
                .flex_1()
                .min_h_0()
                .w_full()
                .bg(theme.background)
                .child(self.editor.clone())
                .into_any_element(),
            // `data-redis-member-utf8-viewer`: a double click on the blank space around the text (not on the text,
            // which selects a word) starts editing (`@dblclick.self`).
            Shown::Text { .. } if editable_text => div()
                .id("member-utf8-viewer")
                .debug_selector(|| "member-utf8-viewer".into())
                .flex_1()
                .min_h_0()
                .w_full()
                .p(ds(20.))
                .bg(theme.background)
                .cursor_text()
                .on_click(cx.listener(|this, event: &ClickEvent, window, cx| {
                    if event.click_count() == 2 {
                        this.start_edit(window, cx);
                    }
                }))
                .child(
                    div()
                        .id("member-utf8-text")
                        .debug_selector(|| "member-utf8-text".into())
                        .size_full()
                        // The text keeps its own double click (select a word): the container never sees it.
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(self.editor.clone()),
                )
                .into_any_element(),
            Shown::Text { .. } => div()
                .id("member-text")
                .debug_selector(|| "member-text".into())
                .flex_1()
                .min_h_0()
                .w_full()
                .bg(theme.background)
                .child(self.editor.clone())
                .into_any_element(),
            Shown::Hex => {
                let byte_count = self.last_bytes.as_ref().map_or(0, |bytes| bytes.len());
                v_flex()
                    .id("member-hex")
                    .debug_selector(|| "member-hex".into())
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .gap(ds(12.))
                    .p(ds(20.))
                    .bg(theme.background)
                    .child(hex_caption(byte_count, cx))
                    .child(div().flex_1().min_h_0().child(self.hex.clone()))
                    .into_any_element()
            }
            Shown::Loading => {
                let key = if self.model.read(cx).codec().is_decompress() && !self.model.read(cx).is_detail_loading() {
                    "redis.decompressedLoading"
                } else {
                    "common.loading"
                };
                h_flex()
                    .id("member-loading")
                    .debug_selector(|| "member-loading".into())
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
        let Shown::Text { panel, .. } = &self.shown else { return None };
        match *panel {
            Panel::None => None,
            Panel::Mismatch => {
                Some(note_bar("member-codec-mismatch", theme).child(t(cx, "redis.codecMismatch")).into_any_element())
            }
            Panel::Failed(reason) => {
                let message = match reason {
                    DecompressFail::Limit => t(cx, "redis.decompressedLimitExceeded"),
                    DecompressFail::Corrupt => t(cx, "redis.decompressedFailed"),
                };
                let bar = note_bar("member-decompress-failed", theme).child(div().child(message));
                Some(
                    bar.when(reason == DecompressFail::Corrupt, |bar| {
                        bar.child(
                            button_frame("member-retry-deflate", ButtonVariant::Outline, false, theme)
                                .h(ds(24.))
                                .px(ds(8.))
                                .rounded(ds(5.))
                                .text_size(ds(12.))
                                .child(t(cx, "redis.decompressedRetryAsDeflate"))
                                .on_click(cx.listener(|this, _, window, cx| this.retry_as_deflate(window, cx))),
                        )
                    })
                    .into_any_element(),
                )
            }
        }
    }

    fn render_footer(&mut self, theme: &DbxTheme, cx: &mut Context<Self>) -> impl IntoElement {
        let (editing, hash_json, can_edit_format, saving, changed, detail_loading) = {
            let model = self.model.read(cx);
            (
                model.is_editing(),
                model.is_editing_hash_json(),
                model.can_edit_current_format(),
                model.is_saving(),
                model.member_value_changed(),
                model.is_detail_loading() || model.detail().is_none(),
            )
        };
        let button = |id: &'static str, variant: ButtonVariant, disabled: bool| {
            button_frame(id, variant, disabled, theme).h(ds(36.)).px(ds(16.)).gap(ds(8.)).text_size(ds(14.))
        };
        let primary_lead = |saving: bool| {
            icon(if saving { IconName::LoaderCircle } else { IconName::Save }, 16., theme.primary_foreground)
        };
        let mut footer = h_flex()
            .id("member-dialog-footer")
            .debug_selector(|| "member-dialog-footer".into())
            .w_full()
            .flex_shrink_0()
            .justify_end()
            .gap(ds(8.))
            .px(ds(20.))
            .py(ds(12.))
            .border_t_1()
            .border_color(theme.border);
        if editing || hash_json {
            let discard_disabled = saving || (hash_json && !editing && !changed);
            let discard = button("member-discard", ButtonVariant::Ghost, discard_disabled).child(t(cx, "grid.discard"));
            let discard = if discard_disabled {
                discard
            } else if editing {
                discard.on_click(cx.listener(|this, _, window, cx| {
                    this.model.update(cx, |model, cx| model.cancel_edit(cx));
                    this.sync_with_model(window, cx);
                }))
            } else {
                discard.on_click(cx.listener(|this, _, window, cx| {
                    this.model.update(cx, |model, cx| model.discard_hash_json(cx));
                    this.sync_with_model(window, cx);
                }))
            };
            let save_disabled = saving || !changed;
            let save = button("member-save", ButtonVariant::Default, save_disabled)
                .child(primary_lead(saving))
                .child(t(cx, "grid.save"));
            let save = if save_disabled {
                save
            } else {
                save.on_click(cx.listener(|this, _, _, cx| this.model.update(cx, |model, cx| model.request_save(cx))))
            };
            footer = footer.child(discard).child(save);
        } else if can_edit_format {
            // Disabled until a big member's text has landed (`start_edit` would begin from an empty text).
            let edit = button("member-edit", ButtonVariant::Outline, detail_loading)
                .child(icon(IconName::Pencil, 16., theme.foreground))
                .child(t(cx, "redis.editMember"));
            let edit = if detail_loading {
                edit
            } else {
                edit.on_click(cx.listener(|this, _, window, cx| this.start_edit(window, cx)))
            };
            footer = footer.child(edit);
        }
        footer.child(
            button("member-copy", ButtonVariant::Outline, false)
                .child(icon(IconName::Copy, 16., theme.foreground))
                .child(t(cx, "redis.copyMember"))
                .on_click(cx.listener(|this, _, window, cx| this.copy_member(window, cx))),
        )
    }
}

impl Render for MemberDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let editing = self.model.read(cx).is_editing();
        let viewport = window.viewport_size();
        let margin = ds(overlay::VIEWPORT_MARGIN).to_pixels(window.rem_size());
        // `w-[calc(100vw-2rem)] sm:max-w-[960px]`, `h-[min(760px,85vh)]`.
        let width = (viewport.width - margin * 2.).min(ds(DIALOG_MAX_WIDTH).to_pixels(window.rem_size()));
        let height = (viewport.height * 0.85).min(ds(DIALOG_MAX_HEIGHT).to_pixels(window.rem_size()));
        let header = self.render_header(&theme, cx);
        let rows = (!editing)
            .then(|| v_flex().flex_shrink_0().child(self.render_codec_row(&theme, cx)).child(self.switcher.clone()));
        let surface = self.render_surface(&theme, cx);
        let panel = self.render_panel(&theme, cx);
        let footer = self.render_footer(&theme, cx);
        let overlay_bar = self.find_overlay();
        let surface_box = v_flex()
            .id("member-dialog")
            .debug_selector(|| "member-dialog".into())
            .track_focus(&self.focus)
            .relative()
            .w(width)
            .h(height)
            .overflow_hidden()
            .bg(theme.popover)
            .text_color(theme.popover_foreground)
            .border_1()
            .border_color(theme.border)
            .rounded(theme.radius_lg)
            .shadow_lg()
            .text_size(ds(14.))
            .line_height(ds(20.))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| this.on_key_down(event, window, cx)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _: &MouseDownEvent, _, _| this.find.surface_active = true),
            )
            .child(header)
            .children(rows)
            .child(surface)
            .children(panel)
            .child(footer)
            .children(overlay_bar)
            .child(
                div().absolute().top(ds(8.)).right(ds(8.)).child(
                    icon_button("member-dialog-close", IconName::X, 28., 16., ButtonVariant::Ghost, false, &theme)
                        .on_click(cx.listener(|this, _, window, cx| this.close(window, cx))),
                ),
            );
        div().size_full().p(ds(overlay::VIEWPORT_MARGIN)).flex().items_center().justify_center().child(surface_box)
    }
}

/// Opens the dialog in the overlay dialog layer of `window` over `model`. `None` when the window has no layer or a
/// dialog is already open in it.
pub fn open_member_dialog(
    model: Entity<MemberModel>,
    window: &mut Window,
    cx: &mut App,
) -> Option<Entity<MemberDialog>> {
    use gpui_kit::AppContext as _;
    let host = overlay::host(window, cx)?;
    if host.read(cx).dialog().is_some() {
        return None;
    }
    let dialog = cx.new(|cx| MemberDialog::new(model.clone(), window, cx));
    let restore = window.focused(cx).map(|focus| focus.downgrade());
    dialog.update(cx, |dialog, _| dialog.restore_focus = restore);
    model.update(cx, |model, cx| model.set_dialog_open(true, cx));
    overlay::show_dialog(dialog.clone().into(), window, cx);
    let handle = dialog.read(cx).focus.clone();
    window.focus(&handle, cx);
    Some(dialog)
}
