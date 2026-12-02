//! The Settings page: `components/editor/EditorSettingsDialog.vue` with
//! `variant="page"` (opened from the toolbar as the settings pseudo-tab).
//!
//! Frame (page variant): root `h-full bg-background`, content `flex flex-col
//! gap-4 p-4`; header `h2` with the Settings icon and `settings.title`; then
//! `settings-layout` (`flex-col gap-3`, `lg:flex-row` at >= 1024 px viewport):
//! the category nav (`settingsCategoryNav`, desktop entries; a 160 px column
//! with `border-r pr-3` at >= 1024 px, else a horizontal strip with `border-b
//! pb-3`) and the content column (search box, scroll area, apply footer).
//!
//! Every tab edits one [`SettingsDraft`] (`crate::settings::draft`): `hasChanges`, Apply / Apply
//! and Close (`persistSettings`: the draft's `commit`, saved off the UI thread), Close with the
//! unsaved-changes dialog, and Reset Defaults (`resetDefaultsForTab`) all go through it, on every
//! tab of `settingsTabsWithApplyFooter`. The shared widgets are in [`form`].
//!
//! Built: the Appearance tab's language select (`settings.languageTitle`, `LOCALE_OPTIONS`, hover
//! preview), theme mode buttons (Light / Dark / Follow System) and App Layout cards; the Editor tab
//! ([`editor_tab`], with the theme customizer in [`theme_customizer`]). Every other Appearance
//! control renders disabled in its Vue position with its stored value ([`appearance`]), as do the
//! other categories and the search box ([`UNBUILT_SETTINGS`], listed in
//! `docs/gpui/parity-gaps.md`, "Settings page").

mod appearance;
pub mod column_templates;
pub mod data;
pub mod editor_tab;
pub mod form;
pub mod formatter;
pub mod navigation;
pub mod shortcuts;
pub mod snippets;
pub mod theme_customizer;
pub mod tunnels;
pub mod type_color_schemes;

use crate::workspace::metrics::{ds, ds_px, ds_px_cx, rem_px};
use std::cell::Cell;
use std::rc::Rc;

use dbx_core::storage::DesktopSettings;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    anchored, canvas, deferred, div, point, prelude::*, px, svg, AnyElement, App, Bounds, BoxShadow, Context, Div,
    EventEmitter, FocusHandle, FontWeight, Hsla, KeyDownEvent, MouseButton, Pixels, Rgba, SharedString, Size, Stateful,
    Subscription, Window,
};

use super::text_sm;
use crate::i18n::{t, t_args, I18n, Locale};
use crate::icons::IconName;
use crate::services::Services;
use crate::settings::draft::{AppliedSettings, ApplyEffects, DuckDbStartup, SettingsDraft};
use crate::settings::editor::{AppLayout, EditorSettingsView};
use crate::settings::keys::LOCALE;
use crate::settings::{SettingsStore, ThemeMode};
use crate::theme::{self, mix, with_opacity, DbxTheme};

/// Tailwind `lg` (and the page's `@media (min-width: 1024px)` overrides).
pub const LG_BREAKPOINT: f32 = 1024.;
/// `.settings-category-nav { width: 10rem }` at >= 1024 px.
pub const NAV_WIDTH: f32 = 160.;

/// `SettingsCategory` values in `settingsCategoryNav` order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsCategory {
    Appearance,
    Editor,
    Formatter,
    Navigation,
    Data,
    Backups,
    Tunnels,
    Shortcuts,
    Snippets,
    Sync,
    Ai,
    Mcp,
    About,
}

/// `settingsCategoryNav` on desktop (`backups` shown, web-only `security` not).
pub const SETTINGS_NAV: [SettingsCategory; 13] = [
    SettingsCategory::Appearance,
    SettingsCategory::Editor,
    SettingsCategory::Formatter,
    SettingsCategory::Navigation,
    SettingsCategory::Data,
    SettingsCategory::Backups,
    SettingsCategory::Tunnels,
    SettingsCategory::Shortcuts,
    SettingsCategory::Snippets,
    SettingsCategory::Sync,
    SettingsCategory::Ai,
    SettingsCategory::Mcp,
    SettingsCategory::About,
];

impl SettingsCategory {
    /// The Vue `SettingsCategory` value.
    pub fn value(self) -> &'static str {
        match self {
            SettingsCategory::Appearance => "appearance",
            SettingsCategory::Editor => "editor",
            SettingsCategory::Formatter => "formatter",
            SettingsCategory::Navigation => "navigation",
            SettingsCategory::Data => "data",
            SettingsCategory::Backups => "backups",
            SettingsCategory::Tunnels => "tunnels",
            SettingsCategory::Shortcuts => "shortcuts",
            SettingsCategory::Snippets => "snippets",
            SettingsCategory::Sync => "sync",
            SettingsCategory::Ai => "ai",
            SettingsCategory::Mcp => "mcp",
            SettingsCategory::About => "about",
        }
    }

    pub fn label_key(self) -> &'static str {
        match self {
            SettingsCategory::Appearance => "settings.appearanceTab",
            SettingsCategory::Editor => "settings.editorTab",
            SettingsCategory::Formatter => "settings.sqlFormatterTab",
            SettingsCategory::Navigation => "settings.navigationTab",
            SettingsCategory::Data => "settings.dataTab",
            SettingsCategory::Backups => "databaseBackup.title",
            SettingsCategory::Tunnels => "settings.tunnelsTab",
            SettingsCategory::Shortcuts => "settings.shortcutsTab",
            SettingsCategory::Snippets => "settings.snippetsTab",
            SettingsCategory::Sync => "settings.syncTab",
            SettingsCategory::Ai => "settings.aiTab",
            SettingsCategory::Mcp => "settings.mcpTab",
            SettingsCategory::About => "settings.aboutTab",
        }
    }

    /// Element id and debug selector of the nav button.
    pub fn nav_id(self) -> &'static str {
        match self {
            SettingsCategory::Appearance => "settings-nav-appearance",
            SettingsCategory::Editor => "settings-nav-editor",
            SettingsCategory::Formatter => "settings-nav-formatter",
            SettingsCategory::Navigation => "settings-nav-navigation",
            SettingsCategory::Data => "settings-nav-data",
            SettingsCategory::Backups => "settings-nav-backups",
            SettingsCategory::Tunnels => "settings-nav-tunnels",
            SettingsCategory::Shortcuts => "settings-nav-shortcuts",
            SettingsCategory::Snippets => "settings-nav-snippets",
            SettingsCategory::Sync => "settings-nav-sync",
            SettingsCategory::Ai => "settings-nav-ai",
            SettingsCategory::Mcp => "settings-nav-mcp",
            SettingsCategory::About => "settings-nav-about",
        }
    }

    /// The categories with content: Appearance and Editor (`editor_tab`).
    pub fn built(self) -> bool {
        matches!(
            self,
            SettingsCategory::Appearance
                | SettingsCategory::Editor
                | SettingsCategory::Navigation
                | SettingsCategory::Data
                | SettingsCategory::Shortcuts
                | SettingsCategory::Snippets
                | SettingsCategory::Formatter
                | SettingsCategory::Tunnels
        )
    }

    /// `settingsTabsWithApplyFooter`.
    pub fn has_apply_footer(self) -> bool {
        matches!(
            self,
            SettingsCategory::Editor
                | SettingsCategory::Formatter
                | SettingsCategory::Appearance
                | SettingsCategory::Navigation
                | SettingsCategory::Data
                | SettingsCategory::Shortcuts
                | SettingsCategory::Snippets
        )
    }
}

/// Controls rendered disabled in their Vue position. Each is listed in
/// `docs/gpui/parity-gaps.md` ("Settings page").
pub const UNBUILT_SETTINGS: &[&str] = &[
    "settings-nav-backups",
    "settings-nav-sync",
    "settings-nav-ai",
    "settings-nav-mcp",
    "settings-nav-about",
    "settings-search",
    // Appearance, in Vue order. Everything else on the page is built (Ruling R5 keeps these:
    // the tray icon and update notifications are P7, the icon theme P7, the background image P6).
    "settings-show-tray-icon",
    "settings-update-notifications",
    "settings-icon-theme",
    "settings-background-image",
];

/// One `lib/app/localeOptions.ts` entry (labels are literals, not i18n keys).
pub struct LocaleOption {
    pub locale: Locale,
    pub flag: &'static str,
    pub label: &'static str,
}

/// `LOCALE_OPTIONS`, in its order.
pub const LOCALE_OPTIONS: [LocaleOption; 10] = [
    LocaleOption { locale: Locale::En, flag: "🇺🇸", label: "English" },
    LocaleOption { locale: Locale::Az, flag: "🇦🇿", label: "Azərbaycan" },
    LocaleOption { locale: Locale::Es, flag: "🇪🇸", label: "Español" },
    LocaleOption { locale: Locale::It, flag: "🇮🇹", label: "Italiano" },
    LocaleOption { locale: Locale::Ja, flag: "🇯🇵", label: "日本語" },
    LocaleOption { locale: Locale::Ko, flag: "🇰🇷", label: "한국어" },
    LocaleOption { locale: Locale::PtBr, flag: "🇧🇷", label: "Português" },
    LocaleOption { locale: Locale::Tr, flag: "🇹🇷", label: "Türkçe" },
    LocaleOption { locale: Locale::ZhCn, flag: "🇨🇳", label: "简体中文" },
    LocaleOption { locale: Locale::ZhTw, flag: "繁", label: "繁體中文" },
];

/// `appThemeModeOptions` (also `AppToolbar.vue` `themeModeLabel`).
pub const THEME_MODE_OPTIONS: [ThemeMode; 3] = [ThemeMode::Light, ThemeMode::Dark, ThemeMode::System];

pub fn theme_mode_label_key(mode: ThemeMode) -> &'static str {
    match mode {
        ThemeMode::Light => "toolbar.themeLight",
        ThemeMode::Dark => "toolbar.themeDark",
        ThemeMode::System => "toolbar.themeSystem",
    }
}

fn theme_mode_icon(mode: ThemeMode) -> IconName {
    match mode {
        ThemeMode::Light => IconName::Sun,
        ThemeMode::Dark => IconName::Moon,
        ThemeMode::System => IconName::SunMoon,
    }
}

/// `i18n/index.ts` `setLocale`: persists `dbx-locale`, switches the visible
/// locale, rebuilds the native menus (the Tauri `set_app_locale` sync) and
/// re-renders every window.
pub fn set_app_locale(locale: Locale, cx: &mut App) {
    if cx.has_global::<I18n>() {
        cx.update_global::<I18n, _>(|i18n, _| i18n.set_locale(locale));
    } else {
        cx.set_global(I18n::new(locale));
    }
    if cx.has_global::<SettingsStore>() {
        cx.update_global::<SettingsStore, _>(|store, _| store.set(LOCALE, Some(locale.code().to_string())));
    }
    rebuild_app_menus(locale, cx);
    cx.refresh_windows();
}

/// The native menu bar follows the persisted locale only: hover previews skip
/// the backend sync in Vue, so only [`set_app_locale`] rebuilds the menus.
fn rebuild_app_menus(locale: Locale, cx: &mut App) {
    super::app_menu::rebuild(locale, cx);
}

/// `applyTransientLocale`: shows `locale` without persisting it.
fn show_locale(locale: Locale, cx: &mut App) {
    if cx.try_global::<I18n>().is_some_and(|i18n| i18n.locale() != locale) {
        cx.update_global::<I18n, _>(|i18n, _| i18n.set_locale(locale));
        cx.refresh_windows();
    }
}

fn current_locale(cx: &App) -> Locale {
    cx.try_global::<I18n>().map_or(Locale::DEFAULT, I18n::locale)
}

pub enum SettingsPageEvent {
    /// `closeSettings` (footer Close): the page asks its tab to close.
    Close,
}

pub struct SettingsPage {
    active: SettingsCategory,
    locale_menu_open: bool,
    /// `persistedLocale`: what a hover preview restores to.
    persisted_locale: Locale,
    locale_trigger_bounds: Rc<Cell<Bounds<Pixels>>>,
    /// Width of the Appearance section in the last frame (container query).
    section_width: Rc<Cell<Pixels>>,
    focus_handle: FocusHandle,
    /// The `editX` refs of every tab (`currentEditorSettingsDraft` plus the desktop refs).
    draft: SettingsDraft,
    /// `showUnsavedSettingsCloseConfirm`.
    confirm_close_open: bool,
    dialog_focus: FocusHandle,
    /// The Editor tab (its preview and selects), created when it first renders.
    editor_tab: Option<editor_tab::EditorTab>,
    /// The Shortcuts tab (search, recorder, SQL shortcut dialog), created when it first renders.
    shortcuts_tab: Option<shortcuts::ShortcutsTab>,
    /// The Snippets tab (its Add / Edit dialog), created when it first renders.
    snippets_tab: Option<snippets::SnippetsTab>,
    /// The SQL Formatter tab (mode, JSON and param types text), created when it first renders.
    formatter_tab: Option<formatter::FormatterTab>,
    /// The Data tab (scheme dialog, format comboboxes, column-template grid), created when it first renders.
    data_tab: Option<data::DataTab>,
    /// The Appearance tab (font selects, palette menu, custom colour picker), created when it first renders.
    appearance_tab: Option<appearance::AppearanceTab>,
    /// The Tunnels page (its own draft, Save / Reset / Test), created when it first renders.
    tunnels_tab: Option<tunnels::TunnelsTab>,
    /// The shared widgets' inputs and open select.
    form: form::FormState,
    /// An Apply is saving (`duckDbRestarting` too): the footer buttons wait for it.
    apply_in_flight: bool,
    /// The desktop record finished loading off the foreground thread.
    desktop_loaded: bool,
    /// The content column's scroll (`initialSection` scrolls it).
    content_scroll: gpui_kit::ScrollHandle,
    /// `initialSection` (`scrollToInitialSettingsSection`, `EditorSettingsDialog.vue:3646-3652`).
    reveal: Rc<SectionReveal>,
    _subscriptions: Vec<Subscription>,
}

/// The section [`SettingsPage::reveal_section`] asked for, scrolled to `block: "center"` once it is
/// drawn, and the last one revealed.
#[derive(Default)]
pub(super) struct SectionReveal {
    pending: Cell<Option<&'static str>>,
    revealed: Cell<Option<&'static str>>,
}

impl SectionReveal {
    /// Wraps `section` (drawn as the page's `id` section) so that, while it is the pending one, it is
    /// scrolled to the middle of `scroll`'s viewport after the frame that draws it.
    pub(super) fn track(
        self: &Rc<Self>,
        id: &'static str,
        scroll: &gpui_kit::ScrollHandle,
        section: impl IntoElement,
    ) -> Div {
        let (reveal, scroll) = (self.clone(), scroll.clone());
        div()
            .relative()
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds, _, window, cx| {
                        if reveal.pending.get() != Some(id) {
                            return;
                        }
                        let (reveal, scroll) = (reveal.clone(), scroll.clone());
                        window.defer(cx, move |window, _| {
                            if reveal.pending.get() != Some(id) {
                                return;
                            }
                            let (viewport, offset) = (scroll.bounds(), scroll.offset());
                            let delta = bounds.center().y - viewport.center().y;
                            let max = scroll.max_offset().y;
                            let y = (offset.y - delta).min(px(0.)).max(-max);
                            scroll.set_offset(point(offset.x, y));
                            reveal.pending.set(None);
                            reveal.revealed.set(Some(id));
                            window.refresh();
                        });
                    },
                )
                .absolute()
                .size_full(),
            )
            .child(section)
    }
}

/// `startupDuckDbWorker*`: captured once per app run (`duckDbWorkerStartupCaptured`).
fn capture_duckdb_startup(desktop: &DesktopSettings, cx: &mut App) {
    if !cx.has_global::<DuckDbStartup>() {
        cx.set_global(DuckDbStartup {
            isolation: desktop.duckdb_worker_process_isolation,
            max_processes: desktop.duckdb_worker_max_processes,
        });
    }
}

impl EventEmitter<SettingsPageEvent> for SettingsPage {}

