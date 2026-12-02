//! The Object Source dialog (`ObjectSourceDialog.vue`, "OSD"; plan P3.5 Task 5): views the source
//! of a view, routine, trigger or sequence, and edits and saves it through the Task 4 service.
//!
//! Layout (`OSD:194-267`): `DialogContent` `h-[min(760px,viewport-2rem)] sm:max-w-[900px]`, a title,
//! one body (loading, error with Retry, edit editor with the save error under it, or the read-only
//! preview) and the footer Close, Copy, Edit View, Cancel Edit, Save Source. The width belongs to the
//! host that opens the dialog ([`OBJECT_SOURCE_DIALOG_WIDTH`]); the dialog emits
//! [`ObjectSourceDialogEvent::Close`] and the host closes it.
//!
//! Rulings:
//! - R10: `RoutineMetadataPanel` is not built. Vue feeds it only for Xugu (`OSD:102`), so the dialog
//!   always renders what Vue renders without metadata: the preview alone.
//! - R11: the edit editor is a [`SqlEditor`] without schema completion (Vue mounts a full
//!   `QueryEditor`, `OSD:212`). `Mod+S` (`saveSql`) in it saves (`@save`, `OSD:224`).
//!
//! Threading: the source load and the save run through the injected backend and ports (the app's
//! ones go through `services::runtime()`); nothing here blocks the foreground thread. A load that is
//! no longer the newest is dropped (`loadSerial`, `OSD:63`, `:100`).

use std::rc::Rc;
use std::time::Duration;

use dbx_core::db::ObjectSourceKind;
use dbx_core::models::connection::{ConnectionConfig, DatabaseType};
use dbx_core::object_source_sql::{build_editable_object_source, EditableObjectSourceSqlInput};
use futures::future::LocalBoxFuture;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    div, prelude::*, AsyncApp, ClipboardItem, Context, Entity, EventEmitter, FontWeight, SharedString, Subscription,
    Task, Window,
};
use serde_json::Value;

use super::service::{
    effective_type, format_save_error, load_with_routine_fallback, resolve_edit_draft, save_object_source,
    CoreObjectSourceBackend, CoreSavePorts, ObjectSourceBackend, ObjectSourceSavePorts, ObjectSourceTarget,
    SaveOutcome, SaveRequest,
};
use crate::connection_dialog::widgets::{button_frame, icon, icon_button, text_button, ButtonVariant};
use crate::connections::js::trim as js_trim;
use crate::ddl::display::format_ddl;
use crate::editor::{EditorBehavior, SqlEditor, TextChanged};
use crate::i18n::t;
use crate::icons::IconName;
use crate::query::executor::Executor;
use crate::query::result_pane::spinner;
use crate::settings::editor::EditorSettingsView;
use crate::sql_format::editing::applied_settings;
use crate::structure::metadata::Sequencer;
use crate::theme::{with_opacity, DbxTheme};
use crate::workspace::metrics::ds;
use crate::workspace::shortcuts::SaveSql;
use crate::workspace::title_bar::Toast;

/// `sm:max-w-[900px]` (`OSD:196`).
pub const OBJECT_SOURCE_DIALOG_WIDTH: f32 = 900.;
/// The `760px` of `h-[min(760px,calc(var(--dbx-viewport-height)-2rem))]` (`OSD:196`).
pub const OBJECT_SOURCE_DIALOG_HEIGHT: f32 = 760.;
/// `toast(t("objects.sourceReadOnly"), 3000)` (`OSD:110`, `:131`, `:147`).
const READ_ONLY_TOAST_MS: u64 = 3_000;
/// `toast(msg)`'s default duration (`useToast.ts:26`).
const DEFAULT_TOAST_MS: u64 = 2_000;

// ---------------------------------------------------------------------------------- pure state

/// What the dialog shows (`OSD:51-62`). `Default` is the all-empty state; the dialog starts from
/// `source_editable: true`, as Vue's `ref(true)`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SourceDialogState {
    pub loading: bool,
    pub error: Option<String>,
    /// The formatted source shown in the preview (`content`).
    pub content: String,
    /// The editable source (`editableText`).
    pub editable_text: String,
    pub editing: bool,
    /// The driver did not mark the source read-only (`result.editable !== false`).
    pub source_editable: bool,
    pub saving: bool,
    pub save_error: String,
    /// `resolvedObjectType`: the requested type, or the fallback it was found under.
    pub resolved_type: Option<ObjectSourceKind>,
}

