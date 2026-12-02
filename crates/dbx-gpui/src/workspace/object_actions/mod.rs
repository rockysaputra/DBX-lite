//! The object-action orchestrator (P3.2, ruling R1): the one entry every sidebar table, object,
//! database and schema action goes through ([`Workspace::on_object_action`]). The workspace owns the
//! executor, the tabs and the overlay, so it opens the P3.1 confirms, runs the SQL through the guarded
//! executor and applies the follow-ups on the tree and the tabs. The Object Browser (P3.6) calls the
//! same entry with [`ActionOrigin::ObjectBrowser`] (R17).
//!
//! - `single`: drop table, drop object, truncate, empty and vacuum (Task 1).
//! - `rename`: the rename dialog and the source-backed routine rename (Task 2).
//! - `batch`: batch drop, truncate and empty, and the MySQL AUTO_INCREMENT, single and batch (Task 3).
//! - `duplicate`: Duplicate Structure (Task 4).
//! - `paste`: Paste Table from the tree clipboard (Task 5).
//! - `database`: create, drop and rename database, properties, create and drop schema, schema comment,
//!   the SQLite attach (Task 7).
//! - `structure`: Edit Structure and Create Table, which open a structure tab (P3.4 Task 9, R8).
//! - `ddl_source`: View Source, Edit View, Change Open Mode, Export Structure and Copy Structure As
//!   (P3.5 Task 7).

mod batch;
mod database;
pub mod ddl_source;
mod duplicate;
mod paste;
mod rename;
mod single;
mod sqlite_backup;
mod structure;
pub(super) use structure::{editor_ddl_request, editor_structure_request};
#[cfg(test)]
mod tests;

use std::rc::Rc;

use gpui_kit::{App, Context, Task, Window};

use super::Workspace;
use crate::objects::sidebar::{
    tab_matches_dropped_object, tab_matches_refresh_target, ActionOrigin, DroppedObjectTarget, ObjectAction,
    TableRefreshTarget,
};
use crate::query::guarded::SqlRunner;
use crate::sidebar::node::TreeNode;
use crate::tabs::model::TabId;

/// Tests run the object actions on a fake runner.
#[cfg(test)]
pub(crate) struct TestObjectRunner(pub(crate) Rc<dyn SqlRunner>);

#[cfg(test)]
impl gpui_kit::Global for TestObjectRunner {}

impl Workspace {
    /// The one entry for every object action (R1, R17); the sidebar subscription passes
    /// [`ActionOrigin::Sidebar`]. Every [`ObjectAction`] has its run (Task 7 landed the last ones).
    pub(crate) fn on_object_action(
        &mut self,
        action: ObjectAction,
        node: TreeNode,
        selection: Vec<TreeNode>,
        origin: ActionOrigin,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            ObjectAction::DropTable
            | ObjectAction::DropObject
            | ObjectAction::DropTableChild
            | ObjectAction::Truncate
            | ObjectAction::Empty
            | ObjectAction::Vacuum => self.run_single_action(action, node, origin, window, cx),
            ObjectAction::BatchDrop => self.run_batch_drop(node, selection, origin, window, cx),
            ObjectAction::BatchTruncate => self.run_batch_truncate(node, selection, origin, window, cx),
            ObjectAction::BatchEmpty => self.run_batch_empty(node, selection, origin, window, cx),
            ObjectAction::AutoIncrement => self.run_auto_increment(node, origin, window, cx),
            ObjectAction::BatchAutoIncrement => self.run_batch_auto_increment(node, selection, origin, window, cx),
            ObjectAction::Rename => self.run_rename(node, origin, window, cx),
            ObjectAction::DuplicateStructure => self.run_duplicate_structure(node, origin, window, cx),
            ObjectAction::PasteTable => self.run_paste_table(node, origin, window, cx),
            ObjectAction::BackupSqlite => self.run_sqlite_backup(node, window, cx),
            ObjectAction::RestoreSqlite => self.run_sqlite_restore(node, window, cx),
            ObjectAction::CreateNamespace => self.run_create_namespace(node, origin, window, cx),
            ObjectAction::CreateSchema => self.run_create_schema(node, origin, window, cx),
            ObjectAction::DropDatabase => self.run_drop_database(node, origin, window, cx),
            ObjectAction::DropSchema => self.run_drop_schema(node, origin, window, cx),
            ObjectAction::RenameDatabase => self.run_rename_database(node, origin, window, cx),
            ObjectAction::EditDatabaseProperties => self.run_edit_database_properties(node, origin, window, cx),
            ObjectAction::EditSchemaComment => self.run_edit_schema_comment(node, origin, window, cx),
            ObjectAction::EditStructure | ObjectAction::CreateTable => {
                self.run_structure_action(action, node, window, cx)
            }
            ObjectAction::ViewDdl => self.view_ddl_for_node(node, selection, window, cx),
            ObjectAction::ViewSource
            | ObjectAction::EditView
            | ObjectAction::ChangeOpenMode
            | ObjectAction::ExportStructure
            | ObjectAction::CopyStructureTsv
            | ObjectAction::CopyStructureMarkdown => self.run_ddl_source_action(action, node, selection, window, cx),
        }
    }

    /// `closeDroppedTableObjectTabs` (`QS:3930-3934`): the matching data and structure tabs close
    /// without the dirty prompt (`closeTabsWhere` → `force_close_tab`).
    pub(super) fn close_dropped_object_tabs(&mut self, target: &DroppedObjectTarget, cx: &mut Context<Self>) {
        let ids: Vec<TabId> = self
            .tab_store
            .read(cx)
            .tabs()
            .iter()
            .filter(|tab| tab_matches_dropped_object(tab, target))
            .map(|tab| tab.id.clone())
            .collect();
        for id in ids {
            self.force_close_tab(&id, cx);
        }
    }

    /// `refreshDataTabsForTable` (`QS:4031-4041`): each matching data surface reloads its page,
    /// superseding a load in flight (`supersedeBusy`). A failed reload shows in its tab; nothing is
    /// toasted (`refreshMutatedTableDataTabsForNode` only logs, `RH:2685-2693`).
    pub(super) fn refresh_table_data_tabs(
        &mut self,
        targets: Vec<TableRefreshTarget>,
        cx: &mut Context<Self>,
    ) -> Task<()> {
        let ids: Vec<TabId> = self
            .tab_store
            .read(cx)
            .tabs()
            .iter()
            .filter(|tab| targets.iter().any(|target| tab_matches_refresh_target(tab, target)))
            .map(|tab| tab.id.clone())
            .collect();
        let surfaces: Vec<_> =
            ids.iter().filter_map(|id| self.contents.get(id).and_then(|content| content.data().cloned())).collect();
        let loads: Vec<Task<()>> =
            surfaces.into_iter().map(|surface| surface.update(cx, |surface, cx| surface.refresh(cx))).collect();
        cx.spawn(async move |_, _| {
            for load in loads {
                load.await;
            }
        })
    }

    /// The runner of one action: a fresh `Executor`, so a Cancel Query reaches the instance that ran it.
    pub(super) fn object_runner(&self, cx: &App) -> Rc<dyn SqlRunner> {
        #[cfg(test)]
        if let Some(runner) = cx.try_global::<TestObjectRunner>() {
            return runner.0.clone();
        }
        Rc::new(self.executor_for(cx))
    }
}
