//! Live key routing of the shortcut registry (`crate::shortcuts`).
//!
//! Keys come from `EditorSettings.shortcuts` (`EditorSettingsView::shortcut`: the user's binding,
//! else the `shortcutRegistry.ts` default for this platform) and [`rebind`] replaces them in the
//! keymap whenever the settings change (startup, every Apply, the SQL shortcuts saving at once).
//!
//! Scopes:
//! - **global** ids (`App.vue` `handleKeydown`) are bound with no key context. Their handlers are
//!   app-level, so they work with nothing focused, like Vue's `window` listener. `saveSql` is an
//!   editor-scope id that `App.vue` handles at window level, so it is bound here too.
//! - **editor** ids are bound in [`EDITOR_CONTEXT`] (the focused `SqlEditor`), after the global
//!   ones, so `Mod+F` (find), `Mod+R` (replace) and `Mod+D` (duplicate line) shadow the global and
//!   grid meanings only while the editor has focus. gpui-base's own `Input` keys stay, as
//!   CodeMirror's `defaultKeymap` / `searchKeymap` stay in Vue (`QueryEditor.vue:5804-5806`): a
//!   rebound undo still undoes on `Mod+Z` there too. Where a global id shares a key with one of
//!   those `Input` keys, the `Input` key is copied into the editor context after the globals, so
//!   the editor's key wins there (CodeMirror prevents the event, `App.vue:3076`). The user SQL
//!   shortcuts are bound in the same context.
//! - **grid**, **sidebar** and **search** ids are matched by the grid's and the tree's own
//!   `on_key_down` (`matches_shortcut` against the live settings, as `DataGrid.vue` /
//!   `ConnectionTree.vue` do), so they need no keymap entry. `openDataInNewTab` is read by the
//!   tree's click handler. `cancelSearch` is never read from the settings by Vue
//!   (`isCancelSearchShortcut(event)` always uses the default `Escape`).
//!
//! Where two bindings share a key, the one `handleKeydown` tests first is bound last and wins.

use std::any::{Any, TypeId};
use std::collections::HashSet;
use std::rc::Rc;

use gpui_kit::{
    actions, Action, AnyWindowHandle, App, Context, Global, KeyBinding, KeyBindingContextPredicate, WeakEntity, Window,
};

use super::editor_group::TabContent;
use super::Workspace;
use crate::settings::editor::{EditorSettingsView, Platform};
use crate::shortcuts::actions::{FocusSearch, GoToColumn, QuickOpen, RunSqlShortcut, ToggleResultsPane, ToggleZenMode};
use crate::shortcuts::registry::{definitions, ShortcutScope};
use crate::shortcuts::sql_shortcuts::enabled_sql_shortcuts;
use crate::tabs::model::CloseKind;

/// The key context of the editor-scope bindings: gpui-component's `Input` inside a `SqlEditor`.
pub const EDITOR_CONTEXT: &str = "SqlEditor > Input";

actions!(
    workspace,
    [
        ToggleSidebar,
        OpenSettings,
        CloseTab,
        CloseOtherTabs,
        PreviousTab,
        NextTab,
        NewQuery,
        RefreshData,
        TabHistoryBack,
        TabHistoryForward,
        TabSwitcher,
        TabSwitcherBack,
        SaveSql
    ]
);

/// `switchToTabN`: activates the n-th regular tab (1-based, `Mod+1`..`Mod+9`).
#[derive(Clone, PartialEq, Debug, gpui_kit::Action)]
#[action(namespace = workspace, no_json)]
pub struct SwitchToTab(pub usize);

/// `parseShortcutParts` (`lib/editor/shortcutDisplay.ts`).
fn parse_shortcut_parts(shortcut: &str) -> Vec<&str> {
    if let Some(prefix) = shortcut.strip_suffix("++") {
        let mut parts: Vec<&str> = prefix.split('+').filter(|part| !part.is_empty()).collect();
        parts.push("Plus");
        return parts;
    }
    shortcut.split('+').filter(|part| !part.is_empty()).collect()
}

/// A shortcut key name (`KeyboardEvent.key`, single characters as recorded)
/// as a GPUI key.
fn key_name(key: &str) -> Option<String> {
    let mut chars = key.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        return Some(c.to_lowercase().collect());
    }
    let named = match key {
        "Plus" => "+",
        "Space" => "space",
        "Enter" => "enter",
        "Tab" => "tab",
        "Escape" | "Esc" => "escape",
        "Backspace" => "backspace",
        "Delete" => "delete",
        "Insert" => "insert",
        "Home" => "home",
        "End" => "end",
        "PageUp" => "pageup",
        "PageDown" => "pagedown",
        "ArrowUp" => "up",
        "ArrowDown" => "down",
        "ArrowLeft" => "left",
        "ArrowRight" => "right",
        _ if key.len() <= 3 && key.starts_with('F') && key[1..].parse::<u8>().is_ok_and(|n| (1..=24).contains(&n)) => {
            return Some(key.to_lowercase());
        }
        _ => return None,
    };
    Some(named.to_string())
}

/// The US-layout character of Shift + `key`. Shortcuts store the unshifted
/// key (`eventToShortcut`); GPUI's macOS keystroke for such a press is the
/// shifted character without `shift` (Shift+Cmd+[ is `cmd-{`).
fn shifted(key: &str) -> Option<&'static str> {
    const PAIRS: [(&str, &str); 21] = [
        ("`", "~"),
        ("1", "!"),
        ("2", "@"),
        ("3", "#"),
        ("4", "$"),
        ("5", "%"),
        ("6", "^"),
        ("7", "&"),
        ("8", "*"),
        ("9", "("),
        ("0", ")"),
        ("-", "_"),
        ("=", "+"),
        ("[", "{"),
        ("]", "}"),
        ("\\", "|"),
        (";", ":"),
        ("'", "\""),
        (",", "<"),
        (".", ">"),
        ("/", "?"),
    ];
    PAIRS.iter().find(|(base, _)| *base == key).map(|(_, shifted)| *shifted)
}