/// Which footer buttons are drawn: `Some(enabled)` when shown (Close is always drawn).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SourceDialogFooter {
    pub copy: Option<bool>,
    pub edit: Option<bool>,
    pub cancel_edit: Option<bool>,
    pub save: Option<bool>,
}

impl SourceDialogState {
    /// `canEdit` (`OSD:65`): the driver allows it, and the *requested* type is not a sequence.
    pub fn can_edit(&self, requested: &ObjectSourceKind) -> bool {
        self.source_editable && *requested != ObjectSourceKind::Sequence
    }

    /// The footer (`OSD:249-266`): while viewing, Copy (needs content) and, when editable, Edit View
    /// (needs the editable text); while editing, Cancel Edit (not while saving) and Save Source (not
    /// while saving or with a blank draft).
    pub fn footer(&self, requested: &ObjectSourceKind, draft_blank: bool) -> SourceDialogFooter {
        if self.editing {
            return SourceDialogFooter {
                copy: None,
                edit: None,
                cancel_edit: Some(!self.saving),
                save: Some(!self.saving && !draft_blank),
            };
        }
        SourceDialogFooter {
            copy: Some(!self.content.is_empty()),
            edit: self.can_edit(requested).then(|| !self.editable_text.is_empty()),
            cancel_edit: None,
            save: None,
        }
    }

    /// The title's i18n key (`OSD:66`).
    pub fn title_key(&self) -> &'static str {
        if self.editing {
            "contextMenu.editView"
        } else {
            "contextMenu.viewSource"
        }
    }
}

// ------------------------------------------------------------------------------- dependencies

/// Builds the save's ports from the request (`CoreSavePorts::new` in the app, fakes in tests).
pub type SavePortsFactory = Rc<dyn Fn(&SaveRequest, AsyncApp) -> Box<dyn ObjectSourceSavePorts>>;

/// `formatSqlForDisplay(sql, dialect, settings)` (`OSD:104`): the text, the connection's type and the
/// applied `sqlFormatter` setting. A failure keeps the text.
pub type DisplayFormatter = Rc<dyn Fn(String, Option<DatabaseType>, Value) -> LocalBoxFuture<'static, String>>;

/// What the dialog loads and saves through.
#[derive(Clone)]
pub struct DialogDeps {
    pub backend: Rc<dyn ObjectSourceBackend>,
    pub ports: SavePortsFactory,
    pub formatter: DisplayFormatter,
}

impl DialogDeps {
    /// A backend and a ports factory, with the app's SQL formatter.
    pub fn new(backend: Rc<dyn ObjectSourceBackend>, ports: SavePortsFactory) -> Self {
        Self { backend, ports, formatter: Rc::new(|sql, db, settings| Box::pin(format_ddl(sql, db, settings))) }
    }

    /// The app's: the executor loads the source and runs the save.
    pub fn core(executor: Executor) -> Self {
        let backend: Rc<dyn ObjectSourceBackend> = Rc::new(CoreObjectSourceBackend::new(executor.clone()));
        let ports: SavePortsFactory =
            Rc::new(move |request, cx| Box::new(CoreSavePorts::new(executor.clone(), request, cx)));
        Self::new(backend, ports)
    }

    /// Replaces the display formatter (tests).
    pub fn with_formatter(mut self, formatter: DisplayFormatter) -> Self {
        self.formatter = formatter;
        self
    }
}

// ---------------------------------------------------------------------------------- the dialog

/// What the dialog tells its host.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObjectSourceDialogEvent {
    /// `emit("saved")` (`OSD:180`): the source was saved.
    Saved,
    /// Close, or the X: the host closes the dialog (`update:open false`).
    Close,
}

impl EventEmitter<ObjectSourceDialogEvent> for ObjectSourceDialog {}

pub struct ObjectSourceDialog {
    target: ObjectSourceTarget,
    config: ConnectionConfig,
    /// The connection's effective type (`props.databaseType`).
    db_type: DatabaseType,
    initial_editing: bool,
    deps: DialogDeps,
    state: SourceDialogState,
    /// The read-only preview, keyed to the target (`OSD:231`): one per dialog.
    preview: Entity<SqlEditor>,
    /// The edit editor, alive while editing.
    draft: Option<Entity<SqlEditor>>,
    load_seq: Sequencer,
    load_task: Option<Task<()>>,
    /// The host's "saved" handling, run by the save task even when the dialog is gone.
    on_saved: Option<SavedHook>,
    _draft_subscription: Option<Subscription>,
}

