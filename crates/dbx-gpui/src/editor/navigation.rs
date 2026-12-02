//! Mod+click object navigation (`QueryEditor.vue:1324-1349`, `:6637-6830`; `App.vue:2491-2515`).
//!
//! With Cmd (macOS) or Ctrl held, and no Alt, the pointer over an identifier shows a pointing hand
//! (`.query-editor--table-navigation-hover`, `QE:7589`). A left click on an identifier that is not
//! a bare SQL keyword is taken by the navigation instead of adding a cursor, and opens the table
//! or view it names through the context menu's object actions
//! ([`EditorContextRequest::Object`]), so the workspace needs no new entry point.
//!
//! The target is resolved against the completion tables the editor already holds, as the context
//! menu does ([`resolve_object_parts`]): a table the cache knows, else a table the statement
//! references (`getSqlCompletionContext(..).referencedTables`).

use dbx_core::models::connection::DatabaseType;
use gpui_kit::component::{Rope, RopeExt};
use gpui_kit::{App, Context, CursorStyle, Modifiers, MouseButton, MouseDownEvent, Pixels, Point, Window};

use super::context_menu::{resolve_object_parts, EditorContextRequest, ObjectAction, ObjectTarget};
use super::hover_sql::{extract_qualified_identifier_at, is_sql_keyword, match_table};
use super::SqlEditor;
use crate::settings::editor::EditorSettingsView;
use crate::sql::completion::{context::get_context, Table};

/// What the editor keeps for the navigation.
#[derive(Debug, Default)]
pub(super) struct NavigationState {
    /// The pointer rests on an identifier with the modifier held (the pointing hand).
    pub(super) hover: bool,
}

/// `usesQueryEditorObjectNavigationModifier` (`queryEditorPointerSelection.ts:25`): Cmd or Ctrl,
/// never together with Alt.
pub fn uses_navigation_modifier(m: &Modifiers) -> bool {
    !m.alt && (m.platform || m.control)
}

/// `tableNavigationIdentifierAt` (`QE:1330-1336`): the pointer sits on an identifier that is not a
/// bare keyword (a quoted keyword is a name).
pub fn is_navigable_identifier_at(sql: &str, pos: usize) -> bool {
    let Some((parts, _, _)) = extract_qualified_identifier_at(sql, pos) else { return false };
    if parts.is_empty() {
        return false;
    }
    let quoted = parts.iter().any(|p| p.quoted);
    let identifier = parts.iter().map(|p| p.value.as_str()).collect::<Vec<_>>().join(".");
    quoted || !is_sql_keyword(&identifier)
}

/// The table or view the identifier at `pos` names, or `None` when nothing matches. The order is
/// Vue's (`QE:6709-6716`, `:6830-6851`): the completion tables, then the tables of the statement.
pub fn navigation_target_at(
    sql: &str,
    pos: usize,
    db: Option<DatabaseType>,
    database: &str,
    schema: Option<&str>,
    tables: &[Table],
) -> Option<ObjectTarget> {
    if !is_navigable_identifier_at(sql, pos) {
        return None;
    }
    let (parts, _, _) = extract_qualified_identifier_at(sql, pos)?;
    let (target, matched) = resolve_object_parts(&parts, db, database, schema, tables)?;
    if matched {
        return Some(target);
    }
    let identifier = parts.iter().map(|p| p.value.as_str()).collect::<Vec<_>>().join(".");
    let referenced: Vec<Table> = get_context(sql, pos, db.map(DatabaseType::as_str), None)
        .referenced_tables
        .into_iter()
        .map(|rt| Table { name: rt.name, schema: rt.schema, database: rt.database, ..Table::default() })
        .collect();
    let found = &referenced[match_table(&identifier, &referenced)?];
    Some(ObjectTarget { schema: target.schema.or_else(|| found.schema.clone()), ..target })
}

/// `onClickTable` (`App.vue:2491-2515`) for a table or view: a view opens its DDL (a definition
/// must not run the view's query), a table opens its data, or its DDL with
/// `clickTableNavigationTarget = "ddl"`.
pub fn navigation_action(target: &ObjectTarget, ddl: bool) -> ObjectAction {
    match target.kind.as_deref() {
        Some("view" | "materialized_view") => ObjectAction::ViewDdl,
        _ if ddl => ObjectAction::ViewDdl,
        _ => ObjectAction::ViewData,
    }
}