/// A Vue shortcut string (`Shift+Mod+[`) as a GPUI keystroke source
/// (`cmd-{`). `Mod` is Cmd on macOS and Ctrl elsewhere (`matchesShortcut`).
/// `None` when unbound ("") or not expressible as one GPUI keystroke.
pub fn keystroke_source(shortcut: &str, platform: Platform) -> Option<String> {
    let parts = parse_shortcut_parts(shortcut.trim());
    let (key, modifiers) = parts.split_last()?;
    let mac = platform == Platform::Mac;
    let (mut ctrl, mut alt, mut shift, mut cmd) = (false, false, false, false);
    for modifier in modifiers {
        match *modifier {
            "Mod" if mac => cmd = true,
            "Mod" => ctrl = true,
            "Meta" | "Cmd" => cmd = true,
            "Ctrl" | "Control" => ctrl = true,
            "Alt" => alt = true,
            "Shift" => shift = true,
            _ => return None,
        }
    }
    let mut key = key_name(key)?;
    if shift && mac {
        if let Some(shifted) = shifted(&key) {
            key = shifted.to_string();
            shift = false;
        }
    }
    let mut source = String::new();
    for (on, prefix) in [(ctrl, "ctrl-"), (alt, "alt-"), (cmd, if mac { "cmd-" } else { "super-" }), (shift, "shift-")]
    {
        if on {
            source.push_str(prefix);
        }
    }
    source.push_str(&key);
    Some(source)
}

/// The global-scope ids bound with no key context, in the order `handleKeydown` tests them
/// (`App.vue:3083-3253`). `saveSql` is an editor-scope id that `App.vue` handles here.
fn global_ids() -> Vec<String> {
    let mut ids: Vec<String> = [
        // `goToColumn` is tested before everything (`App.vue:3080-3087`), so a data tab takes it even
        // when the focus is in a sibling input. A grid-scope id handled here, like `saveSql`.
        "goToColumn",
        // The switcher first (`App.vue:3089`); the Shift variant reverses it.
        "tabSwitcher",
        BACK_SUFFIX_ID,
        "openSettings",
        "quickOpen",
        "toggleAiPanel",
        "focusSearch",
        "refreshData",
        "toggleResultsPane",
        "newQuery",
        "toggleSidebar",
        "toggleZenMode",
    ]
    .map(String::from)
    .to_vec();
    ids.extend((1..=9).map(|n| format!("switchToTab{n}")));
    ids.extend(
        [
            "navigateTabHistoryBack",
            "navigateTabHistoryForward",
            "switchToPreviousTab",
            "switchToNextTab",
            "closeOtherTabs",
            "closeTab",
            "saveSql",
            "zoomInUi",
            "zoomOutUi",
            "resetUiZoom",
        ]
        .map(String::from),
    );
    ids
}

/// The pseudo id of the switcher's reverse binding: `tabSwitcher` with Shift added.
const BACK_SUFFIX_ID: &str = "tabSwitcher:back";

/// The pseudo id of the numpad zoom alias (`isZoomInShortcut`: Mod / Ctrl + `NumpadAdd`).
const ZOOM_IN_ALIAS_ID: &str = "zoomInUi:numpad";

/// `tabSwitcherDirectionFromShortcut`: the reverse press is the configured combo plus Shift, so a
/// combo that already uses Shift has none.
fn backward_shortcut(shortcut: &str) -> Option<String> {
    let parts = parse_shortcut_parts(shortcut.trim());
    let (_, modifiers) = parts.split_last()?;
    if modifiers.contains(&"Shift") {
        return None;
    }
    Some(format!("Shift+{}", shortcut.trim()))
}

fn action_of(id: &str) -> Option<Box<dyn Action>> {
    match id {
        BACK_SUFFIX_ID => Some(Box::new(TabSwitcherBack)),
        _ => crate::shortcuts::action_for(id),
    }
}

/// One binding of the registry.
pub struct ResolvedBinding {
    /// Registry id (or a pseudo id: the switcher's reverse, the zoom alias, `sql:<id>`).
    pub id: String,
    pub source: String,
    pub action: Box<dyn Action>,
    pub context: Option<&'static str>,
}

/// Every binding for `settings`, in keymap order: the numpad zoom alias first, then the
/// global ids (in the reverse of `handleKeydown`'s order, so where two share a key the one Vue
/// tests first is bound last and wins), then the editor ids and the user SQL shortcuts.
pub fn resolved(settings: &EditorSettingsView) -> Vec<ResolvedBinding> {
    let platform = settings.platform();
    let mut out = Vec::new();
    let shortcut_of = |id: &str| -> Option<String> {
        if id == BACK_SUFFIX_ID {
            backward_shortcut(&settings.shortcut("tabSwitcher")?)
        } else {
            settings.shortcut(id)
        }
    };
    let editor_ids: Vec<&'static str> = definitions()
        .iter()
        .filter(|def| def.scope == ShortcutScope::Editor && def.id != "saveSql")
        .map(|def| def.id)
        .collect();

    // The numpad zoom alias, below the configured zoom keys.
    let mod_prefixes: [&str; 2] = if platform == Platform::Mac { ["cmd-", "ctrl-"] } else { ["ctrl-", "super-"] };
    for prefix in mod_prefixes {
        out.push(ResolvedBinding {
            id: ZOOM_IN_ALIAS_ID.to_string(),
            source: format!("{prefix}+"),
            action: Box::new(crate::shortcuts::actions::ZoomInUi),
            context: None,
        });
    }

    for id in global_ids().iter().rev() {
        let (Some(shortcut), Some(action)) = (shortcut_of(id), action_of(id)) else { continue };
        let Some(source) = keystroke_source(&shortcut, platform) else { continue };
        out.push(ResolvedBinding { id: id.clone(), source, action, context: None });
    }

    for id in editor_ids.iter().rev() {
        let (Some(shortcut), Some(action)) = (shortcut_of(id), action_of(id)) else { continue };
        let Some(source) = keystroke_source(&shortcut, platform) else { continue };
        out.push(ResolvedBinding { id: (*id).to_string(), source, action, context: Some(EDITOR_CONTEXT) });
    }

    // `sqlShortcutBindings` (`QueryEditor.vue:2249-2258`): enabled and bound user SQL shortcuts.
    for item in enabled_sql_shortcuts(&settings.sql_shortcuts()).into_iter().rev() {
        let Some(source) = keystroke_source(item.shortcut.trim(), platform) else { continue };
        out.push(ResolvedBinding {
            id: format!("sql:{}", item.id),
            source,
            action: Box::new(RunSqlShortcut(item.id.clone())),
            context: Some(EDITOR_CONTEXT),
        });
    }
    out
}

/// A shortcut GPUI cannot parse is skipped.
fn load(resolved: Vec<ResolvedBinding>, cx: &App) -> Vec<KeyBinding> {
    let editor = KeyBindingContextPredicate::parse(EDITOR_CONTEXT).ok().map(Rc::new);
    resolved
        .into_iter()
        .filter_map(|binding| {
            let predicate = match binding.context {
                Some(_) => Some(editor.clone()?),
                None => None,
            };
            KeyBinding::load(&binding.source, binding.action, predicate, false, None, cx).ok()
        })
        .collect()
}

