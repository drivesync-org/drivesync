// SPDX-License-Identifier: GPL-3.0-only
import QtQuick
import QtQuick.Layouts
import QtQuick.Controls as QQC2
import org.kde.kirigami as Kirigami
import org.kde.ki18n
import org.kde.kirigamiaddons.formcard as FormCard
import com.rtosta.DriveSync.Plasma

/// One account: its health, its folders, what it is doing and its choices.
FormCard.FormCardPage {
    id: page

    required property string accountId
    readonly property string provider: Store.provider(accountId)

    readonly property var account: Store.account(accountId)
    readonly property var view: Store.view(accountId)
    readonly property var root: view?.root ?? null
    readonly property var configuration: Store.configurations[accountId] ?? null
    readonly property var attention: view?.state?.attention ?? null
    property int pendingDeletions: 0

    title: Store.accountName(account)

    function refreshDeletions() {
        Engine.call("PendingDeletions", [accountId], (result, error) => {
            page.pendingDeletions = !error && result.Ok ? result.Ok.length : 0;
        });
    }

    onViewChanged: refreshDeletions()
    Component.onCompleted: refreshDeletions()

    actions: [
        Kirigami.Action {
            text: KI18n.i18nc("@action:button", "Open Folder")
            icon.name: "folder-open"
            enabled: page.configuration !== null
            onTriggered: Qt.openUrlExternally(page.configuration.local_uri)
        },
        Kirigami.Action {
            text: Presentation.named(KI18n.i18nc("@action:button", "Open in Drive"), page.provider)
            icon.name: "internet-services"
            enabled: page.configuration !== null
            onTriggered: Qt.openUrlExternally(Presentation.remoteFolderUrl(page.configuration, page.provider))
        },
        Kirigami.Action {
            text: KI18n.i18nc("@action:button", "Recent Activity")
            icon.name: "view-history"
            onTriggered: applicationWindow().pageStack.push(Qt.resolvedUrl("ActivityPage.qml"), { accountId: page.accountId })
        },
        Kirigami.Action {
            text: KI18n.i18nc("@action:button", "Rename…")
            icon.name: "edit-rename"
            displayHint: Kirigami.DisplayHint.AlwaysHide
            onTriggered: renameDialog.open()
        },
        Kirigami.Action {
            text: KI18n.i18nc("@action:button", "Change Folders and Options…")
            icon.name: "configure"
            displayHint: Kirigami.DisplayHint.AlwaysHide
            onTriggered: applicationWindow().pageStack.layers.push(Qt.resolvedUrl("FolderSetupPage.qml"), { accountId: page.accountId, editing: true })
        },
        Kirigami.Action {
            text: KI18n.i18nc("@action:button", "Disconnect Account…")
            icon.name: "list-remove-user"
            displayHint: Kirigami.DisplayHint.AlwaysHide
            onTriggered: disconnectDialog.open()
        }
    ]

    header: ColumnLayout {
        spacing: 0

        Kirigami.InlineMessage {
            Layout.fillWidth: true
            position: Kirigami.InlineMessage.Position.Header
            type: Kirigami.MessageType.Error
            visible: page.account?.state === "ReauthorizationRequired"
            text: Presentation.named(KI18n.i18nc("@info", "Google no longer authorizes DriveSync for this account. Synchronization is paused until it is authorized again."), page.provider)
            actions: Kirigami.Action {
                text: KI18n.i18nc("@action:button", "Authorize Again…")
                icon.name: "dialog-password"
                onTriggered: applicationWindow().addAccount(page.accountId)
            }
        }
        Kirigami.InlineMessage {
            Layout.fillWidth: true
            position: Kirigami.InlineMessage.Position.Header
            type: Kirigami.MessageType.Warning
            visible: page.account?.state !== "ReauthorizationRequired" && page.configuration === null && Store.accountsLoaded
            text: KI18n.i18nc("@info", "Choose the folders to synchronize for this account.")
            actions: Kirigami.Action {
                text: KI18n.i18nc("@action:button", "Choose Folders…")
                icon.name: "folder-sync"
                onTriggered: applicationWindow().pageStack.layers.push(Qt.resolvedUrl("FolderSetupPage.qml"), { accountId: page.accountId })
            }
        }
        Kirigami.InlineMessage {
            Layout.fillWidth: true
            position: Kirigami.InlineMessage.Position.Header
            type: Kirigami.MessageType.Warning
            visible: (page.attention?.conflicts ?? 0) > 0 || (page.attention?.failures ?? 0) > 0
            text: Presentation.attentionText(page.attention ?? {})
            actions: Kirigami.Action {
                text: KI18n.i18nc("@action:button", "Show Problems")
                icon.name: "dialog-warning"
                onTriggered: applicationWindow().pageStack.push(Qt.resolvedUrl("ProblemsPage.qml"), { accountId: page.accountId })
            }
        }
        Kirigami.InlineMessage {
            Layout.fillWidth: true
            position: Kirigami.InlineMessage.Position.Header
            type: Kirigami.MessageType.Information
            visible: page.pendingDeletions > 0
            text: KI18n.i18ncp("@info", "%1 deletion is waiting for approval.", "%1 deletions are waiting for approval.", page.pendingDeletions)
            actions: Kirigami.Action {
                text: KI18n.i18nc("@action:button", "Review Deletions")
                icon.name: "user-trash"
                onTriggered: applicationWindow().pageStack.push(Qt.resolvedUrl("DeletionsPage.qml"), { accountId: page.accountId })
            }
        }
    }

    AccountStatus {
        provider: page.provider
        Layout.fillWidth: true
        engineState: page.view?.state ?? null
        actions: page.root?.actions ?? []
        initial: page.root?.initial ?? null
    }

    FormCard.FormHeader {
        title: KI18n.i18nc("@title:group", "Folders")
        visible: page.configuration !== null
    }

    FormCard.FormCard {
        visible: page.configuration !== null

        FormCard.FormButtonDelegate {
            icon.name: "folder-cloud"
            text: Presentation.named(KI18n.i18nc("@label", "Folder in Drive"), page.provider)
            description: page.configuration?.remote_path ?? ""
            onClicked: Qt.openUrlExternally(Presentation.remoteFolderUrl(page.configuration, page.provider))
        }
        FormCard.FormDelegateSeparator {}
        FormCard.FormButtonDelegate {
            icon.name: "folder"
            text: KI18n.i18nc("@label", "Folder on This Computer")
            description: page.configuration?.local_display_path ?? ""
            onClicked: Qt.openUrlExternally(page.configuration.local_uri)
        }
    }

    FormCard.FormHeader {
        title: KI18n.i18nc("@title:group", "Synchronization")
        visible: page.configuration !== null
    }

    FormCard.FormCard {
        visible: page.configuration !== null

        FormCard.FormTextDelegate {
            text: KI18n.i18nc("@label", "Direction")
            description: Presentation.directionText(page.configuration?.preferences?.direction)
        }
        FormCard.FormDelegateSeparator {}
        FormCard.FormTextDelegate {
            text: KI18n.i18nc("@label", "Files on demand")
            description: page.configuration?.on_demand
                ? Presentation.named(KI18n.i18nc("@info", "New Drive files are downloaded when opened."), page.provider)
                : KI18n.i18nc("@info", "All files are downloaded.")
        }
        FormCard.FormDelegateSeparator {}
        FormCard.FormTextDelegate {
            text: KI18n.i18nc("@label", "Deletions")
            description: !page.configuration?.preferences?.propagate_deletions
                ? KI18n.i18nc("@info", "Not synchronized.")
                : page.configuration?.preferences?.confirm_deletions
                    ? KI18n.i18nc("@info", "Synchronized after approval, always to the trash.")
                    : KI18n.i18nc("@info", "Synchronized to the trash.")
        }
        FormCard.FormDelegateSeparator {}
        FormCard.FormButtonDelegate {
            icon.name: "configure"
            text: KI18n.i18nc("@action:button", "Change Folders and Options…")
            onClicked: applicationWindow().pageStack.layers.push(Qt.resolvedUrl("FolderSetupPage.qml"), { accountId: page.accountId, editing: true })
        }
    }

    Kirigami.PromptDialog {
        id: renameDialog
        title: KI18n.i18nc("@title:dialog", "Rename Account")
        standardButtons: Kirigami.Dialog.Save | Kirigami.Dialog.Cancel
        onOpened: {
            nameField.text = page.account?.display_name ?? "";
            nameField.forceActiveFocus();
        }
        onAccepted: Engine.call("UpdateAccount", [{ account_id: page.accountId, display_name: nameField.text.trim() || null }], () => {
            Store.refreshAccounts();
            Engine.call("AccountsChanged", null);
        })

        QQC2.TextField {
            id: nameField
            placeholderText: page.account?.email ?? ""
            onAccepted: renameDialog.accept()
        }
    }

    Kirigami.PromptDialog {
        id: disconnectDialog
        title: KI18n.i18nc("@title:dialog", "Disconnect Account?")
        subtitle: Presentation.named(KI18n.i18nc("@info", "Synchronization of %1 stops and DriveSync forgets its authorization. No file is deleted, on this computer or in Drive.", "%1"), page.provider).arg(page.account?.email ?? "")
        standardButtons: Kirigami.Dialog.NoButton
        customFooterActions: [
            Kirigami.Action {
                text: KI18n.i18nc("@action:button", "Disconnect")
                icon.name: "list-remove-user"
                onTriggered: {
                    const id = page.accountId;
                    disconnectDialog.close();
                    Engine.call("DisconnectAccount", [{ account_id: id }], (result, error) => {
                        if (!error && result.Ok) {
                            Engine.call("RemoveConfiguration", [id], () => Store.refreshAccounts());
                        } else {
                            applicationWindow().showPassiveNotification(Presentation.errorText(result?.Err, page.provider));
                        }
                    });
                }
            },
            Kirigami.Action {
                text: KI18n.i18nc("@action:button", "Cancel")
                icon.name: "dialog-cancel"
                onTriggered: disconnectDialog.close()
            }
        ]
    }
}