/// `get_desktop_settings` through dbx-core storage, on `services::runtime()` (never on the
/// foreground thread). `None` without services (partial test setups): the defaults apply at once.
fn load_desktop_settings(cx: &App) -> Option<impl std::future::Future<Output = DesktopSettings>> {
    let (Some(services), Ok(runtime)) = (cx.try_global::<Services>(), crate::services::runtime()) else {
        return None;
    };
    let storage = services.storage.clone();
    let job = runtime.spawn(async move { storage.load_desktop_settings().await });
    Some(async move {
        match job.await {
            Ok(Ok(settings)) => settings,
            Ok(Err(error)) => {
                eprintln!("DBX_GPUI desktop-settings-error {error}");
                DesktopSettings::default()
            }
            Err(error) => {
                eprintln!("DBX_GPUI desktop-settings-error {error}");
                DesktopSettings::default()
            }
        }
    })
}

/// What one Apply does once its save finished.
#[derive(Clone, Copy, PartialEq, Eq)]
enum AfterApply {
    Stay,
    /// `applySettingsAndClose`.
    Close,
    /// `restartDbxForDuckDbIsolation`: relaunch.
    Restart,
}

impl SettingsPage {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        // Unmounting (closing the tab) restores a hover preview, as Vue's
        // `settingsVisible` watcher does.
        cx.on_release(|this, cx| {
            show_locale(this.persisted_locale, cx);
            appearance::clear_previews(cx);
        })
        .detach();
        let desktop_loaded = match load_desktop_settings(cx) {
            Some(load) => {
                cx.spawn_in(window, async move |this, cx| {
                    let desktop = load.await;
                    let _ = this.update_in(cx, |page, window, cx| page.desktop_loaded(desktop, window, cx));
                })
                .detach();
                false
            }
            None => {
                capture_duckdb_startup(&DesktopSettings::default(), cx);
                true
            }
        };
        let desktop = DesktopSettings::default();
        let editor = cx.try_global::<EditorSettingsView>().cloned().unwrap_or_else(EditorSettingsView::defaults);
        let mut subscriptions = Vec::new();
        if cx.has_global::<EditorSettingsView>() {
            // `watch(settingsStore.editorSettings)`: with nothing pending, the draft follows changes
            // made elsewhere (a grid toggle, the toolbar).
            subscriptions.push(cx.observe_global_in::<EditorSettingsView>(window, |this, window, cx| {
                let applied = cx.global::<EditorSettingsView>().clone();
                this.draft.follow_applied(&applied);
                this.sync_inputs(window, cx);
                cx.notify();
            }));
        }
        SettingsPage {
            // `activeSettingsTab = ref("appearance")`.
            active: SettingsCategory::Appearance,
            locale_menu_open: false,
            persisted_locale: current_locale(cx),
            locale_trigger_bounds: Rc::new(Cell::new(Bounds::default())),
            section_width: Rc::new(Cell::new(px(0.))),
            focus_handle: cx.focus_handle(),
            draft: SettingsDraft::new(&editor, &desktop),
            confirm_close_open: false,
            dialog_focus: cx.focus_handle(),
            editor_tab: None,
            shortcuts_tab: None,
            snippets_tab: None,
            formatter_tab: None,
            data_tab: None,
            appearance_tab: None,
            tunnels_tab: None,
            form: form::FormState::default(),
            apply_in_flight: false,
            desktop_loaded,
            content_scroll: gpui_kit::ScrollHandle::new(),
            reveal: Rc::default(),
            _subscriptions: subscriptions,
        }
    }

    /// `initialSection` (`scrollToInitialSettingsSection`, `EditorSettingsDialog.vue:3646-3652`): the
    /// section is scrolled into the middle of the content column once drawn. Only
    /// `tableColumnTemplates` (on the Data tab) is a section Vue scrolls to.
    pub fn reveal_section(&mut self, section: &'static str, cx: &mut Context<Self>) {
        if section == data::COLUMN_TEMPLATES_SECTION {
            self.reveal.pending.set(Some(section));
            cx.notify();
        }
    }

    /// The section the last [`Self::reveal_section`] scrolled to, once it has.
    pub fn revealed_section(&self) -> Option<&'static str> {
        self.reveal.revealed.get()
    }

    /// The content column's vertical scroll in px (0 at the top, positive further down).
    pub fn content_scroll_top(&self) -> f32 {
        -f32::from(self.content_scroll.offset().y)
    }

    /// The desktop record arrived from storage: it becomes the draft's desktop base.
    fn desktop_loaded(&mut self, desktop: DesktopSettings, window: &mut Window, cx: &mut Context<Self>) {
        capture_duckdb_startup(&desktop, cx);
        self.draft.set_base_desktop(desktop);
        self.desktop_loaded = true;
        self.sync_inputs(window, cx);
        cx.notify();
    }

    /// The desktop record has loaded (Apply waits for it).
    pub fn is_desktop_loaded(&self) -> bool {
        self.desktop_loaded
    }

    /// The draft every tab edits.
    pub fn draft(&self) -> &SettingsDraft {
        &self.draft
    }

    /// The draft, for an edit: the page re-renders (previews and the footer follow the draft).
    pub fn draft_mut(&mut self, cx: &mut Context<Self>) -> &mut SettingsDraft {
        cx.notify();
        &mut self.draft
    }

    /// `editAppLayout`: "classic" is Classic, anything else Separated (`App.vue:986`).
    pub fn app_layout_choice(&self, _cx: &App) -> AppLayout {
        match self.draft.value("appLayout") {
            serde_json::Value::Null => AppLayout::Classic,
            serde_json::Value::String(s) if s == "classic" => AppLayout::Classic,
            _ => AppLayout::Separated,
        }
    }

    /// `setAppLayout`: only the draft changes; Apply persists it.
    pub fn choose_app_layout(&mut self, layout: AppLayout, cx: &mut Context<Self>) {
        self.draft_mut(cx).set_editor("appLayout", serde_json::Value::from(layout.as_str()));
    }

    /// `hasChanges()`.
    pub fn has_changes(&self, _cx: &App) -> bool {
        self.draft.has_changes()
    }

    /// `:disabled="!hasChanges() || hasApplyBlocker"` (and not while an Apply saves).
    pub fn can_apply(&self) -> bool {
        !self.apply_in_flight
            && self.desktop_loaded
            && self.draft.has_changes()
            && !self.draft.blocks_apply(self.active)
    }

    /// An Apply is saving.
    pub fn apply_in_flight(&self) -> bool {
        self.apply_in_flight
    }

    /// `duckDbWorkerSettingsRequireRestart`: the DuckDB worker draft differs from the values the
    /// app started with.
    pub fn duckdb_restart_required(&self, cx: &App) -> bool {
        cx.try_global::<DuckDbStartup>()
            .is_some_and(|startup| self.draft.duckdb_restart_required(startup.isolation, startup.max_processes))
    }

    /// Apply (`persistSettings`): the draft's `commit` becomes the `EditorSettingsView` global at
    /// once (open views observe it), both records are saved on `services::runtime()`, and once the
    /// save succeeded the draft rebases and the side effects are published ([`AppliedSettings`]).
    /// A failed save toasts `settings.applyFailed` and keeps the draft (Vue keeps
    /// `editEditorSettingsBase` too).
    pub fn apply_settings(&mut self, cx: &mut Context<Self>) {
        self.apply(AfterApply::Stay, cx);
    }

    /// `applySettingsAndClose`: closes once the save succeeded.
    fn apply_settings_and_close(&mut self, cx: &mut Context<Self>) {
        self.apply(AfterApply::Close, cx);
    }

    /// `restartDbxForDuckDbIsolation`: persist, then relaunch.
    pub fn restart_dbx_for_duckdb(&mut self, cx: &mut Context<Self>) {
        if self.apply_in_flight || self.draft.blocks_apply(self.active) {
            return;
        }
        if self.draft.has_changes() {
            self.apply(AfterApply::Restart, cx);
        } else {
            cx.restart();
        }
    }

    fn apply(&mut self, after: AfterApply, cx: &mut Context<Self>) {
        if self.apply_in_flight
            || !self.desktop_loaded
            || self.draft.blocks_apply(self.active)
            || !self.draft.has_changes()
        {
            return;
        }
        // `updateEditorSettings(patch)` merges into the live store (A2), not the page's base.
        let current =
            cx.try_global::<EditorSettingsView>().cloned().unwrap_or_else(|| self.draft.base_editor().clone());
        let (editor, effects) = self.draft.commit_onto(&current);
        let desktop_patch = self.draft.desktop_patch();
        if effects.reconfigure_editors && cx.has_global::<EditorSettingsView>() {
            cx.set_global(editor.clone());
        }
        let storage = cx.try_global::<Services>().map(|services| services.storage.clone());
        let (Some(storage), Ok(runtime)) = (storage, crate::services::runtime()) else {
            // No services (partial test setups): nothing to save.
            let desktop = desktop_patch.apply_to(self.draft.base_desktop());
            self.finish_apply(Ok(desktop), editor, effects, after, cx);
            return;
        };
        self.apply_in_flight = true;
        let save_editor = effects.reconfigure_editors.then(|| editor.clone());
        let job = runtime.spawn(async move {
            if let Some(view) = save_editor {
                // Ordered with the grid / zoom / wrench full-record saves (M3).
                crate::grid::settings::save_editor_record_latest(view, storage.clone()).await?;
            }
            // `updateDesktopSettings` on every Apply, merged onto the record as it is now.
            let current = storage.load_desktop_settings().await.map_err(|error| error.to_string())?;
            let desktop = desktop_patch.apply_to(&current);
            storage.save_desktop_settings(&desktop).await.map_err(|error| error.to_string())?;
            Ok::<DesktopSettings, String>(desktop)
        });
        cx.spawn(async move |this, cx| {
            let result = job.await.map_err(|error| error.to_string()).and_then(|result| result);
            let _ = this.update(cx, |page, cx| page.finish_apply(result, editor, effects, after, cx));
        })
        .detach();
        cx.notify();
    }

    fn finish_apply(
        &mut self,
        result: Result<DesktopSettings, String>,
        editor: EditorSettingsView,
        effects: ApplyEffects,
        after: AfterApply,
        cx: &mut Context<Self>,
    ) {
        self.apply_in_flight = false;
        match result {
            Ok(desktop) => {
                // `updateDesktopSettings` → `configureMetadataRuntimeCache` (`settingsStore.ts:1862`).
                crate::structure::runtime::apply_facet_cache_budget(desktop.metadata_cache_max_memory_mb, cx);
                crate::ddl::apply_ddl_cache_budget(desktop.metadata_cache_max_memory_mb, cx);
                self.draft.rebase(editor, desktop);
                let revision = cx.try_global::<AppliedSettings>().map_or(0, |applied| applied.revision) + 1;
                cx.set_global(AppliedSettings { revision, effects });
                match after {
                    AfterApply::Stay => {}
                    AfterApply::Close => cx.emit(SettingsPageEvent::Close),
                    AfterApply::Restart => cx.restart(),
                }
            }
            Err(error) => {
                eprintln!("DBX_GPUI settings-apply-error {error}");
                let key =
                    if after == AfterApply::Restart { "settings.restartDbxFailed" } else { "settings.applyFailed" };
                let message = t_args(cx, key, &[("error", &error)]);
                crate::workspace::title_bar::Toast::show(message, std::time::Duration::from_millis(5000), cx);
            }
        }
        cx.notify();
    }

    /// `resetDefaultsForTab(activeSettingsTab)`: the draft only; the inputs show the new values.
    fn reset_defaults(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let tab = self.active;
        self.draft_mut(cx).reset_tab(tab);
        self.sync_inputs(window, cx);
    }

    /// Puts the draft back into the text inputs of every tab.
    fn sync_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sync_form_inputs(window, cx);
        self.sync_formatter_inputs(window, cx);
        self.refresh_templates(window, cx);
        self.sync_appearance_fonts(cx);
        if let Some(tab) = self.editor_tab.as_ref() {
            tab.sync_inputs(&self.draft, window, cx);
        }
    }

    /// `closeSettings` → `requestCloseSettings(false)`: asks first when there
    /// are unsaved changes (`shouldConfirmEditorSettingsDialogClose`).
    fn request_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.has_changes(cx) {
            self.confirm_close_open = true;
            window.focus(&self.dialog_focus, cx);
            cx.notify();
        } else {
            cx.emit(SettingsPageEvent::Close);
        }
    }

    /// `cancelUnsavedSettingsClose`.
    fn cancel_close(&mut self, cx: &mut Context<Self>) {
        self.confirm_close_open = false;
        cx.notify();
    }

    /// `discardUnsavedSettingsAndClose`: the draft goes back to the applied settings.
    fn discard_and_close(&mut self, cx: &mut Context<Self>) {
        self.confirm_close_open = false;
        let editor = cx.try_global::<EditorSettingsView>().cloned().unwrap_or_else(EditorSettingsView::defaults);
        let desktop = self.draft.base_desktop().clone();
        self.draft = SettingsDraft::new(&editor, &desktop);
        self.editor_tab = None;
        self.shortcuts_tab = None;
        self.snippets_tab = None;
        self.formatter_tab = None;
        self.data_tab = None;
        self.appearance_tab = None;
        self.form = form::FormState::default();
        cx.emit(SettingsPageEvent::Close);
    }

    pub fn active_category(&self) -> SettingsCategory {
        self.active
    }

    /// `onSettingsCategoryClick`; unbuilt categories are disabled.
    pub fn select_category(&mut self, category: SettingsCategory, cx: &mut Context<Self>) {
        if category.built() && category != self.active {
            self.active = category;
            cx.notify();
        }
    }

    /// `setThemeMode` from the Theme buttons.
    pub fn choose_theme(&mut self, mode: ThemeMode, window: &mut Window, cx: &mut Context<Self>) {
        theme::set_theme_mode(mode, window, cx);
        cx.notify();
    }

    /// `onLocaleChange`: an explicit choice persists and closes the select.
    pub fn choose_locale(&mut self, locale: Locale, cx: &mut Context<Self>) {
        self.persisted_locale = locale;
        set_app_locale(locale, cx);
        self.close_locale_menu(cx);
    }

    fn toggle_locale_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.locale_menu_open {
            self.close_locale_menu(cx);
            return;
        }
        self.persisted_locale = current_locale(cx);
        self.locale_menu_open = true;
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    /// `onLocaleOpenChange(false)` → `restoreLocaleOptionPreview`.
    fn close_locale_menu(&mut self, cx: &mut Context<Self>) {
        self.locale_menu_open = false;
        show_locale(self.persisted_locale, cx);
        cx.notify();
    }

    fn render_nav(&self, wide: bool, theme: &DbxTheme, cx: &mut Context<Self>) -> impl IntoElement {
        let shadow_sm = vec![
            BoxShadow {
                color: hsla(gpui_kit::rgba(0x0000001a)),
                offset: point(px(0.), ds_px_cx(1., cx)),
                blur_radius: ds_px_cx(3., cx),
                spread_radius: px(0.),
                inset: false,
            },
            BoxShadow {
                color: hsla(gpui_kit::rgba(0x0000001a)),
                offset: point(px(0.), ds_px_cx(1., cx)),
                blur_radius: ds_px_cx(2., cx),
                spread_radius: ds_px_cx(-1., cx),
                inset: false,
            },
        ];
        let buttons = SETTINGS_NAV.into_iter().map(|category| {
            let active = category == self.active;
            let enabled = category.built();
            let (muted, foreground) = (theme.muted, theme.foreground);
            // `settings-category-button ... rounded-md px-3 py-2 text-left text-sm`.
            text_sm(div())
                .id(category.nav_id())
                .debug_selector(move || category.nav_id().into())
                .flex_shrink_0()
                .when(wide, |button| button.w_full())
                .whitespace_nowrap()
                .px_3()
                .py_2()
                .rounded(theme.radius_md)
                .when(active, |button| {
                    button.bg(theme.primary).text_color(theme.primary_foreground).shadow(shadow_sm.clone())
                })
                .when(!active, |button| button.text_color(theme.muted_foreground))
                .when(!active && enabled, |button| button.hover(move |style| style.bg(muted).text_color(foreground)))
                .when(!enabled, |button| button.opacity(0.5))
                .when(enabled, |button| {
                    button.on_click(cx.listener(move |this, _, _, cx| this.select_category(category, cx)))
                })
                .child(t(cx, category.label_key()))
        });
        let nav = div().id("settings-nav").debug_selector(|| "settings-nav".into()).flex().flex_shrink_0().gap_1();
        if wide {
            nav.flex_col()
                .w(ds(NAV_WIDTH))
                .min_h_0()
                .overflow_y_scroll()
                .border_r_1()
                .border_color(theme.border)
                .pr_3()
                .children(buttons)
        } else {
            nav.flex_row().w_full().overflow_x_scroll().border_b_1().border_color(theme.border).pb_3().children(buttons)
        }
    }

    /// The settings search box (`h-11 rounded-xl bg-muted/30 pl-11 pr-10`),
    /// disabled in this phase.
    fn render_search(&self, theme: &DbxTheme, cx: &App) -> impl IntoElement {
        div().flex_shrink_0().px_2().pt_1().pb_3().child(
            div()
                .debug_selector(|| "settings-search".into())
                .relative()
                .opacity(0.5)
                .child(
                    text_sm(h_flex())
                        .h(ds(44.))
                        .w_full()
                        // `rounded-xl` = `--dbx-radius-xl` (6 px).
                        .rounded(theme.radius_lg)
                        .border_1()
                        .border_color(theme.border)
                        .bg(with_opacity(theme.muted, 0.3))
                        .pl(ds(44.))
                        .pr(ds(40.))
                        .text_color(theme.muted_foreground)
                        .child(t(cx, "settings.searchSettings")),
                )
                .child(
                    svg()
                        .path(IconName::Search.path())
                        .absolute()
                        .left(ds(16.))
                        .top(ds(14.))
                        .size(ds(16.))
                        .text_color(theme.muted_foreground),
                ),
        )
    }

    /// `settings-appearance-field`: label row `flex h-9 items-end`, then
    /// (`space-y-2`) the `Select` trigger `h-8 w-full gap-0.5 px-0.5`.
    fn render_language_field(&self, viewport: Size<Pixels>, theme: &DbxTheme, cx: &mut Context<Self>) -> Div {
        let locale = current_locale(cx);
        let selected = LOCALE_OPTIONS.iter().find(|option| option.locale == locale).unwrap_or(&LOCALE_OPTIONS[0]);
        let open = self.locale_menu_open;
        let (background, hover) = control_chrome(theme);
        let bounds_cell = self.locale_trigger_bounds.clone();
        let trigger = text_sm(h_flex())
            .id("settings-locale-trigger")
            .debug_selector(|| "settings-locale-trigger".into())
            .relative()
            .h(ds(32.))
            .w_full()
            .justify_between()
            .gap(ds(2.))
            .px(ds(2.))
            .rounded(theme.radius_md)
            .border_1()
            .border_color(if open { theme.ring } else { theme.input })
            .bg(background)
            .hover(move |style| style.bg(hover))
            .on_click(cx.listener(|this, _, window, cx| this.toggle_locale_menu(window, cx)))
            .child(
                h_flex()
                    .min_w_0()
                    .gap(ds(2.))
                    .child(flag_box(selected.flag, None))
                    .child(div().min_w_0().truncate().child(selected.label)),
            )
            .child(
                svg()
                    .path(IconName::ChevronDown.path())
                    .size(ds(16.))
                    .flex_shrink_0()
                    .text_color(theme.muted_foreground),
            )
            .child(
                canvas(move |bounds, _, _| bounds_cell.set(bounds), |_, _, _, _| {})
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full(),
            );
        v_flex()
            .child(
                h_flex()
                    .h(ds(36.))
                    .items_end()
                    // `Label` with `whitespace-normal leading-tight`.
                    .child(label(t(cx, "settings.languageTitle")).line_height(ds(17.5))),
            )
            .child(div().mt_2().child(trigger))
            .children(open.then(|| self.render_locale_menu(viewport, theme, cx)))
    }

    /// `SelectContent class="w-[150px]"` (popper: 4 px below the trigger, at
    /// least the trigger's width), one `SelectItem` per `LOCALE_OPTIONS` entry.
    fn render_locale_menu(&self, viewport: Size<Pixels>, theme: &DbxTheme, cx: &mut Context<Self>) -> impl IntoElement {
        let anchor = self.locale_trigger_bounds.get();
        let current = current_locale(cx);
        let (surface, border, shadow) = menu_chrome(theme);
        let (item_hover_bg, item_hover_fg) = if theme.dark {
            (gpui_kit::rgba(0xffffff1f), gpui_kit::rgb(0xf5f5f5))
        } else {
            (gpui_kit::rgba(0x17171714), gpui_kit::rgb(0x171717))
        };
        let foreground = theme.popover_foreground;
        let rows = LOCALE_OPTIONS.iter().enumerate().map(|(index, option)| {
            let locale = option.locale;
            let group = SharedString::from(format!("settings-locale-option-{index}"));
            text_sm(h_flex())
                .id(("settings-locale-option", index))
                .debug_selector(move || format!("settings-locale-option-{}", locale.code()))
                .group(group.clone())
                .relative()
                .w_full()
                .gap(ds(6.))
                .py_1()
                .pl(ds(6.))
                .pr(ds(32.))
                .rounded(theme.radius_md)
                .text_color(foreground)
                .hover(move |style| style.bg(item_hover_bg).text_color(item_hover_fg))
                .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                    // `@pointerenter="previewLocaleOption(locale.value)"`.
                    if *hovered && this.locale_menu_open {
                        show_locale(locale, cx);
                    }
                }))
                .on_click(cx.listener(move |this, _, _, cx| this.choose_locale(locale, cx)))
                .child(
                    h_flex()
                        .gap_1()
                        .child(flag_box(option.flag, Some(ds_px_cx(24., cx))))
                        .child(div().child(option.label)),
                )
                .when(locale == current, |row| {
                    row.child(
                        div().absolute().right(ds(8.)).size(ds(16.)).flex().items_center().justify_center().child(
                            svg()
                                .path(IconName::Check.path())
                                .size(ds(16.))
                                .text_color(foreground)
                                .group_hover(group, move |style| style.text_color(item_hover_fg)),
                        ),
                    )
                })
        });
        let width = anchor.size.width.max(ds_px_cx(150., cx));
        deferred(
            anchored().position(point(px(0.), px(0.))).child(
                div()
                    .id("settings-locale-backdrop")
                    // A window-sized backdrop: any outside press closes the select.
                    .w(viewport.width)
                    .h(viewport.height)
                    .occlude()
                    .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| this.close_locale_menu(cx)))
                    .child(
                        v_flex()
                            .id("settings-locale-menu")
                            .debug_selector(|| "settings-locale-menu".into())
                            .track_focus(&self.focus_handle)
                            .absolute()
                            .left(anchor.origin.x)
                            .top(anchor.bottom() + ds_px_cx(4., cx))
                            .w(width)
                            .rounded(theme.radius_md)
                            .border_1()
                            .border_color(border)
                            .bg(surface)
                            .shadow(vec![BoxShadow {
                                color: hsla(shadow),
                                offset: point(px(0.), ds_px_cx(12., cx)),
                                blur_radius: ds_px_cx(32., cx),
                                spread_radius: px(0.),
                                inset: false,
                            }])
                            .overflow_hidden()
                            .occlude()
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                                // `@pointerleave="restoreLocaleOptionPreview"`.
                                if !*hovered && this.locale_menu_open {
                                    show_locale(this.persisted_locale, cx);
                                }
                            }))
                            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                                if event.keystroke.key == "escape" {
                                    this.close_locale_menu(cx);
                                }
                            }))
                            .children(rows),
                    ),
            ),
        )
        .with_priority(1)
    }

    /// `settings-appearance-group`: `Label` then (`margin-top: 0.625rem`) the
    /// button row `flex flex-wrap gap-2`.
    fn render_theme_group(&self, theme: &DbxTheme, cx: &mut Context<Self>) -> Div {
        let mode = theme::current_mode(cx);
        let buttons = THEME_MODE_OPTIONS.into_iter().map(|option| {
            let selected = option == mode;
            let text = if selected { theme.primary } else { theme.foreground };
            choice_button(format!("settings-theme-{}", option.as_str()).into(), selected, true, theme)
                .gap(ds(6.))
                .child(svg().path(theme_mode_icon(option).path()).size(ds(14.)).flex_shrink_0().text_color(text))
                .child(t(cx, theme_mode_label_key(option)))
                .on_click(cx.listener(move |this, _, window, cx| this.choose_theme(option, window, cx)))
        });
        v_flex().child(label(t(cx, "settings.theme"))).child(h_flex().mt(ds(10.)).flex_wrap().gap_2().children(buttons))
    }

    /// `DialogFooter` of the tabs in `settingsTabsWithApplyFooter`: Reset
    /// Defaults, spacer, Close, Apply, Apply and Close.
    fn render_footer(&self, theme: &DbxTheme, cx: &mut Context<Self>) -> impl IntoElement {
        let changed = self.can_apply();
        h_flex()
            .id("settings-footer")
            .debug_selector(|| "settings-footer".into())
            .flex_shrink_0()
            .flex_wrap()
            .justify_end()
            .gap_2()
            .border_t_1()
            .border_color(with_opacity(theme.border, 0.6))
            .pt_3()
            // `resetDefaultsForTab(activeSettingsTab)`.
            .child(
                footer_button("settings-reset-defaults", t(cx, "settings.resetDefaults"), false, true, theme)
                    .on_click(cx.listener(|this, _, window, cx| this.reset_defaults(window, cx))),
            )
            .child(div().flex_1())
            .child(
                footer_button("settings-close", t(cx, "common.close"), false, true, theme)
                    .on_click(cx.listener(|this, _, window, cx| this.request_close(window, cx))),
            )
            // `:disabled="!hasChanges() || hasApplyBlocker"`.
            .child(footer_button("settings-apply", t(cx, "settings.apply"), true, changed, theme).when(
                changed,
                |button| {
                    button.on_click(cx.listener(|this, _, _, cx| {
                        this.apply_settings(cx);
                    }))
                },
            ))
            .child(
                footer_button("settings-apply-and-close", t(cx, "settings.applyAndClose"), true, changed, theme)
                    .when(changed, |button| {
                        button.on_click(cx.listener(|this, _, _, cx| this.apply_settings_and_close(cx)))
                    }),
            )
    }

    /// The unsaved-changes `Dialog` (`sm:max-w-[420px]`, outside presses
    /// ignored): title, message, "Keep editing" (outline sm) and "Discard
    /// changes" (destructive sm), plus the content's close button.
    fn render_close_confirm(
        &self,
        viewport: Size<Pixels>,
        theme: &DbxTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let overlay = if theme.dark { with_opacity(theme.background, 0.7) } else { gpui_kit::rgba(0x00000040) };
        let destructive_bg = with_opacity(theme.destructive, if theme.dark { 0.2 } else { 0.1 });
        let destructive_hover = with_opacity(theme.destructive, if theme.dark { 0.3 } else { 0.2 });
        let (border, background, hover) = outline_colors(theme);
        let rem = rem_px(cx);
        let shadow = |y: f32, blur: f32, spread: f32| BoxShadow {
            color: hsla(gpui_kit::rgba(0x0000001a)),
            offset: point(px(0.), ds(y).to_pixels(rem)),
            blur_radius: ds(blur).to_pixels(rem),
            spread_radius: ds(spread).to_pixels(rem),
            inset: false,
        };
        let small_button = |id: &'static str, text: SharedString| {
            h_flex()
                .id(id)
                .debug_selector(move || id.into())
                .h(ds(28.))
                .px(ds(10.))
                .gap_1()
                .rounded(theme.radius_md)
                .border_1()
                .text_size(ds(12.8))
                .font_weight(FontWeight::MEDIUM)
                .child(text)
        };
        let content = v_flex()
            .id("settings-unsaved-dialog")
            .debug_selector(|| "settings-unsaved-dialog".into())
            .track_focus(&self.dialog_focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    this.cancel_close(cx);
                }
            }))
            .relative()
            .w_full()
            .max_w(ds(420.))
            .gap_4()
            .p_4()
            .rounded(theme.radius_lg)
            .border_1()
            .border_color(theme.border)
            .bg(theme.popover)
            .text_color(theme.popover_foreground)
            .text_size(ds(14.))
            .line_height(ds(20.))
            .shadow(vec![shadow(10., 15., -3.), shadow(4., 6., -4.)])
            .occlude()
            .child(
                div()
                    .text_size(ds(16.))
                    .line_height(ds(16.))
                    .font_weight(FontWeight::MEDIUM)
                    .child(t(cx, "settings.unsavedChangesCloseTitle")),
            )
            .child(div().text_color(theme.muted_foreground).child(t(cx, "settings.unsavedChangesCloseMessage")))
            .child(
                // `DialogFooter`: `bg-muted/50 -mx-4 -mb-4 rounded-b-xl border-t p-4`, row, end-aligned.
                h_flex()
                    .mx(ds(-16.))
                    .mb(ds(-16.))
                    .p_4()
                    .justify_end()
                    .flex_wrap()
                    .gap_2()
                    .border_t_1()
                    .border_color(theme.border)
                    .bg(with_opacity(theme.muted, 0.5))
                    .rounded_b_md()
                    .child(
                        small_button("settings-unsaved-cancel", t(cx, "settings.unsavedChangesCloseCancel"))
                            .border_color(border)
                            .bg(background)
                            .text_color(theme.foreground)
                            .hover(move |style| style.bg(hover))
                            .on_click(cx.listener(|this, _, _, cx| this.cancel_close(cx))),
                    )
                    .child(
                        small_button("settings-unsaved-discard", t(cx, "settings.unsavedChangesCloseDiscard"))
                            .border_color(gpui_kit::transparent_black())
                            .bg(destructive_bg)
                            .text_color(theme.destructive)
                            .hover(move |style| style.bg(destructive_hover))
                            .on_click(cx.listener(|this, _, _, cx| this.discard_and_close(cx))),
                    ),
            )
            .child(
                // `DialogClose`: ghost `icon-sm` at `top-2 right-2`.
                h_flex()
                    .id("settings-unsaved-close")
                    .absolute()
                    .top(ds(8.))
                    .right(ds(8.))
                    .size(ds(28.))
                    .justify_center()
                    .rounded(theme.radius_md)
                    .hover(move |style| style.bg(if theme.dark { with_opacity(theme.muted, 0.5) } else { theme.muted }))
                    .on_click(cx.listener(|this, _, _, cx| this.cancel_close(cx)))
                    .child(svg().path(IconName::X.path()).size(ds(16.)).text_color(theme.foreground)),
            );
        deferred(
            anchored().position(point(px(0.), px(0.))).child(
                h_flex()
                    .id("settings-unsaved-overlay")
                    .w(viewport.width)
                    .h(viewport.height)
                    .p_4()
                    .justify_center()
                    .bg(overlay)
                    .occlude()
                    // `@interact-outside.prevent`: outside presses do nothing.
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(content),
            ),
        )
        .with_priority(3)
    }
}

