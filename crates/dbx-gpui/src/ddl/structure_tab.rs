//! The DDL tab of the structure editor (`TableStructureEditor.vue`, "TSE"; plan P3.5 Task 3), the
//! [`StructureDdlTab`] P3.4 declared (R2, R7).
//!
//! - **Text** (`TSE:176-200`, `:343-357`): the table's DDL comes from the [`DdlCache`] and is only
//!   formatted (`formatSqlForDisplay`, no quote omission); a failed load shows `-- Error: <msg>`.
//!   `ddlDraft` is the user's script; the editor shows the draft, else the DDL, else
//!   `structureEditor.emptyReadonly`.
//! - **Editor** (`TSE:251-331`): a [`SqlEditor`] built while the tab is visible and dropped when it is
//!   left (`destroyDdlEditor`, `TSE:4096`) or force-refreshed (`TSE:345`). It is read-only unless the
//!   DDL loaded for an existing table (`ddlEditingEnabled`); when the DDL arrives the same editor turns
//!   editable (`TSE:256-265`).
//! - **Edits** (`TSE:308-311`, R8): the editor's `TextChanged` reaches
//!   [`StructureEditor::on_ddl_edited`], which asks [`StructureDdlTab::sync_draft`]. A text equal to the
//!   document the tab last wrote is the tab's own write, not a draft.
//! - **Floating bar** (`TSE:5148-5157`): Reset (`resetDdlDraft`, only while dirty) and Copy DDL, both
//!   hidden while the search panel is open.
//!
//! The tab lives in a `Box<dyn StructureDdlTab>` inside the editor, so its async loads cannot reach it
//! through the editor entity. Its state therefore sits in a shared [`Core`]; the tab keeps a mirror
//! of the [`DdlEdit`] for [`StructureDdlTab::ddl_edit`].

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::Duration;

use dbx_core::models::connection::DatabaseType;
use futures::future::{BoxFuture, LocalBoxFuture};
use gpui_kit::component::h_flex;
use gpui_kit::{
    div, prelude::*, AnyElement, App, ClipboardItem, Context, Entity, EntityId, Focusable as _, Global, Subscription,
    Task, Window,
};
use serde_json::Value;

use super::cache::{CoreDdlBackend, DdlBackend, DdlCache, DdlStore, ObjectDdlRequest};
use super::display::{format_ddl, DdlDisplaySettings};
use super::view_dialog::DdlTestBackend;
use crate::connection_dialog::password_prompt::PasswordPromptQueue;
use crate::connection_dialog::widgets::{button_frame, icon, ButtonVariant};
use crate::connections::connect_flow::{PasswordAnswer, PasswordPrompter};
use crate::editor::behavior::EditorBehavior;
use crate::editor::{SqlEditor, TextChanged};
use crate::i18n::t;
use crate::icons::IconName;
use crate::query::executor::Executor;
use crate::query::result_pane::spinner;
use crate::services::Services;
use crate::settings::editor::EditorSettingsView;
use crate::structure::capabilities::TableInfoTab;
use crate::structure::draft::js_trim;
use crate::structure::grid_layout::structure_density_metrics;
use crate::structure::metadata::Sequencer;
use crate::structure::persist::{StructureEditorDraft, StructureViewport};
use crate::structure::preview::DdlEdit;
use crate::structure_editor::ddl_hook::StructureDdlTab;
use crate::structure_editor::density::density_from_settings;
use crate::structure_editor::state::EditorContext;
use crate::structure_editor::surface::StructureEditor;
use crate::theme::DbxTheme;
use crate::workspace::metrics::ds;
use crate::workspace::title_bar::Toast;

/// `toast(t("contextMenu.ddlCopied"), 2000)` (`TSE:3660`).
const COPIED_TOAST: Duration = Duration::from_millis(2_000);
/// `absolute right-3 top-3` of the floating bar, from the pane's padding edge (`TSE:5148`).
const BAR_INSET: f32 = 12.;

// ---------------------------------------------------------------------------------------------
// Pure rules
// ---------------------------------------------------------------------------------------------

fn empty_edit() -> DdlEdit {
    DdlEdit { content: String::new(), draft: None }
}

