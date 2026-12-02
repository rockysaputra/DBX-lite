//! The flat connection select of Execute SQL File (`SqlFileExecutionDialog.vue:719-736`) and the
//! database export dialog: a shadcn `Select` (`SelectTrigger class="h-8 text-xs"`) over the SQL
//! connections (`sqlConnections`, the denylist of `sql_file_dialog::model::is_sql_dialog_connection`).
//!
//! - Trigger: the selected connection's 14 px `DatabaseIcon` and its name (`gap-1.5`, truncated),
//!   else the placeholder.
//! - Rows (`SelectItem`): `flex min-w-0 items-center gap-1.5` with the 14 px `DatabaseIcon`, the
//!   group badge (`ConnectionGroupBadge.vue`: `max-w-28 shrink-0 truncate rounded-sm bg-muted/70
//!   px-1.5 py-0.5 text-[10px] leading-none text-muted-foreground`, the group path joined by " / " or
//!   `connectionGroup.ungroupedLabel`) and the name (`min-w-0 flex-1 truncate`).

use gpui_kit::component::select::{Select, SelectEvent, SelectItem, SelectState};
use gpui_kit::component::{h_flex, IndexPath};
use gpui_kit::{
    div, prelude::*, AnyElement, App, Context, Entity, EventEmitter, IntoElement, Rems, SharedString, Subscription,
    Window,
};

use dbx_core::models::connection::ConnectionConfig;

use crate::database_icon::{connection_icon_type, database_icon};
use crate::i18n::t;
use crate::sidebar::layout::SidebarLayout;
use crate::sql_file_dialog::model::is_sql_dialog_connection;
use crate::theme::{with_opacity, DbxTheme};
use crate::workspace::metrics::ds;

/// `gap-1.5` of the SQL File dialog's select (`SFD:721, :729`).
pub const GAP_SQL_FILE: f32 = 6.;
/// `gap-2` of the Export Database dialog's select (`DED:808, :815`).
pub const GAP_DATABASE_EXPORT: f32 = 8.;
/// `w-3.5 h-3.5` of the `DatabaseIcon`.
const ICON_SIZE: f32 = 14.;
/// `max-w-28` of the group badge.
const BADGE_MAX_WIDTH: f32 = 112.;
/// `SelectTrigger class="h-8"`.
const TRIGGER_HEIGHT: f32 = 32.;

/// The group path of `connection_id` in the sidebar layout (`connectionGroupPaths.get(id)`, joined
/// by " / "), `None` at top level or when the connection is not placed.
pub fn connection_group_path(layout: &SidebarLayout, connection_id: &str) -> Option<String> {
    let group = layout.connection_group(connection_id).flatten()?;
    layout
        .group_destination_rows()
        .into_iter()
        .find(|row| row.id == group)
        .map(|row| row.path.join(" / "))
        .filter(|path| !path.is_empty())
}

/// `connectionGroupLabel` (`useConnectionGroupLabel.ts:10-12`): the path, or "Default".
pub fn connection_group_label(layout: &SidebarLayout, connection_id: &str, cx: &App) -> String {
    connection_group_path(layout, connection_id).unwrap_or_else(|| t(cx, "connectionGroup.ungroupedLabel").to_string())
}

/// The `DatabaseIcon` drawn at render time (it reads the theme for the dark logos).
#[derive(IntoElement)]
struct ConnectionIcon {
    icon_type: SharedString,
    size: Rems,
}

impl RenderOnce for ConnectionIcon {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        database_icon(&self.icon_type, self.size, cx)
    }
}

/// One row: the connection id, its name, `driver_profile || db_type` and its group label.
#[derive(Clone, Debug, PartialEq)]
pub struct ConnectionItem {
    pub id: String,
    pub name: SharedString,
    pub icon_type: SharedString,
    pub group: SharedString,
    /// The design gap (px) between the icon and the text of the trigger and the row.
    pub gap: f32,
}

impl ConnectionItem {
    fn icon(&self) -> ConnectionIcon {
        ConnectionIcon { icon_type: self.icon_type.clone(), size: ds(ICON_SIZE) }
    }
}

impl SelectItem for ConnectionItem {
    type Value = String;

    fn title(&self) -> SharedString {
        self.name.clone()
    }

    /// The trigger (SFD:722-725): icon and name, no badge.
    fn display_title(&self) -> Option<AnyElement> {
        Some(
            h_flex()
                .min_w_0()
                .items_center()
                .gap(ds(self.gap))
                .child(self.icon())
                .child(div().truncate().child(self.name.clone()))
                .into_any_element(),
        )
    }

