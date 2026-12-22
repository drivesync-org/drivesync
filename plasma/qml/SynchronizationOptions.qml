// SPDX-License-Identifier: GPL-3.0-only
import QtQuick
import org.kde.ki18n
import org.kde.kirigamiaddons.formcard as FormCard
import com.rtosta.DriveSync.Plasma

/// How one account synchronizes: direction, files on demand and deletions.
FormCard.FormCard {
    id: options

    /// Service of the account.
    property string provider: ""
    property alias onDemand: onDemand.checked
    property alias propagateDeletions: propagate.checked
    property alias confirmDeletions: confirm.checked
    readonly property string direction: directionBox.currentValue ?? "Bidirectional"

    function setDirection(value) {
        directionBox.currentIndex = directionBox.model.findIndex(entry => entry.value === value);
    }

    /// The preferences object of the service's contract.
    function preferences() {
        return {
            direction: direction,
            propagate_deletions: propagate.checked,
            confirm_deletions: propagate.checked && confirm.checked
        };
    }

    FormCard.FormComboBoxDelegate {
        id: directionBox
        currentIndex: 0
        text: KI18n.i18nc("@label:listbox", "Direction")
        textRole: "text"
        valueRole: "value"
        model: [
            { text: Presentation.directionText("Bidirectional"), value: "Bidirectional" },
            { text: Presentation.directionText("DownloadOnly"), value: "DownloadOnly" },
            { text: Presentation.directionText("UploadOnly"), value: "UploadOnly" }
        ]
    }
    FormCard.FormDelegateSeparator {}
    FormCard.FormSwitchDelegate {
        id: onDemand
        text: KI18n.i18nc("@option:check", "Download files on demand")
        description: Presentation.named(KI18n.i18nc("@info", "New Drive files appear as placeholders and download when opened."), options.provider)
    }
    FormCard.FormDelegateSeparator {}
    FormCard.FormSwitchDelegate {
        id: propagate
        checked: true
        text: KI18n.i18nc("@option:check", "Synchronize deletions")
        description: KI18n.i18nc("@info", "Deleting on one side moves the matching copy to the trash on the other.")
    }
    FormCard.FormDelegateSeparator {}
    FormCard.FormSwitchDelegate {
        id: confirm
        checked: true
        enabled: propagate.checked
        text: KI18n.i18nc("@option:check", "Ask before synchronizing deletions")
    }
}