/// `ddlEditorDocument` (`TSE:198-200`): the draft, else the content, else
/// `structureEditor.emptyReadonly`.
pub fn ddl_editor_document(edit: &DdlEdit, empty_text: &str) -> String {
    match &edit.draft {
        Some(draft) => draft.clone(),
        None if edit.content.is_empty() => empty_text.to_string(),
        None => edit.content.clone(),
    }
}

/// `fetchDdl`'s catch (`TSE:352`).
pub fn ddl_error_document(message: &str) -> String {
    format!("-- Error: {message}")
}

/// `copyDdlContent` (`TSE:3656-3657`): what the editor shows (the script, else the DDL); `None` when it
/// is blank.
pub fn ddl_copy_text(edit: &DdlEdit) -> Option<&str> {
    let text = edit.draft.as_deref().unwrap_or(&edit.content);
    (!js_trim(text).is_empty()).then_some(text)
}

/// `TSE:5148-5149`: (the floating bar is shown, Reset is shown). The bar needs a loaded DDL
/// (`ddlContent`, untrimmed) and a closed search panel; Reset also needs `ddlDirty`.
pub fn ddl_toolbar(edit: &DdlEdit, search_open: bool) -> (bool, bool) {
    let shown = !edit.content.is_empty() && !search_open;
    (shown, shown && edit.is_dirty())
}

/// `restoreDraft` (`TSE:1419-1425`): a non-empty `ddlContent` is the baseline and counts as fetched;
/// `ddlDraft` comes back as it was.
pub fn ddl_from_draft(draft: Option<&StructureEditorDraft>) -> (DdlEdit, bool) {
    let Some(draft) = draft else { return (empty_edit(), false) };
    let content = draft.ddl_content.clone().filter(|content| !content.is_empty());
    let fetched = content.is_some();
    (DdlEdit { content: content.unwrap_or_default(), draft: draft.ddl_draft.clone() }, fetched)
}

// ---------------------------------------------------------------------------------------------
// Shared state
// ---------------------------------------------------------------------------------------------

/// Everything the tab and its async loads share.
struct Core {
    /// `ddlRequest()` (`TSE:333-341`).
    request: ObjectDdlRequest,
    db_type: Option<DatabaseType>,
    create_mode: bool,
    /// `tableMetadataCapabilities.ddl`.
    caps_ddl: bool,
    /// `ddlContent` / `ddlDraft`.
    edit: DdlEdit,
    /// Bumped on every change of `edit`, so the tab's mirror copies only a changed one.
    revision: u64,
    /// `ddlFetched`.
    fetched: bool,
    /// `ddlLoading`.
    loading: bool,
    /// The DDL tab is the visible one.
    active: bool,
    /// `ddlEditorView`, with its `TextChanged` subscription and its redraw observation.
    editor: Option<(Entity<SqlEditor>, [Subscription; 2])>,
    /// The document the tab last wrote into the editor (R8).
    last_written: String,
    /// The editor's last viewport (`structureScrollPositions.ddl`), restored when it is built again.
    scroll: Option<StructureViewport>,
    /// The editor shows an older document; the next draw rewrites it.
    stale_document: bool,
    /// A draw asked for the document already.
    document_scheduled: bool,
    /// Load ids: an older load never lands.
    seq: Sequencer,
    cache: DdlCache,
    backend: Rc<dyn DdlBackend>,
}

impl Core {
    fn set_edit(&mut self, edit: DdlEdit) {
        if self.edit != edit {
            self.edit = edit;
            self.revision += 1;
        }
    }

    fn editor(&self) -> Option<Entity<SqlEditor>> {
        self.editor.as_ref().map(|(editor, _)| editor.clone())
    }
}

type Shared = Rc<RefCell<Core>>;

/// `destroyDdlEditor` (`TSE:216-222`): the editor goes; its viewport is kept for the next build.
fn drop_editor(core: &mut Core, cx: &App) -> Option<StructureViewport> {
    let (editor, _subscription) = core.editor.take()?;
    let (scroll_top, scroll_left) = editor.read(cx).viewport(cx);
    let viewport = StructureViewport { scroll_top: scroll_top.round(), scroll_left: scroll_left.round() };
    core.scroll = Some(viewport);
    Some(viewport)
}

/// The viewport goes into the editor's draft once the editor is no longer on the stack.
fn record_scroll_later(viewport: StructureViewport, cx: &mut Context<StructureEditor>) {
    let editor = cx.weak_entity();
    cx.defer(move |cx| {
        let _ = editor.update(cx, |editor, cx| editor.record_ddl_scroll(viewport, cx));
    });
}

