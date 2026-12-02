//! `TransferTaskTree` (`TTT`): the pure rows, search, drop rules and menus, and the view over an
//! in-memory task store.

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

use gpui_kit::component::dialog::DialogEntrance;
use gpui_kit::component::WindowExt as _;
use gpui_kit::{div, point, px, Entity, Modifiers, MouseButton, TestAppContext, VisualTestContext};

use super::*;
use crate::connection_dialog::modal_queue::test_support::{click, window};
use crate::data_transfer::library::{TransferTaskFolder, TransferTaskLibrary};
use crate::data_transfer::test_support::{install_store, mutate, seed_task, task_config};

// ---------------------------------------------------------------------- the pure model

fn folder(id: &str, parent: Option<&str>, name: &str, order: f64) -> TransferTaskFolder {
    TransferTaskFolder {
        id: id.into(),
        parent_folder_id: parent.map(str::to_string),
        name: name.into(),
        order_index: order,
        created_at: String::new(),
        updated_at: String::new(),
    }
}

fn task(id: &str, folder: Option<&str>, name: &str, source: &str, target: &str, order: f64) -> TransferTask {
    let mut config = task_config(&["t"]);
    config.source_database = source.into();
    config.target_database = target.into();
    TransferTask {
        id: id.into(),
        folder_id: folder.map(str::to_string),
        name: name.into(),
        order_index: order,
        config,
        created_at: String::new(),
        updated_at: String::new(),
    }
}

/// `Reports` (`Nightly` inside it), tasks in each and one at the root.
fn library() -> TransferTaskLibrary {
    TransferTaskLibrary {
        folders: vec![folder("f1", None, "Reports", 0.), folder("f2", Some("f1"), "Nightly", 0.)],
        tasks: vec![
            task("t1", Some("f2"), "orders", "shop", "wh", 0.),
            task("t2", Some("f1"), "daily", "shop", "wh", 0.),
            task("t3", None, "misc", "crm", "wh", 0.),
        ],
    }
}

fn ids(model: &RowModel) -> Vec<String> {
    model
        .rows
        .iter()
        .map(|row| match row {
            Row::Folder { id, depth, expanded, count } => {
                format!("F:{id}@{depth}{}({count})", if *expanded { "+" } else { "-" })
            }
            Row::Task { id, depth } => format!("T:{id}@{depth}"),
            Row::Unfiled => "U".into(),
        })
        .collect()
}

#[test]
fn rows_nest_folders_then_root_tasks_with_counts() {
    let model = build_rows(&library(), "", &HashSet::new(), false);
    // Folders start expanded; a folder's count includes its descendants' tasks.
    assert_eq!(ids(&model), ["F:f1@0+(2)", "F:f2@1+(1)", "T:t1@2", "T:t2@1", "T:t3@0"]);
    let collapsed = HashSet::from(["f1".to_string()]);
    assert_eq!(ids(&build_rows(&library(), "", &collapsed, false)), ["F:f1@0-(2)", "T:t3@0"]);
    // The Ungrouped header shows while a task is dragged and there are folders.
    assert_eq!(ids(&build_rows(&library(), "", &HashSet::new(), true)).iter().filter(|row| *row == "U").count(), 1);
    assert!(build_rows(&TransferTaskLibrary::default(), "", &HashSet::new(), false).rows.is_empty());
    assert!(!build_rows(&TransferTaskLibrary::default(), "", &HashSet::new(), false).has_any_visible);
}

/// `taskMatchesQuery`, `folderBranchMatchesQuery` and `includeAllTasksForMatchedFolder` (TTT:45-84).
#[test]
fn search_filters_tasks_and_keeps_matching_folder_branches() {
    // A task name: its folder branch stays, the other tasks go.
    assert_eq!(ids(&build_rows(&library(), "orders", &HashSet::new(), false)), ["F:f1@0+(2)", "F:f2@1+(1)", "T:t1@2"]);
    // A folder name: every task of that folder shows, the other branch does not.
    assert_eq!(ids(&build_rows(&library(), "reports", &HashSet::new(), false)), ["F:f1@0+(2)", "T:t2@1"]);
    // A source database name reaches the root task.
    assert_eq!(ids(&build_rows(&library(), "crm", &HashSet::new(), false)), ["T:t3@0"]);
    // The query is trimmed and case-insensitive; nothing matches, nothing shows.
    assert_eq!(search_query("  ORDERS "), "orders");
    assert!(!build_rows(&library(), "zzz", &HashSet::new(), false).has_any_visible);
    // While a task is dragged under a search the Ungrouped header shows even without root matches.
    assert_eq!(ids(&build_rows(&library(), "orders", &HashSet::new(), true)).last().map(String::as_str), Some("U"));
}

