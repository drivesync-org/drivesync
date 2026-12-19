// SPDX-License-Identifier: GPL-3.0-only
import QtQuick
import QtQuick.Layouts
import QtQuick.Controls as QQC2
import org.kde.kirigami as Kirigami
import org.kde.ki18n
import org.kde.coreaddons as KCoreAddons
import org.kde.kirigamiaddons.formcard as FormCard
import com.rtosta.DriveSync.Plasma

/// The latest confirmed changes of an account.
FormCard.FormCardPage {
    id: page

    required property string accountId
    property var activity: []
    property bool loaded: false

    title: KI18n.i18nc("@title:window", "Recent Activity")

    function refresh() {
        Engine.call("RecentSynchronizationActivity", [accountId, 50], (result, error) => {
            page.activity = !error && result.Ok ? result.Ok : [];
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
        interval: 2000
        onTriggered: page.refresh()
    }

    Kirigami.PlaceholderMessage {
        Layout.fillWidth: true
        Layout.topMargin: Kirigami.Units.gridUnit * 4
        visible: page.loaded && page.activity.length === 0
        icon.name: "view-history"
        text: KI18n.i18nc("@info:placeholder", "No Recent Activity")
        explanation: KI18n.i18nc("@info:placeholder", "Files appear here after they are synchronized.")
    }

    FormCard.FormCard {
        Layout.topMargin: Kirigami.Units.largeSpacing
        visible: page.activity.length > 0

        Repeater {
            model: page.activity
            delegate: FormCard.FormTextDelegate {
                required property var modelData
                icon.name: modelData.kind === "Upload" ? "cloud-upload" : modelData.kind === "Trash" ? "user-trash" : modelData.kind === "CreateFolder" ? "folder-new" : "cloud-download"
                text: modelData.name
                description: {
                    const parts = [Presentation.activityText(modelData)];
                    if (modelData.size !== null && modelData.size !== undefined) {
                        parts.push(KCoreAddons.Format.formatByteSize(modelData.size));
                    }
                    parts.push(Presentation.dateText(modelData.confirmed_at));
                    return parts.join(" · ");
                }
            }
        }
    }
}
