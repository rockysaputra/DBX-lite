//! The Shortcuts tab (`EditorSettingsDialog.vue` `SD:7496-7638`) and the SQL shortcut dialog
//! (`SD:9646-9706`).
//!
//! - A search box (`shortcutSearchQuery`, `filteredShortcutDefinitions` `SD:1543-1551`) over the 78
//!   registry rows: label, scope badge, the read-only pill, and on hover Pencil (record),
//!   RotateCcw (reset to `defaultShortcut`, Ruling R3) and X (clear, only when bound).
//! - Recording (`onShortcutKeydown` `SD:2147-2160`): every key is swallowed (a keystroke
//!   interceptor, ahead of every binding); Escape cancels; a modifier alone is ignored;
//!   `openDataInNewTab` records a modifier alone.
//! - Conflicts (`shortcutConflicts` `SD:1509`) show inline; Apply is blocked only when the shortcut
//!   draft changed and a conflict exists (`hasBlockingShortcutConflicts` `SD:1556-1560`), through
//!   [`ApplyBlocker::ShortcutConflict`].
//! - The SQL shortcuts block saves at once (`commitSqlShortcuts` `SD:1155-1166`), never through
//!   Apply, and the tab's Reset Defaults leaves it alone.

use crate::workspace::metrics::ds;
use std::time::Duration;

use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::{ClickEvent, Entity, Keystroke};
use serde_json::{Map, Value};

use super::appearance::{hint, switch};
use super::*;
use crate::settings::draft::ApplyBlocker;
use crate::settings::editor::Platform;
use crate::shortcuts::keys::{event_to_modifier_only_shortcut_for, KeyEvent, KeyEventLike};
use crate::shortcuts::registry::{definition, definitions, ShortcutDef};
use crate::shortcuts::sql_shortcuts::{
    has_sql_shortcut_conflicts, normalize_sql_shortcuts, sql_shortcut_conflicts, sql_shortcuts_value, SqlShortcut,
    SQL_SHORTCUT_TABLE_TOKEN,
};
use crate::shortcuts::{conflicting_ids, event_to_shortcut, format_display};
use crate::workspace::title_bar::Toast;

/// `toast(t("settings.shortcutConflict"), 3000)`.
const CONFLICT_TOAST: Duration = Duration::from_millis(3000);

// ------------------------------------------------------------------ pure logic

/// What a key press does to the recorder (`onShortcutKeydown`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RecorderKey {
    /// Escape: recording stops, nothing changes.
    Cancel,
    /// No shortcut (a modifier alone, a plain character, composition): keep recording.
    Ignore,
    /// The new shortcut; recording stops.
    Record(String),
}

/// `onShortcutKeydown(actionId, event)` while recording `def` (the key is swallowed either way).
pub fn recorder_key(def: &ShortcutDef, event: &KeyEventLike, platform: Platform) -> RecorderKey {
    if event.key == "Escape" {
        return RecorderKey::Cancel;
    }
    let shortcut = if def.modifier_only {
        event_to_modifier_only_shortcut_for(event, platform)
    } else {
        event_to_shortcut(event, platform)
    };
    shortcut.map_or(RecorderKey::Ignore, RecorderKey::Record)
}

/// `onSqlShortcutBindingKeydown`: the dialog's recorder (always `eventToShortcut`).
pub fn sql_recorder_key(event: &KeyEventLike, platform: Platform) -> RecorderKey {
    if event.key == "Escape" {
        return RecorderKey::Cancel;
    }
    event_to_shortcut(event, platform).map_or(RecorderKey::Ignore, RecorderKey::Record)
}

/// `filteredShortcutDefinitions`: the ids whose id, label, scope label or pill text contains the
/// trimmed, lower-cased query; all of them for an empty query.
pub fn filtered_ids(
    query: &str,
    shortcuts: &Map<String, Value>,
    platform: Platform,
    translate: &dyn Fn(&str) -> String,
) -> Vec<&'static str> {
    let query = query.trim().to_lowercase();
    definitions()
        .iter()
        .filter(|def| {
            if query.is_empty() {
                return true;
            }
            let pill = format_display(shortcuts.get(def.id).and_then(Value::as_str).unwrap_or(""), platform);
            [def.id.to_string(), translate(def.label_key), translate(def.scope.label_key()), pill]
                .iter()
                .any(|value| value.to_lowercase().contains(&query))
        })
        .map(|def| def.id)
        .collect()
}

/// `resetShortcut`: the registry's `defaultShortcut` (Ruling R3), not the platform default.
pub fn reset_one(shortcuts: &mut Map<String, Value>, id: &str) {
    if let Some(def) = definition(id) {
        shortcuts.insert(id.to_string(), Value::from(def.default_shortcut));
    }
}

/// `clearShortcut`.
pub fn clear_one(shortcuts: &mut Map<String, Value>, id: &str) {
    shortcuts.insert(id.to_string(), Value::from(""));
}

/// `hasBlockingShortcutConflicts`: the shortcut draft (either list) changed and a conflict exists.
pub fn blocks_apply(
    shortcuts: &Map<String, Value>,
    base_shortcuts: &Map<String, Value>,
    sql: &[SqlShortcut],
    base_sql: &[SqlShortcut],
    platform: Platform,
) -> bool {
    let touched = shortcuts != base_shortcuts || sql != base_sql;
    touched
        && (!conflicting_ids(shortcuts, platform).is_empty() || has_sql_shortcut_conflicts(sql, shortcuts, platform))
}

/// The SQL shortcut dialog's form (`sqlShortcutForm`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SqlShortcutForm {
    pub label: String,
    pub shortcut: String,
    pub sql: String,
}

impl SqlShortcutForm {
    /// `openAddSqlShortcutDialog`.
    pub fn add() -> Self {
        SqlShortcutForm { sql: format!("SELECT * FROM {SQL_SHORTCUT_TABLE_TOKEN}"), ..Self::default() }
    }

    /// `openEditSqlShortcutDialog`.
    pub fn edit(action: &SqlShortcut) -> Self {
        SqlShortcutForm { label: action.label.clone(), shortcut: action.shortcut.clone(), sql: action.sql.clone() }
    }
}

/// What `saveSqlShortcut` does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SqlSave {
    /// `settings.sqlShortcutsLabelRequired`; the dialog stays open.
    LabelRequired,
    /// The conflict toast; nothing is saved and the dialog stays open.
    Conflict,
    /// The new list, committed at once; the dialog closes.
    Saved(Vec<SqlShortcut>),
}