fn hsla(color: Rgba) -> Hsla {
    color.into()
}

/// `Label`: `text-sm leading-none font-medium`.
fn label(text: SharedString) -> Div {
    div().text_size(ds(14.)).line_height(ds(14.)).font_weight(FontWeight::MEDIUM).child(text)
}

/// The flag `span`: `inline-flex h-5 items-center justify-center text-sm
/// font-medium leading-none` (`w-6` in the list).
fn flag_box(flag: &'static str, width: Option<Pixels>) -> Div {
    div()
        .flex()
        .flex_shrink_0()
        .h(ds(20.))
        .when_some(width, |flag, width| flag.w(width))
        .items_center()
        .justify_center()
        .text_size(ds(14.))
        .line_height(ds(14.))
        .font_weight(FontWeight::MEDIUM)
        .child(flag)
}

/// `.dbx-control-chrome` (`SelectTrigger`): background and hover background.
/// Light: `--background`, hover `color-mix(muted 55%, background)`; dark:
/// `input/30`, hover `input/50`.
fn control_chrome(theme: &DbxTheme) -> (Rgba, Rgba) {
    if theme.dark {
        (with_opacity(theme.input, 0.3), with_opacity(theme.input, 0.5))
    } else {
        (theme.background, mix(theme.muted, theme.background, 0.55))
    }
}

