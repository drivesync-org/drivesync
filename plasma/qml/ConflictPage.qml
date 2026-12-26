// SPDX-License-Identifier: GPL-3.0-only
import QtQuick
import QtQuick.Layouts
import QtQuick.Controls as QQC2
import org.kde.kirigami as Kirigami
import org.kde.ki18n
import org.kde.coreaddons as KCoreAddons
import org.kde.kirigamiaddons.formcard as FormCard
import com.rtosta.DriveSync.Plasma

/// Both versions of a conflicting file, and the choice between them.
FormCard.FormCardPage {
    id: page

    required property string accountId
    readonly property string provider: Store.provider(accountId)
    required property var conflict
    property string error: ""
    property bool applying: false

    title: conflict.local_path ? conflict.local_path.split("/").pop() : KI18n.i18nc("@title:window", "Conflict")

    readonly property bool deletion: conflict.local.deleted || conflict.remote.deleted

    function versionText(version) {
        if (version.deleted) {
            return KI18n.i18nc("@info", "The file was deleted.");
        }
        const parts = [];
        if (version.modified_at) {
            parts.push(KI18n.i18nc("@info", "Modified %1", Presentation.dateText(version.modified_at)));
        }
        if (version.size !== null && version.size !== undefined) {
            parts.push(KCoreAddons.Format.formatByteSize(version.size));
        }
        return parts.join(" · ") || KI18n.i18nc("@info", "No details available");
    }

    function resolve(choice) {
        applying = true;
        error = "";
        Engine.call("ResolveConflict", [{
            account_id: accountId,
            conflict_id: conflict.id,
            expected_revision: conflict.revision,
            choice: choice
        }], (result, failure) => {
            applying = false;
            if (!failure && result.Ok !== undefined) {
                applicationWindow().showPassiveNotification(KI18n.i18nc("@info", "Choice applied."));
                applicationWindow().pageStack.pop();
            } else if (result?.Err === "Stale") {
                error = KI18n.i18nc("@info", "The file changed again. Review the conflict once more.");
            } else {
                error = KI18n.i18nc("@info", "The choice could not be applied. Try again.");
            }
        });
    }

    header: Kirigami.InlineMessage {
        position: Kirigami.InlineMessage.Position.Header
        type: Kirigami.MessageType.Error
        visible: page.error.length > 0
        text: page.error
    }

    FormCard.FormSectionText {
        Layout.topMargin: Kirigami.Units.largeSpacing
        text: page.deletion ? KI18n.i18nc("@info", "Keeping the changed version brings the file back. Keeping the deletion moves the other copy to the trash.") : KI18n.i18nc("@info", "The version that is not kept is saved in the recovery folder.")
    }

    FormCard.FormCard {
        FormCard.FormTextDelegate {
            icon.name: "computer"
            text: KI18n.i18nc("@label", "On This Computer")
            description: page.versionText(page.conflict.local)
        }
        FormCard.FormButtonDelegate {
            icon.name: "dialog-ok-apply"
            text: page.conflict.local.deleted ? KI18n.i18nc("@action:button", "Keep the Deletion") : KI18n.i18nc("@action:button", "Keep This Computer’s Version")
            enabled: !page.applying
            onClicked: page.resolve("KeepLocal")
        }
    }

    FormCard.FormCard {
        Layout.topMargin: Kirigami.Units.largeSpacing
        FormCard.FormTextDelegate {
            icon.name: "folder-cloud"
            text: Presentation.named(KI18n.i18nc("@label", "In Drive"), page.provider)
            description: page.versionText(page.conflict.remote)
        }
        FormCard.FormButtonDelegate {
            icon.name: "dialog-ok-apply"
            text: page.conflict.remote.deleted ? KI18n.i18nc("@action:button", "Keep the Deletion") : Presentation.named(KI18n.i18nc("@action:button", "Keep the Drive Version"), page.provider)
            enabled: !page.applying
            onClicked: page.resolve("KeepRemote")
        }
    }

    FormCard.FormCard {
        Layout.topMargin: Kirigami.Units.largeSpacing
        FormCard.FormButtonDelegate {
            icon.name: "folder-open"
            text: KI18n.i18nc("@action:button", "Open Recovery Folder")
            onClicked: Qt.openUrlExternally("file://" + page.conflict.archive_path)
        }
    }
}
