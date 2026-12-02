//! The selected member of a collection and its draft (P5.3 Task 4): what Vue keeps in `selectedMember*`,
//! `memberEditValue`, `memberFieldEditValue`, `memberDraftFormat` and `isEditingMember`
//! (`RedisValueViewer.vue:174-184`, `:586-628`, `:1873-1927`, `:2049-2080`, `:1347-1372`).
//!
//! One model per body. The detail dialog and the collection frame both read it; the dialog's surface state (the
//! decode run, the find) is per open and lives in [`super::member_dialog::MemberDialog`]. A model without a
//! dialog also serves the stream body (Task 7), whose selection is a `MemberValue::Text`.
//!
//! Async rule 3: a member over 256 KiB builds its `ValueDetail`, its JSON baselines and its decoded text on the
//! background executor under `detail_gen`; until it lands the model reports `is_detail_loading`.

use std::fmt;
use std::sync::Arc;

use dbx_core::db::redis_driver::{RedisBlob, RedisBlobEncoding};
use gpui_kit::{Context, EventEmitter, SharedString};

use super::state::MemberKey;
use crate::redis::value::codec::Codec;
use crate::redis::value::json_draft::{
    convert_json_draft_across_mode, json_draft_baseline, json_draft_for_editor, json_draft_for_save,
    normalize_json_draft,
};
use crate::redis::value::model::{blob_bytes, MemberKind};
use crate::redis::value::prefs::{
    read_prefs, remember_codec, remember_json_mode, remember_value_format, update_store, ViewerPrefs,
};
use crate::redis::value::string_pane::DraftFormat;
use crate::widgets::value_view::{preferred_view, DetailOptions, JsonTextMode, ValueDetail, ValueView};

/// A member over this many bytes builds its detail in the background (rule 3).
pub const BIG_MEMBER_BYTES: usize = 256 * 1024;

/// The toast lengths of `saveMemberEdit`.
const ERROR_TOAST_MS: u64 = 3_000;

/// What the dialog shows: a collection member's blob, or a plain string (a stream field).
#[derive(Clone)]
pub enum MemberValue {
    Blob(RedisBlob),
    Text(Arc<str>),
}

impl MemberValue {
    /// The size the member decodes to, near enough to pick the thread.
    pub fn approx_bytes(&self) -> usize {
        match self {
            MemberValue::Blob(blob) => blob.raw_base64.len() / 4 * 3,
            MemberValue::Text(text) => text.len(),
        }
    }

    pub fn blob(&self) -> Option<&RedisBlob> {
        match self {
            MemberValue::Blob(blob) => Some(blob),
            MemberValue::Text(_) => None,
        }
    }
}

/// `RedisMemberContext` (`RVV:789-795`).
#[derive(Clone, PartialEq, Eq)]
pub enum MemberContext {
    List { index: u64, can_edit: bool },
    Set { member: Option<String>, can_edit: bool },
    Hash { field: Option<String>, can_edit: bool },
    Zset { member: Option<String>, score: String, can_edit: bool },
    Stream { field: String },
}

impl fmt::Debug for MemberContext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "MemberContext({:?}, can_edit={})", self.kind(), self.can_edit())
    }
}

impl MemberContext {
    pub fn can_edit(&self) -> bool {
        match self {
            MemberContext::List { can_edit, .. }
            | MemberContext::Set { can_edit, .. }
            | MemberContext::Hash { can_edit, .. }
            | MemberContext::Zset { can_edit, .. } => *can_edit,
            MemberContext::Stream { .. } => false,
        }
    }

    pub fn kind(&self) -> MemberKind {
        match self {
            MemberContext::List { .. } => MemberKind::List,
            MemberContext::Set { .. } => MemberKind::Set,
            MemberContext::Hash { .. } => MemberKind::Hash,
            MemberContext::Zset { .. } => MemberKind::Zset,
            MemberContext::Stream { .. } => MemberKind::Stream,
        }
    }

    pub fn is_hash(&self) -> bool {
        matches!(self, MemberContext::Hash { .. })
    }

    /// The hash field text, when this is a hash member whose field is UTF-8.
    pub fn hash_field(&self) -> Option<&str> {
        match self {
            MemberContext::Hash { field, .. } => field.as_deref(),
            _ => None,
        }
    }
}

/// One selected member (`selectMember`'s arguments).
#[derive(Clone)]
pub struct Selected {
    pub title: SharedString,
    pub value: MemberValue,
    /// The row identity (`isSelectedMember`); none for a member outside a list.
    pub key: Option<MemberKey>,
    pub context: MemberContext,
}

