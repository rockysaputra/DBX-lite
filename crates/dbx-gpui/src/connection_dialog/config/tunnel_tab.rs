//! The Tunnel / Proxy tab (`ConnectionDialog.vue` CD:8676-8924):
//!
//! - the hop strip (CD:8678-8747): the path `DBX > layers > host` (`transportPathSegments`
//!   CD:2761-2764), one row per layer (grip, number, enabled box, name, move up / down; rows
//!   drag to reorder), and Add SSH / Proxy / HTTP tunnel, Duplicate, Delete. SQLite offers SSH
//!   only (`sqliteSshOnlyTransport` CD:3182);
//! - the selected layer's form (CD:8749-8913): name, tunnel profile (CD:8754-8770, with the
//!   "Manage" button that closes the dialog and opens Settings → Tunnels), the managed /
//!   missing note, Type, then the SSH, Proxy or HTTP tunnel fields, disabled while the layer is
//!   unticked;
//! - Test SSH tunnel (CD:8914-8923) when an enabled SSH layer exists.
//!
//! The layer editing lives on `ConnectionForm` (`add_hop`, `move_hop`, …); the option labels
//! follow `lib/connection/tunnelProfiles.ts` (`tunnelProfileSummary`) and CD:2723-2760.

use crate::workspace::metrics::ds;
use dbx_core::models::connection::TransportLayerConfig;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{div, prelude::*, rgb, AnyElement, App, ClickEvent, Context, IntoElement, Render, SharedString, Window};

use super::super::dialog::{ConnectionDialog, ConnectionDialogEvent};
use super::super::widgets::{
    checkbox_label, form_label, form_row, icon, icon_button, native_checkbox, password_input, small_button,
    split_controls, text_input, ButtonVariant,
};
use super::{parse_number, BrowseTarget, Choice, Field, SelectField};
use crate::connections::form::{ConnectionForm, HopType};
use crate::connections::rules::transport_layer_default_name;
use crate::connections::type_options::tunnel_profile_summary;
use crate::i18n::{t, t_args};
use crate::icons::IconName;
use crate::theme::{with_opacity, DbxTheme};
use crate::workspace::with_tooltip;

/// The SSH auth method options (CD:8812-8816).
pub const SSH_AUTH_METHODS: [(&str, &str); 5] = [
    ("password", "connection.sshAuthMethodPassword"),
    ("key", "connection.sshAuthMethodKey"),
    ("key+password", "connection.sshAuthMethodKeyPassword"),
    ("agent", "connection.sshUseAgent"),
    ("none", "connection.sshAuthMethodNone"),
];
/// `text-red-500`.
use crate::connection_dialog::widgets::RED_500;

/// `tunnelProfileOptionLabel` CD:2723-2727.
fn profile_option_label(profile: &TransportLayerConfig) -> String {
    let summary = tunnel_profile_summary(profile);
    let name = profile.name().trim();
    match (name.is_empty(), summary.is_empty()) {
        (true, true) => profile.id().to_string(),
        (true, false) => summary,
        (false, true) => profile.name().to_string(),
        (false, false) => format!("{} ({summary})", profile.name()),
    }
}

/// The tunnel profile select's options: "Custom", then each profile (CD:8761-8764).
pub(crate) fn profile_choices(profiles: &[TransportLayerConfig], cx: &App) -> Vec<Choice> {
    let mut choices = vec![Choice { value: "custom".into(), label: t(cx, "connection.tunnelProfileCustom") }];
    choices.extend(
        profiles.iter().map(|p| Choice { value: p.id().to_string().into(), label: profile_option_label(p).into() }),
    );
    choices
}