/// `nextFolderDefaultName` (TTT:198-205): `base`, `base1`, `base2`, no separator.
#[test]
fn new_folder_default_names_count_up() {
    let mut lib = library();
    assert_eq!(next_folder_default_name(&lib, None, "New folder"), "New folder");
    lib.folders.push(folder("a", None, "New folder", 1.));
    assert_eq!(next_folder_default_name(&lib, None, "New folder"), "New folder1");
    lib.folders.push(folder("b", None, " new FOLDER1 ", 2.));
    assert_eq!(next_folder_default_name(&lib, None, "New folder"), "New folder2");
    // Another parent counts separately.
    assert_eq!(next_folder_default_name(&lib, Some("f1"), "New folder"), "New folder");
}

/// `updateDropTarget` and `performDrop` (TTT:442-475, 509-532).
#[test]
fn drop_rules_follow_vue() {
    // Folder over folder: thirds. Task over task: halves.
    assert_eq!(drop_position(ItemKind::Folder, DropKind::Folder, 2., 30.), Some(DropPosition::Before));
    assert_eq!(drop_position(ItemKind::Folder, DropKind::Folder, 15., 30.), Some(DropPosition::Inside));
    assert_eq!(drop_position(ItemKind::Folder, DropKind::Folder, 28., 30.), Some(DropPosition::After));
    assert_eq!(drop_position(ItemKind::Task, DropKind::Task, 10., 32.), Some(DropPosition::Before));
    assert_eq!(drop_position(ItemKind::Task, DropKind::Task, 20., 32.), Some(DropPosition::After));
    assert_eq!(drop_position(ItemKind::Task, DropKind::Folder, 1., 32.), Some(DropPosition::Inside));
    assert_eq!(drop_position(ItemKind::Task, DropKind::Unfiled, 1., 32.), Some(DropPosition::Inside));
    assert_eq!(drop_position(ItemKind::Folder, DropKind::Task, 10., 32.), None);
    assert_eq!(drop_position(ItemKind::Folder, DropKind::Unfiled, 10., 32.), None);

    assert_eq!(
        drop_action((ItemKind::Folder, "a"), (DropKind::Folder, "b"), DropPosition::After),
        Some(DropAction::ReorderFolders { dragged: "a".into(), target: "b".into(), pos: LibraryDrop::After })
    );
    assert_eq!(
        drop_action((ItemKind::Folder, "a"), (DropKind::Folder, "b"), DropPosition::Inside),
        Some(DropAction::MoveFolder { dragged: "a".into(), parent: "b".into() })
    );
    assert_eq!(
        drop_action((ItemKind::Task, "t"), (DropKind::Folder, "f"), DropPosition::Inside),
        Some(DropAction::MoveTask { task: "t".into(), folder: Some("f".into()) })
    );
    assert_eq!(
        drop_action((ItemKind::Task, "t"), (DropKind::Unfiled, UNFILED_DROP_TARGET_ID), DropPosition::Inside),
        Some(DropAction::MoveTask { task: "t".into(), folder: None })
    );
    assert_eq!(
        drop_action((ItemKind::Task, "t"), (DropKind::Task, "u"), DropPosition::Before),
        Some(DropAction::ReorderTasks { dragged: "t".into(), target: "u".into(), pos: LibraryDrop::Before })
    );
    assert_eq!(drop_action((ItemKind::Task, "t"), (DropKind::Task, "u"), DropPosition::Inside), None);
    assert_eq!(drop_action((ItemKind::Folder, "f"), (DropKind::Unfiled, "x"), DropPosition::Inside), None);
}

