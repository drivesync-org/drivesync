// SPDX-License-Identifier: GPL-3.0-only
import QtQuick
import QtCore
import QtQuick.Layouts
import QtQuick.Dialogs
import QtQuick.Controls as QQC2
import org.kde.kirigami as Kirigami
import org.kde.ki18n
import org.kde.kirigamiaddons.formcard as FormCard
import com.rtosta.DriveSync.Plasma

/// Assistant that sets up an account in the same steps as the GTK interface: provider,
/// personal credentials, sign-in, Google Drive API, folders, preferences and review.
/// Only Google needs the credentials and the API; the other providers just sign in in
/// the browser. Each step says what to do instead of pointing to a guide. Nothing is
/// saved before the last step; authorizing an existing account again stops after the
/// sign-in.
FormCard.FormCardPage {
    id: page

    /// Account id to authorize again, or "" to add an account.
    property string reauthorizeAccount: ""

    enum Step { Provider = 1, Credentials, Connection, Activation, Folders, Preferences, Review }
    property int step: reauthorizeAccount ? authorizationStep : AddAccountPage.Step.Provider

    readonly property var providers: [
        { id: "google", name: KI18n.i18nc("@option:radio provider name", "Google Drive"), icon: "qrc:/artwork/engine/src/providers/google/assets/drive.svg" },
        { id: "dropbox", name: "Dropbox", icon: "qrc:/artwork/engine/src/providers/dropbox/icon.svg" }
    ]
    /// Provider of the account this page signs in, or "" until one is chosen.
    property string provider: reauthorizeAccount ? Store.provider(reauthorizeAccount) : ""
    readonly property string providerName: providers.find(known => known.id === provider)?.name ?? ""
    readonly property string providerIcon: providers.find(known => known.id === provider)?.icon ?? ""
    /// Whether signing in in the browser is all the provider needs.
    readonly property bool browserOnly: provider !== "" && provider !== "google"
    readonly property int authorizationStep: browserOnly ? AddAccountPage.Step.Connection : AddAccountPage.Step.Credentials
    readonly property var steps: browserOnly
        ? [AddAccountPage.Step.Provider, AddAccountPage.Step.Connection, AddAccountPage.Step.Folders, AddAccountPage.Step.Preferences, AddAccountPage.Step.Review]
        : [AddAccountPage.Step.Provider, AddAccountPage.Step.Credentials, AddAccountPage.Step.Connection, AddAccountPage.Step.Activation, AddAccountPage.Step.Folders, AddAccountPage.Step.Preferences, AddAccountPage.Step.Review]
    property string credentialFile: ""
    /// Opaque handle of a sign-in waiting for the browser.
    property string connection: ""
    property string authorizationUrl: ""
    property string activationUrl: ""
    property var account: null
    property string remoteId: ""
    property string remotePath: ""
    /// Empty keeps the default ~/DriveSync/<account>.
    property string localUri: ""
    property string feedback: ""
    property bool failed: false
    property bool busy: false

    readonly property string personalCredentialsUrl: "https://console.cloud.google.com/auth/overview/personal?clientType=desktop&apis=drive.googleapis.com&projectName=DriveSync&clientName=DriveSync&isAgent=false"
    readonly property string driveApiUrl: "https://console.cloud.google.com/apis/library/drive.googleapis.com"
    readonly property string accountName: account?.email ?? account?.display_name ?? ""
    readonly property string defaultLabel: Presentation.folderLabel(account)

    title: browserOnly ? browserTitle() : credentialsTitle()

    function browserTitle() {
        switch (step) {
        case AddAccountPage.Step.Provider:
            return KI18n.i18nc("@title:window", "1 of 5 · Choose provider");
        case AddAccountPage.Step.Connection:
            return KI18n.i18nc("@title:window", "2 of 5 · Sign in");
        case AddAccountPage.Step.Folders:
            return KI18n.i18nc("@title:window", "3 of 5 · Choose folders");
        case AddAccountPage.Step.Preferences:
            return KI18n.i18nc("@title:window", "4 of 5 · Account preferences");
        default:
            return KI18n.i18nc("@title:window", "5 of 5 · Review configuration");
        }
    }

    function credentialsTitle() {
        switch (step) {
        case AddAccountPage.Step.Provider:
            return KI18n.i18nc("@title:window", "1 of 7 · Choose provider");
        case AddAccountPage.Step.Credentials:
            return KI18n.i18nc("@title:window", "2 of 7 · Personal credentials");
        case AddAccountPage.Step.Connection:
            return KI18n.i18nc("@title:window", "3 of 7 · Authenticate Google account");
        case AddAccountPage.Step.Activation:
            return KI18n.i18nc("@title:window", "4 of 7 · Enable Google Drive API");
        case AddAccountPage.Step.Folders:
            return KI18n.i18nc("@title:window", "5 of 7 · Choose folders");
        case AddAccountPage.Step.Preferences:
            return KI18n.i18nc("@title:window", "6 of 7 · Account preferences");
        default:
            return KI18n.i18nc("@title:window", "7 of 7 · Review configuration");
        }
    }

    function localPath(url) {
        return decodeURIComponent(url.toString().replace(/^file:\/\//, ""));
    }

    function say(text, problem) {
        feedback = text;
        failed = problem ?? false;
    }

    function goTo(next) {
        step = next;
        say("");
    }

    function back() {
        if (connection) {
            cancelSignIn();
        }
        goTo(steps[steps.indexOf(step) - 1]);
    }

    function goForward() {
        goTo(steps[steps.indexOf(step) + 1]);
    }

    /// Choices made for one provider never reach an account of another.
    function chooseProvider(id) {
        if (provider === id) {
            return;
        }
        provider = id;
        credentialFile = "";
        activationUrl = "";
        account = null;
        remoteId = "";
        remotePath = "";
        localUri = "";
        nickname.text = "";
        say("");
    }

    function canContinue() {
        switch (step) {
        case AddAccountPage.Step.Provider:
            return provider.length > 0;
        case AddAccountPage.Step.Credentials:
            return credentialFile.length > 0;
        case AddAccountPage.Step.Connection:
            return account !== null && !reauthorizeAccount;
        case AddAccountPage.Step.Folders:
            return remoteId.length > 0;
        default:
            return true;
        }
    }

    function next() {
        switch (step) {
        case AddAccountPage.Step.Activation:
            verifyApi();
            break;
        case AddAccountPage.Step.Review:
            finish();
            break;
        default:
            goForward();
        }
    }

    function createCredentials() {
        Qt.openUrlExternally(personalCredentialsUrl);
        say(KI18n.i18nc("@info", "Create credentials with the Google account you want to sync. Download the Desktop JSON before closing Google's dialog, then import it here. If the page is unavailable, open Google Auth Platform, create a Personal project and Desktop client, and enable Google Drive API."));
    }

    function importCredentials(path) {
        busy = true;
        say(KI18n.i18nc("@info:status", "Checking credentials…"));
        Engine.call("ValidateCredentials", [provider, path], (result, failure) => {
            busy = false;
            if (failure || result.Err !== undefined) {
                say(KI18n.i18nc("@info", "Invalid credentials. Import the Desktop app JSON downloaded from Google Cloud. Your previous selection is preserved."), true);
                return;
            }
            credentialFile = path;
            goTo(AddAccountPage.Step.Connection);
            say(KI18n.i18nc("@info", "Credentials selected. Sign in with Google, then return here."));
        });
    }

    function signIn() {
        busy = true;
        say(KI18n.i18nc("@info:status", "Preparing secure sign-in…"));
        const request = { provider: provider, account_id: reauthorizeAccount || null };
        const method = browserOnly ? "BeginSignIn" : "BeginSignInWithCredentials";
        Engine.call(method, browserOnly ? [request] : [request, credentialFile], (begun, failure) => {
            if (failure || begun.Err !== undefined) {
                busy = false;
                say(Presentation.errorText(begun?.Err ?? { kind: "Internal" }, provider), true);
                return;
            }
            connection = begun.Ok.connection_id;
            authorizationUrl = begun.Ok.authorization_url;
            say(KI18n.i18nc("@info", "Complete sign-in in your browser, then return here."));
            if (!Qt.openUrlExternally(authorizationUrl)) {
                say(KI18n.i18nc("@info", "Could not open the browser. Copy the link to continue."), true);
            }
            const attempt = connection;
            Engine.call("FinishSignIn", [{ connection_id: attempt }], (finished, failure) => {
                if (connection !== attempt) {
                    return;
                }
                busy = false;
                connection = "";
                authorizationUrl = "";
                if (failure || finished.Err !== undefined) {
                    const error = finished?.Err ?? { kind: "Internal" };
                    say(error.kind === "Cancelled"
                        ? KI18n.i18nc("@info", "Sign-in cancelled.")
                        : Presentation.errorText(error, provider), error.kind !== "Cancelled");
                    return;
                }
                Store.refreshAccounts();
                Engine.call("AccountsChanged", null);
                if (reauthorizeAccount) {
                    const window = applicationWindow();
                    window.pageStack.layers.pop();
                    window.showPassiveNotification(KI18n.i18nc("@info", "Account authorized again."));
                    return;
                }
                account = finished.Ok.account;
                goForward();
            });
        });
    }

    function cancelSignIn() {
        if (connection) {
            Engine.call("CancelSignIn", [{ connection_id: connection }]);
        }
        connection = "";
        authorizationUrl = "";
        busy = false;
        say(KI18n.i18nc("@info", "Sign-in cancelled."));
    }

    function copyLink() {
        clipboard.text = authorizationUrl;
        clipboard.selectAll();
        clipboard.copy();
        applicationWindow().showPassiveNotification(KI18n.i18nc("@info", "Link copied."));
    }

    /// Opens the activation page of the project in the credentials; Google names it
    /// in the error when the API is disabled.
    function openApiActivation() {
        busy = true;
        say(KI18n.i18nc("@info:status", "Opening Google Cloud…"));
        Engine.call("RemoteFolderRoot", [account.id], (result, failure) => {
            busy = false;
            if (!failure && result.Err?.recovery_url) {
                activationUrl = result.Err.recovery_url;
            }
            const url = activationUrl || driveApiUrl;
            if (Qt.openUrlExternally(url)) {
                say(KI18n.i18nc("@info", "The Google Cloud page is open. Enable the API there, then return here to verify."));
            } else {
                say(KI18n.i18nc("@info", "Open this link in your browser to enable Google Drive API, then return here:") + "\n" + url, true);
            }
        });
    }

    function verifyApi() {
        busy = true;
        say(KI18n.i18nc("@info:status", "Checking Google Drive API activation…"));
        Engine.call("RemoteFolderRoot", [account.id], (result, failure) => {
            busy = false;
            if (!failure && result.Err === undefined) {
                goTo(AddAccountPage.Step.Folders);
                return;
            }
            const error = result?.Err ?? { kind: "Internal" };
            if (error.recovery_url) {
                activationUrl = error.recovery_url;
            }
            say(error.kind?.RemoteFolder === "ApiDisabled"
                ? KI18n.i18nc("@info", "Google Drive API is not active yet. Click Enable in Google Cloud, wait a few minutes, then try again.")
                : Presentation.errorText(error, provider), true);
        });
    }

    function chooseRemote() {
        const picker = applicationWindow().pageStack.layers.push(Qt.resolvedUrl("RemoteFolderPage.qml"), { accountId: account.id });
        picker.chosen.connect((id, path) => {
            page.remoteId = id;
            page.remotePath = path;
        });
    }

    function localDisplay() {
        return localUri
            ? localPath(localUri)
            : KI18n.i18nc("@info %1 is a folder name", "~/DriveSync/%1", defaultLabel);
    }

    function finish() {
        busy = true;
        say(KI18n.i18nc("@info:status", "Checking and saving configuration…"));
        if (localUri) {
            save(localUri);
            return;
        }
        Engine.call("PrepareDefaultFolder", [defaultLabel], (uri, failure) => {
            if (failure || !uri) {
                busy = false;
                say(KI18n.i18nc("@info", "The selected folder is unavailable. Choose another folder."), true);
                return;
            }
            save(uri);
        });
    }

    function save(uri) {
        const configuration = {
            account_id: account.id,
            local_uri: uri,
            local_display_path: "",
            remote_id: remoteId,
            remote_path: remotePath,
            on_demand: options.onDemand,
            preferences: options.preferences()
        };
        mixedFolders.check(configuration, () => {
            busy = false;
            say("");
        }, () => store(configuration));
    }

    function store(configuration) {
        busy = true;
        say(KI18n.i18nc("@info:status", "Checking and saving configuration…"));
        Engine.call("SaveConfiguration", [configuration, nickname.text.trim() || null], (result, failure) => {
            busy = false;
            if (failure || result.Err !== undefined) {
                say(result?.Err ?? KI18n.i18nc("@info", "The account service is unavailable. Try again."), true);
                return;
            }
            Store.refreshAccounts();
            const start = result.Ok.start;
            if (start?.Blocked !== undefined) {
                say(Presentation.startBlocked(start.Blocked), true);
                return;
            }
            const window = applicationWindow();
            window.showAccount(account.id);
            window.showPassiveNotification(start === "Retrying"
                ? Presentation.startRetrying()
                : KI18n.i18nc("@info", "Synchronization started."));
        });
    }

    Component.onDestruction: {
        if (connection) {
            Engine.call("CancelSignIn", [{ connection_id: connection }]);
        }
    }

    /// Artwork, title and description at the top of each step, centered.
    component StepHeader: ColumnLayout {
        property alias source: artwork.source
        property alias artworkSize: artwork.implicitHeight
        property alias heading: heading.text
        property alias description: description.text

        Layout.fillWidth: true
        Layout.topMargin: Kirigami.Units.gridUnit
        Layout.bottomMargin: Kirigami.Units.largeSpacing
        spacing: Kirigami.Units.largeSpacing

        Kirigami.Icon {
            id: artwork
            Layout.alignment: Qt.AlignHCenter
            implicitWidth: implicitHeight
            implicitHeight: Kirigami.Units.iconSizes.enormous
        }
        Kirigami.Heading {
            id: heading
            Layout.fillWidth: true
            horizontalAlignment: Text.AlignHCenter
            wrapMode: Text.Wrap
        }
        QQC2.Label {
            id: description
            Layout.fillWidth: true
            Layout.maximumWidth: Kirigami.Units.gridUnit * 30
            Layout.alignment: Qt.AlignHCenter
            horizontalAlignment: Text.AlignHCenter
            wrapMode: Text.Wrap
        }
    }

    header: Kirigami.InlineMessage {
        position: Kirigami.InlineMessage.Position.Header
        type: page.failed ? Kirigami.MessageType.Error : Kirigami.MessageType.Information
        visible: page.feedback.length > 0
        text: page.feedback
    }

    footer: QQC2.ToolBar {
        contentItem: RowLayout {
            spacing: Kirigami.Units.smallSpacing
            QQC2.BusyIndicator {
                running: page.busy
                visible: page.busy
                Layout.preferredHeight: Kirigami.Units.iconSizes.medium
            }
            Item {
                Layout.fillWidth: true
            }
            QQC2.Button {
                icon.name: "go-previous"
                text: KI18n.i18nc("@action:button", "Back")
                visible: page.step > (page.reauthorizeAccount ? page.authorizationStep : AddAccountPage.Step.Provider)
                enabled: !page.busy || page.connection.length > 0
                onClicked: page.back()
            }
            QQC2.Button {
                icon.name: page.step === AddAccountPage.Step.Review ? "dialog-ok-apply" : "go-next"
                text: {
                    if (page.busy && page.step === AddAccountPage.Step.Review) {
                        return KI18n.i18nc("@action:button", "Please wait…");
                    }
                    switch (page.step) {
                    case AddAccountPage.Step.Activation:
                        return KI18n.i18nc("@action:button", "I've enabled it — verify");
                    case AddAccountPage.Step.Review:
                        return KI18n.i18nc("@action:button", "Finish setup");
                    default:
                        return KI18n.i18nc("@action:button", "Continue");
                    }
                }
                visible: !(page.reauthorizeAccount && page.step === AddAccountPage.Step.Connection)
                highlighted: true
                enabled: !page.busy && page.canContinue()
                onClicked: page.next()
            }
            QQC2.Button {
                icon.name: "dialog-cancel"
                text: KI18n.i18nc("@action:button", "Cancel")
                onClicked: applicationWindow().pageStack.layers.pop()
            }
        }
    }

    // 1 · Provider
    ColumnLayout {
        visible: page.step === AddAccountPage.Step.Provider
        Layout.fillWidth: true
        spacing: 0

        StepHeader {
            source: "qrc:/artwork/data/illustrations/drivesync-illustration.svg"
            artworkSize: Kirigami.Units.gridUnit * 10
            heading: KI18n.i18nc("@title", "Welcome to DriveSync")
            description: KI18n.i18nc("@info", "Connect your cloud storage accounts and choose folders to access from DriveSync.")
        }
        FormCard.FormHeader {
            title: KI18n.i18nc("@title:group", "Choose a provider to get started:")
        }
        FormCard.FormCard {
            Repeater {
                model: page.providers
                delegate: FormCard.FormRadioDelegate {
                    required property var modelData
                    icon.source: modelData.icon
                    text: modelData.name
                    checked: page.provider === modelData.id
                    onClicked: page.chooseProvider(modelData.id)
                }
            }
        }
    }

    // 2 · Personal credentials
    ColumnLayout {
        visible: page.step === AddAccountPage.Step.Credentials
        Layout.fillWidth: true
        spacing: 0

        StepHeader {
            source: "qrc:/artwork/engine/src/providers/google/assets/drive.svg"
            heading: KI18n.i18nc("@title", "Create or import credentials")
            description: KI18n.i18nc("@info", "Create a Desktop app in Google Cloud and import its JSON. Already have the file? Import it to continue.")
        }
        FormCard.FormHeader {
            title: KI18n.i18nc("@title:group", "Before connecting your account")
        }
        FormCard.FormCard {
            FormCard.FormTextDelegate {
                text: KI18n.i18nc("@info", "1. Create personal credentials, choose Desktop app and download the JSON. Return here and import it. If you already have the JSON, import it directly. Each account needs its own credentials.")
                textItem.wrapMode: Text.Wrap
            }
            FormCard.FormDelegateSeparator {}
            FormCard.FormCheckDelegate {
                id: read
                text: KI18n.i18nc("@option:check", "I have read the steps")
                enabled: !page.busy
            }
        }
        FormCard.FormCard {
            Layout.topMargin: Kirigami.Units.largeSpacing
            enabled: read.checked && !page.busy

            FormCard.FormButtonDelegate {
                icon.name: "internet-web-browser"
                text: KI18n.i18nc("@action:button", "Create personal credentials")
                onClicked: page.createCredentials()
            }
            FormCard.FormDelegateSeparator {}
            FormCard.FormButtonDelegate {
                icon.name: "document-import"
                text: KI18n.i18nc("@action:button", "Import credentials")
                description: page.credentialFile
                onClicked: credentialsDialog.open()
            }
        }
    }

    // 3 · Sign-in
    ColumnLayout {
        visible: page.step === AddAccountPage.Step.Connection
        Layout.fillWidth: true
        spacing: Kirigami.Units.largeSpacing

        StepHeader {
            source: page.providerIcon
            heading: page.reauthorizeAccount
                ? Presentation.named(KI18n.i18nc("@title", "Authorize Drive access…"), page.provider)
                : page.browserOnly
                    ? KI18n.i18nc("@title %1 is a provider name", "Connect your %1 account", page.providerName)
                    : KI18n.i18nc("@title", "Authenticate your Google account")
            description: KI18n.i18nc("@info", "Sign in in your browser, then return to DriveSync to continue.")
        }
        QQC2.Label {
            Layout.alignment: Qt.AlignHCenter
            visible: page.account !== null
            text: page.accountName
        }
        QQC2.Button {
            Layout.alignment: Qt.AlignHCenter
            icon.source: page.connection || page.browserOnly ? "" : "qrc:/artwork/data/icons/google-sign-in.svg"
            icon.color: "transparent"
            icon.name: page.connection ? "dialog-cancel" : ""
            text: page.connection
                ? KI18n.i18nc("@action:button", "Cancel sign-in")
                : page.browserOnly
                    ? KI18n.i18nc("@action:button %1 is a provider name", "Sign in with %1", page.providerName)
                    : KI18n.i18nc("@action:button", "Sign in with Google")
            visible: page.account === null || page.reauthorizeAccount
            enabled: page.connection.length > 0 || !page.busy
            highlighted: !page.connection
            onClicked: page.connection ? page.cancelSignIn() : page.signIn()
        }
        QQC2.Button {
            Layout.alignment: Qt.AlignHCenter
            flat: true
            icon.name: "edit-copy"
            text: KI18n.i18nc("@action:button", "Copy Link")
            visible: page.authorizationUrl.length > 0
            onClicked: page.copyLink()
        }
        RowLayout {
            Layout.alignment: Qt.AlignHCenter
            Layout.maximumWidth: Kirigami.Units.gridUnit * 26
            Layout.topMargin: Kirigami.Units.largeSpacing
            spacing: Kirigami.Units.largeSpacing
            Kirigami.Icon {
                source: "security-high"
                implicitWidth: Kirigami.Units.iconSizes.medium
                implicitHeight: implicitWidth
            }
            QQC2.Label {
                Layout.fillWidth: true
                wrapMode: Text.Wrap
                font: Kirigami.Theme.smallFont
                text: page.browserOnly
                    ? KI18n.i18nc("@info %1 is a provider name", "You will be redirected to %1 to authorize access.\nDriveSync does not have access to your password. Tokens are stored on your device.", page.providerName)
                    : KI18n.i18nc("@info", "You will be redirected to Google to authorize access.\nDriveSync does not have access to your Google password. Credentials and tokens are stored on your device.")
            }
        }
    }

    // 4 · Google Drive API
    ColumnLayout {
        visible: page.step === AddAccountPage.Step.Activation
        Layout.fillWidth: true
        spacing: 0

        StepHeader {
            source: "qrc:/artwork/data/icons/source/com.rtosta.DriveSync.svg"
            heading: KI18n.i18nc("@title", "Enable Google Drive API")
            description: KI18n.i18nc("@info", "Your account is connected. Allow this project to access Google Drive before choosing your folders.")
        }
        FormCard.FormCard {
            Repeater {
                model: [
                    { title: KI18n.i18nc("@info", "Open your credentials' project"), detail: KI18n.i18nc("@info", "Use the same Google Cloud project as the JSON file you imported.") },
                    { title: KI18n.i18nc("@info", "Click Enable"), detail: KI18n.i18nc("@info", "On the Google Drive API page, click Enable. If it is already enabled, leave it as it is.") },
                    { title: KI18n.i18nc("@info", "Return here to verify"), detail: KI18n.i18nc("@info", "Come back to DriveSync and click I've enabled it — verify. We will check access before continuing.") }
                ]
                delegate: ColumnLayout {
                    required property var modelData
                    required property int index
                    Layout.fillWidth: true
                    spacing: 0

                    FormCard.FormDelegateSeparator {
                        visible: index > 0
                    }
                    FormCard.AbstractFormDelegate {
                        Layout.fillWidth: true
                        background: null
                        contentItem: RowLayout {
                            spacing: Kirigami.Units.largeSpacing
                            Kirigami.Heading {
                                level: 2
                                text: index + 1
                                Layout.preferredWidth: Kirigami.Units.gridUnit * 2
                                horizontalAlignment: Text.AlignHCenter
                            }
                            ColumnLayout {
                                Layout.fillWidth: true
                                spacing: 0
                                QQC2.Label {
                                    Layout.fillWidth: true
                                    wrapMode: Text.Wrap
                                    text: modelData.title
                                }
                                QQC2.Label {
                                    Layout.fillWidth: true
                                    wrapMode: Text.Wrap
                                    color: Kirigami.Theme.disabledTextColor
                                    font: Kirigami.Theme.smallFont
                                    text: modelData.detail
                                }
                            }
                            QQC2.Button {
                                visible: index === 0
                                icon.name: "internet-web-browser"
                                text: KI18n.i18nc("@action:button", "Open Google Cloud")
                                display: QQC2.AbstractButton.IconOnly
                                enabled: !page.busy
                                onClicked: page.openApiActivation()
                                QQC2.ToolTip.text: KI18n.i18nc("@info:tooltip", "Open the activation page in your browser")
                                QQC2.ToolTip.visible: hovered
                            }
                        }
                    }
                }
            }
        }
        FormCard.FormSectionText {
            text: KI18n.i18nc("@info", "Activation can take a few minutes. If verification fails, wait and try again.")
        }
    }

    // 5 · Folders
    ColumnLayout {
        visible: page.step === AddAccountPage.Step.Folders
        Layout.fillWidth: true
        spacing: 0

        StepHeader {
            source: "qrc:/artwork/data/icons/source/com.rtosta.DriveSync.svg"
            heading: KI18n.i18nc("@title", "Choose folders")
            description: KI18n.i18nc("@info", "Choose where your files will be stored on this computer.")
        }
        FormCard.FormCard {
            FormCard.FormTextFieldDelegate {
                id: nickname
                label: KI18n.i18nc("@label:textbox", "Account nickname (optional)")
                placeholderText: page.accountName
                QQC2.ToolTip.text: Presentation.named(KI18n.i18nc("@info:tooltip", "Used only in DriveSync. Your Google profile will not change."), page.provider)
                QQC2.ToolTip.visible: hovered
            }
        }
        FormCard.FormHeader {
            title: KI18n.i18nc("@title:group", "Remote folder")
        }
        FormCard.FormCard {
            FormCard.FormButtonDelegate {
                icon.name: "folder-cloud"
                text: KI18n.i18nc("@label", "Remote folder")
                description: page.remotePath || KI18n.i18nc("@info", "Choose a folder")
                onClicked: page.chooseRemote()
            }
        }
        FormCard.FormSectionText {
            text: KI18n.i18nc("@info", "Choose a folder from your connected account.")
        }
        FormCard.FormHeader {
            title: KI18n.i18nc("@title:group", "Local folder")
        }
        FormCard.FormCard {
            FormCard.FormButtonDelegate {
                icon.name: "folder"
                text: KI18n.i18nc("@label", "On this computer")
                description: page.localDisplay()
                onClicked: folderDialog.open()
            }
        }
        FormCard.FormSectionText {
            text: !page.localUri || page.localPath(page.localUri).startsWith(StandardPaths.writableLocation(StandardPaths.HomeLocation).toString().replace(/^file:\/\//, "") + "/DriveSync/")
                ? KI18n.i18nc("@info", "DriveSync reads this folder directly and detects changes as soon as they happen.")
                : KI18n.i18nc("@info", "This folder is outside ~/DriveSync, so DriveSync reaches it through the desktop file portal. Changes made by other apps are found by periodic checks, which can take up to 30 seconds, and synchronization stops if the folder permission is revoked.")
        }
        FormCard.FormSectionText {
            text: KI18n.i18nc("@info", "Your choices are saved when you finish setup. You can go back to change them.")
        }
    }

    // 6 · Preferences
    ColumnLayout {
        visible: page.step === AddAccountPage.Step.Preferences
        Layout.fillWidth: true
        spacing: 0

        StepHeader {
            source: "preferences-system"
            heading: KI18n.i18nc("@title", "Account preferences")
            description: KI18n.i18nc("@info", "Choose how this account synchronizes. You can change these options later in Preferences.")
        }
        SynchronizationOptions {
            id: options
            provider: page.provider
        }
    }

    // 7 · Review
    ColumnLayout {
        visible: page.step === AddAccountPage.Step.Review
        Layout.fillWidth: true
        spacing: 0

        StepHeader {
            source: "qrc:/artwork/data/illustrations/drivesync-illustration.svg"
            artworkSize: Kirigami.Units.gridUnit * 4
            heading: KI18n.i18nc("@title", "Review configuration")
            description: KI18n.i18nc("@info", "Check your account, folders and sync options. Go back to make changes.")
        }
        FormCard.FormCard {
            FormCard.FormTextDelegate {
                icon.name: "user-identity"
                text: KI18n.i18nc("@label", "Connected account")
                description: nickname.text.trim()
                    ? KI18n.i18nc("@info %1 nickname, %2 email", "%1 (%2)", nickname.text.trim(), page.accountName)
                    : page.accountName
            }
            FormCard.FormDelegateSeparator {}
            FormCard.FormTextDelegate {
                icon.name: "folder"
                text: KI18n.i18nc("@label", "Local folder")
                description: page.localDisplay()
            }
            FormCard.FormDelegateSeparator {}
            FormCard.FormTextDelegate {
                icon.name: "folder-cloud"
                text: KI18n.i18nc("@label", "Remote folder")
                description: page.remotePath
            }
        }
        FormCard.FormHeader {
            title: KI18n.i18nc("@title:group", "Synchronization")
        }
        FormCard.FormCard {
            FormCard.FormTextDelegate {
                icon.name: "view-refresh"
                text: KI18n.i18nc("@label", "Synchronization direction")
                description: Presentation.directionText(options.direction)
            }
            FormCard.FormDelegateSeparator {}
            FormCard.FormTextDelegate {
                icon.name: "folder-download"
                text: KI18n.i18nc("@label", "On-demand files")
                description: options.onDemand
                    ? KI18n.i18nc("@info", "New Drive files are downloaded when opened.")
                    : KI18n.i18nc("@info", "All files are downloaded.")
            }
            FormCard.FormDelegateSeparator {}
            FormCard.FormTextDelegate {
                icon.name: "user-trash"
                text: KI18n.i18nc("@label", "Sync deletions")
                description: !options.propagateDeletions
                    ? KI18n.i18nc("@info", "Not synchronized.")
                    : options.confirmDeletions
                        ? KI18n.i18nc("@info", "Synchronized after approval, always to the trash.")
                        : KI18n.i18nc("@info", "Synchronized to the trash.")
            }
        }
    }

    FileDialog {
        id: credentialsDialog
        title: KI18n.i18nc("@title:window", "Import personal Google credentials")
        nameFilters: [KI18n.i18nc("@item:inlistbox file filter", "JSON credentials (*.json)")]
        currentFolder: StandardPaths.writableLocation(StandardPaths.DownloadLocation)
        onAccepted: page.importCredentials(page.localPath(selectedFile))
    }

    MixedFoldersDialog {
        id: mixedFolders
        onChooseAnother: {
            page.goTo(AddAccountPage.Step.Folders);
            folderDialog.open();
        }
    }

    FolderDialog {
        id: folderDialog
        title: KI18n.i18nc("@title:window", "Choose local folder")
        onAccepted: page.localUri = selectedFolder.toString()
    }

    /// Carries a link to the clipboard; never shown.
    TextEdit {
        id: clipboard
        visible: false
    }
}
