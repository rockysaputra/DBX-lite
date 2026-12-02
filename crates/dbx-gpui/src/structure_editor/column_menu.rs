//! The column context menu (Task 4): `columnContextMenuItems` (`TSE:3246-3274`) on the shared
//! `widgets::context_menu::ContextMenu` (`CustomContextMenu.vue`).
//!
//! A right-click on a row that is part of a multi-selection acts on the whole selection (in row
//! order, dropped rows left out); otherwise on that row. A dropped row only offers Restore.

use gpui_kit::{prelude::*, Context, Pixels, Point, SharedString, Window};

use super::column_rules::can_drop_column;
use super::state::{ColumnSelection, EditorContext};
use super::surface::StructureEditor;
use crate::i18n::{t, t_args};
use crate::icons::IconName;
use crate::structure::capabilities::can_add_table_structure_column;
use crate::structure::draft::ColumnDraft;
use crate::widgets::context_menu::{ContextMenu, ContextMenuEvent, MenuItem};

/// What a menu row does.
#[derive(Clone, Debug, PartialEq)]
pub enum ColumnMenuAction {
    /// `toggleDropColumn` of a dropped row.
    Restore(String),
    /// `copyColumnRows(targets)`.
    Copy(Vec<String>),
    /// `dropOrRemoveColumns(targets)`.
    DropOrRemove(Vec<String>),
}

/// One menu row: the label key (with `{count}` for the batch labels), icon, `disabled`,
/// `variant: "destructive"` and the action. A struct in place of the brief's tuple.
#[derive(Clone, Debug, PartialEq)]
pub struct ColumnMenuEntry {
    pub label_key: &'static str,
    pub count: Option<usize>,
    pub icon: IconName,
    pub disabled: bool,
    pub destructive: bool,
    pub action: ColumnMenuAction,
}

/// `columnContextMenuItems(column)` (`TSE:3251-3274`).
pub fn column_context_menu(
    column: &ColumnDraft,
    sel: &ColumnSelection,
    columns: &[ColumnDraft],
    ctx: &EditorContext,
    create_mode: bool,
) -> Vec<ColumnMenuEntry> {
    if column.marked_for_drop {
        return vec![ColumnMenuEntry {
            label_key: "structureEditor.restore",
            count: None,
            icon: IconName::RefreshCw,
            disabled: !can_drop_column(column, ctx, create_mode),
            destructive: false,
            action: ColumnMenuAction::Restore(column.id.clone()),
        }];
    }
    let batch = sel.ids.iter().any(|id| *id == column.id) && sel.ids.len() > 1;
    // `selectedColumnsInOrder` (`TSE:3204-3208`).
    let targets: Vec<&ColumnDraft> = if batch {
        columns.iter().filter(|item| sel.ids.contains(&item.id) && !item.marked_for_drop).collect()
    } else {
        vec![column]
    };
    let count = targets.len();
    let all_droppable = targets.iter().all(|item| item.original.is_none() || can_drop_column(item, ctx, create_mode));
    let ids: Vec<String> = targets.iter().map(|item| item.id.clone()).collect();
    let drop_label = if batch {
        "structureEditor.dropSelectedColumns"
    } else if column.original.is_some() {
        "structureEditor.drop"
    } else {
        "structureEditor.remove"
    };
    vec![
        ColumnMenuEntry {
            label_key: if batch { "structureEditor.copySelectedColumns" } else { "structureEditor.copyColumn" },
            count: batch.then_some(count),
            icon: IconName::Copy,
            disabled: !can_add_table_structure_column(ctx.db(), create_mode),
            destructive: false,
            action: ColumnMenuAction::Copy(ids.clone()),
        },
        ColumnMenuEntry {
            label_key: drop_label,
            count: batch.then_some(count),
            icon: IconName::Trash2,
            disabled: !all_droppable,
            destructive: true,
            action: ColumnMenuAction::DropOrRemove(ids),
        },
    ]
}

