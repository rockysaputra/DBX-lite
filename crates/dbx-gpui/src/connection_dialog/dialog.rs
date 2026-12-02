//! The connection dialog shell (`components/connection/ConnectionDialog.vue`, CD): the two-step
//! wizard frame, title, close button, header drag, Esc and Cmd+A handling.
//!
//! - Frame: `<Dialog>` + `<DialogContent>` CD:5864-5870 over `components/ui/dialog/
//!   DialogContent.vue:36` (`bg-popover rounded-lg border p-4 gap-4 text-sm shadow-lg`, close
//!   button `absolute top-2 right-2` ghost `icon-sm`), flex column (CD:9293-9299).
//! - Widths CD:3444-3450: picker `880 × 720`, config `560` or `660` (wide); `max-height:
//!   calc(100vh - 2rem)` and, at a viewport of 720 px or less, the config step fills it
//!   (CD:9323-9328).
//! - Header drag CD:788-844 (`cursor-move`, a translate offset, reset on every open).
//! - Esc CD:3538-3542: on the config step of a new connection it goes back to the picker;
//!   otherwise it closes. Outside clicks never close (`@interact-outside.prevent`).
//! - `Cmd/Ctrl+A` outside text inputs is swallowed (`lib/connection/dialogTextSelection.ts`).
//!
//! The dialog is drawn in the workspace's connection dialog layer (`overlay`), not as a
//! gpui-component `Root` dialog: gpui-component centres a dialog horizontally with no offset
//! (the header drag needs one), offsets stacked dialogs by 16 px, and closes only the top
//! dialog, while this dialog closes itself after an async Save with Task 7's error modal
//! possibly stacked above it. The layer sits below the `Root` dialog layer, so that modal
//! (opened with `open_dialog`) renders above the dialog.

use crate::workspace::metrics::{ds, ds_px};
use dbx_core::models::connection::ConnectionConfig;
use gpui_kit::base::FocusTrapElement as _;
use gpui_kit::component::input::{InputEvent, InputState, SelectAll};
use gpui_kit::component::v_flex;
use gpui_kit::{
    canvas, div, prelude::*, px, AnyElement, App, Context, DispatchPhase, Entity, EventEmitter, FocusHandle,
    FontWeight, KeyBinding, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point, Render,
    SharedString, Subscription, WeakFocusHandle, Window,
};
use serde_json::Value;

use gpui_kit::component::color_picker::{ColorPickerEvent, ColorPickerState};
use gpui_kit::WeakEntity;

use super::config::connection_tab::{on_color_picked, GroupChoice};
use super::config::{ConfigInputs, ConfigPopover, Field, PopoverAnchors};
use super::database_info::{SavedInfo, TestedInfo};
use super::footer::ErrorModal;
use super::overlay;
use super::picker::{Picker, PickerView};
use super::widgets::{icon_button, ButtonVariant};
use crate::connections::form::{ConnectionForm, GlobalTimeouts, TimeoutInheritance};
use crate::connections::form_rows::{ConfigTab, SCHEMA_AWARE_TYPES};
use crate::connections::group_options;
use crate::connections::profiles::{self, PickerCategory};
use crate::connections::rules::{normalize_connect_timeout_secs, normalize_query_timeout_secs};
use crate::connections::timeout_inheritance::{global_timeouts, inheritance_for};
use crate::i18n::t;
use crate::icons::IconName;
use crate::services::Services;
use crate::settings::editor::EditorSettingsView;
use crate::theme::DbxTheme;

gpui_kit::actions!(connection_dialog, [Dismiss]);

/// The key context of the dialog frame.
pub const CONTEXT: &str = "ConnectionDialog";
/// CD:3446: `sm:h-[720px] sm:max-w-[880px]`.
pub const PICKER_WIDTH: f32 = 880.;
pub const PICKER_HEIGHT: f32 = 720.;
/// CD:3447: `sm:max-w-[560px]` / `sm:max-w-[660px]`.
pub const CONFIG_WIDTH: f32 = 560.;
pub const CONFIG_WIDE_WIDTH: f32 = 660.;
/// CD:9323: `@media (max-height: 720px)` gives the config step the full available height.
const SHORT_VIEWPORT: f32 = 720.;
/// `DialogContent.vue` `max-h-[calc(var(--dbx-viewport-height)-2rem)]` and the `p-4` positioner.
const VIEWPORT_MARGIN: f32 = overlay::VIEWPORT_MARGIN;

