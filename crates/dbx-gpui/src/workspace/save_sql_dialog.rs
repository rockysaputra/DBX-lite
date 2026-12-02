//! The "Save to SQL Library" dialog (`App.vue:3957-4010`, state and helpers `:1991-2046`,
//! `composables/useSaveSqlFolderSelection.ts`).
//!
//! `DialogContent class="sm:max-w-[420px]"`: the title `savedSql.saveToLibrary`, a file name input
//! (Enter confirms), a folder `SearchableSelect` (the root plus every folder by its path, with
//! "Create folder ..." for new text), and the footer: Save Locally (Task 10), Cancel, Save. A new
//! folder is created when chosen; while it is being created the select and Save are disabled.

use crate::workspace::metrics::{ds, ds_px};
use std::rc::Rc;

use gpui_kit::component::dialog::DialogEntrance;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::{h_flex, v_flex, WindowExt as _};
use gpui_kit::{
    div, prelude::*, Context, Entity, EventEmitter, FontWeight, SharedString, Subscription, WeakEntity, Window,
};

use super::Workspace;
use crate::connection_dialog::widgets::{button_frame, icon_button, text_button, text_input, ButtonVariant};
use crate::i18n::{t, t_args};
use crate::icons::IconName;
use crate::saved_sql::rules::default_saved_sql_name;
use crate::tabs::model::TabId;
use crate::theme::{with_opacity, DbxTheme};
use crate::widgets::searchable_select::{SearchableSelect, SearchableSelectEvent};
use crate::workspace::title_bar::Toast;

/// `ROOT_SAVED_SQL_FOLDER`.
pub const ROOT_SAVED_SQL_FOLDER: &str = "__root__";
/// `sm:max-w-[420px]`.
pub const SAVE_DIALOG_WIDTH: f32 = 420.;
/// `toast(.., 5000)`.
const FAILURE_TOAST_MS: u64 = 5_000;