/// What runs after a successful save, whether or not the dialog is still open.
pub type SavedHook = Rc<dyn Fn(&mut gpui_kit::App)>;

impl ObjectSourceDialog {
    /// Opens on `target` and starts the load (`watch(.., { immediate: true })`, `OSD:69-75`).
    /// `initial_editing` is `props.initialEditing`. Deviation from the brief's signature: the
    /// backend and the save ports come in one [`DialogDeps`] (the save needs an executor too).
    pub fn new(
        target: ObjectSourceTarget,
        initial_editing: bool,
        config: ConnectionConfig,
        deps: DialogDeps,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let db_type = effective_type(&config);
        let preview = new_preview_editor(window, cx);
        let state = SourceDialogState {
            source_editable: true,
            resolved_type: Some(target.object_type.clone()),
            ..SourceDialogState::default()
        };
        let mut dialog = Self {
            target,
            config,
            db_type,
            initial_editing,
            deps,
            state,
            preview,
            draft: None,
            load_seq: Sequencer::default(),
            load_task: None,
            on_saved: None,
            _draft_subscription: None,
        };
        let next_editing = dialog.default_next_editing();
        dialog.load(next_editing, window, cx);
        dialog
    }

    pub fn state(&self) -> &SourceDialogState {
        &self.state
    }

    /// The host's `@saved` handler (`CT:2733`, `APP:4035`). Unlike [`ObjectSourceDialogEvent::Saved`],
    /// it still runs when the dialog was closed while its save ran: Vue's dialog stays mounted after
    /// `update:open false`, so its `saveSource` promise ends and emits `saved` (review B1).
    pub fn set_on_saved(&mut self, hook: SavedHook) {
        self.on_saved = Some(hook);
    }

    pub fn target(&self) -> &ObjectSourceTarget {
        &self.target
    }

    /// The read-only preview editor.
    pub fn preview_editor(&self) -> &Entity<SqlEditor> {
        &self.preview
    }

    /// The edit editor while editing.
    pub fn draft_editor(&self) -> Option<&Entity<SqlEditor>> {
        self.draft.as_ref()
    }

    /// The draft's text (`draft`); empty when not editing.
    pub fn draft_text(&self, cx: &gpui_kit::App) -> String {
        self.draft.as_ref().map(|draft| draft.read(cx).text(cx)).unwrap_or_default()
    }

    /// The footer for the current state (`draft.trim()` blank rule).
    pub fn footer(&self, cx: &gpui_kit::App) -> SourceDialogFooter {
        self.state.footer(&self.target.object_type, js_trim(&self.draft_text(cx)).is_empty())
    }

    /// `loadSource()`'s default argument (`OSD:77`): `props.initialEditing && canEdit`.
    fn default_next_editing(&self) -> bool {
        self.initial_editing && self.state.can_edit(&self.target.object_type)
    }

