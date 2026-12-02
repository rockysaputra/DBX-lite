//! The Tunnels page, `components/connection/TunnelProfileManager.vue` mounted by
//! `EditorSettingsDialog.vue:9302`: the shared tunnel profiles (SSH, proxy, HTTP tunnel) that
//! connections reference by `profile_id`.
//!
//! There is no Apply footer. The page edits its own list (`draft`) against the saved one (`saved`,
//! `tunnelProfileStore.profiles`) and has its own Save, Reset and Test buttons plus the unsaved hint
//! (`isDirty`). Save goes through [`ConnectionRepository::save_tunnel_profiles`]: the secrets
//! (passwords, passphrases, tokens) go to the secret store, Storage keeps blanked copies, and the
//! accounts of deleted profiles are removed. Test calls `AppState::test_tunnel_profile` on the runtime
//! with a snapshot of the profile; its result is dropped when the selection, the profile or the page
//! moved on since (`createTunnelProfileTestGuard`, [`TunnelsTab::test_is_current`]).
//!
//! Text fields are `InputState`s shared by the profiles: each frame [`SettingsPage::sync_tunnel_inputs`]
//! puts the selected profile's values into the ones whose text no longer means the model, and an input
//! change writes the model back ([`apply_text`]).
//!
//! [`ConnectionRepository::save_tunnel_profiles`]: crate::connections::ConnectionRepository::save_tunnel_profiles

use std::time::Duration;

use dbx_core::models::connection::{ProxyType, SshTunnelConfig, TransportLayerConfig};
use dbx_core::ssh_config::SshConfigHostEntry;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::{deferred, ClickEvent, Entity, PathPromptOptions, Subscription};
use serde_json::Value;

use super::*;
use crate::connection_dialog::config::tunnel_tab::SSH_AUTH_METHODS;
use crate::connection_dialog::widgets::{
    browse_button, button_frame, checkbox_label, form_label, form_row as dialog_row, icon, password_input,
    split_controls, text_input, ButtonVariant, RED_500,
};
use crate::connections::form::prefill_ssh_from_config_hosts;
use crate::connections::ssh_hosts;
use crate::connections::type_options::{apply_ssh_auth_method, create_tunnel_profile, tunnel_profile_summary};
use crate::i18n::backend_errors::translate_backend_error;
use crate::workspace::text_xs;
use crate::workspace::title_bar::Toast;

/// `toast(…, 5000)` of a failed save (`TunnelProfileManager.vue:157`).
const FAILURE_TOAST_MS: u64 = 5000;
/// `toast(…)` of a saved list (the default duration).
const SAVED_TOAST_MS: u64 = 2000;

/// The page's text inputs, one per field (the selected profile's value is shown).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum TunnelField {
    Name,
    SshHost,
    SshPort,
    SshUser,
    SshPassword,
    SshKeyPath,
    SshKeyPassphrase,
    SshAgentSock,
    SshTimeout,
    ProxyHost,
    ProxyPort,
    ProxyUsername,
    ProxyPassword,
    ProxyTestTarget,
    HttpUrl,
    HttpToken,
    HttpTimeout,
}

const FIELDS: [TunnelField; 17] = [
    TunnelField::Name,
    TunnelField::SshHost,
    TunnelField::SshPort,
    TunnelField::SshUser,
    TunnelField::SshPassword,
    TunnelField::SshKeyPath,
    TunnelField::SshKeyPassphrase,
    TunnelField::SshAgentSock,
    TunnelField::SshTimeout,
    TunnelField::ProxyHost,
    TunnelField::ProxyPort,
    TunnelField::ProxyUsername,
    TunnelField::ProxyPassword,
    TunnelField::ProxyTestTarget,
    TunnelField::HttpUrl,
    TunnelField::HttpToken,
    TunnelField::HttpTimeout,
];

impl TunnelField {
    /// The debug selector of the input.
    pub fn selector(self) -> &'static str {
        match self {
            TunnelField::Name => "tunnels-name",
            TunnelField::SshHost => "tunnels-ssh-host",
            TunnelField::SshPort => "tunnels-ssh-port",
            TunnelField::SshUser => "tunnels-ssh-user",
            TunnelField::SshPassword => "tunnels-ssh-password",
            TunnelField::SshKeyPath => "tunnels-ssh-key-path",
            TunnelField::SshKeyPassphrase => "tunnels-ssh-key-passphrase",
            TunnelField::SshAgentSock => "tunnels-ssh-agent-sock",
            TunnelField::SshTimeout => "tunnels-ssh-timeout",
            TunnelField::ProxyHost => "tunnels-proxy-host",
            TunnelField::ProxyPort => "tunnels-proxy-port",
            TunnelField::ProxyUsername => "tunnels-proxy-username",
            TunnelField::ProxyPassword => "tunnels-proxy-password",
            TunnelField::ProxyTestTarget => "tunnels-proxy-test-target",
            TunnelField::HttpUrl => "tunnels-http-url",
            TunnelField::HttpToken => "tunnels-http-token",
            TunnelField::HttpTimeout => "tunnels-http-timeout",
        }
    }

    fn masked(self) -> bool {
        matches!(
            self,
            TunnelField::SshPassword
                | TunnelField::SshKeyPassphrase
                | TunnelField::ProxyPassword
                | TunnelField::HttpToken
        )
    }

    /// `v-model.number` inputs: an emptied input is 0, text that is not a number changes nothing.
    fn numeric(self) -> bool {
        matches!(
            self,
            TunnelField::SshPort | TunnelField::SshTimeout | TunnelField::ProxyPort | TunnelField::HttpTimeout
        )
    }

    /// The Vue placeholder as a key, or a literal (`None` key and `Some` text).
    fn placeholder(self, cx: &App) -> Option<SharedString> {
        let key = match self {
            TunnelField::Name => "settings.tunnelsProfileNamePlaceholder",
            TunnelField::SshHost => "connection.sshHostPlaceholder",
            TunnelField::SshPassword => "connection.sshPasswordPlaceholder",
            TunnelField::SshKeyPassphrase => "connection.sshKeyPassphrasePlaceholder",
            TunnelField::SshAgentSock => "connection.sshAgentSockPathPlaceholder",
            TunnelField::ProxyUsername => "connection.proxyUsernamePlaceholder",
            TunnelField::ProxyPassword => "connection.proxyPasswordPlaceholder",
            TunnelField::ProxyTestTarget => "connection.proxyTestTargetPlaceholder",
            TunnelField::HttpToken => "connection.httpTunnelTokenPlaceholder",
            TunnelField::SshUser => return Some("root".into()),
            TunnelField::SshKeyPath => return Some("~/.ssh/id_rsa".into()),
            TunnelField::ProxyHost => return Some("127.0.0.1".into()),
            TunnelField::HttpUrl => return Some("https://dbx.example.com/dbx_tunnel.php".into()),
            _ => return None,
        };
        Some(t(cx, key))
    }
}

/// What `field` shows for `profile` (`None`: the profile is of another type).
pub fn field_text(profile: &TransportLayerConfig, field: TunnelField) -> Option<String> {
    Some(match (profile, field) {
        (_, TunnelField::Name) => profile.name().to_string(),
        (TransportLayerConfig::Ssh(ssh), TunnelField::SshHost) => ssh.host.clone(),
        (TransportLayerConfig::Ssh(ssh), TunnelField::SshPort) => ssh.port.to_string(),
        (TransportLayerConfig::Ssh(ssh), TunnelField::SshUser) => ssh.user.clone(),
        (TransportLayerConfig::Ssh(ssh), TunnelField::SshPassword) => ssh.password.clone(),
        (TransportLayerConfig::Ssh(ssh), TunnelField::SshKeyPath) => ssh.key_path.clone(),
        (TransportLayerConfig::Ssh(ssh), TunnelField::SshKeyPassphrase) => ssh.key_passphrase.clone(),
        (TransportLayerConfig::Ssh(ssh), TunnelField::SshAgentSock) => ssh.ssh_agent_sock_path.clone(),
        (TransportLayerConfig::Ssh(ssh), TunnelField::SshTimeout) => ssh.connect_timeout_secs.to_string(),
        (TransportLayerConfig::Proxy(proxy), TunnelField::ProxyHost) => proxy.host.clone(),
        (TransportLayerConfig::Proxy(proxy), TunnelField::ProxyPort) => proxy.port.to_string(),
        (TransportLayerConfig::Proxy(proxy), TunnelField::ProxyUsername) => proxy.username.clone(),
        (TransportLayerConfig::Proxy(proxy), TunnelField::ProxyPassword) => proxy.password.clone(),
        (TransportLayerConfig::Proxy(proxy), TunnelField::ProxyTestTarget) => {
            proxy.test_target.clone().unwrap_or_default()
        }
        (TransportLayerConfig::HttpTunnel(http), TunnelField::HttpUrl) => http.url.clone(),
        (TransportLayerConfig::HttpTunnel(http), TunnelField::HttpToken) => http.token.clone(),
        (TransportLayerConfig::HttpTunnel(http), TunnelField::HttpTimeout) => http.connect_timeout_secs.to_string(),
        _ => return None,
    })
}