/// `saveSqlShortcut` (`SD:1067-1097`). `new_id` is `uuid()` for an added item.
pub fn save_sql_shortcut(
    list: &[SqlShortcut],
    editing_id: Option<&str>,
    form: &SqlShortcutForm,
    editor: &Map<String, Value>,
    platform: Platform,
    new_id: impl FnOnce() -> String,
) -> SqlSave {
    let label = form.label.trim();
    if label.is_empty() {
        return SqlSave::LabelRequired;
    }
    let payload = SqlShortcut {
        id: editing_id.map(str::to_string).unwrap_or_else(new_id),
        label: label.to_string(),
        shortcut: form.shortcut.trim().to_string(),
        sql: form.sql.clone(),
        enabled: true,
    };
    let next: Vec<SqlShortcut> = match editing_id {
        Some(id) => {
            list.iter()
                .map(|item| {
                    if item.id == id {
                        SqlShortcut { enabled: item.enabled, ..payload.clone() }
                    } else {
                        item.clone()
                    }
                })
                .collect()
        }
        None => list.iter().cloned().chain(std::iter::once(payload)).collect(),
    };
    if has_sql_shortcut_conflicts(&next, editor, platform) {
        return SqlSave::Conflict;
    }
    SqlSave::Saved(next)
}

/// `setSqlShortcutEnabled` (`SD:1099-1111`): `None` for an unknown id, `Some(Err(()))` for an enable
/// that would conflict (toast, nothing saved), else the new list.
pub fn set_sql_shortcut_enabled(
    list: &[SqlShortcut],
    id: &str,
    enabled: bool,
    editor: &Map<String, Value>,
    platform: Platform,
) -> Option<Result<Vec<SqlShortcut>, ()>> {
    list.iter().position(|item| item.id == id)?;
    let next: Vec<SqlShortcut> = list
        .iter()
        .map(|item| if item.id == id { SqlShortcut { enabled, ..item.clone() } } else { item.clone() })
        .collect();
    if enabled && has_sql_shortcut_conflicts(&next, editor, platform) {
        return Some(Err(()));
    }
    Some(Ok(next))
}

fn object(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

/// Recomputes [`ApplyBlocker::ShortcutConflict`] from the draft (`hasBlockingShortcutConflicts`).
pub fn refresh_shortcut_blocker(draft: &mut SettingsDraft) {
    let platform = draft.base_editor().platform();
    let shortcuts = object(draft.value("shortcuts"));
    let base_shortcuts = object(draft.base_editor().normalized("shortcuts"));
    let sql = normalize_sql_shortcuts(Some(&draft.value("sqlShortcuts")));
    let base_sql = draft.base_editor().sql_shortcuts();
    let blocked = blocks_apply(&shortcuts, &base_shortcuts, &sql, &base_sql, platform);
    draft.set_blocker(ApplyBlocker::ShortcutConflict, blocked);
}

// ------------------------------------------------------------------ state

/// The SQL shortcut dialog (`sqlShortcutDialogOpen`).
pub struct SqlShortcutDialog {
    /// `sqlShortcutEditingId`.
    pub editing_id: Option<String>,
    pub label: Entity<InputState>,
    pub sql: Entity<TextareaState>,
    /// `sqlShortcutForm.shortcut`.
    pub shortcut: String,
    /// `sqlShortcutFormLabelError`.
    pub label_error: bool,
    /// `editingSqlShortcutInputId === "dialog"`.
    pub recording: bool,
}

/// The tab's own state.
pub struct ShortcutsTab {
    search: Entity<InputState>,
    /// `editingShortcutId`.
    pub editing: Option<&'static str>,
    pub sql_dialog: Option<SqlShortcutDialog>,
    /// A delete confirm is open (`window.confirm`).
    confirming_delete: bool,
    _subscriptions: Vec<Subscription>,
}

impl ShortcutsTab {
    pub fn new(window: &mut Window, cx: &mut Context<SettingsPage>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(t(cx, "settings.shortcutSearchPlaceholder")));
        let page = cx.weak_entity();
        let subscriptions = vec![
            cx.subscribe(&search, |_, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            }),
            // Every key is swallowed while a recorder listens, ahead of every key binding.
            cx.intercept_keystrokes(move |event, window, cx| {
                let Some(page) = page.upgrade() else { return };
                if page.update(cx, |page, cx| page.shortcut_recorder_key(&event.keystroke, window, cx)) {
                    cx.stop_propagation();
                }
            }),
        ];
        ShortcutsTab {
            search,
            editing: None,
            sql_dialog: None,
            confirming_delete: false,
            _subscriptions: subscriptions,
        }
    }

    pub fn query(&self, cx: &App) -> String {
        self.search.read(cx).value().to_string()
    }
}

// ------------------------------------------------------------------ the page

