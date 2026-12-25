// SPDX-License-Identifier: GPL-3.0-only
import org.kde.kirigami as Kirigami
import org.kde.ki18n
import com.rtosta.DriveSync.Plasma

/// Asks before a local folder that another cloud folder used is synchronized with the
/// chosen one. Nothing was saved when it opens.
Kirigami.PromptDialog {
    id: dialog

    /// Continues with the choices as they are.
    property var proceed: null
    property int count: 0

    signal chooseAnother()

    /// Calls `proceed` at once, or after the user accepts mixing the folders. `stop` runs
    /// first when the choices have to wait for the user.
    function check(configuration, stop, proceed) {
        Engine.call("LeftoverItems", [configuration], (left, failure) => {
            // The check only serves to warn; saving makes its own.
            if (failure || !left) {
                proceed();
                return;
            }
            stop();
            dialog.count = left;
            dialog.proceed = proceed;
            dialog.open();
        });
    }

    title: KI18n.i18nc("@title:dialog", "Mix Two Cloud Folders?")
    subtitle: KI18n.i18ncp("@info", "This folder still has %1 item that was synchronized with another cloud folder.", "This folder still has %1 items that were synchronized with another cloud folder.", count)
        + "\n\n" + KI18n.i18nc("@info", "If you continue, the contents of the two folders are mixed: files can be uploaded again as duplicates, and shortcuts to online files can stop opening. No file is deleted.")
        + "\n\n" + KI18n.i18nc("@info", "To keep them apart, choose an empty folder.")
    maximumWidth: Kirigami.Units.gridUnit * 28
    standardButtons: Kirigami.Dialog.NoButton
    customFooterActions: [
        Kirigami.Action {
            text: KI18n.i18nc("@action:button", "Choose Another Folder")
            icon.name: "folder-open"
            onTriggered: {
                dialog.close();
                dialog.chooseAnother();
            }
        },
        Kirigami.Action {
            text: KI18n.i18nc("@action:button", "Use Anyway")
            icon.name: "dialog-ok"
            onTriggered: {
                dialog.close();
                dialog.proceed();
            }
        },
        Kirigami.Action {
            text: KI18n.i18nc("@action:button", "Cancel")
            icon.name: "dialog-cancel"
            onTriggered: dialog.close()
        }
    ]
}
