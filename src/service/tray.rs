//! Status icon for desktops whose panel hosts StatusNotifierItems, such as Plasma.
//!
//! The service publishes the icon, so it stays while every window is closed and no
//! toolkit is loaded. It shows the Home status, opens the interface on click and offers
//! a short menu (com.canonical.dbusmenu) with the status of each account. GNOME is left to the DriveSync Shell
//! extension, which presents the same status from `Indicator1`.
use crate::{
    application::APP_ID,
    services::desktop_integration::{self, Indicator, PanelStatus},
};
use adw::{
    gtk::{gio, glib},
    prelude::*,
};
use gettextrs::gettext;
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
};

const WATCHER: &str = "org.kde.StatusNotifierWatcher";
const ITEM_INTERFACE: &str = "org.kde.StatusNotifierItem";
const ITEM_PATH: &str = "/StatusNotifierItem";
const MENU_INTERFACE: &str = "com.canonical.dbusmenu";
const MENU_PATH: &str = "/MenuBar";

const XML: &str = r#"<node>
  <interface name="org.kde.StatusNotifierItem">
    <property name="Category" type="s" access="read"/>
    <property name="Id" type="s" access="read"/>
    <property name="Title" type="s" access="read"/>
    <property name="Status" type="s" access="read"/>
    <property name="WindowId" type="i" access="read"/>
    <property name="IconName" type="s" access="read"/>
    <property name="IconThemePath" type="s" access="read"/>
    <property name="AttentionIconName" type="s" access="read"/>
    <property name="ToolTip" type="(sa(iiay)ss)" access="read"/>
    <property name="ItemIsMenu" type="b" access="read"/>
    <property name="Menu" type="o" access="read"/>
    <method name="ContextMenu"><arg name="x" type="i" direction="in"/><arg name="y" type="i" direction="in"/></method>
    <method name="Activate"><arg name="x" type="i" direction="in"/><arg name="y" type="i" direction="in"/></method>
    <method name="SecondaryActivate"><arg name="x" type="i" direction="in"/><arg name="y" type="i" direction="in"/></method>
    <method name="Scroll"><arg name="delta" type="i" direction="in"/><arg name="orientation" type="s" direction="in"/></method>
    <method name="ProvideXdgActivationToken"><arg name="token" type="s" direction="in"/></method>
    <signal name="NewTitle"/>
    <signal name="NewIcon"/>
    <signal name="NewAttentionIcon"/>
    <signal name="NewToolTip"/>
    <signal name="NewStatus"><arg name="status" type="s"/></signal>
  </interface>
  <interface name="com.canonical.dbusmenu">
    <property name="Version" type="u" access="read"/>
    <property name="TextDirection" type="s" access="read"/>
    <property name="Status" type="s" access="read"/>
    <property name="IconThemePath" type="as" access="read"/>
    <method name="GetLayout">
      <arg name="parentId" type="i" direction="in"/>
      <arg name="recursionDepth" type="i" direction="in"/>
      <arg name="propertyNames" type="as" direction="in"/>
      <arg name="revision" type="u" direction="out"/>
      <arg name="layout" type="(ia{sv}av)" direction="out"/>
    </method>
    <method name="GetGroupProperties">
      <arg name="ids" type="ai" direction="in"/>
      <arg name="propertyNames" type="as" direction="in"/>
      <arg name="properties" type="a(ia{sv})" direction="out"/>
    </method>
    <method name="GetProperty">
      <arg name="id" type="i" direction="in"/>
      <arg name="name" type="s" direction="in"/>
      <arg name="value" type="v" direction="out"/>
    </method>
    <method name="Event">
      <arg name="id" type="i" direction="in"/>
      <arg name="eventId" type="s" direction="in"/>
      <arg name="data" type="v" direction="in"/>
      <arg name="timestamp" type="u" direction="in"/>
    </method>
    <method name="EventGroup">
      <arg name="events" type="a(isvu)" direction="in"/>
      <arg name="idErrors" type="ai" direction="out"/>
    </method>
    <method name="AboutToShow">
      <arg name="id" type="i" direction="in"/>
      <arg name="needUpdate" type="b" direction="out"/>
    </method>
    <method name="AboutToShowGroup">
      <arg name="ids" type="ai" direction="in"/>
      <arg name="updatesNeeded" type="ai" direction="out"/>
      <arg name="idErrors" type="ai" direction="out"/>
    </method>
    <signal name="LayoutUpdated"><arg name="revision" type="u"/><arg name="parent" type="i"/></signal>
    <signal name="ItemsPropertiesUpdated">
      <arg name="updatedProps" type="a(ia{sv})"/>
      <arg name="removedProps" type="a(ias)"/>
    </signal>
  </interface>