/// `initDdlEditor(ddlEditorDocument())` (`TSE:251-324`): the editor shows the document, focused. An
/// editor that exists keeps living and only switches its read-only state (`TSE:256-265`); a new one
/// is built read-only unless the DDL is editable, gets the last viewport and reports its edits to
/// [`StructureEditor::on_ddl_edited`].
fn show_document(core: &Shared, window: &mut Window, cx: &mut Context<StructureEditor>) {
    let empty = t(cx, "structureEditor.emptyReadonly");
    let (document, editable, existing, db_type, scroll) = {
        let mut c = core.borrow_mut();
        c.stale_document = false;
        (ddl_editor_document(&c.edit, &empty), c.edit.editing_enabled(c.create_mode), c.editor(), c.db_type, c.scroll)
    };
    let editor = match existing {
        Some(editor) => {
            editor.update(cx, |editor, cx| {
                if editor.is_read_only() == editable {
                    editor.set_read_only(!editable, cx);
                }
                if editor.text(cx) != document {
                    editor.set_text(&document, window, cx);
                }
            });
            editor
        }
        None => {
            let behavior = cx
                .try_global::<EditorSettingsView>()
                .map_or_else(EditorBehavior::defaults, EditorBehavior::from_settings);
            let editor = cx.new(|cx| {
                let mut editor = SqlEditor::with_behavior(&behavior, window, cx);
                editor.set_database_type(db_type, cx);
                editor.set_read_only(!editable, cx);
                editor.set_hide_execution_controls(true, cx);
                editor
            });
            editor.update(cx, |editor, cx| {
                editor.set_text(&document, window, cx);
                // `restoreStructureScrollPosition("ddl")` (`TSE:323`, `:1341-1343`).
                if let Some(viewport) = scroll {
                    editor.set_viewport(viewport.scroll_top, viewport.scroll_left, cx);
                }
            });
            let edits = cx.subscribe_in(&editor, window, |this, _, _: &TextChanged, window, cx| {
                this.on_ddl_edited(window, cx);
            });
            // The floating bar follows the search panel (`@open` / `@close`, `TSE:5159`).
            let redraws = cx.observe(&editor, |_, _, cx| cx.notify());
            core.borrow_mut().editor = Some((editor.clone(), [edits, redraws]));
            editor
        }
    };
    core.borrow_mut().last_written = document;
    window.focus(&editor.focus_handle(cx), cx);
    cx.notify();
}

/// `resetDdlDraft` (`TSE:202-205`): the draft goes and the editor shows the DDL again (its read-only
/// state is left as it is, `updateDdlEditorContent`).
fn reset_document(core: &Shared, window: &mut Window, cx: &mut App) {
    let editor = {
        let mut c = core.borrow_mut();
        let edit = DdlEdit { content: c.edit.content.clone(), draft: None };
        c.set_edit(edit);
        c.editor()
    };
    let Some(editor) = editor else { return };
    let document = ddl_editor_document(&core.borrow().edit, &t(cx, "structureEditor.emptyReadonly"));
    editor.update(cx, |editor, cx| {
        if editor.text(cx) != document {
            editor.set_text(&document, window, cx);
        }
    });
    core.borrow_mut().last_written = document;
}

/// `copyDdlContent` (`TSE:3653-3664`): the shown script or DDL to the clipboard, then the toast.
fn copy_document(core: &Shared, cx: &mut App) {
    let text = ddl_copy_text(&core.borrow().edit).map(str::to_string);
    let Some(text) = text else { return };
    cx.write_to_clipboard(ClipboardItem::new_string(text));
    Toast::show(t(cx, "contextMenu.ddlCopied"), COPIED_TOAST, cx);
}

// ---------------------------------------------------------------------------------------------
// The tab
// ---------------------------------------------------------------------------------------------

/// The DDL tab of one structure editor (edit mode only).
pub struct StructureDdlTabView {
    core: Shared,
    /// The mirror [`StructureDdlTab::ddl_edit`] returns, at `revision`.
    edit: DdlEdit,
    revision: u64,
    /// The edit the editor last copied (after `sync_draft`, `reset_draft`, `on_saved`).
    reported: DdlEdit,
}

