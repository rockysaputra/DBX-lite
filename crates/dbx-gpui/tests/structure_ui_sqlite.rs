//! P3.4 Task 8 against a real SQLite file (runs, no `#[ignore]`): the structure editor built as the
//! workspace builds it (`CoreStructureBackend`, `CoreApplyPorts`) creates a table, rebuilds it to change a
//! column type through the revision-checked plan, then renames a column through the alter route. Every
//! step is checked in the file (`dbx_core::schema::get_columns_core`, a read-back query), not through
//! the SQL text. Temp data dirs and temp SQLite files only.
//!
//! Vue: `TSE:1734` (preview route), `:1758`, `:1786`, `:3739` (rebuild apply with the revision),
//! `:3759-3763` (create-mode save), `:5200` (notice).

mod structure_live;

use gpui_kit::TestAppContext;
use structure_live::{new_column, open_editor, scalar, script, sqlite_fixture, table_columns};

const TABLE: &str = "dbx_p34_items";

/// Create mode → a type change (rebuild, data kept) → a rename (alter), on one file.
#[gpui_kit::test]
fn create_and_alter_sqlite_table_round_trip(cx: &mut TestAppContext) {
    let f = sqlite_fixture();

    // Create mode (`TSE:3913`, `:1734`, `:3759-3763`).
    let mut create = open_editor(cx, &f, "main", Some("main"), "");
    assert!(create.read(|editor, _| editor.is_create_mode()));
    create.edit(|draft| {
        draft.new_table_name = format!("  {TABLE} ");
        draft.columns.push(new_column("id", "INTEGER", true));
        draft.columns.push(new_column("label", "TEXT", false));
    });
    let statements = create.settle();
    assert_eq!(statements.len(), 1, "{statements:?}");
    assert!(statements[0].starts_with("CREATE TABLE") && statements[0].contains(TABLE), "{statements:?}");
    assert!(create.read(|editor, _| editor.can_apply()));
    let before = create.events.borrow().len();
    assert!(create.apply(), "create failed: {}", create.error());
    assert_eq!(create.events.borrow()[before..], ["draft:null", "saved:false", "close"]);

    let names: Vec<String> = table_columns(&f, "main", "main", TABLE).into_iter().map(|c| c.name).collect();
    assert_eq!(names, ["id", "label"]);
    script(&f, "main", &format!("INSERT INTO {TABLE} (id, label) VALUES (1, '7')"));

    // Edit mode, a type change: the rebuild plan with its revision (`TSE:1120-1121`, `:3739`).
    let mut edit = open_editor(cx, &f, "main", Some("main"), TABLE);
    edit.wait_loaded();
    assert_eq!(edit.names(), ["id", "label"]);
    edit.edit(|draft| {
        let label = draft.columns.iter_mut().find(|column| column.name == "label").expect("label");
        label.data_type = "INTEGER".into();
    });
    assert!(edit.read(|editor, _| editor.shows_sqlite_rebuild_notice()));
    let plan = edit.settle();
    let warnings = edit.read(|editor, _| editor.state().preview.warnings.clone());
    assert!(!plan.is_empty() && warnings.is_empty(), "plan {plan:?}, warnings {warnings:?}");
    let revision = edit.read(|editor, _| editor.state().preview.sqlite_revision.clone());
    assert!(revision.as_deref().is_some_and(|revision| !revision.is_empty()), "{revision:?}");
    assert!(edit.read(|editor, _| editor.can_apply()));
    assert!(edit.apply(), "rebuild failed: {}", edit.error());
    assert!(edit.events.borrow().iter().any(|event| event == "saved:false"));

    let label = table_columns(&f, "main", "main", TABLE).into_iter().find(|c| c.name == "label").expect("label");
    assert!(label.data_type.eq_ignore_ascii_case("INTEGER"), "{}", label.data_type);
    assert_eq!(scalar(&f, "main", &format!("SELECT COUNT(*) FROM {TABLE}")), "1", "the rebuild keeps the rows");
    // The post-save refresh reloaded the new type: nothing is pending any more.
    edit.wait_loaded();
    assert!(!edit.read(|editor, _| editor.shows_sqlite_rebuild_notice()));
    assert!(edit.read(|editor, _| editor.state().preview.statements.is_empty()));

    // A rename alone: the alter route, no revision.
    edit.edit(|draft| {
        let label = draft.columns.iter_mut().find(|column| column.name == "label").expect("label");
        label.name = "title".into();
    });
    assert!(!edit.read(|editor, _| editor.shows_sqlite_rebuild_notice()));
    let rename = edit.settle();
    assert!(rename.iter().any(|statement| statement.contains("RENAME COLUMN")), "{rename:?}");
    assert_eq!(edit.read(|editor, _| editor.state().preview.sqlite_revision.clone()), None);
    assert!(edit.apply(), "rename failed: {}", edit.error());

    let names: Vec<String> = table_columns(&f, "main", "main", TABLE).into_iter().map(|c| c.name).collect();
    assert_eq!(names, ["id", "title"]);
    assert_eq!(scalar(&f, "main", &format!("SELECT title FROM {TABLE} WHERE id = 1")), "7");
}