pub struct SaveSqlDialog {
    pub tab_id: TabId,
    name: Entity<InputState>,
    folder: Entity<SearchableSelect>,
    /// `saveSqlFolderId`: the root or a folder id.
    selection: String,
    /// `saveSqlFolderCreationPending`.
    creating: bool,
    /// Bumped when the dialog closes: a folder creation that answers later changes nothing.
    generation: u64,
    /// Save was pressed and the save is running.
    saving: bool,
    /// A button closed the dialog: the dismissal is not a cancel.
    pub(super) decided: bool,
    workspace: WeakEntity<Workspace>,
    /// (folder id, path) in tree order, for the select's labels.
    folders: Vec<(String, String)>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<()> for SaveSqlDialog {}

impl SaveSqlDialog {
    pub fn new(
        tab_id: TabId,
        tab_title: &str,
        connection_id: String,
        folders: Vec<(String, String)>,
        workspace: WeakEntity<Workspace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let initial = default_saved_sql_name(tab_title);
        let name = cx.new(|cx| InputState::new(window, cx).default_value(initial));
        let (placeholder, search_placeholder, empty, loading) = (
            t(cx, "savedSql.folderPlaceholder"),
            t(cx, "savedSql.searchPlaceholder"),
            t(cx, "common.noResults"),
            t(cx, "common.loading"),
        );
        let folder = cx.new(|cx| {
            let mut select =
                SearchableSelect::new("save-sql-folder", placeholder, search_placeholder, empty, loading, window, cx);
            select.set_outline(true);
            select.set_value(ROOT_SAVED_SQL_FOLDER, cx);
            select
        });
        let mut dialog = SaveSqlDialog {
            tab_id,
            name: name.clone(),
            folder: folder.clone(),
            selection: ROOT_SAVED_SQL_FOLDER.to_string(),
            creating: false,
            generation: 0,
            saving: false,
            decided: false,
            workspace,
            folders,
            _subscriptions: Vec::new(),
        };
        dialog.configure_select(cx);
        let subscriptions = vec![
            cx.observe(&name, |_, _, cx| cx.notify()),
            // `@keydown.enter.prevent="confirmSaveSqlToLibrary"`.
            cx.subscribe_in(&name, window, |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.confirm(window, cx);
                }
            }),
            cx.subscribe_in(&folder, window, move |this, _, event: &SearchableSelectEvent, _, cx| {
                if let SearchableSelectEvent::Selected(value) = event {
                    this.folder_selected(value.clone(), connection_id.clone(), cx);
                }
            }),
        ];
        dialog._subscriptions = subscriptions;
        dialog
    }

    /// The select's options, labels and custom-option text (`saveSqlFolders`, `saveSqlFolderDisplayName`,
    /// `saveSqlFolderNormalizeCustom`, `#custom-option-label`).
    fn configure_select(&mut self, cx: &mut Context<Self>) {
        let mut options = vec![ROOT_SAVED_SQL_FOLDER.to_string()];
        options.extend(self.folders.iter().map(|(id, _)| id.clone()));
        let root_label = t(cx, "savedSql.rootFolder").to_string();
        let labels: Vec<(String, String)> = self.folders.clone();
        let display = {
            let labels = labels.clone();
            Rc::new(move |id: &str| {
                if id == ROOT_SAVED_SQL_FOLDER {
                    return root_label.clone();
                }
                labels
                    .iter()
                    .find(|(folder, _)| folder == id)
                    .map(|(_, path)| path.clone())
                    .unwrap_or_else(|| id.to_string())
            }) as Rc<dyn Fn(&str) -> String>
        };
        let normalize = Rc::new(move |value: &str| {
            let trimmed = value.trim();
            if trimmed.is_empty() {
                return String::new();
            }
            labels
                .iter()
                .find(|(_, path)| path == trimmed)
                .map(|(id, _)| id.clone())
                .unwrap_or_else(|| trimmed.to_string())
        }) as Rc<dyn Fn(&str) -> String>;
        let create_label = {
            let template = t_args(cx, "savedSql.createFolderOption", &[("name", "\u{0}")]).to_string();
            Rc::new(move |value: &str| template.replace('\u{0}', value)) as Rc<dyn Fn(&str) -> String>
        };
        self.folder.update(cx, |select, cx| {
            select.set_options(options, cx);
            select.set_display_name(display, cx);
            select.set_allow_custom(normalize, create_label);
        });
    }

    /// The text of the name input (tests).
    pub fn name_text(&self, cx: &gpui_kit::App) -> String {
        self.name.read(cx).value().to_string()
    }

    pub fn set_name(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let text = text.to_string();
        self.name.update(cx, |input, cx| input.set_value(text, window, cx));
    }

    pub fn selection(&self) -> &str {
        &self.selection
    }

    pub fn is_creating(&self) -> bool {
        self.creating
    }

    pub fn folder_select(&self) -> &Entity<SearchableSelect> {
        &self.folder
    }

    /// `handleSaveSqlFolderSelect` (`App.vue:2004-2017`) with `useSaveSqlFolderSelection.select`: an
    /// existing folder is chosen; anything else is created first.
    pub fn folder_selected(&mut self, value: String, connection_id: String, cx: &mut Context<Self>) {
        if self.creating {
            return;
        }
        let exists = value == ROOT_SAVED_SQL_FOLDER || self.folders.iter().any(|(id, _)| *id == value);
        if exists {
            self.selection = value.clone();
            self.folder.update(cx, |select, cx| select.set_value(value, cx));
            cx.notify();
            return;
        }
        let previous = self.selection.clone();
        let generation = self.generation;
        self.creating = true;
        self.folder.update(cx, |select, cx| select.set_disabled(true, cx));
        let Some(workspace) = self.workspace.upgrade() else { return };
        let create = workspace.update(cx, |workspace, cx| workspace.create_library_folder(&connection_id, &value, cx));
        cx.spawn(async move |this, cx| {
            let result = create.await;
            let _ = this.update(cx, |this, cx| {
                // A closed dialog owns a newer selection session.
                if this.generation != generation {
                    return;
                }
                this.creating = false;
                match result {
                    Ok(folder) => {
                        this.folders.push((folder.id.clone(), folder.name.clone()));
                        this.configure_select(cx);
                        this.selection = folder.id.clone();
                        this.folder.update(cx, |select, cx| {
                            select.set_value(folder.id, cx);
                            select.set_disabled(false, cx);
                        });
                    }
                    Err(error) => {
                        this.selection = previous.clone();
                        this.folder.update(cx, |select, cx| {
                            select.set_value(previous, cx);
                            select.set_disabled(false, cx);
                        });
                        let translate = |key: &str, args: &[(&str, &str)]| t_args(cx, key, args).to_string();
                        let message = error.message(&translate);
                        let text = t_args(cx, "savedSql.createFolderFailed", &[("message", &message)]);
                        Toast::show(text, std::time::Duration::from_millis(FAILURE_TOAST_MS), cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// `confirmSaveSqlToLibrary` (`App.vue:2019-2046`).
    pub fn confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.name.read(cx).value().trim().to_string();
        if self.creating || self.saving || name.is_empty() {
            return;
        }
        let folder = (self.selection != ROOT_SAVED_SQL_FOLDER).then(|| self.selection.clone());
        let Some(workspace) = self.workspace.upgrade() else { return };
        let tab_id = self.tab_id.clone();
        let save =
            workspace.update(cx, |workspace, cx| workspace.save_tab_to_library(&tab_id, &name, folder, window, cx));
        self.saving = true;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let saved = save.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.saving = false;
                if saved {
                    this.decided = true;
                    this.generation += 1;
                    window.close_dialog(cx);
                    let workspace = this.workspace.clone();
                    let _ = workspace.update(cx, |workspace, cx| workspace.save_dialog_closed(true, window, cx));
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Save Locally (`saveActiveSqlAsLocalFile`): the tab saves to a disk file through the native
    /// save panel and is linked to it; the dialog then closes like after a library save
    /// (`showSaveSqlDialog = false; closePendingSavedTab()`). A cancelled panel changes nothing.
    pub fn save_locally(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving {
            return;
        }
        let Some(workspace) = self.workspace.upgrade() else { return };
        let tab_id = self.tab_id.clone();
        let save = workspace.update(cx, |workspace, cx| workspace.save_external_tab_as(&tab_id, window, cx));
        self.saving = true;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let saved = save.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.saving = false;
                if saved {
                    this.decided = true;
                    this.generation += 1;
                    window.close_dialog(cx);
                    let workspace = this.workspace.clone();
                    let _ = workspace.update(cx, |workspace, cx| workspace.save_dialog_closed(true, window, cx));
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Cancel, Escape or an outside press: the pending save-and-close is cancelled.
    pub fn cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.decided = true;
        self.generation += 1;
        window.close_dialog(cx);
        let workspace = self.workspace.clone();
        let _ = workspace.update(cx, |workspace, cx| workspace.save_dialog_closed(false, window, cx));
    }
}

impl gpui_kit::Render for SaveSqlDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let blank = self.name.read(cx).value().trim().is_empty();
        let save_disabled = self.creating || self.saving || blank;
        let label = |text: SharedString| {
            div()
                .text_size(ds(12.))
                .line_height(ds(16.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.muted_foreground)
                .child(text)
        };
        let secondary_hover = with_opacity(theme.secondary, 0.8);
        v_flex()
            .debug_selector(|| "save-sql-dialog".into())
            .relative()
            .w_full()
            .min_w_0()
            .text_size(ds(14.))
            .line_height(ds(20.))
            .child(
                v_flex()
                    .p(ds(16.))
                    .gap(ds(16.))
                    .child(
                        div()
                            .debug_selector(|| "save-sql-title".into())
                            .text_size(ds(16.))
                            .line_height(ds(16.))
                            .font_weight(FontWeight::MEDIUM)
                            .child(t(cx, "savedSql.saveToLibrary")),
                    )
                    .child(
                        v_flex()
                            .gap(ds(12.))
                            .child(
                                v_flex().gap(ds(6.)).child(label(t(cx, "savedSql.fileName"))).child(
                                    div().debug_selector(|| "save-sql-name".into()).child(text_input(&self.name)),
                                ),
                            )
                            .child(v_flex().gap(ds(6.)).child(label(t(cx, "savedSql.folder"))).child(
                                div().debug_selector(|| "save-sql-folder-field".into()).child(self.folder.clone()),
                            )),
                    ),
            )
            .child(
                h_flex()
                    .debug_selector(|| "save-sql-footer".into())
                    .w_full()
                    .flex_wrap()
                    .justify_end()
                    .gap(ds(8.))
                    .p(ds(16.))
                    .border_t_1()
                    .border_color(theme.border)
                    .bg(with_opacity(theme.muted, 0.5))
                    // `v-if="isDesktop"` `saveActiveSqlAsLocalFile`: the native save panel (Task 10).
                    .child(
                        button_frame("save-sql-local", ButtonVariant::Default, false, &theme)
                            .h(ds(32.))
                            .px(ds(10.))
                            .bg(theme.secondary)
                            .text_color(theme.secondary_foreground)
                            .hover(move |style| style.bg(secondary_hover))
                            .child(t(cx, "savedSql.saveToFile"))
                            .on_click(cx.listener(|this, _, window, cx| this.save_locally(window, cx))),
                    )
                    .child(
                        text_button(
                            "save-sql-cancel",
                            t(cx, "dangerDialog.cancel"),
                            ButtonVariant::Outline,
                            false,
                            &theme,
                        )
                        .on_click(cx.listener(|this, _, window, cx| this.cancel(window, cx))),
                    )
                    .child(
                        text_button(
                            "save-sql-confirm",
                            t(cx, "savedSql.save"),
                            ButtonVariant::Default,
                            save_disabled,
                            &theme,
                        )
                        .when(!save_disabled, |button| {
                            button.on_click(cx.listener(|this, _, window, cx| this.confirm(window, cx)))
                        }),
                    ),
            )
            .child(
                div().absolute().top(ds(8.)).right(ds(8.)).child(
                    icon_button("save-sql-x", IconName::X, 28., 16., ButtonVariant::Ghost, false, &theme)
                        .on_click(cx.listener(|this, _, window, cx| this.cancel(window, cx))),
                ),
            )
    }
}

impl Workspace {
    /// Opens the dialog for `tab_id` (`showSaveSqlDialog`): the name defaults to the tab's title,
    /// the folder to the root.
    pub(super) fn open_save_dialog(&mut self, tab_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let (title, connection_id) = {
            let store = self.tab_store.read(cx);
            match store.tab(tab_id) {
                Some(tab) => (tab.title.clone(), tab.connection_id.clone()),
                None => return,
            }
        };
        let folders: Vec<(String, String)> = {
            let store = self.saved_sql.read(cx);
            store
                .folders_in_tree_order()
                .into_iter()
                .map(|folder| {
                    let path = store.folder_path(&folder.id, " / ").unwrap_or_else(|| folder.name.clone());
                    (folder.id, path)
                })
                .collect()
        };
        let workspace = cx.weak_entity();
        let tab_id = tab_id.to_string();
        let dialog = cx.new(|cx| SaveSqlDialog::new(tab_id, &title, connection_id, folders, workspace, window, cx));
        self.save_dialog = Some(dialog.downgrade());
        // An Escape or an outside press dismisses the dialog (`@update:open` false).
        self.save_dialog_release = Some(cx.observe_release(&dialog, |this, dialog: &mut SaveSqlDialog, cx| {
            if !dialog.decided {
                this.save_dialog_dismissed(cx);
            }
        }));
        let content = dialog.clone();
        window.open_dialog(cx, move |dialog, window, _| {
            dialog
                .w(ds_px(SAVE_DIALOG_WIDTH, window))
                .centered()
                .p_0()
                .close_button(false)
                .entrance(DialogEntrance::None)
                .child(content.clone())
        });
        let name = dialog.read(cx).name.clone();
        name.update(cx, |input, cx| input.focus(window, cx));
    }

    /// The open save dialog, if any.
    pub fn save_dialog(&self) -> Option<Entity<SaveSqlDialog>> {
        self.save_dialog.as_ref().and_then(WeakEntity::upgrade)
    }
}
