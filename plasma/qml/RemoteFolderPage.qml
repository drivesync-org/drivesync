// SPDX-License-Identifier: GPL-3.0-only
import QtQuick
import QtQuick.Layouts
import QtQuick.Controls as QQC2
import org.kde.kirigami as Kirigami
import org.kde.ki18n
import org.kde.kirigamiaddons.delegates as Delegates
import com.rtosta.DriveSync.Plasma

/// Browses the Drive folders of an account. Only folders are listed; nothing in Drive
/// changes here.
Kirigami.ScrollablePage {
    id: page

    required property string accountId
    readonly property string provider: Store.provider(accountId)
    /// Folders from "My Drive" to the one shown: `{id, name}`.
    property var trail: []
    property var folders: []
    property string nextPage: ""
    property bool loading: false
    property string error: ""

    signal chosen(string id, string path)

    readonly property var current: trail.length > 0 ? trail[trail.length - 1] : null

    title: current ? current.name : Presentation.named(KI18n.i18nc("@title:window", "Folder in Drive"), page.provider)

    function load(token) {
        loading = true;
        error = "";
        Engine.call("ListRemoteFolders", [{ account_id: accountId, parent_id: current.id, page_token: token || null }], (result, failure) => {
            loading = false;
            if (failure || result.Err) {
                error = Presentation.errorText(result?.Err ?? { kind: "Internal" }, page.provider);
                return;
            }
            folders = token ? folders.concat(result.Ok.folders) : result.Ok.folders;
            nextPage = result.Ok.next_page_token ?? "";
        });
    }

    function open(folder) {
        trail = trail.concat([{ id: folder.id, name: folder.name }]);
        folders = [];
        load();
    }

    function up() {
        trail = trail.slice(0, -1);
        folders = [];
        load();
    }

    Component.onCompleted: {
        loading = true;
        Engine.call("RemoteFolderRoot", [accountId], (result, failure) => {
            loading = false;
            if (failure || result.Err) {
                error = Presentation.errorText(result?.Err ?? { kind: "Internal" }, page.provider);
                return;
            }
            open(result.Ok);
        });
    }

    actions: [
        Kirigami.Action {
            text: KI18n.i18nc("@action:button", "Up")
            icon.name: "go-up"
            enabled: page.trail.length > 1
            onTriggered: page.up()
        },
        Kirigami.Action {
            text: KI18n.i18nc("@action:button", "Choose This Folder")
            icon.name: "dialog-ok-apply"
            enabled: page.current !== null
            onTriggered: {
                page.chosen(page.current.id, page.trail.map(folder => folder.name).join("/"));
                applicationWindow().pageStack.layers.pop();
            }
        }
    ]

    header: Kirigami.InlineMessage {
        position: Kirigami.InlineMessage.Position.Header
        type: Kirigami.MessageType.Error
        visible: page.error.length > 0
        text: page.error
    }

    ListView {
        model: page.folders

        delegate: Delegates.RoundedItemDelegate {
            required property var modelData
            width: ListView.view.width
            icon.name: "folder"
            text: modelData.name
            onClicked: page.open(modelData)
        }

        footer: QQC2.Button {
            visible: page.nextPage.length > 0
            anchors.horizontalCenter: parent?.horizontalCenter
            text: KI18n.i18nc("@action:button", "Show More")
            onClicked: page.load(page.nextPage)
        }

        Kirigami.PlaceholderMessage {
            anchors.centerIn: parent
            width: parent.width - Kirigami.Units.gridUnit * 4
            visible: !page.loading && page.folders.length === 0 && page.error.length === 0
            icon.name: "folder"
            text: KI18n.i18nc("@info:placeholder", "No Subfolders")
            explanation: KI18n.i18nc("@info:placeholder", "Choose this folder or go up.")
        }
        Kirigami.LoadingPlaceholder {
            anchors.centerIn: parent
            visible: page.loading && page.folders.length === 0
        }
    }
}
