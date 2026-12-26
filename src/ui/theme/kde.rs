//! Appearance of the KDE session, read through the Settings portal. The portal reports
//! changes and, unlike `kdeglobals`, needs no access to the files of the user.
use adw::gtk::{
    gio::{self, prelude::*},
    glib,
};
use std::{cell::RefCell, collections::HashMap, rc::Rc};

const PORTAL: &str = "org.freedesktop.portal.Desktop";
const PATH: &str = "/org/freedesktop/portal/desktop";
const INTERFACE: &str = "org.freedesktop.portal.Settings";
const PREFIX: &str = "org.kde.kdeglobals.";
const GROUPS: [&str; 1] = ["org.kde.kdeglobals.*"];

type Groups = HashMap<String, HashMap<String, glib::Variant>>;

thread_local! {
    static PROXY: RefCell<Option<gio::DBusProxy>> = const { RefCell::new(None) };
}

/// Calls `changed` with the settings of the KDE session, as `Group/Key`, now and
/// whenever they change. Never calls it in a session without them.
pub(super) fn watch(changed: impl Fn(HashMap<String, String>) + 'static) {
    let changed = Rc::new(changed);
    glib::spawn_future_local(async move {
        let Ok(portal) = gio::DBusProxy::for_bus_future(
            gio::BusType::Session,
            gio::DBusProxyFlags::DO_NOT_LOAD_PROPERTIES,
            None,
            PORTAL,
            PATH,
            INTERFACE,
        )
        .await
        else {
            return;
        };
        // The scheme is announced once, by name, after all of its colors changed.
        portal.connect_local("g-signal", false, {
            let changed = changed.clone();
            move |values| {
                let portal = values[0].get::<gio::DBusProxy>().ok()?;
                let parameters = values[3].get::<glib::Variant>().ok()?;
                let group = parameters.try_child_value(0)?;
                if group.str()?.starts_with(PREFIX) {
                    glib::spawn_future_local(read(portal, changed.clone()));
                }
                None
            }
        });
        // Changes arrive only while the proxy exists.
        PROXY.set(Some(portal.clone()));
        read(portal, changed).await;
    });
}

async fn read(portal: gio::DBusProxy, changed: Rc<impl Fn(HashMap<String, String>)>) {
    let reply = portal
        .call_future(
            "ReadAll",
            Some(&(GROUPS.as_slice(),).to_variant()),
            gio::DBusCallFlags::NONE,
            -1,
        )
        .await;
    let Some((groups,)) = reply.ok().and_then(|reply| reply.get::<(Groups,)>()) else {
        return;
    };
    let settings = flatten(groups);
    if !settings.is_empty() {
        changed(settings);
    }
}

fn flatten(groups: Groups) -> HashMap<String, String> {
    let mut settings = HashMap::new();
    for (group, entries) in groups {
        let Some(group) = group.strip_prefix(PREFIX) else {
            continue;
        };
        for (key, value) in entries {
            if let Some(value) = value.str() {
                settings.insert(format!("{group}/{key}"), value.to_owned());
            }
        }
    }
    settings
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_text_of_the_kde_session_is_kept() {
        let entries = |value: glib::Variant| HashMap::from([("Theme".to_owned(), value)]);
        let settings = flatten(HashMap::from([
            (
                "org.kde.kdeglobals.Icons".to_owned(),
                entries("breeze-dark".to_variant()),
            ),
            (
                "org.kde.kdeglobals.Sounds".to_owned(),
                entries(true.to_variant()),
            ),
            (
                "org.gnome.desktop.interface".to_owned(),
                entries("Adwaita".to_variant()),
            ),
        ]));
        assert_eq!(
            settings,
            HashMap::from([("Icons/Theme".to_owned(), "breeze-dark".to_owned())])
        );
    }
}