/// `UNSUPPORTED_VISIBLE_DATABASE_TYPES` (`lib/connection/connectionVisibleDatabases.ts:8`).
const UNSUPPORTED_VISIBLE_DATABASE_TYPES: &[&str] = &[
    "turso",
    "cloudflare-d1",
    "dynamodb",
    "elasticsearch",
    "easysearch",
    "meilisearch",
    "qdrant",
    "milvus",
    "weaviate",
    "chromadb",
    "etcd",
    "zookeeper",
    "mq",
    "nacos",
    "consul",
];

/// Binds Esc and `Cmd/Ctrl+A` inside the dialog. An `Input` keeps its own bindings (deeper
/// context): Esc propagates out of it to [`Dismiss`], `Cmd+A` selects its text.
pub fn init(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("escape", Dismiss, Some(CONTEXT)),
        KeyBinding::new("cmd-a", SelectAll, Some(CONTEXT)),
        KeyBinding::new("ctrl-a", SelectAll, Some(CONTEXT)),
    ]);
}

/// `dialogStep` (CD:770).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DialogStep {
    Select,
    Config,
}

/// New (`editingId` null) or Edit (`editingId` = the saved id).
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum DialogMode {
    New { target_group: Option<String> },
    Edit { id: String },
}

/// What the dialog reports to the workspace. `Saved` carries the config by value (emitted once
/// per save), hence the size lint. No `Debug`: the config may hold secrets.
#[allow(clippy::large_enum_variant)]
#[derive(Clone)]
pub enum ConnectionDialogEvent {
    Saved {
        config: ConnectionConfig,
        created: bool,
    },
    ConnectStarted(String),
    ConnectSucceeded(String),
    ConnectFailed(String),
    /// The Tunnel tab's Manage button (`emit('openTunnelProfileSettings')`, CD:8766): the dialog is
    /// closing, Settings opens on Tunnels.
    OpenTunnelProfileSettings,
    Closed,
}

/// Which test the footer status reports (`testResult.scope`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TestScope {
    Connection,
    SshTunnel,
}

/// `testing` / `testResult` (CD:3550-3592). `resetTestState` returns it to `Idle`.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum TestState {
    Idle,
    Running { run_id: u64 },
    Done { run_id: u64, ok: bool, message: String, scope: TestScope },
}

/// A header drag in progress: where the pointer went down and the offset at that moment.
#[derive(Clone, Copy)]
struct DragStart {
    pointer: Point<Pixels>,
    offset: Point<Pixels>,
}

pub struct ConnectionDialog {
    step: DialogStep,
    mode: DialogMode,
    pub(crate) form: ConnectionForm,
    pub(crate) config_tab: ConfigTab,
    pub(crate) picker: Picker,
    pub(crate) test_state: TestState,
    /// The `testRunId` of the running Tunnel-tab test (Task 8); see [`Self::testing_ssh_tunnel`].
    pub(crate) ssh_test_run: Option<u64>,
    /// `isSaving`.
    pub(crate) saving: bool,
    /// `testResultCopied`.
    pub(crate) test_result_copied: bool,
    /// The last successful test (`testedConfigFingerprint` and friends).
    pub(crate) tested: Option<TestedInfo>,
    /// The saved connection's database info (`savedDatabaseInfo` and fingerprints).
    pub(crate) saved_info: SavedInfo,
    /// `draftTestConnectionId`: the id a new connection is tested and saved under.
    pub(crate) draft_test_id: String,
    /// The config step's bound inputs.
    pub(crate) inputs: ConfigInputs,
    /// The Group select (new connections).
    pub(crate) group: GroupChoice,
    /// `tunnelProfileStore.profiles` (secrets included; never logged).
    pub(crate) tunnel_profiles: Vec<dbx_core::models::connection::TransportLayerConfig>,
    /// `sshConfigHosts` (the `~/.ssh/config` aliases).
    pub(crate) ssh_config_hosts: Vec<dbx_core::ssh_config::SshConfigHostEntry>,
    /// The SSH host input has focus: its `<datalist>` of `~/.ssh/config` aliases shows.
    pub(crate) ssh_host_focused: bool,
    /// The visible-databases picker's state (`visibleDatabaseNames`, `isLoadingVisibleDatabases`, its dialog).
    pub(crate) visible: super::visible_databases::VisiblePickerState,
    /// The production database picker's state.
    pub(crate) production: super::production_databases::ProductionPickerState,
    /// `connectionNoteVisibilityDraft.dirty`; the value is `form.show_note_in_sidebar`.
    pub(crate) note_draft_dirty: bool,
    /// The open config-step popover, the focus it takes, and its triggers' bounds.
    pub(crate) popover: Option<ConfigPopover>,
    pub(crate) popover_focus: FocusHandle,
    pub(crate) popover_anchors: PopoverAnchors,
    /// The custom colour's picker (in place of `<input type="color">`).
    pub(crate) color_picker: Entity<ColorPickerState>,
    /// The "Connection failed" modal last opened.
    /// The "Connection failed" modal last opened, and the `test_run_id` it was opened at: a
    /// `resetTestState` since (`showConnectionErrorDialog = false`) closes it.
    pub(crate) error_modal: Option<(WeakEntity<ErrorModal>, u64)>,
    /// `dragOffset` (CD:777): a translate of the centred frame.
    drag_offset: Point<Pixels>,
    drag: Option<DragStart>,
    pub(crate) focus: FocusHandle,
    /// The focus before the dialog opened, restored on close.
    restore_focus: Option<WeakFocusHandle>,
    closed: bool,
    /// `Cmd/Ctrl+A` presses swallowed outside the inputs (tests).
    #[cfg(test)]
    pub(crate) swallowed_select_all: usize,
    pub(crate) subscriptions: Vec<Subscription>,
}