    /// `loadSource(nextEditing)` (`OSD:77-117`): clears the state, loads the source with the routine
    /// fallback, builds the editable text and the formatted preview, and enters edit mode when
    /// asked and allowed (else toasts `objects.sourceReadOnly`). A load that is no longer the
    /// newest changes nothing.
    pub fn load(&mut self, next_editing: bool, window: &mut Window, cx: &mut Context<Self>) {
        let serial = self.load_seq.begin();
        let resolved = self.state.resolved_type.clone();
        self.state =
            SourceDialogState { loading: true, source_editable: true, resolved_type: resolved, ..Default::default() };
        self.draft = None;
        self._draft_subscription = None;
        self.preview.update(cx, |editor, cx| editor.set_text("", window, cx));
        cx.notify();

        let (backend, target, db) = (self.deps.backend.clone(), self.target.clone(), self.db_type);
        let formatter = self.deps.formatter.clone();
        let settings = applied_settings(cx.try_global::<EditorSettingsView>());
        // The older load keeps running and its answer is dropped by the serial (`OSD:100`), as Vue's promise.
        if let Some(previous) = self.load_task.take() {
            previous.detach();
        }
        self.load_task = Some(cx.spawn_in(window, async move |this, cx| {
            let loaded = load_with_routine_fallback(&*backend, &target).await;
            let outcome = match loaded {
                Err(message) => Err(message),
                Ok(loaded) => {
                    let schema = target.load_schema().to_string();
                    let editable = build_editable_object_source(EditableObjectSourceSqlInput {
                        database_type: db,
                        object_type: loaded.object_type.clone(),
                        schema: Some(schema),
                        name: target.name.clone(),
                        source: loaded.raw.source.clone(),
                    });
                    let current = this.update(cx, |this, _| this.load_seq.is_current(serial)).unwrap_or(false);
                    if !current {
                        return;
                    }
                    let formatted = formatter(editable.clone(), Some(db), settings).await;
                    Ok((loaded.object_type, loaded.raw.editable != Some(false), editable, formatted))
                }
            };
            let _ = this.update_in(cx, |this, window, cx| {
                if !this.load_seq.is_current(serial) {
                    return;
                }
                this.finish_load(outcome, next_editing, window, cx);
            });
        }));
    }

    fn finish_load(
        &mut self,
        outcome: Result<(ObjectSourceKind, bool, String, String), String>,
        next_editing: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.state.loading = false;
        match outcome {
            Err(message) => self.state.error = Some(message),
            Ok((resolved, editable_allowed, editable, formatted)) => {
                self.state.resolved_type = Some(resolved.clone());
                self.state.source_editable = editable_allowed;
                self.state.editable_text = editable.clone();
                self.state.content = formatted.clone();
                self.preview.update(cx, |editor, cx| editor.set_text(&formatted, window, cx));
                let can_edit = self.state.can_edit(&self.target.object_type);
                if next_editing && can_edit {
                    let draft = resolve_edit_draft(Some(self.db_type), &resolved, &formatted, &editable);
                    self.begin_editing(&draft, window, cx);
                } else if next_editing {
                    Toast::show(t(cx, "objects.sourceReadOnly"), Duration::from_millis(READ_ONLY_TOAST_MS), cx);
                }
            }
        }
        cx.notify();
    }

    fn begin_editing(&mut self, draft: &str, window: &mut Window, cx: &mut Context<Self>) {
        let editor = new_draft_editor(draft, self.db_type, window, cx);
        self._draft_subscription = Some(cx.subscribe(&editor, |_, _, _: &TextChanged, cx| cx.notify()));
        self.draft = Some(editor);
        self.state.save_error.clear();
        self.state.editing = true;
    }