/// A typed whole number; an empty text is 0 (`Number("")`), text that is not a number is `None`.
fn number(text: &str) -> Option<u64> {
    let text = text.trim();
    if text.is_empty() {
        return Some(0);
    }
    text.parse().ok()
}

/// Whether the text `shown` in an input already means the model text `model`.
fn shows(field: TunnelField, shown: &str, model: &str) -> bool {
    if field.numeric() {
        return number(shown) == number(model);
    }
    shown == model
}

/// Writes typed `text` into `profile` (the `v-model` of each input). `false` when the field belongs
/// to another profile type.
pub fn apply_text(profile: &mut TransportLayerConfig, field: TunnelField, text: &str) -> bool {
    let port = || number(text).and_then(|n| u16::try_from(n).ok());
    let text_owned = text.to_string();
    match (profile, field) {
        (TransportLayerConfig::Ssh(l), TunnelField::Name) => l.name = text_owned,
        (TransportLayerConfig::Proxy(l), TunnelField::Name) => l.name = text_owned,
        (TransportLayerConfig::HttpTunnel(l), TunnelField::Name) => l.name = text_owned,
        (TransportLayerConfig::Ssh(ssh), TunnelField::SshHost) => ssh.host = text_owned,
        (TransportLayerConfig::Ssh(ssh), TunnelField::SshPort) => {
            if let Some(port) = port() {
                ssh.port = port;
            }
        }
        (TransportLayerConfig::Ssh(ssh), TunnelField::SshUser) => ssh.user = text_owned,
        (TransportLayerConfig::Ssh(ssh), TunnelField::SshPassword) => ssh.password = text_owned,
        (TransportLayerConfig::Ssh(ssh), TunnelField::SshKeyPath) => ssh.key_path = text_owned,
        (TransportLayerConfig::Ssh(ssh), TunnelField::SshKeyPassphrase) => ssh.key_passphrase = text_owned,
        (TransportLayerConfig::Ssh(ssh), TunnelField::SshAgentSock) => ssh.ssh_agent_sock_path = text_owned,
        (TransportLayerConfig::Ssh(ssh), TunnelField::SshTimeout) => {
            if let Some(n) = number(text) {
                ssh.connect_timeout_secs = n;
            }
        }
        (TransportLayerConfig::Proxy(proxy), TunnelField::ProxyHost) => proxy.host = text_owned,
        (TransportLayerConfig::Proxy(proxy), TunnelField::ProxyPort) => {
            if let Some(port) = port() {
                proxy.port = port;
            }
        }
        (TransportLayerConfig::Proxy(proxy), TunnelField::ProxyUsername) => proxy.username = text_owned,
        (TransportLayerConfig::Proxy(proxy), TunnelField::ProxyPassword) => proxy.password = text_owned,
        (TransportLayerConfig::Proxy(proxy), TunnelField::ProxyTestTarget) => {
            // An untouched `undefined` stays unset until something is typed.
            if !(text.is_empty() && proxy.test_target.is_none()) {
                proxy.test_target = Some(text_owned);
            }
        }
        (TransportLayerConfig::HttpTunnel(http), TunnelField::HttpUrl) => http.url = text_owned,
        (TransportLayerConfig::HttpTunnel(http), TunnelField::HttpToken) => http.token = text_owned,
        (TransportLayerConfig::HttpTunnel(http), TunnelField::HttpTimeout) => {
            if let Some(n) = number(text) {
                http.connect_timeout_secs = n;
            }
        }
        _ => return false,
    }
    true
}

/// `profileTypeLabel`'s text before the uppercase transform.
fn type_label(profile: &TransportLayerConfig, cx: &App) -> SharedString {
    match profile {
        TransportLayerConfig::Proxy(_) => "Proxy".into(),
        TransportLayerConfig::HttpTunnel(_) => t(cx, "connection.httpTunnel"),
        TransportLayerConfig::Ssh(_) => "SSH".into(),
    }
}

/// `profileDisplayName`.
fn display_name(profile: &TransportLayerConfig, cx: &App) -> String {
    let name = crate::connections::js::trim(profile.name());
    if !name.is_empty() {
        return name.to_string();
    }
    let summary = tunnel_profile_summary(profile);
    if summary.is_empty() {
        t(cx, "settings.tunnelsUnnamedProfile").to_string()
    } else {
        summary
    }
}

/// The profile type of an "Add …" button.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AddKind {
    Ssh,
    Proxy,
    Http,
}

impl AddKind {
    fn value(self) -> &'static str {
        match self {
            AddKind::Ssh => "ssh",
            AddKind::Proxy => "proxy",
            AddKind::Http => "http_tunnel",
        }
    }
}

/// The Tunnels page's state, created when it first renders.
pub struct TunnelsTab {
    /// `tunnelProfileStore.profiles`: what is saved.
    saved: Vec<TransportLayerConfig>,
    /// `draft`.
    draft: Vec<TransportLayerConfig>,
    /// `selectedId`.
    selected: Option<String>,
    /// `store.isLoaded`.
    loaded: bool,
    /// `isSaving`.
    saving: bool,
    /// `isTesting`.
    testing: bool,
    /// `testResult`: `(ok, message)`.
    test_result: Option<(bool, String)>,
    /// `testGuard`'s request id.
    test_request: u64,
    /// `testGuard`'s `testedProfile`.
    tested_profile: Option<TransportLayerConfig>,
    /// `sshConfigHosts`.
    hosts: Vec<SshConfigHostEntry>,
    inputs: Vec<(TunnelField, Entity<InputState>)>,
    /// The SSH host input has focus (its alias suggestions show).
    host_focused: bool,
    _subscriptions: Vec<Subscription>,
}

impl TunnelsTab {
    fn empty() -> TunnelsTab {
        TunnelsTab {
            saved: Vec::new(),
            draft: Vec::new(),
            selected: None,
            loaded: false,
            saving: false,
            testing: false,
            test_result: None,
            test_request: 0,
            tested_profile: None,
            hosts: Vec::new(),
            inputs: Vec::new(),
            host_focused: false,
            _subscriptions: Vec::new(),
        }
    }

    /// A tab holding `saved` as both the store and the draft (tests, and the load result).
    pub fn with_profiles(saved: Vec<TransportLayerConfig>) -> TunnelsTab {
        let mut tab = TunnelsTab::empty();
        tab.loaded = true;
        tab.saved = saved;
        tab.reset_draft();
        tab
    }

    pub fn draft(&self) -> &[TransportLayerConfig] {
        &self.draft
    }

    pub fn saved(&self) -> &[TransportLayerConfig] {
        &self.saved
    }

    pub fn selected_id(&self) -> Option<&str> {
        self.selected.as_deref()
    }

    pub fn selected(&self) -> Option<&TransportLayerConfig> {
        let id = self.selected.as_deref()?;
        self.draft.iter().find(|profile| profile.id() == id)
    }

    fn selected_mut(&mut self) -> Option<&mut TransportLayerConfig> {
        let id = self.selected.clone()?;
        self.draft.iter_mut().find(|profile| profile.id() == id)
    }

    /// `isDirty`.
    pub fn is_dirty(&self) -> bool {
        self.draft != self.saved
    }

    pub fn is_saving(&self) -> bool {
        self.saving
    }

    pub fn is_testing(&self) -> bool {
        self.testing
    }

    pub fn test_result(&self) -> Option<&(bool, String)> {
        self.test_result.as_ref()
    }

    pub fn hosts(&self) -> &[SshConfigHostEntry] {
        &self.hosts
    }

    pub fn is_loaded(&self) -> bool {
        self.loaded
    }

