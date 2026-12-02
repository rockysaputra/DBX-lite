//! The Connection tab's rows for the generic form (`ConnectionDialog.vue`):
//!
//! - CD:6005-6110: Connection URL, Name (autofocus), Type, Driver name (custom profiles),
//!   Color with the custom-colour popover and the Group select (CD:6097, new connections only).
//! - CD:7411-7848, the generic SQL branch: Host + Port, Informix server, User, Password, Save
//!   password, Database, the driver-install hint, URL params.
//! - CD:7849-7915: Database information (`database_info.rs`) and Notes with the sidebar switch
//!   (`connectionNoteVisibilityDraft.ts`).
//!
//! Labels: `connectionLabelClass` (`justify-self-start text-left`, Label `text-sm font-medium
//! leading-none`), `connectionLabelSmallClass` (+ `text-xs`), `connectionLabelTopClass`
//! (+ `mt-2`, in an `items-start` row), CD:3451-3453. Colours: `colorOptions` CD:1038-1046.

use crate::workspace::metrics::ds;
use gpui_kit::component::color_picker::{ColorPicker, ColorPickerEvent};
use gpui_kit::component::input::{Input, Textarea};
use gpui_kit::component::select::{Select, SelectEvent, SelectItem, SelectState};
use gpui_kit::component::{h_flex, IndexPath};
use gpui_kit::{div, prelude::*, rgb, AnyElement, Context, FontWeight, Hsla, IntoElement, Rgba, SharedString, Window};

use super::super::dialog::ConnectionDialog;
use super::super::modal_queue::checkbox_row;
use super::super::picker::selected_icon_type;
use super::super::widgets::{
    form_label, form_row, help_icon, icon, icon_button, offset_ring_shadow, password_input, split_controls, switch,
    text_input, ButtonVariant, CONTROL_RADIUS, INPUT_HEIGHT, TALL_CONTROL,
};
use super::{bounds_probe, ConfigPopover, Field};
use crate::connections::form_rows::{DATABASE_ROW, HOST_ROW, PASSWORD_ROW};
use crate::connections::rules::database_label_key;
use crate::database_icon::database_icon;
use crate::i18n::t;
use crate::icons::IconName;
use crate::theme::{with_opacity, DbxTheme};
use crate::workspace::with_tooltip;

/// `colorOptions` (CD:1038-1046): value, fill and title key. The first is "none"
/// (`bg-transparent border-dashed`).
pub const COLOR_OPTIONS: [(&str, Option<u32>, &str); 7] = [
    ("", None, "connection.colorNone"),
    ("#22c55e", Some(0x22c55e), "connection.colorGreen"),
    ("#eab308", Some(0xeab308), "connection.colorYellow"),
    ("#f97316", Some(0xf97316), "connection.colorOrange"),
    ("#ef4444", Some(0xef4444), "connection.colorRed"),
    ("#3b82f6", Some(0x3b82f6), "connection.colorBlue"),
    ("#a855f7", Some(0xa855f7), "connection.colorPurple"),
];
/// `UNGROUPED_CONNECTION_GROUP` (CD:266).
pub const UNGROUPED_CONNECTION_GROUP: &str = "__dbx_ungrouped_connection_group__";

/// `isPresetColor` (CD:1048).
pub fn is_preset_color(color: Option<&str>) -> bool {
    let color = color.unwrap_or_default();
    COLOR_OPTIONS.iter().any(|(value, _, _)| *value == color)
}

/// `#rrggbb` (lowercase, as `<input type="color">` reports it).
pub fn hex_color(color: Hsla) -> String {
    let rgba = Rgba::from(color);
    let channel = |value: f32| (value.clamp(0., 1.) * 255.).round() as u8;
    format!("#{:02x}{:02x}{:02x}", channel(rgba.r), channel(rgba.g), channel(rgba.b))
}

/// A CSS `#rgb` / `#rrggbb` colour, if `value` is one.
pub fn parse_hex_color(value: &str) -> Option<Rgba> {
    let hex = value.trim().strip_prefix('#')?;
    let expanded: String = match hex.len() {
        3 => hex.chars().flat_map(|c| [c, c]).collect(),
        6 => hex.to_string(),
        _ => return None,
    };
    u32::from_str_radix(&expanded, 16).ok().map(rgb)
}