impl EventEmitter<ConnectionDialogEvent> for ConnectionDialog {}

/// The settings a new form starts from: the global timeouts and `sidebarShowConnectionNotes`.
fn settings_defaults(cx: &App) -> (GlobalTimeouts, bool) {
    match cx.try_global::<EditorSettingsView>() {
        Some(settings) => (
            global_timeouts(settings),
            settings.get("sidebarShowConnectionNotes").and_then(Value::as_bool) == Some(true),
        ),
        None => (
            GlobalTimeouts {
                connect_secs: normalize_connect_timeout_secs(None),
                query_secs: normalize_query_timeout_secs(None),
            },
            false,
        ),
    }
}

/// `connectionCanChooseVisibleDatabases` (`connectionVisibleDatabases.ts:21`).
pub fn can_choose_visible_databases(db_type: &str) -> bool {
    !db_type.is_empty() && !UNSUPPORTED_VISIBLE_DATABASE_TYPES.contains(&db_type)
}

/// `shouldUseWideConnectionDialog` (CD:3444) on the config step: `canChooseVisibleDatabases ||
/// canChooseVisibleNacosNamespaces || (canChooseVisibleSchemas && !visibleFilterUsesSchemas)`.
/// No type in `UNSUPPORTED_VISIBLE_DATABASE_TYPES` except Nacos is schema-aware, so the last
/// term never adds a type.
pub fn uses_wide_config(form: &ConnectionForm) -> bool {
    let db_type = form.config.db_type.as_str();
    let can_choose_visible_databases = db_type != "nacos" && !UNSUPPORTED_VISIBLE_DATABASE_TYPES.contains(&db_type);
    debug_assert!(
        can_choose_visible_databases || db_type == "nacos" || !SCHEMA_AWARE_TYPES.contains(&db_type),
        "{db_type}: a schema-aware type without visible databases needs connectionUsesVisibleSchemaFilter"
    );
    can_choose_visible_databases || db_type == "nacos"
}

/// `dbCategoryForOption`: the Lite category holding a picker option.
pub(crate) fn category_for(value: &str) -> Option<PickerCategory> {
    profiles::lite_categories()
        .into_iter()
        .find(|(_, options)| options.iter().any(|option| option.value == value))
        .map(|(category, _)| category)
}