/// The key bindings for `settings`.
pub fn bindings(settings: &EditorSettingsView, cx: &App) -> Vec<KeyBinding> {
    load(resolved(settings), cx)
}

/// The action types this module binds.
fn registry_action_types() -> &'static HashSet<TypeId> {
    static TYPES: std::sync::OnceLock<HashSet<TypeId>> = std::sync::OnceLock::new();
    TYPES.get_or_init(|| {
        let mut types: HashSet<TypeId> = definitions()
            .iter()
            .filter_map(|def| crate::shortcuts::action_for(def.id))
            .map(|action| action.as_any().type_id())
            .collect();
        types.insert(TypeId::of::<TabSwitcherBack>());
        types.insert(TypeId::of::<RunSqlShortcut>());
        types
    })
}

/// A binding [`rebind`] owns: a registry action with no context or in [`EDITOR_CONTEXT`].
/// gpui-base's own bindings of the same actions live in the `Input` context and are kept.
fn is_registry_binding(binding: &KeyBinding, editor: &KeyBindingContextPredicate) -> bool {
    let any: &dyn Any = binding.action().as_any();
    let own_context = binding.predicate().is_none_or(|p| *p == *editor);
    own_context && registry_action_types().contains(&any.type_id())
}

/// The keystroke sources last bound (skips rebinding when unchanged).
struct BoundShortcuts(Vec<String>);

impl Global for BoundShortcuts {}

/// `workspace::shortcuts::rebind`: replaces the registry's bindings in the keymap with the ones
/// for the current `EditorSettingsView` (the defaults until it exists), appended after every
/// other binding. Called at startup, and again whenever the settings change (Apply with
/// `ApplyEffects::rebind_shortcuts`, the SQL shortcuts saving at once).
pub fn rebind(cx: &mut App) {
    let defaults;
    let settings = match cx.try_global::<EditorSettingsView>() {
        Some(settings) => settings,
        None => {
            defaults = EditorSettingsView::defaults();
            &defaults
        }
    };
    let resolved = resolved(settings);
    let signature: Vec<String> =
        resolved.iter().map(|b| format!("{}={}@{}", b.id, b.source, b.context.unwrap_or(""))).collect();
    if cx.try_global::<BoundShortcuts>().is_some_and(|bound| bound.0 == signature) {
        return;
    }
    let new = load(resolved, cx);
    let (Ok(editor), Ok(input)) =
        (KeyBindingContextPredicate::parse(EDITOR_CONTEXT), KeyBindingContextPredicate::parse("Input"))
    else {
        return;
    };
    let editor_predicate = Rc::new(editor.clone());
    let os = cx.platform_info().os;
    let previous_copies = cx.try_global::<EditorKeyCopies>().map(|copies| copies.0.clone()).unwrap_or_default();
    let (globals, scoped): (Vec<KeyBinding>, Vec<KeyBinding>) =
        new.into_iter().partition(|binding| binding.predicate().is_none());
    let keymap = cx.key_bindings();
    let copies = {
        let mut keymap = keymap.borrow_mut();
        let kept: Vec<KeyBinding> = keymap
            .bindings()
            .filter(|binding| !is_registry_binding(binding, &editor) && !is_copy(binding, &previous_copies))
            .cloned()
            .collect();
        // The editor's own key beats a global bound to the same key: CodeMirror handles it and
        // `handleKeydown` returns on `e.defaultPrevented` (`App.vue:3076`). gpui-base's `Input`
        // keys are copied into `SqlEditor > Input`, after the globals, for every global key they
        // share; plain inputs keep Vue's order (the global wins, native editing does not prevent).
        let copies: Vec<KeyBinding> = kept
            .iter()
            .filter(|binding| binding.predicate().is_some_and(|p| *p == input))
            .filter(|binding| globals.iter().any(|global| global.keystrokes() == binding.keystrokes()))
            .filter_map(|binding| {
                let source: Vec<String> = binding.keystrokes().iter().map(|k| k.unparse(os)).collect();
                KeyBinding::load(
                    &source.join(" "),
                    binding.action().boxed_clone(),
                    Some(editor_predicate.clone()),
                    false,
                    None,
                    cx,
                )
                .ok()
            })
            .collect();
        keymap.clear();
        keymap.add_bindings(kept);
        keymap.add_bindings(globals);
        keymap.add_bindings(copies.clone());
        // `createQueryEditorSearchKeymap`'s fixed `Mod-h` (replace) next to the registry
        // (`queryEditorSearchKeymap.ts:20`); `editor::init` binds it, and the registry filter above
        // would drop it (its action is the `replace` id's). On macOS `Cmd-H` hides the app.
        #[cfg(not(target_os = "macos"))]
        keymap.add_bindings([KeyBinding::new("ctrl-h", gpui_kit::component::input::Replace, Some(EDITOR_CONTEXT))]);
        keymap.add_bindings(scoped);
        copies
    };
    cx.set_global(BoundShortcuts(signature));
    cx.set_global(EditorKeyCopies(copies));
    cx.refresh_windows();
}

/// The `Input` keys [`rebind`] copied into the editor context last time (removed on the next).
struct EditorKeyCopies(Vec<KeyBinding>);

impl Global for EditorKeyCopies {}

fn is_copy(binding: &KeyBinding, copies: &[KeyBinding]) -> bool {
    copies.iter().any(|copy| {
        copy.keystrokes() == binding.keystrokes()
            && copy.predicate() == binding.predicate()
            && copy.action().partial_eq(binding.action())
    })
}

/// The workspace the shortcuts act on (the one window's).
pub(super) struct CurrentWorkspace(pub(super) WeakEntity<Workspace>, pub(super) AnyWindowHandle);

impl Global for CurrentWorkspace {}

pub(super) fn register(workspace: WeakEntity<Workspace>, window: AnyWindowHandle, cx: &mut App) {
    cx.set_global(CurrentWorkspace(workspace, window));
}

/// [`on_workspace`] for a handler that needs the window (a new tab builds an editor). The action
/// may be dispatched while the window is being updated (a keystroke), so the handler runs deferred.
fn on_workspace_in_window<A: Action>(
    cx: &mut App,
    handler: fn(&A, &mut Workspace, &mut Window, &mut Context<Workspace>),
) {
    cx.on_action(move |action: &A, cx| {
        let Some((workspace, window)) =
            cx.try_global::<CurrentWorkspace>().and_then(|current| Some((current.0.upgrade()?, current.1)))
        else {
            return;
        };
        let action = action.boxed_clone();
        cx.defer(move |cx| {
            let Some(action) = action.as_any().downcast_ref::<A>() else { return };
            let _ = window.update(cx, |_, window, cx| {
                workspace.update(cx, |workspace, cx| handler(action, workspace, window, cx))
            });
        });
    });
}