impl StructureDdlTabView {
    fn pull(&mut self) {
        let core = self.core.borrow();
        if core.revision != self.revision {
            self.edit = core.edit.clone();
            self.revision = core.revision;
        }
    }

    /// `fetchDdl(force)` (`TSE:343-357`): nothing in create mode, without a table, without
    /// `meta_caps.ddl`, or once fetched unless forced. A forced load drops the editor first. The text is
    /// formatted only (`TSE:349`); an error becomes `-- Error: <msg>`. The landed text goes to the
    /// editor when the tab is visible, then to the structure editor through `on_ddl_edited`.
    pub fn fetch(&mut self, force: bool, window: &mut Window, cx: &mut Context<StructureEditor>) -> Task<()> {
        let (request, id, cache, backend, db_type, dropped) = {
            let mut c = self.core.borrow_mut();
            let r = &c.request;
            let missing = r.connection_id.is_empty() || r.database.is_empty() || r.table_name.is_empty();
            if c.create_mode || missing || !c.caps_ddl || (!force && c.fetched) {
                return Task::ready(());
            }
            let dropped = if force { drop_editor(&mut c, cx) } else { None };
            c.loading = true;
            (c.request.clone(), c.seq.begin(), c.cache.clone(), c.backend.clone(), c.db_type, dropped)
        };
        if let Some(viewport) = dropped {
            record_scroll_later(viewport, cx);
        }
        let formatter = DdlDisplaySettings::read(cx).formatter;
        let core = self.core.clone();
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let text = match cache.load(&request, force, backend).await {
                Ok(load) => format_ddl(load.ddl, db_type, formatter).await,
                Err(message) => ddl_error_document(&message),
            };
            let _ = this.update_in(cx, |editor, window, cx| {
                let active = {
                    let mut c = core.borrow_mut();
                    if !c.seq.is_current(id) {
                        return;
                    }
                    c.loading = false;
                    c.fetched = true;
                    let draft = c.edit.draft.clone();
                    c.set_edit(DdlEdit { content: text, draft });
                    c.active
                };
                // The `[activeTab, loading, ddlLoading, ddlContent]` watch (`TSE:4167-4169`).
                if active {
                    show_document(&core, window, cx);
                }
                editor.on_ddl_edited(window, cx);
                cx.notify();
            });
        })
    }

    /// `resetDdlDraft` (`TSE:202`): the draft goes, the editor shows the DDL; `on_ddl_edited` then
    /// reruns the preview and syncs the draft.
    pub fn reset(&mut self, window: &mut Window, cx: &mut Context<StructureEditor>) {
        reset_document(&self.core, window, cx);
        self.pull();
        cx.defer_in(window, |editor, window, cx| editor.on_ddl_edited(window, cx));
    }

    /// `copyDdlContent` (`TSE:3653`): `contextMenu.ddlCopied` for 2000 ms.
    pub fn copy(&self, cx: &mut Context<StructureEditor>) {
        copy_document(&self.core, cx);
    }

    /// `v-if="ddlLoading"` (`TSE:5143-5146`).
    fn render_loading(theme: &DbxTheme, cx: &App) -> AnyElement {
        h_flex()
            .id("structure-ddl-loading")
            .debug_selector(|| "structure-ddl-loading".into())
            .w_full()
            .items_center()
            .justify_center()
            .gap(ds(8.))
            .py(ds(40.))
            .text_color(theme.muted_foreground)
            .child(spinner("structure-ddl-spinner", 16., theme.muted_foreground))
            .child(t(cx, "common.loading"))
            .into_any_element()
    }
}

impl StructureDdlTab for StructureDdlTabView {
    fn ddl_edit(&self) -> &DdlEdit {
        &self.edit
    }