/// A Group select item: the group id and its `" / "` path.
#[derive(Clone, Debug, PartialEq)]
pub struct GroupItem {
    pub id: String,
    pub label: SharedString,
}

impl SelectItem for GroupItem {
    type Value = String;

    fn title(&self) -> SharedString {
        self.label.clone()
    }

    fn value(&self) -> &String {
        &self.id
    }
}

/// The Group select state: `connectionGroupOptions` (CD:274) and `selectedConnectionGroupId`.
#[derive(Default)]
pub struct GroupChoice {
    /// `(id, path)` for every group, in sidebar order.
    pub options: Vec<(String, String)>,
    /// `selectedConnectionGroupId` (`None` = top level).
    pub selected: Option<String>,
    pub(crate) select: Option<gpui_kit::Entity<SelectState<Vec<GroupItem>>>>,
}

/// `URL params` placeholder (CD:7742-7762).
fn url_params_placeholder(db_type: &str) -> &'static str {
    match db_type {
        "mysql" => "charset=utf8mb4",
        "doris" | "starrocks" => "sessionVariables=query_timeout=60",
        "saphana" => "databaseName=TENANT_DB",
        "clickhouse" => "secure=true",
        "bigquery" => {
            "OAuthType=0;OAuthServiceAcctEmail=svc@project.iam.gserviceaccount.com;OAuthPvtKeyPath=/path/key.json"
        }
        "spanner" => "credentials=/path/key.json;autocommit=true",
        "informix" => "CLIENT_LOCALE=en_US.utf8;DB_LOCALE=en_US.utf8",
        "spark" => "catalog=paimon_catalog",
        "cassandra" => "localdatacenter=dc1",
        _ => "sslmode=prefer",
    }
}

impl ConnectionDialog {
    /// Loads the Group select options (`connectionGroupOptions`) and selects
    /// `initialConnectionGroupId` (CD:276-279): the target group when it still exists.
    pub(crate) fn set_group_options(
        &mut self,
        options: Vec<(String, String)>,
        target: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let selected = target.filter(|id| options.iter().any(|(option, _)| option == id));
        let mut items = vec![GroupItem {
            id: UNGROUPED_CONNECTION_GROUP.to_string(),
            label: t(cx, "connectionGroup.ungroupedLabel"),
        }];
        items.extend(options.iter().map(|(id, label)| GroupItem { id: id.clone(), label: label.clone().into() }));
        let index = items.iter().position(|item| Some(&item.id) == selected.as_ref()).unwrap_or(0);
        let select = cx.new(|cx| SelectState::new(items, Some(IndexPath::default().row(index)), window, cx));
        self.subscriptions.push(cx.subscribe(&select, |this, _, event: &SelectEvent<Vec<GroupItem>>, cx| {
            let SelectEvent::Confirm(value) = event;
            // `connectionGroupSelectValue` setter (CD:270-272).
            this.group.selected = value.clone().filter(|id| id != UNGROUPED_CONNECTION_GROUP);
            cx.notify();
        }));
        self.group = GroupChoice { options, selected, select: Some(select) };
        cx.notify();
    }

    /// The Group select's options as shown: "Default" (`connectionGroup.ungroupedLabel`), then
    /// each group path.
    pub fn group_select_labels(&self, cx: &gpui_kit::App) -> Vec<SharedString> {
        let mut labels = vec![t(cx, "connectionGroup.ungroupedLabel")];
        labels.extend(self.group.options.iter().map(|(_, label)| SharedString::from(label.clone())));
        labels
    }

    /// Whether the Group select shows (CD:6097: `!editingId && connectionGroupOptions.length`).
    pub fn shows_group_select(&self) -> bool {
        !self.is_editing() && !self.group.options.is_empty() && self.group.select.is_some()
    }