    /// The row (SFD:729-733).
    fn render(&self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        h_flex()
            .debug_selector({
                let id = self.id.clone();
                move || format!("connection-select-item-{id}")
            })
            .w_full()
            .min_w_0()
            .items_center()
            .gap(ds(self.gap))
            .child(self.icon())
            .child(
                div()
                    .min_w_0()
                    .max_w(ds(BADGE_MAX_WIDTH))
                    .flex_shrink_0()
                    .truncate()
                    .rounded(ds(2.))
                    .bg(with_opacity(theme.muted, 0.7))
                    .px(ds(6.))
                    .py(ds(2.))
                    .text_size(ds(10.))
                    .line_height(ds(10.))
                    .text_color(theme.muted_foreground)
                    .child(self.group.clone()),
            )
            .child(div().min_w_0().flex_1().truncate().child(self.name.clone()))
    }

    fn value(&self) -> &String {
        &self.id
    }
}

/// The rows for `connections`: the SQL ones (`sqlConnections`), in saved order.
pub fn connection_items(
    connections: &[ConnectionConfig],
    layout: &SidebarLayout,
    gap: f32,
    cx: &App,
) -> Vec<ConnectionItem> {
    connections
        .iter()
        .filter(|config| is_sql_dialog_connection(config))
        .map(|config| ConnectionItem {
            id: config.id.clone(),
            name: config.name.clone().into(),
            icon_type: connection_icon_type(config.db_type.as_str(), config.driver_profile.as_deref())
                .to_string()
                .into(),
            group: connection_group_label(layout, &config.id, cx).into(),
            gap,
        })
        .collect()
}

/// What the select tells its owner.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConnectionSelectEvent {
    /// `update:modelValue`: the chosen connection id.
    Changed(String),
}

pub struct ConnectionSelect {
    id: &'static str,
    state: Entity<SelectState<Vec<ConnectionItem>>>,
    items: Vec<ConnectionItem>,
    /// The selected id (`""` for none).
    value: String,
    disabled: bool,
    placeholder: SharedString,
    /// The name of a selected connection the list does not carry (Vue's trigger reads the store, not the list).
    unlisted_name: Option<SharedString>,
    /// [`GAP_SQL_FILE`] or [`GAP_DATABASE_EXPORT`].
    gap: f32,
    _subscription: Subscription,
}

impl EventEmitter<ConnectionSelectEvent> for ConnectionSelect {}

impl ConnectionSelect {
    /// `id` is the trigger's debug selector. `value` preselects a listed connection. `gap` is the
    /// icon-to-text gap of the trigger and the rows ([`GAP_SQL_FILE`] or [`GAP_DATABASE_EXPORT`]).
    pub fn new(
        id: &'static str,
        connections: Vec<ConnectionConfig>,
        layout: &SidebarLayout,
        value: String,
        gap: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let items = connection_items(&connections, layout, gap, cx);
        let selected = items.iter().position(|item| item.id == value).map(|row| IndexPath::default().row(row));
        let state = cx.new(|cx| SelectState::new(items.clone(), selected, window, cx));
        let subscription = cx.subscribe(&state, |this: &mut Self, _, event: &SelectEvent<Vec<ConnectionItem>>, cx| {
            let SelectEvent::Confirm(Some(id)) = event else { return };
            if *id != this.value {
                this.value = id.clone();
                cx.emit(ConnectionSelectEvent::Changed(id.clone()));
            }
            cx.notify();
        });
        Self {
            id,
            state,
            items,
            value,
            disabled: false,
            placeholder: SharedString::default(),
            unlisted_name: None,
            gap,
            _subscription: subscription,
        }
    }

    /// The selected connection id (`""` for none).
    pub fn value(&self) -> &str {
        &self.value
    }

    /// The listed rows, in order.
    pub fn items(&self) -> &[ConnectionItem] {
        &self.items
    }

    /// Selects `id` without an event (a prefill or a reset).
    pub fn set_value(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.value = id.to_string();
        let id = id.to_string();
        self.state.update(cx, |state, cx| {
            if id.is_empty() {
                state.set_selected_index(None, window, cx);
            } else {
                state.set_selected_value(&id, window, cx);
            }
        });
        cx.notify();
    }

    /// The saved connections changed (`sqlConnections` follows the store).
    pub fn set_connections(
        &mut self,
        connections: Vec<ConnectionConfig>,
        layout: &SidebarLayout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let items = connection_items(&connections, layout, self.gap, cx);
        self.items = items.clone();
        let value = self.value.clone();
        self.state.update(cx, |state, cx| {
            state.set_items(items, window, cx);
            if !value.is_empty() {
                state.set_selected_value(&value, window, cx);
            }
        });
        cx.notify();
    }