fn on_workspace<A: Action>(cx: &mut App, handler: fn(&A, &mut Workspace, &mut Context<Workspace>)) {
    cx.on_action(move |action: &A, cx| {
        let Some(workspace) = cx.try_global::<CurrentWorkspace>().and_then(|current| current.0.upgrade()) else {
            return;
        };
        workspace.update(cx, |workspace, cx| handler(action, workspace, cx));
    });
}

/// [`on_workspace`] for a handler that may decline the key: when it returns false, or there is no
/// workspace, the key goes on to whatever GPUI did with it before (`e.preventDefault()` is only
/// called when Vue's handler took it, `App.vue:3133`, `:3150`).
fn on_workspace_or_propagate<A: Action>(
    cx: &mut App,
    handler: fn(&A, &mut Workspace, &mut Context<Workspace>) -> bool,
) {
    cx.on_action(move |action: &A, cx| {
        let taken = cx
            .try_global::<CurrentWorkspace>()
            .and_then(|current| current.0.upgrade())
            .is_some_and(|workspace| workspace.update(cx, |workspace, cx| handler(action, workspace, cx)));
        if !taken {
            cx.propagate();
        }
    });
}

/// Registers the handlers and binds the keys; rebinds on settings changes.
pub fn init(cx: &mut App) {
    on_workspace(cx, |_: &ToggleSidebar, workspace, cx| {
        let open = workspace.sidebar_open(cx);
        workspace.set_sidebar_open(!open, cx);
    });
    // `quickOpen` (`App.vue:3105-3109`): the dialog opens whatever has the focus.
    on_workspace_in_window(cx, |_: &QuickOpen, workspace, window, cx| workspace.open_quick_open(window, cx));
    // `goToColumn` (`App.vue:3080-3087` -> `ContentArea.openGoToColumn`, data tab only): the popover
    // of the data tab in front opens whatever has the focus; any other tab, or a result without
    // columns, leaves the key alone.
    cx.on_action(|_: &GoToColumn, cx| {
        let Some((workspace, window)) =
            cx.try_global::<CurrentWorkspace>().and_then(|current| Some((current.0.upgrade()?, current.1)))
        else {
            cx.propagate();
            return;
        };
        let grid = match workspace.read(cx).active_content(cx) {
            Some(TabContent::Data(surface)) => surface.read(cx).grid().cloned(),
            _ => None,
        };
        let Some(grid) = grid.filter(|grid| !grid.read(cx).result().columns.is_empty()) else {
            cx.propagate();
            return;
        };
        cx.defer(move |cx| {
            let _ = window.update(cx, |_, window, cx| {
                grid.update(cx, |grid, cx| grid.open_go_to_column(window, cx));
            });
        });
    });
    // `toggleZenMode` (`App.vue:3150-3155`): only a tab that supports zen mode takes the key.
    on_workspace_or_propagate(cx, |_: &ToggleZenMode, workspace, cx| workspace.toggle_zen_mode(cx));
    // `toggleResultsPane` (`App.vue:3133`): the query tab in front toggles its result pane when it
    // has output; any other tab, or no output, leaves the key alone.
    on_workspace_or_propagate(cx, |_: &ToggleResultsPane, workspace, cx| workspace.toggle_results_pane(cx));
    on_workspace(cx, |_: &OpenSettings, workspace, cx| workspace.open_settings(cx));
    on_workspace_in_window(cx, |_: &CloseTab, workspace, window, cx| workspace.close_active_tab(window, cx));
    on_workspace_in_window(cx, |_: &CloseOtherTabs, workspace, window, cx| workspace.close_other_tabs(window, cx));
    on_workspace(cx, |_: &PreviousTab, workspace, cx| workspace.activate_adjacent_tab(-1, cx));
    on_workspace(cx, |_: &NextTab, workspace, cx| workspace.activate_adjacent_tab(1, cx));
    on_workspace(cx, |action: &SwitchToTab, workspace, cx| workspace.activate_regular_tab(action.0, cx));
    // `navigateTabHistoryBack` / `Forward` (`App.vue:3163`): `tabNavigationHistory.ts`.
    on_workspace(cx, |_: &TabHistoryBack, workspace, cx| {
        workspace.navigate_tab_history(-1, cx);
    });
    on_workspace(cx, |_: &TabHistoryForward, workspace, cx| {
        workspace.navigate_tab_history(1, cx);
    });
    // `tabSwitcher` (`App.vue:3089-3095`); while the overlay is open its own keys are consumed first
    // (`tab_switcher::init`).
    on_workspace(cx, |_: &TabSwitcher, workspace, cx| {
        workspace.open_tab_switcher(1, cx);
    });
    on_workspace(cx, |_: &TabSwitcherBack, workspace, cx| {
        workspace.open_tab_switcher(-1, cx);
    });
    super::tab_switcher::init(cx);
    // `newQuery` (`Mod+T`): nothing happens without connections (`resolveNewQueryTarget` is null).
    on_workspace_in_window(cx, |_: &NewQuery, workspace, window, cx| workspace.new_query(window, cx));
    // `refreshData` (`F5`, `App.vue:3130` -> `ContentArea.refreshData`): a data tab refreshes; the
    // other tab kinds keep their P2.5 gap ("no global F5").
    on_workspace(cx, |_: &RefreshData, workspace, cx| {
        if let Some(TabContent::Data(surface)) = workspace.active_content(cx) {
            surface.update(cx, |surface, cx| surface.refresh_data(cx));
        }
    });
    // `saveSql` (`App.vue:3198-3207`): a query tab in front, and not while the save dialog is open; a
    // structure tab in front applies its changes (R4, `TSE:3859`).
    on_workspace_in_window(cx, |_: &SaveSql, workspace, window, cx| workspace.save_active_sql(window, cx));
    // `focusSearch` (`App.vue:3117-3126`): `contentArea.focusSearch(target) || sidebar.focusSearch()`.
    // The grid's search is its own `on_key_down` (`DataGrid.vue:8809`), which a handled action
    // would pre-empt, so the key propagates; the sidebar's search takes it when the focus is in
    // neither a grid nor an editor afterwards. A structure tab in front asks its editor first
    // (`CA:961`, R4).
    cx.on_action(|_: &FocusSearch, cx| {
        cx.propagate();
        let Some((workspace, window)) =
            cx.try_global::<CurrentWorkspace>().and_then(|current| Some((current.0.upgrade()?, current.1)))
        else {
            return;
        };
        cx.defer(move |cx| {
            let _ = window.update(cx, |_, window, cx| {
                if let Some(editor) = workspace.read(cx).active_structure_editor(cx) {
                    if editor.update(cx, |editor, cx| editor.focus_search(window, cx)) {
                        return;
                    }
                }
                // A `redis` tab: the detail pane's find, then the key search (`CA:955`, `RKB:2748-2751`).
                if let Some(super::editor_group::TabContent::RedisBrowser(browser)) =
                    workspace.read(cx).active_content(cx)
                {
                    if browser.update(cx, |browser, cx| browser.focus_search(window, cx)) {
                        return;
                    }
                }
                let inside = window.context_stack().iter().any(|c| c.contains("DataGrid") || c.contains("SqlEditor"));
                if inside || !workspace.read(cx).sidebar_visible(cx) {
                    return;
                }
                let tree = workspace.read(cx).sidebar_tree().clone();
                tree.update(cx, |tree, cx| tree.focus_search(window, cx));
            });
        });
    });
    // `editor::init` already bound the registry once, before `app_menu::init` bound the menu's `cmd-w`
    // (Close Window): bind again so `Mod+W` stays after it and wins ("closes a tab, not the window").
    if cx.has_global::<BoundShortcuts>() {
        cx.remove_global::<BoundShortcuts>();
    }
    rebind(cx);
    cx.observe_global::<EditorSettingsView>(rebind).detach();
}

