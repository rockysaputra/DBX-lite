//! The Snippets tab (`EditorSettingsDialog.vue` `SD:7640-7712`) and its Add / Edit dialog
//! (`SD:9607-9643`).
//!
//! - The list is the draft's `snippets` (`editSnippets`, `SD:708`): every edit, toggle and delete
//!   waits for Apply, and the tab's Reset Defaults puts the 11 built-ins back
//!   (`resetDefaultsForTab` `snippets`, through [`crate::settings::reset::SNIPPETS`]).
//! - The dialog validates the prefix with Vue's English literals (Ruling R3: `Prefix is required.`,
//!   `Prefix must be unique.`); the label defaults to the prefix.
//! - Delete asks through the native confirm (`Delete snippet "{label}"?`, Ruling Q4), awaited off
//!   the click.

use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use gpui_kit::{ClickEvent, Entity};

use super::appearance::{hint, switch};
use super::*;
use crate::sql::snippets::{normalize_sql_snippets, snippets_value, validate_snippet, Snippet};
use crate::workspace::metrics::ds;

/// The Snippet dialog's form (`snippetForm`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SnippetForm {
    pub label: String,
    pub prefix: String,
    pub body: String,
}

impl SnippetForm {
    /// `openEditSnippetDialog`.
    pub fn edit(snippet: &Snippet) -> Self {
        SnippetForm { label: snippet.label.clone(), prefix: snippet.prefix.clone(), body: snippet.body.clone() }
    }
}

/// `saveSnippet` (`SD:997-1029`): the new list, or the prefix error (the dialog stays open).
/// `new_id` is `uuid()` for an added item.
pub fn save_snippet(
    list: &[Snippet],
    editing_id: Option<&str>,
    form: &SnippetForm,
    new_id: impl FnOnce() -> String,
) -> Result<Vec<Snippet>, &'static str> {
    validate_snippet(&form.prefix, list, editing_id)?;
    let prefix = form.prefix.trim().to_string();
    let label = if form.label.trim().is_empty() { prefix.clone() } else { form.label.trim().to_string() };
    let mut next = list.to_vec();
    match editing_id {
        Some(id) => {
            if let Some(item) = next.iter_mut().find(|item| item.id == id) {
                *item = Snippet { id: id.to_string(), label, prefix, body: form.body.clone(), enabled: item.enabled };
            }
        }
        None => next.push(Snippet { id: new_id(), label, prefix, body: form.body.clone(), enabled: true }),
    }
    Ok(next)
}

/// `setSnippetEnabled`.
pub fn set_snippet_enabled(list: &[Snippet], id: &str, enabled: bool) -> Vec<Snippet> {
    list.iter().map(|item| if item.id == id { Snippet { enabled, ..item.clone() } } else { item.clone() }).collect()
}

/// `deleteSnippet`.
pub fn delete_snippet(list: &[Snippet], id: &str) -> Vec<Snippet> {
    list.iter().filter(|item| item.id != id).cloned().collect()
}

/// `confirmDeleteSnippet`'s message: an English literal in Vue.
pub fn delete_message(snippet: &Snippet) -> String {
    format!("Delete snippet \"{}\"?", snippet.label)
}

/// The Snippet dialog (`snippetDialogOpen`).
pub struct SnippetDialog {
    /// `snippetEditingId`.
    pub editing_id: Option<String>,
    pub label: Entity<InputState>,
    pub prefix: Entity<InputState>,
    pub body: Entity<TextareaState>,
    /// `snippetFormPrefixError`.
    pub error: Option<&'static str>,
}

/// The tab's own state.
#[derive(Default)]
pub struct SnippetsTab {
    pub dialog: Option<SnippetDialog>,
    /// A delete confirm is open (`window.confirm`).
    confirming_delete: bool,
}

impl SettingsPage {
    pub(super) fn ensure_snippets_tab(&mut self) {
        if self.snippets_tab.is_none() {
            self.snippets_tab = Some(SnippetsTab::default());
        }
    }

    /// `editSnippets`.
    pub fn draft_snippets(&self) -> Vec<Snippet> {
        normalize_sql_snippets(Some(&self.draft.value("snippets")), None)
    }