    /// `:disabled="running"`.
    pub fn set_disabled(&mut self, disabled: bool, cx: &mut Context<Self>) {
        if self.disabled != disabled {
            self.disabled = disabled;
            cx.notify();
        }
    }

    pub fn is_disabled(&self) -> bool {
        self.disabled
    }

    /// `SelectValue :placeholder`.
    pub fn set_placeholder(&mut self, placeholder: SharedString) {
        self.placeholder = placeholder;
    }

    /// The name shown in the trigger while the value is a connection the list does not carry.
    pub fn set_unlisted_name(&mut self, name: Option<SharedString>, cx: &mut Context<Self>) {
        if self.unlisted_name != name {
            self.unlisted_name = name;
            cx.notify();
        }
    }

    /// The text the trigger shows: the listed connection's name, else the unlisted name, else the placeholder.
    pub fn trigger_text(&self) -> SharedString {
        if let Some(item) = self.items.iter().find(|item| item.id == self.value) {
            return item.name.clone();
        }
        match (&self.unlisted_name, self.value.is_empty()) {
            (Some(name), false) => name.clone(),
            _ => self.placeholder.clone(),
        }
    }
}

impl Render for ConnectionSelect {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let id = self.id;
        let listed = self.items.iter().any(|item| item.id == self.value);
        let placeholder = if listed { self.placeholder.clone() } else { self.trigger_text() };
        let select = Select::new(&self.state).placeholder(placeholder).disabled(self.disabled);
        div()
            .debug_selector(move || id.to_string())
            .w_full()
            .min_w_0()
            .text_size(ds(12.))
            .line_height(ds(16.))
            .child(Styled::h(select, ds(TRIGGER_HEIGHT)).w_full().text_size(ds(12.)))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn layout() -> SidebarLayout {
        SidebarLayout::from_value(Some(&json!({
            "groups": [
                { "id": "g1", "name": "Prod", "collapsed": false },
                { "id": "g2", "name": "EU", "collapsed": false },
            ],
            "order": [
                { "type": "group", "id": "g1", "children": [
                    { "type": "connection", "id": "c1" },
                    { "type": "group", "id": "g2", "children": [{ "type": "connection", "id": "c2" }] },
                ] },
                { "type": "connection", "id": "c3" },
            ],
        })))
    }

    /// `ConnectionGroupBadge.vue`: the path joined by " / ", else `connectionGroup.ungroupedLabel`.
    #[test]
    fn group_label_joins_path_or_ungrouped() {
        let layout = layout();
        assert_eq!(connection_group_path(&layout, "c1").as_deref(), Some("Prod"));
        assert_eq!(connection_group_path(&layout, "c2").as_deref(), Some("Prod / EU"));
        assert_eq!(connection_group_path(&layout, "c3"), None, "top level");
        assert_eq!(connection_group_path(&layout, "missing"), None, "not placed");
    }

    /// Review B 5: the rows and the trigger take the dialog's own gap (SFD `gap-1.5` = 6 px, DED
    /// `gap-2` = 8 px).
    #[gpui_kit::test]
    fn rows_carry_the_dialogs_gap(cx: &mut gpui_kit::TestAppContext) {
        cx.update(|cx| cx.set_global(crate::i18n::I18n::new(crate::i18n::Locale::En)));
        let config: ConnectionConfig = serde_json::from_value(json!({
            "id": "c3", "name": "My", "db_type": "mysql", "host": "h", "port": 1, "username": "u", "password": "",
        }))
        .expect("config");
        let layout = layout();
        cx.update(|cx| {
            let sfd = connection_items(std::slice::from_ref(&config), &layout, GAP_SQL_FILE, cx);
            let ded = connection_items(std::slice::from_ref(&config), &layout, GAP_DATABASE_EXPORT, cx);
            assert_eq!((sfd[0].gap, ded[0].gap), (6., 8.));
        });
    }

    #[gpui_kit::test]
    fn group_label_falls_back_to_default(cx: &mut gpui_kit::TestAppContext) {
        cx.update(|cx| cx.set_global(crate::i18n::I18n::new(crate::i18n::Locale::En)));
        let layout = layout();
        cx.update(|cx| {
            assert_eq!(connection_group_label(&layout, "c2", cx), "Prod / EU");
            assert_eq!(connection_group_label(&layout, "c3", cx), "Default");
        });
    }
}
