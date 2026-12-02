//! The SQL intention menu (`sqlIntentionActions`, default `Shift+Mod+Enter`): QueryEditor's
//! `handleSqlIntentionActions` (QE:2171), `executeIntentionAction` (QE:508) and the
//! `.intention-popup` (QE:7549-7556, styles QE:7864-7911).
//!
//! - The actions come from [`crate::sql::intentions::intention_actions`]; with none the key goes on.
//! - The menu opens 8 px right of and 4 px below the caret, first row selected.
//! - Up / Down move (clamped), Enter runs the selected row, Escape closes; a row runs on click and
//!   is selected on hover; a press outside closes the menu. The keys are taken in the capture phase
//!   only while the menu is open (no new binding), as the completion popup's are.

use gpui_kit::component::input::{Enter, Escape, MoveDown, MoveUp};
use gpui_kit::{
    anchored, deferred, div, point, prelude::*, px, AnyElement, BoxShadow, Context, EntityInputHandler, Hsla,
    MouseButton, Window,
};

use super::SqlEditor;
use crate::sql::completion::{behavior_dialect, SchemaSnapshot};
use crate::sql::intentions::{
    build_expand_wildcard_replacement, intention_actions, prepare_expand_wildcard_context, IntentionAction,
    IntentionContext, IntentionKind,
};
use crate::sql::semantic::RowSource;
use crate::theme::DbxTheme;
use crate::workspace::metrics::{ds, ds_px};

/// `IntentionPopupState` without `visible` (an open menu exists).
#[derive(Debug, Clone)]
pub(super) struct IntentionMenu {
    pub actions: Vec<IntentionAction>,
    pub selected: usize,
    /// The caret as a UTF-16 offset (the input's position API).
    caret_utf16: usize,
    /// A hash of the document the actions' spans were computed for (no SQL in `Debug`).
    source_hash: u64,
}