</node>"#;

/// Menu entries; the root has id 0.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Entry {
    Open,
    Problems,
    Separator,
    Quit,
    AccountsSeparator,
    /// Position of an account in the indicator.
    Account(usize),
}

/// Accounts take the ids from this one on.
const FIRST_ACCOUNT: i32 = 100;

impl Entry {
    fn id(self) -> i32 {
        match self {
            Self::Open => 1,
            Self::Problems => 2,
            Self::Separator => 3,
            Self::Quit => 4,
            Self::AccountsSeparator => 5,
            Self::Account(index) => {
                FIRST_ACCOUNT.saturating_add(i32::try_from(index).unwrap_or(i32::MAX))
            }
        }
    }
}

/// The accounts, then the application's own entries.
fn entries(indicator: &Indicator) -> Vec<Entry> {
    let mut entries: Vec<_> = (0..indicator.accounts.len()).map(Entry::Account).collect();
    if !entries.is_empty() {
        entries.push(Entry::AccountsSeparator);
    }
    entries.extend([Entry::Open, Entry::Problems, Entry::Separator, Entry::Quit]);
    entries
}

fn entry(id: i32, indicator: &Indicator) -> Option<Entry> {
    entries(indicator)
        .into_iter()
        .find(|entry| entry.id() == id)
}

/// Keeps the status icon published while the service runs.
pub(crate) struct Tray {
    connection: gio::DBusConnection,
    registrations: Vec<gio::RegistrationId>,
    /// Stops following the panel's watcher.
    unwatch: Option<Box<dyn FnOnce()>>,
}

struct State {
    connection: gio::DBusConnection,
    indicator: RefCell<Indicator>,
    /// Advances whenever the menu's entries change.
    revision: Cell<u32>,
    icons: IconStyle,
}

/// Publishes the status icon unless this desktop shows DriveSync another way.
pub(crate) fn install(app: &gio::Application, desktop: &desktop_integration::Slot) -> Option<Tray> {
    let current = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
    if current
        .split(':')
        .any(|name| name.eq_ignore_ascii_case("GNOME"))
    {
        return None;
    }
    let connection = app.dbus_connection()?;
    let state = Rc::new(State {
        connection: connection.clone(),
        indicator: RefCell::new(Indicator {
            status: PanelStatus::Syncing,
            title: String::new(),
            description: String::new(),
            accounts: Vec::new(),
        }),
        revision: Cell::new(1),
        icons: IconStyle::for_desktop(&current),
    });
    let registrations = match register(app, &state) {
        Ok(registrations) => registrations,
        Err(error) => {
            glib::g_warning!("DriveSync", "Cannot publish the status icon: {error}");
            return None;
        }
    };
    let observed = state.clone();
    desktop_integration::observe_indicator(
        desktop,
        Rc::new(move |indicator| observed.update(indicator)),
    );
    // The panel may start, or restart, after the service.
    let watch = gio::bus_watch_name_on_connection(
        &connection,
        WATCHER,
        gio::BusNameWatcherFlags::NONE,
        |connection, _, _| announce(connection),
        |_, _| {},
    );
    Some(Tray {
        connection,
        registrations,
        unwatch: Some(Box::new(move || gio::bus_unwatch_name(watch))),
    })
}

impl Drop for Tray {
    fn drop(&mut self) {
        if let Some(unwatch) = self.unwatch.take() {
            unwatch();
        }
        for registration in self.registrations.drain(..) {
            let _ = self.connection.unregister_object(registration);
        }
    }
}

fn announce(connection: gio::DBusConnection) {
    let Some(name) = connection.unique_name() else {
        return;
    };
    connection.call(
        Some(WATCHER),
        "/StatusNotifierWatcher",
        WATCHER,
        "RegisterStatusNotifierItem",
        Some(&(name.as_str(),).to_variant()),
        None,
        gio::DBusCallFlags::NONE,
        -1,
        gio::Cancellable::NONE,
        |result| {
            if let Err(error) = result {
                glib::g_debug!(
                    "DriveSync",
                    "The panel did not accept the status icon: {error}"
                );
            }
        },
    );
}

