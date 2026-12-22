// SPDX-License-Identifier: GPL-3.0-only
import QtQuick
import QtQuick.Layouts
import QtQuick.Controls as QQC2
import org.kde.kirigami as Kirigami
import org.kde.ki18n
import org.kde.kirigamiaddons.formcard as FormCard
import com.rtosta.DriveSync.Plasma

/// What keeps an account from being synchronized: conflicts to decide and items
/// that failed.
FormCard.FormCardPage {
    id: page

    required property string accountId
    readonly property string provider: Store.provider(accountId)
    property var conflicts: []
    property var failures: []
    property bool loaded: false

    title: KI18n.i18nc("@title:window", "Problems")

    function refresh() {
        Engine.call("ListConflicts", [accountId], (result, error) => {
            page.conflicts = !error && result.Ok ? result.Ok : [];
        });
        Engine.call("SynchronizationFailureDetails", [accountId], (result, error) => {
            page.failures = !error && Array.isArray(result) ? result : [];
            page.loaded = true;
        });
    }

    Component.onCompleted: refresh()

    Connections {
        target: Engine
        function onViewChanged(scope) {
            if (scope === page.accountId) {
                refreshLater.restart();
            }
        }
    }
    Timer {
        id: refreshLater
        interval: 1000
        onTriggered: page.refresh()
    }

    Kirigami.PlaceholderMessage {
        Layout.fillWidth: true
        Layout.topMargin: Kirigami.Units.gridUnit * 4
        visible: page.loaded && page.conflicts.length === 0 && page.failures.length === 0
        icon.name: "state-ok"
        text: KI18n.i18nc("@info:placeholder", "No Problems")
    }

    FormCard.FormHeader {
        visible: page.conflicts.length > 0
        title: KI18n.i18nc("@title:group", "Conflicts")
    }
    FormCard.FormSectionText {
        visible: page.conflicts.length > 0
        text: Presentation.named(KI18n.i18nc("@info", "The file changed on this computer and in Drive. Choose which version to keep; the other one is saved for recovery."), page.provider)
    }
    FormCard.FormCard {
        visible: page.conflicts.length > 0
        Repeater {
            model: page.conflicts
            delegate: FormCard.FormButtonDelegate {
                required property var modelData
                icon.name: "vcs-conflicting"
                text: modelData.local_path ? modelData.local_path.split("/").pop() : KI18n.i18nc("@info", "Unknown file")
                description: modelData.resolution_pending ? KI18n.i18nc("@info:status", "Applying the choice…") : (modelData.local_path ?? "")
                enabled: modelData.can_resolve && !modelData.resolution_pending
                onClicked: applicationWindow().pageStack.push(Qt.resolvedUrl("ConflictPage.qml"), { accountId: page.accountId, conflict: modelData })
            }
        }
    }

    FormCard.FormHeader {
        visible: page.failures.length > 0
        title: KI18n.i18nc("@title:group", "Not Synchronized")
    }
    FormCard.FormSectionText {
        visible: page.failures.length > 0
        text: KI18n.i18nc("@info", "DriveSync retries these items automatically.")
    }
    FormCard.FormCard {
        visible: page.failures.length > 0
        Repeater {
            model: page.failures
            delegate: FormCard.FormTextDelegate {
                required property var modelData
                icon.name: "data-error"
                text: Presentation.itemName(modelData.item) || KI18n.i18nc("@info", "Unknown item")
                description: modelData.item?.local_path ?? ""
            }
        }
    }
}