fn text_hash(text: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

/// The columns of a row source from the completion metadata (`loadTableMetadata` with
/// `metadataTarget.schema` / `.table`). `None` when they are not loaded.
fn snapshot_columns(snapshot: &SchemaSnapshot, source: &RowSource) -> Option<Vec<String>> {
    let target = source.metadata_target.as_ref();
    let table = target.and_then(|target| target.table.clone()).unwrap_or_else(|| source.name.clone());
    let key = match target.and_then(|target| target.schema.as_ref()) {
        Some(schema) => format!("{schema}.{table}"),
        None => table,
    };
    let columns = snapshot.columns_by_table.get(&key).or_else(|| {
        let lower = key.to_lowercase();
        snapshot.columns_by_table.iter().find(|(candidate, _)| candidate.to_lowercase() == lower).map(|(_, v)| v)
    })?;
    (!columns.is_empty()).then(|| columns.iter().map(|column| column.name.clone()).collect())
}

impl SqlEditor {
    /// The open intention menu's actions and selected row (a test seam).
    pub fn intention_menu(&self) -> Option<(&[IntentionAction], usize)> {
        self.intention_menu.as_ref().map(|menu| (menu.actions.as_slice(), menu.selected))
    }

    /// `handleSqlIntentionActions`: opens the menu at the caret, or lets the key go on when there is
    /// nothing to offer (or the editor is read-only).
    pub(super) fn sql_intention_actions(
        &mut self,
        _: &crate::shortcuts::actions::SqlIntentionActions,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.read_only {
            cx.propagate();
            return;
        }
        let (sql, cursor, selection) = {
            let input = self.input.read(cx);
            (input.text().to_string(), input.cursor(), input.selected_range())
        };
        let db = self.database_type.map(dbx_core::models::connection::DatabaseType::as_str);
        let actions = intention_actions(&IntentionContext {
            sql: &sql,
            cursor,
            database_type: db,
            dialect: Some(behavior_dialect(db)),
            selection: (selection.start != selection.end).then_some(selection),
        });
        if actions.is_empty() {
            cx.propagate();
            return;
        }
        self.close_completion(cx);
        let caret_utf16 = sql.get(..cursor).map_or(0, |before| before.encode_utf16().count());
        self.intention_menu = Some(IntentionMenu { actions, selected: 0, caret_utf16, source_hash: text_hash(&sql) });
        cx.notify();
    }

    /// `closeIntentionPopup`.
    pub fn close_intention_menu(&mut self, cx: &mut Context<Self>) {
        if self.intention_menu.take().is_some() {
            cx.notify();
        }
    }

    /// `executeIntentionAction(actions[index])`.
    pub(super) fn run_intention_action(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(menu) = self.intention_menu.take() else { return };
        cx.notify();
        let Some(action) = menu.actions.get(index).cloned() else { return };
        // The spans belong to the document the menu was opened on. Vue applies them even after an
        // edit (QE:508-560), which corrupts the SQL; an edited document runs nothing instead.
        // Expand `*` re-reads the current document, as Vue's does.
        if action.kind != IntentionKind::ExpandWildcard && text_hash(&self.text(cx)) != menu.source_hash {
            return;
        }
        match action.kind {
            IntentionKind::ExpandWildcard => {
                let (sql, cursor) = {
                    let input = self.input.read(cx);
                    (input.text().to_string(), input.cursor())
                };
                let db = self.database_type.map(dbx_core::models::connection::DatabaseType::as_str);
                let Some((sources, star)) =
                    prepare_expand_wildcard_context(&sql, cursor, db, Some(behavior_dialect(db)))
                else {
                    return;
                };
                let replacement = {
                    let shared = self.completion.borrow();
                    build_expand_wildcard_replacement(db, &sources, |source| snapshot_columns(&shared.schema.0, source))
                };
                // A metadata miss inserts nothing (Vue's failed load is caught).
                let Some(replacement) = replacement else { return };
                self.replace_range(star.start..star.end, &replacement, window, cx);
            }
            IntentionKind::QualifyIdentifier | IntentionKind::UnqualifyIdentifier => {
                self.replace_range(action.span.start..action.span.end, &action.replacement, window, cx);
            }
            IntentionKind::BatchQualifyIdentifiers => {
                // Last to first, so earlier offsets stay valid.
                for (span, replacement) in action.replacements.unwrap_or_default().into_iter().rev() {
                    self.replace_range(span.start..span.end, &replacement, window, cx);
                }
            }
        }
    }

    fn replace_range(
        &mut self,
        range: std::ops::Range<usize>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.input.update(cx, |input, cx| {
            if range.end > input.text().len() {
                return;
            }
            input.set_selected_range(range, cx);
            // The silent, atomic path: no auto-close, no completion start, its own undo step (C-3).
            input.replace(text.to_string(), window, cx);
        });
    }

    fn move_intention_selection(&mut self, forward: bool, cx: &mut Context<Self>) {
        let Some(menu) = self.intention_menu.as_mut() else { return };
        menu.selected = if forward {
            (menu.selected + 1).min(menu.actions.len().saturating_sub(1))
        } else {
            menu.selected.saturating_sub(1)
        };
        cx.notify();
    }

    pub(super) fn capture_intention_up(&mut self, _: &MoveUp, _: &mut Window, cx: &mut Context<Self>) {
        if self.intention_menu.is_some() {
            self.move_intention_selection(false, cx);
            cx.stop_propagation();
        }
    }

    pub(super) fn capture_intention_down(&mut self, _: &MoveDown, _: &mut Window, cx: &mut Context<Self>) {
        if self.intention_menu.is_some() {
            self.move_intention_selection(true, cx);
            cx.stop_propagation();
        }
    }

    pub(super) fn capture_intention_enter(&mut self, _: &Enter, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(selected) = self.intention_menu.as_ref().map(|menu| menu.selected) {
            cx.stop_propagation();
            self.run_intention_action(selected, window, cx);
        }
    }

    pub(super) fn capture_intention_escape(&mut self, _: &Escape, _: &mut Window, cx: &mut Context<Self>) {
        if self.intention_menu.is_some() {
            self.close_intention_menu(cx);
            cx.stop_propagation();
        }
    }

    /// `.intention-popup`: `min-width 220px`, `max-width 360px`, `--popover`, 1 px `--border`, 8 px
    /// radius, `0 4px 16px rgb(0 0 0 / 15%)`, `4px 0` padding; rows `6px 12px`, gap 8, 13 px at
    /// line-height 1.5, the active row `--accent` / `--accent-foreground`; a 14 px 💡 icon.
    pub(super) fn render_intention_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let caret_utf16 = self.intention_menu.as_ref()?.caret_utf16;
        let caret = self.input.update(cx, |input, cx| {
            let bounds = input.text_bounds()?;
            input.bounds_for_range(caret_utf16..caret_utf16, bounds, window, cx)
        })?;
        let menu = self.intention_menu.as_ref()?;
        let theme = DbxTheme::get(cx);
        let rows: Vec<AnyElement> = menu
            .actions
            .iter()
            .enumerate()
            .map(|(index, action)| {
                let active = index == menu.selected;
                let label =
                    action.label.clone().map_or_else(|| crate::i18n::t(cx, action.kind.label_key()), Into::into);
                div()
                    .id(("sql-intention-row", index))
                    .debug_selector(move || format!("sql-intention-row-{index}"))
                    .flex()
                    .items_center()
                    .gap(ds(8.))
                    .px(ds(12.))
                    .py(ds(6.))
                    .cursor_pointer()
                    .text_size(ds(13.))
                    .line_height(ds(19.5))
                    .when(active, |row| row.bg(theme.accent).text_color(theme.accent_foreground))
                    .when(!active, |row| row.text_color(theme.foreground))
                    .on_mouse_move(cx.listener(move |this, _, _, cx| {
                        if let Some(menu) = this.intention_menu.as_mut().filter(|menu| menu.selected != index) {
                            menu.selected = index;
                            cx.notify();
                        }
                    }))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.run_intention_action(index, window, cx);
                        }),
                    )
                    .child(div().flex_shrink_0().text_size(ds(14.)).child("💡"))
                    .child(div().overflow_hidden().text_ellipsis().whitespace_nowrap().child(label))
                    .into_any_element()
            })
            .collect();
        let shadow = vec![BoxShadow {
            color: Hsla::from(gpui_kit::rgba(0x00000026)),
            offset: point(px(0.), ds_px(4., window)),
            blur_radius: ds_px(16., window),
            spread_radius: px(0.),
            inset: false,
        }];
        let surface = div()
            .id("sql-intention-menu")
            .debug_selector(|| "sql-intention-menu".into())
            .occlude()
            .flex()
            .flex_col()
            .py(ds(4.))
            .min_w(ds(220.))
            .max_w(ds(360.))
            .overflow_hidden()
            .rounded(ds(8.))
            .border_1()
            .border_color(theme.border)
            .bg(theme.popover)
            .shadow(shadow)
            .on_mouse_down_out(cx.listener(|this, _, _, cx| this.close_intention_menu(cx)))
            .children(rows);
        let position = point(caret.right() + ds_px(8., window), caret.bottom() + ds_px(4., window));
        Some(
            deferred(anchored().position(position).snap_to_window().child(surface))
                // `z-index: 10000`, above the completion popup's layer.
                .with_priority(3)
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::{TestAppContext, VisualTestContext};

    use super::*;
    use crate::editor::semantic::tests::{setup, type_text};
    use crate::shortcuts::actions::SqlIntentionActions;

    fn open(editor: &gpui_kit::Entity<SqlEditor>, cx: &mut VisualTestContext) {
        cx.update(|window, cx| {
            editor.update(cx, |editor, cx| editor.sql_intention_actions(&SqlIntentionActions, window, cx))
        });
        cx.run_until_parked();
    }

    fn text(editor: &gpui_kit::Entity<SqlEditor>, cx: &mut VisualTestContext) -> String {
        cx.update(|_, cx| editor.read(cx).text(cx))
    }

    /// `Shift+Mod+Enter` on `id` offers "Qualify Identifier"; Enter runs it (one action, `o.id`
    /// quoted for MySQL) and closes the menu, which draws at the caret.
    #[gpui_kit::test]
    fn intention_menu_applies_qualify(cx: &mut TestAppContext) {
        let (editor, mut cx) = setup(cx, false, "mysql");
        let cx = &mut cx;
        type_text(&editor, "SELECT id FROM orders o", 9, cx);
        open(&editor, cx);
        let kinds: Vec<IntentionKind> = cx.update(|_, cx| {
            editor
                .read(cx)
                .intention_menu()
                .map(|(actions, _)| actions.iter().map(|a| a.kind).collect())
                .unwrap_or_default()
        });
        assert_eq!(kinds, [IntentionKind::QualifyIdentifier]);
        assert!(cx.debug_bounds("sql-intention-menu").is_some(), "the menu renders");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(text(&editor, cx), "SELECT `o`.`id` FROM orders o");
        assert!(cx.update(|_, cx| editor.read(cx).intention_menu().is_none()));
    }

    /// Several tables and an unknown owner: one labelled action per table; Down moves (clamped),
    /// Escape closes without an edit.
    #[gpui_kit::test]
    fn intention_menu_keys(cx: &mut TestAppContext) {
        let (editor, mut cx) = setup(cx, false, "postgres");
        let cx = &mut cx;
        let sql = "SELECT name FROM orders o JOIN customers c ON c.id = o.customer_id";
        type_text(&editor, sql, 11, cx);
        open(&editor, cx);
        let labels: Vec<Option<String>> = cx.update(|_, cx| {
            editor
                .read(cx)
                .intention_menu()
                .map(|(a, _)| a.iter().map(|a| a.label.clone()).collect())
                .unwrap_or_default()
        });
        assert_eq!(labels, [Some("o.name".to_string()), Some("c.name".to_string())]);
        for _ in 0..3 {
            cx.simulate_keystrokes("down");
        }
        cx.run_until_parked();
        assert_eq!(cx.update(|_, cx| editor.read(cx).intention_menu().map(|(_, selected)| selected)), Some(1));
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(cx.update(|_, cx| editor.read(cx).intention_menu().is_none()));
        assert_eq!(text(&editor, cx), sql);
    }

    /// C-4: in vim normal mode the open menu still takes Down / Enter (QE:486-506 listens on the
    /// document), and the caret stays put.
    #[gpui_kit::test]
    fn vim_normal_mode_lets_intention_menu_keys_through(cx: &mut TestAppContext) {
        let (editor, mut cx) = setup(cx, false, "postgres");
        let cx = &mut cx;
        let sql = "SELECT name FROM orders o JOIN customers c ON c.id = o.customer_id";
        type_text(&editor, sql, 11, cx);
        crate::editor::vim::reset_global();
        cx.update(|_, cx| editor.update(cx, |editor, cx| editor.set_vim_enabled(true, cx)));
        cx.run_until_parked();
        open(&editor, cx);
        cx.simulate_keystrokes("down");
        cx.run_until_parked();
        assert_eq!(cx.update(|_, cx| editor.read(cx).intention_menu().map(|(_, selected)| selected)), Some(1));
        assert_eq!(text(&editor, cx), sql);
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert!(cx.update(|_, cx| editor.read(cx).intention_menu().is_none()));
        assert!(text(&editor, cx).starts_with("SELECT \"c\".\"name\" FROM"), "{}", text(&editor, cx));
    }

    /// An edit after the menu opened makes its spans stale: running a row changes nothing.
    #[gpui_kit::test]
    fn stale_intention_ranges_do_not_apply(cx: &mut TestAppContext) {
        let (editor, mut cx) = setup(cx, false, "mysql");
        let cx = &mut cx;
        type_text(&editor, "SELECT id FROM orders o", 9, cx);
        open(&editor, cx);
        cx.update(|window, cx| {
            editor.update(cx, |editor, cx| {
                editor.input.update(cx, |input, cx| {
                    input.set_selected_range(0..0, cx);
                    input.replace("-- x\n", window, cx);
                });
                editor.run_intention_action(0, window, cx);
            })
        });
        cx.run_until_parked();
        assert_eq!(text(&editor, cx), "-- x\nSELECT id FROM orders o");
    }

    /// Nothing to offer: no menu (the key goes on).
    #[gpui_kit::test]
    fn no_actions_no_menu(cx: &mut TestAppContext) {
        let (editor, mut cx) = setup(cx, false, "postgres");
        let cx = &mut cx;
        type_text(&editor, "SELECT 1", 8, cx);
        open(&editor, cx);
        assert!(cx.update(|_, cx| editor.read(cx).intention_menu().is_none()));
    }

    /// Expand `*` takes the columns from the completion metadata.
    #[gpui_kit::test]
    fn expand_wildcard_uses_the_loaded_columns(cx: &mut TestAppContext) {
        let (editor, mut cx) = setup(cx, false, "postgres");
        let cx = &mut cx;
        type_text(&editor, "SELECT * FROM orders", 8, cx);
        open(&editor, cx);
        cx.update(|window, cx| editor.update(cx, |editor, cx| editor.run_intention_action(0, window, cx)));
        cx.run_until_parked();
        assert_eq!(text(&editor, cx), "SELECT \"id\", \"total\" FROM orders");
    }
}
