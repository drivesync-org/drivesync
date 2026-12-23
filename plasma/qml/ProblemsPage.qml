// SPDX-License-Identifier: GPL-3.0-only
import QtQuick
import QtQuick.Layouts
import QtQuick.Controls as QQC2
import org.kde.kirigami as Kirigami
import org.kde.ki18n
import org.kde.kirigamiaddons.formcard as FormCard
import com.rtosta.DriveSync.Plasma

/// What keeps an account from being synchronized: conflicts to decide and items
/// that failed, and verifications that stopped without an error.
FormCard.FormCardPage {
    id: page

    required property string accountId
    readonly property string provider: Store.provider(accountId)
    property var conflicts: []
    property var failures: []
    property string unfinished: ""
    property string earlier: ""
    property bool retrying: false
    property string retryError: ""
    property bool loaded: false

    title: KI18n.i18nc("@title:window", "Problems")

    function refresh() {
        Engine.call("ListConflicts", [accountId], (result, error) => {
            page.conflicts = !error && result.Ok ? result.Ok : [];
        });
        Engine.call("SynchronizationFailureDetails", [accountId], (result, error) => {
            const details = !error && Array.isArray(result) ? result : [];
            const messages = code => details.filter(detail => detail.code === code).map(detail => detail.message).join("\n\n");
            page.failures = details.filter(detail => !detail.code.startsWith("Verification"));
            page.unfinished = messages("VerificationUnfinished");
            page.earlier = messages("VerificationRepeated");
            if (page.unfinished === "") {
                page.retrying = false;
            }
            page.loaded = true;
        });
    }

    function retryVerification() {
        page.retrying = true;
        page.retryError = "";
        Engine.call("RetryVerification", [accountId], (result, error) => {
            if (error || !result || result.Err !== undefined) {
                page.retrying = false;
                page.retryError = KI18n.i18nc("@info", "The account could not be verified again.");
            }
        });
    }

    function copy(text) {
        clipboard.text = text;
        clipboard.selectAll();
        clipboard.copy();
    }

    Component.onCompleted: refresh()

    /// Carries details to the clipboard; never shown.
    TextEdit {
        id: clipboard
        visible: false
    }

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
        visible: page.loaded && page.conflicts.length === 0 && page.failures.length === 0 && page.unfinished === "" && page.earlier === ""
        icon.name: "state-ok"
        text: KI18n.i18nc("@info:placeholder", "No Problems")
    }

    FormCard.FormHeader {
        visible: page.unfinished !== "" || page.earlier !== ""
        title: KI18n.i18nc("@title:group", "Verification")
    }
    FormCard.FormCard {
        visible: page.unfinished !== "" || page.earlier !== ""
        FormCard.FormTextDelegate {
            visible: page.unfinished !== ""
            icon.name: "state-warning"
            text: KI18n.i18nc("@info:status", "Verification did not finish")
            description: page.retryError || KI18n.i18nc("@info", "DriveSync read the account again and still could not confirm it. No file was changed because of this.")
        }
        FormCard.FormButtonDelegate {
            visible: page.unfinished !== ""
            enabled: !page.retrying
            icon.name: "view-refresh"
            text: page.retrying ? KI18n.i18nc("@info:status", "Reading the account again…") : KI18n.i18nc("@action:button", "Try Again")
            onClicked: page.retryVerification()
        }
        FormCard.FormTextDelegate {
            visible: page.earlier !== ""
            icon.name: "state-information"
            text: KI18n.i18nc("@info:status", "The verification stopped and was started again")
            description: KI18n.i18nc("@info", "DriveSync read the account again. The details help to find the cause.")
        }
        FormCard.FormButtonDelegate {
            icon.name: "edit-copy"
            text: KI18n.i18nc("@action:button", "Copy Details")
            onClicked: page.copy([page.unfinished, page.earlier].filter(text => text !== "").join("\n\n"))
        }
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
