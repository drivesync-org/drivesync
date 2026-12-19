// SPDX-License-Identifier: GPL-3.0-only
import QtQuick
import QtQuick.Layouts
import org.kde.ki18n
import org.kde.kirigamiaddons.formcard as FormCard

/// One direction's speed limit. The amount is kept while the limit is off, so turning
/// it on again restores the last choice.
ColumnLayout {
    id: delegate

    property alias text: toggle.text
    /// TransferLimit as stored: { enabled, amount, unit }.
    property var limit: null

    signal edited(var limit)

    /// Accepted amounts per unit, from the Engine range of 16 KiB/s to 10 GiB/s.
    readonly property var ranges: ({ KiB: [16, 10485760], MiB: [1, 10240] })
    readonly property string unit: limit?.unit ?? "MiB"

    spacing: 0
    Layout.fillWidth: true

    function emit(change) {
        const value = Object.assign({ enabled: false, amount: null, unit: "MiB" }, limit ?? {});
        change(value);
        edited(value);
    }

    FormCard.FormSwitchDelegate {
        id: toggle
        Layout.fillWidth: true
        checked: delegate.limit?.enabled ?? false
        onToggled: delegate.emit(value => {
            value.enabled = checked;
            value.amount = value.amount ?? amount.value;
        })
    }

    FormCard.FormSpinBoxDelegate {
        id: amount
        Layout.fillWidth: true
        visible: toggle.checked
        label: delegate.unit === "KiB"
            ? KI18n.i18nc("@label:spinbox", "Speed in KiB/s")
            : KI18n.i18nc("@label:spinbox", "Speed in MiB/s")
        from: delegate.ranges[delegate.unit][0]
        to: delegate.ranges[delegate.unit][1]
        value: delegate.limit?.amount ?? 1
        onValueModified: delegate.emit(value => value.amount = amount.value)
    }

    FormCard.FormComboBoxDelegate {
        Layout.fillWidth: true
        visible: toggle.checked
        text: KI18n.i18nc("@label:listbox", "Unit")
        textRole: "text"
        valueRole: "value"
        model: [{ value: "KiB", text: "KiB/s" }, { value: "MiB", text: "MiB/s" }]
        currentIndex: model.findIndex(entry => entry.value === delegate.unit)
        onActivated: delegate.emit(value => {
            const range = delegate.ranges[currentValue];
            value.unit = currentValue;
            value.amount = Math.min(Math.max(value.amount ?? 1, range[0]), range[1]);
        })
    }
}