    /// The pane's content (`TSE:5142-5161`): the loading line, or the editor under the floating bar.
    fn render(&mut self, window: &mut Window, cx: &mut Context<StructureEditor>) -> AnyElement {
        self.pull();
        let theme = DbxTheme::get(cx);
        let (loading, editor, wants_document) = {
            let c = self.core.borrow();
            let wants = c.active && !c.loading && (c.editor.is_none() || c.stale_document) && !c.document_scheduled;
            (c.loading, c.editor(), wants)
        };
        // The watch of `TSE:4167` for a document that changed without a window at hand (after a save).
        if wants_document {
            self.core.borrow_mut().document_scheduled = true;
            let core = self.core.clone();
            cx.defer_in(window, move |_, window, cx| {
                let ready = {
                    let mut c = core.borrow_mut();
                    c.document_scheduled = false;
                    c.active && !c.loading
                };
                if ready {
                    show_document(&core, window, cx);
                }
            });
        }
        if loading {
            return Self::render_loading(&theme, cx);
        }
        let search_open = editor.as_ref().is_some_and(|editor| editor.read(cx).search_open());
        let (bar, reset) = ddl_toolbar(&self.edit, search_open);
        // The bar sits `right-3 top-3` from the pane's padding edge; this element starts inside the
        // pane's `p-[var(--structure-cell-px)]`.
        let cell =
            structure_density_metrics(density_from_settings(cx.try_global::<EditorSettingsView>())).cell_padding_x;
        let inset = ds(BAR_INSET - cell);
        let toolbar = bar.then(|| {
            let button = |id: &'static str, icon_name: IconName, key: &'static str, cx: &App| {
                let label = t(cx, key);
                let tip = label.clone();
                button_frame(id, ButtonVariant::Outline, false, &theme)
                    .h(ds(28.))
                    .gap(ds(4.))
                    .px(ds(8.))
                    .shadow_xs()
                    .child(icon(icon_name, 14., theme.foreground))
                    .child(label)
                    .tooltip(move |window, cx| {
                        gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
                    })
            };
            let (reset_core, copy_core) = (self.core.clone(), self.core.clone());
            h_flex()
                .id("structure-ddl-toolbar")
                .debug_selector(|| "structure-ddl-toolbar".into())
                .absolute()
                .top(inset)
                .right(inset)
                .items_center()
                .gap(ds(6.))
                .when(reset, |bar| {
                    bar.child(
                        button("structure-ddl-reset", IconName::RotateCcw, "structureEditor.resetDdl", cx).on_click(
                            cx.listener(move |editor, _, window, cx| {
                                reset_document(&reset_core, window, cx);
                                editor.on_ddl_edited(window, cx);
                            }),
                        ),
                    )
                })
                .child(
                    button("structure-ddl-copy", IconName::Copy, "grid.copyDdl", cx)
                        .on_click(cx.listener(move |_, _, _, cx| copy_document(&copy_core, cx))),
                )
        });
        let scroll_core = self.core.clone();
        div()
            .id("structure-ddl-editor")
            .debug_selector(|| "structure-ddl-editor".into())
            .relative()
            .size_full()
            .min_w_0()
            .children(editor)
            // `@scroll.passive="onStructureContentScroll('ddl', $event)"` (`TSE:5142`): the viewport goes
            // into the draft once the wheel moved the editor.
            .on_scroll(cx.listener(move |_, _, window, cx| {
                let core = scroll_core.clone();
                cx.defer_in(window, move |editor, _, cx| {
                    let Some(view) = core.borrow().editor() else { return };
                    let (scroll_top, scroll_left) = view.read(cx).viewport(cx);
                    let viewport =
                        StructureViewport { scroll_top: scroll_top.round(), scroll_left: scroll_left.round() };
                    core.borrow_mut().scroll = Some(viewport);
                    editor.record_ddl_scroll(viewport, cx);
                });
            }))
            .children(toolbar)
            .into_any_element()
    }

    /// The DDL tab became visible (`watch(activeTab)` + `scheduleDdlEditorInit`, `TSE:4167`): the
    /// editor is built (or shows the current document) unless the DDL is loading.
    fn on_activated(&mut self, window: &mut Window, cx: &mut Context<StructureEditor>) {
        let loading = {
            let mut c = self.core.borrow_mut();
            c.active = true;
            c.loading
        };
        if !loading {
            show_document(&self.core, window, cx);
        }
    }

    /// `destroyDdlEditor` on leaving the tab (`TSE:4096`); the viewport is kept.
    fn on_deactivated(&mut self, cx: &mut Context<StructureEditor>) {
        let dropped = {
            let mut c = self.core.borrow_mut();
            c.active = false;
            c.stale_document = false;
            drop_editor(&mut c, cx)
        };
        if let Some(viewport) = dropped {
            record_scroll_later(viewport, cx);
        }
    }

    fn fetch(&mut self, force: bool, window: &mut Window, cx: &mut Context<StructureEditor>) -> Task<()> {
        StructureDdlTabView::fetch(self, force, window, cx)
    }