fn register(
    app: &gio::Application,
    state: &Rc<State>,
) -> Result<Vec<gio::RegistrationId>, glib::Error> {
    let node = gio::DBusNodeInfo::for_xml(XML)?;
    let missing = || glib::Error::new(gio::IOErrorEnum::InvalidData, "missing tray interface");
    let item = node.lookup_interface(ITEM_INTERFACE).ok_or_else(missing)?;
    let menu = node.lookup_interface(MENU_INTERFACE).ok_or_else(missing)?;

    let item_state = state.clone();
    let activated = app.downgrade();
    let item = state
        .connection
        .register_object(ITEM_PATH, &item)
        .method_call(move |_, _, _, _, method, _, invocation| {
            if matches!(method, "Activate" | "SecondaryActivate") {
                if let Some(app) = activated.upgrade() {
                    app.activate();
                }
            }
            invocation.return_value(None);
        })
        .property(move |_, _, _, _, property| item_state.item_property(property))
        .build()?;

    let layout = state.clone();
    let chosen = app.downgrade();
    let menu = state
        .connection
        .register_object(MENU_PATH, &menu)
        .method_call(move |_, _, _, _, method, parameters, invocation| {
            let reply = match method {
                "GetLayout" => {
                    let menu = self::layout(&layout.indicator.borrow(), layout.icons);
                    Some((layout.revision.get(), menu).to_variant())
                }
                "GetGroupProperties" => {
                    let (ids, _): (Vec<i32>, Vec<String>) = parameters.get().unwrap_or_default();
                    let indicator = layout.indicator.borrow();
                    let properties: Vec<_> = ids
                        .into_iter()
                        .filter_map(|id| {
                            Some((
                                id,
                                properties(entry(id, &indicator)?, &indicator, layout.icons),
                            ))
                        })
                        .collect();
                    Some((properties,).to_variant())
                }
                "GetProperty" => {
                    let (id, name): (i32, String) = parameters.get().unwrap_or_default();
                    let indicator = layout.indicator.borrow();
                    let value = entry(id, &indicator)
                        .and_then(|entry| properties(entry, &indicator, layout.icons).remove(&name))
                        .unwrap_or_else(|| "".to_variant());
                    Some((value,).to_variant())
                }
                "Event" => {
                    if let Some((id, event)) = parameters
                        .get::<(i32, String, glib::Variant, u32)>()
                        .map(|(id, event, _, _)| (id, event))
                    {
                        choose(&chosen, &layout.indicator.borrow(), id, &event);
                    }
                    None
                }
                "EventGroup" => {
                    let events: (Vec<(i32, String, glib::Variant, u32)>,) =
                        parameters.get().unwrap_or_default();
                    for (id, event, _, _) in events.0 {
                        choose(&chosen, &layout.indicator.borrow(), id, &event);
                    }
                    Some((Vec::<i32>::new(),).to_variant())
                }
                "AboutToShow" => Some((false,).to_variant()),
                "AboutToShowGroup" => Some((Vec::<i32>::new(), Vec::<i32>::new()).to_variant()),
                _ => None,
            };
            invocation.return_value(reply.as_ref());
        })
        .property(|_, _, _, _, property| match property {
            "Version" => 3u32.to_variant(),
            "TextDirection" => "ltr".to_variant(),
            "Status" => "normal".to_variant(),
            _ => Vec::<String>::new().to_variant(),
        })
        .build();
    match menu {
        Ok(menu) => Ok(vec![item, menu]),
        Err(error) => {
            let _ = state.connection.unregister_object(item);
            Err(error)
        }
    }
}

/// Runs a menu entry through the service's own actions, as notifications do.
fn choose(app: &glib::WeakRef<gio::Application>, indicator: &Indicator, id: i32, event: &str) {
    let Some(app) = app.upgrade() else { return };
    if event != "clicked" {
        return;
    }
    match entry(id, indicator) {
        Some(Entry::Open) => app.activate(),
        Some(Entry::Problems) => {
            let account = indicator
                .accounts
                .iter()
                .find(|account| account.status == PanelStatus::Attention)
                .map_or("", |account| account.id.as_str());
            app.activate_action("show-problems", Some(&account.to_variant()));
        }
        Some(Entry::Account(index)) => {
            if let Some(account) = indicator.accounts.get(index) {
                app.activate_action("show-account", Some(&account.id.to_variant()));
            }
        }
        Some(Entry::Quit) => app.activate_action("quit", None),
        Some(Entry::Separator | Entry::AccountsSeparator) | None => {}
    }
}