/// `taskMoveMenuItems` (TTT:282-290): Ungrouped, a separator, then every folder by path in order.
#[test]
fn move_submenu_lists_ungrouped_and_folders() {
    let lib = library();
    let translate = |key: &str| key.to_string();
    let items = menu_for(&ContextTarget::Task("t1".into()), &lib, &translate);
    let labels: Vec<&str> = items.iter().map(|item| item.label.as_ref()).collect();
    assert_eq!(
        labels,
        [
            "transfer.tasks.open",
            "transfer.tasks.duplicate",
            "transfer.tasks.moveToFolder",
            "",
            "transfer.tasks.rename",
            "",
            "transfer.tasks.delete",
        ]
    );
    assert!(items.last().expect("delete").destructive);
    let submenu = &items[2].children;
    let sub: Vec<(&str, bool)> = submenu.iter().map(|item| (item.label.as_ref(), item.disabled)).collect();
    // `allFolders` is flat by order index, then name: both are 0, so `Nightly` (f2) precedes `Reports`.
    // t1 sits in `Nightly`: its own folder is disabled, Ungrouped is enabled.
    assert_eq!(
        sub,
        [("transfer.tasks.ungrouped", false), ("", false), ("Reports / Nightly", true), ("Reports", false)]
    );
    assert_eq!(submenu[2].action, Some(TreeAction::MoveTask { task: "t1".into(), folder: Some("f2".into()) }));
    // A root task: Ungrouped is disabled.
    let root = menu_for(&ContextTarget::Task("t3".into()), &lib, &translate);
    assert!(root[2].children[0].disabled);

    let panel = menu_for(&ContextTarget::Panel, &lib, &translate);
    assert_eq!(
        panel.iter().map(|item| item.action.clone()).collect::<Vec<_>>(),
        [Some(TreeAction::NewTask), Some(TreeAction::NewFolder(None))]
    );
    let folder_menu = menu_for(&ContextTarget::Folder("f1".into()), &lib, &translate);
    assert_eq!(
        folder_menu.iter().filter_map(|item| item.action.clone()).collect::<Vec<_>>(),
        [
            TreeAction::NewFolder(Some("f1".into())),
            TreeAction::RenameFolder("f1".into()),
            TreeAction::DeleteFolder("f1".into())
        ]
    );
}

// ---------------------------------------------------------------------- the view

struct Rig {
    cx: VisualTestContext,
    store: Entity<TransferTaskStore>,
    tree: Entity<TransferTaskTree>,
    events: Rc<RefCell<Vec<TaskTreeEvent>>>,
}

fn rig(cx: &mut TestAppContext) -> Rig {
    let mut cx = window(cx);
    cx.update(|window, _| window.activate_window());
    let store = cx.update(|_, cx| install_store(cx));
    let tree = cx.update(|window, cx| {
        let store = store.clone();
        cx.new(|cx| TransferTaskTree::new(store, window, cx))
    });
    let events = Rc::new(RefCell::new(Vec::new()));
    let sink = events.clone();
    cx.update(|_, cx| {
        cx.subscribe(&tree, move |_, event: &TaskTreeEvent, _| sink.borrow_mut().push(event.clone())).detach()
    });
    cx.run_until_parked();
    Rig { cx, store, tree, events }
}

impl Rig {
    /// The tree drawn 240 x 400 in the root dialog layer.
    fn show(&mut self) {
        self.cx.simulate_resize(gpui_kit::size(px(1200.), px(900.)));
        let tree = self.tree.clone();
        self.cx.update(|window, cx| {
            window.open_dialog(cx, move |layer, window, _| {
                layer
                    .w(crate::workspace::metrics::ds_px(260., window))
                    .centered()
                    .p_0()
                    .close_button(false)
                    .overlay_closable(false)
                    .entrance(DialogEntrance::None)
                    .child(div().w(px(240.)).h(px(400.)).child(tree.clone()))
            });
        });
        self.cx.run_until_parked();
    }

    fn library(&mut self) -> TransferTaskLibrary {
        let store = self.store.clone();
        self.cx.update(|_, cx| store.read(cx).library().clone())
    }

