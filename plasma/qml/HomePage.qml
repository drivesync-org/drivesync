// SPDX-License-Identifier: GPL-3.0-only
import QtQuick
import QtQuick.Layouts
import QtQuick.Controls as QQC2
import org.kde.kirigami as Kirigami
import org.kde.ki18n
import org.kde.kirigamiaddons.formcard as FormCard
import org.kde.kirigamiaddons.components as Components
import com.rtosta.DriveSync.Plasma

/// Every account at a glance.
FormCard.FormCardPage {
    id: page

    title: KI18n.i18nc("@title:window", "Home")

    Kirigami.PlaceholderMessage {
        Layout.fillWidth: true
        Layout.topMargin: Kirigami.Units.gridUnit * 4
        visible: Store.accountsLoaded && Store.accounts.length === 0
        icon.name: "folder-cloud"
        text: KI18n.i18nc("@info:placeholder", "No Accounts")
        explanation: KI18n.i18nc("@info:placeholder", "Add a Google account to synchronize a Drive folder with a folder on this computer.")
        helpfulAction: Kirigami.Action {
            text: KI18n.i18nc("@action:button", "Add Account…")
            icon.name: "list-add"
            onTriggered: applicationWindow().addAccount()
        }
    }

    AccountStatus {
        Layout.fillWidth: true
        visible: Store.accounts.length > 0
        provider: Store.commonProvider()
        engineState: Store.engineView?.state ?? null
        actions: Store.engineView?.actions ?? []
    }

    FormCard.FormHeader {
        visible: Store.accounts.length > 0
        title: KI18n.i18nc("@title:group", "Accounts")
    }

    FormCard.FormCard {
        visible: Store.accounts.length > 0

        Repeater {
            model: Store.accounts

            delegate: FormCard.AbstractFormDelegate {
                id: row
                required property var modelData
                readonly property var status: Presentation.status(Store.view(modelData.id)?.state, modelData.provider)

                onClicked: applicationWindow().showAccount(modelData.id)

                contentItem: RowLayout {
                    spacing: Kirigami.Units.largeSpacing
                    Components.Avatar {
                        name: Store.accountName(row.modelData)
                        Layout.preferredWidth: Kirigami.Units.iconSizes.medium
                        Layout.preferredHeight: Kirigami.Units.iconSizes.medium
                    }
                    ColumnLayout {
                        Layout.fillWidth: true
                        spacing: 0
                        QQC2.Label {
                            Layout.fillWidth: true
                            text: Store.accountName(row.modelData)
                            elide: Text.ElideRight
                        }
                        RowLayout {
                            spacing: Kirigami.Units.smallSpacing
                            Kirigami.Icon {
                                source: row.status.icon
                                Layout.preferredWidth: Kirigami.Units.iconSizes.small
                                Layout.preferredHeight: Kirigami.Units.iconSizes.small
                            }
                            QQC2.Label {
                                Layout.fillWidth: true
                                text: row.status.title
                                font: Kirigami.Theme.smallFont
                                elide: Text.ElideRight
                            }
                        }
                    }
                    FormCard.FormArrow {
                        direction: Qt.RightArrow
                    }
                }
            }
        }
    }
}