    /// `resetDraft`: the saved list again; the selection stays when it still exists.
    pub fn reset_draft(&mut self) {
        self.draft = self.saved.clone();
        if !self.draft.iter().any(|profile| Some(profile.id()) == self.selected.as_deref()) {
            self.selected = self.draft.first().map(|profile| profile.id().to_string());
        }
        self.invalidate_test();
    }

    /// `selectedId = profile.id`.
    pub fn select(&mut self, id: &str) {
        if self.selected.as_deref() != Some(id) {
            self.selected = Some(id.to_string());
            self.invalidate_test();
        }
    }

    /// `addProfile`.
    pub fn add_profile(&mut self, kind: AddKind) {
        let profile = create_tunnel_profile(kind.value());
        self.selected = Some(profile.id().to_string());
        self.draft.push(profile);
        self.invalidate_test();
    }

    /// `removeSelected`.
    pub fn remove_selected(&mut self) {
        let Some(id) = self.selected.clone() else { return };
        self.draft.retain(|profile| profile.id() != id);
        self.selected = self.draft.first().map(|profile| profile.id().to_string());
        self.invalidate_test();
    }

    /// `invalidateProfileTest`: a result of a request started earlier is dropped.
    pub fn invalidate_test(&mut self) {
        self.test_request += 1;
        self.tested_profile = None;
        self.testing = false;
        self.test_result = None;
    }

    /// `testGuard.start(profile)`: the request id and the snapshot to test; `None` when the selected
    /// profile cannot be tested (not SSH or proxy) or a test is running.
    pub fn begin_test(&mut self) -> Option<(u64, TransportLayerConfig)> {
        let profile = self.selected().filter(|p| !matches!(p, TransportLayerConfig::HttpTunnel(_)))?.clone();
        if self.testing {
            return None;
        }
        self.test_request += 1;
        self.tested_profile = Some(profile.clone());
        self.testing = true;
        self.test_result = None;
        Some((self.test_request, profile))
    }

    /// `testGuard.isCurrent(requestId, profile)`: nothing started, selected, or edited since.
    pub fn test_is_current(&self, request: u64) -> bool {
        request == self.test_request
            && self.tested_profile.is_some()
            && self.tested_profile.as_ref()
                == self.selected().filter(|p| !matches!(p, TransportLayerConfig::HttpTunnel(_)))
    }

    /// The end of `testSelected`: a stale result is ignored. Returns whether it was published.
    pub fn finish_test(&mut self, request: u64, result: (bool, String)) -> bool {
        if !self.test_is_current(request) {
            return false;
        }
        self.test_result = Some(result);
        self.testing = false;
        true
    }

    /// Whether Test can start (the button's `:disabled`).
    pub fn can_test(&self) -> bool {
        let host_empty = match self.selected() {
            Some(TransportLayerConfig::Ssh(ssh)) => crate::connections::js::trim(&ssh.host).is_empty(),
            Some(TransportLayerConfig::Proxy(proxy)) => crate::connections::js::trim(&proxy.host).is_empty(),
            _ => return false,
        };
        !self.testing && !self.saving && !host_empty
    }

    /// `updateSelectedSshHost`: the host, then the `~/.ssh/config` prefill.
    pub fn set_ssh_host(&mut self, host: &str) {
        let hosts = std::mem::take(&mut self.hosts);
        if let Some(TransportLayerConfig::Ssh(ssh)) = self.selected_mut() {
            ssh.host = host.to_string();
            prefill_ssh_from_config_hosts(ssh, &hosts);
        }
        self.hosts = hosts;
    }

    /// `updateSshAuthMethod` (`applySshAuthMethod`).
    pub fn set_auth_method(&mut self, method: &str) {
        if let Some(TransportLayerConfig::Ssh(ssh)) = self.selected_mut() {
            apply_ssh_auth_method(ssh, Some(method));
        }
        self.invalidate_test();
    }

    /// `updateProxyType`.
    pub fn set_proxy_type(&mut self, value: &str) {
        if let Some(TransportLayerConfig::Proxy(proxy)) = self.selected_mut() {
            proxy.proxy_type = if value == "http" { ProxyType::Http } else { ProxyType::Socks5 };
        }
        self.invalidate_test();
    }

    /// `v-model="selectedSsh.expose_lan"`.
    pub fn set_expose_lan(&mut self, on: bool) {
        if let Some(TransportLayerConfig::Ssh(ssh)) = self.selected_mut() {
            ssh.expose_lan = on;
        }
        self.invalidate_test();
    }

    /// The `v-model` of a text input. SSH and proxy edits invalidate a running test (the deep watch
    /// of `selectedSsh` / `selectedProxy`).
    pub fn edit_field(&mut self, field: TunnelField, text: &str) {
        if field == TunnelField::SshHost {
            self.set_ssh_host(text);
        } else if let Some(profile) = self.selected_mut() {
            if !apply_text(profile, field, text) {
                return;
            }
        } else {
            return;
        }
        if !matches!(self.selected(), Some(TransportLayerConfig::HttpTunnel(_))) {
            self.invalidate_test();
        }
    }

    /// The alias suggestions under the SSH host input.
    pub fn host_suggestions(&self) -> Vec<String> {
        let Some(TransportLayerConfig::Ssh(ssh)) = self.selected() else { return Vec::new() };
        ssh_hosts::suggestions(&self.hosts, &ssh.host)
    }

    /// The saved list after a successful Save, or the draft kept after a failed one.
    fn finish_save(&mut self, saved: Vec<TransportLayerConfig>, ok: bool) {
        self.saving = false;
        if ok {
            self.saved = saved;
        }
    }
}