    /// `applyConnectionUrl` (CD:4940-4944): the Parse URL button and Enter in the URL input.
    pub(crate) fn apply_connection_url(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.form.url_input.trim().is_empty() {
            return;
        }
        if self.apply_connection_url_to_form(cx) {
            super::super::footer::toast(t(cx, "connection.parseConnectionUrlApplied"), 2000, cx);
        }
        self.sync_inputs(window, cx);
    }

    /// `applyConnectionUrlToForm` (CD:3620-3667): on failure the form is unchanged and the
    /// toast `connection.parseConnectionUrlFailed` (5000 ms) shows.
    pub(crate) fn apply_connection_url_to_form(&mut self, cx: &mut Context<Self>) -> bool {
        match self.form.apply_url() {
            Ok(()) => {
                self.reset_test_state();
                cx.notify();
                true
            }
            Err(error) => {
                let message =
                    crate::i18n::t_args(cx, "connection.parseConnectionUrlFailed", &[("message", &error.to_string())]);
                super::super::footer::toast(message, 5000, cx);
                false
            }
        }
    }

    /// The Save password tooltip (CD:7579): `savePasswordHint`, or `savePasswordSessionHint` with
    /// the box unticked.
    pub fn save_password_hint_key(&self) -> &'static str {
        if self.form.config.save_password {
            "connection.savePasswordHint"
        } else {
            "connection.savePasswordSessionHint"
        }
    }

    /// `handlePresetClick` (CD:1110-1113).
    pub(crate) fn pick_preset_color(&mut self, color: &str, cx: &mut Context<Self>) {
        self.form.config.color = Some(color.to_string());
        self.form.custom_color_input.clear();
        cx.notify();
    }

    /// `handleCustomColorPicked` → `applyCustomColor` (CD:1105-1117).
    pub(crate) fn pick_custom_color(&mut self, color: String, cx: &mut Context<Self>) {
        self.form.config.color = Some(color.clone());
        self.form.custom_color_input = color;
        cx.notify();
    }

    /// The Notes "Show" switch: `setConnectionNoteVisibilityDraft` marks the draft dirty; it is
    /// written to `sidebarShowConnectionNotes` only on Save.
    pub(crate) fn set_note_visibility_draft(&mut self, show: bool, cx: &mut Context<Self>) {
        self.form.show_note_in_sidebar = show;
        self.note_draft_dirty = true;
        cx.notify();
    }

    /// The Connection-tab rows this task draws; `None` for rows a later task draws.
    pub(crate) fn render_connection_row(
        &mut self,
        row: &'static str,
        wide: bool,
        theme: &DbxTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        // SQLite, Oracle, SQL Server, Spanner and JDBC draw their own rows first (forms/).
        if let Some(element) = self.render_special_row(row, wide, theme, window, cx) {
            return Some(element);
        }
        let label = |key: &str, cx: &mut Context<Self>| form_label(t(cx, key), false);
        let small = |key: &str, cx: &mut Context<Self>| form_label(t(cx, key), true);
        let input = |field: Field, this: &Self| text_input(this.inputs.input(field)).w_full();
        let db_type = self.form.config.db_type.as_str();
        let element = match row {
            "connection.connectionUrlOptional" => {
                let empty = self.form.url_input.trim().is_empty();
                let parse = icon_button(
                    "connection-url-parse",
                    IconName::Link2,
                    TALL_CONTROL,
                    16.,
                    ButtonVariant::Outline,
                    empty,
                    theme,
                )
                .when(!empty, |button| {
                    button.on_click(cx.listener(|this, _, window, cx| this.apply_connection_url(window, cx)))
                });
                // A disabled `Button` has `disabled:pointer-events-none`, so its tooltip only
                // shows while the button is enabled (CD:6009-6015).
                let parse = with_tooltip(parse, !empty, t(cx, "connection.parseConnectionUrl"));
                let control = h_flex()
                    .w_full()
                    .gap(ds(4.))
                    .child(div().flex_1().min_w_0().child(input(Field::Url, self)))
                    .child(parse);
                form_row(row, wide, false, label(row, cx), control).into_any_element()
            }
            "connection.name" => {
                form_row(row, wide, false, label(row, cx), input(Field::Name, self)).into_any_element()
            }
            "connection.type" => {
                // CD:6031-6035: a `rounded-md border bg-muted/20 px-3 py-2 hover:bg-muted/40` button.
                let hover = with_opacity(theme.muted, 0.4);
                let button = div()
                    .id("connection-type-button")
                    .debug_selector(|| "connection-type-button".into())
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(ds(8.))
                    .rounded(theme.radius_md)
                    .border_1()
                    .border_color(theme.border)
                    .bg(with_opacity(theme.muted, 0.2))
                    .px(ds(12.))
                    .py(ds(8.))
                    .cursor_pointer()
                    .hover(move |style| style.bg(hover))
                    .on_click(cx.listener(|this, _, window, cx| this.back_to_picker(window, cx)))
                    .child(database_icon(selected_icon_type(&self.form.picker_value), ds(16.), cx))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .truncate()
                            .text_size(ds(14.))
                            .line_height(ds(20.))
                            .child(self.form.selected_profile_label()),
                    )
                    .child(icon(IconName::Pencil, 12., theme.muted_foreground));
                form_row(row, wide, false, label(row, cx), button).into_any_element()
            }
            "connection.driverName" => {
                form_row(row, wide, false, label(row, cx), input(Field::DriverName, self)).into_any_element()
            }
            "connection.color" => {
                let control = self.render_color_control(theme, cx);
                form_row(row, wide, false, label(row, cx), control).into_any_element()
            }
            HOST_ROW => {
                let key = if db_type == "elasticsearch"
                    && self.form.es_mode == crate::connections::form::ElasticsearchMode::Kibana
                {
                    "connection.elasticsearchKibanaHost"
                } else {
                    "connection.host"
                };
                let controls = split_controls(input(Field::Host, self), input(Field::Port, self));
                form_row(row, wide, false, label(key, cx), controls).into_any_element()
            }
            "connection.informixServer" => {
                form_row(row, wide, false, small(row, cx), input(Field::InformixServer, self)).into_any_element()
            }
            "connection.user" => {
                form_row(row, wide, false, label(row, cx), input(Field::User, self)).into_any_element()
            }
            PASSWORD_ROW | "connection.password" => {
                let key = if db_type == "meilisearch" { "connection.mqAuthApiKey" } else { "connection.password" };
                let control = password_input(self.inputs.input(Field::Password)).w_full();
                form_row(row, wide, false, label(key, cx), control).into_any_element()
            }
            "hint:connection.savePassword" => {
                // CD:7571-7582: `col-span-3 flex items-center gap-1.5 text-sm`.
                let checked = self.form.config.save_password;
                let this = cx.entity().downgrade();
                let checkbox = checkbox_row(
                    "connection-save-password",
                    checked,
                    false,
                    t(cx, "connection.savePassword"),
                    theme,
                    move |_, cx| {
                        let _ = this.update(cx, |this, cx| {
                            this.form.config.save_password = !this.form.config.save_password;
                            cx.notify();
                        });
                    },
                );
                let hint = t(cx, self.save_password_hint_key());
                let control = h_flex().gap(ds(6.)).text_size(ds(14.)).child(checkbox).child(help_icon(
                    "connection-save-password-help",
                    hint,
                    theme,
                ));
                form_row(row, wide, false, div(), control).into_any_element()
            }
            DATABASE_ROW => {
                let key = database_label_key(db_type, self.form.config.oracle_connection_type.as_deref());
                form_row(row, wide, false, label(key, cx), input(Field::Database, self)).into_any_element()
            }
            "hint:connection.driverInstallHintPrefix" => {
                // CD:7721-7727. The link opens the Driver Manager, a later phase: it is drawn
                // where Vue draws it, inert (docs/gpui/parity-gaps.md).
                let text = h_flex()
                    .flex_wrap()
                    .text_size(ds(12.))
                    .line_height(ds(16.))
                    .text_color(theme.muted_foreground)
                    .child(t(cx, "connection.driverInstallHintPrefix"))
                    .child(
                        div()
                            .debug_selector(|| "connection-driver-install-link".into())
                            .text_color(theme.primary)
                            .underline()
                            .opacity(0.5)
                            .child(t(cx, "toolbar.driverManager")),
                    )
                    .child(t(cx, "connection.driverInstallHintSuffix"));
                form_row(row, wide, false, div(), text).into_any_element()
            }
            "connection.urlParams" if db_type != "mongodb" => {
                // CD:7737-7768: `items-start`, the input then the LOCAL INFILE hint for MySQL,
                // Doris and StarRocks (`showGenericUrlParamsHint`).
                let placeholder: SharedString = url_params_placeholder(db_type).into();
                self.set_input_placeholder(Field::UrlParams, placeholder, window, cx);
                let show_hint = matches!(db_type, "mysql" | "doris" | "starrocks");
                let control = div().flex().flex_col().gap(ds(6.)).child(input(Field::UrlParams, self)).when(
                    show_hint,
                    |control| {
                        control.child(
                            div()
                                .debug_selector(|| "connection-url-params-hint".into())
                                .text_size(ds(12.))
                                .line_height(ds(20.))
                                .text_color(theme.muted_foreground)
                                .child(t(cx, "connection.localInfilePathHint")),
                        )
                    },
                );
                form_row(row, wide, true, label(row, cx), control).into_any_element()
            }
            "connection.databaseInfo.title" => self.render_database_info_row(wide, theme, cx).into_any_element(),
            "connection.note" => self.render_note_row(wide, theme, cx).into_any_element(),
            _ => return None,
        };
        Some(element)
    }

    /// CD:6066-6109: the swatches, the custom-colour trigger and (new connections with groups)
    /// the Group select.
    fn render_color_control(&mut self, theme: &DbxTheme, cx: &mut Context<Self>) -> impl IntoElement {
        let current = self.form.config.color.clone().unwrap_or_default();
        let swatches = COLOR_OPTIONS.iter().enumerate().map(|(ix, (value, fill, key))| {
            let selected = current == *value;
            let value = *value;
            let swatch = div()
                .id(("connection-color", ix))
                .debug_selector(move || format!("connection-color-{ix}"))
                .size(ds(24.))
                .flex_shrink_0()
                .rounded_full()
                .border_1()
                .border_color(theme.border)
                .cursor_pointer()
                .map(|swatch| match fill {
                    Some(fill) => swatch.bg(rgb(*fill)),
                    None => swatch.border_dashed(),
                })
                .when(selected, |swatch| swatch.shadow(offset_ring_shadow(theme.ring, theme.background, cx)))
                .on_click(cx.listener(move |this, _, _, cx| this.pick_preset_color(value, cx)));
            with_tooltip(swatch, true, t(cx, key))
        });
        let custom = !is_preset_color(Some(&current)) && !current.is_empty();
        let custom_fill = custom.then(|| parse_hex_color(&current)).flatten();
        let anchor = self.popover_anchors.custom_color.clone();
        let trigger = div()
            .id("connection-color-custom")
            .debug_selector(|| "connection-color-custom".into())
            .relative()
            .size(ds(24.))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .border_1()
            .border_color(theme.border)
            .cursor_pointer()
            .map(|trigger| {
                if custom {
                    trigger.shadow(offset_ring_shadow(theme.ring, theme.background, cx))
                } else {
                    trigger.border_dashed()
                }
            })
            .when_some(custom_fill, |trigger, fill| trigger.bg(fill))
            .child(icon(IconName::Pipette, 14., if custom { rgb(0xffffff) } else { theme.muted_foreground }))
            .child(bounds_probe(&anchor))
            .on_click(cx.listener(|this, _, window, cx| this.toggle_custom_color(window, cx)));
        let trigger = with_tooltip(trigger, true, t(cx, "connection.colorCustom"));
        let group =
            self.shows_group_select().then(|| {
                let select = self.group.select.clone().expect("shown only with a select");
                // `ml-3 flex min-w-0 flex-1 items-center gap-2 border-l pl-3`.
                h_flex()
                    .debug_selector(|| "connection-group".into())
                    .ml(ds(12.))
                    .pl(ds(12.))
                    .flex_1()
                    .min_w_0()
                    .gap(ds(8.))
                    .border_l_1()
                    .border_color(theme.border)
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(ds(12.))
                            .line_height(ds(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.muted_foreground)
                            .child(t(cx, "connectionGroup.group")),
                    )
                    .child(
                        div().debug_selector(|| "connection-group-select".into()).flex_1().min_w_0().child(
                            Styled::h(Select::new(&select), ds(INPUT_HEIGHT)).w_full().rounded(ds(CONTROL_RADIUS)),
                        ),
                    )
            });
        h_flex()
            .w_full()
            .min_w_0()
            .child(h_flex().flex_shrink_0().gap(ds(6.)).children(swatches).child(trigger))
            .children(group)
    }

    /// Opens the custom-colour popover with the picker on the current colour (`:value`).
    fn toggle_custom_color(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.popover != Some(ConfigPopover::CustomColor) {
            if let Some(color) = self.form.config.color.as_deref().and_then(parse_hex_color) {
                self.color_picker.update(cx, |picker, cx| picker.set_value(Hsla::from(color), window, cx));
            }
        }
        self.toggle_popover(ConfigPopover::CustomColor, window, cx);
    }

    /// The custom-colour popover (CD:6089-6094): `flex items-center gap-2`, the colour picker in
    /// place of the native 24 px `<input type="color">` and the `w-28 h-7 text-xs font-mono`
    /// text input.
    pub(crate) fn render_custom_color_popover(
        &mut self,
        _theme: &DbxTheme,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> AnyElement {
        let text = Input::new(self.inputs.input(Field::CustomColor));
        let text =
            Styled::h(text, ds(28.)).w(ds(112.)).rounded(ds(CONTROL_RADIUS)).text_size(ds(12.)).font_family("Menlo");
        h_flex()
            .debug_selector(|| "connection-custom-color".into())
            .p(ds(8.))
            .gap(ds(8.))
            .child(
                div()
                    .debug_selector(|| "connection-custom-color-picker".into())
                    .child(ColorPicker::new(&self.color_picker)),
            )
            .child(div().debug_selector(|| "connection-custom-color-input".into()).child(text))
            .into_any_element()
    }

    /// CD:7887-7915.
    fn render_note_row(&mut self, wide: bool, theme: &DbxTheme, cx: &mut Context<Self>) -> impl IntoElement {
        let textarea = Textarea::new(&self.inputs.note)
            .min_h(ds(32.))
            .px(ds(10.))
            .py(ds(4.))
            .rounded(ds(CONTROL_RADIUS))
            .text_size(ds(14.))
            .w_full();
        let this = cx.entity().downgrade();
        let show = self.form.show_note_in_sidebar;
        let visibility = h_flex()
            .mt(ds(6.))
            .flex_shrink_0()
            .gap(ds(8.))
            .child(
                h_flex()
                    .gap(ds(4.))
                    .child(
                        div()
                            .text_size(ds(12.))
                            .line_height(ds(12.))
                            .text_color(theme.muted_foreground)
                            .child(t(cx, "connection.noteShow")),
                    )
                    .child(help_icon("connection-note-show-help", t(cx, "connection.noteShowInSidebar"), theme)),
            )
            .child(switch("connection-note-show", show, theme, cx, move |_, cx| {
                let _ = this.update(cx, |this, cx| this.set_note_visibility_draft(!show, cx));
            }));
        let control = h_flex()
            .items_start()
            .min_w_0()
            .gap(ds(12.))
            .child(div().debug_selector(|| "connection-note-input".into()).flex_1().min_w_0().child(textarea))
            .child(visibility);
        form_row("connection.note", wide, true, form_label(t(cx, "connection.note"), false).mt(ds(8.)), control)
    }
}

/// Re-exported for the tests: the colour picker's change event drives `pick_custom_color`.
pub(crate) fn on_color_picked(
    dialog: &mut ConnectionDialog,
    event: &ColorPickerEvent,
    cx: &mut Context<ConnectionDialog>,
) {
    if let ColorPickerEvent::Change(Some(color)) = event {
        dialog.pick_custom_color(hex_color(*color), cx);
    }
}