/// `[data-slot="select-content"]` in `globals.css`: surface, border, shadow.
fn menu_chrome(theme: &DbxTheme) -> (Rgba, Rgba, Rgba) {
    if theme.dark {
        (gpui_kit::rgb(0x171717), gpui_kit::rgba(0xffffff1f), gpui_kit::rgba(0x00000073))
    } else {
        (gpui_kit::rgb(0xffffff), gpui_kit::rgba(0x0000001a), gpui_kit::rgba(0x0000001f))
    }
}

/// `Button variant="outline"` colors: (border, background, hover background).
fn outline_colors(theme: &DbxTheme) -> (Rgba, Rgba, Rgba) {
    if theme.dark {
        (theme.input, with_opacity(theme.input, 0.3), with_opacity(theme.input, 0.5))
    } else {
        (theme.border, theme.background, theme.muted)
    }
}

/// `Button variant="outline"` with `.dbx-choice-selected` when `selected`
/// (primary at 40% border, 10% background, primary text, 1 px primary/30
/// ring; its `!important` colors also beat the hover). Disabled ones get no
/// hover.
fn choice_chrome<E: Styled + InteractiveElement>(element: E, selected: bool, enabled: bool, theme: &DbxTheme) -> E {
    let (border, background, hover) = outline_colors(theme);
    if selected {
        element
            .border_color(with_opacity(theme.primary, 0.4))
            .bg(with_opacity(theme.primary, 0.1))
            .text_color(theme.primary)
            .shadow(vec![BoxShadow {
                color: hsla(with_opacity(theme.primary, 0.3)),
                offset: point(px(0.), px(0.)),
                blur_radius: px(0.),
                spread_radius: theme.design_px(1.),
                inset: false,
            }])
    } else {
        let foreground = theme.foreground;
        let element = element.border_color(border).bg(background).text_color(foreground);
        if enabled {
            element.hover(move |style| style.bg(hover).text_color(foreground))
        } else {
            element
        }
    }
}

/// `Button variant="outline" size="sm"` with `settings-choice-button h-8
/// px-3` (`text-[0.8rem] font-medium`).
fn choice_button(id: SharedString, selected: bool, enabled: bool, theme: &DbxTheme) -> Stateful<Div> {
    let selector = id.clone();
    let button = h_flex()
        .id(id)
        .debug_selector(move || selector.to_string())
        .flex_shrink_0()
        .h(ds(32.))
        .px_3()
        .rounded(theme.radius_md)
        .border_1()
        .text_size(ds(12.8))
        .font_weight(FontWeight::MEDIUM);
    choice_chrome(button, selected, enabled, theme)
}

/// Footer `Button` (size default: `h-8 gap-1.5 px-2.5 text-sm font-medium`),
/// `default` (primary) or `outline`; disabled at 50% opacity.
fn footer_button(
    id: &'static str,
    text: SharedString,
    primary: bool,
    enabled: bool,
    theme: &DbxTheme,
) -> Stateful<Div> {
    let (border, background, hover) = outline_colors(theme);
    text_sm(h_flex())
        .id(id)
        .debug_selector(move || id.into())
        .flex_shrink_0()
        .h(ds(32.))
        .gap(ds(6.))
        .px(ds(10.))
        .justify_center()
        .rounded(theme.radius_md)
        .border_1()
        .font_weight(FontWeight::MEDIUM)
        .when(primary, |button| {
            button.border_color(gpui_kit::transparent_black()).bg(theme.primary).text_color(theme.primary_foreground)
        })
        .when(!primary, |button| button.border_color(border).bg(background).text_color(theme.foreground))
        .when(!primary && enabled, |button| button.hover(move |style| style.bg(hover)))
        .when(!enabled, |button| button.opacity(0.5))
        .child(text)
}