    fn is_loading(&self) -> bool {
        self.core.borrow().loading
    }

    /// The update listener (`TSE:308-311`, R8): an editable editor's text becomes the draft unless it is
    /// the document the tab wrote itself while no draft exists. True when the edit (draft or loaded DDL)
    /// differs from the one the structure editor last copied.
    fn sync_draft(&mut self, cx: &App) -> bool {
        {
            let mut c = self.core.borrow_mut();
            if c.edit.editing_enabled(c.create_mode) {
                if let Some(editor) = c.editor() {
                    let text = editor.read(cx).text(cx);
                    let own_write = c.edit.draft.is_none() && text == c.last_written;
                    if !own_write && c.edit.draft.as_deref() != Some(text.as_str()) {
                        let content = c.edit.content.clone();
                        c.set_edit(DdlEdit { content, draft: Some(text) });
                    }
                }
            }
        }
        self.pull();
        if self.edit == self.reported {
            return false;
        }
        self.reported = self.edit.clone();
        true
    }

    /// After an apply (`TSE:3755-3757`): `ddlFetched = false`, `ddlContent = ""`, `ddlDraft = null`. A
    /// visible editor turns read-only and shows the placeholder on the next draw; the editor refetches
    /// once its post-save refresh ends (`TSE:2328`).
    fn on_saved(&mut self, cx: &mut Context<StructureEditor>) {
        let editor = {
            let mut c = self.core.borrow_mut();
            c.fetched = false;
            c.set_edit(empty_edit());
            c.stale_document = c.editor.is_some();
            c.editor()
        };
        if let Some(editor) = editor {
            editor.update(cx, |editor, cx| editor.set_read_only(true, cx));
        }
        self.pull();
        self.reported = self.edit.clone();
        cx.notify();
    }

    /// `reloadStructureFromDatabase` (`TSE:1870-1879`): the DDL cache entry goes and the script is
    /// dropped; a visible DDL counts as not fetched (the editor then calls `fetch(true)`), a hidden one
    /// keeps its text until the editor reopens.
    fn reset_draft(&mut self, cx: &mut Context<StructureEditor>) {
        {
            let mut c = self.core.borrow_mut();
            drop(c.cache.invalidate_request(&c.request));
            let content = c.edit.content.clone();
            c.set_edit(DdlEdit { content, draft: None });
            if c.active {
                c.fetched = false;
            }
        }
        self.pull();
        self.reported = self.edit.clone();
        cx.notify();
    }

    /// `focusSearch` on the DDL tab (`TSE:3149-3152`): the editor's find panel; handled even while the
    /// editor is not built, as in Vue.
    fn focus_search(&mut self, window: &mut Window, cx: &mut Context<StructureEditor>) -> bool {
        let editor = self.core.borrow().editor();
        if let Some(editor) = editor {
            editor.update(cx, |editor, cx| editor.open_find(window, cx));
        }
        cx.notify();
        true
    }
}

// ---------------------------------------------------------------------------------------------
// The factory
// ---------------------------------------------------------------------------------------------

/// The password prompt of windows without the prompt queue: every request is cancelled.
struct NoPrompt;

impl PasswordPrompter for NoPrompt {
    fn request(&self, _: String, _: String) -> BoxFuture<'static, Option<PasswordAnswer>> {
        Box::pin(async { None })
    }
}

/// The persisted tier of a cache built without the app's global (partial test setups).
struct NoStore;

impl DdlStore for NoStore {
    fn load(&self, _: String) -> LocalBoxFuture<'static, Option<Value>> {
        Box::pin(async { None })
    }
    fn save(&self, _: String, _: Value) -> LocalBoxFuture<'static, ()> {
        Box::pin(async {})
    }
    fn delete_prefix(&self, _: String) -> LocalBoxFuture<'static, ()> {
        Box::pin(async {})
    }
    fn now_ms(&self) -> i64 {
        crate::sidebar::cache::now_ms()
    }
}

/// The remote tier without services (partial test setups): every load fails.
struct NoBackend;

impl DdlBackend for NoBackend {
    fn display_ddl(&self, _: &ObjectDdlRequest) -> LocalBoxFuture<'static, Result<String, String>> {
        Box::pin(async { Err("no connection services".to_string()) })
    }
}

