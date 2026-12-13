//! Optional desktop observations never grant access or control extensions.
use adw::{gtk, prelude::*};
use gettextrs::gettext;

const EXTENSION_UUID: &str = "drivesync@drivesync-org.github.io";

/// Query the Shell's live API when already reachable. A denied/missing service is
/// unknown, not evidence that an extension is absent. Never auto-start the Shell.
async fn shell_status() -> Option<String> {
    use gtk::{gio, glib};
    let connection = gio::bus_get_future(gio::BusType::Session).await.ok()?;
    let reply = connection
        .call_future(
            Some("org.gnome.Shell.Extensions"),
            "/org/gnome/Shell/Extensions",
            "org.gnome.Shell.Extensions",
            "GetExtensionInfo",
            Some(&(EXTENSION_UUID,).to_variant()),
            None,
            gio::DBusCallFlags::NO_AUTO_START,
            2000,
        )
        .await
        .ok()?;
    let (info,) = reply.get::<(std::collections::HashMap<String, glib::Variant>,)>()?;
    describe_shell(&info)
}

fn describe_shell(info: &std::collections::HashMap<String, gtk::glib::Variant>) -> Option<String> {
    if info.is_empty() {
        return Some(gettext("Not listed by GNOME Shell"));
    }
    if info.get("uuid")?.get::<String>()? != EXTENSION_UUID {
        return None;
    }
    match info.get("state")?.get::<f64>()? {
        1.0 => Some(gettext("Installed · Active")),
        2.0 | 6.0 => Some(gettext("Installed · Inactive")),
        3.0 => Some(gettext("Installed · Error")),
        4.0 => Some(gettext("Installed · Incompatible")),
        _ => None,
    }
}

pub(super) fn observe_shell(row: &adw::ActionRow) {
    let generation = std::rc::Rc::new(std::cell::Cell::new(0_u64));
    row.connect_unmap({
        let generation = generation.clone();
        move |_| generation.set(generation.get().wrapping_add(1))
    });
    row.connect_map(move |row| {
        let generation = generation.clone();
        let request = generation.get();
        row.set_subtitle(&gettext("Installation and activation not verified"));
        let weak = row.downgrade();
        gtk::glib::spawn_future_local(async move {
            loop {
                let status = shell_status().await;
                if request != generation.get() {
                    return;
                }
                let Some(row) = weak.upgrade().filter(|row| row.is_mapped()) else {
                    return;
                };
                row.set_subtitle(
                    &status.unwrap_or_else(|| gettext("Installation and activation not verified")),
                );
                drop(row);
                gtk::glib::timeout_future_seconds(5).await;
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use gtk::glib::variant::ToVariant;

    #[test]
    fn shell_observations_do_not_guess_unknown_states() {
        let mut info = std::collections::HashMap::new();
        assert_eq!(
            describe_shell(&info).as_deref(),
            Some("Not listed by GNOME Shell")
        );
        info.insert("state".into(), 1.0_f64.to_variant());
        assert_eq!(describe_shell(&info), None);
        info.insert("uuid".into(), EXTENSION_UUID.to_variant());
        assert_eq!(describe_shell(&info).as_deref(), Some("Installed · Active"));
        info.insert("state".into(), 2.0_f64.to_variant());
        assert_eq!(
            describe_shell(&info).as_deref(),
            Some("Installed · Inactive")
        );
        for state in [5.0_f64, 7.0, 8.0, 99.0, 1.5, f64::NAN] {
            info.insert("state".into(), state.to_variant());
            assert_eq!(describe_shell(&info).as_deref(), None);
        }
        info.insert("state".into(), "1".to_variant());
        assert_eq!(describe_shell(&info).as_deref(), None);
    }
}