impl Render for SettingsPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let wide = window.viewport_size().width >= ds_px(LG_BREAKPOINT, window);
        let header = h_flex()
            .flex_shrink_0()
            .gap_2()
            .text_size(ds(16.))
            .line_height(ds(16.))
            .font_weight(FontWeight::MEDIUM)
            .child(svg().path(IconName::Settings.path()).size(ds(16.)).text_color(theme.foreground))
            .child(t(cx, "settings.title"));
        if self.active == SettingsCategory::Editor {
            self.ensure_editor_tab(window, cx);
        }
        if self.active == SettingsCategory::Shortcuts {
            self.ensure_shortcuts_tab(window, cx);
        }
        if self.active == SettingsCategory::Snippets {
            self.ensure_snippets_tab();
        }
        if self.active == SettingsCategory::Formatter {
            self.ensure_formatter_tab(window, cx);
        }
        if self.active == SettingsCategory::Data {
            self.ensure_data_tab(window, cx);
        }
        if self.active == SettingsCategory::Appearance {
            self.ensure_appearance_tab(window, cx);
        }
        let section = match self.active {
            SettingsCategory::Appearance => {
                Some(self.render_appearance(window.viewport_size(), &theme, cx).into_any_element())
            }
            SettingsCategory::Editor => Some(self.render_editor(window.viewport_size(), &theme, cx).into_any_element()),
            SettingsCategory::Shortcuts => Some(self.render_shortcuts(&theme, cx).into_any_element()),
            SettingsCategory::Snippets => Some(self.render_snippets(&theme, cx).into_any_element()),
            SettingsCategory::Formatter => Some(self.render_formatter(window, &theme, cx).into_any_element()),
            SettingsCategory::Navigation => Some(self.render_navigation(window, &theme, cx).into_any_element()),
            SettingsCategory::Data => Some(self.render_data(window, &theme, cx).into_any_element()),
            SettingsCategory::Tunnels => Some(self.render_tunnels(window, &theme, cx).into_any_element()),
            _ => None,
        };
        let sql_shortcut_dialog = self.render_sql_shortcut_dialog(window.viewport_size(), &theme, cx);
        let snippet_dialog = self.render_snippet_dialog(window.viewport_size(), &theme, cx);
        // `settings-editor-live-preview` (hidden while the settings search shows; GPUI has no search yet).
        let preview = (self.active == SettingsCategory::Editor).then(|| self.render_editor_preview(window, &theme, cx));
        let select_menu = if self.active == SettingsCategory::Editor {
            self.render_editor_select_menu(window.viewport_size(), &theme, cx)
        } else {
            None
        };
        let form_menu = self.render_form_select_menu(window.viewport_size(), &theme, cx);
        let (palette_menu, custom_picker) = if self.active == SettingsCategory::Appearance {
            (
                self.render_palette_menu(window.viewport_size(), window, &theme, cx),
                self.render_custom_picker(window.viewport_size(), window, &theme, cx),
            )
        } else {
            (None, None)
        };
        let customizer = self.editor_tab.as_ref().and_then(|tab| tab.customizer.clone());
        let type_color_dialog = self.type_color_scheme_dialog();
        let content = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .px_1()
            .child(self.render_search(&theme, cx))
            .children(preview)
            .child(
                div()
                    .id("settings-content")
                    .debug_selector(|| "settings-content".into())
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.content_scroll)
                    .pl_1()
                    .pr_2()
                    .children(section),
            )
            .children(self.active.has_apply_footer().then(|| self.render_footer(&theme, cx)));
        let layout = div()
            .flex()
            .when(wide, |layout| layout.flex_row())
            .when(!wide, |layout| layout.flex_col())
            .flex_1()
            .min_h_0()
            .gap_3()
            .overflow_hidden()
            .child(self.render_nav(wide, &theme, cx))
            .child(content);
        v_flex()
            .id("settings-page")
            .debug_selector(|| "settings-page".into())
            .size_full()
            .min_h_0()
            .overflow_hidden()
            .bg(theme.background)
            .text_color(theme.foreground)
            .p_4()
            .gap_4()
            .child(header)
            .child(layout)
            .children(select_menu)
            .children(form_menu)
            .children(palette_menu)
            .children(custom_picker)
            .children(customizer)
            .children(type_color_dialog)
            .children(sql_shortcut_dialog)
            .children(snippet_dialog)
            .children(self.confirm_close_open.then(|| self.render_close_confirm(window.viewport_size(), &theme, cx)))
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use gpui_kit::component::Theme;
    use gpui_kit::{point, px, size, Entity, Modifiers, TestAppContext, VisualTestContext};

    use super::*;
    use crate::app_paths::AppPaths;
    use crate::i18n::{I18n, Locale};
    use crate::services::{self, Services};
    use crate::settings::editor::EditorSettingsView;
    use crate::settings::keys::{CORNER_STYLE, LOCALE, THEME, THEME_PALETTE};
    use crate::settings::{SettingsStore, ThemeMode};
    use crate::theme::DbxTheme;
    use crate::workspace::title_bar::{Toast, ToolbarItem};
    use crate::workspace::Workspace;

    const CRATE: &str = env!("CARGO_MANIFEST_DIR");

    /// `workspace::tests::setup`: a workspace over fresh tempdir services in
    /// gpui-component's `Root`, at `width` x 800.
    fn setup(cx: &mut TestAppContext, dir: &tempfile::TempDir, width: f32) -> (Entity<Workspace>, VisualTestContext) {
        setup_seeded(cx, dir, size(px(width), px(800.)), |_| {})
    }

    fn put_row(services: &Services, key: &str, value: serde_json::Value) {
        let rt = services::runtime().unwrap();
        rt.block_on(services.storage.save_state(
            &format!("ui:{key}"),
            value.to_string().as_bytes(),
            "application/json",
        ))
        .unwrap();
    }

    fn put_editor_settings(services: &Services, value: serde_json::Value) {
        services::runtime().unwrap().block_on(services.storage.save_editor_settings(&value)).unwrap();
    }

    /// [`setup`] at `window`, with `seed` run before the stores are opened.
    fn setup_seeded(
        cx: &mut TestAppContext,
        dir: &tempfile::TempDir,
        window: gpui_kit::Size<gpui_kit::Pixels>,
        seed: impl FnOnce(&Services),
    ) -> (Entity<Workspace>, VisualTestContext) {
        let width = window.width;
        let height = window.height;
        cx.executor().allow_parking();
        let services = services::open(AppPaths::at(dir.path().join("data"))).expect("services");
        seed(&services);
        let rt = services::runtime().unwrap();
        let settings = SettingsStore::open(services.storage.clone(), rt).expect("settings");
        let editor_settings = EditorSettingsView::load(&services.storage, rt);
        cx.update(|cx| {
            gpui_kit::component::init(cx);
            crate::editor::init(cx);
            cx.set_global(services);
            cx.set_global(settings);
            cx.set_global(editor_settings);
            cx.set_global(I18n::new(Locale::En));
        });
        let slot = Rc::new(RefCell::new(None));
        let out = slot.clone();
        let window = cx.add_window(move |window, cx| {
            let workspace = cx.new(|cx| Workspace::new(window, cx));
            *out.borrow_mut() = Some(workspace.clone());
            gpui_kit::component::Root::new(workspace, window, cx)
        });
        let workspace = slot.borrow_mut().take().expect("workspace view");
        let cx = VisualTestContext::from_window(window.into(), cx);
        cx.simulate_resize(size(width, height));
        cx.run_until_parked();
        (workspace, cx)
    }

    fn click(cx: &mut VisualTestContext, selector: &'static str) {
        let bounds = cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} not rendered"));
        cx.simulate_click(bounds.center(), Modifiers::none());
        cx.run_until_parked();
    }

    /// Wheels `selector` by `dy` px (negative scrolls the content up, as a DOM `deltaY > 0`).
    fn scroll(cx: &mut VisualTestContext, selector: &'static str, dy: f32) {
        let bounds = cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} not rendered"));
        cx.simulate_event(gpui_kit::ScrollWheelEvent {
            position: bounds.center(),
            delta: gpui_kit::ScrollDelta::Pixels(point(px(0.), px(dy))),
            modifiers: Modifiers::none(),
            touch_phase: gpui_kit::TouchPhase::Moved,
            ..Default::default()
        });
        cx.run_until_parked();
    }

    fn hover(cx: &mut VisualTestContext, selector: &'static str) {
        let bounds = cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} not rendered"));
        cx.simulate_mouse_move(bounds.center(), None, Modifiers::none());
        cx.run_until_parked();
    }

    /// A store reopened from storage: what a restart would read.
    fn reopened_store(cx: &mut VisualTestContext) -> SettingsStore {
        cx.update(|_, cx| cx.global::<SettingsStore>().flush().unwrap());
        let storage = cx.update(|_, cx| cx.global::<Services>().storage.clone());
        SettingsStore::open(storage, services::runtime().unwrap()).unwrap()
    }

    fn page(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Entity<SettingsPage> {
        let page = cx.update(|_, cx| {
            let group = workspace.read(cx).editor_group().clone();
            group.read(cx).settings_page().cloned().expect("settings page")
        });
        // The desktop record loads on `services::runtime()`, outside the test scheduler.
        for _ in 0..400 {
            cx.run_until_parked();
            if cx.update(|_, cx| page.read(cx).is_desktop_loaded()) {
                return page;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panic!("the desktop settings did not load");
    }

    /// `EditorSettingsDialog.vue` `settingsCategoryNav` on desktop (`isWeb`
    /// false): `[value, label key]` per entry, web-only entries dropped.
    fn vue_settings_nav() -> Vec<(String, String)> {
        let src = std::fs::read_to_string(format!(
            "{CRATE}/../../apps/desktop/src/components/editor/EditorSettingsDialog.vue"
        ))
        .unwrap();
        let start = src.find("const settingsCategoryNav = computed").expect("settingsCategoryNav");
        let body = &src[start..start + src[start..].find("]);").unwrap()];
        body.lines()
            // `...(isWeb ? [<web only>] : [])` entries are absent on desktop.
            .filter(|line| !line.contains("isWeb ? [{"))
            .filter_map(|line| Some((quoted_after(line, "value: \"")?, quoted_after(line, "label: t(\"")?)))
            .collect()
    }

    /// The text between `marker` and the next `"` in `line`.
    fn quoted_after(line: &str, marker: &str) -> Option<String> {
        let rest = &line[line.find(marker)? + marker.len()..];
        Some(rest[..rest.find('"')?].to_string())
    }

    #[gpui_kit::test]
    fn settings_nav_lists_vue_tabs_in_order(cx: &mut TestAppContext) {
        let vue = vue_settings_nav();
        assert_eq!(vue.len(), 13, "parsed {vue:?}");
        let ours: Vec<(String, String)> =
            SETTINGS_NAV.iter().map(|c| (c.value().to_string(), c.label_key().to_string())).collect();
        assert_eq!(ours, vue);
        let en = I18n::new(Locale::En);
        for category in SETTINGS_NAV {
            assert!(en.lookup(category.label_key()).is_some(), "{} missing", category.label_key());
            assert_eq!(
                category.built(),
                matches!(
                    category,
                    SettingsCategory::Appearance
                        | SettingsCategory::Editor
                        | SettingsCategory::Navigation
                        | SettingsCategory::Data
                        | SettingsCategory::Shortcuts
                        | SettingsCategory::Snippets
                        | SettingsCategory::Formatter
                        | SettingsCategory::Tunnels
                )
            );
        }

        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup(cx, &dir, 1280.);
        click(&mut cx, "toolbar-settings");
        let mut last_y = None;
        for category in SETTINGS_NAV {
            let selector = format!("settings-nav-{}", category.value());
            let bounds = cx.debug_bounds(Box::leak(selector.clone().into_boxed_str())).expect("nav item");
            // >= 1024 px: a 160 px vertical column (`lg:flex-col`, `width: 10rem`).
            assert!(last_y.is_none_or(|y| bounds.origin.y > y), "{selector} out of order");
            last_y = Some(bounds.origin.y);
        }
        let nav = cx.debug_bounds("settings-nav").unwrap();
        assert_eq!(nav.size.width, px(NAV_WIDTH));
        // Tabs without content (Backups here) are disabled.
        click(&mut cx, "settings-nav-backups");
        let page = page(&workspace, &mut cx);
        assert_eq!(cx.update(|_, cx| page.read(cx).active_category()), SettingsCategory::Appearance);
        click(&mut cx, "settings-nav-editor");
        assert_eq!(cx.update(|_, cx| page.read(cx).active_category()), SettingsCategory::Editor);
    }

    #[gpui_kit::test]
    fn narrow_viewport_puts_nav_on_top(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (_workspace, mut cx) = setup(cx, &dir, 1000.);
        click(&mut cx, "toolbar-settings");
        let first = cx.debug_bounds("settings-nav-appearance").unwrap();
        let second = cx.debug_bounds("settings-nav-editor").unwrap();
        assert_eq!(first.origin.y, second.origin.y, "< 1024 px: a horizontal strip");
        assert!(second.origin.x > first.origin.x);
        let content = cx.debug_bounds("settings-content").unwrap();
        assert!(content.origin.y > first.bottom());
    }

    #[test]
    fn locale_options_match_vue() {
        let src = std::fs::read_to_string(format!("{CRATE}/../../apps/desktop/src/lib/app/localeOptions.ts")).unwrap();
        let vue: Vec<(String, String, String)> = src
            .lines()
            .filter_map(|line| {
                Some((
                    quoted_after(line, "{ value: \"")?,
                    quoted_after(line, "flag: \"")?,
                    quoted_after(line, "label: \"")?,
                ))
            })
            .collect();
        assert_eq!(vue.len(), 10);
        let ours: Vec<(String, String, String)> = LOCALE_OPTIONS
            .iter()
            .map(|o| (o.locale.code().to_string(), o.flag.to_string(), o.label.to_string()))
            .collect();
        assert_eq!(ours, vue);
    }

    #[gpui_kit::test]
    fn switching_locale_rerenders_toolbar_in_ja(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (_workspace, mut cx) = setup(cx, &dir, 1280.);
        click(&mut cx, "toolbar-settings");
        click(&mut cx, "settings-locale-trigger");
        assert!(cx.debug_bounds("settings-locale-menu").is_some());
        click(&mut cx, "settings-locale-option-ja");
        assert!(cx.debug_bounds("settings-locale-menu").is_none(), "choosing closes the select");
        cx.update(|_, cx| {
            assert_eq!(cx.global::<I18n>().locale(), Locale::Ja);
            assert_eq!(ToolbarItem::NewQuery.label(cx), "新しいクエリ");
            assert_eq!(cx.global::<SettingsStore>().get(LOCALE), Some("ja".to_string()));
        });
        assert_eq!(reopened_store(&mut cx).get(LOCALE), Some("ja".to_string()));
    }

    /// `previewLocaleOption` on hover, `restoreLocaleOptionPreview` on
    /// pointer leave / close; previews never persist.
    #[gpui_kit::test]
    fn hovering_a_locale_previews_without_persisting(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (_workspace, mut cx) = setup(cx, &dir, 1280.);
        click(&mut cx, "toolbar-settings");
        click(&mut cx, "settings-locale-trigger");
        hover(&mut cx, "settings-locale-option-ko");
        cx.update(|_, cx| {
            assert_eq!(cx.global::<I18n>().locale(), Locale::Ko);
            assert_eq!(cx.global::<SettingsStore>().get(LOCALE), None);
        });
        // Leaving the list restores the persisted locale.
        cx.simulate_mouse_move(point(px(1200.), px(700.)), None, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(cx.update(|_, cx| cx.global::<I18n>().locale()), Locale::En);
        // Hover again, then close with an outside press: restored as well.
        hover(&mut cx, "settings-locale-option-ko");
        cx.simulate_click(point(px(1200.), px(700.)), Modifiers::none());
        cx.run_until_parked();
        assert!(cx.debug_bounds("settings-locale-menu").is_none());
        assert_eq!(cx.update(|_, cx| cx.global::<I18n>().locale()), Locale::En);
        assert_eq!(reopened_store(&mut cx).get(LOCALE), None);
    }

    #[gpui_kit::test]
    fn theme_choice_persists(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (_workspace, mut cx) = setup(cx, &dir, 1280.);
        click(&mut cx, "toolbar-settings");
        click(&mut cx, "settings-theme-dark");
        cx.update(|_, cx| {
            assert_eq!(cx.global::<SettingsStore>().get(THEME), ThemeMode::Dark);
            assert_eq!(DbxTheme::get(cx).background, DbxTheme::dark().background);
            assert!(Theme::global(cx).is_dark());
        });
        assert_eq!(reopened_store(&mut cx).get(THEME), ThemeMode::Dark);
        click(&mut cx, "settings-theme-light");
        // The stored corner style defaults to "large" (`normalizeAppCornerStyle`).
        cx.update(|_, cx| assert_eq!(DbxTheme::get(cx), DbxTheme::resolve(false, "pearl", None, "large")));
    }

    /// `AppToolbar.vue` `cycleThemeMode`: Light → Dark → Follow System → Light,
    /// toast `"${t("toolbar.theme")}: ${label}"` for 1600 ms.
    #[gpui_kit::test]
    fn toolbar_theme_button_cycles_with_toast(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (_workspace, mut cx) = setup(cx, &dir, 1280.);
        let expected = [
            (ThemeMode::Dark, "Theme: Dark"),
            (ThemeMode::System, "Theme: Follow System"),
            (ThemeMode::Light, "Theme: Light"),
        ];
        for (mode, text) in expected {
            click(&mut cx, "toolbar-theme");
            cx.update(|_, cx| {
                assert_eq!(cx.global::<SettingsStore>().get(THEME), mode);
                assert_eq!(Toast::message(cx).as_deref(), Some(text));
            });
            assert!(cx.debug_bounds("app-toast").is_some());
        }
        cx.executor().advance_clock(std::time::Duration::from_millis(1599));
        cx.run_until_parked();
        assert!(cx.debug_bounds("app-toast").is_some());
        cx.executor().advance_clock(std::time::Duration::from_millis(2));
        cx.run_until_parked();
        assert!(cx.debug_bounds("app-toast").is_none());
        assert_eq!(cx.update(|_, cx| Toast::message(cx)), None);
    }

    #[gpui_kit::test]
    fn close_button_closes_the_settings_tab(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup(cx, &dir, 1280.);
        click(&mut cx, "toolbar-settings");
        click(&mut cx, "settings-close");
        let group = cx.update(|_, cx| workspace.read(cx).editor_group().clone());
        cx.update(|_, cx| {
            assert!(!workspace.read(cx).settings_open());
            assert!(group.read(cx).settings_page().is_none(), "the page unmounts with its tab");
        });
    }

    /// Every Appearance control in `EditorSettingsDialog.vue:5844-6321` order:
    /// rows top to bottom, cells left to right (compared by bottom edge, which
    /// lines up within a grid row).
    #[gpui_kit::test]
    fn appearance_controls_render_in_vue_order(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (_workspace, mut cx) = setup_seeded(cx, &dir, size(px(1280.), px(3200.)), |_| {});
        click(&mut cx, "toolbar-settings");
        let mut order: Vec<&str> = vec![
            "settings-locale-trigger",
            "settings-color-theme",
            "settings-ui-scale",
            "settings-ui-font",
            "settings-data-grid-font",
            "settings-theme-light",
            "settings-corner-style",
            "settings-app-layout-separated",
            "settings-app-layout-classic",
            "settings-tab-layout",
            "settings-tab-placement",
            "settings-tab-group",
            "settings-tab-sort",
            "settings-show-tray-icon",
            "settings-quit-on-close",
            "settings-update-notifications",
            "settings-icon-theme",
            "settings-background-image",
            "settings-exclusive-right-sidebar-panels",
        ];
        // The twelve toolbar switches, row by row (`grid grid-cols-3`).
        order.extend(
            super::appearance::TOOLBAR_VISIBILITY_ITEMS
                .iter()
                .map(|(key, _)| super::appearance::toolbar_switch_id(key)),
        );
        let mut last: Option<(gpui_kit::Pixels, gpui_kit::Pixels)> = None;
        for id in &order {
            let bounds = cx.debug_bounds(id).unwrap_or_else(|| panic!("{id} not rendered"));
            let key = (bounds.bottom(), bounds.origin.x);
            assert!(last.is_none_or(|last| key > last), "{id} out of Vue order: {key:?} after {last:?}");
            last = Some(key);
        }
        // Every control except the Ruling R5 rows (tray icon, update notifications, icon theme,
        // background image) is built: it has no entry in `UNBUILT_SETTINGS`, and no 50% opacity.
        for id in &order {
            let unbuilt = UNBUILT_SETTINGS.contains(id);
            assert_eq!(
                unbuilt,
                [
                    "settings-show-tray-icon",
                    "settings-update-notifications",
                    "settings-icon-theme",
                    "settings-background-image"
                ]
                .contains(id),
                "{id}"
            );
        }
        // Every unbuilt control is on screen (nav, search and footer included).
        for id in UNBUILT_SETTINGS {
            assert!(cx.debug_bounds(id).is_some(), "{id} not rendered");
        }
    }

    /// `previewThemePalette` (`SD:5895`): the pointer over an option shows that palette without
    /// storing it; leaving the select restores it; a click stores it (`setThemePalette`).
    #[gpui_kit::test]
    fn palette_hover_previews_without_persisting(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (_workspace, mut cx) = setup_seeded(cx, &dir, size(px(1280.), px(2400.)), |_| {});
        click(&mut cx, "toolbar-settings");
        click(&mut cx, "settings-color-theme");
        assert!(cx.debug_bounds("settings-color-theme-menu").is_some(), "the select opens");
        hover(&mut cx, "settings-color-theme-option-graphite");
        cx.update(|_, cx| {
            assert_eq!(theme::effective_palette(cx), "graphite", "the preview is in effect");
            assert_eq!(theme::saved_palette(cx), "pearl", "nothing is stored");
            let preview = DbxTheme::get(cx);
            assert_eq!(preview.background, DbxTheme::resolve(false, "graphite", None, "large").background);
            assert_ne!(preview.background, DbxTheme::resolve(false, "pearl", None, "large").background);
        });
        assert_eq!(reopened_store(&mut cx).get(THEME_PALETTE), "pearl", "the preview is not persisted");
        // The pointer moves to another option.
        hover(&mut cx, "settings-color-theme-option-cobalt");
        cx.update(|_, cx| assert_eq!(theme::effective_palette(cx), "cobalt"));
        // Leaving the menu clears the preview.
        cx.simulate_mouse_move(point(px(2.), px(2.)), None, Modifiers::none());
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(theme::effective_palette(cx), "pearl");
            assert_eq!(theme::palette_preview(cx), None);
        });
        // A click on an option stores it and drops the preview.
        // The menu stays open when the pointer leaves it (a click on the trigger would close it).
        assert!(cx.debug_bounds("settings-color-theme-menu").is_some());
        click(&mut cx, "settings-color-theme-option-sage");
        cx.update(|_, cx| {
            assert_eq!(theme::saved_palette(cx), "sage");
            assert_eq!(theme::palette_preview(cx), None);
            assert_eq!(DbxTheme::get(cx).background, DbxTheme::resolve(false, "sage", None, "large").background);
        });
        assert_eq!(reopened_store(&mut cx).get(THEME_PALETTE), "sage");
        assert!(cx.debug_bounds("settings-color-theme-menu").is_none(), "choosing closes the menu");
    }

    /// The custom palette adds Reset and the five colour pickers (`SD:5904-5940`); a colour applies
    /// at once and Reset writes the defaults of the mode.
    #[gpui_kit::test]
    fn custom_palette_shows_pickers_and_applies_colours(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup_seeded(cx, &dir, size(px(1280.), px(2400.)), |_| {});
        click(&mut cx, "toolbar-settings");
        assert!(cx.debug_bounds("settings-custom-ui-reset").is_none());
        assert!(cx.debug_bounds("settings-custom-ui-background").is_none());
        click(&mut cx, "settings-color-theme");
        // The menu is 384 px tall and scrolls: `custom` is its last row.
        scroll(&mut cx, "settings-color-theme-menu", -400.);
        click(&mut cx, "settings-color-theme-option-custom");
        for id in [
            "settings-custom-ui-reset",
            "settings-custom-ui-background",
            "settings-custom-ui-foreground",
            "settings-custom-ui-primary",
            "settings-custom-ui-border",
            "settings-custom-ui-sidebar",
        ] {
            assert!(cx.debug_bounds(id).is_some(), "{id}");
        }
        let page = page(&workspace, &mut cx);
        cx.update(|window, cx| {
            page.update(cx, |page, cx| page.update_custom_ui_color("background", "#112233", window, cx));
        });
        cx.update(|_, cx| {
            let colors = theme::active_custom_ui_colors(false, cx);
            assert_eq!(colors.background, "#112233");
            assert_eq!(DbxTheme::get(cx).background, gpui_kit::rgb(0x112233));
        });
        // Stored under `dbx-theme-custom-ui` and read back by a restart.
        let reopened = reopened_store(&mut cx);
        assert_eq!(
            theme::parse_stored_custom_ui_colors(reopened.raw("dbx-theme-custom-ui")).map(|c| c.background),
            Some("#112233".to_string())
        );
        click(&mut cx, "settings-custom-ui-reset");
        cx.update(|_, cx| {
            assert_eq!(theme::active_custom_ui_colors(false, cx), theme::CustomUiColors::defaults(false));
        });
    }

    /// `setCornerStyle`: None, Small and Large set the radius tokens and are stored.
    #[gpui_kit::test]
    fn corner_style_changes_radius_tokens(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (_workspace, mut cx) = setup_seeded(cx, &dir, size(px(1280.), px(1600.)), |_| {});
        click(&mut cx, "toolbar-settings");
        let radii = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                let theme = DbxTheme::get(cx);
                (theme.radius_sm, theme.radius_md, theme.radius_lg)
            })
        };
        // The stored default is "large".
        assert_eq!(radii(&mut cx), (px(6.), px(6.), px(10.)));
        click(&mut cx, "settings-corner-style-none");
        assert_eq!(radii(&mut cx), (px(0.), px(0.), px(0.)));
        assert_eq!(reopened_store(&mut cx).get(CORNER_STYLE), "none");
        click(&mut cx, "settings-corner-style-small");
        assert_eq!(radii(&mut cx), (px(4.), px(4.), px(6.)));
        click(&mut cx, "settings-corner-style-large");
        assert_eq!(radii(&mut cx), (px(6.), px(6.), px(10.)));
        assert_eq!(reopened_store(&mut cx).get(CORNER_STYLE), "large");
    }

    /// UI scale, the tab options, Quit on Close and the toolbar switches edit the draft; Apply
    /// writes them (`SD:2199-2214`, `SD:5913`, `SD:6258-6320`).
    #[gpui_kit::test]
    fn appearance_controls_edit_the_draft_until_apply(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup_seeded(cx, &dir, size(px(1280.), px(3200.)), |_| {});
        cx.update(|_, cx| crate::workspace::ui_scale::init(cx));
        click(&mut cx, "toolbar-settings");
        let page = page(&workspace, &mut cx);
        let draft = |cx: &mut VisualTestContext, key: &'static str| cx.update(|_, cx| page.read(cx).draft().value(key));

        click(&mut cx, "settings-tab-layout-wrap");
        assert_eq!(draft(&mut cx, "tabLayout"), serde_json::json!("wrap"));
        click(&mut cx, "settings-tab-placement");
        click(&mut cx, "settings-tab-placement-option-left");
        assert_eq!(draft(&mut cx, "tabPlacement"), serde_json::json!("left"));
        click(&mut cx, "settings-tab-group");
        click(&mut cx, "settings-tab-group-option-database-type");
        assert_eq!(draft(&mut cx, "tabGroupMode"), serde_json::json!("database-type"));
        click(&mut cx, "settings-tab-sort");
        click(&mut cx, "settings-tab-sort-option-title-asc");
        assert_eq!(draft(&mut cx, "tabSortMode"), serde_json::json!("title-asc"));
        click(&mut cx, "settings-ui-scale");
        click(&mut cx, "settings-ui-scale-option-1.25");
        assert_eq!(draft(&mut cx, "uiScale").as_f64(), Some(1.25));
        click(&mut cx, "settings-toolbar-ai");
        assert_eq!(draft(&mut cx, "toolbarItems")["ai"], serde_json::json!(false));
        click(&mut cx, "settings-exclusive-right-sidebar-panels");
        assert_eq!(draft(&mut cx, "toolbarItems")["exclusiveRightSidebarPanels"], serde_json::json!(false));
        click(&mut cx, "settings-quit-on-close");
        let quit = cx.update(|_, cx| page.read(cx).draft().desktop().quit_on_close);
        assert!(quit, "Quit on Close is a desktop key in the draft");

        // Nothing is applied yet.
        cx.update(|window, cx| {
            let view = cx.global::<EditorSettingsView>();
            assert_eq!(view.ui_scale(), 1.);
            assert_eq!(view.tab_layout(), "scroll");
            assert!(view.toolbar_items().ai);
            assert_eq!(f32::from(window.rem_size()), 16.);
        });

        click(&mut cx, "settings-apply");
        settle(&page, &mut cx);
        cx.update(|window, cx| {
            let view = cx.global::<EditorSettingsView>();
            assert_eq!(view.ui_scale(), 1.25);
            assert_eq!(view.tab_layout(), "wrap");
            assert!(!view.toolbar_items().ai);
            assert!(!view.toolbar_items().exclusive_right_sidebar_panels);
            // The applied scale reaches the window rem (Ruling R1).
            assert_eq!(f32::from(window.rem_size()), 20.);
        });
        let storage = cx.update(|_, cx| cx.global::<Services>().storage.clone());
        let saved = EditorSettingsView::load(&storage, services::runtime().unwrap());
        assert_eq!(saved.ui_scale(), 1.25);
        let desktop = services::runtime().unwrap().block_on(storage.load_desktop_settings()).unwrap();
        assert!(desktop.quit_on_close);
    }

    /// The UI font select previews the hovered option app-wide and restores it when the pointer
    /// leaves (`previewUiFontOption`, `restoreUiFontFamilyPreview`); Apply stores the choice.
    #[gpui_kit::test]
    fn ui_font_select_previews_and_the_draft_takes_the_choice(cx: &mut TestAppContext) {
        use crate::fonts::{DEFAULT_UI_FONT_FAMILY, FONT_FAMILIES, SYSTEM_UI_FONT_FAMILY};
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup_seeded(cx, &dir, size(px(1280.), px(2400.)), |_| {});
        // Hover events only reach an active window.
        cx.update(|window, _| window.activate_window());
        click(&mut cx, "toolbar-settings");
        let page = page(&workspace, &mut cx);
        assert_eq!(cx.update(|_, cx| theme::effective_ui_font_stack(cx)), DEFAULT_UI_FONT_FAMILY);
        click(&mut cx, "settings-ui-font");
        // The first open lists the system fonts on the runtime: "Loading fonts" shows until it ends.
        crate::query::query_surface::tests::wait_until(&mut cx, |cx| {
            cx.update(|_, cx| crate::fonts::SystemFonts::loaded(cx)).is_some()
        });
        // Options: the system UI stack, the app default, then the presets.
        hover(&mut cx, "settings-ui-font-option-0");
        assert_eq!(cx.update(|_, cx| theme::effective_ui_font_stack(cx)), SYSTEM_UI_FONT_FAMILY);
        assert_eq!(cx.update(|_, cx| theme::ui_font_preview(cx)).as_deref(), Some(SYSTEM_UI_FONT_FAMILY));
        let stored = cx.update(|_, cx| cx.global::<EditorSettingsView>().font_family_or_default("uiFontFamily"));
        assert_eq!(stored, DEFAULT_UI_FONT_FAMILY, "a preview does not store");
        hover(&mut cx, "settings-ui-font-option-2");
        assert_eq!(cx.update(|_, cx| theme::effective_ui_font_stack(cx)), FONT_FAMILIES[0].0);
        // Leaving the option restores the draft's value.
        cx.simulate_mouse_move(point(px(2.), px(2.)), None, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(cx.update(|_, cx| theme::effective_ui_font_stack(cx)), DEFAULT_UI_FONT_FAMILY);
        // Choosing one edits the draft only.
        click(&mut cx, "settings-ui-font-option-2");
        cx.update(|_, cx| {
            assert_eq!(page.read(cx).draft().text("uiFontFamily"), FONT_FAMILIES[0].0);
            assert!(page.read(cx).has_changes(cx));
        });
        assert_eq!(
            cx.update(|_, cx| theme::effective_ui_font_stack(cx)),
            FONT_FAMILIES[0].0,
            "the choice is previewed"
        );
        click(&mut cx, "settings-apply");
        settle(&page, &mut cx);
        let stored = cx.update(|_, cx| cx.global::<EditorSettingsView>().font_family_or_default("uiFontFamily"));
        assert_eq!(stored, FONT_FAMILIES[0].0);
        // The data grid font select edits its own draft key.
        click(&mut cx, "settings-data-grid-font");
        click(&mut cx, "settings-data-grid-font-option-3");
        cx.update(|_, cx| assert_eq!(page.read(cx).draft().text("tableFontFamily"), FONT_FAMILIES[2].0));
    }

    #[gpui_kit::test]
    fn appearance_values_follow_the_stores(cx: &mut TestAppContext) {
        use super::appearance::{AppearanceValues, SYSTEM_UI_FONT_FAMILY};
        let dir = tempfile::tempdir().unwrap();
        let (_workspace, mut cx) = setup_seeded(cx, &dir, size(px(1280.), px(800.)), |services| {
            put_editor_settings(
                services,
                serde_json::json!({
                    "uiScale": 1.25,
                    "uiFontFamily": SYSTEM_UI_FONT_FAMILY,
                    "tableFontFamily": "'JetBrains Mono', 'Fira Code', monospace",
                    "tabLayout": "wrap",
                    "tabPlacement": "left",
                    "tabGroupMode": "database",
                    "tabSortMode": "title-asc",
                    "updateNotificationsEnabled": false,
                    "backgroundImage": { "fileName": "bg.png", "displayMode": "tile", "opacity": 0.5, "blur": 7 },
                    "toolbarItems": { "ai": false },
                }),
            );
            put_row(services, "dbx-theme-palette", serde_json::json!("sage"));
            put_row(services, "dbx-corner-style", serde_json::json!("small"));
        });
        let values = cx.update(|_, cx| AppearanceValues::read(cx, &DesktopSettings::default()));
        assert_eq!(values.palette, ("settings.themePaletteSage", 0xdbe9e2));
        assert_eq!(values.ui_scale_label, "125%");
        assert_eq!(values.ui_font, Ok("settings.uiFontSystemDefault"));
        assert_eq!(values.table_font, "JetBrains Mono");
        assert_eq!(values.corner_style, "small");
        assert_eq!(values.tab_layout, "wrap");
        assert_eq!(values.tab_placement_key, "settings.tabPlacementLeft");
        assert_eq!(values.tab_group_key, "settings.tabGroupDatabase");
        assert_eq!(values.tab_sort_key, "settings.tabSortTitle");
        assert!(!values.update_notifications);
        assert_eq!(values.background_file.as_deref(), Some("bg.png"));
        assert_eq!(values.background_mode_key, "settings.backgroundImageModeTile");
        assert_eq!((values.background_transparency, values.background_blur), (50, 7));
        assert!(!values.toolbar.ai && values.toolbar.theme);
        // Nothing stored: Vue's defaults.
        let defaults = cx.update(|_, cx| {
            cx.set_global(EditorSettingsView::defaults());
            AppearanceValues::read(cx, &DesktopSettings::default())
        });
        assert_eq!(defaults.ui_scale_label, "100%");
        assert_eq!(defaults.ui_font, Ok("settings.uiFontAppDefault"));
        assert_eq!(defaults.table_font, "Geist Variable Tabular");
        assert_eq!(defaults.background_mode_key, "settings.backgroundImageModeFill");
        assert_eq!((defaults.background_transparency, defaults.background_blur), (20, 0));
    }

    /// Ruling F16: the App Layout cards work. As in Vue (`setAppLayout` sets
    /// `editAppLayout`), a card changes the draft; Apply persists `appLayout`
    /// through the editor settings store and the shell switches live.
    #[gpui_kit::test]
    fn app_layout_cards_apply_and_switch_the_shell(cx: &mut TestAppContext) {
        use crate::settings::editor::AppLayout;
        use crate::workspace::metrics::PANEL_GUTTER;
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup(cx, &dir, 1280.);
        click(&mut cx, "toolbar-settings");
        let page = page(&workspace, &mut cx);
        click(&mut cx, "settings-app-layout-separated");
        cx.update(|_, cx| {
            assert_eq!(cx.global::<EditorSettingsView>().app_layout(), AppLayout::Classic, "only the draft changed");
            assert!(page.read(cx).has_changes(cx));
            assert_eq!(page.read(cx).app_layout_choice(cx), AppLayout::Separated);
        });
        assert_eq!(cx.debug_bounds("app-sidebar").unwrap().origin.x, px(0.));

        click(&mut cx, "settings-apply");
        settle(&page, &mut cx);
        cx.update(|_, cx| {
            assert_eq!(cx.global::<EditorSettingsView>().app_layout(), AppLayout::Separated);
            assert!(!page.read(cx).has_changes(cx));
        });
        assert_eq!(cx.debug_bounds("app-sidebar").unwrap().origin.x, px(PANEL_GUTTER), "the shell switched");
        let storage = cx.update(|_, cx| cx.global::<Services>().storage.clone());
        let saved = EditorSettingsView::load(&storage, services::runtime().unwrap());
        assert_eq!(saved.app_layout(), AppLayout::Separated, "persisted");

        // Apply and Close: persists, then closes the tab.
        click(&mut cx, "settings-app-layout-classic");
        click(&mut cx, "settings-apply-and-close");
        settle(&page, &mut cx);
        cx.update(|_, cx| {
            assert_eq!(cx.global::<EditorSettingsView>().app_layout(), AppLayout::Classic);
            let group = workspace.read(cx).editor_group().clone();
            assert!(group.read(cx).settings_page().is_none());
        });
        assert_eq!(cx.debug_bounds("app-sidebar").unwrap().origin.x, px(0.));
    }

    /// `requestCloseSettings`: Close with a pending draft asks first.
    #[gpui_kit::test]
    fn unsaved_changes_ask_before_closing(cx: &mut TestAppContext) {
        use crate::settings::editor::AppLayout;
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup(cx, &dir, 1280.);
        click(&mut cx, "toolbar-settings");
        click(&mut cx, "settings-app-layout-separated");
        click(&mut cx, "settings-close");
        assert!(cx.debug_bounds("settings-unsaved-dialog").is_some());
        // Outside presses are ignored (`@interact-outside.prevent`).
        cx.simulate_click(point(px(20.), px(780.)), Modifiers::none());
        cx.run_until_parked();
        assert!(cx.debug_bounds("settings-unsaved-dialog").is_some());
        click(&mut cx, "settings-unsaved-cancel");
        assert!(cx.debug_bounds("settings-unsaved-dialog").is_none());
        let group = cx.update(|_, cx| workspace.read(cx).editor_group().clone());
        assert!(cx.update(|_, cx| group.read(cx).settings_page().is_some()), "Keep editing keeps the page");

        click(&mut cx, "settings-close");
        click(&mut cx, "settings-unsaved-discard");
        cx.update(|_, cx| {
            assert!(group.read(cx).settings_page().is_none());
            assert_eq!(cx.global::<EditorSettingsView>().app_layout(), AppLayout::Classic, "discarded");
        });
    }

    /// Runs the page until a pending Apply has saved (the save runs on `services::runtime()`).
    fn settle(page: &Entity<SettingsPage>, cx: &mut VisualTestContext) {
        for _ in 0..400 {
            cx.run_until_parked();
            if !cx.update(|_, cx| page.read(cx).apply_in_flight()) {
                cx.run_until_parked();
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panic!("Apply did not finish");
    }

    /// Shows `category` whether or not its content is built yet (the footer does not depend on it).
    fn show(page: &Entity<SettingsPage>, category: SettingsCategory, cx: &mut VisualTestContext) {
        cx.update(|_, cx| {
            page.update(cx, |page, cx| {
                page.active = category;
                cx.notify();
            })
        });
        cx.run_until_parked();
    }

    /// `settingsTabsWithApplyFooter` (`SD:2273`): the footer shows on those seven tabs only.
    #[gpui_kit::test]
    fn every_core_tab_shows_footer(cx: &mut TestAppContext) {
        let fixture: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(format!("{CRATE}/tests/fixtures/settings-parity.json")).unwrap(),
        )
        .unwrap();
        let vue: Vec<&str> =
            fixture["settingsTabsWithApplyFooter"].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect();
        let ours: Vec<&str> = SETTINGS_NAV.iter().filter(|c| c.has_apply_footer()).map(|c| c.value()).collect();
        let mut sorted_vue = vue.clone();
        sorted_vue.sort();
        let mut sorted_ours = ours.clone();
        sorted_ours.sort();
        assert_eq!(sorted_ours, sorted_vue);

        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup(cx, &dir, 1280.);
        click(&mut cx, "toolbar-settings");
        let page = page(&workspace, &mut cx);
        for category in SETTINGS_NAV {
            show(&page, category, &mut cx);
            assert_eq!(cx.debug_bounds("settings-footer").is_some(), category.has_apply_footer(), "{category:?}");
            if category.has_apply_footer() {
                for id in ["settings-reset-defaults", "settings-close", "settings-apply", "settings-apply-and-close"] {
                    assert!(cx.debug_bounds(id).is_some(), "{id} on {category:?}");
                }
            }
        }
        assert!(!SettingsCategory::Tunnels.has_apply_footer());
    }

    /// Close with a pending draft asks first on every footer tab; Discard drops the draft.
    #[gpui_kit::test]
    fn unsaved_changes_ask_on_every_tab(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup(cx, &dir, 1280.);
        click(&mut cx, "toolbar-settings");
        let page = page(&workspace, &mut cx);
        cx.update(|_, cx| {
            page.update(cx, |page, cx| page.draft_mut(cx).set_editor("sidebarIndent", serde_json::json!(20)))
        });
        for category in SETTINGS_NAV.into_iter().filter(|c| c.has_apply_footer()) {
            show(&page, category, &mut cx);
            click(&mut cx, "settings-close");
            assert!(cx.debug_bounds("settings-unsaved-dialog").is_some(), "{category:?}");
            click(&mut cx, "settings-unsaved-cancel");
            assert!(cx.debug_bounds("settings-unsaved-dialog").is_none());
        }
        click(&mut cx, "settings-close");
        click(&mut cx, "settings-unsaved-discard");
        let group = cx.update(|_, cx| workspace.read(cx).editor_group().clone());
        cx.update(|_, cx| {
            assert!(group.read(cx).settings_page().is_none());
            assert_eq!(cx.global::<EditorSettingsView>().normalized("sidebarIndent"), serde_json::json!(16));
        });
        // Nothing pending: Close closes at once.
        click(&mut cx, "toolbar-settings");
        click(&mut cx, "settings-close");
        assert!(cx.update(|_, cx| group.read(cx).settings_page().is_none()));
    }

    /// Focus 3 (A4): Close → Discard writes nothing; the reopened page starts clean.
    #[gpui_kit::test]
    fn close_without_apply_writes_nothing(cx: &mut TestAppContext) {
        use crate::settings::fields::SettingsStoreKind;
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup(cx, &dir, 1280.);
        let storage = cx.update(|_, cx| cx.global::<Services>().storage.clone());
        let rt = services::runtime().unwrap();
        let editor_before = rt.block_on(storage.load_editor_settings()).unwrap();
        let desktop_before = rt.block_on(storage.load_desktop_settings()).unwrap();
        let global_before = cx.update(|_, cx| cx.global::<EditorSettingsView>().raw().clone());
        click(&mut cx, "toolbar-settings");
        let page = page(&workspace, &mut cx);
        cx.update(|_, cx| {
            page.update(cx, |page, cx| {
                let draft = page.draft_mut(cx);
                draft.set_editor("sidebarIndent", serde_json::json!(8));
                draft.set(SettingsStoreKind::Desktop, "sidebar_table_page_size", serde_json::json!(200));
            })
        });
        click(&mut cx, "settings-close");
        click(&mut cx, "settings-unsaved-discard");
        std::thread::sleep(std::time::Duration::from_millis(50));
        cx.run_until_parked();
        assert_eq!(rt.block_on(storage.load_editor_settings()).unwrap(), editor_before);
        assert_eq!(rt.block_on(storage.load_desktop_settings()).unwrap(), desktop_before);
        assert_eq!(cx.update(|_, cx| cx.global::<EditorSettingsView>().raw().clone()), global_before);
        click(&mut cx, "toolbar-settings");
        let reopened = super::tests::page(&workspace, &mut cx);
        assert!(!cx.update(|_, cx| reopened.read(cx).has_changes(cx)));
    }

    /// A2: a key saved at once while an edit is pending (⌘= → `uiScale` 1.1) survives Apply, in
    /// the global and on disk; the edited key is written too.
    #[gpui_kit::test]
    fn apply_keeps_settings_saved_elsewhere(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup(cx, &dir, 1280.);
        click(&mut cx, "toolbar-settings");
        let page = page(&workspace, &mut cx);
        cx.update(|_, cx| {
            page.update(cx, |page, cx| page.draft_mut(cx).set_editor("sidebarIndent", serde_json::json!(8)))
        });
        cx.update(|_, cx| crate::grid::update_grid_setting("uiScale", serde_json::json!(1.1), cx));
        std::thread::sleep(std::time::Duration::from_millis(50));
        cx.run_until_parked();
        click(&mut cx, "settings-apply");
        settle(&page, &mut cx);
        cx.update(|_, cx| {
            let view = cx.global::<EditorSettingsView>();
            assert!((view.ui_scale() - 1.1).abs() < 1e-6, "the zoom saved meanwhile is kept");
            assert_eq!(view.normalized("sidebarIndent"), serde_json::json!(8));
        });
        let storage = cx.update(|_, cx| cx.global::<Services>().storage.clone());
        let saved = EditorSettingsView::load(&storage, services::runtime().unwrap());
        assert!((saved.ui_scale() - 1.1).abs() < 1e-6);
        assert_eq!(saved.normalized("sidebarIndent"), serde_json::json!(8));
        // Every Apply writes the desktop record with `close_action_prompted: true`.
        let desktop = services::runtime().unwrap().block_on(storage.load_desktop_settings()).unwrap();
        assert!(desktop.close_action_prompted);
    }

    /// The desktop record loads off the foreground thread: `new` returns before it arrives, and the
    /// draft then shows the stored values.
    #[gpui_kit::test]
    fn desktop_settings_load_async(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup_seeded(cx, &dir, size(px(1280.), px(800.)), |services| {
            let rt = services::runtime().unwrap();
            let mut desktop = rt.block_on(services.storage.load_desktop_settings()).unwrap();
            desktop.sidebar_table_page_size = 321;
            rt.block_on(services.storage.save_desktop_settings(&desktop)).unwrap();
        });
        let fresh = cx.update(|window, cx| cx.new(|cx| SettingsPage::new(window, cx)));
        assert!(!cx.update(|_, cx| fresh.read(cx).is_desktop_loaded()), "new() does not block on the read");
        assert!(!cx.update(|_, cx| fresh.read(cx).can_apply()));
        click(&mut cx, "toolbar-settings");
        let page = page(&workspace, &mut cx);
        assert_eq!(cx.update(|_, cx| page.read(cx).draft().desktop().sidebar_table_page_size), 321);
    }

    /// `persistSettings` side effects: a new `sidebarObjectDisplay` refreshes the whole tree; else a
    /// new sidebar page size refreshes the object pagination (and lands in the desktop settings).
    #[gpui_kit::test]
    fn navigation_apply_refreshes_tree_when_display_changes(cx: &mut TestAppContext) {
        use crate::settings::fields::SettingsStoreKind;
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup(cx, &dir, 1280.);
        click(&mut cx, "toolbar-settings");
        let page = page(&workspace, &mut cx);
        let tree = cx.update(|_, cx| workspace.read(cx).sidebar_tree().clone());
        assert_eq!(cx.update(|_, cx| tree.read(cx).settings_refreshes()), (0, 0));

        cx.update(|_, cx| {
            page.update(cx, |page, cx| {
                let draft = page.draft_mut(cx);
                draft.set_editor("sidebarObjectDisplay", serde_json::json!("simple"));
                draft.set(SettingsStoreKind::Desktop, "sidebar_table_page_size", serde_json::json!(500));
            })
        });
        click(&mut cx, "settings-apply");
        settle(&page, &mut cx);
        assert_eq!(cx.update(|_, cx| tree.read(cx).settings_refreshes()), (1, 0), "refreshAllTree wins");
        assert_eq!(cx.update(|_, cx| cx.global::<EditorSettingsView>().sidebar_object_display()), "simple");

        cx.update(|_, cx| {
            page.update(cx, |page, cx| {
                page.draft_mut(cx).set(SettingsStoreKind::Desktop, "sidebar_table_page_size", serde_json::json!(800))
            })
        });
        click(&mut cx, "settings-apply");
        settle(&page, &mut cx);
        assert_eq!(cx.update(|_, cx| tree.read(cx).settings_refreshes()), (1, 1));
        let storage = cx.update(|_, cx| cx.global::<Services>().storage.clone());
        let desktop = services::runtime().unwrap().block_on(storage.load_desktop_settings()).unwrap();
        assert_eq!(desktop.sidebar_table_page_size, 800);
        assert!(!cx.update(|_, cx| page.read(cx).has_changes(cx)));
    }

    /// `duckDbWorkerSettingsRequireRestart`: the Restart DBX button shows, under the restart notice
    /// in the DuckDB card of the Data page, while the DuckDB draft differs from the values the app
    /// started with.
    #[gpui_kit::test]
    fn duckdb_change_shows_restart_button(cx: &mut TestAppContext) {
        use crate::settings::fields::SettingsStoreKind;
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup_seeded(cx, &dir, size(px(1280.), px(4000.)), |_| {});
        click(&mut cx, "toolbar-settings");
        let page = page(&workspace, &mut cx);
        click(&mut cx, "settings-nav-data");
        assert!(
            cx.debug_bounds("settings-duckdb-worker-process-isolation").is_some(),
            "the DuckDB switch is on the Data page"
        );
        assert!(cx.debug_bounds("settings-duckdb-worker-max-processes").is_some());
        assert!(!cx.update(|_, cx| page.read(cx).duckdb_restart_required(cx)));
        assert!(cx.debug_bounds("settings-restart-dbx").is_none(), "no button without a change");
        cx.update(|_, cx| {
            page.update(cx, |page, cx| {
                page.draft_mut(cx).set(
                    SettingsStoreKind::Desktop,
                    "duckdb_worker_process_isolation",
                    serde_json::json!(true),
                )
            })
        });
        cx.run_until_parked();
        assert!(cx.update(|_, cx| page.read(cx).duckdb_restart_required(cx)));
        assert!(cx.debug_bounds("settings-restart-dbx").is_some(), "the button shows under the notice");
        let notice = cx.debug_bounds("settings-duckdb-restart-required").expect("notice row");
        let button = cx.debug_bounds("settings-restart-dbx").unwrap();
        assert!(
            button.origin.y >= notice.origin.y && button.bottom() <= notice.bottom(),
            "the button sits in the notice row"
        );
        // Applied, it still needs the restart: the startup values do not move.
        click(&mut cx, "settings-apply");
        settle(&page, &mut cx);
        assert!(cx.update(|_, cx| page.read(cx).duckdb_restart_required(cx)));
        assert!(cx.debug_bounds("settings-restart-dbx").is_some());
        // Back to the startup value: no button.
        cx.update(|_, cx| {
            page.update(cx, |page, cx| {
                page.draft_mut(cx).set(
                    SettingsStoreKind::Desktop,
                    "duckdb_worker_process_isolation",
                    serde_json::json!(false),
                )
            })
        });
        cx.run_until_parked();
        assert!(!cx.update(|_, cx| page.read(cx).duckdb_restart_required(cx)));
        assert!(cx.debug_bounds("settings-restart-dbx").is_none());
    }

    /// `sidebarHiddenTablePrefixes`: one prefix per line in the textarea, an array in the draft
    /// (longest first, blanks and repeats dropped), and the array back as lines.
    #[gpui_kit::test]
    fn hidden_prefixes_textarea_round_trips_lines(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup_seeded(cx, &dir, size(px(1280.), px(4000.)), |services| {
            put_editor_settings(services, serde_json::json!({ "sidebarHiddenTablePrefixes": ["tmp_", "t_"] }));
        });
        click(&mut cx, "toolbar-settings");
        let page = page(&workspace, &mut cx);
        click(&mut cx, "settings-nav-navigation");
        let id = "settings-sidebar-hidden-table-prefixes";
        assert!(cx.debug_bounds(id).is_some());
        // A stored array shows as lines.
        assert_eq!(cx.update(|_, cx| page.read(cx).form_input_text(id, cx)).as_deref(), Some("tmp_\nt_"));
        assert!(!cx.update(|_, cx| page.read(cx).has_changes(cx)));
        cx.update(|window, cx| {
            page.update(cx, |page, cx| page.type_into_form_input(id, "t_\n  log_  \n\nlog_\nbackup", window, cx))
        });
        cx.run_until_parked();
        let draft = cx.update(|_, cx| page.read(cx).draft().value("sidebarHiddenTablePrefixes"));
        assert_eq!(draft, serde_json::json!(["backup", "log_", "t_"]));
        assert!(cx.update(|_, cx| page.read(cx).has_changes(cx)));
        // Apply stores the array.
        click(&mut cx, "settings-apply");
        settle(&page, &mut cx);
        let stored = cx.update(|_, cx| cx.global::<EditorSettingsView>().sidebar_hidden_table_prefixes());
        assert_eq!(stored, vec!["backup", "log_", "t_"]);
        // Reset Defaults empties the draft and the textarea.
        click(&mut cx, "settings-reset-defaults");
        assert_eq!(cx.update(|_, cx| page.read(cx).draft().value("sidebarHiddenTablePrefixes")), serde_json::json!([]));
        assert_eq!(cx.update(|_, cx| page.read(cx).form_input_text(id, cx)).as_deref(), Some(""));
    }

    /// Navigation controls write the draft and nothing else until Apply.
    #[gpui_kit::test]
    fn navigation_controls_edit_the_draft_only(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup_seeded(cx, &dir, size(px(1280.), px(4000.)), |_| {});
        click(&mut cx, "toolbar-settings");
        let page = page(&workspace, &mut cx);
        click(&mut cx, "settings-nav-navigation");
        let draft = |cx: &mut VisualTestContext, key: &'static str| cx.update(|_, cx| page.read(cx).draft().value(key));
        click(&mut cx, "settings-sidebar-activation-double");
        assert_eq!(draft(&mut cx, "sidebarActivation"), serde_json::json!("double"));
        click(&mut cx, "settings-click-table-navigation-target");
        assert_eq!(draft(&mut cx, "clickTableNavigationTarget"), serde_json::json!("ddl"));
        click(&mut cx, "settings-click-table-navigation-target");
        assert_eq!(draft(&mut cx, "clickTableNavigationTarget"), serde_json::json!("data"));
        click(&mut cx, "settings-data-tab-reuse-mode-same-table");
        assert_eq!(draft(&mut cx, "dataTabReuseMode"), serde_json::json!("same-table"));
        click(&mut cx, "settings-sidebar-show-tooltips");
        let tooltips = draft(&mut cx, "sidebarShowTooltips");
        cx.update(|_, cx| {
            let applied = cx.global::<EditorSettingsView>();
            assert_eq!(
                applied.normalized("sidebarActivation"),
                serde_json::json!("single"),
                "Apply writes, the controls do not"
            );
            assert_ne!(applied.normalized("sidebarShowTooltips"), tooltips);
        });
        // The page size is the desktop setting.
        cx.update(|window, cx| {
            page.update(cx, |page, cx| page.type_into_form_input("settings-sidebar-table-page-size", "250", window, cx))
        });
        let desktop = cx.update(|_, cx| page.read(cx).draft().desktop());
        assert_eq!(desktop.sidebar_table_page_size, 250);
        click(&mut cx, "settings-apply");
        settle(&page, &mut cx);
        cx.update(|_, cx| {
            assert_eq!(cx.global::<EditorSettingsView>().normalized("sidebarActivation"), serde_json::json!("double"));
        });
    }

    /// The type-colour scheme dialog edits a buffer; Done writes the schemes and the active id into
    /// the draft, Cancel drops it.
    #[gpui_kit::test]
    fn data_type_color_scheme_dialog_saves_into_draft(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup_seeded(cx, &dir, size(px(1280.), px(4000.)), |_| {});
        click(&mut cx, "toolbar-settings");
        let page = page(&workspace, &mut cx);
        click(&mut cx, "settings-nav-data");
        let draft = |cx: &mut VisualTestContext, key: &'static str| cx.update(|_, cx| page.read(cx).draft().value(key));
        assert_eq!(draft(&mut cx, "activeDataGridTypeColorSchemeId"), serde_json::json!("auto"));
        assert_eq!(draft(&mut cx, "dataGridTypeColorSchemes"), serde_json::json!([]));
        // Cancel keeps the draft clean.
        click(&mut cx, "settings-data-grid-type-color-configure");
        assert!(cx.debug_bounds("settings-type-color-dialog").is_some());
        click(&mut cx, "settings-type-color-create-from-current");
        click(&mut cx, "settings-type-color-cancel");
        assert!(cx.debug_bounds("settings-type-color-dialog").is_none());
        assert!(!cx.update(|_, cx| page.read(cx).has_changes(cx)));
        // Done: a scheme seeded from the built-in palette, active, with a changed integer colour.
        click(&mut cx, "settings-data-grid-type-color-configure");
        click(&mut cx, "settings-type-color-create-from-current");
        click(&mut cx, "settings-type-color-swatch-0");
        click(&mut cx, "settings-type-color-basic-0-#ed1c24");
        click(&mut cx, "settings-type-color-done");
        assert!(cx.debug_bounds("settings-type-color-dialog").is_none());
        let schemes = draft(&mut cx, "dataGridTypeColorSchemes");
        let schemes = schemes.as_array().expect("array");
        assert_eq!(schemes.len(), 1);
        assert_eq!(schemes[0]["name"], "Color scheme 1");
        assert_eq!(schemes[0]["colors"]["integer"], "#ed1c24");
        assert_eq!(schemes[0]["colors"].as_object().unwrap().len(), 9);
        let id = schemes[0]["id"].as_str().unwrap().to_string();
        assert!(id.starts_with("type-colors-"));
        assert_eq!(draft(&mut cx, "activeDataGridTypeColorSchemeId"), serde_json::json!(id));
        assert!(cx.update(|_, cx| page.read(cx).has_changes(cx)));
        // The row names the active scheme.
        cx.update(|_, cx| assert_eq!(page.read(cx).active_type_color_scheme_name(cx), "Color scheme 1"));
        // Reset Defaults keeps saved schemes (`SD:1733-1771`) but goes back to auto.
        click(&mut cx, "settings-reset-defaults");
        assert_eq!(draft(&mut cx, "activeDataGridTypeColorSchemeId"), serde_json::json!("auto"));
        assert_eq!(draft(&mut cx, "dataGridTypeColorSchemes").as_array().map(Vec::len), Some(1));
    }

    /// `tableColumnTemplateFields`: rows are added per database type, edited into the draft, and
    /// removed (the row goes once its last override does).
    #[gpui_kit::test]
    fn column_template_rows_add_remove(cx: &mut TestAppContext) {
        use super::column_templates::Col;
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup_seeded(cx, &dir, size(px(1280.), px(4000.)), |_| {});
        click(&mut cx, "toolbar-settings");
        let page = page(&workspace, &mut cx);
        click(&mut cx, "settings-nav-data");
        let stored =
            |cx: &mut VisualTestContext| cx.update(|_, cx| page.read(cx).draft().value("tableColumnTemplateFields"));
        let rows = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| page.read(cx).data_tab.as_ref().map(|tab| tab.templates.rows.clone()).unwrap_or_default())
        };
        assert_eq!(rows(&mut cx).len(), 0);
        click(&mut cx, "settings-table-column-template-add");
        let first = rows(&mut cx);
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].overrides.len(), 1, "a new row carries an override for the selected type");
        // A row without a name is not stored.
        assert_eq!(stored(&mut cx), serde_json::json!([]));
        let id = first[0].id;
        cx.update(|window, cx| {
            page.update(cx, |page, cx| {
                page.template_text_changed(id, Col::Name, "created_at".into(), window, cx);
                page.template_text_changed(id, Col::Type, "datetime".into(), window, cx);
            })
        });
        let database = cx.update(|_, cx| page.read(cx).data_tab.as_ref().unwrap().templates.database_type);
        assert_eq!(stored(&mut cx), serde_json::json!([format!("created_at | {database}:datetime")]));
        assert!(cx.update(|_, cx| page.read(cx).has_changes(cx)));
        // Another database type shows only rows without overrides for it: the row is hidden there
        // and a new one is added for that type.
        cx.update(|_, cx| {
            page.update(cx, |page, cx| {
                page.data_tab.as_mut().unwrap().templates.database_type = "postgres";
                cx.notify();
            })
        });
        cx.update(|_, cx| page.update(cx, |page, cx| page.add_template_row(cx)));
        assert_eq!(rows(&mut cx).len(), 2);
        cx.run_until_parked();
        assert!(cx
            .debug_bounds(Box::leak(format!("settings-table-column-template-row-{id}").into_boxed_str()))
            .is_none());
        let second = rows(&mut cx)[1].id;
        assert!(cx
            .debug_bounds(Box::leak(format!("settings-table-column-template-row-{second}").into_boxed_str()))
            .is_some());
        // Removing a row's only override for the selected type drops the row; the other type's row stays.
        cx.update(|window, cx| page.update(cx, |page, cx| page.remove_template_row(second, window, cx)));
        assert_eq!(rows(&mut cx).len(), 1);
        cx.update(|_, cx| {
            page.update(cx, |page, cx| {
                page.data_tab.as_mut().unwrap().templates.database_type = database;
                cx.notify();
            })
        });
        cx.update(|window, cx| page.update(cx, |page, cx| page.remove_template_row(id, window, cx)));
        assert_eq!(rows(&mut cx).len(), 0);
        assert_eq!(stored(&mut cx), serde_json::json!([]));
        assert!(!cx.update(|_, cx| page.read(cx).has_changes(cx)));
        // Reset Defaults rebuilds the grid from the draft.
        click(&mut cx, "settings-reset-defaults");
        assert_eq!(rows(&mut cx).len(), 0);
    }

    /// Reset Defaults works on every footer tab and changes the draft only.
    #[gpui_kit::test]
    fn reset_defaults_changes_the_draft_only(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup_seeded(cx, &dir, size(px(1280.), px(800.)), |services| {
            put_editor_settings(services, serde_json::json!({ "appLayout": "separated", "sidebarIndent": 20 }));
        });
        click(&mut cx, "toolbar-settings");
        let page = page(&workspace, &mut cx);
        click(&mut cx, "settings-reset-defaults");
        cx.update(|_, cx| {
            assert_eq!(page.read(cx).app_layout_choice(cx), AppLayout::Classic, "Appearance resets appLayout");
            assert_eq!(cx.global::<EditorSettingsView>().app_layout(), AppLayout::Separated, "not applied");
            assert_eq!(page.read(cx).draft().value("sidebarIndent"), serde_json::json!(20), "not an Appearance key");
        });
        show(&page, SettingsCategory::Navigation, &mut cx);
        click(&mut cx, "settings-reset-defaults");
        cx.update(|_, cx| assert_eq!(page.read(cx).draft().value("sidebarIndent"), serde_json::json!(16)));
    }

    /// Waits for the formatter engine, which answers from its own thread.
    fn settle_engine(
        page: &Entity<SettingsPage>,
        cx: &mut VisualTestContext,
        done: impl Fn(&SettingsPage, &gpui_kit::App) -> bool,
    ) {
        cx.executor().allow_parking();
        for _ in 0..600 {
            cx.run_until_parked();
            if cx.update(|_, cx| done(page.read(cx), cx)) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("the formatter engine never answered");
    }

    fn formatter_value(page: &Entity<SettingsPage>, key: &str, cx: &mut VisualTestContext) -> serde_json::Value {
        cx.update(|_, cx| page.read(cx).formatter_model()[key].clone())
    }

    /// The form and the JSON text edit the same draft value (`SFPanel` `modelValue` watch,
    /// `syncJsonDraft`).
    #[gpui_kit::test]
    fn formatter_tab_form_and_json_stay_in_sync(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup_seeded(cx, &dir, size(px(1280.), px(2400.)), |_| {});
        click(&mut cx, "toolbar-settings");
        let page = page(&workspace, &mut cx);
        click(&mut cx, "settings-nav-formatter");
        assert!(
            cx.debug_bounds("settings-formatter-shortcuts").is_some()
                && cx.debug_bounds("settings-formatter-form").is_some()
        );
        // Form → draft.
        click(&mut cx, "settings-formatter-indent-tabs");
        assert_eq!(formatter_value(&page, "useTabs", &mut cx), serde_json::json!(true));
        click(&mut cx, "settings-formatter-preserve-empty-lines");
        assert_eq!(formatter_value(&page, "preserveEmptyLines", &mut cx), serde_json::json!(true));
        cx.update(|_, cx| {
            assert_eq!(cx.global::<EditorSettingsView>().normalized("sqlFormatter")["useTabs"], false, "Apply writes")
        });
        // Draft → JSON text.
        click(&mut cx, "settings-formatter-mode-json");
        settle_engine(&page, &mut cx, |page, cx| {
            page.formatter_tab.as_ref().is_some_and(|tab| tab.json_text(cx).contains("\"useTabs\": true"))
        });
        // JSON text → draft (typing syncs a valid config at once).
        let text = cx.update(|_, cx| page.read(cx).formatter_tab.as_ref().unwrap().json_text(cx));
        let edited = text.replace("\"tabWidth\": 2", "\"tabWidth\": 4");
        assert_ne!(text, edited);
        cx.update(|window, cx| page.update(cx, |page, cx| page.type_into_json(&edited, window, cx)));
        settle_engine(&page, &mut cx, |page, _| page.formatter_model()["tabWidth"] == serde_json::json!(4));
        cx.update(|_, cx| assert!(page.read(cx).formatter_tab.as_ref().unwrap().json_message.is_empty()));
        // And back to the form: the select shows the new width.
        click(&mut cx, "settings-formatter-mode-form");
        assert_eq!(cx.update(|_, cx| page.read(cx).formatter_mode()), formatter::FormatterMode::Form);
        assert_eq!(cx.update(|_, cx| page.read(cx).formatter_settings().tab_width), 4);
        // Reset Defaults is the defaults, valid.
        click(&mut cx, "settings-reset-defaults");
        assert_eq!(
            cx.update(|_, cx| page.read(cx).formatter_settings()),
            crate::sql_format::SqlFormatterSettings::default()
        );
        assert!(!cx.update(|_, cx| page.read(cx).draft().blocks_apply(SettingsCategory::Formatter)));
    }

    /// Invalid JSON shows Vue's message and blocks Apply on this tab only.
    #[gpui_kit::test]
    fn invalid_json_blocks_apply_with_vue_message(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup_seeded(cx, &dir, size(px(1280.), px(2400.)), |_| {});
        click(&mut cx, "toolbar-settings");
        let page = page(&workspace, &mut cx);
        click(&mut cx, "settings-nav-formatter");
        click(&mut cx, "settings-formatter-mode-json");
        settle_engine(&page, &mut cx, |page, cx| {
            page.formatter_tab.as_ref().is_some_and(|tab| !tab.json_text(cx).is_empty())
        });
        cx.update(|window, cx| page.update(cx, |page, cx| page.type_into_json("{oops", window, cx)));
        settle_engine(&page, &mut cx, |page, _| {
            page.formatter_tab.as_ref().is_some_and(|tab| !tab.json_message.is_empty())
        });
        cx.update(|_, cx| {
            let page = page.read(cx);
            assert_eq!(page.formatter_tab.as_ref().unwrap().json_message, "Invalid JSON.");
            assert!(page.draft().blockers().contains(&crate::settings::draft::ApplyBlocker::InvalidFormatterConfig));
            assert!(page.draft().blocks_apply(SettingsCategory::Formatter));
            assert!(!page.can_apply(), "Apply is disabled");
            // Another tab is not blocked (`hasBlockingFormatterConfig` needs the formatter tab).
            assert!(!page.draft().blocks_apply(SettingsCategory::Editor));
        });
        // A wrong version reads as Vue's other message.
        cx.update(|window, cx| {
            page.update(cx, |page, cx| {
                page.type_into_json("{\"version\":2,\"formatter\":\"sql-formatter\",\"options\":{}}", window, cx)
            })
        });
        settle_engine(&page, &mut cx, |page, _| {
            page.formatter_tab.as_ref().is_some_and(|tab| tab.json_message == "Unsupported config version.")
        });
        // A valid config clears message and blocker.
        cx.update(|window, cx| {
            page.update(cx, |page, cx| {
                page.type_into_json(
                    "{\"version\":1,\"formatter\":\"sql-formatter\",\"options\":{\"tabWidth\":4}}",
                    window,
                    cx,
                )
            })
        });
        settle_engine(&page, &mut cx, |page, _| {
            page.formatter_tab.as_ref().is_some_and(|tab| tab.json_message.is_empty())
        });
        cx.update(|_, cx| {
            let page = page.read(cx);
            assert!(!page.draft().blocks_apply(SettingsCategory::Formatter));
            assert_eq!(page.formatter_settings().tab_width, 4);
        });
    }

    /// Export writes `serializeSqlFormatterConfig`; Import reads it back (and shows Vue's message
    /// for a bad file).
    #[gpui_kit::test]
    fn import_export_round_trip(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup_seeded(cx, &dir, size(px(1280.), px(2400.)), |_| {});
        click(&mut cx, "toolbar-settings");
        let page = page(&workspace, &mut cx);
        click(&mut cx, "settings-nav-formatter");
        cx.update(|_, cx| {
            page.update(cx, |page, cx| {
                page.set_formatter_option("tabWidth", serde_json::json!(4), cx);
                page.set_formatter_option("keywordCase", serde_json::json!("lower"), cx);
            })
        });
        let file = dir.path().join(formatter::EXPORT_FILE_NAME);
        let expected = cx.update(|_, cx| {
            let model = page.read(cx).formatter_model();
            futures::executor::block_on(crate::sql_format::SqlFormatEngine::global().serialize_config(model)).unwrap()
        });
        cx.update(|_, cx| page.update(cx, |page, cx| page.export_to_path(file.clone(), cx)));
        for _ in 0..600 {
            cx.run_until_parked();
            if std::fs::read_to_string(&file).is_ok_and(|text| text == expected) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(std::fs::read_to_string(&file).unwrap(), expected);
        // Restore defaults, then import the file.
        click(&mut cx, "settings-formatter-restore");
        assert_eq!(formatter_value(&page, "tabWidth", &mut cx), serde_json::json!(2));
        cx.update(|window, cx| page.update(cx, |page, cx| page.import_from_path(file.clone(), window, cx)));
        settle_engine(&page, &mut cx, |page, _| page.formatter_model()["tabWidth"] == serde_json::json!(4));
        assert_eq!(formatter_value(&page, "keywordCase", &mut cx), serde_json::json!("lower"));
        cx.update(|_, cx| assert!(page.read(cx).formatter_tab.as_ref().unwrap().import_error.is_empty()));
        // A file that is not a config shows Vue's message in the import error line.
        let bad = dir.path().join("bad.json");
        std::fs::write(&bad, "[1]").unwrap();
        cx.update(|window, cx| page.update(cx, |page, cx| page.import_from_path(bad.clone(), window, cx)));
        settle_engine(&page, &mut cx, |page, _| {
            page.formatter_tab.as_ref().is_some_and(|tab| !tab.import_error.is_empty())
        });
        cx.update(|_, cx| {
            assert_eq!(page.read(cx).formatter_tab.as_ref().unwrap().import_error, "Config must be a JSON object.");
            assert_eq!(page.read(cx).formatter_model()["tabWidth"], 4, "a bad file changes nothing");
        });
    }

    /// The Formatter tab's 22 shortcut rows edit the Shortcuts tab's draft (Ruling R11).
    #[gpui_kit::test]
    fn formatter_shortcut_rows_share_shortcut_draft(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup_seeded(cx, &dir, size(px(1280.), px(4000.)), |_| {});
        click(&mut cx, "toolbar-settings");
        let page = page(&workspace, &mut cx);
        click(&mut cx, "settings-nav-formatter");
        for id in formatter::FORMATTER_EDITOR_SHORTCUT_IDS {
            let selector: &'static str = Box::leak(format!("settings-shortcut-row-{id}").into_boxed_str());
            assert!(cx.debug_bounds(selector).is_some(), "{selector}");
        }
        assert_eq!(
            formatter::FORMATTER_EDITOR_SHORTCUT_IDS
                .iter()
                .filter(|id| cx
                    .debug_bounds(Box::leak(format!("settings-shortcut-row-{id}").into_boxed_str()))
                    .is_some())
                .count(),
            22
        );
        let shortcut = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| page.read(cx).draft().value("shortcuts")["formatSql"].as_str().unwrap_or("?").to_string())
        };
        assert!(!shortcut(&mut cx).is_empty());
        click(&mut cx, "settings-shortcut-clear-formatSql");
        assert_eq!(shortcut(&mut cx), "");
        // The Shortcuts tab shows the same draft: no clear button on an empty shortcut.
        click(&mut cx, "settings-nav-shortcuts");
        assert!(cx.debug_bounds("settings-shortcut-clear-formatSql").is_none());
        assert!(cx.debug_bounds("settings-shortcut-record-formatSql").is_some());
        // Reset on the Shortcuts tab brings it back on the Formatter tab too.
        click(&mut cx, "settings-shortcut-reset-formatSql");
        click(&mut cx, "settings-nav-formatter");
        assert!(cx.debug_bounds("settings-shortcut-clear-formatSql").is_some());
        // The Formatter tab's Reset Defaults leaves the shortcuts alone (`resetDefaultsForTab`).
        click(&mut cx, "settings-shortcut-clear-formatSql");
        click(&mut cx, "settings-reset-defaults");
        assert_eq!(shortcut(&mut cx), "");
    }

    #[test]
    fn unbuilt_settings_are_listed_in_parity_gaps() {
        let gaps = std::fs::read_to_string(format!("{CRATE}/../../docs/gpui/parity-gaps.md")).unwrap();
        let section = gaps.split("## Settings page").nth(1).expect("Settings page section");
        let missing: Vec<&&str> = UNBUILT_SETTINGS.iter().filter(|id| !section.contains(&format!("`{id}`"))).collect();
        assert!(missing.is_empty(), "UNBUILT_SETTINGS missing from parity-gaps.md: {missing:?}");
        for category in SETTINGS_NAV.iter().filter(|c| !c.built()) {
            assert!(UNBUILT_SETTINGS.contains(&category.nav_id()), "{} not listed", category.nav_id());
        }
    }
}