    /// `editSource` (`OSD:129-137`).
    pub fn edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.state.can_edit(&self.target.object_type) || self.state.editable_text.is_empty() {
            if !self.state.can_edit(&self.target.object_type) {
                Toast::show(t(cx, "objects.sourceReadOnly"), Duration::from_millis(READ_ONLY_TOAST_MS), cx);
            }
            return;
        }
        let resolved = self.resolved_type();
        let draft = resolve_edit_draft(Some(self.db_type), &resolved, &self.state.content, &self.state.editable_text);
        self.begin_editing(&draft, window, cx);
        cx.notify();
    }

    /// `cancelEditSource` (`OSD:139-143`). Not while a save runs (the button is disabled).
    pub fn cancel_edit(&mut self, cx: &mut Context<Self>) {
        if self.state.saving {
            return;
        }
        self.state.editing = false;
        self.state.save_error.clear();
        self.draft = None;
        self._draft_subscription = None;
        cx.notify();
    }

    /// `copySource` (`OSD:119-127`): the formatted content to the clipboard, then `grid.copied`.
    /// The write cannot fail (`write_to_clipboard` has no error), so `grid.copyFailed` is not shown.
    pub fn copy(&mut self, cx: &mut Context<Self>) {
        if self.state.content.is_empty() {
            return;
        }
        cx.write_to_clipboard(ClipboardItem::new_string(self.state.content.clone()));
        Toast::show(t(cx, "grid.copied"), Duration::from_millis(DEFAULT_TOAST_MS), cx);
    }

    /// `saveSource` (`OSD:145-187`): a read-only source toasts; a blank draft does nothing;
    /// otherwise the service builds the statements, guards them and runs them. Saved toasts
    /// `objects.sourceSaved`, tells the host and reloads in view mode; a cancelled guard keeps
    /// editing silently; a failure shows under the editor (with the PostgreSQL view hint).
    pub fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.state.can_edit(&self.target.object_type) {
            Toast::show(t(cx, "objects.sourceReadOnly"), Duration::from_millis(READ_ONLY_TOAST_MS), cx);
            return;
        }
        let draft = self.draft_text(cx);
        if self.state.saving || js_trim(&draft).is_empty() {
            return;
        }
        self.state.saving = true;
        self.state.save_error.clear();
        cx.notify();
        let schema = self.target.load_schema().to_string();
        let request = SaveRequest {
            config: self.config.clone(),
            database: self.target.database.clone(),
            catalog: self.target.catalog.clone(),
            build_schema: schema.clone(),
            exec_schema: Some(schema),
            name: self.target.name.clone(),
            object_type: self.resolved_type(),
            source: draft,
        };
        let factory = self.deps.ports.clone();
        let on_saved = self.on_saved.clone();
        // Detached: closing the dialog must not drop a save between its statements (a MySQL routine
        // is DROP then CREATE). Vue does not block the close while saving (`OSD:189-195`, the
        // footer's Close stays enabled), so the save ends in the background (review B1).
        cx.spawn_in(window, async move |this, cx| {
            let mut ports = factory(&request, AsyncApp::clone(cx));
            let outcome = save_object_source(request, &mut *ports).await;
            let saved = outcome == SaveOutcome::Saved;
            let open = this.update_in(cx, |this, window, cx| this.finish_save(outcome, window, cx)).is_ok();
            if !saved {
                // A failure after the close is silent, as Vue's `saveError` on a hidden dialog.
                return;
            }
            // The app, not the window: the hook runs even if the window went with the dialog.
            let app: &AsyncApp = cx;
            let _ = app.update(|cx| {
                if !open {
                    // `toast(t("objects.sourceSaved"))` (`OSD:179`): the toast is the app's, not the dialog's.
                    Toast::show(t(cx, "objects.sourceSaved"), Duration::from_millis(DEFAULT_TOAST_MS), cx);
                }
                if let Some(hook) = on_saved {
                    hook(cx);
                }
            });
        })
        .detach();
    }

    fn finish_save(&mut self, outcome: SaveOutcome, window: &mut Window, cx: &mut Context<Self>) {
        self.state.saving = false;
        match outcome {
            SaveOutcome::Saved => {
                Toast::show(t(cx, "objects.sourceSaved"), Duration::from_millis(DEFAULT_TOAST_MS), cx);
                cx.emit(ObjectSourceDialogEvent::Saved);
                self.load(false, window, cx);
            }
            SaveOutcome::Cancelled => {}
            SaveOutcome::Failed(message) => {
                let hint = t(cx, "objects.postgresViewColumnChangeHint");
                // `OSD:183` passes `props.objectType`: the requested type.
                self.state.save_error = format_save_error(&message, self.db_type, &self.target.object_type, &hint);
            }
        }
        cx.notify();
    }

    fn resolved_type(&self) -> ObjectSourceKind {
        self.state.resolved_type.clone().unwrap_or_else(|| self.target.object_type.clone())
    }

    /// Close or the X: the host closes the dialog.
    pub fn close(&mut self, cx: &mut Context<Self>) {
        cx.emit(ObjectSourceDialogEvent::Close);
    }

    /// Retry (`@click="loadSource()"`).
    pub fn retry(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let next_editing = self.default_next_editing();
        self.load(next_editing, window, cx);
    }
}

// ------------------------------------------------------------------------------------ editors

/// `force-word-wrap` (`OSD:222`).
fn forced_wrap_behavior(cx: &gpui_kit::App) -> EditorBehavior {
    let base =
        cx.try_global::<EditorSettingsView>().map_or_else(EditorBehavior::defaults, EditorBehavior::from_settings);
    EditorBehavior { word_wrap: true, ..base }
}

/// The read-only preview (`read-only`, `force-word-wrap`, `OSD:242-243`).
fn new_preview_editor(window: &mut Window, cx: &mut Context<ObjectSourceDialog>) -> Entity<SqlEditor> {
    let behavior = forced_wrap_behavior(cx);
    cx.new(|cx| {
        let mut editor = SqlEditor::with_behavior(&behavior, window, cx);
        editor.set_read_only(true, cx);
        editor
    })
}