impl ConnectionDialog {
    fn new(
        mode: DialogMode,
        form: ConnectionForm,
        step: DialogStep,
        config_tab: ConfigTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let placeholder = t(cx, "connection.searchDatabasePlaceholder");
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let mut subscriptions = vec![cx.subscribe(&search, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        })];
        let (inputs, input_subscriptions) = ConfigInputs::new(&form, window, cx);
        subscriptions.extend(input_subscriptions);
        let color_picker = cx.new(|cx| ColorPickerState::new(window, cx));
        subscriptions.push(cx.subscribe(&color_picker, |this, _, event: &ColorPickerEvent, cx| {
            on_color_picked(this, event, cx);
        }));
        let category = category_for(&form.picker_value).unwrap_or(PickerCategory::Sql);
        ConnectionDialog {
            step,
            mode,
            form,
            config_tab,
            picker: Picker { view: PickerView::load(cx), category, search },
            test_state: TestState::Idle,
            ssh_test_run: None,
            saving: false,
            test_result_copied: false,
            tested: None,
            saved_info: SavedInfo::default(),
            draft_test_id: uuid::Uuid::new_v4().to_string(),
            inputs,
            group: GroupChoice::default(),
            tunnel_profiles: Vec::new(),
            ssh_config_hosts: Vec::new(),
            ssh_host_focused: false,
            visible: Default::default(),
            production: Default::default(),
            note_draft_dirty: false,
            popover: None,
            popover_focus: cx.focus_handle(),
            popover_anchors: PopoverAnchors::default(),
            color_picker,
            error_modal: None,
            drag_offset: Point::default(),
            drag: None,
            focus: cx.focus_handle(),
            restore_focus: None,
            closed: false,
            #[cfg(test)]
            swallowed_select_all: 0,
            subscriptions,
        }
    }

    /// Loads the Group select's options from the sidebar layout (`connectionGroupOptions`).
    fn load_group_options(&mut self, target: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(services) = cx.try_global::<Services>().cloned() else { return };
        let task = crate::services::runtime()
            .map(|runtime| runtime.spawn(async move { services.connections().load_layout().await }));
        let Ok(task) = task else { return };
        cx.spawn_in(window, async move |this, cx| {
            let layout = match task.await {
                Ok(Ok(layout)) => layout,
                Ok(Err(error)) => return eprintln!("DBX_GPUI connection-dialog group-options {error}"),
                Err(error) => return eprintln!("DBX_GPUI connection-dialog group-options {error}"),
            };
            let options = group_options(layout.as_ref());
            if options.is_empty() {
                return;
            }
            let _ = this.update_in(cx, |this, window, cx| this.set_group_options(options, target, window, cx));
        })
        .detach();
    }

    /// Opens the dialog for a new connection, on the picker with MySQL selected (CD:2647-2671).
    /// `target_group` is the group a Save places it in (`newConnectionGroupId`).
    pub fn open_new(target_group: Option<String>, window: &mut Window, cx: &mut App) -> Entity<ConnectionDialog> {
        let (global, show_note) = settings_defaults(cx);
        let form = ConnectionForm::new_default(global, show_note);
        let target = target_group.clone();
        let dialog = cx.new(|cx| {
            ConnectionDialog::new(
                DialogMode::New { target_group },
                form,
                DialogStep::Select,
                ConfigTab::Connection,
                window,
                cx,
            )
        });
        dialog.update(cx, |dialog, cx| {
            dialog.load_group_options(target, window, cx);
            dialog.load_transport_sources(window, cx);
        });
        Self::show(&dialog, window, cx);
        dialog
    }

    /// Opens the dialog on the config step of the saved `config` (CD:2507-2646), on
    /// `initial_tab` or the Connection tab.
    pub fn open_edit(
        config: ConnectionConfig,
        initial_tab: Option<ConfigTab>,
        window: &mut Window,
        cx: &mut App,
    ) -> Entity<ConnectionDialog> {
        let (global, show_note) = settings_defaults(cx);
        let inherit = cx
            .try_global::<EditorSettingsView>()
            .map_or(TimeoutInheritance { connect: false, query: false }, |settings| {
                inheritance_for(&config.id, settings)
            });
        let form = ConnectionForm::from_config(&config, inherit, global, show_note);
        let mode = DialogMode::Edit { id: config.id.clone() };
        let tab = initial_tab.unwrap_or(ConfigTab::Connection);
        let dialog = cx.new(|cx| ConnectionDialog::new(mode, form, DialogStep::Config, tab, window, cx));
        dialog.update(cx, |dialog, cx| {
            dialog.apply_saved_database_info(&config);
            dialog.load_transport_sources(window, cx);
            dialog.preload_visible_database_names(window, cx);
        });
        Self::show(&dialog, window, cx);
        dialog
    }

    fn show(dialog: &Entity<ConnectionDialog>, window: &mut Window, cx: &mut App) {
        let restore = window.focused(cx).map(|focus| focus.downgrade());
        // The caller closed any open connection dialog; whatever is left there (an object confirm)
        // is modal and stays.
        if overlay::host(window, cx).is_some_and(|host| host.read(cx).dialog().is_some()) {
            eprintln!("DBX_GPUI connection-dialog: another dialog is open");
            return;
        }
        if !overlay::show_dialog(dialog.clone().into(), window, cx) {
            eprintln!("DBX_GPUI connection-dialog: the window has no overlay layer");
            return;
        }
        dialog.update(cx, |dialog, cx| {
            dialog.restore_focus = restore;
            dialog.focus_step(window, cx);
        });
    }

    /// `vConnectionDialogAutoFocus` (CD:3531-3535): the search box on the picker step, the Name
    /// input on the config step (CD:6026).
    fn focus_step(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.step {
            DialogStep::Select => self.picker.search.update(cx, |input, cx| input.focus(window, cx)),
            DialogStep::Config => self.inputs.input(Field::Name).update(cx, |input, cx| input.focus(window, cx)),
        }
    }

    pub fn step(&self) -> DialogStep {
        self.step
    }

    pub fn mode(&self) -> &DialogMode {
        &self.mode
    }

    pub fn is_editing(&self) -> bool {
        matches!(self.mode, DialogMode::Edit { .. })
    }

    /// CD:5868: `connection.editTitle` while editing, else `connection.title`.
    pub fn title(&self, cx: &App) -> SharedString {
        t(cx, if self.is_editing() { "connection.editTitle" } else { "connection.title" })
    }

    /// The frame width for the current step (CD:3444-3450), before the viewport clamp.
    pub fn frame_width(&self) -> f32 {
        match self.step {
            DialogStep::Select => PICKER_WIDTH,
            DialogStep::Config if uses_wide_config(&self.form) => CONFIG_WIDE_WIDTH,
            DialogStep::Config => CONFIG_WIDTH,
        }
    }

    /// The test state as Vue shows it: a run that a `resetTestState` superseded (the form's
    /// `test_run_id` moved on, e.g. through a mode switch in the form) reads as `Idle`.
    pub fn current_test_state(&self) -> &TestState {
        static IDLE: TestState = TestState::Idle;
        match &self.test_state {
            TestState::Running { run_id } | TestState::Done { run_id, .. } if *run_id != self.form.test_run_id => &IDLE,
            state => state,
        }
    }

    /// `isTestingSshTunnel`: a Test SSH tunnel run is in flight and is still the current
    /// `testRunId`. Any `resetTestState` (CD:4465-4468), including the form-level one a layer
    /// edit runs, moves `test_run_id` on and so ends it at once, as Vue sets the flag to false;
    /// the superseded run's result is then dropped (`finally { if (runId === testRunId) … }`,
    /// CD:3612).
    pub(crate) fn testing_ssh_tunnel(&self) -> bool {
        self.ssh_test_run == Some(self.form.test_run_id)
    }

    /// `resetTestState` (CD:4465): the shown result belongs to an older identity.
    pub(crate) fn reset_test_state(&mut self) {
        self.form.reset_test_state();
        self.test_state = TestState::Idle;
        self.ssh_test_run = None;
        self.tested = None;
        self.test_result_copied = false;
    }

    /// `onDbTypeChange` (CD:2782-2793).
    pub(crate) fn select_type(&mut self, value: &str, cx: &mut Context<Self>) {
        let editing = self.is_editing();
        if !editing && value == self.form.picker_value {
            return;
        }
        if !editing {
            // `resetForm({ preservePickerState: true })` (CD:2785, CD:4998-5003): the Group choice
            // goes back to `initialConnectionGroupId` and the note-visibility draft is dropped
            // (the form resets the note value and the global timeout drafts itself). The Group
            // `Select` follows `group.selected` in `sync_selects`.
            let target = match &self.mode {
                DialogMode::New { target_group } => target_group.clone(),
                DialogMode::Edit { .. } => None,
            };
            self.group.selected = target.filter(|id| self.group.options.iter().any(|(option, _)| option == id));
            self.note_draft_dirty = false;
        }
        if let Some(category) = category_for(value) {
            self.picker.category = category;
        }
        self.form.select_profile(value, editing);
        self.reset_test_state();
        cx.notify();
    }

    /// `goToConnectionStep` (CD:3516-3523).
    pub fn go_to_config(&mut self, picker_value: &str, window: &mut Window, cx: &mut Context<Self>) {
        if picker_value != self.form.picker_value {
            self.select_type(picker_value, cx);
        }
        self.step = DialogStep::Config;
        self.config_tab = ConfigTab::Connection;
        self.picker.search.update(cx, |input, cx| input.set_value("", window, cx));
        self.focus_step(window, cx);
        cx.notify();
    }

    /// `backToDatabasePicker` (CD:3524-3529): back to the picker on the selection's category,
    /// with the test state reset.
    pub fn back_to_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(category) = category_for(&self.form.picker_value) {
            self.picker.category = category;
        }
        self.step = DialogStep::Select;
        self.popover = None;
        self.reset_test_state();
        self.focus_step(window, cx);
        cx.notify();
    }

    /// `handleDialogEscape` (CD:3538-3542), else the default close.
    fn dismiss(&mut self, _: &Dismiss, window: &mut Window, cx: &mut Context<Self>) {
        if self.step == DialogStep::Config && !self.is_editing() {
            self.back_to_picker(window, cx);
        } else {
            self.close(window, cx);
        }
    }

    /// Closes the dialog (`open = false`) and emits [`ConnectionDialogEvent::Closed`].
    pub fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.closed {
            return;
        }
        self.closed = true;
        self.drag = None;
        let restore = self.restore_focus.take();
        overlay::close_dialog(cx.entity_id(), window, cx);
        overlay::restore_focus(&self.focus, restore, window, cx);
        cx.emit(ConnectionDialogEvent::Closed);
        cx.notify();
    }

    pub fn is_closed(&self) -> bool {
        self.closed
    }

    /// The header drag offset (CD:777).
    pub fn drag_offset(&self) -> Point<Pixels> {
        self.drag_offset
    }

    fn start_drag(&mut self, event: &MouseDownEvent, cx: &mut Context<Self>) {
        self.drag = Some(DragStart { pointer: event.position, offset: self.drag_offset });
        cx.notify();
    }

    fn drag_to(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        if let Some(start) = self.drag {
            self.drag_offset = start.offset + (position - start.pointer);
            cx.notify();
        }
    }

    fn end_drag(&mut self, cx: &mut Context<Self>) {
        if self.drag.take().is_some() {
            cx.notify();
        }
    }

    /// `preventDialogDocumentSelectAll`: `Cmd/Ctrl+A` that no input took does nothing.
    fn swallow_select_all(&mut self, _: &SelectAll, _: &mut Window, _cx: &mut Context<Self>) {
        #[cfg(test)]
        {
            self.swallowed_select_all += 1;
        }
    }

    /// The config step (CD:5990-8966): the tabs (`config`) and the footer (`footer`).
    fn render_config_step(&mut self, window: &mut Window, cx: &mut Context<Self>) -> (AnyElement, AnyElement) {
        let theme = DbxTheme::get(cx);
        self.sync_inputs(window, cx);
        (self.render_config_body(window, cx), self.render_config_footer(&theme, cx))
    }

    /// While a header drag runs: window-level move / up listeners (Vue's pointer capture).
    fn drag_listener(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        self.drag?;
        let this = cx.entity().downgrade();
        Some(
            canvas(
                |_, _, _| {},
                move |_, _, window, _| {
                    let on_move = this.clone();
                    window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                        if phase != DispatchPhase::Capture {
                            return;
                        }
                        let _ = on_move.update(cx, |dialog, cx| {
                            if event.pressed_button == Some(MouseButton::Left) {
                                dialog.drag_to(event.position, cx);
                            } else {
                                dialog.end_drag(cx);
                            }
                        });
                    });
                    let on_up = this.clone();
                    window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                        if phase == DispatchPhase::Capture && event.button == MouseButton::Left {
                            let _ = on_up.update(cx, |dialog, cx| dialog.end_drag(cx));
                        }
                    });
                },
            )
            .absolute()
            .size_0(),
        )
    }
}