impl SqlEditor {
    /// Whether the pointing hand shows (the pointer on an identifier with the modifier held).
    pub fn navigation_hover(&self) -> bool {
        self.navigation.hover
    }

    /// Whether the pointing hand is painted: the hover, and the modifier still held *now*. The window
    /// delivers a modifier release only along the focused path (`QE:1347` listens on `window`), so an
    /// unfocused editor reads the live state at paint time instead.
    pub fn navigation_cursor_shows(&self, window: &Window) -> bool {
        self.navigation.hover && uses_navigation_modifier(&window.modifiers())
    }

    /// An overlay that takes the pointer over the text is open: the completion popup or the context menu.
    /// The geometry checks below see only the editor's bounds, so nothing is navigated under them.
    fn navigation_overlay_open(&self, cx: &App) -> bool {
        self.completion_popup.is_some() || self.context_menu_open(cx)
    }

    /// The identifier under `position` is a navigation target candidate: the modifier is held, a
    /// connection is set, no overlay covers the text, and the pointer is over an identifier. Only the
    /// pointer's line is read, so a pointer move copies no more than one line of a large document.
    fn navigation_offset_at(
        &mut self,
        position: Point<Pixels>,
        modifiers: &Modifiers,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<usize> {
        if !uses_navigation_modifier(modifiers) || self.metadata.is_none() || self.navigation_overlay_open(cx) {
            return None;
        }
        let state = self.input.read(cx);
        let text_x = state.text_bounds()?.origin.x;
        if !state.input_bounds().contains(&position) || position.x < text_x {
            return None;
        }
        let (offset, _) = self.offset_at_point(position, window, cx)?;
        is_navigable_in_rope(self.input.read(cx).text(), offset).then_some(offset)
    }

    /// `updateTableNavigationHover` (`QE:1337-1345`), on every pointer move.
    pub(super) fn update_navigation_hover(
        &mut self,
        position: Point<Pixels>,
        modifiers: &Modifiers,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let on = self.navigation_offset_at(position, modifiers, window, cx).is_some();
        self.set_navigation_hover(on, cx);
    }

    /// `clearTableNavigationHoverOnModifierRelease` (`QE:1347`) and the blur and leave clears.
    pub(super) fn navigation_modifiers_changed(&mut self, modifiers: &Modifiers, cx: &mut Context<Self>) {
        if !uses_navigation_modifier(modifiers) {
            self.set_navigation_hover(false, cx);
        }
    }

    pub(super) fn set_navigation_hover(&mut self, on: bool, cx: &mut Context<Self>) {
        if self.navigation.hover != on {
            self.navigation.hover = on;
            cx.notify();
        }
    }

    /// The pointing hand of the frame being painted.
    pub(super) fn paint_navigation_cursor(&self, window: &mut Window) {
        if self.navigation_cursor_shows(window) {
            window.set_window_cursor_style(CursorStyle::PointingHand);
        }
    }

    /// The `mousedown` of `QE:6648-6697`: a modified left click on an identifier is the
    /// navigation's, whatever it resolves to (Vue prevents the default before it resolves), so no
    /// cursor is added and the caret stays. Returns whether the click was taken.
    pub(super) fn navigation_click(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.set_navigation_hover(false, cx);
        if event.button != MouseButton::Left {
            return false;
        }
        let Some(offset) = self.navigation_offset_at(event.position, &event.modifiers, window, cx) else {
            return false;
        };
        // The statement's tables need the whole document: read it at click time only.
        let text = self.text(cx);
        let source = self.metadata.as_ref().map(|m| (m.target.database.clone(), m.target.schema.clone()));
        let (database, schema) = source.unwrap_or_default();
        let target = {
            let shared = self.completion.borrow();
            navigation_target_at(
                &text,
                offset,
                self.database_type,
                &database,
                schema.as_deref(),
                &shared.schema.0.tables,
            )
        };
        if let Some(target) = target {
            let ddl =
                cx.try_global::<EditorSettingsView>().is_some_and(|view| view.click_table_navigation_target() == "ddl");
            let action = navigation_action(&target, ddl);
            // The View DDL row is disabled without the hook (`context_menu.rs`); a click does nothing
            // there either, except that a table falls back to its data.
            let ddl_ready = crate::structure_editor::ddl_hook::view_ddl_available(cx);
            match (action, ddl_ready) {
                (ObjectAction::ViewDdl, false)
                    if matches!(target.kind.as_deref(), Some("view" | "materialized_view")) => {}
                (ObjectAction::ViewDdl, false) => {
                    cx.emit(EditorContextRequest::Object { action: ObjectAction::ViewData, target })
                }
                _ => cx.emit(EditorContextRequest::Object { action, target }),
            }
        }
        true
    }
}

/// [`is_navigable_identifier_at`] over the pointer's line of `text` alone: the identifier scan is
/// line-bounded, so the verdict is the same as over the whole document.
pub(super) fn is_navigable_in_rope(text: &Rope, offset: usize) -> bool {
    if offset > text.len() {
        return false;
    }
    let row = text.offset_to_point(offset).row;
    let start = text.line_start_offset(row);
    // Through the line break, so a pointer on it sees the document's next byte, not the end of the text.
    let end = (text.line_end_offset(row) + 1).min(text.len()).max(offset);
    is_navigable_identifier_at(&text.slice(start..end).to_string(), offset - start)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(name: &str, schema: Option<&str>, kind: Option<&str>) -> Table {
        Table {
            name: name.into(),
            schema: schema.map(str::to_string),
            kind: kind.map(str::to_string),
            ..Table::default()
        }
    }

    #[test]
    fn modifier_is_cmd_or_ctrl_without_alt() {
        let mut m = Modifiers::none();
        assert!(!uses_navigation_modifier(&m));
        m.platform = true;
        assert!(uses_navigation_modifier(&m));
        m.alt = true;
        assert!(!uses_navigation_modifier(&m));
        let ctrl = Modifiers { control: true, ..Modifiers::none() };
        assert!(uses_navigation_modifier(&ctrl));
    }

    #[test]
    fn identifiers_are_targets_but_bare_keywords_are_not() {
        let sql = "select * from orders";
        assert!(is_navigable_identifier_at(sql, 16));
        assert!(!is_navigable_identifier_at(sql, 2), "select is a keyword");
        assert!(!is_navigable_identifier_at(sql, 6), "whitespace");
        assert!(is_navigable_identifier_at("select * from \"select\"", 16), "a quoted keyword is a name");
    }

    #[test]
    fn target_comes_from_the_completion_tables() {
        let tables = [table("orders", Some("public"), Some("table")), table("v_sales", Some("public"), Some("view"))];
        let sql = "select * from public.v_sales";
        let target = navigation_target_at(sql, 24, Some(DatabaseType::Postgres), "app", None, &tables).unwrap();
        assert_eq!((target.name.as_str(), target.kind.as_deref()), ("v_sales", Some("view")));
        assert_eq!(target.schema.as_deref(), Some("public"));
        assert_eq!(navigation_action(&target, false), ObjectAction::ViewDdl, "a view opens its DDL");
        let orders = navigation_target_at(
            "select * from orders",
            16,
            Some(DatabaseType::Postgres),
            "app",
            Some("public"),
            &tables,
        )
        .unwrap();
        assert_eq!(navigation_action(&orders, false), ObjectAction::ViewData);
        assert_eq!(navigation_action(&orders, true), ObjectAction::ViewDdl, "clickTableNavigationTarget = ddl");
    }

    #[test]
    fn an_unknown_name_resolves_to_nothing_but_a_referenced_table_does() {
        let tables = [table("orders", Some("public"), Some("table"))];
        // A column: not a table, nor a table of the statement.
        let sql = "select total from orders";
        assert_eq!(navigation_target_at(sql, 8, Some(DatabaseType::Postgres), "app", None, &tables), None);
        // Not cached, but the statement reads it (`QE:6830`).
        let sql = "select * from staging_rows";
        let target = navigation_target_at(sql, 16, Some(DatabaseType::Postgres), "app", None, &tables).unwrap();
        assert_eq!((target.name.as_str(), target.kind), ("staging_rows", None));
    }
}