pub(super) fn placeholder(field: Field, cx: &App) -> Option<SharedString> {
    let key = match field {
        Field::HopName => "connection.sshHopNamePlaceholder",
        Field::SshHost => "connection.sshHostPlaceholder",
        Field::SshKeyPassphrase => "connection.sshKeyPassphrasePlaceholder",
        Field::SshPassword => "connection.sshPasswordPlaceholder",
        Field::SshAgentSockPath => "connection.sshAgentSockPathPlaceholder",
        Field::ProxyUsername => "connection.proxyUsernamePlaceholder",
        Field::ProxyPassword => "connection.proxyPasswordPlaceholder",
        Field::HttpTunnelToken => "connection.httpTunnelTokenPlaceholder",
        // Literal placeholders in the template.
        Field::SshUser => return Some("root".into()),
        Field::SshKeyPath => return Some("~/.ssh/id_rsa".into()),
        Field::ProxyHost => return Some("127.0.0.1".into()),
        Field::HttpTunnelUrl => return Some("https://dbx.example.com/dbx_tunnel.php".into()),
        _ => return None,
    };
    Some(t(cx, key))
}

fn is_hop_field(field: Field) -> bool {
    matches!(
        field,
        Field::HopName
            | Field::SshHost
            | Field::SshPort
            | Field::SshUser
            | Field::SshKeyPath
            | Field::SshKeyPassphrase
            | Field::SshPassword
            | Field::SshAgentSockPath
            | Field::SshConnectTimeout
            | Field::ProxyHost
            | Field::ProxyPort
            | Field::ProxyUsername
            | Field::ProxyPassword
            | Field::HttpTunnelUrl
            | Field::HttpTunnelToken
            | Field::HttpTunnelConnectTimeout
    )
}

/// The selected layer's value for a hop field (empty when the layer is of another type).
pub(super) fn value(form: &ConnectionForm, field: Field) -> Option<String> {
    if !is_hop_field(field) {
        return None;
    }
    let Some(layer) = form.selected_hop_index().map(|ix| &form.config.transport_layers[ix]) else {
        return Some(String::new());
    };
    if field == Field::HopName {
        return Some(layer.name().to_string());
    }
    Some(match (layer, field) {
        (TransportLayerConfig::Ssh(ssh), Field::SshHost) => ssh.host.clone(),
        (TransportLayerConfig::Ssh(ssh), Field::SshPort) => ssh.port.to_string(),
        (TransportLayerConfig::Ssh(ssh), Field::SshUser) => ssh.user.clone(),
        (TransportLayerConfig::Ssh(ssh), Field::SshKeyPath) => ssh.key_path.clone(),
        (TransportLayerConfig::Ssh(ssh), Field::SshKeyPassphrase) => ssh.key_passphrase.clone(),
        (TransportLayerConfig::Ssh(ssh), Field::SshPassword) => ssh.password.clone(),
        (TransportLayerConfig::Ssh(ssh), Field::SshAgentSockPath) => ssh.ssh_agent_sock_path.clone(),
        (TransportLayerConfig::Ssh(ssh), Field::SshConnectTimeout) => ssh.connect_timeout_secs.to_string(),
        (TransportLayerConfig::Proxy(proxy), Field::ProxyHost) => proxy.host.clone(),
        (TransportLayerConfig::Proxy(proxy), Field::ProxyPort) => proxy.port.to_string(),
        (TransportLayerConfig::Proxy(proxy), Field::ProxyUsername) => proxy.username.clone(),
        (TransportLayerConfig::Proxy(proxy), Field::ProxyPassword) => proxy.password.clone(),
        (TransportLayerConfig::HttpTunnel(http), Field::HttpTunnelUrl) => http.url.clone(),
        (TransportLayerConfig::HttpTunnel(http), Field::HttpTunnelToken) => http.token.clone(),
        (TransportLayerConfig::HttpTunnel(http), Field::HttpTunnelConnectTimeout) => {
            http.connect_timeout_secs.to_string()
        }
        _ => String::new(),
    })
}