impl Workspace {
    /// R4: plain Mod+S, Mod+F, Mod+N, Shift+Enter, Mod+D and Mod+Delete go to the structure editor in
    /// front, which Vue listens for on `window` (`TSE:3871-3877`). True when the editor took the key.
    pub(super) fn forward_structure_shortcut(
        &mut self,
        keystroke: &gpui_kit::Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        // A modal dialog or prompt over the tab keeps its keys (its Mod+S saves, its Mod+F searches):
        // in Vue the dialog's own handler runs first and `defaultPrevented` stops the editor's window
        // listener (`TSE:3830`). Checked for every overlay, not per dialog (review B2).
        let modal = crate::connection_dialog::overlay::host(window, cx).is_some_and(|host| {
            let host = host.read(cx);
            host.dialog().is_some() || host.prompt().is_some()
        });
        if modal {
            return false;
        }
        let Some(editor) = self.active_structure_editor(cx) else { return false };
        editor.update(cx, |editor, cx| editor.handle_fixed_shortcut(keystroke, window, cx))
    }

    /// The R4 route: a keystroke interceptor runs before GPUI matches any key binding, so the keys
    /// reach the structure editor while a grid input or select has the focus (an `Input` binds
    /// Shift+Enter and Cmd+Backspace itself). A key the editor takes goes no further (Vue's
    /// `preventDefault` + `stopPropagation`); any other key goes on as usual. A taken key never reaches
    /// the keystroke observers the open context menus close on, so they are closed here, as any key
    /// closes them in Vue (CCM:79-92).
    pub(super) fn intercept_structure_shortcuts(window: &Window, cx: &mut Context<Self>) -> gpui_kit::Subscription {
        let workspace = cx.entity().downgrade();
        let handle = window.window_handle();
        cx.intercept_keystrokes(move |event, window, cx| {
            if window.window_handle() != handle || event.keystroke.is_modifier_key() {
                return;
            }
            let taken = workspace
                .update(cx, |workspace, cx| workspace.forward_structure_shortcut(&event.keystroke, window, cx))
                .unwrap_or(false);
            if taken {
                cx.stop_propagation();
                crate::widgets::context_menu::close_menus_for_intercepted_key(cx);
            }
        })
    }