    fn act(&mut self, f: impl FnOnce(&mut TransferTaskTree, &mut Window, &mut Context<TransferTaskTree>)) {
        let tree = self.tree.clone();
        self.cx.update(|window, cx| tree.update(cx, |tree, cx| f(tree, window, cx)));
        self.cx.run_until_parked();
    }

    fn toast(&mut self) -> Option<String> {
        self.cx.update(|_, cx| Toast::message(cx)).map(|message| message.to_string())
    }

    fn text(&mut self, key: &str, args: &[(&str, &str)]) -> String {
        self.cx.update(|_, cx| t_args(cx, key, args).to_string())
    }

    fn seed(&mut self, name: &str, folder: Option<&str>) -> TransferTask {
        let store = self.store.clone();
        seed_task(&mut self.cx, &store, name, folder, task_config(&["orders"]))
    }

    fn seed_folder(&mut self, name: &str, parent: Option<&str>) -> String {
        let store = self.store.clone();
        match mutate(
            &mut self.cx,
            &store,
            LibraryOp::CreateFolder { name: name.into(), parent: parent.map(str::to_string) },
        ) {
            LibraryOutcome::Folder(folder) => folder.id,
            other => panic!("{other:?}"),
        }
    }
}

#[gpui_kit::test]
fn new_task_toolbar_requests_blank(cx: &mut TestAppContext) {
    let mut r = rig(cx);
    r.show();
    assert!(r.cx.debug_bounds("transfer-task-header").is_some());
    assert!(r.cx.debug_bounds("transfer-task-empty").is_some(), "no saved tasks: the empty text");
    click(&mut r.cx, "transfer-task-new");
    assert_eq!(r.events.borrow().as_slice(), [TaskTreeEvent::NewBlank]);
    // New folder creates `New folder` and edits its name in place.
    click(&mut r.cx, "transfer-task-new-folder");
    let lib = r.library();
    assert_eq!(lib.folders.iter().map(|folder| folder.name.as_str()).collect::<Vec<_>>(), ["New folder"]);
    let renaming = r.tree.read_with(&r.cx, |tree, _| tree.renaming().cloned());
    assert_eq!(renaming, Some((ItemKind::Folder, lib.folders[0].id.clone())));
}

/// `confirmRename` (TTT:177-190): a conflict toasts `transfer.tasks.saveFailed` with the conflict text.
#[gpui_kit::test]
fn rename_conflict_toasts_save_failed(cx: &mut TestAppContext) {
    let mut r = rig(cx);
    r.seed("a", None);
    let b = r.seed("b", None);
    r.act(|tree, window, cx| tree.start_rename_task(&b.id, window, cx));
    r.act(|tree, window, cx| {
        tree.rename_input().update(cx, |input, cx| input.set_value("a", window, cx));
        tree.confirm_rename(window, cx);
    });
    let conflict = r.text("transfer.tasks.nameConflict", &[("name", "a")]);
    let expected = r.text("transfer.tasks.saveFailed", &[("message", &conflict)]);
    assert_eq!(r.toast(), Some(expected));
    assert!(r.tree.read_with(&r.cx, |tree, _| tree.renaming().is_none()));
    let names: Vec<String> = r.library().tasks.into_iter().map(|task| task.name).collect();
    assert!(names.contains(&"b".to_string()), "b keeps its name: {names:?}");

    // An empty name does nothing, and a valid one renames.
    r.act(|tree, window, cx| tree.start_rename_task(&b.id, window, cx));
    r.act(|tree, window, cx| {
        tree.rename_input().update(cx, |input, cx| input.set_value("  ", window, cx));
        tree.confirm_rename(window, cx);
    });
    assert!(r.library().tasks.iter().any(|task| task.name == "b"));
    r.act(|tree, window, cx| tree.start_rename_task(&b.id, window, cx));
    r.act(|tree, window, cx| {
        tree.rename_input().update(cx, |input, cx| input.set_value(" c ", window, cx));
        tree.confirm_rename(window, cx);
    });
    assert!(r.library().tasks.iter().any(|task| task.name == "c"));
}