/// Writes a hop field into the selected layer (`v-model` on `selectedSshLayer.*`, …).
pub(super) fn apply(form: &mut ConnectionForm, field: Field, value: &str) -> bool {
    if !is_hop_field(field) {
        return false;
    }
    let Some(index) = form.selected_hop_index() else { return true };
    let number = || if value.trim().is_empty() { Some(0) } else { parse_number(value) };
    let port = || number().and_then(|n| u16::try_from(n).ok());
    let text = value.to_string();
    match (&mut form.config.transport_layers[index], field) {
        (TransportLayerConfig::Ssh(l), Field::HopName) => l.name = text,
        (TransportLayerConfig::Proxy(l), Field::HopName) => l.name = text,
        (TransportLayerConfig::HttpTunnel(l), Field::HopName) => l.name = text,
        (TransportLayerConfig::Ssh(ssh), Field::SshHost) => ssh.host = text,
        (TransportLayerConfig::Ssh(ssh), Field::SshPort) => {
            if let Some(port) = port() {
                ssh.port = port;
            }
        }
        (TransportLayerConfig::Ssh(ssh), Field::SshUser) => ssh.user = text,
        (TransportLayerConfig::Ssh(ssh), Field::SshKeyPath) => ssh.key_path = text,
        (TransportLayerConfig::Ssh(ssh), Field::SshKeyPassphrase) => ssh.key_passphrase = text,
        (TransportLayerConfig::Ssh(ssh), Field::SshPassword) => ssh.password = text,
        (TransportLayerConfig::Ssh(ssh), Field::SshAgentSockPath) => ssh.ssh_agent_sock_path = text,
        (TransportLayerConfig::Ssh(ssh), Field::SshConnectTimeout) => {
            if let Some(n) = number() {
                ssh.connect_timeout_secs = n;
            }
        }
        (TransportLayerConfig::Proxy(proxy), Field::ProxyHost) => proxy.host = text,
        (TransportLayerConfig::Proxy(proxy), Field::ProxyPort) => {
            if let Some(port) = port() {
                proxy.port = port;
            }
        }
        (TransportLayerConfig::Proxy(proxy), Field::ProxyUsername) => proxy.username = text,
        (TransportLayerConfig::Proxy(proxy), Field::ProxyPassword) => proxy.password = text,
        (TransportLayerConfig::HttpTunnel(http), Field::HttpTunnelUrl) => http.url = text,
        (TransportLayerConfig::HttpTunnel(http), Field::HttpTunnelToken) => http.token = text,
        (TransportLayerConfig::HttpTunnel(http), Field::HttpTunnelConnectTimeout) => {
            if let Some(n) = number() {
                http.connect_timeout_secs = n;
            }
        }
        _ => {}
    }
    true
}

/// A layer row being dragged (`draggedTransportLayerId`).
#[derive(Clone)]
struct DraggedHop {
    id: String,
    label: SharedString,
}

/// The drag image of a layer row.
struct HopDragPreview {
    label: SharedString,
}

impl Render for HopDragPreview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        div()
            .px(ds(8.))
            .py(ds(4.))
            .rounded(theme.radius_md)
            .border_1()
            .border_color(theme.primary)
            .bg(theme.background)
            .text_size(ds(12.))
            .child(self.label.clone())
    }
}