/// Drawing of the icons that the panel can color to match its theme.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum IconStyle {
    /// Plasma replaces the color scheme classes of its own icon style.
    Plasma,
    /// Other panels, such as Cinnamon's, only recolor symbolic icons.
    Symbolic,
}

impl IconStyle {
    /// Style for `desktop`, the colon-separated `XDG_CURRENT_DESKTOP`.
    fn for_desktop(desktop: &str) -> Self {
        if desktop
            .split(':')
            .any(|name| name.eq_ignore_ascii_case("KDE"))
        {
            Self::Plasma
        } else {
            Self::Symbolic
        }
    }
}

fn icon(status: PanelStatus, style: IconStyle) -> String {
    let state = match status {
        PanelStatus::Synced => "synced",
        PanelStatus::Syncing => "syncing",
        PanelStatus::Paused => "paused",
        PanelStatus::Attention => "attention",
    };
    // Plasma would prefer a symbolic icon that shared the name of its own.
    match style {
        IconStyle::Plasma => format!("{APP_ID}-tray-{state}"),
        IconStyle::Symbolic => format!("{APP_ID}-panel-{state}-symbolic"),
    }
}

impl State {
    fn update(&self, indicator: &Indicator) {
        let previous = self.indicator.replace(indicator.clone());
        let emit = |name: &str, arguments: Option<glib::Variant>| {
            let path = if name == "LayoutUpdated" {
                MENU_PATH
            } else {
                ITEM_PATH
            };
            let interface = if name == "LayoutUpdated" {
                MENU_INTERFACE
            } else {
                ITEM_INTERFACE
            };
            let _ = self
                .connection
                .emit_signal(None, path, interface, name, arguments.as_ref());
        };
        if previous.status != indicator.status {
            emit("NewIcon", None);
            emit("NewStatus", Some((self.status(),).to_variant()));
        }
        let attention = |indicator: &Indicator| indicator.status == PanelStatus::Attention;
        if attention(&previous) != attention(indicator) || previous.accounts != indicator.accounts {
            self.revision.set(self.revision.get().wrapping_add(1));
            emit(
                "LayoutUpdated",
                Some((self.revision.get(), 0i32).to_variant()),
            );
        }
        if previous.title != indicator.title || previous.description != indicator.description {
            emit("NewToolTip", None);
        }
    }

    /// Attention keeps the icon visible in the panel instead of the hidden entries.
    fn status(&self) -> &'static str {
        if self.indicator.borrow().status == PanelStatus::Attention {
            "NeedsAttention"
        } else {
            "Active"
        }
    }

    fn item_property(&self, property: &str) -> glib::Variant {
        let indicator = self.indicator.borrow();
        match property {
            "Category" => "ApplicationStatus".to_variant(),
            "Id" => APP_ID.to_variant(),
            "Title" => "DriveSync".to_variant(),
            "Status" => self.status().to_variant(),
            "WindowId" => 0i32.to_variant(),
            "IconName" => icon(indicator.status, self.icons).to_variant(),
            "AttentionIconName" => icon(PanelStatus::Attention, self.icons).to_variant(),
            "IconThemePath" => "".to_variant(),
            "ToolTip" => (
                "",
                Vec::<(i32, i32, Vec<u8>)>::new(),
                indicator.title.as_str(),
                indicator.description.as_str(),
            )
                .to_variant(),
            "ItemIsMenu" => false.to_variant(),
            "Menu" => glib::variant::ObjectPath::try_from(MENU_PATH)
                .map(|path| path.to_variant())
                .unwrap_or_else(|_| "".to_variant()),
            _ => "".to_variant(),
        }
    }
}

