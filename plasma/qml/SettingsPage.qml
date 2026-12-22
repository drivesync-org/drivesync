// SPDX-License-Identifier: GPL-3.0-only
import QtQuick
import QtQuick.Layouts
import QtQuick.Controls as QQC2
import org.kde.kirigami as Kirigami
import org.kde.ki18n
import org.kde.kirigamiaddons.formcard as FormCard
import com.rtosta.DriveSync.Plasma

/// DriveSync settings. Every change is saved and applied by the service at once,
/// as Plasma settings pages do; there is no Apply button.
FormCard.FormCardPage {
    id: page

    readonly property var preferences: Store.preferences
    readonly property var notifications: preferences?.notifications ?? null
    readonly property var performance: preferences?.performance ?? null
    readonly property bool custom: performance?.mode === "Custom"

    /// Engine defaults, shown while a custom value has not been chosen.
    readonly property int defaultLocalInterval: 2
    readonly property int defaultRemoteInterval: 15
    readonly property int defaultOperations: 4

    title: KI18n.i18nc("@title:window", "Configure DriveSync")

    function change(apply) {
        Store.setPreferences(apply, saved => {
            if (!saved) {
                applicationWindow().showPassiveNotification(KI18n.i18nc("@info", "The setting could not be saved."));
            }
        });
    }

    function seconds(value) {
        return value < 60
            ? KI18n.i18ncp("@item:inlistbox interval", "Every second", "Every %1 seconds", value)
            : KI18n.i18ncp("@item:inlistbox interval", "Every minute", "Every %1 minutes", value / 60);
    }

    function intervalModel(values) {
        return values.map(value => ({ value: value, text: seconds(value) }));
    }

    /// Index of `value` in a model of `{value, text}` entries; computed from the model
    /// so the binding follows the stored preference.
    function indexIn(model, value) {
        return model.findIndex(entry => entry.value === value);
    }

    FormCard.FormHeader {
        title: KI18n.i18nc("@title:group", "General")
    }

    FormCard.FormCard {
        enabled: page.preferences !== null

        FormCard.FormSwitchDelegate {
            text: KI18n.i18nc("@option:check", "Keep running when the window is closed")
            description: KI18n.i18nc("@info", "Synchronization continues in the background. Use Quit to stop it.")
            checked: page.preferences?.keep_running ?? true
            onToggled: page.change(value => value.keep_running = checked)
        }

        FormCard.FormDelegateSeparator {}

        FormCard.FormSwitchDelegate {
            id: autostart
            text: KI18n.i18nc("@option:check", "Start DriveSync when I log in")
            checked: page.preferences?.autostart ?? true
            onToggled: page.change(value => value.autostart = checked)
        }

        FormCard.FormSwitchDelegate {
            text: KI18n.i18nc("@option:check", "Start without opening the window")
            enabled: autostart.checked
            checked: page.preferences?.start_in_background ?? true
            onToggled: page.change(value => value.start_in_background = checked)
        }

        FormCard.FormDelegateSeparator {}

        FormCard.FormSwitchDelegate {
            text: KI18n.i18nc("@option:check", "Ask before quitting during synchronization")
            checked: page.preferences?.confirm_quit_while_synchronizing ?? true
            onToggled: page.change(value => value.confirm_quit_while_synchronizing = checked)
        }
    }

    FormCard.FormHeader {
        title: KI18n.i18nc("@title:group", "Notifications")
    }

    FormCard.FormCard {
        enabled: page.notifications !== null

        FormCard.FormSwitchDelegate {
            id: notify
            text: KI18n.i18nc("@option:check", "Show notifications")
            checked: page.notifications?.enabled ?? true
            onToggled: page.change(value => value.notifications.enabled = checked)
        }

        FormCard.FormDelegateSeparator {}

        Repeater {
            model: [
                { key: "sync_errors", text: KI18n.i18nc("@option:check", "Synchronization errors") },
                { key: "sync_conflicts", text: KI18n.i18nc("@option:check", "Conflicts that need a decision") },
                { key: "deletion_confirmation", text: KI18n.i18nc("@option:check", "Deletions waiting for confirmation") },
                { key: "download_started", text: KI18n.i18nc("@option:check", "File download started") },
                { key: "download_completed", text: KI18n.i18nc("@option:check", "File download completed") },
                { key: "download_failed", text: KI18n.i18nc("@option:check", "File download failed") },
                { key: "open_failed", text: KI18n.i18nc("@option:check", "File could not be opened") },
                { key: "background", text: KI18n.i18nc("@option:check", "DriveSync keeps running after the window closes") },
            ]

            delegate: FormCard.FormCheckDelegate {
                required property var modelData
                text: modelData.text
                enabled: notify.checked
                checked: page.notifications?.[modelData.key] ?? false
                onToggled: page.change(value => value.notifications[modelData.key] = checked)
            }
        }

        FormCard.FormDelegateSeparator {}

        FormCard.FormSwitchDelegate {
            text: KI18n.i18nc("@option:check", "Show file names")
            enabled: notify.checked
            checked: page.notifications?.show_file_names ?? true
            onToggled: page.change(value => value.notifications.show_file_names = checked)
        }

        FormCard.FormSwitchDelegate {
            text: KI18n.i18nc("@option:check", "Show the account name")
            enabled: notify.checked
            checked: page.notifications?.show_account_identity ?? true
            onToggled: page.change(value => value.notifications.show_account_identity = checked)
        }
    }

    FormCard.FormSectionText {
        text: KI18n.i18nc("@info", "Notifications can show file and account names on the lock screen.")
    }

    FormCard.FormHeader {
        title: KI18n.i18nc("@title:group", "Privacy")
    }

    FormCard.FormCard {
        enabled: page.preferences !== null

        FormCard.FormSwitchDelegate {
            id: share
            text: KI18n.i18nc("@option:check", "Share synchronization details with other apps")
            description: KI18n.i18nc("@info", "File names and accounts become visible to apps that read the desktop status of DriveSync, such as file manager extensions.")
            checked: page.preferences?.share_synchronization_details ?? false
            onToggled: {
                if (checked) {
                    checked = false;
                    shareDialog.open();
                } else {
                    page.change(value => value.share_synchronization_details = false);
                }
            }
        }
    }

    Kirigami.PromptDialog {
        id: shareDialog
        title: KI18n.i18nc("@title:dialog", "Share Synchronization Details?")
        subtitle: KI18n.i18nc("@info", "Any app that can read the session bus will see the names of files being synchronized and the accounts they belong to.")
        standardButtons: Kirigami.Dialog.NoButton
        customFooterActions: [
            Kirigami.Action {
                text: KI18n.i18nc("@action:button", "Share")
                icon.name: "emblem-shared-symbolic"
                onTriggered: {
                    page.change(value => value.share_synchronization_details = true);
                    shareDialog.close();
                }
            },
            Kirigami.Action {
                text: KI18n.i18nc("@action:button", "Cancel")
                icon.name: "dialog-cancel"
                onTriggered: shareDialog.close()
            }
        ]
    }

    FormCard.FormHeader {
        title: KI18n.i18nc("@title:group", "Performance")
    }

    FormCard.FormCard {
        enabled: page.performance !== null

        FormCard.FormRadioDelegate {
            text: KI18n.i18nc("@option:radio", "Automatic")
            description: KI18n.i18nc("@info", "DriveSync chooses the intervals and limits.")
            checked: !page.custom
            onToggled: if (checked) page.change(value => value.performance.mode = "Automatic")
        }

        FormCard.FormRadioDelegate {
            text: KI18n.i18nc("@option:radio", "Custom")
            description: KI18n.i18nc("@info", "Choose how often DriveSync checks for changes and how fast it transfers.")
            checked: page.custom
            onToggled: if (checked) page.change(value => value.performance.mode = "Custom")
        }
    }

    FormCard.FormCard {
        Layout.topMargin: Kirigami.Units.largeSpacing
        visible: page.custom

        FormCard.FormComboBoxDelegate {
            text: KI18n.i18nc("@label:listbox", "Check this computer")
            textRole: "text"
            valueRole: "value"
            model: page.intervalModel([2, 5, 10, 15, 30, 60])
            currentIndex: page.indexIn(model, page.performance?.local_check_interval ?? page.defaultLocalInterval)
            onActivated: page.change(value => value.performance.local_check_interval = currentValue)
        }

        FormCard.FormDelegateSeparator {}

        FormCard.FormComboBoxDelegate {
            text: Store.commonProvider() === Store.severalProviders
                ? KI18n.i18nc("@label:listbox", "Check the cloud services")
                : Presentation.named(KI18n.i18nc("@label:listbox", "Check Google Drive"), Store.commonProvider())
            textRole: "text"
            valueRole: "value"
            model: page.intervalModel([5, 10, 15, 30, 60, 120, 300])
            currentIndex: page.indexIn(model, page.performance?.remote_check_interval ?? page.defaultRemoteInterval)
            onActivated: page.change(value => value.performance.remote_check_interval = currentValue)
        }

        FormCard.FormDelegateSeparator {}

        FormCard.FormComboBoxDelegate {
            text: KI18n.i18nc("@label:listbox", "Simultaneous transfers")
            textRole: "text"
            valueRole: "value"
            model: [1, 2, 4, 8].map(value => ({ value: value, text: value.toString() }))
            currentIndex: page.indexIn(model, page.performance?.max_concurrent_operations ?? page.defaultOperations)
            onActivated: page.change(value => value.performance.max_concurrent_operations = currentValue)
        }

        FormCard.FormDelegateSeparator {}

        TransferLimitDelegate {
            text: KI18n.i18nc("@option:check", "Limit download speed")
            limit: page.performance?.download ?? null
            onEdited: limit => page.change(value => value.performance.download = limit)
        }

        TransferLimitDelegate {
            text: KI18n.i18nc("@option:check", "Limit upload speed")
            limit: page.performance?.upload ?? null
            onEdited: limit => page.change(value => value.performance.upload = limit)
        }
    }

    FormCard.FormHeader {
        visible: page.custom
        title: KI18n.i18nc("@title:group", "Pause Synchronization")
    }

    FormCard.FormCard {
        visible: page.custom

        FormCard.FormCheckDelegate {
            text: KI18n.i18nc("@option:check", "On metered networks")
            checked: page.performance?.pause.on_metered_network ?? false
            onToggled: page.change(value => value.performance.pause.on_metered_network = checked)
        }

        FormCard.FormCheckDelegate {
            text: KI18n.i18nc("@option:check", "On battery power")
            checked: page.performance?.pause.on_battery ?? false
            onToggled: page.change(value => value.performance.pause.on_battery = checked)
        }

        FormCard.FormCheckDelegate {
            text: KI18n.i18nc("@option:check", "In power save mode")
            checked: page.performance?.pause.on_power_saver ?? false
            onToggled: page.change(value => value.performance.pause.on_power_saver = checked)
        }

        FormCard.FormDelegateSeparator {}

        FormCard.FormSwitchDelegate {
            text: KI18n.i18nc("@option:check", "Still download files I open")
            checked: page.performance?.pause.allow_explicit_downloads ?? true
            onToggled: page.change(value => value.performance.pause.allow_explicit_downloads = checked)
        }
    }
}