/// `duplicateTask` (TTT:261-268): a `_copyN` sibling whose name is then edited in place.
#[gpui_kit::test]
fn duplicate_appends_copy_name(cx: &mut TestAppContext) {
    let mut r = rig(cx);
    let source = r.seed("sync", None);
    r.act(|tree, window, cx| tree.run_action(TreeAction::DuplicateTask(source.id.clone()), window, cx));
    let mut names: Vec<String> = r.library().tasks.into_iter().map(|task| task.name).collect();
    names.sort();
    assert_eq!(names, ["sync", "sync_copy1"]);
    let copy = r.library().tasks.into_iter().find(|task| task.name == "sync_copy1").expect("copy");
    let renaming = r.tree.read_with(&r.cx, |tree, _| tree.renaming().cloned());
    assert_eq!(renaming, Some((ItemKind::Task, copy.id)));
    // A second duplicate of the source counts on.
    r.act(|tree, window, cx| tree.run_action(TreeAction::DuplicateTask(source.id.clone()), window, cx));
    assert!(r.library().tasks.iter().any(|task| task.name == "sync_copy2"));
}

/// The move action reaches the store; the menu is built from the same library.
#[gpui_kit::test]
fn move_action_moves_the_task_into_a_folder(cx: &mut TestAppContext) {
    let mut r = rig(cx);
    let folder = r.seed_folder("Nightly", None);
    let task = r.seed("sync", None);
    r.act(|tree, window, cx| {
        tree.run_action(TreeAction::MoveTask { task: task.id.clone(), folder: Some(folder.clone()) }, window, cx)
    });
    assert_eq!(r.library().task(&task.id).and_then(|task| task.folder_id.clone()), Some(folder));
}

/// `executeDelete` (TTT:239-259): the confirm asks first; deleting a folder takes its tasks and clears
/// the selection when the loaded task was inside.
#[gpui_kit::test]
fn delete_folder_confirms_then_cascades(cx: &mut TestAppContext) {
    let mut r = rig(cx);
    let folder = r.seed_folder("Nightly", None);
    let inside = r.seed("sync", Some(&folder));
    let outside = r.seed("misc", None);
    r.act(|tree, _, cx| tree.set_selected(Some(inside.id.clone()), cx));

    r.act(|tree, window, cx| tree.run_action(TreeAction::DeleteFolder(folder.clone()), window, cx));
    assert!(r.cx.debug_bounds("choice-confirm").is_some(), "the delete confirm");
    assert!(r.cx.debug_bounds("choice-cancel").is_some());
    click(&mut r.cx, "choice-cancel");
    assert_eq!(r.library().folders.len(), 1, "cancelled: nothing deleted");
    assert!(r.events.borrow().is_empty());

    r.act(|tree, window, cx| tree.run_action(TreeAction::DeleteFolder(folder.clone()), window, cx));
    click(&mut r.cx, "choice-confirm");
    let lib = r.library();
    assert!(lib.folders.is_empty());
    assert_eq!(lib.tasks.iter().map(|task| task.id.as_str()).collect::<Vec<_>>(), [outside.id.as_str()], "the cascade");
    assert_eq!(r.events.borrow().as_slice(), [TaskTreeEvent::SelectedCleared]);
    assert_eq!(r.tree.read_with(&r.cx, |tree, _| tree.selected().map(str::to_string)), None);
}

/// Deleting an unselected task leaves the selection alone.
#[gpui_kit::test]
fn deleting_another_task_keeps_the_selection(cx: &mut TestAppContext) {
    let mut r = rig(cx);
    let kept = r.seed("kept", None);
    let gone = r.seed("gone", None);
    r.act(|tree, _, cx| tree.set_selected(Some(kept.id.clone()), cx));
    r.act(|tree, window, cx| tree.run_action(TreeAction::DeleteTask(gone.id.clone()), window, cx));
    click(&mut r.cx, "choice-confirm");
    assert_eq!(r.library().tasks.len(), 1);
    assert!(r.events.borrow().is_empty());
}

fn center(r: &mut Rig, selector: &'static str) -> gpui_kit::Point<gpui_kit::Pixels> {
    r.cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is not rendered")).center()
}