    /// `Mod+W` (`App.vue:3191-3198`): the active settings page (`closeSettingsPage`), else the
    /// active tab. The first press on a query tab clears its results (`clearQueryResults`); if that
    /// cleared something, that is all. A tab with nothing to clear, or one that is executing, closes
    /// through `closeTab` (the unsaved-changes prompt, then the run is cancelled).
    fn close_active_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings_tab_active(cx) {
            self.close_settings(cx);
            return;
        }
        if let Some(surface) = self.active_query_surface(cx) {
            if surface.update(cx, |surface, cx| surface.clear_results(cx)) {
                return;
            }
        }
        if let Some(id) = self.active_tab_id(cx) {
            self.request_close_tabs(vec![id], window, cx);
        }
    }

    /// `AppTabBar.closeOtherActiveTabs`: with the settings page active it closes only the other
    /// special page (the driver store, not built); otherwise `closeOtherTabsInGroup` (the other
    /// tabs of the active tab's pinned or regular section), through the dirty prompt.
    fn close_other_tabs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(active) = self.active_tab_id(cx) else { return };
        let ids = self.tab_store.read(cx).close_set(&active, CloseKind::Others, &[]);
        self.request_close_tabs(ids, window, cx);
    }

    /// `activateAdjacentTab` (`App.vue:2984-2995`): walks the store's tab list and wraps; needs two
    /// tabs. With the settings page in front it steps from the remembered active tab.
    fn activate_adjacent_tab(&mut self, direction: isize, cx: &mut Context<Self>) {
        let next = self.tab_store.read(cx).adjacent(direction as i32);
        if let Some(id) = next {
            self.focus_tab(&id, cx);
        }
    }

    /// `activateTabByIndex`: the n-th tab (1-based), if it exists.
    fn activate_regular_tab(&mut self, n: usize, cx: &mut Context<Self>) {
        let id = n.checked_sub(1).and_then(|index| self.tab_store.read(cx).by_index(index));
        if let Some(id) = id {
            self.focus_tab(&id, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::{BorrowAppContext as _, OperatingSystem, TestAppContext};
    use serde_json::json;

    use super::*;
    use crate::services::{self, Services};
    use crate::settings::keys::SIDEBAR_OPEN;
    use crate::settings::SettingsStore;
    use crate::workspace::tests::{put_editor_settings, setup};

    fn sources(bindings: &[KeyBinding], action: &dyn gpui_kit::Action) -> Vec<String> {
        bindings
            .iter()
            .filter(|binding| binding.action().partial_eq(action))
            .map(|binding| binding.keystrokes()[0].unparse(OperatingSystem::Mac))
            .collect()
    }

    #[test]
    fn vue_shortcuts_become_gpui_keystrokes() {
        let mac = |s| keystroke_source(s, Platform::Mac);
        assert_eq!(mac("Mod+B").as_deref(), Some("cmd-b"));
        assert_eq!(mac("Mod+,").as_deref(), Some("cmd-,"));
        assert_eq!(mac("Alt+Mod+W").as_deref(), Some("alt-cmd-w"));
        // GPUI's macOS keystroke for Shift+Cmd+[ is `cmd-{` (shift folded into the key).
        assert_eq!(mac("Shift+Mod+[").as_deref(), Some("cmd-{"));
        assert_eq!(mac("Shift+Mod+]").as_deref(), Some("cmd-}"));
        assert_eq!(mac("Mod+Shift+B").as_deref(), Some("cmd-shift-b"));
        assert_eq!(mac("Ctrl+Tab").as_deref(), Some("ctrl-tab"));
        assert_eq!(mac("Ctrl+Alt+ArrowLeft").as_deref(), Some("ctrl-alt-left"));
        assert_eq!(mac("Shift+Mod+F12").as_deref(), Some("cmd-shift-f12"));
        assert_eq!(mac("Mod++").as_deref(), Some("cmd-+"));
        assert_eq!(mac(""), None);
        let other = |s| keystroke_source(s, Platform::Other);
        assert_eq!(other("Mod+B").as_deref(), Some("ctrl-b"));
        assert_eq!(other("Shift+Alt+W").as_deref(), Some("alt-shift-w"));
    }

    /// `tabSwitcherDirectionFromShortcut`: Shift added to the combo reverses it; a combo that
    /// already has Shift has no reverse.
    #[test]
    fn switcher_reverse_binding_adds_shift() {
        assert_eq!(backward_shortcut("Ctrl+Tab").as_deref(), Some("Shift+Ctrl+Tab"));
        assert_eq!(keystroke_source("Shift+Ctrl+Tab", Platform::Mac).as_deref(), Some("ctrl-shift-tab"));
        assert_eq!(backward_shortcut("Shift+Mod+E"), None);
        assert_eq!(backward_shortcut(""), None);
    }

    /// `shortcutRegistry.ts` macOS defaults for the shortcuts this phase registers.
    #[gpui_kit::test]
    fn default_bindings_follow_shortcut_registry(cx: &mut TestAppContext) {
        let view = EditorSettingsView::from_stored(None, Platform::Mac);
        cx.update(|cx| {
            let bindings = bindings(&view, cx);
            assert_eq!(sources(&bindings, &ToggleSidebar), ["cmd-b"]);
            assert_eq!(sources(&bindings, &OpenSettings), ["cmd-,"]);
            assert_eq!(sources(&bindings, &CloseTab), ["cmd-w"]);
            assert_eq!(sources(&bindings, &CloseOtherTabs), ["alt-cmd-w"]);
            assert_eq!(sources(&bindings, &PreviousTab), ["cmd-{"]);
            assert_eq!(sources(&bindings, &NextTab), ["cmd-}"]);
            assert_eq!(sources(&bindings, &NewQuery), ["cmd-t"]);
            for n in 1..=9 {
                assert_eq!(sources(&bindings, &SwitchToTab(n)), [format!("cmd-{n}")]);
            }
            // `tabSwitcher` (Ctrl+Tab) and its Shift reverse, tab history (`Ctrl+Alt+Arrow` on macOS).
            assert_eq!(sources(&bindings, &TabSwitcher), ["ctrl-tab"]);
            assert_eq!(sources(&bindings, &TabSwitcherBack), ["ctrl-shift-tab"]);
            assert_eq!(sources(&bindings, &TabHistoryBack), ["ctrl-alt-left"]);
            assert_eq!(sources(&bindings, &TabHistoryForward), ["ctrl-alt-right"]);
            // `saveSql` (`Mod+S`, P2.7 Task 9).
            assert_eq!(sources(&bindings, &SaveSql), ["cmd-s"]);
            // The editor scope: `executeSql` in the focused editor.
            assert_eq!(sources(&bindings, &crate::editor::RunQuery), ["cmd-enter"]);
        });
    }

    #[gpui_kit::test]
    fn user_rebound_shortcut_wins(cx: &mut TestAppContext) {
        let stored = json!({ "shortcuts": { "toggleSidebar": "Mod+Shift+B", "newQuery": "" } });
        let view = EditorSettingsView::from_stored(Some(&stored), Platform::Mac);
        cx.update(|cx| {
            let bindings = bindings(&view, cx);
            assert_eq!(sources(&bindings, &ToggleSidebar), ["cmd-shift-b"]);
            // An unbound action ("") gets no binding.
            assert!(sources(&bindings, &NewQuery).is_empty());
        });
    }

    fn sidebar_open(cx: &mut gpui_kit::VisualTestContext) -> bool {
        cx.update(|_, cx| cx.global::<SettingsStore>().get(SIDEBAR_OPEN))
    }

    #[gpui_kit::test]
    fn cmd_b_toggles_sidebar_and_persists(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (_workspace, mut cx) = setup(cx, &dir, |_| {});
        cx.update(|_, cx| crate::workspace::init(cx));
        assert!(cx.debug_bounds("app-sidebar").is_some());

        cx.simulate_keystrokes("cmd-b");
        cx.run_until_parked();
        assert!(!sidebar_open(&mut cx));
        assert!(cx.debug_bounds("app-sidebar").is_none());
        // Persisted: a store reopened over the same storage reads it back.
        let reopened = cx.update(|_, cx| {
            cx.global::<SettingsStore>().flush().unwrap();
            let storage = cx.global::<Services>().storage.clone();
            SettingsStore::open(storage, services::runtime().unwrap()).unwrap().get(SIDEBAR_OPEN)
        });
        assert!(!reopened);

        cx.dispatch_action(ToggleSidebar);
        cx.run_until_parked();
        assert!(sidebar_open(&mut cx));
        assert!(cx.debug_bounds("app-sidebar").is_some());
    }

    #[gpui_kit::test]
    fn cmd_comma_opens_settings_tab_once(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup(cx, &dir, |_| {});
        cx.update(|_, cx| crate::workspace::init(cx));
        cx.simulate_keystrokes("cmd-,");
        cx.simulate_keystrokes("cmd-,");
        cx.run_until_parked();
        cx.update(|_, cx| {
            let workspace = workspace.read(cx);
            assert!(workspace.settings_open() && workspace.settings_tab_active(cx));
            assert!(workspace.tab_store().read(cx).tabs().is_empty(), "the settings page is not a store tab");
        });
        assert!(cx.debug_bounds("tab-pill-settings").is_some());
        // `Mod+W` closes the settings page (it outranks the menu's Close Window).
        cx.simulate_keystrokes("cmd-w");
        cx.run_until_parked();
        assert!(!cx.update(|_, cx| workspace.read(cx).settings_open()));
        assert!(cx.debug_bounds("welcome-screen").is_some());
    }

    #[gpui_kit::test]
    fn stored_and_runtime_rebinding(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (_workspace, mut cx) = setup(cx, &dir, |services| {
            put_editor_settings(services, json!({ "shortcuts": { "toggleSidebar": "Mod+Shift+B" } }));
        });
        cx.update(|_, cx| crate::workspace::init(cx));
        cx.simulate_keystrokes("cmd-b");
        cx.run_until_parked();
        assert!(sidebar_open(&mut cx), "the old default no longer toggles");
        cx.simulate_keystrokes("shift-cmd-b");
        cx.run_until_parked();
        assert!(!sidebar_open(&mut cx));

        // Changing the setting while running replaces the binding.
        cx.update(|_, cx| {
            cx.update_global::<EditorSettingsView, _>(|view, _| {
                view.set_raw("shortcuts", json!({ "toggleSidebar": "Mod+J" }));
            })
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("shift-cmd-b");
        cx.run_until_parked();
        assert!(!sidebar_open(&mut cx));
        cx.simulate_keystrokes("cmd-j");
        cx.run_until_parked();
        assert!(sidebar_open(&mut cx));
    }

    fn view_with(id: &str, shortcut: &str) -> EditorSettingsView {
        let mut shortcuts = serde_json::Map::new();
        shortcuts.insert(id.to_string(), json!(shortcut));
        let stored = json!({ "shortcuts": shortcuts });
        EditorSettingsView::from_stored(Some(&stored), Platform::Mac)
    }

    fn stack(names: &[&str]) -> Vec<gpui_kit::KeyContext> {
        names.iter().map(|name| gpui_kit::KeyContext::parse(name).unwrap()).collect()
    }

    /// The action the keymap dispatches first for `keystroke` in the context stack `names`.
    fn first_action(bindings: Vec<KeyBinding>, keystroke: &'static str, names: &[&str]) -> Option<Box<dyn Action>> {
        let keymap = gpui_kit::Keymap::new(bindings);
        let input = [gpui_kit::Keystroke::parse(keystroke).unwrap()];
        let (found, _) = keymap.bindings_for_input(&input, &stack(names));
        found.first().map(|binding| binding.action().boxed_clone())
    }

    /// Every bound id (global and editor scope) follows a rebinding: the new key is bound to its
    /// action and the old default is not.
    #[gpui_kit::test]
    fn rebinding_takes_effect_for_every_action(cx: &mut TestAppContext) {
        let globals = global_ids();
        cx.update(|cx| {
            for def in definitions() {
                let global = globals.iter().any(|id| id == def.id);
                let editor = def.scope == ShortcutScope::Editor && def.id != "saveSql";
                if !global && !editor {
                    continue;
                }
                let view = view_with(def.id, "Ctrl+Alt+Shift+F9");
                let bindings = bindings(&view, cx);
                let action = crate::shortcuts::action_for(def.id).unwrap();
                // `isZoomInShortcut` keeps the numpad alias whatever the binding (`keyboardShortcuts.ts:227`).
                let mut bound = sources(&bindings, action.as_ref());
                if def.id == "zoomInUi" {
                    bound.retain(|source| source != "cmd-+" && source != "ctrl-+");
                }
                assert_eq!(bound, ["ctrl-alt-shift-f9"], "{}", def.id);
            }
        });
    }

    /// The action the app's live keymap (gpui-base's own bindings included) dispatches first.
    fn first_in_keymap(cx: &App, keystroke: &'static str, names: &[&str]) -> Option<Box<dyn Action>> {
        let keymap = cx.key_bindings();
        let keymap = keymap.borrow();
        let input = [gpui_kit::Keystroke::parse(keystroke).unwrap()];
        let (found, _) = keymap.bindings_for_input(&input, &stack(names));
        found.first().map(|binding| binding.action().boxed_clone())
    }

    /// A3: dispatch through the full keymap after [`rebind`]: the new key gives the action, the
    /// old key does not (a global id and an editor id).
    #[gpui_kit::test]
    fn rebinding_dispatches_new_key_not_old(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::component::init(cx);
            let mut shortcuts = serde_json::Map::new();
            shortcuts.insert("toggleSidebar".into(), json!("Ctrl+Alt+Shift+F9"));
            shortcuts.insert("executeSql".into(), json!("Ctrl+Alt+Shift+F8"));
            let stored = json!({ "shortcuts": shortcuts });
            cx.set_global(EditorSettingsView::from_stored(Some(&stored), Platform::Mac));
            rebind(cx);
            let editor = ["Workspace", "SqlEditor", "Input"];
            let global = first_in_keymap(cx, "ctrl-alt-shift-f9", &["Workspace"]);
            assert!(global.is_some_and(|a| a.partial_eq(&ToggleSidebar)));
            assert!(!first_in_keymap(cx, "cmd-b", &["Workspace"]).is_some_and(|a| a.partial_eq(&ToggleSidebar)));
            let run = first_in_keymap(cx, "ctrl-alt-shift-f8", &editor);
            assert!(run.is_some_and(|a| a.partial_eq(&crate::editor::RunQuery)));
            assert!(!first_in_keymap(cx, "cmd-enter", &editor).is_some_and(|a| a.partial_eq(&crate::editor::RunQuery)));
        });
    }

    /// The editor's own key wins over a global bound to the same key (CodeMirror handles it and
    /// `handleKeydown` returns on `e.defaultPrevented`, `App.vue:3076`); in a plain input and
    /// elsewhere the global still runs.
    #[gpui_kit::test]
    fn editor_builtin_key_beats_global(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::component::init(cx);
            cx.set_global(view_with("toggleSidebar", "Mod+ArrowLeft"));
            rebind(cx);
            // Rebinding again neither duplicates nor loses the copies.
            cx.set_global(view_with("toggleSidebar", "Mod+ArrowLeft"));
            rebind(cx);
            let is_toggle = |a: Option<Box<dyn Action>>| a.is_some_and(|a| a.partial_eq(&ToggleSidebar));
            assert!(!is_toggle(first_in_keymap(cx, "cmd-left", &["Workspace", "SqlEditor", "Input"])));
            assert!(first_in_keymap(cx, "cmd-left", &["Workspace", "SqlEditor", "Input"]).is_some());
            assert!(is_toggle(first_in_keymap(cx, "cmd-left", &["Workspace", "Input"])));
            assert!(is_toggle(first_in_keymap(cx, "cmd-left", &["Workspace"])));
            let editor_pred = KeyBindingContextPredicate::parse(EDITOR_CONTEXT).unwrap();
            let editor_cmd_left = |cx: &App| {
                cx.key_bindings()
                    .borrow()
                    .bindings()
                    .filter(|b| {
                        b.predicate().is_some_and(|p| *p == editor_pred)
                            && b.keystrokes()[0].unparse(OperatingSystem::Mac) == "cmd-left"
                    })
                    .count()
            };
            let with_global = editor_cmd_left(cx);
            // Moving the global away drops the copy.
            cx.set_global(view_with("toggleSidebar", "Mod+B"));
            rebind(cx);
            assert_eq!(editor_cmd_left(cx) + 1, with_global);
        });
    }

    /// M2: Linux / Windows keep `Ctrl+H` (replace) in the editor after a rebind.
    #[cfg(not(target_os = "macos"))]
    #[gpui_kit::test]
    fn ctrl_h_replace_survives_rebind(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::component::init(cx);
            crate::editor::init(cx);
            rebind(cx);
            let replace = first_in_keymap(cx, "ctrl-h", &["Workspace", "SqlEditor", "Input"]);
            assert!(replace.is_some_and(|a| a.partial_eq(&gpui_kit::component::input::Replace)));
        });
    }

    /// `Mod+F` is the editor's find while the editor has focus, the global focusSearch elsewhere.
    #[gpui_kit::test]
    fn editor_scope_shadows_global_mod_f(cx: &mut TestAppContext) {
        let view = EditorSettingsView::from_stored(None, Platform::Mac);
        cx.update(|cx| {
            let in_editor = first_action(bindings(&view, cx), "cmd-f", &["Workspace", "SqlEditor", "Input"]).unwrap();
            assert!(in_editor.partial_eq(&gpui_kit::component::input::Search));
            let elsewhere = first_action(bindings(&view, cx), "cmd-f", &["Workspace"]).unwrap();
            assert!(elsewhere.partial_eq(&FocusSearch));
        });
    }

    /// `Mod+D` duplicates the line in the editor; in a grid no binding takes it, so the grid's own
    /// `copyCurrentRow` matcher (`DataGrid::on_key_down`) clones the row.
    #[gpui_kit::test]
    fn grid_mod_d_clones_row_editor_mod_d_duplicates_line(cx: &mut TestAppContext) {
        let view = EditorSettingsView::from_stored(None, Platform::Mac);
        cx.update(|cx| {
            let in_editor = first_action(bindings(&view, cx), "cmd-d", &["Workspace", "SqlEditor", "Input"]).unwrap();
            assert!(in_editor.partial_eq(&crate::shortcuts::actions::DuplicateLine));
            assert!(first_action(bindings(&view, cx), "cmd-d", &["Workspace", "DataGrid"]).is_none());
        });
        assert_eq!(view.shortcut("copyCurrentRow").as_deref(), Some("Mod+D"));
    }

    #[gpui_kit::test]
    fn cleared_shortcut_unbinds(cx: &mut TestAppContext) {
        cx.update(|cx| {
            for id in ["closeTab", "executeSql", "find"] {
                let view = view_with(id, "");
                let action = crate::shortcuts::action_for(id).unwrap();
                assert!(sources(&bindings(&view, cx), action.as_ref()).is_empty(), "{id}");
            }
            // A cleared `find`: the registry binds nothing on Cmd+F in the editor, so among the
            // registry's own bindings the global focusSearch ranks first. In the live keymap
            // `rebind` copies gpui-base's Cmd+F search into the editor context, so it wins there,
            // as CodeMirror's `searchKeymap` still opens search in Vue.
            let view = view_with("find", "");
            let first = first_action(bindings(&view, cx), "cmd-f", &["Workspace", "SqlEditor", "Input"]);
            assert!(first.is_some_and(|action| action.partial_eq(&FocusSearch)));
        });
    }

    /// `isZoomInShortcut`'s numpad alias: Mod / Ctrl + `+` zooms in besides the configured key.
    #[gpui_kit::test]
    fn numpad_zoom_aliases_dispatch(cx: &mut TestAppContext) {
        let view = EditorSettingsView::from_stored(None, Platform::Mac);
        cx.update(|cx| {
            let bindings = bindings(&view, cx);
            let zoom_in = sources(&bindings, &crate::shortcuts::actions::ZoomInUi);
            assert!(zoom_in.contains(&"cmd-=".to_string()), "{zoom_in:?}");
            assert!(zoom_in.contains(&"cmd-+".to_string()), "{zoom_in:?}");
            assert!(zoom_in.contains(&"ctrl-+".to_string()), "{zoom_in:?}");
            assert_eq!(sources(&bindings, &crate::shortcuts::actions::ZoomOutUi), ["cmd--"]);
            assert_eq!(sources(&bindings, &crate::shortcuts::actions::ResetUiZoom), ["cmd-0"]);
        });
    }

    /// GPUI draws a menu item's shortcut from the keymap (`bindings_for_action`), so after a
    /// rebinding the label is the new key, and the Tauri menu items keep theirs.
    #[gpui_kit::test]
    fn menu_labels_follow_bindings(cx: &mut TestAppContext) {
        cx.update(|cx| {
            // The Tauri menu's own accelerator (`app_menu::key_bindings`).
            cx.bind_keys([KeyBinding::new("cmd-q", crate::workspace::app_menu::Quit, None)]);
            rebind(cx);
            cx.set_global(view_with("toggleSidebar", "Mod+Shift+B"));
            rebind(cx);
            let keymap = cx.key_bindings();
            let keymap = keymap.borrow();
            let label = |action: &dyn Action| {
                keymap.bindings_for_action(action).last().map(|b| b.keystrokes()[0].unparse(OperatingSystem::Mac))
            };
            assert_eq!(label(&ToggleSidebar).as_deref(), Some("cmd-shift-b"));
            assert_eq!(label(&crate::workspace::app_menu::Quit).as_deref(), Some("cmd-q"));
        });
    }

    /// The user SQL shortcuts are bound in the editor scope when enabled and bound.
    #[gpui_kit::test]
    fn enabled_shortcut_runs_with_table_token(cx: &mut TestAppContext) {
        let stored = json!({ "sqlShortcuts": [
            { "id": "a", "label": "A", "shortcut": "Alt+1", "sql": "SELECT * FROM ${table}", "enabled": true },
            { "id": "b", "label": "B", "shortcut": "Alt+2", "sql": "SELECT 2", "enabled": false },
        ] });
        let view = EditorSettingsView::from_stored(Some(&stored), Platform::Mac);
        cx.update(|cx| {
            let bindings = bindings(&view, cx);
            assert_eq!(sources(&bindings, &RunSqlShortcut("a".into())), ["alt-1"]);
            assert!(sources(&bindings, &RunSqlShortcut("b".into())).is_empty());
        });
        assert_eq!(
            crate::shortcuts::sql_shortcuts::resolve_template("SELECT * FROM ${table}", " users "),
            "SELECT * FROM users"
        );
    }
}