impl fmt::Debug for Selected {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Selected({:?}, {} bytes)", self.context, self.value.approx_bytes())
    }
}

/// What `saveMemberEdit` hands the per-kind saver (Tasks 5 and 6): the context being edited, the text to write
/// (JSON already compacted for a hash JSON draft) and, for a hash, the new field name.
#[derive(Clone)]
pub struct MemberEdit {
    pub context: MemberContext,
    pub value: String,
    pub field: Option<String>,
}

impl fmt::Debug for MemberEdit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "MemberEdit({:?}, {} bytes)", self.context, self.value.len())
    }
}

#[derive(Clone, Debug)]
pub enum MemberModelEvent {
    /// The user asked to save: the owner writes it, then reloads and restores the selection.
    Save(MemberEdit),
    /// A toast with its length in ms.
    Toast(SharedString, u64),
}

impl EventEmitter<MemberModelEvent> for MemberModel {}

/// What the background (or inline) build of a member returns.
struct Built {
    detail: ValueDetail,
    json_raw: String,
    json_baseline: String,
    /// The view the member opens in and the draft text it starts with (`memberEditValue`), built with the detail so
    /// the foreground only moves fields.
    view: ValueView,
    edit_value: String,
}

/// `formatRedisMemberDetail(value, { allowJsonText: true })`, with the lazy JSON text built now (this runs on the
/// background executor for a big member) and `jsonDraftBaseline` over it.
fn build_member(value: &MemberValue, decoded: bool, preferred: ValueView) -> Built {
    let options = DetailOptions { allow_json_text: true };
    let detail = match value {
        MemberValue::Blob(blob) => {
            let bytes: Arc<[u8]> = Arc::from(blob_bytes(blob).unwrap_or_default());
            ValueDetail::from_blob_shared(bytes, blob.encoding == RedisBlobEncoding::Binary, options)
        }
        MemberValue::Text(text) => ValueDetail::from_text_arc(text.clone(), options),
    };
    let json_raw = detail.json.as_ref().map(|json| json.formatted_text().to_owned()).unwrap_or_default();
    let json_baseline = json_draft_baseline(&json_raw, decoded);
    let view = preferred_view(&detail, Some(preferred));
    let edit_value = if view == ValueView::Json && detail.json.is_some() {
        json_baseline.clone()
    } else {
        detail.raw_text().to_owned()
    };
    Built { detail, json_raw, json_baseline, view, edit_value }
}

pub struct MemberModel {
    selected: Option<Selected>,
    detail: Option<Arc<ValueDetail>>,
    loading: bool,
    detail_gen: u64,
    /// Bumped by every change the dialog must rebuild its surface for (a selection, a view, a codec, editing);
    /// typing does not bump it.
    struct_gen: u64,
    view: ValueView,
    codec: Codec,
    json_mode: JsonTextMode,
    editing: bool,
    saving: bool,
    dialog_open: bool,
    edit_value: String,
    field_edit: String,
    field_baseline: String,
    draft_format: Option<DraftFormat>,
    json_raw_baseline: String,
    json_draft_baseline: String,
}

impl fmt::Debug for MemberModel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MemberModel")
            .field("selected", &self.selected)
            .field("editing", &self.editing)
            .field("saving", &self.saving)
            .field("dialog_open", &self.dialog_open)
            .finish()
    }
}