impl ConnectionDialog {
    /// `emit('openTunnelProfileSettings')` (CD:8766, `App.vue:3879-3882`): `setConnectionDialogOpen(false)`,
    /// then `openSettings('tunnels')` (the workspace's handler of the event).
    pub fn open_tunnel_profile_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.emit(ConnectionDialogEvent::OpenTunnelProfileSettings);
        self.close(window, cx);
    }

    /// The aliases the SSH host input's `<datalist>` offers for its text (`sshConfigHostAliases`): none
    /// while the input has no focus, nothing is left to complete, or the layer is not SSH.
    pub fn ssh_host_suggestions(&self) -> Option<Vec<String>> {
        if !self.ssh_host_focused {
            return None;
        }
        let index = self.form.selected_hop_index()?;
        let TransportLayerConfig::Ssh(ssh) = &self.form.config.transport_layers[index] else { return None };
        let aliases = crate::connections::ssh_hosts::suggestions(&self.ssh_config_hosts, &ssh.host);
        (!aliases.is_empty()).then_some(aliases)
    }

    /// Choosing an alias: the host input takes it (`v-model`) and `@change` prefills the layer.
    pub fn choose_ssh_host_alias(&mut self, alias: &str, cx: &mut Context<Self>) {
        super::apply_field(&mut self.form, Field::SshHost, alias);
        self.apply_ssh_config_prefill(cx);
        cx.notify();
    }

    /// The suggestion list under the SSH host input: `bg-popover` rows, the first `max-h-48` of them.
    fn render_ssh_host_suggestions(
        &self,
        aliases: Vec<String>,
        theme: &DbxTheme,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Div {
        let hover = theme.accent;
        let hover_fg = theme.accent_foreground;
        v_flex()
            .debug_selector(|| "connection-ssh-host-suggestions".into())
            .absolute()
            .top(ds(34.))
            .left_0()
            .w_full()
            .max_h(ds(192.))
            .overflow_y_hidden()
            .p(ds(4.))
            .rounded(theme.radius_md)
            .border_1()
            .border_color(theme.border)
            .bg(theme.popover)
            .text_color(theme.popover_foreground)
            .text_size(ds(14.))
            .line_height(ds(20.))
            .occlude()
            .children(aliases.into_iter().enumerate().map(|(ix, alias)| {
                let selector = format!("connection-ssh-host-suggestion-{ix}");
                div()
                    .id(("connection-ssh-host-suggestion", ix))
                    .debug_selector(move || selector.clone())
                    .px(ds(8.))
                    .py(ds(4.))
                    .rounded(theme.radius_md)
                    .cursor_pointer()
                    .hover(move |style| style.bg(hover).text_color(hover_fg))
                    .child(alias.clone())
                    .on_mouse_down(
                        gpui_kit::MouseButton::Left,
                        cx.listener(move |this, _, _, cx| this.choose_ssh_host_alias(&alias, cx)),
                    )
            }))
    }

    /// `transportLayerDisplayName` CD:2751-2759.
    fn transport_layer_display_name(&self, layer: &TransportLayerConfig, index: usize, cx: &App) -> String {
        let translate = |key: &str, args: &[(&str, &str)]| t_args(cx, key, args).to_string();
        let default_name = || transport_layer_default_name(layer, index, &translate);
        if !layer.profile_id().is_empty() {
            return match self.tunnel_profiles.iter().find(|p| p.id() == layer.profile_id()) {
                Some(profile) => {
                    let summary = tunnel_profile_summary(profile);
                    match (profile.name().trim(), summary.is_empty()) {
                        ("", true) => default_name(),
                        ("", false) => summary,
                        (name, _) => name.to_string(),
                    }
                }
                None => match layer.name().trim() {
                    "" => t(cx, "connection.tunnelProfileMissingName").to_string(),
                    name => name.to_string(),
                },
            };
        }
        let target = match layer {
            TransportLayerConfig::HttpTunnel(http) => http.url.trim().to_string(),
            TransportLayerConfig::Ssh(ssh) => ssh.host.trim().to_string(),
            TransportLayerConfig::Proxy(proxy) => proxy.host.trim().to_string(),
        };
        match (layer.name().trim(), target.is_empty()) {
            ("", true) => default_name(),
            ("", false) => target,
            (name, _) => name.to_string(),
        }
    }

    /// `transportPathSegments` CD:2761-2764: `DBX`, each enabled layer (numbered among the
    /// enabled ones), then the host or "Database".
    pub fn transport_path_segments(&self, cx: &App) -> Vec<String> {
        let enabled: Vec<&TransportLayerConfig> =
            self.form.config.transport_layers.iter().filter(|layer| layer.enabled()).collect();
        let mut segments = vec!["DBX".to_string()];
        segments.extend(enabled.iter().enumerate().map(|(ix, layer)| self.transport_layer_display_name(layer, ix, cx)));
        let host = &self.form.config.host;
        segments.push(if host.is_empty() { "Database".into() } else { host.clone() });
        segments
    }

    /// The Tunnel / Proxy rows; `None` for a row this tab does not draw.
    pub(crate) fn render_transport_row(
        &mut self,
        row: &'static str,
        wide: bool,
        theme: &DbxTheme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let small = |key: &str, cx: &mut Context<Self>| form_label(t(cx, key), true);
        let index = self.form.selected_hop_index();
        let layer = index.map(|ix| self.form.config.transport_layers[ix].clone());
        // `:disabled="selectedSshLayer.enabled === false"` and friends.
        let off = layer.as_ref().is_some_and(|layer| !layer.enabled());
        let input = |field: Field, this: &Self| text_input(this.inputs.input(field)).disabled(off).w_full();
        let password = |field: Field, this: &Self| password_input(this.inputs.input(field)).disabled(off).w_full();
        let this = cx.entity().downgrade();
        let element = match row {
            "connection.sshHops" => {
                form_row(row, wide, true, small(row, cx).pt(ds(8.)), self.render_hop_strip(theme, cx))
            }
            "connection.sshHopName" => {
                form_row(row, wide, false, small(row, cx), text_input(self.inputs.input(Field::HopName)).w_full())
            }
            "connection.tunnelProfile" => {
                // `emit('openTunnelProfileSettings')` (CD:8766): the dialog closes, Settings opens on Tunnels.
                let manage = small_button(
                    "connection-tunnel-profile-manage",
                    None,
                    t(cx, "connection.tunnelProfileManage"),
                    false,
                    theme,
                )
                .on_click(cx.listener(|this, _, window, cx| this.open_tunnel_profile_settings(window, cx)));
                let control = h_flex()
                    .min_w_0()
                    .gap(ds(8.))
                    .child(div().flex_1().min_w_0().child(self.render_select(SelectField::TunnelProfile, false)))
                    .child(manage);
                form_row(row, wide, false, small(row, cx), control)
            }
            "hint:connection.tunnelProfileManaged" => {
                // CD:8771-8780.
                let profile_id = layer.as_ref().map(|l| l.profile_id().to_string()).unwrap_or_default();
                let profile = self.tunnel_profiles.iter().find(|p| p.id() == profile_id).cloned();
                let note = v_flex()
                    .min_w_0()
                    .gap(ds(4.))
                    .rounded(theme.radius_md)
                    .border_1()
                    .border_color(theme.border)
                    .bg(with_opacity(theme.muted, 0.3))
                    .px(ds(12.))
                    .py(ds(8.))
                    .text_size(ds(12.))
                    .line_height(ds(16.))
                    .text_color(theme.muted_foreground);
                let note = match profile {
                    Some(profile) => {
                        let summary = tunnel_profile_summary(&profile);
                        let title =
                            if profile.name().is_empty() { summary.clone() } else { profile.name().to_string() };
                        note.debug_selector(|| "connection-tunnel-profile-managed".into())
                            .child(
                                div()
                                    .truncate()
                                    .font_weight(gpui_kit::FontWeight::MEDIUM)
                                    .text_color(theme.foreground)
                                    .child(title),
                            )
                            .when(!profile.name().is_empty() && !summary.is_empty(), |note| {
                                note.child(div().truncate().child(summary))
                            })
                            .child(t(cx, "connection.tunnelProfileManaged"))
                    }
                    None => note
                        .debug_selector(|| "connection-tunnel-profile-missing".into())
                        .child(div().text_color(rgb(RED_500)).child(t(cx, "connection.tunnelProfileMissing"))),
                };
                form_row(row, wide, true, div(), note)
            }
            // The template's literal "Type" label (CD:8783).
            "text:Type" => form_row(
                row,
                wide,
                false,
                form_label("Type".into(), true),
                self.render_select(SelectField::HopType, false),
            ),
            "connection.sshHost" => {
                // `list="ssh-config-host-aliases"` (CD:8798): the aliases under the input while it has focus.
                let host = div().relative().w_full().child(input(Field::SshHost, self)).children(
                    self.ssh_host_suggestions().filter(|_| !off).map(|aliases| {
                        gpui_kit::deferred(self.render_ssh_host_suggestions(aliases, theme, cx)).with_priority(1)
                    }),
                );
                let controls = split_controls(host, input(Field::SshPort, self));
                form_row(row, wide, false, small(row, cx), controls)
            }
            "connection.sshUser" => form_row(row, wide, false, small(row, cx), input(Field::SshUser, self)),
            "connection.sshAuthMethod" => {
                form_row(row, wide, false, small(row, cx), self.render_select(SelectField::SshAuthMethod, off))
            }
            "connection.sshKeyPath" => {
                let control = self.path_control(
                    Field::SshKeyPath,
                    BrowseTarget::SshKey,
                    "connection-browse-ssh-key",
                    "connection.sshKeyPathBrowse",
                    off,
                    theme,
                    cx,
                );
                form_row(row, wide, false, small(row, cx), control)
            }
            "connection.sshKeyPassphrase" => {
                form_row(row, wide, false, small(row, cx), password(Field::SshKeyPassphrase, self))
            }
            "connection.sshPassword" => form_row(row, wide, false, small(row, cx), password(Field::SshPassword, self)),
            "hint:connection.sshAuthMethodNoneHint" => {
                let text = div()
                    .text_size(ds(12.))
                    .line_height(ds(16.))
                    .text_color(theme.muted_foreground)
                    .child(t(cx, "connection.sshAuthMethodNoneHint"));
                form_row(row, wide, false, div(), text)
            }
            "connection.sshAgentSockPath" => {
                form_row(row, wide, false, small(row, cx), input(Field::SshAgentSockPath, self))
            }
            "hint:connection.sshExposeLan" | "hint:connection.sshAllowExecChannelProxy" => {
                let lan = row == "hint:connection.sshExposeLan";
                let Some(TransportLayerConfig::Ssh(ssh)) = &layer else { return None };
                let (id, on, key) = if lan {
                    ("connection-ssh-expose-lan", ssh.expose_lan, "connection.sshExposeLan")
                } else {
                    ("connection-ssh-allow-exec", ssh.allow_exec_channel_proxy, "connection.sshAllowExecChannelProxy")
                };
                let control = checkbox_label(id, on, off, !lan, t(cx, key), theme, move |_, cx| {
                    let _ = this.update(cx, |this, cx| {
                        if let Some(index) = this.form.selected_hop_index() {
                            if let TransportLayerConfig::Ssh(ssh) = &mut this.form.config.transport_layers[index] {
                                if lan {
                                    ssh.expose_lan = !on;
                                } else {
                                    ssh.allow_exec_channel_proxy = !on;
                                }
                            }
                        }
                        cx.notify();
                    });
                });
                form_row(row, wide, !lan, div(), control)
            }
            "connection.sshConnectTimeout" => {
                form_row(row, wide, false, small(row, cx), input(Field::SshConnectTimeout, self))
            }
            "connection.proxyType" => {
                form_row(row, wide, false, small(row, cx), self.render_select(SelectField::ProxyType, off))
            }
            "connection.proxyHost" => {
                let controls = split_controls(input(Field::ProxyHost, self), input(Field::ProxyPort, self));
                form_row(row, wide, false, small(row, cx), controls)
            }
            "connection.proxyUsername" => form_row(row, wide, false, small(row, cx), input(Field::ProxyUsername, self)),
            "connection.proxyPassword" => {
                form_row(row, wide, false, small(row, cx), password(Field::ProxyPassword, self))
            }
            "connection.httpTunnelUrl" => form_row(row, wide, false, small(row, cx), input(Field::HttpTunnelUrl, self)),
            "connection.httpTunnelToken" => {
                form_row(row, wide, false, small(row, cx), password(Field::HttpTunnelToken, self))
            }
            "connection.httpTunnelConnectTimeout" => {
                form_row(row, wide, false, small(row, cx), input(Field::HttpTunnelConnectTimeout, self))
            }
            "hint:connection.sshTunnelTesting" => {
                // CD:8914-8923.
                let busy = self.testing_ssh_tunnel();
                let disabled = self.is_testing() || busy || self.is_saving();
                let (leading, key) = if busy {
                    (IconName::LoaderCircle, "connection.sshTunnelTesting")
                } else {
                    (IconName::ShieldCheck, "connection.sshTunnelTest")
                };
                let button = small_button("connection-ssh-tunnel-test", Some(leading), t(cx, key), disabled, theme)
                    .when(!disabled, |button| {
                        button.on_click(cx.listener(|this, _, window, cx| this.test_ssh_tunnel(window, cx)))
                    });
                form_row(row, wide, false, div(), div().child(button))
            }
            _ => return None,
        };
        Some(element.into_any_element())
    }

    /// CD:8680-8746: the path, the layer rows and the action buttons.
    fn render_hop_strip(&self, theme: &DbxTheme, cx: &mut Context<Self>) -> impl IntoElement {
        let segments = self.transport_path_segments(cx);
        let last = segments.len().saturating_sub(1);
        let mut path = h_flex()
            .flex_wrap()
            .min_w_0()
            .gap(ds(4.))
            .text_size(ds(11.))
            .line_height(ds(16.))
            .text_color(theme.muted_foreground);
        for (ix, segment) in segments.into_iter().enumerate() {
            path = path.child(
                div()
                    .debug_selector(move || format!("connection-hop-path-{ix}"))
                    .max_w_full()
                    .truncate()
                    .rounded(ds(4.))
                    .border_1()
                    .border_color(theme.border)
                    .bg(with_opacity(theme.muted, 0.4))
                    .px(ds(8.))
                    .py(ds(4.))
                    .child(segment),
            );
            if ix < last {
                path = path.child(icon(IconName::ChevronRight, 12., theme.muted_foreground));
            }
        }
        let selected = self.form.selected_hop_index();
        let count = self.form.config.transport_layers.len();
        let rows = self.form.config.transport_layers.iter().enumerate().map(|(ix, layer)| {
            let name: SharedString = self.transport_layer_display_name(layer, ix, cx).into();
            self.render_hop_row(ix, count, layer, name, selected == Some(ix), theme, cx)
        });
        let rows: Vec<AnyElement> = rows.map(IntoElement::into_any_element).collect();
        let sqlite = self.form.sqlite_ssh_only_transport();
        let add = |id: &'static str, kind: HopType, key: &str, cx: &mut Context<Self>| {
            small_button(id, Some(IconName::Plus), t(cx, key), false, theme).on_click(cx.listener(
                move |this, _, _, cx| {
                    let translate = |key: &str, args: &[(&str, &str)]| t_args(cx, key, args).to_string();
                    this.form.add_hop(kind, &translate);
                    cx.notify();
                },
            ))
        };
        let mut actions = h_flex().flex_wrap().min_w_0().gap(ds(8.)).child(add(
            "connection-hop-add-ssh",
            HopType::Ssh,
            "connection.sshHopAdd",
            cx,
        ));
        if !sqlite {
            actions = actions
                .child(add("connection-hop-add-proxy", HopType::Proxy, "connection.proxy", cx))
                .child(add("connection-hop-add-http", HopType::HttpTunnel, "connection.httpTunnelAdd", cx));
        }
        if let Some(index) = selected {
            actions = actions
                .child(
                    small_button(
                        "connection-hop-duplicate",
                        Some(IconName::Copy),
                        t(cx, "connection.sshHopDuplicate"),
                        false,
                        theme,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.form.duplicate_hop(index);
                        cx.notify();
                    })),
                )
                .child(
                    small_button(
                        "connection-hop-delete",
                        Some(IconName::Trash2),
                        t(cx, "connection.sshHopDelete"),
                        false,
                        theme,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.form.delete_hop(index);
                        cx.notify();
                    })),
                );
        }
        v_flex().min_w_0().gap(ds(12.)).child(path).child(v_flex().min_w_0().gap(ds(8.)).children(rows)).child(actions)
    }

    /// One layer row: `flex min-h-10 items-center gap-2 rounded-md border px-2 text-xs`, the
    /// selected one `border-primary bg-primary/5`, the others `hover:bg-muted/50`.
    #[allow(clippy::too_many_arguments)]
    fn render_hop_row(
        &self,
        ix: usize,
        count: usize,
        layer: &TransportLayerConfig,
        name: SharedString,
        selected: bool,
        theme: &DbxTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let enabled = layer.enabled();
        let id: SharedString = format!("connection-hop-{ix}").into();
        let selector = id.clone();
        let checkbox = div()
            .id(("connection-hop-enabled", ix))
            .debug_selector(move || format!("connection-hop-{ix}-enabled"))
            .cursor_pointer()
            .child(native_checkbox(enabled, false, theme))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                // `@click.stop`.
                cx.stop_propagation();
                this.form.set_hop_enabled(ix, !enabled);
                cx.notify();
            }));
        let mover = |delta: isize, cx: &mut Context<Self>| {
            let (name, key, edge, label) = if delta < 0 {
                (IconName::ArrowUp, "up", ix == 0, "connection.sshHopMoveUp")
            } else {
                (IconName::ArrowDown, "down", ix + 1 == count, "connection.sshHopMoveDown")
            };
            let button = icon_button(
                SharedString::from(format!("connection-hop-{ix}-{key}")),
                name,
                28.,
                14.,
                ButtonVariant::Ghost,
                edge,
                theme,
            )
            .map(|button| {
                if edge {
                    // A disabled `<button>` gets no click, so the row is not selected either.
                    button.on_click(|_, _, cx| cx.stop_propagation())
                } else {
                    button.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        cx.stop_propagation();
                        this.form.move_hop(ix, delta);
                        cx.notify();
                    }))
                }
            });
            with_tooltip(button, !edge, t(cx, label))
        };
        let hover = with_opacity(theme.muted, 0.5);
        let dragged = DraggedHop { id: layer.id().to_string(), label: name.clone() };
        let target_id = layer.id().to_string();
        div()
            .id(id)
            .debug_selector(move || selector.to_string())
            .flex()
            .min_h(ds(40.))
            .items_center()
            .gap(ds(8.))
            .rounded(theme.radius_md)
            .border_1()
            .px(ds(8.))
            .text_size(ds(12.))
            .line_height(ds(16.))
            .cursor_pointer()
            .map(|row| {
                if selected {
                    row.border_color(theme.primary).bg(with_opacity(theme.primary, 0.05))
                } else {
                    row.border_color(theme.border).hover(move |style| style.bg(hover))
                }
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                this.form.select_hop(ix);
                cx.notify();
            }))
            .on_drag(dragged, |dragged, _, _, cx| cx.new(|_| HopDragPreview { label: dragged.label.clone() }))
            .on_drop(cx.listener(move |this, dragged: &DraggedHop, _, cx| {
                this.form.drop_hop(&dragged.id, &target_id);
                cx.notify();
            }))
            .child(icon(IconName::GripVertical, 16., theme.muted_foreground))
            .child(div().w(ds(20.)).flex_shrink_0().text_color(theme.muted_foreground).child((ix + 1).to_string()))
            .child(checkbox)
            .child(div().min_w_0().flex_1().truncate().child(name))
            .child(mover(-1, cx))
            .child(mover(1, cx))
    }
}
