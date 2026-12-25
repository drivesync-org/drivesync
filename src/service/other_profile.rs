//! Files of the other installation.
//!
//! The regular and the Devel application declare the same file types, so with both installed the
//! desktop may hand either one a file of the other. Only the owner has the account of that file.
use crate::{application::APP_ID, services::local_folder};
use adw::{
    gtk::{gio, glib},
    prelude::*,
};

/// The regular application, for the Devel one. The regular application never forwards, so a
/// file cannot go back and forth, and it needs no permission to reach a development build.
fn regular(id: &str) -> Option<&str> {
    id.strip_suffix(".Devel")
}

/// Hands `file` to the regular application when no folder in `roots` holds it. Returns whether
/// that application took it.
pub(super) async fn take(
    file: &gio::File,
    roots: &[String],
    context: &gio::AppLaunchContext,
) -> bool {
    let Some(id) = regular(APP_ID) else {
        return false;
    };
    let Some(path) = local_folder::outside_roots(file, roots) else {
        return false;
    };
    forward(id, &gio::File::for_path(path), context).await
}

async fn forward(id: &str, file: &gio::File, context: &gio::AppLaunchContext) -> bool {
    let Ok(connection) = gio::bus_get_future(gio::BusType::Session).await else {
        return false;
    };
    connection
        .call_future(
            Some(id),
            &format!("/{}", id.replace('.', "/")),
            "org.freedesktop.Application",
            "Open",
            Some(&request(file, context)),
            None,
            gio::DBusCallFlags::NONE,
            -1,
        )
        .await
        .is_ok()
}

/// Arguments of `Open`: the file, and the token that lets the opened window come to the front.
fn request(file: &gio::File, context: &gio::AppLaunchContext) -> glib::Variant {
    let data = glib::VariantDict::new(None);
    if let Some(token) = context.startup_notify_id(gio::AppInfo::NONE, &[]) {
        data.insert("activation-token", token.as_str());
    }
    glib::Variant::tuple_from_iter([vec![file.uri().to_string()].to_variant(), data.end()])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_devel_application_hands_files_over() {
        assert_eq!(
            regular("com.rtosta.DriveSync.Devel"),
            Some("com.rtosta.DriveSync")
        );
        assert_eq!(regular("com.rtosta.DriveSync"), None);
    }

    #[test]
    fn the_request_has_the_form_the_desktop_uses() {
        let file = gio::File::for_path("/tmp/a b.txt.dsync");
        let request = request(&file, &gio::AppLaunchContext::new());
        assert_eq!(request.type_().as_str(), "(asa{sv})");
        assert_eq!(
            request.child_value(0).get::<Vec<String>>().unwrap(),
            ["file:///tmp/a%20b.txt.dsync"]
        );
    }

    #[test]
    #[ignore = "requires an isolated session bus"]
    fn the_regular_application_receives_the_file() {
        use std::{cell::RefCell, rc::Rc};
        let id = "com.rtosta.DriveSync";
        let context = glib::MainContext::default();
        let _owner = context.acquire().unwrap();
        let file = gio::File::for_path("/tmp/a b.txt.dsync");
        let launch = gio::AppLaunchContext::new();
        // Without the regular application, the caller keeps the request and its error.
        assert!(!context.block_on(forward(id, &file, &launch)));

        let app = gio::Application::new(Some(id), gio::ApplicationFlags::HANDLES_OPEN);
        let received = Rc::new(RefCell::new(Vec::new()));
        app.connect_open({
            let received = received.clone();
            move |_, files, _| {
                let uris = files.iter().map(|file| file.uri().to_string());
                received.borrow_mut().extend(uris);
            }
        });
        app.register(gio::Cancellable::NONE).unwrap();
        assert!(context.block_on(forward(id, &file, &launch)));
        assert_eq!(*received.borrow(), ["file:///tmp/a%20b.txt.dsync"]);
    }
}