    fn edit_snippets(&mut self, list: Vec<Snippet>, cx: &mut Context<Self>) {
        self.draft_mut(cx).set_editor("snippets", snippets_value(&list));
    }

    /// `openAddSnippetDialog` / `openEditSnippetDialog`.
    pub fn open_snippet_dialog(&mut self, editing: Option<Snippet>, window: &mut Window, cx: &mut Context<Self>) {
        self.ensure_snippets_tab();
        let form = editing.as_ref().map(SnippetForm::edit).unwrap_or_default();
        let label = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t(cx, "settings.snippetsLabelPlaceholder"))
                .default_value(form.label.clone())
        });
        let prefix = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t(cx, "settings.snippetsPrefixPlaceholder"))
                .default_value(form.prefix.clone())
        });
        let body = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(6, 12)
                .placeholder(t(cx, "settings.snippetsBodyPlaceholder"))
                .default_value(form.body.clone())
        });
        if let Some(tab) = self.snippets_tab.as_mut() {
            tab.dialog = Some(SnippetDialog { editing_id: editing.map(|s| s.id), label, prefix, body, error: None });
        }
        cx.notify();
    }

    pub fn close_snippet_dialog(&mut self, cx: &mut Context<Self>) {
        if let Some(tab) = self.snippets_tab.as_mut() {
            tab.dialog = None;
        }
        cx.notify();
    }

    /// `saveSnippet`.
    pub fn save_snippet_dialog(&mut self, cx: &mut Context<Self>) {
        let list = self.draft_snippets();
        let Some(dialog) = self.snippets_tab.as_ref().and_then(|tab| tab.dialog.as_ref()) else { return };
        let form = SnippetForm {
            label: dialog.label.read(cx).value().to_string(),
            prefix: dialog.prefix.read(cx).value().to_string(),
            body: dialog.body.read(cx).value().to_string(),
        };
        let editing_id = dialog.editing_id.clone();
        match save_snippet(&list, editing_id.as_deref(), &form, || uuid::Uuid::new_v4().to_string()) {
            Err(message) => {
                if let Some(dialog) = self.snippets_tab.as_mut().and_then(|tab| tab.dialog.as_mut()) {
                    dialog.error = Some(message);
                }
                cx.notify();
            }
            Ok(next) => {
                if let Some(tab) = self.snippets_tab.as_mut() {
                    tab.dialog = None;
                }
                self.edit_snippets(next, cx);
            }
        }
    }

    /// `setSnippetEnabled`.
    pub fn set_snippet_enabled(&mut self, id: &str, enabled: bool, cx: &mut Context<Self>) {
        let next = set_snippet_enabled(&self.draft_snippets(), id, enabled);
        self.edit_snippets(next, cx);
    }

    /// `confirmDeleteSnippet` (Ruling Q4: the native confirm, awaited off the click).
    pub fn confirm_delete_snippet(&mut self, snippet: Snippet, window: &mut Window, cx: &mut Context<Self>) {
        self.ensure_snippets_tab();
        let Some(tab) = self.snippets_tab.as_mut() else { return };
        if tab.confirming_delete {
            return;
        }
        tab.confirming_delete = true;
        let answer = crate::platform::confirm(&delete_message(&snippet), window, cx);
        cx.spawn_in(window, async move |page, cx| {
            let confirmed = answer.await;
            let _ = page.update(cx, |page, cx| {
                if let Some(tab) = page.snippets_tab.as_mut() {
                    tab.confirming_delete = false;
                }
                if confirmed {
                    let next = delete_snippet(&page.draft_snippets(), &snippet.id);
                    page.edit_snippets(next, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The Snippets section (`SD:7640-7712`): `flex flex-col gap-4 py-2`.
    pub(super) fn render_snippets(&mut self, theme: &DbxTheme, cx: &mut Context<Self>) -> impl IntoElement {
        let list = self.draft_snippets();
        let header = h_flex()
            .justify_between()
            .child(
                text_sm(div())
                    .min_w_0()
                    .text_color(theme.muted_foreground)
                    .child(t(cx, "settings.snippetsDescription")),
            )
            .child(
                h_flex()
                    .id("settings-snippets-add")
                    .debug_selector(|| "settings-snippets-add".into())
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
                    .child(t(cx, "settings.snippetsAdd"))
                    .on_click(
                        cx.listener(|this, _: &ClickEvent, window, cx| this.open_snippet_dialog(None, window, cx)),
                    ),
            );
        // `rounded-md border bg-muted/30 px-3 py-2 text-xs text-muted-foreground`.
        let sample = "SELECT t.*\nFROM ${1:table} t\nWHERE t.del_flag = 0\nLIMIT 100;";
        let hint_box = v_flex()
            .id("settings-snippets-hint")
            .debug_selector(|| "settings-snippets-hint".into())
            .rounded(theme.radius_md)
            .border_1()
            .border_color(theme.border)
            .bg(with_opacity(theme.muted, 0.3))
            .px_3()
            .py_2()
            .text_color(theme.muted_foreground)
            .child(super::super::text_xs(div()).child(t(cx, "settings.snippetsPlaceholderHint")))
            .child(
                div()
                    .mt_2()
                    .rounded(ds(4.))
                    .bg(with_opacity(theme.background, 0.7))
                    .px_2()
                    .py(ds(6.))
                    .font_family("Menlo")
                    .text_size(ds(11.))
                    .line_height(ds(17.875))
                    .text_color(theme.foreground)
                    .child(sample),
            );

        let cell = || div().px_3().py_2();
        let head = h_flex()
            .border_b_1()
            .border_color(theme.border)
            .bg(with_opacity(theme.muted, 0.5))
            .font_weight(FontWeight::MEDIUM)
            .child(cell().w(ds(200.)).child(t(cx, "settings.snippetsLabel")))
            .child(cell().w(ds(120.)).child(t(cx, "settings.snippetsPrefix")))
            .child(cell().w(ds(140.)).child(t(cx, "settings.snippetsStatus")))
            .child(cell().flex_1().child(t(cx, "settings.snippetsBody")))
            .child(cell().w(ds(80.)));
        let mut table = v_flex()
            .id("settings-snippets-table")
            .debug_selector(|| "settings-snippets-table".into())
            .min_w(ds(720.))
            .text_size(ds(14.))
            .child(head);
        for (index, snippet) in list.iter().enumerate() {
            let enabled = snippet.enabled;
            let id = snippet.id.clone();
            let toggle_id = id.clone();
            let edit_item = snippet.clone();
            let delete_item = snippet.clone();
            let ghost = |suffix: &str, icon: IconName| {
                let selector = format!("settings-snippet-{suffix}-{id}");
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
                    .id(SharedString::from(format!("settings-snippet-row-{id}")))
                    .when(index + 1 < list.len(), |row| row.border_b_1().border_color(theme.border))
                    .hover(|style| style.bg(with_opacity(theme.muted, 0.3)))
                    .when(!enabled, |row| row.text_color(theme.muted_foreground))
                    .child(cell().w(ds(200.)).truncate().child(snippet.label.clone()))
                    .child(
                        cell().w(ds(120.)).child(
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
                                .child(snippet.prefix.clone()),
                        ),
                    )
                    .child(
                        cell().w(ds(140.)).child(
                            h_flex()
                                .id(SharedString::from(format!("snippet-enabled-{id}")))
                                .debug_selector({
                                    let id = id.clone();
                                    move || format!("snippet-enabled-{id}")
                                })
                                .gap_2()
                                .child(switch(enabled, theme))
                                .child(hint(
                                    t(
                                        cx,
                                        if enabled { "settings.snippetsEnabled" } else { "settings.snippetsDisabled" },
                                    ),
                                    theme,
                                ))
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    this.set_snippet_enabled(&toggle_id, !enabled, cx)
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
                            .child(snippet.body.clone()),
                    )
                    .child(
                        cell().w(ds(80.)).child(
                            h_flex()
                                .gap_1()
                                .child(ghost("edit", IconName::Pencil).on_click(cx.listener(
                                    move |this, _: &ClickEvent, window, cx| {
                                        this.open_snippet_dialog(Some(edit_item.clone()), window, cx)
                                    },
                                )))
                                .child(ghost("delete", IconName::Trash2).on_click(cx.listener(
                                    move |this, _: &ClickEvent, window, cx| {
                                        this.confirm_delete_snippet(delete_item.clone(), window, cx)
                                    },
                                ))),
                        ),
                    ),
            );
        }
        v_flex()
            .id("settings-snippets")
            .debug_selector(|| "settings-snippets".into())
            .gap_4()
            .py_2()
            .child(header)
            .child(hint_box)
            .child(
                div()
                    .id("settings-snippets-scroll")
                    .overflow_x_scroll()
                    .rounded(theme.radius_md)
                    .border_1()
                    .border_color(theme.border)
                    .child(table),
            )
    }

    /// The Snippet dialog (`SD:9607-9643`, `sm:max-w-[500px]`).
    pub(super) fn render_snippet_dialog(
        &self,
        viewport: Size<Pixels>,
        theme: &DbxTheme,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        let dialog = self.snippets_tab.as_ref()?.dialog.as_ref()?;
        let overlay = if theme.dark { with_opacity(theme.background, 0.7) } else { gpui_kit::rgba(0x00000040) };
        let (border, background, hover) = outline_colors(theme);
        let title =
            if dialog.editing_id.is_some() { "settings.snippetsEditTitle" } else { "settings.snippetsAddTitle" };
        let field = |label_key: &str| v_flex().gap(ds(6.)).child(label(t(cx, label_key)));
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
            .id("snippet-dialog")
            .debug_selector(|| "snippet-dialog".into())
            .relative()
            .w_full()
            .max_w(ds(500.))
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
                    .child(field("settings.snippetsLabel").child(Input::new(&dialog.label).h(ds(36.))))
                    .child(field("settings.snippetsPrefix").child(Input::new(&dialog.prefix).h(ds(36.))).when_some(
                        dialog.error,
                        |field, message| {
                            field.child(
                                super::super::text_xs(div())
                                    .debug_selector(|| "snippet-prefix-error".into())
                                    .text_color(theme.destructive)
                                    .child(message),
                            )
                        },
                    ))
                    .child(
                        field("settings.snippetsBody")
                            .child(div().min_h(ds(120.)).font_family("Menlo").child(Textarea::new(&dialog.body))),
                    ),
            )
            .child(
                h_flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        footer_button("snippet-cancel", t(cx, "settings.cancel"), false)
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.close_snippet_dialog(cx))),
                    )
                    .child(
                        footer_button("snippet-save", t(cx, "settings.save"), true)
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.save_snippet_dialog(cx))),
                    ),
            );
        Some(
            deferred(
                anchored().position(point(px(0.), px(0.))).child(
                    h_flex()
                        .id("snippet-overlay")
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
                                this.close_snippet_dialog(cx);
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
    use crate::sql::snippets::default_snippets;

    fn form(label: &str, prefix: &str, body: &str) -> SnippetForm {
        SnippetForm { label: label.into(), prefix: prefix.into(), body: body.into() }
    }

    #[test]
    fn eleven_builtins_by_default() {
        let draft = SettingsDraft::new(&EditorSettingsView::defaults(), &Default::default());
        let list = normalize_sql_snippets(Some(&draft.value("snippets")), None);
        assert_eq!(list.len(), 11);
        assert_eq!(list, default_snippets());
        assert!(!draft.has_changes());
    }

    #[test]
    fn prefix_required_and_unique_english_messages() {
        let list = default_snippets();
        assert_eq!(save_snippet(&list, None, &form("x", "  ", "b"), || "n".into()), Err("Prefix is required."));
        assert_eq!(save_snippet(&list, None, &form("x", "sel", "b"), || "n".into()), Err("Prefix must be unique."));
        // The item being edited keeps its own prefix.
        let edited = save_snippet(&list, Some("builtin-sel"), &form("", " sel ", "SELECT 1;"), || "n".into()).unwrap();
        let sel = edited.iter().find(|s| s.id == "builtin-sel").unwrap();
        assert_eq!((sel.label.as_str(), sel.prefix.as_str(), sel.body.as_str()), ("sel", "sel", "SELECT 1;"));
        assert!(sel.enabled);
    }

    #[test]
    fn add_defaults_the_label_to_the_prefix_and_enables() {
        let added = save_snippet(&[], None, &form(" ", " zz ", "SELECT 2"), || "new-id".into()).unwrap();
        assert_eq!(
            added,
            [Snippet {
                id: "new-id".into(),
                label: "zz".into(),
                prefix: "zz".into(),
                body: "SELECT 2".into(),
                enabled: true
            }]
        );
    }

    #[test]
    fn toggle_and_delete_touch_one_item() {
        let list = default_snippets();
        let off = set_snippet_enabled(&list, "builtin-ins", false);
        assert_eq!(off.iter().filter(|s| !s.enabled).map(|s| s.id.as_str()).collect::<Vec<_>>(), ["builtin-ins"]);
        assert_eq!(delete_snippet(&list, "builtin-ci").len(), 10);
        assert_eq!(delete_message(&list[0]), "Delete snippet \"select *\"?");
    }

    #[test]
    fn edits_wait_for_apply() {
        let mut draft = SettingsDraft::new(&EditorSettingsView::defaults(), &Default::default());
        let list = delete_snippet(&default_snippets(), "builtin-ci");
        draft.set_editor("snippets", snippets_value(&list));
        assert!(draft.has_changes());
        assert_eq!(draft.changed_keys().iter().map(|(_, k)| k.as_str()).collect::<Vec<_>>(), ["snippets"]);
        // The base (what the editor completes from) is untouched until the draft is committed.
        assert_eq!(draft.base_editor().snippets().len(), 11);
        let (committed, _, _) = draft.commit();
        assert_eq!(committed.snippets().len(), 10);
    }

    #[test]
    fn reset_restores_builtins() {
        let mut draft = SettingsDraft::new(&EditorSettingsView::defaults(), &Default::default());
        draft.set_editor("snippets", json!([]));
        assert!(draft.has_changes());
        draft.reset_tab(SettingsCategory::Snippets);
        assert!(!draft.has_changes());
        assert_eq!(normalize_sql_snippets(Some(&draft.value("snippets")), None), default_snippets());
    }

    #[test]
    fn deleting_every_snippet_is_kept_empty() {
        let mut draft = SettingsDraft::new(&EditorSettingsView::defaults(), &Default::default());
        draft.set_editor("snippets", snippets_value(&[]));
        let (committed, _, _) = draft.commit();
        assert!(committed.snippets().is_empty());
    }

    /// `confirmDeleteSnippet` asks through the native confirm (Ruling Q4); the delete waits for
    /// Apply.
    #[gpui_kit::test]
    fn delete_asks_native_confirm(cx: &mut gpui_kit::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = crate::workspace::tests::setup(cx, &dir, |_| {});
        workspace.update(&mut cx, |workspace, cx| workspace.open_settings(cx));
        cx.run_until_parked();
        let page = cx.update(|_, cx| workspace.read(cx).editor_group().read(cx).settings_page().cloned().unwrap());
        page.update(&mut cx, |page, cx| page.select_category(SettingsCategory::Snippets, cx));
        cx.run_until_parked();
        assert!(cx.debug_bounds("settings-snippets").is_some());
        let snippet = cx.update(|_, cx| page.read(cx).draft_snippets()[0].clone());
        cx.update(|window, cx| page.update(cx, |page, cx| page.confirm_delete_snippet(snippet, window, cx)));
        cx.run_until_parked();
        assert!(cx.has_pending_prompt());
        cx.simulate_prompt_answer("OK");
        cx.run_until_parked();
        assert_eq!(cx.update(|_, cx| page.read(cx).draft_snippets().len()), 10);
        assert_eq!(cx.update(|_, cx| cx.global::<EditorSettingsView>().snippets().len()), 11, "Apply persists");
    }
}
