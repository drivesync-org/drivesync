//! Account disconnection confirmation. Emits user intent without performing I/O.
use adw::{gtk, prelude::*};
use gettextrs::gettext;
/// Makes the account identity explicit and explains the local-only operation.
pub(crate) fn disconnect(parent: &gtk::Window, identity: &str, callback: impl Fn(bool) + 'static) {
    let dialog = adw::AlertDialog::new( Some(&gettext("Disconnect account?")), Some(&gettext("This removes the account and its saved setup from DriveSync. Files on this computer and in the cloud are kept.")));
    dialog.set_body_use_markup(false);
    let identity = gtk::Label::builder()
        .label(identity)
        .wrap(true)
        .selectable(true)
        .build();
    dialog.set_extra_child(Some(&identity));
    dialog.add_responses(&[
        ("cancel", &gettext("Cancel")),
        ("disconnect", &gettext("Disconnect")),
    ]);
    dialog.set_response_appearance("disconnect", adw::ResponseAppearance::Destructive);
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");
    dialog.set_widget_name("disconnect-account-confirmation");
    let answered = std::cell::Cell::new(false);
    dialog.connect_response(None, move |_, response| {
        if !answered.replace(true) {
            callback(response == "disconnect");
        }
    });
    dialog.present(Some(parent));
}

/// Answer to [`mixed_folders`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MixedFolders {
    ChooseAnother,
    UseAnyway,
    Cancel,
}
/// Warns that the local folder still holds `count` items of another cloud folder.
pub(crate) async fn mixed_folders(
    parent: &impl IsA<gtk::Widget>,
    folder: &str,
    count: usize,
) -> MixedFolders {
    let left = gettextrs::ngettext(
        "This folder still has {count} item that was synchronized with another cloud folder.",
        "This folder still has {count} items that were synchronized with another cloud folder.",
        u32::try_from(count).unwrap_or(u32::MAX),
    )
    .replace("{count}", &count.to_string());
    let effect = gettext("If you continue, the contents of the two folders are mixed: files can be uploaded again as duplicates, and shortcuts to online files can stop opening. No file is deleted.");
    let advice = gettext("To keep them apart, choose an empty folder.");
    let dialog = adw::AlertDialog::new(
        Some(&gettext("Mix two cloud folders?")),
        Some(&format!("{left}\n\n{effect}\n\n{advice}")),
    );
    dialog.set_body_use_markup(false);
    let folder = gtk::Label::builder()
        .label(folder)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .justify(gtk::Justification::Center)
        .css_classes(["dim-label"])
        .build();
    dialog.set_extra_child(Some(&folder));
    dialog.add_responses(&[
        ("cancel", &gettext("Cancel")),
        ("continue", &gettext("Use Anyway")),
        ("choose", &gettext("Choose Another Folder")),
    ]);
    dialog.set_response_appearance("choose", adw::ResponseAppearance::Suggested);
    dialog.set_response_appearance("continue", adw::ResponseAppearance::Destructive);
    dialog.set_default_response(Some("choose"));
    dialog.set_close_response("cancel");
    dialog.set_widget_name("mixed-folders-confirmation");
    match dialog.choose_future(Some(parent)).await.as_str() {
        "choose" => MixedFolders::ChooseAnother,
        "continue" => MixedFolders::UseAnyway,
        _ => MixedFolders::Cancel,
    }
}
