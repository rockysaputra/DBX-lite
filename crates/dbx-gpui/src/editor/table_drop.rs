//! The table-reference drop target of the SQL editor (`QueryEditor.vue:3663-3767`
//! `insertTableReferencePayload`, `showQueryEditorDropCaretAt`).
//!
//! A sidebar row (table, view, database, column) dragged over the editor shows a drop caret at
//! the document position under the pointer (`posAtCoords` + `coordsAtPos`); releasing inserts the
//! text [`table_reference_insert_text`] builds there, the caret after it, as one undoable edit. A
//! read-only editor takes nothing. Without a position under the pointer the text replaces the
//! selection (Vue: `dropPos ?? selection`).

use gpui_kit::{Bounds, Context, Focusable as _, Pixels, Point, Window};

use super::SqlEditor;
use crate::settings::editor::EditorSettingsView;
use crate::sidebar::table_reference_drag::{table_reference_insert_text, InsertOptions, TableReferencePayload};

/// The `sidebarCopyTableNameSeparator` / `sidebarCopyTableNameIncludeSchema` settings
/// (`QueryEditor.vue:3673-3677`): the separator name serves tables and columns alike.
fn insert_options(cx: &gpui_kit::App) -> InsertOptions {
    let (separator, include_schema) = match cx.try_global::<EditorSettingsView>() {
        Some(view) => (
            view.get("sidebarCopyTableNameSeparator").and_then(|value| value.as_str()).map(str::to_string),
            view.get("sidebarCopyTableNameIncludeSchema").and_then(|value| value.as_bool()),
        ),
        None => (None, None),
    };
    InsertOptions {
        table_name_separator: separator.clone(),
        column_name_separator: separator,
        include_table_schema: include_schema,
        column_fallback: None,
    }
}

impl SqlEditor {
    /// The text a drop of `payload` inserts (`tableReferenceInsertText` with the editor's database
    /// type and the sidebar copy settings).
    pub fn table_reference_text(&self, payload: &TableReferencePayload, cx: &gpui_kit::App) -> String {
        table_reference_insert_text(payload, self.database_type, &insert_options(cx))
    }

    /// While a reference is dragged over the editor: the caret line at the position under `point`
    /// (hidden outside the editor, over a read-only one, or with no position).
    pub(super) fn table_drag_over(
        &mut self,
        point: Point<Pixels>,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let hairline = crate::workspace::metrics::ds_px(1., window);
        let next = if self.read_only || !bounds.contains(&point) {
            None
        } else {
            self.offset_at_point(point, window, cx).and_then(|(offset, _)| {
                let state = self.input.read(cx);
                let caret = state.range_to_bounds(&(offset..offset))?;
                let height = state.line_height().map(f32::from).unwrap_or_else(|| f32::from(caret.size.height));
                Some(Bounds::new(caret.origin - bounds.origin, gpui_kit::size(hairline, gpui_kit::px(height))))
            })
        };
        if self.table_drop_caret != next {
            self.table_drop_caret = next;
            cx.notify();
        }
    }

    /// The drop: inserts the reference at `position` (the pointer, window coordinates) and focuses
    /// the editor. Returns whether anything was inserted.
    pub fn drop_table_reference(
        &mut self,
        payload: &TableReferencePayload,
        position: Option<Point<Pixels>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.table_drop_caret = None;
        cx.notify();
        if self.read_only {
            return false;
        }
        let text = self.table_reference_text(payload, cx);
        if text.is_empty() {
            return false;
        }
        let selection = self.selection(cx);
        let drop_offset = position.and_then(|point| self.offset_at_point(point, window, cx)).map(|(offset, _)| offset);
        // `from = dropPos ?? selection.from; to = dropPos == null && !selection.empty ? selection.to : from`.
        let range = match drop_offset {
            Some(offset) => offset..offset,
            None => selection,
        };
        self.input.update(cx, |input, cx| {
            input.set_selected_range(range, cx);
            // `userEvent: "input.drop"` (QE:3682-3687): not typing, so the silent, atomic path.
            input.replace(text, window, cx);
        });
        let handle = self.input.focus_handle(cx);
        window.focus(&handle, cx);
        true
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use gpui_kit::{AppContext as _, TestAppContext};

    use super::*;
    use crate::sidebar::table_reference_drag::parse_table_reference_payload;

    fn setup(cx: &mut TestAppContext) -> (gpui_kit::Entity<SqlEditor>, gpui_kit::VisualTestContext) {
        cx.update(|cx| {
            gpui_kit::component::init(cx);
            super::super::init(cx);
        });
        let slot = Rc::new(RefCell::new(None));
        let out = slot.clone();
        let window = cx.add_window(move |window, cx| {
            let view = cx.new(|cx| SqlEditor::new(window, cx));
            *out.borrow_mut() = Some(view.clone());
            gpui_kit::component::Root::new(view, window, cx)
        });
        let editor = slot.borrow_mut().take().expect("editor");
        (editor, gpui_kit::VisualTestContext::from_window(window.into(), cx))
    }

    /// `drag_table_into_editor_inserts_reference`: a dropped table inserts its quoted, qualified name
    /// at the caret; a read-only editor takes nothing.
    #[gpui_kit::test]
    fn drag_table_into_editor_inserts_reference(cx: &mut TestAppContext) {
        let (editor, mut cx) = setup(cx);
        let payload = parse_table_reference_payload(Some(
            r#"{"kind":"dbx-table-reference","connectionId":"c1","database":"appdb","tableName":"orders","schema":"public","databaseType":"postgres"}"#,
        ))
        .unwrap();
        cx.update(|window, cx| editor.update(cx, |editor, cx| editor.set_text("select * from ", window, cx)));
        let inserted = cx.update(|window, cx| {
            editor.update(cx, |editor, cx| {
                let end = editor.text(cx).len();
                editor.input.update(cx, |input, cx| input.set_selected_range(end..end, cx));
                editor.drop_table_reference(&payload, None, window, cx)
            })
        });
        assert!(inserted);
        assert_eq!(cx.update(|_, cx| editor.read(cx).text(cx)), "select * from \"public\".\"orders\"");
        cx.update(|_, cx| editor.update(cx, |editor, _| editor.read_only = true));
        let again = cx.update(|window, cx| {
            editor.update(cx, |editor, cx| editor.drop_table_reference(&payload, None, window, cx))
        });
        assert!(!again);
    }
}