/// The DDL backend the workspace's other DDL surfaces use: the test seam when set, else dbx-core.
fn structure_ddl_backend(cx: &App) -> Rc<dyn DdlBackend> {
    if let Some(test) = cx.try_global::<DdlTestBackend>() {
        return test.0.clone();
    }
    let Some(services) = cx.try_global::<Services>() else { return Rc::new(NoBackend) };
    let prompter: Arc<dyn PasswordPrompter> = match PasswordPromptQueue::global(cx) {
        Some(queue) => Arc::new(queue),
        None => Arc::new(NoPrompt),
    };
    Rc::new(CoreDdlBackend::new(services.clone(), Executor::from_services(services, prompter)))
}

/// The structure editors' DDL tabs by editor entity, for [`DdlTabHandle::of`].
#[derive(Default)]
struct DdlTabRegistry(HashMap<EntityId, Weak<RefCell<Core>>>);

impl Global for DdlTabRegistry {}

/// The `DdlTabFactory` installed in `DdlTabHook` (`ddl::install`). A draft counts only once it was
/// initialized, as for the editor's own restore (`TSE:3887-3920`).
pub fn ddl_tab_factory(
    ctx: &EditorContext,
    draft: Option<&StructureEditorDraft>,
    _window: &mut Window,
    cx: &mut Context<StructureEditor>,
) -> Box<dyn StructureDdlTab> {
    let draft = draft.filter(|draft| draft.initialized);
    let (edit, fetched) = ddl_from_draft(draft);
    let scroll = draft.and_then(|draft| draft.scroll_positions().get(&TableInfoTab::Ddl).copied());
    let cache = cx
        .try_global::<DdlCache>()
        .cloned()
        .unwrap_or_else(|| DdlCache::new(Rc::new(NoStore), cx.foreground_executor().clone()));
    let core = Rc::new(RefCell::new(Core {
        request: ObjectDdlRequest::for_structure_target(&ctx.target),
        db_type: ctx.db(),
        create_mode: ctx.create_mode(),
        caps_ddl: ctx.meta_caps.ddl,
        edit: edit.clone(),
        revision: 0,
        fetched,
        loading: false,
        active: false,
        editor: None,
        last_written: String::new(),
        scroll,
        stale_document: false,
        document_scheduled: false,
        seq: Sequencer::default(),
        cache,
        backend: structure_ddl_backend(cx),
    }));
    let id = cx.entity_id();
    let registry = cx.default_global::<DdlTabRegistry>();
    registry.0.retain(|_, tab| tab.strong_count() > 0);
    registry.0.insert(id, Rc::downgrade(&core));
    Box::new(StructureDdlTabView { core, edit: edit.clone(), revision: 0, reported: edit })
}

/// A look at a structure editor's DDL tab from outside the editor (the tab itself sits behind
/// `Box<dyn StructureDdlTab>`).
#[derive(Clone)]
pub struct DdlTabHandle(Shared);

impl DdlTabHandle {
    /// The DDL tab of `editor`, while it has one.
    pub fn of(editor: &Entity<StructureEditor>, cx: &App) -> Option<Self> {
        let registry = cx.try_global::<DdlTabRegistry>()?;
        registry.0.get(&editor.entity_id())?.upgrade().map(Self)
    }

    /// The editor, while the tab is visible and not force-loading.
    pub fn editor(&self) -> Option<Entity<SqlEditor>> {
        self.0.borrow().editor()
    }

    /// The editor's text.
    pub fn document(&self, cx: &App) -> Option<String> {
        self.editor().map(|editor| editor.read(cx).text(cx))
    }

    /// `ddlContent` / `ddlDraft`.
    pub fn edit(&self) -> DdlEdit {
        self.0.borrow().edit.clone()
    }

    /// `ddlFetched`.
    pub fn is_fetched(&self) -> bool {
        self.0.borrow().fetched
    }

    /// `ddlLoading`.
    pub fn is_loading(&self) -> bool {
        self.0.borrow().loading
    }