impl MemberModel {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let prefs: ViewerPrefs = read_prefs(cx);
        MemberModel {
            selected: None,
            detail: None,
            loading: false,
            detail_gen: 0,
            struct_gen: 0,
            view: prefs.value_format,
            codec: prefs.codec,
            json_mode: prefs.json_mode,
            editing: false,
            saving: false,
            dialog_open: false,
            edit_value: String::new(),
            field_edit: String::new(),
            field_baseline: String::new(),
            draft_format: None,
            json_raw_baseline: String::new(),
            json_draft_baseline: String::new(),
        }
    }

    // ----------------------------------------------------------------------------------------------- reads

    pub fn selected(&self) -> Option<&Selected> {
        self.selected.as_ref()
    }

    pub fn detail(&self) -> Option<&Arc<ValueDetail>> {
        self.detail.as_ref()
    }

    pub fn is_detail_loading(&self) -> bool {
        self.loading
    }

    pub fn struct_gen(&self) -> u64 {
        self.struct_gen
    }

    pub fn view(&self) -> ValueView {
        self.view
    }

    pub fn codec(&self) -> Codec {
        self.codec
    }

    pub fn json_mode(&self) -> JsonTextMode {
        self.json_mode
    }

    pub fn is_decoded(&self) -> bool {
        self.json_mode == JsonTextMode::Decoded
    }

    pub fn is_editing(&self) -> bool {
        self.editing
    }

    pub fn is_saving(&self) -> bool {
        self.saving
    }

    pub fn dialog_open(&self) -> bool {
        self.dialog_open
    }

    pub fn edit_value(&self) -> &str {
        &self.edit_value
    }

    pub fn field_edit(&self) -> &str {
        &self.field_edit
    }

    pub fn draft_format(&self) -> Option<DraftFormat> {
        self.draft_format
    }

    pub fn json_raw_baseline(&self) -> &str {
        &self.json_raw_baseline
    }

    pub fn json_draft_baseline(&self) -> &str {
        &self.json_draft_baseline
    }

    /// `isSelectedMember`.
    pub fn is_selected(&self, key: &MemberKey) -> bool {
        self.selected.as_ref().and_then(|selected| selected.key.as_ref()) == Some(key)
    }

    /// `selectedMemberCanEdit`.
    pub fn can_edit(&self) -> bool {
        self.selected.as_ref().is_some_and(|selected| selected.context.can_edit())
    }

    /// `canEditCurrentMemberFormat`: the UTF-8 view of an editable member.
    pub fn can_edit_current_format(&self) -> bool {
        self.can_edit() && self.view == ValueView::Utf8
    }

    /// `isEditingHashJson`: a hash value's JSON view edits in place.
    pub fn is_editing_hash_json(&self) -> bool {
        self.selected.as_ref().is_some_and(|selected| selected.context.is_hash())
            && self.can_edit()
            && self.view == ValueView::Json
            && self.detail.as_ref().is_some_and(|detail| detail.json.is_some())
    }

    /// `memberFieldChanged`.
    pub fn member_field_changed(&self) -> bool {
        self.selected.as_ref().is_some_and(|selected| selected.context.is_hash() && selected.context.can_edit())
            && self.field_edit != self.field_baseline
    }

    fn raw_text(&self) -> &str {
        self.detail.as_ref().map_or("", |detail| detail.raw_text())
    }

    fn value_text_changed(&self) -> bool {
        if self.is_editing_hash_json() {
            self.edit_value != self.json_draft_baseline
        } else {
            self.edit_value != self.raw_text()
        }
    }

    /// `memberValueChanged`.
    pub fn member_value_changed(&self) -> bool {
        if !self.can_edit() || self.detail.is_none() {
            return false;
        }
        self.value_text_changed() || self.member_field_changed()
    }

    /// `hasRetainedMemberDraft`: a draft outlives the dialog and whichever view is shown.
    pub fn has_retained_draft(&self) -> bool {
        if self.member_field_changed() {
            return true;
        }
        let Some(format) = self.draft_format else { return false };
        if !self.can_edit() || self.detail.is_none() {
            return false;
        }
        let hash = self.selected.as_ref().is_some_and(|selected| selected.context.is_hash());
        let has_json = self.detail.as_ref().is_some_and(|detail| detail.json.is_some());
        if format == DraftFormat::Json && hash && has_json {
            return self.edit_value != self.json_draft_baseline;
        }
        self.edit_value != self.raw_text()
    }

    // ------------------------------------------------------------------------------------------- selection

    /// `selectMember` (`RVV:1873-1888`). The detail of a big member builds in the background.
    pub fn select_member(&mut self, selected: Selected, cx: &mut Context<Self>) {
        self.detail_gen += 1;
        let generation = self.detail_gen;
        self.field_baseline = selected.context.hash_field().unwrap_or("").to_owned();
        self.field_edit = self.field_baseline.clone();
        self.editing = false;
        self.detail = None;
        self.edit_value.clear();
        self.draft_format = None;
        self.json_raw_baseline.clear();
        self.json_draft_baseline.clear();
        let value = selected.value.clone();
        self.selected = Some(selected);
        let decoded = self.is_decoded();
        let preferred = read_prefs(cx).value_format;
        if value.approx_bytes() > BIG_MEMBER_BYTES {
            self.loading = true;
            self.struct_gen += 1;
            cx.spawn(async move |this, cx| {
                let built =
                    cx.background_executor().spawn(async move { build_member(&value, decoded, preferred) }).await;
                let _ = this.update(cx, |model, cx| {
                    // A newer selection (or a clear) makes this build stale (rule 1).
                    if model.detail_gen == generation {
                        model.finish_select(built, cx);
                    }
                });
            })
            .detach();
        } else {
            let built = build_member(&value, decoded, preferred);
            self.finish_select(built, cx);
        }
        cx.notify();
    }

    fn finish_select(&mut self, built: Built, cx: &mut Context<Self>) {
        let Built { detail, json_raw, json_baseline, view, edit_value } = built;
        self.view = view;
        self.json_raw_baseline = json_raw;
        self.json_draft_baseline = json_baseline;
        let has_json = detail.json.is_some();
        self.edit_value = edit_value;
        let hash_editable =
            self.selected.as_ref().is_some_and(|selected| selected.context.is_hash() && selected.context.can_edit());
        self.draft_format =
            if hash_editable && self.view == ValueView::Json && has_json { Some(DraftFormat::Json) } else { None };
        self.detail = Some(Arc::new(detail));
        self.loading = false;
        self.struct_gen += 1;
        cx.notify();
    }

    /// `clearSelectedMember`.
    pub fn clear_selected(&mut self, cx: &mut Context<Self>) {
        self.detail_gen += 1;
        self.selected = None;
        self.detail = None;
        self.loading = false;
        self.editing = false;
        self.edit_value.clear();
        self.field_edit.clear();
        self.field_baseline.clear();
        self.json_draft_baseline.clear();
        self.json_raw_baseline.clear();
        self.draft_format = None;
        self.struct_gen += 1;
        cx.notify();
    }

    /// `viewMember` (`RVV:1906-1918`): another row while a draft is retained keeps the old member (the dialog
    /// reopens on it); the same row with unsaved changes keeps its draft. Returns whether the selection moved.
    pub fn view_member(&mut self, selected: Selected, cx: &mut Context<Self>) -> bool {
        let same = selected.key.as_ref().is_some_and(|key| self.is_selected(key));
        if !same && self.has_retained_draft() {
            return false;
        }
        if !same || !self.member_value_changed() {
            self.select_member(selected, cx);
            return true;
        }
        false
    }

    pub fn set_dialog_open(&mut self, open: bool, cx: &mut Context<Self>) {
        self.dialog_open = open;
        if !open {
            // `handleMemberDetailOpenChange(false)`: closing leaves edit mode and keeps the draft.
            self.editing = false;
            self.struct_gen += 1;
        }
        cx.notify();
    }

    // ------------------------------------------------------------------------------------------- drafts

    /// `startEditMember` (`RVV:2049-2061`).
    pub fn start_edit(&mut self, cx: &mut Context<Self>) {
        // A big member's text lands from the background: editing before it does would start from `""`.
        if !self.can_edit_current_format() || self.detail.is_none() || self.loading {
            return;
        }
        if !self.member_value_changed() {
            self.edit_value = self.raw_text().to_owned();
        }
        // A retained JSON draft is not demoted: its save still needs compact normalization.
        if self.draft_format != Some(DraftFormat::Json) {
            self.draft_format = Some(DraftFormat::Utf8);
        }
        let hash_field = self.selected.as_ref().and_then(|selected| selected.context.hash_field().map(str::to_owned));
        let is_hash = self.selected.as_ref().is_some_and(|selected| selected.context.is_hash());
        if is_hash && !self.member_field_changed() {
            self.field_edit = hash_field.unwrap_or_default();
        }
        self.editing = true;
        self.struct_gen += 1;
        cx.notify();
    }

    /// `cancelEditMember`.
    pub fn cancel_edit(&mut self, cx: &mut Context<Self>) {
        self.edit_value = self.raw_text().to_owned();
        self.draft_format = None;
        self.editing = false;
        self.field_edit = self.field_baseline.clone();
        self.struct_gen += 1;
        cx.notify();
    }

    /// `discardHashJsonEdit`.
    pub fn discard_hash_json(&mut self, cx: &mut Context<Self>) {
        self.edit_value = self.json_draft_baseline.clone();
        self.draft_format = Some(DraftFormat::Json);
        self.struct_gen += 1;
        cx.notify();
    }

    /// The editor's text changed by typing.
    pub fn set_edit_value(&mut self, text: &str, cx: &mut Context<Self>) {
        if self.edit_value != text {
            self.edit_value = text.to_owned();
            cx.notify();
        }
    }

    pub fn set_field_edit(&mut self, text: &str, cx: &mut Context<Self>) {
        if self.field_edit != text {
            self.field_edit = text.to_owned();
            cx.notify();
        }
    }

    /// `setMemberValueFormat` (`RVV:1347-1367`).
    pub fn set_view(&mut self, format: ValueView, cx: &mut Context<Self>) {
        let Some(detail) = self.detail.clone() else { return };
        let hash_editable =
            self.selected.as_ref().is_some_and(|selected| selected.context.is_hash() && selected.context.can_edit());
        if self.view == ValueView::Json
            && format != ValueView::Json
            && detail.json.is_some()
            && self.edit_value == self.json_draft_baseline
        {
            self.edit_value = detail.raw_text().to_owned();
            // A clean leave from JSON must drop the pretty baseline comparison, or it looks dirty.
            if hash_editable {
                self.draft_format = None;
            }
        }
        self.view = format;
        if detail.can_render(format) {
            if format == ValueView::Json {
                self.edit_value = if self.edit_value == detail.raw_text() {
                    self.json_draft_baseline.clone()
                } else {
                    json_draft_for_editor(&self.edit_value, self.is_decoded())
                };
                if hash_editable {
                    self.draft_format = Some(DraftFormat::Json);
                }
            } else if format == ValueView::Utf8 && hash_editable && self.draft_format != Some(DraftFormat::Json) {
                // A dirty JSON draft keeps format json so save still normalizes after leaving the JSON tab.
                self.draft_format = Some(DraftFormat::Utf8);
            }
            update_store(cx, |store| remember_value_format(store, format));
        }
        self.struct_gen += 1;
        cx.notify();
    }

    /// `setMemberValueCodec`.
    pub fn set_codec(&mut self, codec: Codec, cx: &mut Context<Self>) {
        if !codec.is_enabled() {
            return;
        }
        self.codec = codec;
        update_store(cx, |store| remember_codec(store, codec));
        self.struct_gen += 1;
        cx.notify();
    }

    /// `setRedisJsonUnicodeMode` for the member surface (`RVV:1281-1309`).
    pub fn set_json_mode(&mut self, mode: JsonTextMode, cx: &mut Context<Self>) {
        self.json_mode = mode;
        update_store(cx, |store| remember_json_mode(store, mode));
        let decoded = mode == JsonTextMode::Decoded;
        self.json_draft_baseline = json_draft_baseline(&self.json_raw_baseline, decoded);
        if self.view == ValueView::Json && self.detail.as_ref().is_some_and(|detail| detail.json.is_some()) {
            self.edit_value = convert_json_draft_across_mode(&self.edit_value, &self.json_raw_baseline, decoded);
        }
        self.struct_gen += 1;
        cx.notify();
    }

    // ------------------------------------------------------------------------------------------- save

    pub fn set_saving(&mut self, saving: bool, cx: &mut Context<Self>) {
        self.saving = saving;
        self.struct_gen += 1;
        cx.notify();
    }

    /// The edit was written: edit mode ends (`isEditingMember = false`).
    pub fn finish_edit(&mut self, cx: &mut Context<Self>) {
        self.editing = false;
        self.struct_gen += 1;
        cx.notify();
    }

    /// `saveMemberEdit`'s checks (`RVV:2076-2096`); the owner writes what [`MemberModelEvent::Save`] carries.
    pub fn request_save(&mut self, cx: &mut Context<Self>) {
        let Some(context) = self.selected.as_ref().map(|selected| selected.context.clone()) else { return };
        // Enter in the field input can reach here before a big member's text has landed: that would save `""`.
        if self.detail.is_none() || self.loading {
            return;
        }
        let saving_hash_json =
            self.is_editing_hash_json() || (context.is_hash() && self.draft_format == Some(DraftFormat::Json));
        if self.saving || (!self.can_edit_current_format() && !saving_hash_json) {
            return;
        }
        let mut value = self.edit_value.clone();
        // Hash JSON drafts may still be open under UTF-8 after a format switch; keep compact writes.
        if saving_hash_json {
            let raw = json_draft_for_save(&self.json_raw_baseline, &value, self.is_decoded());
            match normalize_json_draft(&raw) {
                Some(compact) => value = compact,
                None => {
                    let message = crate::i18n::t(cx, "redis.jsonFormatError");
                    cx.emit(MemberModelEvent::Toast(message, ERROR_TOAST_MS));
                    return;
                }
            }
        }
        let field = context.is_hash().then(|| self.field_edit.clone());
        if field.as_ref().is_some_and(|field| field.is_empty()) {
            let message = crate::i18n::t(cx, "redis.fieldRequired");
            cx.emit(MemberModelEvent::Toast(message, ERROR_TOAST_MS));
            return;
        }
        cx.emit(MemberModelEvent::Save(MemberEdit { context, value, field }));
    }
}