/// The edit editor: no schema completion (R11), the connection's type, word wrap forced.
fn new_draft_editor(
    text: &str,
    db: DatabaseType,
    window: &mut Window,
    cx: &mut Context<ObjectSourceDialog>,
) -> Entity<SqlEditor> {
    let behavior = forced_wrap_behavior(cx);
    cx.new(|cx| {
        let mut editor = SqlEditor::with_behavior(&behavior, window, cx);
        editor.set_database_type(Some(db), cx);
        editor.set_text(text, window, cx);
        editor
    })
}

// -------------------------------------------------------------------------------------- render

impl gpui_kit::Render for ObjectSourceDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let footer = self.footer(cx);
        let title: SharedString = format!("{} - {}", t(cx, self.state.title_key()), self.target.name).into();
        // `h-[min(760px,calc(var(--dbx-viewport-height)-2rem))]`.
        let available = window.viewport_size().height - ds(32.).to_pixels(window.rem_size());
        let wanted = ds(OBJECT_SOURCE_DIALOG_HEIGHT).to_pixels(window.rem_size());
        let height = if available < wanted { available } else { wanted };

        let body = if self.state.loading {
            self.render_loading(&theme, cx)
        } else if let Some(error) = self.state.error.clone() {
            self.render_error(error, &theme, cx)
        } else if self.state.editing {
            self.render_editor(&theme)
        } else {
            self.render_preview(&theme)
        };

        let footer_row = h_flex()
            .debug_selector(|| "object-source-footer".into())
            .w_full()
            .flex_wrap()
            .justify_end()
            .gap(ds(8.))
            .p(ds(16.))
            .border_t_1()
            .border_color(theme.border)
            .bg(with_opacity(theme.muted, 0.5))
            .child(
                text_button("object-source-close", t(cx, "common.close"), ButtonVariant::Outline, false, &theme)
                    .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
            )
            .when_some(footer.copy, |row, enabled| {
                row.child(
                    footer_button("object-source-copy", ButtonVariant::Outline, enabled, &theme)
                        .child(icon(IconName::Clipboard, 16., theme.foreground))
                        .child(t(cx, "grid.copy"))
                        .when(enabled, |button| button.on_click(cx.listener(|this, _, _, cx| this.copy(cx)))),
                )
            })
            .when_some(footer.edit, |row, enabled| {
                row.child(
                    footer_button("object-source-edit", ButtonVariant::Outline, enabled, &theme)
                        // Lucide `PencilLine`; the icon set has `Pencil` (gap row).
                        .child(icon(IconName::Pencil, 16., theme.foreground))
                        .child(t(cx, "contextMenu.editView"))
                        .when(enabled, |button| {
                            button.on_click(cx.listener(|this, _, window, cx| this.edit(window, cx)))
                        }),
                )
            })
            .when_some(footer.cancel_edit, |row, enabled| {
                row.child(
                    footer_button("object-source-cancel-edit", ButtonVariant::Outline, enabled, &theme)
                        .child(t(cx, "objects.cancelEdit"))
                        .when(enabled, |button| button.on_click(cx.listener(|this, _, _, cx| this.cancel_edit(cx)))),
                )
            })
            .when_some(footer.save, |row, enabled| {
                let saving = self.state.saving;
                row.child(
                    footer_button("object-source-save", ButtonVariant::Default, enabled, &theme)
                        .when(saving, |button| {
                            button.child(spinner("object-source-save-spinner", 16., theme.primary_foreground))
                        })
                        .child(t(cx, "objects.saveSource"))
                        .when(enabled, |button| {
                            button.on_click(cx.listener(|this, _, window, cx| this.save(window, cx)))
                        }),
                )
            });

        v_flex()
            .debug_selector(|| "object-source-dialog".into())
            .relative()
            .w_full()
            .h(height)
            .min_w_0()
            .overflow_hidden()
            .text_size(ds(14.))
            .line_height(ds(20.))
            // `@save="saveSource"` (`OSD:224`): Mod+S in the edit editor. Anywhere else it keeps going.
            .on_action(cx.listener(|this, _: &SaveSql, window, cx| {
                if this.state.editing {
                    this.save(window, cx);
                } else {
                    cx.propagate();
                }
            }))
            .child(
                div()
                    .debug_selector(|| "object-source-title".into())
                    .px(ds(16.))
                    .pt(ds(16.))
                    .text_size(ds(16.))
                    .line_height(ds(16.))
                    .font_weight(FontWeight::MEDIUM)
                    .child(title),
            )
            .child(div().flex_1().min_h_0().flex().flex_col().p(ds(16.)).child(body))
            .child(footer_row)
            .child(
                div().absolute().top(ds(8.)).right(ds(8.)).child(
                    icon_button("object-source-x", IconName::X, 28., 16., ButtonVariant::Ghost, false, &theme)
                        .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
                ),
            )
    }
}