    /// The viewport kept for the next editor build.
    pub fn kept_scroll(&self) -> Option<StructureViewport> {
        self.0.borrow().scroll
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn edit(content: &str, draft: Option<&str>) -> DdlEdit {
        DdlEdit { content: content.to_string(), draft: draft.map(str::to_string) }
    }

    fn draft(value: serde_json::Value) -> StructureEditorDraft {
        serde_json::from_value(value).expect("draft")
    }

    /// `TSE:198-200`: `ddlDraft ?? (ddlContent || emptyReadonly)`; an empty draft is still a draft.
    #[test]
    fn document_prefers_draft_then_content_then_empty_text() {
        assert_eq!(ddl_editor_document(&edit("CREATE TABLE t ()", Some("DROP TABLE t")), "No records"), "DROP TABLE t");
        assert_eq!(ddl_editor_document(&edit("CREATE TABLE t ()", None), "No records"), "CREATE TABLE t ()");
        assert_eq!(ddl_editor_document(&edit("", None), "No records"), "No records");
        assert_eq!(ddl_editor_document(&edit("CREATE TABLE t ()", Some("")), "No records"), "");
    }

    /// `TSE:352`.
    #[test]
    fn error_document_format() {
        assert_eq!(ddl_error_document("permission denied"), "-- Error: permission denied");
    }

    /// `TSE:3656-3657`: the script wins over the DDL; a blank text copies nothing.
    #[test]
    fn copy_prefers_the_edited_script() {
        assert_eq!(ddl_copy_text(&edit("CREATE TABLE t ()", Some("ALTER TABLE t"))), Some("ALTER TABLE t"));
        assert_eq!(ddl_copy_text(&edit("CREATE TABLE t ()", None)), Some("CREATE TABLE t ()"));
        assert_eq!(ddl_copy_text(&edit("CREATE TABLE t ()", Some("  \n"))), None);
        assert_eq!(ddl_copy_text(&edit("", None)), None);
    }

    /// `TSE:5148`: `ddlContent && !ddlSearchOpen`.
    #[test]
    fn toolbar_hides_while_search_is_open() {
        let loaded = edit("CREATE TABLE t ()", None);
        assert_eq!(ddl_toolbar(&loaded, false), (true, false));
        assert_eq!(ddl_toolbar(&loaded, true), (false, false));
        assert_eq!(ddl_toolbar(&edit("", None), false), (false, false), "no DDL, no bar");
    }

    /// `TSE:5149`: Reset needs `ddlDirty` (a trimmed difference), not only a draft.
    #[test]
    fn reset_shown_only_when_dirty() {
        assert_eq!(ddl_toolbar(&edit("CREATE TABLE t ()", Some("DROP TABLE t")), false), (true, true));
        assert_eq!(ddl_toolbar(&edit("CREATE TABLE t ()", Some("  CREATE TABLE t ()\n")), false), (true, false));
        assert_eq!(ddl_toolbar(&edit("CREATE TABLE t ()", Some("DROP TABLE t")), true), (false, false));
    }

    /// Review Focus 3, `TSE:1419-1425`: the script comes back with its baseline, so it reads as dirty
    /// against the DDL it was written over, and the DDL is not fetched again.
    #[test]
    fn restored_draft_keeps_script_and_baseline() {
        let restored = draft(json!({
            "initialized": true,
            "activeTab": "ddl",
            "ddlContent": "CREATE TABLE t (id int)",
            "ddlDraft": "ALTER TABLE t ADD c int",
        }));
        let (edit, fetched) = ddl_from_draft(Some(&restored));
        assert_eq!(edit.content, "CREATE TABLE t (id int)");
        assert_eq!(edit.draft.as_deref(), Some("ALTER TABLE t ADD c int"));
        assert!(edit.is_dirty());
        assert!(fetched);
    }

    /// `TSE:1421`: an empty or missing `ddlContent` leaves the DDL to be fetched; the script is kept.
    #[test]
    fn draft_without_content_is_not_fetched() {
        let restored = draft(json!({ "initialized": true, "ddlDraft": "ALTER TABLE t ADD c int" }));
        let (edit, fetched) = ddl_from_draft(Some(&restored));
        assert_eq!(edit.content, "");
        assert_eq!(edit.draft.as_deref(), Some("ALTER TABLE t ADD c int"));
        assert!(!fetched);
        let empty = draft(json!({ "initialized": true, "ddlContent": "" }));
        assert_eq!(ddl_from_draft(Some(&empty)), (DdlEdit { content: String::new(), draft: None }, false));
        assert_eq!(ddl_from_draft(None), (DdlEdit { content: String::new(), draft: None }, false));
    }
}
