// SPDX-License-Identifier: GPL-3.0-only
import QtQuick
import QtCore
import QtQuick.Layouts
import QtQuick.Controls as QQC2
import org.kde.kirigami as Kirigami
import org.kde.ki18n
import org.kde.kirigamiaddons.formcard as FormCard
import com.rtosta.DriveSync.Plasma

/// Connects a Google account with the user's own OAuth credentials, or authorizes
/// an existing one again. The next step chooses the folders.
FormCard.FormCardPage {
    id: page

    /// Account id to authorize again, or "" to add an account.
    property string reauthorizeAccount: ""
    /// Opaque handle of a sign-in waiting for the browser.
    property string connection: ""
    property string authorizationUrl: ""
    property string error: ""
    property bool busy: false

    readonly property string guideUrl: "https://github.com/drivesync-org/drivesync/blob/main/docs/GOOGLE_CREDENTIALS.md"

    title: reauthorizeAccount
        ? KI18n.i18nc("@title:window", "Authorize Account Again")
        : KI18n.i18nc("@title:window", "Add Account")

    function localPath(url) {
        return decodeURIComponent(url.toString().replace(/^file:\/\//, ""));
    }

    function fail(error) {
        busy = false;
        connection = "";
        page.error = Presentation.errorText(error);
    }

    function signIn() {
        const path = localPath(credentials.selectedFile);
        busy = true;
        error = "";
        Engine.call("ValidatePersonalGoogleCredentials", [path], (result, failure) => {
            if (failure || result.Err) {
                fail(result?.Err ?? { kind: "Internal" });
                return;
            }
            Engine.call("BeginPersonalGoogleSignIn", [{ account_id: reauthorizeAccount || null }, path], (begun, failure) => {
                if (failure || begun.Err) {
                    fail(begun?.Err ?? { kind: "Internal" });
                    return;
                }
                connection = begun.Ok.connection_id;
                authorizationUrl = begun.Ok.authorization_url;
                Qt.openUrlExternally(authorizationUrl);
                Engine.call("FinishGoogleSignIn", [{ connection_id: connection }], (finished, failure) => {
                    if (failure || finished.Err) {
                        fail(finished?.Err ?? { kind: "Internal" });
                        return;
                    }
                    busy = false;
                    connection = "";
                    Store.refreshAccounts();
                    Engine.call("AccountsChanged", null);
                    const window = applicationWindow();
                    if (reauthorizeAccount) {
                        window.pageStack.layers.pop();
                        window.showPassiveNotification(KI18n.i18nc("@info", "Account authorized again."));
                    } else {
                        window.pageStack.layers.push(Qt.resolvedUrl("FolderSetupPage.qml"), { accountId: finished.Ok.account.id });
                    }
                });
            });
        });
    }

    function cancel() {
        if (connection) {
            Engine.call("CancelGoogleSignIn", [{ connection_id: connection }]);
        }
        connection = "";
        busy = false;
    }

    Component.onDestruction: cancel()

    header: Kirigami.InlineMessage {
        position: Kirigami.InlineMessage.Position.Header
        type: Kirigami.MessageType.Error
        visible: page.error.length > 0
        text: page.error
    }

    FormCard.FormHeader {
        title: KI18n.i18nc("@title:group", "Google Credentials")
    }
    FormCard.FormSectionText {
        text: KI18n.i18nc("@info", "DriveSync connects to Google Drive through a Google Cloud project that belongs to you. Create a “Desktop app” OAuth client in it and download its credentials file.")
    }
    FormCard.FormCard {
        FormCard.FormButtonDelegate {
            icon.name: "help-contents"
            text: KI18n.i18nc("@action:button", "Open the Step-by-Step Guide")
            description: KI18n.i18nc("@info", "Opens in the web browser")
            onClicked: Qt.openUrlExternally(page.guideUrl)
        }
        FormCard.FormDelegateSeparator {}
        FormCard.FormFileDelegate {
            id: credentials
            label: KI18n.i18nc("@label", "Credentials file")
            nameFilters: [KI18n.i18nc("@item:inlistbox file filter", "Credentials (*.json)")]
            currentFolder: StandardPaths.writableLocation(StandardPaths.DownloadLocation)
            enabled: !page.busy
        }
    }

    FormCard.FormCard {
        Layout.topMargin: Kirigami.Units.largeSpacing
        visible: !page.busy

        FormCard.FormButtonDelegate {
            icon.name: "im-google"
            text: KI18n.i18nc("@action:button", "Sign In with Google…")
            description: KI18n.i18nc("@info", "Authorize DriveSync in the web browser")
            enabled: credentials.selectedFile.toString().length > 0
            onClicked: page.signIn()
        }
    }

    FormCard.FormCard {
        Layout.topMargin: Kirigami.Units.largeSpacing
        visible: page.busy

        FormCard.AbstractFormDelegate {
            background: null
            contentItem: RowLayout {
                spacing: Kirigami.Units.largeSpacing
                QQC2.BusyIndicator {
                    running: page.busy
                }
                QQC2.Label {
                    Layout.fillWidth: true
                    wrapMode: Text.Wrap
                    text: page.connection
                        ? KI18n.i18nc("@info:status", "Waiting for authorization in the web browser…")
                        : KI18n.i18nc("@info:status", "Checking the credentials…")
                }
            }
        }
        FormCard.FormDelegateSeparator {}
        FormCard.FormButtonDelegate {
            icon.name: "internet-web-browser"
            text: KI18n.i18nc("@action:button", "Open the Web Browser Again")
            enabled: page.authorizationUrl.length > 0
            onClicked: Qt.openUrlExternally(page.authorizationUrl)
        }
        FormCard.FormButtonDelegate {
            icon.name: "dialog-cancel"
            text: KI18n.i18nc("@action:button", "Cancel")
            onClicked: page.cancel()
        }
    }
}
