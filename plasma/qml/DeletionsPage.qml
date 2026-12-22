// SPDX-License-Identifier: GPL-3.0-only
import QtQuick
import QtQuick.Layouts
import QtQuick.Controls as QQC2
import org.kde.kirigami as Kirigami
import org.kde.ki18n
import org.kde.kirigamiaddons.formcard as FormCard
import com.rtosta.DriveSync.Plasma

/// Deletions waiting for approval. Approved items go to the trash of the other side;
/// declined items are restored.
FormCard.FormCardPage {
    id: page

    required property string accountId
    readonly property string provider: Store.provider(accountId)
    property var deletions: []
    property bool loaded: false
    property bool answering: false

    title: KI18n.i18nc("@title:window", "Review Deletions")

    function refresh() {
        Engine.call("PendingDeletions", [accountId], (result, error) => {
            page.deletions = !error && result.Ok ? result.Ok : [];
            page.loaded = true;
        });
    }

    function answer(allow) {
        answering = true;
        Engine.call("AnswerDeletions", [accountId, deletions.map(item => item.id), allow], (result, error) => {
            answering = false;
            if (!error && result.Ok === true) {
                applicationWindow().showPassiveNotification(allow
                    ? KI18n.i18nc("@info", "Moved to the trash.")
                    : KI18n.i18nc("@info", "Items restored."));
            } else {
                applicationWindow().showPassiveNotification(KI18n.i18nc("@info", "The list changed. Review it again."));
            }
            refresh();
        });
    }

    Component.onCompleted: refresh()

    actions: [
        Kirigami.Action {
            text: KI18n.i18nc("@action:button", "Move to Trash")
            icon.name: "user-trash"
            enabled: page.deletions.length > 0 && !page.answering
            onTriggered: page.answer(true)
        },
        Kirigami.Action {
            text: KI18n.i18nc("@action:button", "Restore All")
            icon.name: "edit-undo"
            enabled: page.deletions.length > 0 && !page.answering
            onTriggered: page.answer(false)
        }
    ]

    Kirigami.PlaceholderMessage {
        Layout.fillWidth: true
        Layout.topMargin: Kirigami.Units.gridUnit * 4
        visible: page.loaded && page.deletions.length === 0
        icon.name: "state-ok"
        text: KI18n.i18nc("@info:placeholder", "Nothing to Review")
    }

    FormCard.FormSectionText {
        Layout.topMargin: Kirigami.Units.largeSpacing
        visible: page.deletions.length > 0
        text: KI18n.i18nc("@info", "These items were deleted on one side. Moving them to the trash removes the matching copy on the other side; restoring brings them back.")
    }

    FormCard.FormCard {
        visible: page.deletions.length > 0
        Repeater {
            model: page.deletions
            delegate: FormCard.FormTextDelegate {
                required property var modelData
                icon.name: modelData.is_directory ? "folder" : "text-x-generic"
                text: modelData.display_name
                description: modelData.target === "Remote"
                    ? Presentation.named(KI18n.i18nc("@info", "Deleted on this computer; the copy in Drive goes to the trash"), page.provider)
                    : Presentation.named(KI18n.i18nc("@info", "Deleted in Drive; the copy on this computer goes to the trash"), page.provider)
            }
        }
    }
}