impl SettingsPage {
    /// The Tunnels page, created (and its profiles and the `~/.ssh/config` aliases loaded) when it
    /// first renders.
    pub(super) fn ensure_tunnels_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.tunnels_tab.is_some() {
            return;
        }
        let mut tab = TunnelsTab::empty();
        for field in FIELDS {
            let placeholder = field.placeholder(cx);
            let input = cx.new(|cx| {
                let state = InputState::new(window, cx).masked(field.masked());
                match placeholder {
                    Some(placeholder) => state.placeholder(placeholder),
                    None => state,
                }
            });
            let subscription =
                cx.subscribe_in(&input, window, move |this, input, event: &InputEvent, _, cx| match event {
                    InputEvent::Change => {
                        let text = input.read(cx).value().to_string();
                        if let Some(tab) = this.tunnels_tab.as_mut() {
                            tab.edit_field(field, &text);
                        }
                        cx.notify();
                    }
                    InputEvent::Focus if field == TunnelField::SshHost => {
                        if let Some(tab) = this.tunnels_tab.as_mut() {
                            tab.host_focused = true;
                        }
                        cx.notify();
                    }
                    InputEvent::Blur if field == TunnelField::SshHost => {
                        if let Some(tab) = this.tunnels_tab.as_mut() {
                            tab.host_focused = false;
                        }
                        cx.notify();
                    }
                    _ => {}
                });
            tab._subscriptions.push(subscription);
            tab.inputs.push((field, input));
        }
        self.tunnels_tab = Some(tab);
        self.load_tunnel_sources(cx);
    }

    /// `store.init()` and `loadSshConfigHosts` (`TunnelProfileManager.vue:47-81`): both on the runtime.
    fn load_tunnel_sources(&mut self, cx: &mut Context<Self>) {
        let hosts = ssh_hosts::load(cx);
        let profiles = cx.try_global::<Services>().cloned().and_then(|services| {
            crate::services::runtime()
                .ok()
                .map(|runtime| runtime.spawn(async move { services.connections().load_tunnel_profiles().await }))
        });
        cx.spawn(async move |this, cx| {
            let hosts = hosts.await;
            let profiles = match profiles {
                Some(task) => match task.await {
                    Ok(Ok(profiles)) => Some(profiles),
                    Ok(Err(error)) => {
                        eprintln!("DBX_GPUI tunnel-profiles-load {error}");
                        None
                    }
                    Err(error) => {
                        eprintln!("DBX_GPUI tunnel-profiles-load {error}");
                        None
                    }
                },
                None => None,
            };
            let _ = this.update(cx, |this, cx| {
                if let Some(tab) = this.tunnels_tab.as_mut() {
                    tab.hosts = hosts;
                    // A failed load leaves the page unloaded, as the store keeps `isLoaded` false.
                    if let Some(profiles) = profiles {
                        // `loaded && (!hasInitializedDraft || !isDirty)`.
                        if !tab.loaded || !tab.is_dirty() {
                            tab.saved = profiles;
                            tab.reset_draft();
                        } else {
                            tab.saved = profiles;
                        }
                        tab.loaded = true;
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn tunnels_tab(&self) -> Option<&TunnelsTab> {
        self.tunnels_tab.as_ref()
    }

    /// A model edit made through a control of the page (the buttons, selects and checkboxes).
    fn tunnels_edit(&mut self, cx: &mut Context<Self>, edit: impl FnOnce(&mut TunnelsTab)) {
        if let Some(tab) = self.tunnels_tab.as_mut() {
            edit(tab);
        }
        cx.notify();
    }

    /// `save`: the whole draft through the repository, off the foreground thread.
    pub fn save_tunnels(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.tunnels_tab.as_mut() else { return };
        if tab.saving {
            return;
        }
        tab.invalidate_test();
        tab.saving = true;
        let profiles = tab.draft.clone();
        cx.notify();
        let task = cx.try_global::<Services>().cloned().and_then(|services| {
            let profiles = profiles.clone();
            crate::services::runtime().ok().map(|runtime| {
                runtime.spawn(async move { services.connections().save_tunnel_profiles(profiles).await })
            })
        });
        cx.spawn(async move |this, cx| {
            let result = match task {
                Some(task) => match task.await {
                    Ok(result) => result,
                    Err(error) => Err(format!("dbx-core task failed: {error}")),
                },
                None => Err("Services are not available".to_string()),
            };
            let _ = this.update(cx, |this, cx| {
                let ok = result.is_ok();
                if let Some(tab) = this.tunnels_tab.as_mut() {
                    tab.finish_save(profiles, ok);
                }
                match result {
                    Ok(()) => Toast::show(t(cx, "settings.tunnelsSaved"), Duration::from_millis(SAVED_TOAST_MS), cx),
                    Err(error) => {
                        let translate = |key: &str, args: &[(&str, &str)]| t_args(cx, key, args).to_string();
                        let message = translate_backend_error(&translate, &error);
                        let text = t_args(cx, "settings.tunnelsSaveFailed", &[("message", &message)]);
                        Toast::show(text, Duration::from_millis(FAILURE_TOAST_MS), cx)
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// `testSelected`: the selected SSH or proxy profile's snapshot through
    /// `AppState::test_tunnel_profile` on the runtime.
    pub fn test_selected_tunnel(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.tunnels_tab.as_mut() else { return };
        if !tab.can_test() {
            return;
        }
        let Some((request, profile)) = tab.begin_test() else { return };
        cx.notify();
        let task = cx.try_global::<Services>().cloned().and_then(|services| {
            let profile = profile.clone();
            crate::services::runtime()
                .ok()
                .map(|runtime| runtime.spawn(async move { services.state.test_tunnel_profile(&profile).await }))
        });
        cx.spawn(async move |this, cx| {
            let result = match task {
                Some(task) => match task.await {
                    Ok(result) => result,
                    Err(error) => Err(format!("dbx-core task failed: {error}")),
                },
                None => Err("Services are not available".to_string()),
            };
            let _ = this.update(cx, |this, cx| {
                let translate = |key: &str, args: &[(&str, &str)]| t_args(cx, key, args).to_string();
                let outcome = match &result {
                    Ok(message) if message.is_empty() => (true, t(cx, "settings.tunnelsTestSuccess").to_string()),
                    Ok(message) => (true, format!("{}: {message}", t(cx, "settings.tunnelsTestSuccess"))),
                    Err(error) => {
                        let message = translate_backend_error(&translate, error);
                        (false, t_args(cx, "settings.tunnelsTestFailed", &[("message", &message)]).to_string())
                    }
                };
                if let Some(tab) = this.tunnels_tab.as_mut() {
                    tab.finish_test(request, outcome);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// `browseSshKeyPath`: the platform "Open" panel for one file, into the profile that was
    /// selected when the button was clicked.
    fn browse_tunnel_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.tunnels_tab.as_ref().and_then(|tab| tab.selected_id().map(str::to_string)) else {
            return;
        };
        let receiver =
            cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: false, prompt: None });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = receiver.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            let path = path.to_string_lossy().into_owned();
            let _ = this.update(cx, |this, cx| {
                if let Some(tab) = this.tunnels_tab.as_mut() {
                    if let Some(TransportLayerConfig::Ssh(ssh)) =
                        tab.draft.iter_mut().find(|profile| profile.id() == id)
                    {
                        ssh.key_path = path;
                    }
                    if tab.selected_id() == Some(id.as_str()) {
                        tab.invalidate_test();
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Puts the selected profile's values into the inputs whose text no longer means them.
    fn sync_tunnel_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tunnels_tab.as_ref() else { return };
        let profile = tab.selected().cloned();
        let updates: Vec<(Entity<InputState>, String)> = tab
            .inputs
            .iter()
            .filter_map(|(field, input)| {
                let model = profile.as_ref().and_then(|p| field_text(p, *field)).unwrap_or_default();
                let shown = input.read(cx).value().to_string();
                (!shows(*field, &shown, &model)).then(|| (input.clone(), model))
            })
            .collect();
        for (input, text) in updates {
            input.update(cx, |input, cx| input.set_value(text, window, cx));
        }
    }

    /// The Tunnels section (`EditorSettingsDialog.vue:9302` over `TunnelProfileManager.vue`).
    pub(super) fn render_tunnels(
        &mut self,
        window: &mut Window,
        theme: &DbxTheme,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        self.ensure_tunnels_tab(window, cx);
        self.sync_tunnel_inputs(window, cx);
        let Some(tab) = self.tunnels_tab.as_ref() else { return div().id("settings-tunnels") };
        let draft = tab.draft.clone();
        let selected = tab.selected().cloned();
        let selected_id = tab.selected.clone();
        let (dirty, saving, testing) = (tab.is_dirty(), tab.saving, tab.testing);
        let can_test = tab.can_test();
        let test_result = tab.test_result.clone();
        let input = |field: TunnelField, this: &Self| -> Div {
            let state = this
                .tunnels_tab
                .as_ref()
                .and_then(|tab| tab.inputs.iter().find(|(f, _)| *f == field).map(|(_, input)| input.clone()));
            match state {
                Some(state) => {
                    let control = if field.masked() { password_input(&state) } else { text_input(&state) };
                    div().debug_selector(move || field.selector().into()).w_full().child(control.w_full())
                }
                None => div(),
            }
        };
        let row = |id: &'static str, label: SharedString, control: Div| -> Div {
            dialog_row(id, false, false, form_label(label, true), control)
        };

        // `<p class="text-xs text-muted-foreground">`.
        let description = text_xs(div())
            .debug_selector(|| "tunnels-description".into())
            .text_color(theme.muted_foreground)
            .child(t(cx, "settings.tunnelsDescription"));

        let list = if draft.is_empty() {
            v_flex().gap(ds(8.)).min_w_0().child(
                text_xs(div())
                    .debug_selector(|| "tunnels-empty".into())
                    .rounded(theme.radius_md)
                    .border_1()
                    .border_dashed()
                    .border_color(theme.border)
                    .px(ds(12.))
                    .py(ds(16.))
                    .text_center()
                    .text_color(theme.muted_foreground)
                    .child(t(cx, "settings.tunnelsEmpty")),
            )
        } else {
            let hover = with_opacity(theme.muted, 0.5);
            v_flex().gap(ds(8.)).min_w_0().children(draft.iter().enumerate().map(|(ix, profile)| {
                let id = profile.id().to_string();
                let active = selected_id.as_deref() == Some(id.as_str());
                let selector = format!("tunnel-profile-{ix}");
                let summary = tunnel_profile_summary(profile);
                text_xs(h_flex())
                    .id(("tunnel-profile", ix))
                    .debug_selector(move || selector.clone())
                    .min_h(ds(40.))
                    .gap(ds(8.))
                    .px(ds(12.))
                    .rounded(theme.radius_md)
                    .border_1()
                    .cursor_pointer()
                    .map(|row| {
                        if active {
                            row.border_color(theme.primary).bg(with_opacity(theme.primary, 0.05))
                        } else {
                            row.border_color(theme.border).hover(move |style| style.bg(hover))
                        }
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.tunnels_edit(cx, |tab| tab.select(&id));
                    }))
                    .child(
                        div()
                            .flex_shrink_0()
                            .rounded(ds(4.))
                            .border_1()
                            .border_color(theme.border)
                            .bg(with_opacity(theme.muted, 0.4))
                            .px(ds(6.))
                            .py(ds(2.))
                            .text_size(ds(10.))
                            .line_height(ds(16.))
                            .text_color(theme.muted_foreground)
                            .child(type_label(profile, cx).to_uppercase()),
                    )
                    .child(div().min_w_0().flex_1().truncate().child(display_name(profile, cx)))
                    .child(div().min_w_0().truncate().text_color(theme.muted_foreground).child(summary))
            }))
        };

        let add = |id: &'static str, kind: AddKind, key: &str, cx: &mut Context<Self>| {
            tunnel_button(id, Some(IconName::Plus), t(cx, key), ButtonVariant::Outline, false, theme)
                .on_click(cx.listener(move |this, _, _, cx| this.tunnels_edit(cx, |tab| tab.add_profile(kind))))
        };
        let mut actions = h_flex()
            .flex_wrap()
            .gap(ds(8.))
            .child(add("tunnels-add-ssh", AddKind::Ssh, "settings.tunnelsAddSsh", cx))
            .child(add("tunnels-add-proxy", AddKind::Proxy, "settings.tunnelsAddProxy", cx))
            .child(add("tunnels-add-http", AddKind::Http, "settings.tunnelsAddHttp", cx));
        if selected.is_some() {
            actions = actions.child(
                tunnel_button(
                    "tunnels-delete",
                    Some(IconName::Trash2),
                    t(cx, "settings.tunnelsDelete"),
                    ButtonVariant::Outline,
                    false,
                    theme,
                )
                .on_click(cx.listener(|this, _, _, cx| this.tunnels_edit(cx, TunnelsTab::remove_selected))),
            );
        }

        let mut body = v_flex().gap(ds(16.)).min_w_0();
        if let Some(profile) = &selected {
            body = body.child(row(
                "tunnels-row-name",
                t(cx, "settings.tunnelsProfileName"),
                input(TunnelField::Name, self),
            ));
            body = match profile {
                TransportLayerConfig::Ssh(ssh) => body.children(self.ssh_rows(ssh, &input, &row, theme, cx)),
                TransportLayerConfig::Proxy(proxy) => {
                    let proxy_type = if proxy.proxy_type == ProxyType::Http { "http" } else { "socks5" };
                    let options = vec![
                        (Value::from("socks5"), SharedString::from("SOCKS5")),
                        (Value::from("http"), SharedString::from("HTTP CONNECT")),
                    ];
                    let select = self.form_local_select(
                        "tunnels-proxy-type",
                        Value::from(proxy_type),
                        options,
                        None,
                        |page, value, cx| {
                            let value = value.as_str().unwrap_or("socks5").to_string();
                            page.tunnels_edit(cx, |tab| tab.set_proxy_type(&value));
                        },
                        theme,
                        cx,
                    );
                    body.child(row("tunnels-row-proxy-type", t(cx, "connection.proxyType"), div().child(select)))
                        .child(row(
                            "tunnels-row-proxy-host",
                            t(cx, "connection.proxyHost"),
                            split_controls(input(TunnelField::ProxyHost, self), input(TunnelField::ProxyPort, self)),
                        ))
                        .child(row(
                            "tunnels-row-proxy-username",
                            t(cx, "connection.proxyUsername"),
                            input(TunnelField::ProxyUsername, self),
                        ))
                        .child(row(
                            "tunnels-row-proxy-password",
                            t(cx, "connection.proxyPassword"),
                            input(TunnelField::ProxyPassword, self),
                        ))
                        .child(row(
                            "tunnels-row-proxy-test-target",
                            t(cx, "connection.proxyTestTarget"),
                            input(TunnelField::ProxyTestTarget, self),
                        ))
                }
                TransportLayerConfig::HttpTunnel(_) => body
                    .child(row(
                        "tunnels-row-http-url",
                        t(cx, "connection.httpTunnelUrl"),
                        input(TunnelField::HttpUrl, self),
                    ))
                    .child(row(
                        "tunnels-row-http-token",
                        t(cx, "connection.httpTunnelToken"),
                        input(TunnelField::HttpToken, self),
                    ))
                    .child(row(
                        "tunnels-row-http-timeout",
                        t(cx, "connection.httpTunnelConnectTimeout"),
                        input(TunnelField::HttpTimeout, self),
                    )),
            };
        }

        // Save, Reset, Test and the unsaved hint.
        let save_disabled = !dirty || saving;
        let save = tunnel_button(
            "tunnels-save",
            saving.then_some(IconName::LoaderCircle),
            t(cx, "settings.tunnelsSave"),
            ButtonVariant::Default,
            save_disabled,
            theme,
        )
        .when(!save_disabled, |button| button.on_click(cx.listener(|this, _, _, cx| this.save_tunnels(cx))));
        let reset = tunnel_button(
            "tunnels-reset",
            None,
            t(cx, "settings.tunnelsReset"),
            ButtonVariant::Outline,
            save_disabled,
            theme,
        )
        .when(!save_disabled, |button| {
            button.on_click(cx.listener(|this, _, _, cx| {
                this.tunnels_edit(cx, TunnelsTab::reset_draft);
            }))
        });
        let testable = matches!(selected, Some(TransportLayerConfig::Ssh(_) | TransportLayerConfig::Proxy(_)));
        let test = testable.then(|| {
            let disabled = !can_test;
            tunnel_button(
                "tunnels-test",
                testing.then_some(IconName::LoaderCircle),
                t(cx, if testing { "settings.tunnelsTesting" } else { "settings.tunnelsTest" }),
                ButtonVariant::Outline,
                disabled,
                theme,
            )
            .when(!disabled, |button| button.on_click(cx.listener(|this, _, _, cx| this.test_selected_tunnel(cx))))
        });
        let footer =
            h_flex().flex_wrap().gap(ds(8.)).child(save).child(reset).children(test).children(dirty.then(|| {
                text_xs(div())
                    .debug_selector(|| "tunnels-unsaved-hint".into())
                    .text_color(theme.muted_foreground)
                    .child(t(cx, "settings.tunnelsUnsavedHint"))
            }));
        let result = test_result.map(|(ok, message)| {
            let color = if ok {
                if theme.dark {
                    crate::theme::tailwind("emerald-400")
                } else {
                    crate::theme::tailwind("emerald-600")
                }
            } else {
                gpui_kit::rgb(RED_500)
            };
            text_xs(div()).debug_selector(|| "tunnels-test-result".into()).text_color(color).child(message)
        });

        // `flex flex-col gap-4` of `TunnelProfileManager.vue`, inside the `flex flex-col gap-5 py-2` section.
        let manager = v_flex()
            .gap(ds(16.))
            .min_w_0()
            .child(description)
            .child(list)
            .child(actions)
            .child(body)
            .child(footer)
            .children(result);
        div().id("settings-tunnels").debug_selector(|| "settings-tunnels".into()).py_2().child(manager)
    }

    /// The SSH detail rows (`TunnelProfileManager.vue:230-299`).
    fn ssh_rows(
        &mut self,
        ssh: &SshTunnelConfig,
        input: &dyn Fn(TunnelField, &Self) -> Div,
        row: &dyn Fn(&'static str, SharedString, Div) -> Div,
        theme: &DbxTheme,
        cx: &mut Context<Self>,
    ) -> Vec<Div> {
        let method = if ssh.auth_method.is_empty() { "password" } else { ssh.auth_method.as_str() };
        let key_auth = method == "key" || method == "key+password";
        let mut rows = Vec::new();

        // The host input with its alias suggestions, and the port.
        let suggestions = self.tunnels_tab.as_ref().filter(|tab| tab.host_focused).map(|tab| tab.host_suggestions());
        let host = div().relative().w_full().child(input(TunnelField::SshHost, self)).children(
            suggestions
                .filter(|aliases| !aliases.is_empty())
                .map(|aliases| deferred(self.host_suggestion_list(aliases, theme, cx)).with_priority(1)),
        );
        rows.push(row(
            "tunnels-row-ssh-host",
            t(cx, "connection.sshHost"),
            split_controls(host, input(TunnelField::SshPort, self)),
        ));
        rows.push(row("tunnels-row-ssh-user", t(cx, "connection.sshUser"), input(TunnelField::SshUser, self)));

        let options: Vec<(Value, SharedString)> =
            SSH_AUTH_METHODS.iter().map(|(value, key)| (Value::from(*value), t(cx, key))).collect();
        let select = self.form_local_select(
            "tunnels-ssh-auth-method",
            Value::from(method),
            options,
            None,
            |page, value, cx| {
                let value = value.as_str().unwrap_or("password").to_string();
                page.tunnels_edit(cx, |tab| tab.set_auth_method(&value));
            },
            theme,
            cx,
        );
        rows.push(row("tunnels-row-ssh-auth", t(cx, "connection.sshAuthMethod"), div().child(select)));

        if method == "password" || method == "key+password" {
            rows.push(row(
                "tunnels-row-ssh-password",
                t(cx, "connection.sshPassword"),
                input(TunnelField::SshPassword, self),
            ));
        }
        if key_auth {
            let browse = browse_button(
                "tunnels-browse-ssh-key",
                t(cx, "connection.sshKeyPathBrowse"),
                false,
                theme,
                cx.listener(|this, _: &ClickEvent, window, cx| this.browse_tunnel_key(window, cx)),
            );
            let control =
                h_flex().gap(ds(4.)).child(div().flex_1().child(input(TunnelField::SshKeyPath, self))).child(browse);
            rows.push(row("tunnels-row-ssh-key-path", t(cx, "connection.sshKeyPath"), div().child(control)));
            rows.push(row(
                "tunnels-row-ssh-key-passphrase",
                t(cx, "connection.sshKeyPassphrase"),
                input(TunnelField::SshKeyPassphrase, self),
            ));
        }
        if method == "none" {
            rows.push(dialog_row(
                "tunnels-row-ssh-none-hint",
                false,
                false,
                div(),
                text_xs(div()).text_color(theme.muted_foreground).child(t(cx, "connection.sshAuthMethodNoneHint")),
            ));
        }
        if method == "agent" {
            rows.push(row(
                "tunnels-row-ssh-agent-sock",
                t(cx, "connection.sshAgentSockPath"),
                input(TunnelField::SshAgentSock, self),
            ));
        }
        let this = cx.entity().downgrade();
        let expose = ssh.expose_lan;
        rows.push(dialog_row(
            "tunnels-row-ssh-expose-lan",
            false,
            false,
            div(),
            div().child(checkbox_label(
                "tunnels-ssh-expose-lan",
                expose,
                false,
                false,
                t(cx, "connection.sshExposeLan"),
                theme,
                move |_, cx| {
                    let _ = this.update(cx, |this, cx| this.tunnels_edit(cx, |tab| tab.set_expose_lan(!expose)));
                },
            )),
        ));
        rows.push(row(
            "tunnels-row-ssh-timeout",
            t(cx, "connection.sshConnectTimeout"),
            input(TunnelField::SshTimeout, self),
        ));
        rows
    }

    /// The `<datalist>` of the SSH host input: the aliases that contain the typed text, below it.
    fn host_suggestion_list(&self, aliases: Vec<String>, theme: &DbxTheme, cx: &mut Context<Self>) -> Div {
        let (surface, border, _) = menu_chrome(theme);
        let hover = theme.accent;
        let hover_fg = theme.accent_foreground;
        v_flex()
            .debug_selector(|| "tunnels-ssh-host-suggestions".into())
            .absolute()
            .top(ds(34.))
            .left_0()
            .w_full()
            .max_h(ds(192.))
            .overflow_y_hidden()
            .p_1()
            .rounded(theme.radius_md)
            .border_1()
            .border_color(border)
            .bg(surface)
            .text_color(theme.popover_foreground)
            .occlude()
            .children(aliases.into_iter().enumerate().map(|(ix, alias)| {
                let selector = format!("tunnels-ssh-host-suggestion-{ix}");
                text_sm(div())
                    .id(("tunnels-ssh-host-suggestion", ix))
                    .debug_selector(move || selector.clone())
                    .px_2()
                    .py(ds(4.))
                    .rounded(theme.radius_md)
                    .cursor_pointer()
                    .hover(move |style| style.bg(hover).text_color(hover_fg))
                    .child(alias.clone())
                    .on_mouse_down(
                        gpui_kit::MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            this.tunnels_edit(cx, |tab| {
                                tab.edit_field(TunnelField::SshHost, &alias);
                                tab.host_focused = false;
                            });
                        }),
                    )
            }))
    }
}

/// `Button size="sm"` (`h-7 gap-1 px-2.5 text-[0.8rem]`), outline or default, with an optional
/// leading 14 px icon at `mr-1.5`.
fn tunnel_button(
    id: &'static str,
    leading: Option<IconName>,
    label: SharedString,
    variant: ButtonVariant,
    disabled: bool,
    theme: &DbxTheme,
) -> Stateful<Div> {
    let color = if variant == ButtonVariant::Default { theme.primary_foreground } else { theme.foreground };
    button_frame(id, variant, disabled, theme)
        .h(ds(28.))
        .px(ds(10.))
        .gap(ds(4.))
        .text_size(ds(12.8))
        .line_height(ds(16.))
        .when_some(leading, |button, name| button.child(icon(name, 14., color).mr(ds(6.))))
        .child(label)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use gpui_kit::{Modifiers, TestAppContext, VisualTestContext};
    use serde_json::json;

    use super::*;
    use crate::connections::ssh_hosts::SshConfigPath;
    use crate::query::query_surface::tests::wait_until;
    use crate::workspace::Workspace;

    fn ssh(id: &str, host: &str) -> TransportLayerConfig {
        let mut profile = create_tunnel_profile("ssh");
        if let TransportLayerConfig::Ssh(layer) = &mut profile {
            layer.id = id.into();
            layer.host = host.into();
        }
        profile
    }

    fn proxy(id: &str, host: &str, port: u16) -> TransportLayerConfig {
        let mut profile = create_tunnel_profile("proxy");
        if let TransportLayerConfig::Proxy(layer) = &mut profile {
            layer.id = id.into();
            layer.host = host.into();
            layer.port = port;
        }
        profile
    }

    // ------------------------------------------------------------------------ the model

    #[test]
    fn fields_read_and_write_each_profile_type() {
        let mut profile = ssh("a", "h.example.test");
        assert_eq!(field_text(&profile, TunnelField::SshHost).as_deref(), Some("h.example.test"));
        assert_eq!(field_text(&profile, TunnelField::SshPort).as_deref(), Some("22"));
        assert_eq!(field_text(&profile, TunnelField::ProxyHost), None, "another type");
        assert!(apply_text(&mut profile, TunnelField::SshPort, "2222"));
        assert!(apply_text(&mut profile, TunnelField::SshPort, "x"), "text that is no number changes nothing");
        assert_eq!(field_text(&profile, TunnelField::SshPort).as_deref(), Some("2222"));
        assert!(apply_text(&mut profile, TunnelField::SshTimeout, ""), "an emptied input is 0");
        assert_eq!(field_text(&profile, TunnelField::SshTimeout).as_deref(), Some("0"));
        assert!(!apply_text(&mut profile, TunnelField::HttpUrl, "u"));
        // `v-model` of an untouched `test_target` stays unset.
        let mut proxy = proxy("p", "p.example.test", 1080);
        apply_text(&mut proxy, TunnelField::ProxyTestTarget, "");
        assert!(matches!(&proxy, TransportLayerConfig::Proxy(p) if p.test_target.is_none()));
        apply_text(&mut proxy, TunnelField::ProxyTestTarget, "db.example.test:5432");
        assert_eq!(field_text(&proxy, TunnelField::ProxyTestTarget).as_deref(), Some("db.example.test:5432"));
        // The inputs show a number input's `0` for an emptied box.
        assert!(shows(TunnelField::SshPort, "", "0") && !shows(TunnelField::SshPort, "", "22"));
        assert!(shows(TunnelField::SshHost, "a", "a") && !shows(TunnelField::SshHost, "", "a"));
    }

    #[test]
    fn list_edits_follow_vue() {
        let mut tab = TunnelsTab::with_profiles(vec![ssh("a", "one"), ssh("b", "two")]);
        assert_eq!(tab.selected_id(), Some("a"), "the first profile is selected");
        assert!(!tab.is_dirty());
        tab.add_profile(AddKind::Proxy);
        assert!(tab.is_dirty());
        assert!(matches!(tab.selected(), Some(TransportLayerConfig::Proxy(p)) if p.port == 1080));
        tab.add_profile(AddKind::Http);
        assert!(matches!(tab.selected(), Some(TransportLayerConfig::HttpTunnel(h)) if h.connect_timeout_secs == 10));
        assert_eq!(tab.draft().len(), 4);
        tab.remove_selected();
        assert_eq!(tab.selected_id(), Some("a"), "the first one is selected after a delete");
        tab.select("b");
        tab.reset_draft();
        assert_eq!(tab.draft().len(), 2, "Reset puts the saved list back");
        assert_eq!(tab.selected_id(), Some("b"), "the selection stays when it still exists");
        assert!(!tab.is_dirty());
        tab.remove_selected();
        tab.remove_selected();
        assert!(tab.selected().is_none() && tab.draft().is_empty());
    }

    #[test]
    fn ssh_alias_prefills_the_selected_profile() {
        let mut tab = TunnelsTab::with_profiles(vec![ssh("a", "")]);
        tab.hosts = vec![SshConfigHostEntry {
            alias: "prod".into(),
            host_name: None,
            port: Some(2200),
            user: Some("deploy".into()),
            identity_file: Some("~/.ssh/prod".into()),
            proxy_jump: None,
        }];
        assert_eq!(tab.host_suggestions(), ["prod"]);
        tab.edit_field(TunnelField::SshHost, "prod");
        let Some(TransportLayerConfig::Ssh(layer)) = tab.selected() else { panic!("ssh") };
        assert_eq!((layer.user.as_str(), layer.port, layer.key_path.as_str()), ("deploy", 2200, "~/.ssh/prod"));
        assert_eq!(layer.auth_method, "key", "an identity file switches a password profile to key");
        assert!(tab.host_suggestions().is_empty(), "an alias typed in full leaves nothing to offer");
    }

    #[test]
    fn auth_method_clears_the_credentials_it_does_not_use() {
        let mut tab = TunnelsTab::with_profiles(vec![ssh("a", "h")]);
        tab.edit_field(TunnelField::SshPassword, "secret-1");
        tab.set_auth_method("key");
        let Some(TransportLayerConfig::Ssh(layer)) = tab.selected() else { panic!("ssh") };
        assert_eq!((layer.auth_method.as_str(), layer.password.as_str()), ("key", ""));
        tab.set_auth_method("agent");
        let Some(TransportLayerConfig::Ssh(layer)) = tab.selected() else { panic!("ssh") };
        assert!(layer.use_ssh_agent);
    }

    #[test]
    fn stale_tunnel_test_result_ignored() {
        let mut tab = TunnelsTab::with_profiles(vec![ssh("a", "one"), ssh("b", "two")]);
        // A result that is still current is shown.
        let (request, profile) = tab.begin_test().expect("starts");
        assert!(matches!(&profile, TransportLayerConfig::Ssh(l) if l.host == "one"));
        assert!(tab.is_testing() && tab.begin_test().is_none(), "one test at a time");
        assert!(tab.finish_test(request, (true, "fine".into())));
        assert_eq!(tab.test_result(), Some(&(true, "fine".into())));
        assert!(!tab.is_testing());
        // An edit meanwhile drops it.
        let (request, _) = tab.begin_test().expect("starts");
        tab.edit_field(TunnelField::SshUser, "other");
        assert!(!tab.is_testing(), "the edit ends the running test");
        assert!(!tab.finish_test(request, (true, "late".into())));
        assert!(tab.test_result().is_none());
        // So does selecting another profile.
        let (request, _) = tab.begin_test().expect("starts");
        tab.select("b");
        assert!(!tab.finish_test(request, (false, "late".into())));
        assert!(tab.test_result().is_none());
        // And a newer request supersedes an older one.
        let (first, _) = tab.begin_test().expect("starts");
        tab.invalidate_test();
        let (second, _) = tab.begin_test().expect("starts");
        assert!(!tab.finish_test(first, (true, "old".into())));
        assert!(tab.finish_test(second, (true, "new".into())));
        // HTTP profiles have no test.
        tab.add_profile(AddKind::Http);
        assert!(tab.begin_test().is_none() && !tab.can_test());
        // Test needs a host.
        tab.select("a");
        tab.edit_field(TunnelField::SshHost, "  ");
        assert!(!tab.can_test());
    }

    // ------------------------------------------------------------------------ the page

    /// A workspace with Settings open on Tunnels, `~/.ssh/config` replaced by a temp file.
    fn open_tunnels(
        cx: &mut TestAppContext,
        dir: &tempfile::TempDir,
        ssh_config: &str,
    ) -> (Entity<Workspace>, VisualTestContext, Entity<SettingsPage>) {
        let (workspace, mut cx) = crate::workspace::tests::setup(cx, dir, |_| {});
        // `InputEvent::Focus` only fires in an active window.
        cx.update(|window, _| window.activate_window());
        let path = dir.path().join("ssh_config");
        std::fs::write(&path, ssh_config).unwrap();
        cx.update(|_, cx| cx.set_global(SshConfigPath(path.display().to_string())));
        cx.update(|_, cx| {
            workspace.update(cx, |workspace, cx| workspace.open_settings_at(SettingsCategory::Tunnels, cx))
        });
        cx.run_until_parked();
        let page = cx.update(|_, cx| {
            workspace.read(cx).editor_group().read(cx).settings_page().cloned().expect("settings page")
        });
        wait_until(&mut cx, |cx| cx.update(|_, cx| page.read(cx).tunnels_tab().is_some_and(|tab| tab.is_loaded())));
        (workspace, cx, page)
    }

    fn click(cx: &mut VisualTestContext, selector: &'static str) {
        let bounds = cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} not rendered"));
        cx.simulate_click(bounds.center(), Modifiers::none());
        cx.run_until_parked();
    }

    fn with_tab<R>(cx: &mut VisualTestContext, page: &Entity<SettingsPage>, f: impl FnOnce(&mut TunnelsTab) -> R) -> R {
        cx.update(|_, cx| {
            page.update(cx, |page, cx| {
                let result = f(page.tunnels_tab.as_mut().expect("tunnels tab"));
                cx.notify();
                result
            })
        })
    }

    fn read_tab<R>(cx: &mut VisualTestContext, page: &Entity<SettingsPage>, f: impl FnOnce(&TunnelsTab) -> R) -> R {
        cx.update(|_, cx| f(page.read(cx).tunnels_tab().expect("tunnels tab")))
    }

    #[gpui_kit::test]
    fn tunnels_page_opens_on_its_nav_entry_without_an_apply_footer(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (_workspace, mut cx, page) = open_tunnels(cx, &dir, "");
        assert_eq!(cx.update(|_, cx| page.read(cx).active_category()), SettingsCategory::Tunnels);
        assert!(cx.debug_bounds("settings-tunnels").is_some());
        assert!(cx.debug_bounds("settings-apply").is_none() && cx.debug_bounds("settings-reset-defaults").is_none());
        assert!(cx.debug_bounds("tunnels-empty").is_some(), "no profiles yet");
        // The nav entry is built (not drawn at half opacity) and the description shows.
        assert!(SettingsCategory::Tunnels.built() && !SettingsCategory::Tunnels.has_apply_footer());
        assert!(cx.debug_bounds("tunnels-description").is_some());
        // Add buttons, no Delete until something is selected; Save and Reset are disabled (not dirty).
        for id in ["tunnels-add-ssh", "tunnels-add-proxy", "tunnels-add-http", "tunnels-save", "tunnels-reset"] {
            assert!(cx.debug_bounds(id).is_some(), "{id}");
        }
        assert!(cx.debug_bounds("tunnels-delete").is_none() && cx.debug_bounds("tunnels-test").is_none());
        assert!(cx.debug_bounds("tunnels-unsaved-hint").is_none());
    }

    #[gpui_kit::test]
    fn tunnels_page_save_reset_test_and_unsaved_hint(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx, page) = open_tunnels(cx, &dir, "");

        // Add SSH: the row, the detail form and the unsaved hint show.
        click(&mut cx, "tunnels-add-ssh");
        assert!(cx.debug_bounds("tunnel-profile-0").is_some() && cx.debug_bounds("tunnels-delete").is_some());
        assert!(cx.debug_bounds("tunnels-unsaved-hint").is_some());
        for id in
            ["tunnels-name", "tunnels-ssh-host", "tunnels-ssh-port", "tunnels-ssh-user", "tunnels-ssh-auth-method"]
        {
            assert!(cx.debug_bounds(id).is_some(), "{id}");
        }
        assert!(cx.debug_bounds("tunnels-ssh-password").is_some(), "password auth shows the password");
        assert!(cx.debug_bounds("tunnels-ssh-key-path").is_none(), "and not the key");
        assert!(cx.debug_bounds("tunnels-test").is_some());

        // Typing into an input writes the draft.
        click(&mut cx, "tunnels-name");
        cx.simulate_input("Bastion");
        cx.run_until_parked();
        assert_eq!(
            read_tab(&mut cx, &page, |tab| tab.selected().map(|p| p.name().to_string())).as_deref(),
            Some("Bastion")
        );
        let id = read_tab(&mut cx, &page, |tab| tab.selected_id().unwrap().to_string());
        with_tab(&mut cx, &page, |tab| {
            tab.edit_field(TunnelField::SshHost, "bastion.example.test");
            tab.edit_field(TunnelField::SshPassword, "tunnel-pass-1");
        });
        cx.run_until_parked();

        // Reset throws the draft away.
        click(&mut cx, "tunnels-reset");
        assert!(read_tab(&mut cx, &page, |tab| tab.draft().is_empty()));
        assert!(cx.debug_bounds("tunnels-unsaved-hint").is_none() && cx.debug_bounds("tunnels-empty").is_some());

        // Add again, fill, Save: the hint goes, the secret is in the store and not in Storage.
        click(&mut cx, "tunnels-add-ssh");
        let id2 = read_tab(&mut cx, &page, |tab| tab.selected_id().unwrap().to_string());
        assert_ne!(id, id2);
        with_tab(&mut cx, &page, |tab| {
            tab.edit_field(TunnelField::Name, "Bastion");
            tab.edit_field(TunnelField::SshHost, "bastion.example.test");
            tab.edit_field(TunnelField::SshPassword, "tunnel-pass-1");
        });
        cx.run_until_parked();
        click(&mut cx, "tunnels-save");
        wait_until(&mut cx, |cx| read_tab(cx, &page, |tab| !tab.is_saving() && !tab.is_dirty()));
        assert!(cx.debug_bounds("tunnels-unsaved-hint").is_none());
        let services = cx.update(|_, cx| cx.global::<Services>().clone());
        let stored = crate::services::runtime()
            .unwrap()
            .block_on(services.storage.load_tunnel_profiles())
            .expect("stored profiles");
        assert_eq!(stored.len(), 1);
        assert!(
            matches!(&stored[0], TransportLayerConfig::Ssh(l) if l.password.is_empty() && l.host == "bastion.example.test")
        );
        let vault = services.secrets().lock().unwrap();
        assert_eq!(vault.load(&format!("tunnel_profile:{id2}:password")).unwrap().as_deref(), Some("tunnel-pass-1"));
        drop(vault);

        // Test: a proxy that refuses the connection on localhost reports its failure (and Save was
        // disabled while the list was clean).
        click(&mut cx, "tunnels-add-proxy");
        with_tab(&mut cx, &page, |tab| {
            tab.edit_field(TunnelField::ProxyHost, "127.0.0.1");
            tab.edit_field(TunnelField::ProxyPort, "1");
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("tunnels-proxy-type").is_some() && cx.debug_bounds("tunnels-test").is_some());
        click(&mut cx, "tunnels-test");
        wait_until(&mut cx, |cx| read_tab(cx, &page, |tab| tab.test_result().is_some()));
        let (ok, message) = read_tab(&mut cx, &page, |tab| tab.test_result().cloned().unwrap());
        assert!(!ok);
        assert!(message.starts_with(
            &cx.update(|_, cx| t_args(cx, "settings.tunnelsTestFailed", &[("message", "")]).to_string())[..8]
        ));
        assert!(cx.debug_bounds("tunnels-test-result").is_some());
        // Editing the profile drops the shown result.
        with_tab(&mut cx, &page, |tab| tab.edit_field(TunnelField::ProxyPort, "2"));
        cx.run_until_parked();
        assert!(cx.debug_bounds("tunnels-test-result").is_none());
        drop(workspace);
    }

    #[gpui_kit::test]
    fn a_running_test_is_dropped_when_the_profile_changes(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (_workspace, mut cx, page) = open_tunnels(cx, &dir, "");
        click(&mut cx, "tunnels-add-proxy");
        with_tab(&mut cx, &page, |tab| {
            tab.edit_field(TunnelField::ProxyHost, "127.0.0.1");
            tab.edit_field(TunnelField::ProxyPort, "1");
        });
        cx.run_until_parked();
        cx.update(|_, cx| page.update(cx, |page, cx| page.test_selected_tunnel(cx)));
        assert!(read_tab(&mut cx, &page, |tab| tab.is_testing()));
        // The edit lands before the runtime's answer can be applied.
        with_tab(&mut cx, &page, |tab| tab.edit_field(TunnelField::ProxyPort, "2"));
        for _ in 0..30 {
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(read_tab(&mut cx, &page, |tab| tab.test_result().is_none() && !tab.is_testing()));
    }

    #[gpui_kit::test]
    fn ssh_host_input_suggests_the_aliases_of_the_config_file(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let config = "Host prod-db\n  HostName 10.0.0.1\n  User deploy\nHost staging\n  HostName 10.0.0.2\n";
        let (_workspace, mut cx, page) = open_tunnels(cx, &dir, config);
        wait_until(&mut cx, |cx| read_tab(cx, &page, |tab| !tab.hosts().is_empty()));
        assert_eq!(
            read_tab(&mut cx, &page, |tab| crate::connections::ssh_hosts::aliases(tab.hosts())),
            ["prod-db", "staging"]
        );
        click(&mut cx, "tunnels-add-ssh");
        click(&mut cx, "tunnels-ssh-host");
        assert!(cx.debug_bounds("tunnels-ssh-host-suggestions").is_some(), "both aliases while the box is empty");
        assert!(cx.debug_bounds("tunnels-ssh-host-suggestion-1").is_some());
        cx.simulate_input("prod");
        cx.run_until_parked();
        assert!(cx.debug_bounds("tunnels-ssh-host-suggestion-0").is_some());
        assert!(cx.debug_bounds("tunnels-ssh-host-suggestion-1").is_none(), "filtered by what is typed");
        click(&mut cx, "tunnels-ssh-host-suggestion-0");
        let (host, user) = read_tab(&mut cx, &page, |tab| match tab.selected() {
            Some(TransportLayerConfig::Ssh(l)) => (l.host.clone(), l.user.clone()),
            _ => panic!("ssh"),
        });
        assert_eq!((host.as_str(), user.as_str()), ("prod-db", "deploy"), "the alias prefills the user");
    }

    #[gpui_kit::test]
    fn deleting_a_profile_removes_it_and_save_forgets_its_secret(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (_workspace, mut cx, page) = open_tunnels(cx, &dir, "");
        click(&mut cx, "tunnels-add-http");
        let id = read_tab(&mut cx, &page, |tab| tab.selected_id().unwrap().to_string());
        with_tab(&mut cx, &page, |tab| {
            tab.edit_field(TunnelField::HttpUrl, "https://dbx.example.test/t.php");
            tab.edit_field(TunnelField::HttpToken, "http-token-1");
        });
        cx.run_until_parked();
        click(&mut cx, "tunnels-save");
        wait_until(&mut cx, |cx| read_tab(cx, &page, |tab| !tab.is_saving() && !tab.is_dirty()));
        let services = cx.update(|_, cx| cx.global::<Services>().clone());
        let account = format!("tunnel_profile:{id}:token");
        assert_eq!(services.secrets().lock().unwrap().load(&account).unwrap().as_deref(), Some("http-token-1"));
        click(&mut cx, "tunnels-delete");
        assert!(cx.debug_bounds("tunnels-empty").is_some());
        click(&mut cx, "tunnels-save");
        wait_until(&mut cx, |cx| read_tab(cx, &page, |tab| !tab.is_saving() && !tab.is_dirty()));
        assert_eq!(
            services.secrets().lock().unwrap().load(&account).unwrap(),
            None,
            "a deleted profile's secret is removed"
        );
        let _ = json!(null);
    }
}
