// SPDX-License-Identifier: GPL-3.0-only
import QtQuick
import QtQuick.Controls as QQC2
import org.kde.kirigami as Kirigami
import org.kde.ki18n
import org.kde.kirigamiaddons.formcard as FormCard
import com.rtosta.DriveSync.Plasma

/// The only window. Every destination is a page in it; only short confirmations open
/// as dialogs.
Kirigami.ApplicationWindow {
    id: root

    title: KI18n.i18nc("@title:window", "DriveSync")
    width: Kirigami.Units.gridUnit * 56
    height: Kirigami.Units.gridUnit * 40
    minimumWidth: Kirigami.Units.gridUnit * 22
    minimumHeight: Kirigami.Units.gridUnit * 20

    pageStack.globalToolBar.style: Kirigami.ApplicationHeaderStyle.ToolBar
    pageStack.globalToolBar.showNavigationButtons: Kirigami.ApplicationHeaderStyle.ShowBackButton
    pageStack.defaultColumnWidth: Kirigami.Units.gridUnit * 30

    /// Account shown by the main column, or "" for Home.
    property string currentAccount: ""

    globalDrawer: Sidebar {
        window: root
    }

    function showHome() {
        pageStack.layers.clear();
        currentAccount = "";
        pageStack.clear();
        pageStack.push(homePage);
    }

    function showAccount(id) {
        pageStack.layers.clear();
        currentAccount = id;
        pageStack.clear();
        pageStack.push(accountPage, { accountId: id });
    }

    function showProblems(id) {
        if (!id || !Store.account(id)) {
            showHome();
            return;
        }
        showAccount(id);
        pageStack.push(problemsPage, { accountId: id });
    }

    function showSettings() {
        pageStack.layers.clear();
        pageStack.layers.push(settingsPage);
    }

    function showAbout() {
        pageStack.layers.clear();
        pageStack.layers.push(aboutPage);
    }

    function addAccount(reauthorize) {
        pageStack.layers.clear();
        pageStack.layers.push(addAccountPage, { reauthorizeAccount: reauthorize ?? "" });
    }

    /// Stops synchronization safely and closes both the service and this window.
    function quit() {
        const ask = Store.preferences?.confirm_quit_while_synchronizing ?? true;
        if (ask && Store.working) {
            quitDialog.open();
        } else {
            quitNow();
        }
    }

    function quitNow() {
        Engine.call("Quit", null, () => Qt.quit());
    }

    onClosing: close => {
        // With "keep running" off, closing the window is quitting.
        if (Store.preferences && !Store.preferences.keep_running) {
            close.accepted = false;
            quitNow();
        }
    }

    Kirigami.Action {
        id: quitAction
        text: KI18n.i18nc("@action", "Quit")
        icon.name: "application-exit"
        shortcut: StandardKey.Quit
        onTriggered: root.quit()
    }

    Shortcut {
        sequences: [StandardKey.Preferences, "Ctrl+Shift+,"]
        onActivated: root.showSettings()
    }

    Kirigami.PromptDialog {
        id: quitDialog
        title: KI18n.i18nc("@title:dialog", "Quit DriveSync?")
        subtitle: KI18n.i18nc("@info", "Synchronization is in progress. It stops safely and continues the next time DriveSync starts.")
        standardButtons: Kirigami.Dialog.NoButton
        customFooterActions: [
            Kirigami.Action {
                text: KI18n.i18nc("@action:button", "Quit")
                icon.name: "application-exit"
                onTriggered: root.quitNow()
            },
            Kirigami.Action {
                text: KI18n.i18nc("@action:button", "Cancel")
                icon.name: "dialog-cancel"
                onTriggered: quitDialog.close()
            }
        ]
    }

    Connections {
        target: Application
        function onActivated() {
            root.show();
            root.raise();
            root.requestActivate();
        }
        function onProblemsRequested(account) {
            root.showProblems(account);
        }
        function onQuitRequested() {
            root.quit();
        }
    }

    // A removed account leaves its pages.
    Connections {
        target: Store
        function onAccountsChanged() {
            if (root.currentAccount && !Store.account(root.currentAccount)) {
                root.showHome();
            }
        }
    }

    Component {
        id: homePage
        HomePage {}
    }
    Component {
        id: accountPage
        AccountPage {}
    }
    Component {
        id: problemsPage
        ProblemsPage {}
    }
    Component {
        id: settingsPage
        SettingsPage {}
    }
    Component {
        id: addAccountPage
        AddAccountPage {}
    }
    Component {
        id: aboutPage
        FormCard.AboutPage {}
    }

    Kirigami.InlineMessage {
        parent: root.overlay
        anchors {
            left: parent.left
            right: parent.right
            bottom: parent.bottom
            margins: Kirigami.Units.largeSpacing
        }
        type: Kirigami.MessageType.Error
        visible: !Store.compatible
        text: KI18n.i18nc("@info", "This version of the DriveSync interface does not match the installed DriveSync. Update DriveSync.")
    }

    Component.onCompleted: showHome()
}
