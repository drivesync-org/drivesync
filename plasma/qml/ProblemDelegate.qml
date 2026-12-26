// SPDX-License-Identifier: GPL-3.0-only
import QtQuick
import QtQuick.Layouts
import QtQuick.Controls as QQC2
import org.kde.kirigami as Kirigami
import org.kde.ki18n
import org.kde.kirigamiaddons.formcard as FormCard

/// A problem and every way out of it. The page tries them and keeps their outcome in
/// `attempt`, because this delegate is created again whenever the account changes.
FormCard.AbstractFormDelegate {
    id: delegate

    property string iconName: "data-warning"
    required property string title
    property string location: ""
    required property string explanation
    /// `{ stage, message }`, or null before the first attempt. The stages are "working",
    /// "failed" and "exhausted", when comparing the copies did not help either.
    property var attempt: null
    /// Whether the problem belongs to an item, which can be compared again and dismissed.
    property bool item: false
    property bool canRetry: true
    property string retryText: KI18n.i18nc("@action:button", "Try Again")
    property bool canShow: false
    property string cloudText: ""

    readonly property bool working: attempt?.stage === "working"

    signal retry()
    signal compare()
    signal dismiss()
    signal show()
    signal openCloud()

    background: null

    contentItem: RowLayout {
        spacing: Kirigami.Units.largeSpacing

        Kirigami.Icon {
            Layout.alignment: Qt.AlignTop
            implicitWidth: Kirigami.Units.iconSizes.smallMedium
            implicitHeight: Kirigami.Units.iconSizes.smallMedium
            source: delegate.iconName
        }
        ColumnLayout {
            Layout.fillWidth: true
            spacing: Kirigami.Units.smallSpacing

            QQC2.Label {
                Layout.fillWidth: true
                text: delegate.title
                textFormat: Text.PlainText
                wrapMode: Text.Wrap
            }
            QQC2.Label {
                Layout.fillWidth: true
                visible: text !== ""
                text: delegate.location
                textFormat: Text.PlainText
                elide: Text.ElideMiddle
                font: Kirigami.Theme.smallFont
                color: Kirigami.Theme.disabledTextColor
            }
            QQC2.Label {
                Layout.fillWidth: true
                text: delegate.attempt?.message || delegate.explanation
                textFormat: Text.PlainText
                wrapMode: Text.Wrap
                Accessible.name: text
            }
            Flow {
                Layout.fillWidth: true
                Layout.topMargin: Kirigami.Units.smallSpacing
                spacing: Kirigami.Units.smallSpacing

                QQC2.Button {
                    visible: delegate.canRetry
                    enabled: !delegate.working
                    icon.name: "view-refresh"
                    text: delegate.retryText
                    onClicked: delegate.retry()
                }
                QQC2.Button {
                    visible: delegate.item && delegate.attempt?.stage === "failed"
                    icon.name: "document-duplicate"
                    text: KI18n.i18nc("@action:button Compare the local and the cloud copy", "Compare Again")
                    onClicked: delegate.compare()
                }
                QQC2.Button {
                    visible: delegate.item && delegate.attempt?.stage === "exhausted"
                    icon.name: "dialog-close"
                    text: KI18n.i18nc("@action:button Put a notice aside", "Dismiss")
                    onClicked: delegate.dismiss()
                }
                QQC2.Button {
                    visible: delegate.canShow
                    icon.name: "folder-open"
                    text: KI18n.i18nc("@action:button", "Open Folder")
                    onClicked: delegate.show()
                }
                QQC2.Button {
                    visible: delegate.cloudText !== ""
                    icon.name: "internet-services"
                    text: delegate.cloudText
                    onClicked: delegate.openCloud()
                }
                QQC2.BusyIndicator {
                    visible: delegate.working
                    running: visible
                    implicitWidth: Kirigami.Units.iconSizes.medium
                    implicitHeight: Kirigami.Units.iconSizes.medium
                }
            }
        }
    }
}
