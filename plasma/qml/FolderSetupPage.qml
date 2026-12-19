// SPDX-License-Identifier: GPL-3.0-only
import QtQuick
import QtQuick.Layouts
import QtQuick.Dialogs
import QtQuick.Controls as QQC2
import org.kde.kirigami as Kirigami
import org.kde.ki18n
import org.kde.kirigamiaddons.formcard as FormCard
import com.rtosta.DriveSync.Plasma

/// Which Drive folder synchronizes with which folder on this computer, and how.
/// The service checks every choice again before saving and starting.
FormCard.FormCardPage {
    id: page

    required property string accountId
    /// Changing an account that already synchronizes.
    property bool editing: false

    readonly property var account: Store.account(accountId)
    readonly property var saved: Store.configurations[accountId] ?? null

    property string remoteId: ""
    property string remotePath: ""
    /// Empty until a folder is chosen: the default ~/DriveSync/<account> is used.
    property string localUri: ""
    property string localDisplay: ""
    property string error: ""
    property bool saving: false

    readonly property string defaultLabel: account?.email ?? ""
    readonly property bool ready: remoteId.length > 0 && !saving

    title: editing
        ? KI18n.i18nc("@title:window", "Folders and Options")
        : KI18n.i18nc("@title:window", "Choose Folders")

    Component.onCompleted: {
        if (saved) {
            remoteId = saved.remote_id;
            remotePath = saved.remote_path;
            localUri = saved.local_uri;
            localDisplay = saved.local_display_path;
            onDemand.checked = saved.on_demand;
            direction.currentIndex = direction.model.findIndex(entry => entry.value === saved.preferences.direction);
            propagate.checked = saved.preferences.propagate_deletions;
            confirm.checked = saved.preferences.confirm_deletions;
        }
        nickname.text = account?.display_name ?? "";
    }

    function chooseRemote() {
        const picker = applicationWindow().pageStack.layers.push(Qt.resolvedUrl("RemoteFolderPage.qml"), { accountId: page.accountId });
        picker.chosen.connect((id, path) => {
            page.remoteId = id;
            page.remotePath = path;
        });
    }

    function save() {
        saving = true;
        error = "";
        if (localUri) {
            submit(localUri, localDisplay);
            return;
        }
        Engine.call("PrepareDefaultFolder", [defaultLabel], (uri, failure) => {
            if (failure || !uri) {
                saving = false;
                error = KI18n.i18nc("@info", "The folder in ~/DriveSync could not be created. Choose another folder.");
                return;
            }
            submit(uri, "");
        });
    }

    function submit(uri, display) {
        const configuration = {
            account_id: accountId,
            local_uri: uri,
            local_display_path: display,
            remote_id: remoteId,
            remote_path: remotePath,
            on_demand: onDemand.checked,
            preferences: {
                direction: direction.currentValue,
                propagate_deletions: propagate.checked,
                confirm_deletions: propagate.checked && confirm.checked
            }
        };
        Engine.call("SaveConfiguration", [configuration, nickname.text.trim() || null], (result, failure) => {
            saving = false;
            if (failure || result.Err !== undefined) {
                error = result?.Err ?? KI18n.i18nc("@info", "The choices could not be saved. Try again.");
                return;
            }
            Store.refreshAccounts();
            const window = applicationWindow();
            window.showAccount(accountId);
            window.showPassiveNotification(editing
                ? KI18n.i18nc("@info", "Changes saved.")
                : KI18n.i18nc("@info", "Synchronization started."));
        });
    }

    header: Kirigami.InlineMessage {
        position: Kirigami.InlineMessage.Position.Header
        type: Kirigami.MessageType.Error
        visible: page.error.length > 0
        text: page.error
    }

    FormCard.FormHeader {
        title: KI18n.i18nc("@title:group", "Account")
    }
    FormCard.FormCard {
        FormCard.FormTextFieldDelegate {
            id: nickname
            label: KI18n.i18nc("@label:textbox", "Name")
            placeholderText: page.account?.email ?? ""
        }
    }

    FormCard.FormHeader {
        title: KI18n.i18nc("@title:group", "Folders")
    }
    FormCard.FormCard {
        FormCard.FormButtonDelegate {
            icon.name: "folder-cloud"
            text: KI18n.i18nc("@label", "Folder in Drive")
            description: page.remotePath || KI18n.i18nc("@info", "Not chosen")
            onClicked: page.chooseRemote()
        }
        FormCard.FormDelegateSeparator {}
        FormCard.FormButtonDelegate {
            icon.name: "folder"
            text: KI18n.i18nc("@label", "Folder on This Computer")
            description: page.localDisplay || (page.localUri
                ? decodeURIComponent(page.localUri.replace(/^file:\/\//, ""))
                : KI18n.i18nc("@info %1 is a folder name", "~/DriveSync/%1", page.defaultLabel))
            onClicked: folderDialog.open()
        }
    }
    FormCard.FormSectionText {
        text: KI18n.i18nc("@info", "Folders inside ~/DriveSync notice changes immediately. Other folders are reached through the desktop portal and are checked periodically.")
    }

    FormCard.FormHeader {
        title: KI18n.i18nc("@title:group", "Synchronization")
    }
    FormCard.FormCard {
        FormCard.FormComboBoxDelegate {
            id: direction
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
            description: KI18n.i18nc("@info", "New Drive files appear as placeholders and download when opened.")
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

    FormCard.FormCard {
        Layout.topMargin: Kirigami.Units.largeSpacing
        FormCard.FormButtonDelegate {
            icon.name: page.editing ? "document-save" : "folder-sync"
            text: page.editing
                ? KI18n.i18nc("@action:button", "Save Changes")
                : KI18n.i18nc("@action:button", "Start Synchronizing")
            enabled: page.ready
            onClicked: page.save()
        }
    }

    FolderDialog {
        id: folderDialog
        title: KI18n.i18nc("@title:window", "Choose Folder on This Computer")
        onAccepted: {
            page.localUri = selectedFolder.toString();
            page.localDisplay = "";
        }
    }
}