impl SettingsPage {
    pub(super) fn ensure_shortcuts_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.shortcuts_tab.is_none() {
            self.shortcuts_tab = Some(ShortcutsTab::new(window, cx));
            self.draft.on_reset(SettingsCategory::Shortcuts, refresh_shortcut_blocker);
        }
    }

    pub(super) fn draft_shortcuts(&self) -> Map<String, Value> {
        object(self.draft.value("shortcuts"))
    }

    fn draft_sql_shortcuts(&self) -> Vec<SqlShortcut> {
        normalize_sql_shortcuts(Some(&self.draft.value("sqlShortcuts")))
    }

    pub(super) fn platform(&self) -> Platform {
        self.draft.base_editor().platform()
    }

    /// Writes the shortcut draft (`editShortcuts.value = {...}`) and refreshes the blocker.
    fn edit_shortcuts(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut Map<String, Value>)) {
        let mut shortcuts = self.draft_shortcuts();
        f(&mut shortcuts);
        let draft = self.draft_mut(cx);
        draft.set_editor("shortcuts", Value::Object(shortcuts));
        refresh_shortcut_blocker(draft);
    }

    /// `focusShortcutInput`.
    pub fn start_recording(&mut self, id: &'static str, cx: &mut Context<Self>) {
        if let Some(tab) = self.shortcuts_tab.as_mut() {
            tab.editing = Some(id);
        }
        cx.notify();
    }

    /// `cancelShortcutEdit`.
    pub fn cancel_recording(&mut self, cx: &mut Context<Self>) {
        if let Some(tab) = self.shortcuts_tab.as_mut() {
            tab.editing = None;
        }
        cx.notify();
    }

    /// `resetShortcut`.
    pub fn reset_shortcut(&mut self, id: &str, cx: &mut Context<Self>) {
        self.edit_shortcuts(cx, |shortcuts| reset_one(shortcuts, id));
    }

    /// `clearShortcut`.
    pub fn clear_shortcut(&mut self, id: &str, cx: &mut Context<Self>) {
        self.edit_shortcuts(cx, |shortcuts| clear_one(shortcuts, id));
    }

    /// The keystroke interceptor: a recorder (a row's or the dialog's) takes every key. Returns
    /// whether the key was swallowed.
    fn shortcut_recorder_key(&mut self, keystroke: &Keystroke, _window: &mut Window, cx: &mut Context<Self>) -> bool {
        let platform = self.platform();
        let event = KeyEvent::from_keystroke(keystroke);
        let Some(tab) = self.shortcuts_tab.as_mut() else { return false };
        if let Some(dialog) = tab.sql_dialog.as_mut().filter(|dialog| dialog.recording) {
            match sql_recorder_key(&event.as_like(), platform) {
                RecorderKey::Cancel => dialog.recording = false,
                RecorderKey::Ignore => {}
                RecorderKey::Record(shortcut) => {
                    dialog.shortcut = shortcut;
                    dialog.recording = false;
                }
            }
            cx.notify();
            return true;
        }
        let Some(id) = tab.editing else { return false };
        let Some(def) = definition(id) else { return false };
        match recorder_key(def, &event.as_like(), platform) {
            RecorderKey::Cancel => tab.editing = None,
            RecorderKey::Ignore => {}
            RecorderKey::Record(shortcut) => {
                tab.editing = None;
                // `onShortcutChange`.
                self.edit_shortcuts(cx, |shortcuts| {
                    shortcuts.insert(id.to_string(), Value::from(shortcut));
                });
            }
        }
        cx.notify();
        true
    }

    // ---- SQL shortcuts

    /// `openAddSqlShortcutDialog` / `openEditSqlShortcutDialog`.
    pub fn open_sql_shortcut_dialog(
        &mut self,
        editing: Option<SqlShortcut>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let form = editing.as_ref().map_or_else(SqlShortcutForm::add, SqlShortcutForm::edit);
        let label = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t(cx, "settings.sqlShortcutsLabelPlaceholder"))
                .default_value(form.label.clone())
        });
        let sql = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(6, 12)
                .placeholder(t(cx, "settings.sqlShortcutsSqlPlaceholder"))
                .default_value(form.sql.clone())
        });
        if let Some(tab) = self.shortcuts_tab.as_mut() {
            tab.sql_dialog = Some(SqlShortcutDialog {
                editing_id: editing.map(|item| item.id),
                label,
                sql,
                shortcut: form.shortcut,
                label_error: false,
                recording: false,
            });
        }
        cx.notify();
    }

    pub fn close_sql_shortcut_dialog(&mut self, cx: &mut Context<Self>) {
        if let Some(tab) = self.shortcuts_tab.as_mut() {
            tab.sql_dialog = None;
        }
        cx.notify();
    }

    /// `saveSqlShortcut`.
    pub fn save_sql_shortcut_dialog(&mut self, cx: &mut Context<Self>) {
        let platform = self.platform();
        let list = self.draft_sql_shortcuts();
        let editor = self.draft_shortcuts();
        let Some(dialog) = self.shortcuts_tab.as_ref().and_then(|tab| tab.sql_dialog.as_ref()) else { return };
        let form = SqlShortcutForm {
            label: dialog.label.read(cx).value().to_string(),
            shortcut: dialog.shortcut.clone(),
            sql: dialog.sql.read(cx).value().to_string(),
        };
        let editing_id = dialog.editing_id.clone();
        match save_sql_shortcut(&list, editing_id.as_deref(), &form, &editor, platform, || {
            uuid::Uuid::new_v4().to_string()
        }) {
            SqlSave::LabelRequired => {
                if let Some(dialog) = self.shortcuts_tab.as_mut().and_then(|tab| tab.sql_dialog.as_mut()) {
                    dialog.label_error = true;
                }
                cx.notify();
            }
            SqlSave::Conflict => Toast::show(t(cx, "settings.shortcutConflict"), CONFLICT_TOAST, cx),
            SqlSave::Saved(next) => {
                if let Some(tab) = self.shortcuts_tab.as_mut() {
                    tab.sql_dialog = None;
                }
                self.commit_sql_shortcuts(next, cx);
            }
        }
    }

    /// `setSqlShortcutEnabled`.
    pub fn set_sql_shortcut_enabled(&mut self, id: &str, enabled: bool, cx: &mut Context<Self>) {
        let editor = self.draft_shortcuts();
        match set_sql_shortcut_enabled(&self.draft_sql_shortcuts(), id, enabled, &editor, self.platform()) {
            None => {}
            Some(Err(())) => Toast::show(t(cx, "settings.shortcutConflict"), CONFLICT_TOAST, cx),
            Some(Ok(next)) => self.commit_sql_shortcuts(next, cx),
        }
    }

    /// `confirmDeleteSqlShortcut` (Ruling Q4: the native confirm, awaited off the click).
    pub fn confirm_delete_sql_shortcut(&mut self, action: SqlShortcut, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.shortcuts_tab.as_mut() else { return };
        if tab.confirming_delete {
            return;
        }
        tab.confirming_delete = true;
        let message = t_args(cx, "settings.sqlShortcutsDeleteConfirm", &[("name", &action.label)]).to_string();
        let answer = crate::platform::confirm(&message, window, cx);
        cx.spawn_in(window, async move |page, cx| {
            let confirmed = answer.await;
            let _ = page.update(cx, |page, cx| {
                if let Some(tab) = page.shortcuts_tab.as_mut() {
                    tab.confirming_delete = false;
                }
                if confirmed {
                    // `deleteSqlShortcut`.
                    let next: Vec<SqlShortcut> =
                        page.draft_sql_shortcuts().into_iter().filter(|item| item.id != action.id).collect();
                    page.commit_sql_shortcuts(next, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// `commitSqlShortcuts` (`SD:1155-1166`): saved at once (`updateEditorSettingsAndPersist`), and the
    /// draft's base follows, so Apply and the unsaved-changes check do not see it. The keymap is
    /// rebound by the `EditorSettingsView` observers.
    pub fn commit_sql_shortcuts(&mut self, list: Vec<SqlShortcut>, cx: &mut Context<Self>) {
        let value = sql_shortcuts_value(&list);
        let draft = self.draft_mut(cx);
        draft.rebase_key("sqlShortcuts", value.clone());
        refresh_shortcut_blocker(draft);
        let Some(mut view) = cx.try_global::<EditorSettingsView>().cloned() else {
            cx.notify();
            return;
        };
        view.set_raw("sqlShortcuts", value);
        cx.set_global(view.clone());
        let storage = cx.try_global::<Services>().map(|services| services.storage.clone());
        let (Some(storage), Ok(runtime)) = (storage, crate::services::runtime()) else {
            cx.notify();
            return;
        };
        let job = runtime.spawn(crate::grid::settings::save_editor_record_latest(view, storage));
        cx.spawn(async move |_, cx| {
            let result = job.await.map_err(|error| error.to_string()).and_then(|result| result);
            if let Err(error) = result {
                // `applySettingsErrorToast`.
                eprintln!("DBX_GPUI sql-shortcuts-save-error {error}");
                let _ = cx.update(|cx| {
                    let message = t_args(cx, "settings.applyFailed", &[("error", &error)]);
                    Toast::show(message, Duration::from_millis(5000), cx);
                });
            }
        })
        .detach();
        cx.notify();
    }

    // ---- render

    /// The Shortcuts section (`SD:7496-7638`).
    pub(super) fn render_shortcuts(&mut self, theme: &DbxTheme, cx: &mut Context<Self>) -> impl IntoElement {
        refresh_shortcut_blocker(&mut self.draft);
        let platform = self.platform();
        let shortcuts = self.draft_shortcuts();
        let conflicts = conflicting_ids(&shortcuts, platform);
        let Some(tab) = self.shortcuts_tab.as_ref() else { return div().into_any_element() };
        let editing = tab.editing;
        let query = tab.query(cx);
        let search = tab.search.clone();
        let translate = |key: &str| t(cx, key).to_string();
        let ids = filtered_ids(&query, &shortcuts, platform, &translate);

        let search_box = div()
            .id("settings-shortcut-search")
            .debug_selector(|| "settings-shortcut-search".into())
            .relative()
            .child(
                svg()
                    .path(IconName::Search.path())
                    .absolute()
                    .top(ds(10.))
                    .left(ds(12.))
                    .size(ds(16.))
                    .text_color(theme.muted_foreground),
            )
            .child(Input::new(&search).h(ds(36.)).pl(ds(36.)).text_size(ds(14.)));

        let mut list = v_flex()
            .id("settings-shortcut-list")
            .debug_selector(|| "settings-shortcut-list".into())
            .overflow_hidden()
            .rounded(theme.radius_md)
            .border_1()
            .border_color(with_opacity(theme.border, 0.7))
            .bg(theme.background);
        if ids.is_empty() {
            list = list.child(
                div()
                    .px_3()
                    .py_8()
                    .text_center()
                    .text_size(ds(14.))
                    .text_color(theme.muted_foreground)
                    .child(t(cx, "settings.shortcutSearchNoResults")),
            );
        }
        for (index, id) in ids.iter().enumerate() {
            let value = shortcuts.get(*id).and_then(Value::as_str).unwrap_or("").to_string();
            let row = self.render_shortcut_row(
                id,
                &value,
                index == 0,
                editing == Some(id),
                conflicts.contains(id),
                true,
                theme,
                cx,
            );
            list = list.child(row);
        }

        v_flex()
            .id("settings-shortcuts")
            .debug_selector(|| "settings-shortcuts".into())
            .gap_2()
            .py_2()
            .child(search_box)
            .child(list)
            .child(self.render_sql_shortcuts(theme, cx))
            .into_any_element()
    }

    /// One shortcut row. The Shortcuts tab shows the scope badge; the Formatter tab's block
    /// (`SD:5774-5825`, Ruling R11) shares the row and the recorder but has no badge.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_shortcut_row(
        &self,
        id: &'static str,
        value: &str,
        first: bool,
        editing: bool,
        conflict: bool,
        scope_badge: bool,
        theme: &DbxTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let def = definition(id).expect("registry id");
        let platform = self.platform();
        let group: SharedString = format!("settings-shortcut-row-{id}").into();
        let pill_text = format_display(value, platform);
        let badge = div()
            .flex_shrink_0()
            .h(ds(20.))
            .px(ds(6.))
            .flex()
            .items_center()
            .rounded(theme.radius_md)
            .border_1()
            .border_color(with_opacity(theme.border, 0.6))
            .text_size(ds(11.))
            .text_color(theme.muted_foreground)
            .child(t(cx, def.scope.label_key()));
        let left = h_flex()
            .min_w_0()
            .flex_1()
            .gap_2()
            .child(label(t(cx, def.label_key)).min_w_0().truncate())
            .when(scope_badge, |left| left.child(badge));

        let placeholder = t(cx, "settings.shortcutPressShortcut");
        let char_width = 7.8;
        let pill_width = if editing {
            ds((placeholder.chars().count() as f32 + 2.) * 13.)
        } else {
            ds((pill_text.chars().count().max(1) as f32 + 3.).max(4.) * char_width)
        };
        let pill = div()
            .id(SharedString::from(format!("settings-shortcut-input-{id}")))
            .debug_selector(move || format!("settings-shortcut-input-{id}"))
            .flex_shrink_0()
            .h(ds(28.))
            .min_w(ds(48.))
            .max_w(ds(256.))
            .w(pill_width)
            .px(ds(10.))
            .flex()
            .items_center()
            .rounded(ds(6.))
            .border_1()
            .font_family("Menlo")
            .text_size(ds(13.))
            .font_weight(FontWeight::SEMIBOLD)
            .map(|pill| {
                if editing {
                    pill.justify_start()
                        .border_color(with_opacity(theme.border, 0.8))
                        .bg(theme.background)
                        .text_color(theme.muted_foreground)
                        .child(placeholder.clone())
                } else {
                    pill.justify_center()
                        .border_color(if conflict {
                            with_opacity(theme.destructive, 0.7)
                        } else {
                            with_opacity(theme.border, 0.)
                        })
                        .bg(theme.muted)
                        .text_color(if conflict { theme.destructive } else { with_opacity(theme.foreground, 0.75) })
                        .child(pill_text.clone())
                }
            });

        let icon_button = |button_id: String, icon: IconName, destructive: bool| {
            let selector = button_id.clone();
            let hover_color = if destructive { theme.destructive } else { theme.foreground };
            h_flex()
                .id(SharedString::from(button_id))
                .debug_selector(move || selector.clone())
                .flex_shrink_0()
                .size(ds(28.))
                .justify_center()
                .rounded(theme.radius_md)
                .opacity(0.)
                .group_hover(group.clone(), |style| style.opacity(1.))
                .text_color(theme.muted_foreground)
                .hover(move |style| style.text_color(hover_color))
                .child(svg().path(icon.path()).size(ds(16.)).text_color(theme.muted_foreground))
        };

        let mut controls = h_flex().justify_end().gap(ds(6.)).child(pill);
        if editing {
            controls = controls.child(
                h_flex()
                    .id(SharedString::from(format!("settings-shortcut-cancel-{id}")))
                    .debug_selector(move || format!("settings-shortcut-cancel-{id}"))
                    .h(ds(28.))
                    .px_2()
                    .rounded(theme.radius_md)
                    .text_size(ds(14.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.muted_foreground)
                    .child(t(cx, "settings.cancel"))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.cancel_recording(cx))),
            );
        } else {
            controls = controls
                .child(
                    icon_button(format!("settings-shortcut-record-{id}"), IconName::Pencil, false)
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.start_recording(id, cx))),
                )
                .child(
                    icon_button(format!("settings-shortcut-reset-{id}"), IconName::RotateCcw, false)
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.reset_shortcut(id, cx))),
                );
            controls = if value.is_empty() {
                controls.child(div().flex_shrink_0().size(ds(28.)))
            } else {
                controls.child(
                    icon_button(format!("settings-shortcut-clear-{id}"), IconName::X, true)
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.clear_shortcut(id, cx))),
                )
            };
        }
        let right = v_flex().min_w_0().gap_1().items_end().child(controls).when(conflict, |right| {
            right.child(
                super::super::text_xs(div()).text_color(theme.destructive).child(t(cx, "settings.shortcutConflict")),
            )
        });
        h_flex()
            .id(SharedString::from(format!("settings-shortcut-row-{id}")))
            .debug_selector(move || format!("settings-shortcut-row-{id}"))
            .group(group.clone())
            .justify_between()
            .gap_2()
            .px_3()
            .py_2()
            .when(!first, |row| row.border_t_1().border_color(with_opacity(theme.border, 0.7)))
            .hover(|style| style.bg(with_opacity(theme.muted, 0.4)))
            .child(left)
            .child(right)
    }

    /// The SQL shortcuts block (`SD:7586-7637`).
    fn render_sql_shortcuts(&self, theme: &DbxTheme, cx: &mut Context<Self>) -> impl IntoElement {
        let platform = self.platform();
        let list = self.draft_sql_shortcuts();
        let conflicts = sql_shortcut_conflicts(&list, &self.draft_shortcuts(), platform);
        let header = h_flex()
            .mb_4()
            .justify_between()
            .gap_3()
            .child(
                v_flex()
                    .min_w_0()
                    .child(text_sm(div()).font_weight(FontWeight::MEDIUM).child(t(cx, "settings.sqlShortcutsTitle")))
                    .child(
                        text_sm(div())
                            .mt_1()
                            .text_color(theme.muted_foreground)
                            .child(t(cx, "settings.sqlShortcutsDescription")),
                    ),
            )
            .child(
                h_flex()
                    .id("settings-sql-shortcuts-add")
                    .debug_selector(|| "settings-sql-shortcuts-add".into())
                    .flex_shrink_0()
                    .h(ds(32.))
                    .px(ds(10.))
                    .gap_2()
                    .rounded(theme.radius_md)
                    .border_1()
                    .border_color(theme.border)
                    .text_size(ds(12.8))
                    .font_weight(FontWeight::MEDIUM)
                    .child(svg().path(IconName::Plus.path()).size(ds(16.)).text_color(theme.foreground))
                    .child(t(cx, "settings.sqlShortcutsAdd"))
                    .on_click(
                        cx.listener(|this, _: &ClickEvent, window, cx| this.open_sql_shortcut_dialog(None, window, cx)),
                    ),
            );
        let body = if list.is_empty() {
            div()
                .id("settings-sql-shortcuts-empty")
                .debug_selector(|| "settings-sql-shortcuts-empty".into())
                .rounded(theme.radius_md)
                .border_1()
                .border_dashed()
                .border_color(with_opacity(theme.border, 0.7))
                .px_3()
                .py_8()
                .text_center()
                .text_size(ds(14.))
                .text_color(theme.muted_foreground)
                .child(t(cx, "settings.sqlShortcutsEmpty"))
                .into_any_element()
        } else {
            let cell = || div().px_3().py_2();
            let head = h_flex()
                .border_b_1()
                .border_color(theme.border)
                .bg(with_opacity(theme.muted, 0.5))
                .font_weight(FontWeight::MEDIUM)
                .child(cell().w(ds(160.)).child(t(cx, "settings.sqlShortcutsLabel")))
                .child(cell().w(ds(160.)).child(t(cx, "settings.shortcutPressShortcut")))
                .child(cell().w(ds(140.)).child(t(cx, "settings.snippetsStatus")))
                .child(cell().flex_1().child(t(cx, "settings.sqlShortcutsSql")))
                .child(cell().w(ds(80.)));
            let mut table = v_flex()
                .id("settings-sql-shortcuts-table")
                .debug_selector(|| "settings-sql-shortcuts-table".into())
                .min_w(ds(720.))
                .text_size(ds(14.))
                .child(head);
            for (index, action) in list.iter().enumerate() {
                let enabled = action.enabled;
                let id = action.id.clone();
                let toggle_id = id.clone();
                let edit_action = action.clone();
                let delete_action = action.clone();
                let pill = if action.shortcut.is_empty() {
                    t(cx, "settings.sqlShortcutsUnbound").to_string()
                } else {
                    format_display(&action.shortcut, platform)
                };
                let ghost = |suffix: &str, icon: IconName| {
                    let selector = format!("settings-sql-shortcut-{suffix}-{id}");
                    let debug = selector.clone();
                    h_flex()
                        .id(SharedString::from(selector))
                        .debug_selector(move || debug.clone())
                        .size(ds(24.))
                        .justify_center()
                        .rounded(theme.radius_md)
                        .hover(|style| style.bg(theme.muted))
                        .child(svg().path(icon.path()).size(ds(14.)).text_color(theme.foreground))
                };
                table = table.child(
                    h_flex()
                        .id(SharedString::from(format!("settings-sql-shortcut-row-{id}")))
                        .when(index + 1 < list.len(), |row| row.border_b_1().border_color(theme.border))
                        .hover(|style| style.bg(with_opacity(theme.muted, 0.3)))
                        .when(!enabled, |row| row.text_color(theme.muted_foreground))
                        .child(cell().w(ds(160.)).truncate().child(action.label.clone()))
                        .child(
                            cell().w(ds(160.)).child(
                                div()
                                    .h(ds(20.))
                                    .px(ds(6.))
                                    .flex()
                                    .items_center()
                                    .rounded(theme.radius_md)
                                    .border_1()
                                    .border_color(theme.border)
                                    .font_family("Menlo")
                                    .text_size(ds(11.))
                                    .text_color(theme.muted_foreground)
                                    .child(pill),
                            ),
                        )
                        .child(
                            cell().w(ds(140.)).child(
                                h_flex()
                                    .id(SharedString::from(format!("sql-shortcut-enabled-{id}")))
                                    .debug_selector({
                                        let id = id.clone();
                                        move || format!("sql-shortcut-enabled-{id}")
                                    })
                                    .gap_2()
                                    .child(switch(enabled, theme))
                                    .child(hint(
                                        t(
                                            cx,
                                            if enabled {
                                                "settings.snippetsEnabled"
                                            } else {
                                                "settings.snippetsDisabled"
                                            },
                                        ),
                                        theme,
                                    ))
                                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                        this.set_sql_shortcut_enabled(&toggle_id, !enabled, cx)
                                    })),
                            ),
                        )
                        .child(
                            cell()
                                .flex_1()
                                .max_w(ds(300.))
                                .truncate()
                                .font_family("Menlo")
                                .text_size(ds(12.))
                                .text_color(theme.muted_foreground)
                                .child(action.sql.clone()),
                        )
                        .child(
                            cell().w(ds(80.)).child(
                                h_flex()
                                    .gap_1()
                                    .child(ghost("edit", IconName::Pencil).on_click(cx.listener(
                                        move |this, _: &ClickEvent, window, cx| {
                                            this.open_sql_shortcut_dialog(Some(edit_action.clone()), window, cx)
                                        },
                                    )))
                                    .child(ghost("delete", IconName::Trash2).on_click(cx.listener(
                                        move |this, _: &ClickEvent, window, cx| {
                                            this.confirm_delete_sql_shortcut(delete_action.clone(), window, cx)
                                        },
                                    ))),
                            ),
                        ),
                );
            }
            div()
                .id("settings-sql-shortcuts-scroll")
                .overflow_x_scroll()
                .rounded(theme.radius_md)
                .border_1()
                .border_color(theme.border)
                .child(table)
                .into_any_element()
        };
        v_flex()
            .id("sql-shortcuts")
            .debug_selector(|| "sql-shortcuts".into())
            .mt_6()
            .pt_6()
            .border_t_1()
            .border_color(with_opacity(theme.border, 0.7))
            .child(header)
            .child(body)
            .when(!conflicts.is_empty(), |block| {
                block.child(
                    super::super::text_xs(div())
                        .mt_2()
                        .text_color(theme.destructive)
                        .child(t(cx, "settings.shortcutConflict")),
                )
            })
    }

    /// The SQL shortcut dialog (`SD:9646-9706`, `sm:max-w-[560px]`).
    pub(super) fn render_sql_shortcut_dialog(
        &self,
        viewport: Size<Pixels>,
        theme: &DbxTheme,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        let dialog = self.shortcuts_tab.as_ref()?.sql_dialog.as_ref()?;
        let platform = self.platform();
        let overlay = if theme.dark { with_opacity(theme.background, 0.7) } else { gpui_kit::rgba(0x00000040) };
        let (border, background, hover) = outline_colors(theme);
        let title = if dialog.editing_id.is_some() {
            "settings.sqlShortcutsEditTitle"
        } else {
            "settings.sqlShortcutsAddTitle"
        };
        let pill_text = format_display(&dialog.shortcut, platform);
        let recording = dialog.recording;
        let placeholder = t(cx, "settings.shortcutPressShortcut");
        let field = |label_key: &str| v_flex().gap(ds(6.)).child(label(t(cx, label_key)));
        let pill = div()
            .id("sql-shortcut-binding")
            .debug_selector(|| "sql-shortcut-binding".into())
            .flex_shrink_0()
            .h(ds(32.))
            .min_w(ds(48.))
            .max_w(ds(256.))
            .px(ds(10.))
            .flex()
            .items_center()
            .rounded(ds(6.))
            .border_1()
            .border_color(if recording { with_opacity(theme.border, 0.8) } else { theme.input })
            .bg(if recording { theme.background } else { theme.muted })
            .font_family("Menlo")
            .text_size(ds(13.))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(if recording { theme.muted_foreground } else { with_opacity(theme.foreground, 0.75) })
            .child(if recording { placeholder.to_string() } else { pill_text });
        let mut binding = h_flex().gap_2().child(pill);
        binding = if recording {
            binding.child(
                h_flex()
                    .id("sql-shortcut-binding-cancel")
                    .h(ds(32.))
                    .px_2()
                    .text_size(ds(14.))
                    .text_color(theme.muted_foreground)
                    .child(t(cx, "settings.cancel"))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        if let Some(dialog) = this.shortcuts_tab.as_mut().and_then(|tab| tab.sql_dialog.as_mut()) {
                            dialog.recording = false;
                        }
                        cx.notify();
                    })),
            )
        } else {
            binding.child(
                h_flex()
                    .id("sql-shortcut-binding-record")
                    .debug_selector(|| "sql-shortcut-binding-record".into())
                    .size(ds(32.))
                    .justify_center()
                    .rounded(theme.radius_md)
                    .child(svg().path(IconName::Pencil.path()).size(ds(16.)).text_color(theme.foreground))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        if let Some(dialog) = this.shortcuts_tab.as_mut().and_then(|tab| tab.sql_dialog.as_mut()) {
                            dialog.recording = true;
                        }
                        cx.notify();
                    })),
            )
        };
        if !dialog.shortcut.is_empty() {
            binding = binding.child(
                h_flex()
                    .id("sql-shortcut-binding-clear")
                    .debug_selector(|| "sql-shortcut-binding-clear".into())
                    .size(ds(32.))
                    .justify_center()
                    .rounded(theme.radius_md)
                    .child(svg().path(IconName::X.path()).size(ds(16.)).text_color(theme.muted_foreground))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        // `clearSqlShortcutBinding`.
                        if let Some(dialog) = this.shortcuts_tab.as_mut().and_then(|tab| tab.sql_dialog.as_mut()) {
                            dialog.shortcut.clear();
                        }
                        cx.notify();
                    })),
            );
        }
        let footer_button = |id: &'static str, text: SharedString, primary: bool| {
            h_flex()
                .id(id)
                .debug_selector(move || id.into())
                .h(ds(36.))
                .px_4()
                .rounded(theme.radius_md)
                .border_1()
                .text_size(ds(14.))
                .font_weight(FontWeight::MEDIUM)
                .map(|button| {
                    if primary {
                        button.border_color(theme.primary).bg(theme.primary).text_color(theme.primary_foreground)
                    } else {
                        button.border_color(border).bg(background).hover(move |style| style.bg(hover))
                    }
                })
                .child(text)
        };
        let content = v_flex()
            .id("sql-shortcut-dialog")
            .debug_selector(|| "sql-shortcut-dialog".into())
            .relative()
            .w_full()
            .max_w(ds(560.))
            .gap_4()
            .p_6()
            .rounded(theme.radius_lg)
            .border_1()
            .border_color(theme.border)
            .bg(theme.popover)
            .text_color(theme.popover_foreground)
            .text_size(ds(14.))
            .occlude()
            .child(div().text_size(ds(18.)).font_weight(FontWeight::SEMIBOLD).child(t(cx, title)))
            .child(
                v_flex()
                    .gap_4()
                    .py_2()
                    .child(field("settings.sqlShortcutsLabel").child(Input::new(&dialog.label).h(ds(36.))).when(
                        dialog.label_error,
                        |field| {
                            field.child(
                                super::super::text_xs(div())
                                    .debug_selector(|| "sql-shortcut-label-error".into())
                                    .text_color(theme.destructive)
                                    .child(t(cx, "settings.sqlShortcutsLabelRequired")),
                            )
                        },
                    ))
                    .child(field("settings.shortcutPressShortcut").child(binding))
                    .child(
                        field("settings.sqlShortcutsSql")
                            .child(div().min_h(ds(120.)).font_family("Menlo").child(Textarea::new(&dialog.sql)))
                            .child(hint(
                                t_args(cx, "settings.sqlShortcutsVariableHint", &[("token", SQL_SHORTCUT_TABLE_TOKEN)]),
                                theme,
                            )),
                    ),
            )
            .child(
                h_flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        footer_button("sql-shortcut-cancel", t(cx, "settings.cancel"), false)
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.close_sql_shortcut_dialog(cx))),
                    )
                    .child(
                        footer_button("sql-shortcut-save", t(cx, "settings.save"), true)
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.save_sql_shortcut_dialog(cx))),
                    ),
            );
        Some(
            deferred(
                anchored().position(point(px(0.), px(0.))).child(
                    h_flex()
                        .id("sql-shortcut-overlay")
                        .w(viewport.width)
                        .h(viewport.height)
                        .p_4()
                        .justify_center()
                        .bg(overlay)
                        .occlude()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| {
                                // `@update:open`: an outside press closes the dialog.
                                this.close_sql_shortcut_dialog(cx);
                            }),
                        )
                        .child(content),
                ),
            )
            .with_priority(3),
        )
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::settings::editor::normalize_shortcuts;

    const FIXTURE: &str = include_str!("../../../tests/fixtures/shortcut-parity.json");

    fn fixture() -> Value {
        serde_json::from_str(FIXTURE).unwrap()
    }

    fn platform_of(value: &Value) -> Platform {
        if value.as_str() == Some("MacIntel") {
            Platform::Mac
        } else {
            Platform::Other
        }
    }

    fn event(value: &Value) -> KeyEventLike<'_> {
        let flag = |k: &str| value.get(k).and_then(Value::as_bool).unwrap_or(false);
        KeyEventLike {
            key: value["key"].as_str().unwrap_or(""),
            code: value.get("code").and_then(Value::as_str).unwrap_or(""),
            meta: flag("metaKey"),
            ctrl: flag("ctrlKey"),
            alt: flag("altKey"),
            shift: flag("shiftKey"),
            composing: flag("isComposing"),
        }
    }

    /// The registry's English labels, as the fixture's search ran with them.
    fn english(key: &str) -> String {
        static EN: std::sync::OnceLock<crate::i18n::I18n> = std::sync::OnceLock::new();
        EN.get_or_init(|| crate::i18n::I18n::new(crate::i18n::Locale::En)).translate(key, &[])
    }

    #[test]
    fn rows_in_registry_order_with_scope_badges() {
        let all = normalize_shortcuts(None, Platform::Mac);
        let ids = filtered_ids("", &all, Platform::Mac, &english);
        let registry: Vec<&str> = definitions().iter().map(|d| d.id).collect();
        assert_eq!(ids, registry);
        assert_eq!(ids.len(), 78);
        for def in definitions() {
            assert!(def.scope.label_key().starts_with("settings.shortcutScope"));
        }
    }

    #[test]
    fn search_matches_id_label_scope_and_pill() {
        let f = fixture();
        for case in f["page"]["search"].as_array().unwrap() {
            let platform = platform_of(&case["platform"]);
            let all = normalize_shortcuts(Some(&case["overrides"]), platform);
            let ids = filtered_ids(case["query"].as_str().unwrap(), &all, platform, &english);
            let expected: Vec<&str> = case["ids"].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect();
            assert_eq!(ids, expected, "{case}");
        }
    }

    #[test]
    fn record_escape_cancels_and_modifier_alone_is_ignored() {
        let f = fixture();
        for case in f["page"]["recorder"].as_array().unwrap() {
            if !case["editing"].as_bool().unwrap() {
                // Not recording: the key is swallowed and nothing changes.
                assert_eq!(case["before"], case["after"], "{case}");
                continue;
            }
            let platform = platform_of(&case["platform"]);
            let def = definition(case["id"].as_str().unwrap()).unwrap();
            let outcome = recorder_key(def, &event(&case["event"]), platform);
            let before = case["before"].as_str().unwrap();
            let (after, editing_after) = match &outcome {
                RecorderKey::Cancel => (before.to_string(), false),
                RecorderKey::Ignore => (before.to_string(), true),
                RecorderKey::Record(shortcut) => (shortcut.clone(), false),
            };
            assert_eq!(after, case["after"].as_str().unwrap(), "{case}");
            assert_eq!(editing_after, !case["editingAfter"].is_null(), "{case}");
            assert!(case["swallowed"].as_bool().unwrap());
        }
    }

    #[test]
    fn reset_one_writes_default_shortcut_not_platform_default() {
        let f = fixture();
        for case in f["page"]["resetClear"].as_array().unwrap() {
            let platform = platform_of(&case["platform"]);
            let id = case["id"].as_str().unwrap();
            let mut all = normalize_shortcuts(None, platform);
            reset_one(&mut all, id);
            match case["afterReset"].as_str() {
                Some(expected_reset) => {
                    assert_eq!(all.get(id).and_then(Value::as_str).unwrap_or(expected_reset), expected_reset, "{case}")
                }
                // Not a registry id (`notAnAction`): `resetShortcut` finds no definition and writes nothing.
                None => assert!(all.get(id).is_none(), "{case}"),
            }
            clear_one(&mut all, id);
            assert_eq!(all[id], json!(case["afterClear"]), "{case}");
        }
        // Windows: `closeOtherTabs` resets to the registry's `Alt+Mod+W`.
        let mut all = normalize_shortcuts(None, Platform::Other);
        reset_one(&mut all, "closeOtherTabs");
        assert_eq!(all["closeOtherTabs"], json!("Alt+Mod+W"));
    }

    #[test]
    fn conflict_blocks_apply_only_when_draft_changed() {
        let f = fixture();
        for case in f["page"]["blockers"].as_array().unwrap() {
            let platform = platform_of(&case["platform"]);
            let draft = normalize_shortcuts(Some(&case["draftOverrides"]), platform);
            let base = normalize_shortcuts(Some(&case["baseOverrides"]), platform);
            let sql = normalize_sql_shortcuts(Some(&case["sqlShortcuts"]));
            // The generator's base always has no SQL shortcuts.
            let base_sql: Vec<SqlShortcut> = Vec::new();
            assert_eq!(sql != base_sql, case["sqlShortcutsChanged"].as_bool().unwrap(), "{}", case["name"]);
            let conflicts: Vec<&str> = conflicting_ids(&draft, platform);
            let expected: Vec<&str> =
                case["shortcutConflicts"].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect();
            assert_eq!(conflicts, expected, "{}", case["name"]);
            assert_eq!(
                blocks_apply(&draft, &base, &sql, &base_sql, platform),
                case["blocksApply"].as_bool().unwrap(),
                "{}",
                case["name"]
            );
        }
    }

    #[test]
    fn tab_reset_keeps_sql_shortcuts() {
        let stored = json!({
            "shortcuts": { "executeSql": "Mod+R" },
            "sqlShortcuts": [{ "id": "a", "label": "A", "shortcut": "Alt+1", "sql": "SELECT 1", "enabled": true }],
        });
        let view = EditorSettingsView::from_stored(Some(&stored), Platform::Mac);
        let mut draft = SettingsDraft::new(&view, &DesktopSettings::default());
        draft.on_reset(SettingsCategory::Shortcuts, refresh_shortcut_blocker);
        draft.reset_tab(SettingsCategory::Shortcuts);
        assert_eq!(draft.value("shortcuts")["executeSql"], json!("Mod+Enter"));
        assert_eq!(normalize_sql_shortcuts(Some(&draft.value("sqlShortcuts"))).len(), 1);
        assert!(!draft.blockers().contains(&ApplyBlocker::ShortcutConflict));
    }

    fn list(value: Value) -> Vec<SqlShortcut> {
        normalize_sql_shortcuts(Some(&value))
    }

    #[test]
    fn add_edit_delete_saves_immediately() {
        let editor = normalize_shortcuts(None, Platform::Mac);
        let form = SqlShortcutForm { label: "  A ".into(), shortcut: " Alt+1 ".into(), sql: "a".into() };
        let SqlSave::Saved(added) = save_sql_shortcut(&[], None, &form, &editor, Platform::Mac, || "uuid-1".into())
        else {
            panic!("saved")
        };
        assert_eq!(
            added,
            list(json!([{ "id": "uuid-1", "label": "A", "shortcut": "Alt+1", "sql": "a", "enabled": true }]))
        );
        let disabled = vec![SqlShortcut { enabled: false, ..added[0].clone() }];
        let edit = SqlShortcutForm { label: "B".into(), shortcut: "Alt+2".into(), sql: "b".into() };
        let SqlSave::Saved(edited) =
            save_sql_shortcut(&disabled, Some("uuid-1"), &edit, &editor, Platform::Mac, || unreachable!())
        else {
            panic!("saved")
        };
        assert!(!edited[0].enabled, "an edit keeps the disabled state");
        assert_eq!(edited[0].label, "B");
        assert_eq!(SqlShortcutForm::add().sql, "SELECT * FROM ${table}");
    }

    #[test]
    fn label_required() {
        let editor = normalize_shortcuts(None, Platform::Mac);
        let form = SqlShortcutForm { label: "   ".into(), shortcut: "Alt+1".into(), sql: "SELECT 1".into() };
        assert_eq!(save_sql_shortcut(&[], None, &form, &editor, Platform::Mac, || "x".into()), SqlSave::LabelRequired);
    }

    #[test]
    fn conflict_toasts_and_does_not_save() {
        let editor = normalize_shortcuts(None, Platform::Mac);
        let form = SqlShortcutForm { label: "X".into(), shortcut: "Mod+Enter".into(), sql: "x".into() };
        assert_eq!(save_sql_shortcut(&[], None, &form, &editor, Platform::Mac, || "x".into()), SqlSave::Conflict);
        let existing = list(json!([
            { "id": "a", "label": "A", "shortcut": "Alt+1", "sql": "a", "enabled": true },
            { "id": "b", "label": "B", "shortcut": "Alt+1", "sql": "b", "enabled": false },
        ]));
        assert_eq!(set_sql_shortcut_enabled(&existing, "b", true, &editor, Platform::Mac), Some(Err(())));
        assert!(set_sql_shortcut_enabled(&existing, "nope", true, &editor, Platform::Mac).is_none());
        assert!(matches!(set_sql_shortcut_enabled(&existing, "a", false, &editor, Platform::Mac), Some(Ok(_))));
    }

    /// Replays the recorded `page.sqlDialog` save / enable / delete steps through the pure logic.
    #[test]
    fn sql_dialog_steps_match_vue() {
        let f = fixture();
        for case in f["page"]["sqlDialog"].as_array().unwrap() {
            let platform = platform_of(&case["platform"]);
            let editor = normalize_shortcuts(None, platform);
            let mut items: Vec<SqlShortcut> = Vec::new();
            let mut form = SqlShortcutForm::default();
            let mut editing: Option<String> = None;
            let mut uuid = 0;
            for step in case["steps"].as_array().unwrap() {
                let args = step["args"].as_array().cloned().unwrap_or_default();
                match step["op"].as_str().unwrap() {
                    "seed" => items = list(args[0].clone()),
                    "openAdd" => {
                        form = SqlShortcutForm::add();
                        editing = None;
                    }
                    "openEdit" => {
                        let id = args[0].as_str().or_else(|| args[0]["id"].as_str()).unwrap().to_string();
                        if let Some(item) = items.iter().find(|i| i.id == id) {
                            form = SqlShortcutForm::edit(item);
                        }
                        editing = Some(id);
                    }
                    "form" => {
                        let patch = &args[0];
                        if let Some(v) = patch["label"].as_str() {
                            form.label = v.to_string();
                        }
                        if let Some(v) = patch["shortcut"].as_str() {
                            form.shortcut = v.to_string();
                        }
                        if let Some(v) = patch["sql"].as_str() {
                            form.sql = v.to_string();
                        }
                    }
                    "save" => {
                        if let SqlSave::Saved(next) =
                            save_sql_shortcut(&items, editing.as_deref(), &form, &editor, platform, || {
                                uuid += 1;
                                format!("uuid-{uuid}")
                            })
                        {
                            items = next;
                        }
                    }
                    "enable" => {
                        let id = args[0].as_str().unwrap();
                        let on = args[1].as_bool().unwrap();
                        if let Some(Ok(next)) = set_sql_shortcut_enabled(&items, id, on, &editor, platform) {
                            items = next;
                        }
                    }
                    "delete" => {
                        let id = args[0].as_str().unwrap();
                        items.retain(|i| i.id != id);
                    }
                    _ => continue,
                }
                assert_eq!(
                    Value::Array(items.iter().map(SqlShortcut::to_value).collect()),
                    step["sqlShortcuts"],
                    "{} {}",
                    case["name"],
                    step["op"]
                );
            }
        }
    }

    /// `confirmDeleteSqlShortcut` asks through the native confirm (Ruling Q4); OK deletes and saves
    /// at once, without touching the Apply draft.
    #[gpui_kit::test]
    fn delete_asks_native_confirm(cx: &mut gpui_kit::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = crate::workspace::tests::setup(cx, &dir, |services| {
            crate::workspace::tests::put_editor_settings(
                services,
                json!({ "sqlShortcuts": [{ "id": "a", "label": "A", "shortcut": "Alt+1", "sql": "SELECT 1", "enabled": true }] }),
            );
        });
        workspace.update(&mut cx, |workspace, cx| workspace.open_settings(cx));
        cx.run_until_parked();
        let page = cx.update(|_, cx| workspace.read(cx).editor_group().read(cx).settings_page().cloned().unwrap());
        page.update(&mut cx, |page, cx| page.select_category(SettingsCategory::Shortcuts, cx));
        cx.run_until_parked();
        assert!(cx.debug_bounds("settings-shortcuts").is_some());
        let action = cx.update(|_, cx| cx.global::<EditorSettingsView>().sql_shortcuts()[0].clone());
        cx.update(|window, cx| page.update(cx, |page, cx| page.confirm_delete_sql_shortcut(action, window, cx)));
        cx.run_until_parked();
        assert!(cx.has_pending_prompt());
        cx.simulate_prompt_answer("OK");
        cx.run_until_parked();
        assert!(cx.update(|_, cx| cx.global::<EditorSettingsView>().sql_shortcuts().is_empty()));
        assert!(!cx.update(|_, cx| page.read(cx).draft().has_changes()));
    }
}