/// The translated label of an entry (`t(key, { count })`).
pub fn column_menu_label(entry: &ColumnMenuEntry, cx: &gpui_kit::App) -> SharedString {
    match entry.count {
        Some(count) => t_args(cx, entry.label_key, &[("count", &count.to_string())]),
        None => t(cx, entry.label_key),
    }
}

impl StructureEditor {
    /// The menu entity, created on first use; its activations run the column operations.
    fn ensure_column_menu(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Entity<ContextMenu<ColumnMenuAction>> {
        if let Some(menu) = &self.column_ops.menu {
            return menu.clone();
        }
        let menu = cx.new(|_| ContextMenu::<ColumnMenuAction>::new());
        let sub = cx.subscribe_in(
            &menu,
            window,
            |this: &mut Self, _, event: &ContextMenuEvent<ColumnMenuAction>, window, cx| {
                match event {
                    ContextMenuEvent::Activated(action) => match action.clone() {
                        ColumnMenuAction::Restore(id) => this.toggle_drop_column(&id, window, cx),
                        ColumnMenuAction::Copy(ids) => this.copy_column_rows(&ids, window, cx),
                        ColumnMenuAction::DropOrRemove(ids) => this.drop_or_remove_columns(&ids, window, cx),
                    },
                    // `isOpen` ends: the row loses its open-menu highlight (`TSE:4434`).
                    ContextMenuEvent::Closed => {
                        this.column_ops.menu_row = None;
                        this.column_ops.menu_entries.clear();
                        cx.notify();
                    }
                }
            },
        );
        self.column_ops.menu = Some(menu.clone());
        self.column_ops.menu_sub = Some(sub);
        menu
    }

    /// The right-click menu of a column row (`CustomContextMenu` over `columnContextMenuItems`,
    /// `TSE:4432`), at the pointer.
    pub fn column_context_menu(&mut self, id: &str, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(column) = self.state.draft.columns.iter().find(|column| column.id == id).cloned() else { return };
        let entries = column_context_menu(
            &column,
            &self.state.column_selection,
            &self.state.draft.columns,
            &self.ctx,
            self.ctx.create_mode(),
        );
        let items: Vec<MenuItem<ColumnMenuAction>> = entries
            .iter()
            .map(|entry| {
                let mut item = MenuItem::new(column_menu_label(entry, cx));
                item.icon = Some(entry.icon);
                item.disabled = entry.disabled;
                item.destructive = entry.destructive;
                item.action = Some(entry.action.clone());
                item
            })
            .collect();
        let menu = self.ensure_column_menu(window, cx);
        if menu.update(cx, |menu, cx| menu.open(at, items, window, cx)) {
            self.column_ops.menu_row = Some(id.to_string());
            self.column_ops.menu_entries = entries;
            cx.notify();
        }
    }

    /// Closes the column menu (`CustomContextMenu` closes on any keydown; a key the editor takes
    /// through the R4 interceptor never reaches the menu's keystroke observer).
    pub(super) fn close_column_menu(&mut self, cx: &mut Context<Self>) {
        if let Some(menu) = self.column_ops.menu.clone() {
            menu.update(cx, |menu, cx| menu.close(cx));
        }
    }

    /// The open column menu: its row and the translated labels (a test seam).
    pub fn open_column_menu(&self, cx: &gpui_kit::App) -> Option<(String, Vec<String>)> {
        let row = self.column_ops.menu_row.clone()?;
        let labels =
            self.column_ops.menu_entries.iter().map(|entry| column_menu_label(entry, cx).to_string()).collect();
        Some((row, labels))
    }

    /// The open column menu's entries (a test seam).
    pub fn open_column_menu_entries(&self) -> &[ColumnMenuEntry] {
        &self.column_ops.menu_entries
    }

    /// Runs an entry's action as its click does (a test seam).
    #[doc(hidden)]
    pub fn activate_column_menu_entry(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(menu) = self.column_ops.menu.clone() else { return };
        menu.update(cx, |menu, cx| menu.click_item(index, None, cx));
    }
}
