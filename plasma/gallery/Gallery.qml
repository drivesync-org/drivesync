// SPDX-License-Identifier: GPL-3.0-only
import QtQuick
import com.rtosta.DriveSync.Plasma

/// Opens each documented state of the real interface, fed by the demonstration
/// service, and saves the window. Compiled only with DRIVESYNC_GALLERY.
Main {
    id: root

    width: 1000
    height: 700

    property int step: -1

    readonly property var steps: [
        { file: "01-overview.png", show: () => root.showHome() },
        { file: "02-account-syncing.png", show: () => root.showAccount("demo-work") },
        { file: "03-recent-activity.png", show: () => root.open("ActivityPage.qml", { accountId: "demo-work" }) },
        { file: "04-problems.png", show: () => root.showProblems("demo-personal") },
        { file: "05-conflict-resolution.png", show: () => root.openConflict() },
        { file: "06-folders-and-options.png", show: () => root.openSetup() },
        { file: "07-settings.png", show: () => root.showSettings() }
    ]

    readonly property bool ready: Store.accountsLoaded && Store.engineView !== null && Store.preferences !== null
        && Store.accounts.every(account => Store.view(account.id) && Store.configurations[account.id] !== undefined)

    function open(page, properties) {
        return pageStack.push(Qt.resolvedUrl(page), properties);
    }

    function openConflict() {
        // The problems page of the previous step already read the conflict.
        const problems = pageStack.lastItem;
        open("ConflictPage.qml", { accountId: "demo-personal", conflict: problems.conflicts[0] });
    }

    function openSetup() {
        showAccount("demo-studies");
        pageStack.layers.push(Qt.resolvedUrl("FolderSetupPage.qml"), { accountId: "demo-studies", editing: true });
    }

    Timer {
        // Long enough for page transitions and the service's answers.
        interval: 1500
        repeat: true
        running: root.ready
        onTriggered: {
            if (root.step >= 0) {
                GalleryOutput.save(root, root.steps[root.step].file);
            }
            root.step += 1;
            if (root.step === root.steps.length) {
                GalleryOutput.finish();
                return;
            }
            root.steps[root.step].show();
        }
    }
}
