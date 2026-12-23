// SPDX-License-Identifier: GPL-3.0-only
import QtQuick
import QtQuick.Layouts
import QtQuick.Controls as QQC2
import org.kde.kirigami as Kirigami
import org.kde.ki18n
import org.kde.kirigamiaddons.delegates as Delegates
import org.kde.kirigamiaddons.components as Components
import com.rtosta.DriveSync.Plasma

/// Navigation of the window: Home, one entry per account and the global actions.
/// Fixed beside the content on wide windows, a drawer on narrow ones.
Kirigami.GlobalDrawer {
    id: drawer

    required property Kirigami.ApplicationWindow window

    modal: !window.wideScreen
    handleVisible: modal
    width: Kirigami.Units.gridUnit * 15
    leftPadding: 0
    rightPadding: 0
    topPadding: 0
    bottomPadding: 0

    function navigate(show) {
        show();
        if (modal) {
            close();
        }
    }

    Kirigami.Theme.colorSet: Kirigami.Theme.View
    Kirigami.Theme.inherit: false

    contentItem: ColumnLayout {
        spacing: 0

        QQC2.ToolBar {
            Layout.fillWidth: true
            Layout.preferredHeight: drawer.window.pageStack.globalToolBar.preferredHeight

            contentItem: RowLayout {
                Kirigami.Heading {
                    Layout.fillWidth: true
                    Layout.leftMargin: Kirigami.Units.largeSpacing
                    level: 1
                    text: KI18n.i18nc("@title application name", "DriveSync")
                }
                QQC2.ToolButton {
                    icon.name: "list-add"
                    text: KI18n.i18nc("@action:button", "Add Account…")
                    display: QQC2.AbstractButton.IconOnly
                    QQC2.ToolTip.text: text
                    QQC2.ToolTip.visible: hovered
                    QQC2.ToolTip.delay: Kirigami.Units.toolTipDelay
                    onClicked: drawer.window.addAccount()
                }
            }
        }

        QQC2.ScrollView {
            Layout.fillWidth: true
            Layout.fillHeight: true

            ListView {
                id: destinations
                clip: true
                model: Store.accounts
                currentIndex: Store.accounts.findIndex(account => account.id === drawer.window.currentAccount)

                header: ColumnLayout {
                    width: ListView.view.width
                    spacing: 0

                    Delegates.RoundedItemDelegate {
                        id: updateNotice
                        Layout.fillWidth: true
                        Layout.topMargin: Kirigami.Units.smallSpacing
                        visible: Store.availableVersion !== null
                        icon.name: "system-software-update"
                        icon.width: Kirigami.Units.iconSizes.smallMedium
                        icon.height: Kirigami.Units.iconSizes.smallMedium
                        text: KI18n.i18nc("@action:button", "New version available")
                        contentItem: Delegates.SubtitleContentItem {
                            itemDelegate: updateNotice
                            subtitle: "DriveSync " + (Store.availableVersion ?? "")
                        }
                        QQC2.ToolTip.text: KI18n.i18nc("@info:tooltip", "Open the download page in your browser")
                        QQC2.ToolTip.visible: hovered
                        QQC2.ToolTip.delay: Kirigami.Units.toolTipDelay
                        onClicked: Qt.openUrlExternally("https://github.com/drivesync-org/drivesync/releases/latest")
                    }
                    Delegates.RoundedItemDelegate {
                        Layout.fillWidth: true
                        Layout.topMargin: Kirigami.Units.smallSpacing
                        icon.name: "go-home"
                        text: KI18n.i18nc("@action:button", "Home")
                        highlighted: drawer.window.currentAccount === "" && drawer.window.pageStack.layers.depth <= 1
                        onClicked: drawer.navigate(() => drawer.window.showHome())
                    }
                    Kirigami.ListSectionHeader {
                        Layout.fillWidth: true
                        visible: Store.accounts.length > 0
                        text: KI18n.i18nc("@title:group", "Accounts")
                    }
                }

                delegate: Delegates.RoundedItemDelegate {
                    id: entry
                    required property var modelData

                    readonly property var status: Presentation.status(Store.view(modelData.id)?.state, modelData.provider)

                    width: ListView.view.width
                    highlighted: ListView.isCurrentItem && drawer.window.pageStack.layers.depth <= 1
                    text: Store.accountName(modelData)

                    contentItem: RowLayout {
                        spacing: Kirigami.Units.largeSpacing

                        Components.Avatar {
                            name: entry.text
                            Layout.preferredWidth: Kirigami.Units.iconSizes.medium
                            Layout.preferredHeight: Kirigami.Units.iconSizes.medium
                        }
                        ColumnLayout {
                            Layout.fillWidth: true
                            spacing: 0
                            QQC2.Label {
                                Layout.fillWidth: true
                                text: entry.text
                                elide: Text.ElideRight
                            }
                            QQC2.Label {
                                Layout.fillWidth: true
                                text: entry.modelData.email ?? ""
                                visible: text.length > 0 && text !== entry.text
                                elide: Text.ElideRight
                                font: Kirigami.Theme.smallFont
                                opacity: 0.7
                            }
                        }
                        Kirigami.Icon {
                            source: entry.status.icon
                            Layout.preferredWidth: Kirigami.Units.iconSizes.small
                            Layout.preferredHeight: Kirigami.Units.iconSizes.small
                            QQC2.ToolTip.text: entry.status.title
                            QQC2.ToolTip.visible: statusHover.hovered
                            HoverHandler {
                                id: statusHover
                            }
                        }
                    }

                    onClicked: drawer.navigate(() => drawer.window.showAccount(modelData.id))
                }
            }
        }

        Kirigami.Separator {
            Layout.fillWidth: true
        }

        Delegates.RoundedItemDelegate {
            Layout.fillWidth: true
            icon.name: "configure"
            text: KI18n.i18nc("@action:button", "Configure DriveSync…")
            onClicked: drawer.navigate(() => drawer.window.showSettings())
        }
        Delegates.RoundedItemDelegate {
            Layout.fillWidth: true
            icon.name: "help-about"
            text: KI18n.i18nc("@action:button", "About DriveSync")
            onClicked: drawer.navigate(() => drawer.window.showAbout())
        }
        Delegates.RoundedItemDelegate {
            Layout.fillWidth: true
            Layout.bottomMargin: Kirigami.Units.smallSpacing
            icon.name: "application-exit"
            text: KI18n.i18nc("@action:button", "Quit")
            onClicked: drawer.window.quit()
        }
    }
}