fn properties(
    entry: Entry,
    indicator: &Indicator,
    icons: IconStyle,
) -> HashMap<String, glib::Variant> {
    let mut properties = HashMap::new();
    let mut put = |key: &str, value: glib::Variant| {
        properties.insert(key.to_owned(), value);
    };
    match entry {
        Entry::Separator | Entry::AccountsSeparator => put("type", "separator".to_variant()),
        Entry::Account(index) => {
            if let Some(account) = indicator.accounts.get(index) {
                // A single underscore would mark the access key.
                let label = format!("{}: {}", account.name, account.title).replace('_', "__");
                put("label", label.to_variant());
                put("icon-name", icon(account.status, icons).to_variant());
            }
        }
        Entry::Open => put("label", gettext("Open DriveSync").to_variant()),
        Entry::Problems => {
            put("label", gettext("Show Problems").to_variant());
            put(
                "visible",
                (indicator.status == PanelStatus::Attention).to_variant(),
            );
        }
        Entry::Quit => {
            put("label", gettext("Quit").to_variant());
            put("icon-name", "application-exit".to_variant());
        }
    }
    properties
}

/// The whole menu as dbusmenu's `(ia{sv}av)` layout.
fn layout(
    indicator: &Indicator,
    icons: IconStyle,
) -> (i32, HashMap<String, glib::Variant>, Vec<glib::Variant>) {
    let children = entries(indicator)
        .into_iter()
        .map(|entry| {
            (
                entry.id(),
                properties(entry, indicator, icons),
                Vec::<glib::Variant>::new(),
            )
                .to_variant()
        })
        .collect();
    let mut root = HashMap::new();
    root.insert("children-display".to_owned(), "submenu".to_variant());
    (0, root, children)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::desktop_integration::IndicatorAccount;

    fn indicator(status: PanelStatus) -> Indicator {
        let account = |id: &str, status, title: &str| IndicatorAccount {
            id: id.into(),
            name: format!("my_{id}"),
            status,
            title: title.into(),
        };
        Indicator {
            status,
            title: String::new(),
            description: String::new(),
            accounts: vec![
                account("work", PanelStatus::Synced, "Synchronized"),
                account("home", status, "Status"),
            ],
        }
    }

    #[test]
    fn the_menu_layout_has_the_dbusmenu_signature() {
        let reply = (
            1u32,
            layout(&indicator(PanelStatus::Synced), IconStyle::Symbolic),
        )
            .to_variant();
        assert_eq!(reply.type_().as_str(), "(u(ia{sv}av))");
    }

    #[test]
    fn show_problems_appears_only_while_attention_is_needed() {
        let visible = |status| {
            properties(Entry::Problems, &indicator(status), IconStyle::Symbolic)["visible"]
                .get::<bool>()
        };
        assert_eq!(visible(PanelStatus::Synced), Some(false));
        assert_eq!(visible(PanelStatus::Attention), Some(true));
    }

    #[test]
    fn every_account_shows_its_own_status_before_the_other_entries() {
        let indicator = indicator(PanelStatus::Paused);
        assert_eq!(
            entries(&indicator)[..4],
            [
                Entry::Account(0),
                Entry::Account(1),
                Entry::AccountsSeparator,
                Entry::Open
            ]
        );
        let work = properties(Entry::Account(0), &indicator, IconStyle::Symbolic);
        assert_eq!(
            work["label"].str(),
            Some("my__work: Synchronized"),
            "an underscore of the name is no access key"
        );
        assert_eq!(
            work["icon-name"].get::<String>(),
            Some(icon(PanelStatus::Synced, IconStyle::Symbolic))
        );
        for shown in entries(&indicator) {
            assert_eq!(entry(shown.id(), &indicator), Some(shown));
        }
        assert_eq!(entry(FIRST_ACCOUNT + 2, &indicator), None);
    }

    #[test]
    fn icons_are_exported_under_the_application_id() {
        assert_eq!(
            icon(PanelStatus::Paused, IconStyle::Plasma),
            format!("{APP_ID}-tray-paused")
        );
        assert_eq!(
            icon(PanelStatus::Paused, IconStyle::Symbolic),
            format!("{APP_ID}-panel-paused-symbolic")
        );
    }

    #[test]
    fn only_plasma_receives_the_icons_that_it_colors() {
        assert_eq!(IconStyle::for_desktop("KDE"), IconStyle::Plasma);
        for desktop in ["X-Cinnamon", "XFCE", "ubuntu:MATE", ""] {
            assert_eq!(
                IconStyle::for_desktop(desktop),
                IconStyle::Symbolic,
                "{desktop}"
            );
        }
    }
}