impl Render for ConnectionDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.close_stale_error_modal(window, cx);
        let theme = DbxTheme::get(cx);
        let viewport = window.viewport_size();
        let max_width = (viewport.width - ds_px(VIEWPORT_MARGIN * 2., window)).max(px(0.));
        let max_height = (viewport.height - ds_px(VIEWPORT_MARGIN * 2., window)).max(px(0.));
        let width = ds_px(self.frame_width(), window).min(max_width);
        let picker_step = self.step == DialogStep::Select;
        let (body, footer) =
            if picker_step { self.render_picker(window, cx) } else { self.render_config_step(window, cx) };

        // DialogHeader `gap-2 flex flex-col cursor-move select-none` with DialogTitle
        // `text-base leading-none font-medium`.
        let header = v_flex()
            .id("connection-dialog-header")
            .debug_selector(|| "connection-dialog-header".into())
            .px(ds(16.))
            .gap(ds(8.))
            .on_mouse_down(MouseButton::Left, cx.listener(|this, event, _, cx| this.start_drag(event, cx)))
            .child(
                div()
                    .debug_selector(|| "connection-dialog-title".into())
                    .text_size(ds(16.))
                    .line_height(ds(16.))
                    .font_weight(FontWeight::MEDIUM)
                    .child(self.title(cx)),
            );
        let close = icon_button("connection-dialog-close", IconName::X, 28., 16., ButtonVariant::Ghost, false, &theme)
            .absolute()
            .top(ds(8.))
            .right(ds(8.))
            .occlude()
            .on_click(cx.listener(|this, _, window, cx| this.close(window, cx)));

        let frame = v_flex()
            .id("connection-dialog")
            .debug_selector(|| "connection-dialog".into())
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::dismiss))
            .on_action(cx.listener(Self::swallow_select_all))
            .relative()
            .left(self.drag_offset.x)
            .top(self.drag_offset.y)
            .w(width)
            .max_h(max_height)
            .map(|frame| {
                if picker_step {
                    frame.h(ds(PICKER_HEIGHT))
                } else if viewport.height <= ds_px(SHORT_VIEWPORT, window) {
                    frame.h(max_height)
                } else {
                    frame
                }
            })
            .flex_shrink_0()
            .pt(ds(16.))
            .gap(ds(16.))
            .overflow_hidden()
            .rounded(theme.radius_lg)
            .border_1()
            .border_color(theme.border)
            .bg(theme.popover)
            .text_color(theme.popover_foreground)
            .text_size(ds(14.))
            .line_height(ds(20.))
            .shadow_lg()
            .child(header)
            // The picker fills its fixed height; the config step grows with its form up to the
            // frame's `max-height` (no zero flex basis, which would collapse it).
            .child(
                div()
                    .flex()
                    .flex_col()
                    .map(|body| if picker_step { body.flex_1() } else { body.flex_grow(1.) })
                    .min_h_0()
                    .px(ds(16.))
                    .child(body),
            )
            .child(footer)
            .child(close)
            .children(self.drag_listener(cx))
            .focus_trap("connection-dialog", &self.focus);

        // `DialogContent.vue` positioner: `fixed inset-0 grid place-items-center p-4`.
        div().size_full().p(ds(VIEWPORT_MARGIN)).flex().items_center().justify_center().child(frame)
    }
}

impl ConnectionDialog {
    /// `resetTestState` also closes the "Connection failed" modal (CD:4471). The resets run
    /// without a window (they bump `form.test_run_id`), so the next frame closes a modal opened
    /// for an older run.
    ///
    /// The `Cancel` reaches gpui-component's `Root`, which closes its *topmost* dialog. So the
    /// modal is closed only while it is on top: focus sits in its `Root` dialog (on the dialog's
    /// own handle, an ancestor of `modal.focus`, or inside the modal). A newer `Root` dialog above
    /// it holds focus in its own subtree; the stale modal then waits, and a later frame closes it
    /// once it is on top again.
    fn close_stale_error_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((modal, run_id)) = &self.error_modal else { return };
        if *run_id == self.form.test_run_id {
            return;
        }
        if let Some(modal) = modal.upgrade() {
            let focus = modal.read(cx).focus.clone();
            let on_top =
                window.focused(cx).is_none() || focus.contains_focused(window, cx) || focus.within_focused(window, cx);
            if !on_top {
                return;
            }
            window.defer(cx, move |window, cx| focus.dispatch_action(&gpui_kit::base::actions::Cancel, window, cx));
        }
        self.error_modal = None;
    }
}
