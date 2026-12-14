use super::portal::{decode, options};
use super::*;
use adw::prelude::*;
use std::collections::HashMap;
#[test]
fn grants_distinguish_background_from_actual_autostart_and_fail_closed() {
    for (code, background, autostart, expected) in [
        (
            0u32,
            true,
            true,
            Grant {
                background: true,
                autostart: true,
            },
        ),
        (
            0,
            true,
            false,
            Grant {
                background: true,
                autostart: false,
            },
        ),
        (0, false, true, Grant::default()),
        (1, true, true, Grant::default()),
        (2, true, true, Grant::default()),
    ] {
        let values = HashMap::from([
            ("background", background.to_variant()),
            ("autostart", autostart.to_variant()),
        ]);
        assert_eq!(decode(&(code, values).to_variant()), expected);
    }
    assert_eq!(decode(&"invalid".to_variant()), Grant::default());
    assert_eq!(
        decode(&(0u32, HashMap::<String, glib::Variant>::new()).to_variant()),
        Grant::default()
    );
}
#[test]
fn requests_carry_the_stored_startup_choice_as_an_argument_array() {
    let hidden = options(
        "test_token",
        Startup {
            autostart: true,
            hidden: true,
        },
    );
    assert_eq!(hidden["autostart"].get::<bool>(), Some(true));
    assert_eq!(
        hidden["commandline"].get::<Vec<String>>(),
        Some(vec!["drivesync".into(), "--background".into()])
    );
    assert_eq!(hidden["dbus-activatable"].get::<bool>(), Some(false));
    assert_eq!(
        hidden["handle_token"].get::<String>().as_deref(),
        Some("test_token")
    );
    let visible = options(
        "test_token",
        Startup {
            autostart: false,
            hidden: false,
        },
    );
    assert_eq!(visible["autostart"].get::<bool>(), Some(false));
    assert_eq!(
        visible["commandline"].get::<Vec<String>>(),
        Some(vec!["drivesync".into()])
    );
}