/// A press that moves 5 px or more becomes a drag; releasing over a folder moves the task into it.
#[gpui_kit::test]
fn drag_task_into_folder_moves_it(cx: &mut TestAppContext) {
    let mut r = rig(cx);
    let folder = r.seed_folder("Nightly", None);
    let task = r.seed("sync", None);
    r.show();
    // Rows: the folder, then the root task.
    let (from, to) = (center(&mut r, "transfer-task-row-1"), center(&mut r, "transfer-task-row-0"));
    r.cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    r.cx.simulate_mouse_move(to, Some(MouseButton::Left), Modifiers::none());
    r.cx.run_until_parked();
    assert!(r.tree.read_with(&r.cx, |tree, _| tree.is_dragging()));
    assert!(r.cx.debug_bounds("transfer-task-drag-ghost").is_some(), "the ghost follows the pointer");
    assert!(
        r.cx.debug_bounds("transfer-task-unfiled").is_some(),
        "the Ungrouped drop header shows while a task is dragged"
    );
    r.cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
    r.cx.run_until_parked();
    assert!(!r.tree.read_with(&r.cx, |tree, _| tree.is_dragging()));
    assert_eq!(r.library().task(&task.id).and_then(|task| task.folder_id.clone()), Some(folder));
    assert!(r.events.borrow().is_empty(), "a drop is not a click");
}

/// `DRAG_THRESHOLD`: under 5 design px the press is a click, which selects (loads) the task.
#[gpui_kit::test]
fn drag_below_threshold_is_a_click(cx: &mut TestAppContext) {
    let mut r = rig(cx);
    let folder = r.seed_folder("Nightly", None);
    let task = r.seed("sync", None);
    r.show();
    let from = center(&mut r, "transfer-task-row-1");
    r.cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    r.cx.simulate_mouse_move(from + point(px(2.), px(1.)), Some(MouseButton::Left), Modifiers::none());
    r.cx.simulate_mouse_up(from + point(px(2.), px(1.)), MouseButton::Left, Modifiers::none());
    r.cx.run_until_parked();
    assert!(!r.tree.read_with(&r.cx, |tree, _| tree.is_dragging()));
    assert_eq!(r.library().task(&task.id).and_then(|task| task.folder_id.clone()), None, "nothing moved");
    let _ = folder;
    let saved = r.library().task(&task.id).cloned().expect("task");
    assert_eq!(r.events.borrow().as_slice(), [TaskTreeEvent::Select(saved)]);
}

/// A folder click toggles it (the search is covered by the pure rows above).
#[gpui_kit::test]
fn folder_click_toggles(cx: &mut TestAppContext) {
    let mut r = rig(cx);
    let folder = r.seed_folder("Nightly", None);
    r.seed("sync", Some(&folder));
    r.show();
    assert_eq!(r.tree.read_with(&r.cx, |tree, cx| tree.row_model(cx).rows.len()), 2, "the folder and its task");
    click(&mut r.cx, "transfer-task-row-0");
    assert!(!r.tree.read_with(&r.cx, |tree, _| tree.is_expanded(&folder)), "collapsed");
    assert_eq!(r.tree.read_with(&r.cx, |tree, cx| tree.row_model(cx).rows.len()), 1);
    click(&mut r.cx, "transfer-task-row-0");
    assert!(r.tree.read_with(&r.cx, |tree, _| tree.is_expanded(&folder)));
}

/// `markSuppressedClick` clears the previous timer: only the latest mark's deferral clears the flag,
/// once the event is handled.
#[gpui_kit::test]
fn suppression_is_cleared_once_and_by_the_latest_mark(cx: &mut TestAppContext) {
    let mut r = rig(cx);
    let tree = r.tree.clone();
    r.cx.update(|_, cx| {
        tree.update(cx, |tree, cx| {
            tree.mark_suppressed_click(cx);
            tree.mark_suppressed_click(cx);
            assert!(tree.suppress_click.get(), "set while the event is handled");
        });
    });
    r.cx.run_until_parked();
    assert!(!r.tree.read_with(&r.cx, |tree, _| tree.suppress_click.get()), "cleared afterwards");
    assert_eq!(r.tree.read_with(&r.cx, |tree, _| tree.suppress_generation.get()), 2);
}
