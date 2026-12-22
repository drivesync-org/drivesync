// SPDX-License-Identifier: GPL-3.0-only
import QtQuick
import QtQuick.Layouts
import QtQuick.Controls as QQC2
import org.kde.kirigami as Kirigami
import org.kde.ki18n
import org.kde.kirigamiaddons.formcard as FormCard
import com.rtosta.DriveSync.Plasma

/// Health of the whole service or of one account, then what it is doing now.
ColumnLayout {
    id: status

    /// A State from a view, or null while it loads.
    property var engineState: null
    /// Current actions, most relevant first.
    property var actions: []
    /// First-pass progress of an account, or null.
    property var initial: null
    /// Service of the accounts shown, or Store.severalProviders.
    property string provider: ""
    /// Most actions listed; the rest are summarized.
    property int limit: 5

    readonly property var presentation: Presentation.status(engineState, provider)

    spacing: 0

    FormCard.FormCard {
        Layout.topMargin: Kirigami.Units.largeSpacing

        FormCard.AbstractFormDelegate {
            background: null
            contentItem: RowLayout {
                spacing: Kirigami.Units.largeSpacing
                Kirigami.Icon {
                    source: status.presentation.icon
                    Layout.preferredWidth: Kirigami.Units.iconSizes.medium
                    Layout.preferredHeight: Kirigami.Units.iconSizes.medium
                }
                ColumnLayout {
                    Layout.fillWidth: true
                    spacing: 0
                    Kirigami.Heading {
                        Layout.fillWidth: true
                        level: 3
                        text: status.presentation.title
                        wrapMode: Text.Wrap
                    }
                    QQC2.Label {
                        Layout.fillWidth: true
                        visible: text.length > 0
                        text: status.presentation.description
                        wrapMode: Text.Wrap
                        opacity: 0.7
                    }
                }
            }
        }

        FormCard.FormDelegateSeparator {
            visible: firstPass.visible
        }

        FormCard.AbstractFormDelegate {
            id: firstPass
            visible: status.initial !== null && status.initial.total > 0 && status.initial.assessed < status.initial.total
            background: null
            contentItem: ColumnLayout {
                spacing: Kirigami.Units.smallSpacing
                QQC2.Label {
                    Layout.fillWidth: true
                    text: KI18n.i18nc("@info:status", "First synchronization")
                }
                QQC2.ProgressBar {
                    Layout.fillWidth: true
                    from: 0
                    to: status.initial?.total ?? 1
                    value: status.initial?.assessed ?? 0
                    indeterminate: !(status.initial?.listing_complete ?? false)
                }
                QQC2.Label {
                    Layout.fillWidth: true
                    font: Kirigami.Theme.smallFont
                    opacity: 0.7
                    text: status.initial
                        ? KI18n.i18ncp("@info:status", "%2 of %1 item checked", "%2 of %1 items checked", status.initial.total, status.initial.assessed.toLocaleString(Qt.locale()))
                        : ""
                }
            }
        }
    }

    FormCard.FormHeader {
        visible: status.actions.length > 0
        title: KI18n.i18nc("@title:group", "Now")
    }

    FormCard.FormCard {
        visible: status.actions.length > 0

        Repeater {
            model: status.actions.slice(0, status.limit)

            delegate: FormCard.AbstractFormDelegate {
                id: row
                required property var modelData
                required property int index

                readonly property real fraction: Presentation.fraction(modelData.progress)

                background: null
                contentItem: RowLayout {
                    spacing: Kirigami.Units.largeSpacing
                    Kirigami.Icon {
                        source: Presentation.actionIcon(row.modelData)
                        Layout.preferredWidth: Kirigami.Units.iconSizes.smallMedium
                        Layout.preferredHeight: Kirigami.Units.iconSizes.smallMedium
                    }
                    ColumnLayout {
                        Layout.fillWidth: true
                        spacing: 0
                        QQC2.Label {
                            Layout.fillWidth: true
                            text: Presentation.itemName(row.modelData.item) || Presentation.actionTitle(row.modelData, status.provider)
                            elide: Text.ElideMiddle
                        }
                        QQC2.Label {
                            Layout.fillWidth: true
                            font: Kirigami.Theme.smallFont
                            opacity: 0.7
                            text: {
                                const quantity = Presentation.quantityText(row.modelData.progress?.primary);
                                const title = Presentation.actionTitle(row.modelData, status.provider);
                                return quantity ? KI18n.i18nc("@info:status action, progress", "%1 · %2", title, quantity) : title;
                            }
                            elide: Text.ElideRight
                        }
                    }
                    QQC2.ProgressBar {
                        Layout.preferredWidth: Kirigami.Units.gridUnit * 6
                        from: 0
                        to: 1
                        value: Math.max(0, row.fraction)
                        indeterminate: row.fraction < 0
                    }
                }
            }
        }

        FormCard.FormTextDelegate {
            visible: status.actions.length > status.limit
            text: KI18n.i18ncp("@info", "And %1 more", "And %1 more", status.actions.length - status.limit)
        }
    }
}