/// A footer `Button` (`h-8 px-2.5 gap-1.5`): disabled draws at half opacity and takes no click.
fn footer_button(
    id: &'static str,
    variant: ButtonVariant,
    enabled: bool,
    theme: &DbxTheme,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    button_frame(id, variant, !enabled, theme).h(ds(32.)).px(ds(10.)).gap(ds(6.))
}

impl ObjectSourceDialog {
    /// `OSD:201-204`.
    fn render_loading(&self, theme: &DbxTheme, cx: &mut Context<Self>) -> gpui_kit::AnyElement {
        h_flex()
            .debug_selector(|| "object-source-loading".into())
            .flex_1()
            .min_h_0()
            .items_center()
            .justify_center()
            .gap(ds(8.))
            .text_size(ds(14.))
            .text_color(theme.muted_foreground)
            .child(spinner("object-source-loading-spinner", 16., theme.muted_foreground))
            .child(t(cx, "common.loading"))
            .into_any_element()
    }

    /// `OSD:205-211`: the message and Retry (`size="sm"`: `h-7 gap-1 px-2.5 text-[0.8rem]`).
    fn render_error(&self, error: String, theme: &DbxTheme, cx: &mut Context<Self>) -> gpui_kit::AnyElement {
        v_flex()
            .debug_selector(|| "object-source-error".into())
            .flex_1()
            .min_h_0()
            .items_center()
            .justify_center()
            .gap(ds(12.))
            .text_size(ds(14.))
            .child(div().text_color(theme.destructive).child(error))
            .child(
                button_frame("object-source-retry", ButtonVariant::Outline, false, theme)
                    .h(ds(28.))
                    .px(ds(10.))
                    .gap(ds(4.))
                    .text_size(ds(12.8))
                    .child(icon(IconName::RefreshCw, 14., theme.foreground))
                    .child(t(cx, "common.retry"))
                    .on_click(cx.listener(|this, _, window, cx| this.retry(window, cx))),
            )
            .into_any_element()
    }

    /// `OSD:212-229`: the editor and, under it, the save error (`text-xs text-destructive`, a top
    /// border, `px-3 py-2`, wrapping).
    fn render_editor(&self, theme: &DbxTheme) -> gpui_kit::AnyElement {
        let save_error = self.state.save_error.clone();
        v_flex()
            .debug_selector(|| "object-source-editor".into())
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .rounded(ds(4.))
            .border_1()
            .border_color(theme.border)
            .when_some(self.draft.clone(), |column, draft| column.child(div().flex_1().min_h_0().w_full().child(draft)))
            .when(!save_error.is_empty(), |column| {
                column.child(
                    div()
                        .debug_selector(|| "object-source-save-error".into())
                        .flex_shrink_0()
                        .w_full()
                        .border_t_1()
                        .border_color(theme.border)
                        .px(ds(12.))
                        .py(ds(8.))
                        .text_size(ds(12.))
                        .line_height(ds(16.))
                        .text_color(theme.destructive)
                        .child(save_error),
                )
            })
            .into_any_element()
    }

    /// `OSD:230-247`: the read-only preview. R10: no routine panel above it.
    fn render_preview(&self, theme: &DbxTheme) -> gpui_kit::AnyElement {
        v_flex()
            .flex_1()
            .min_h_0()
            .gap(ds(12.))
            .overflow_hidden()
            .child(
                div()
                    .debug_selector(|| "object-source-preview".into())
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_hidden()
                    .rounded(ds(4.))
                    .border_1()
                    .border_color(theme.border)
                    .child(self.preview.clone()),
            )
            .into_any_element()
    }
}
