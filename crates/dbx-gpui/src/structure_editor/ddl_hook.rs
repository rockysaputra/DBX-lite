//! The DDL hand-offs to P3.5 (R2, R3).
//!
//! - R2: the DDL tab inside the editor is a [`StructureDdlTab`] built by the [`DdlTabFactory`] in the
//!   [`DdlTabHook`] global. Until P3.5 Task 3 installs one, the tab strip hides the DDL trigger and
//!   `TableInfoTab::Ddl` resolves to the first supported tab.
//! - R3: View DDL for a table or view (the data-tab toolbar, the editor context menu) goes through the
//!   [`ViewDdlHook`] global. A row or button whose hook is missing stays drawn disabled.

use gpui_kit::{AnyElement, App, Context, Global, Task, Window};

use super::state::EditorContext;
use super::surface::StructureEditor;
use crate::structure::persist::StructureEditorDraft;
use crate::structure::preview::DdlEdit;
use crate::workspace::Workspace;

/// The DDL tab body (P3.5 Task 3). The editor owns it and calls it; it owns its DDL text and its
/// editor. The editor decides when the text loads ([`StructureDdlTab::fetch`]) and waits for it
/// where Vue does.
pub trait StructureDdlTab {
    /// `ddlContent` / `ddlDraft`: feeds the preview (`PreviewInput.ddl`) and the persisted draft.
    fn ddl_edit(&self) -> &DdlEdit;
    fn render(&mut self, window: &mut Window, cx: &mut Context<StructureEditor>) -> AnyElement;
    /// The DDL tab became the active one (the mount on DDL included). Loading the text is not part of
    /// it: the editor calls [`StructureDdlTab::fetch`].
    fn on_activated(&mut self, window: &mut Window, cx: &mut Context<StructureEditor>);
    /// The DDL tab stopped being visible (`destroyDdlEditor`, `TSE:4096`).
    fn on_deactivated(&mut self, cx: &mut Context<StructureEditor>);
    /// `fetchDdl(force)` (`TSE:343-357`): loads the text unless it already loaded (`force` loads it
    /// again). The task resolves once the text, or the `-- Error:` text, is in. The editor awaits it at
    /// the mount and in Refresh before the draft counts as hydrated (`TSE:3916`, `:1880`), and calls it
    /// when the DDL tab becomes active (`TSE:4155`) and after a save on it (`TSE:2328`).
    fn fetch(&mut self, force: bool, window: &mut Window, cx: &mut Context<StructureEditor>) -> Task<()>;
    /// `ddlLoading`: the fetch is in flight (Refresh is disabled, `TSE:4202`).
    fn is_loading(&self) -> bool;
    /// Reads the editor text into `ddl_edit().draft`; true when the draft changed
    /// ([`StructureEditor::on_ddl_edited`] uses it).
    fn sync_draft(&mut self, cx: &App) -> bool;
    /// After a successful apply: the text and the draft are dropped (`ddlFetched = false`,
    /// `TSE:3755-3757`); the editor refetches when DDL is the active tab.
    fn on_saved(&mut self, cx: &mut Context<StructureEditor>);
    /// `reloadStructureFromDatabase` drops the edited script (`TSE:1877`).
    fn reset_draft(&mut self, cx: &mut Context<StructureEditor>);
    /// Mod+F on the DDL tab (`TSE:3149`); true when handled.
    fn focus_search(&mut self, window: &mut Window, cx: &mut Context<StructureEditor>) -> bool;
}

/// Builds the DDL tab of an editor (edit mode only), with the restored draft when there is one.
pub type DdlTabFactory = fn(
    &EditorContext,
    Option<&StructureEditorDraft>,
    &mut Window,
    &mut Context<StructureEditor>,
) -> Box<dyn StructureDdlTab>;

/// R2: the installed DDL tab factory, if any.
#[derive(Default)]
pub struct DdlTabHook(pub Option<DdlTabFactory>);

impl Global for DdlTabHook {}

/// R3: what View DDL opens (P3.5 Task 2).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ViewDdlRequest {
    pub connection_id: String,
    pub database: String,
    pub schema: Option<String>,
    pub catalog: Option<String>,
    pub name: String,
    /// `TABLE`, `VIEW` or `MATERIALIZED_VIEW`.
    pub object_type: String,
}

pub type ViewDdlHandler = fn(&mut Workspace, ViewDdlRequest, &mut Window, &mut Context<Workspace>);

/// R3: the installed View DDL handler, if any.
#[derive(Default)]
pub struct ViewDdlHook(pub Option<ViewDdlHandler>);

impl Global for ViewDdlHook {}

/// A DDL tab factory is installed (R2).
pub fn ddl_tab_available(cx: &App) -> bool {
    ddl_tab_factory(cx).is_some()
}

/// The installed DDL tab factory.
pub fn ddl_tab_factory(cx: &App) -> Option<DdlTabFactory> {
    cx.try_global::<DdlTabHook>().and_then(|hook| hook.0)
}

/// A View DDL handler is installed (R3).
pub fn view_ddl_available(cx: &App) -> bool {
    view_ddl_handler(cx).is_some()
}

/// The installed View DDL handler.
pub fn view_ddl_handler(cx: &App) -> Option<ViewDdlHandler> {
    cx.try_global::<ViewDdlHook>().and_then(|hook| hook.0)
}
