//! Performance page: Engine parameters chosen by the user or left automatic.
use crate::services::preferences::{
    PerformanceMode, PerformancePreferences, Preferences, RateUnit, TransferLimit,
};
use adw::{gtk, prelude::*};
use drivesync_engine::{
    CONCURRENT_OPERATION_LIMITS, LOCAL_CHECK_INTERVALS, REMOTE_CHECK_INTERVALS,
};
use gettextrs::{gettext, ngettext};
use gtk::glib;
use std::{cell::Cell, num::NonZeroU64, rc::Rc};

/// Reads the page's controls into the stored choices.
type Update = dyn Fn(&mut PerformancePreferences, &Rows);

struct LimitRows {
    enabled: adw::SwitchRow,
    amount: adw::SpinRow,
    unit: adw::ComboRow,
}

struct Rows {
    mode: adw::ComboRow,
    restore: adw::ButtonRow,
    local: adw::ComboRow,
    remote: adw::ComboRow,
    concurrency: adw::ComboRow,
    download: LimitRows,
    upload: LimitRows,
    pause_metered: adw::SwitchRow,
    pause_battery: adw::SwitchRow,
    pause_power_saver: adw::SwitchRow,
    allow_downloads: adw::SwitchRow,
    /// Set while the page shows stored values, so handlers do not save them back.
    updating: Cell<bool>,
}

fn interval_label(seconds: u64) -> String {
    if seconds >= 60 && seconds.is_multiple_of(60) {
        let minutes = seconds / 60;
        ngettext("{count} minute", "{count} minutes", minutes as u32)
            .replace("{count}", &minutes.to_string())
    } else {
        ngettext("{count} second", "{count} seconds", seconds as u32)
            .replace("{count}", &seconds.to_string())
    }
}

fn combo(name: &str, title: &str, subtitle: &str, labels: &[String]) -> adw::ComboRow {
    let model = gtk::StringList::new(&labels.iter().map(String::as_str).collect::<Vec<_>>());
    let row = adw::ComboRow::builder()
        .title(title)
        .subtitle(subtitle)
        .model(&model)
        .build();
    row.set_widget_name(name);
    row
}

fn limit_rows(prefix: &str, title: &str, subtitle: &str, amount: &str) -> LimitRows {
    let enabled = adw::SwitchRow::builder()
        .title(title)
        .subtitle(subtitle)
        .build();
    enabled.set_widget_name(&format!("preferences-{prefix}-limit"));
    let (min, max) = RateUnit::default().range();
    let amount_row = adw::SpinRow::with_range(min as f64, max as f64, 1.0);
    amount_row.set_title(amount);
    amount_row.set_widget_name(&format!("preferences-{prefix}-limit-amount"));
    let units = RateUnit::ALL.map(|unit| unit.label().to_owned());
    let unit = combo(
        &format!("preferences-{prefix}-limit-unit"),
        &gettext("Unit"),
        "",
        &units,
    );
    LimitRows {
        enabled,
        amount: amount_row,
        unit,
    }
}

fn position<T: PartialEq>(values: &[T], value: &T) -> u32 {
    values.iter().position(|item| item == value).unwrap_or(0) as u32
}

impl Rows {
    /// Shows custom values in Custom mode and Engine defaults in Automatic mode.
    fn show(&self, stored: &PerformancePreferences) {
        self.updating.set(true);
        let custom = stored.mode == PerformanceMode::Custom;
        let effective = stored.settings();
        self.mode.set_selected(u32::from(custom));
        self.restore
            .set_sensitive(*stored != PerformancePreferences::default());
        self.local.set_selected(position(
            &LOCAL_CHECK_INTERVALS,
            &effective.local_check_interval.as_secs(),
        ));
        self.remote.set_selected(position(
            &REMOTE_CHECK_INTERVALS,
            &effective.remote_check_interval.as_secs(),
        ));
        self.concurrency.set_selected(position(
            &CONCURRENT_OPERATION_LIMITS,
            &effective.max_concurrent_operations.get(),
        ));
        for row in [&self.local, &self.remote, &self.concurrency] {
            row.set_sensitive(custom);
        }
        for (rows, limit) in [
            (&self.download, stored.download),
            (&self.upload, stored.upload),
        ] {
            let active = custom && limit.enabled;
            rows.enabled.set_active(active);
            rows.enabled.set_sensitive(custom);
            let (min, max) = limit.unit.range();
            rows.amount.set_range(min as f64, max as f64);
            rows.amount.set_value(limit.amount_or_initial() as f64);
            rows.unit
                .set_selected(position(&RateUnit::ALL, &limit.unit));
            rows.amount.set_sensitive(active);
            rows.unit.set_sensitive(active);
        }
        let pause = stored.pause_policy();
        for (row, active) in [
            (&self.pause_metered, pause.on_metered_network),
            (&self.pause_battery, pause.on_battery),
            (&self.pause_power_saver, pause.on_power_saver),
            (&self.allow_downloads, pause.allow_explicit_downloads),
        ] {
            row.set_active(active);
            row.set_sensitive(custom);
        }
        self.updating.set(false);
    }
}

/// Saves one change, applies the result to the Engine and refreshes the page.
fn change(
    rows: &Rc<Rows>,
    context: &crate::application::Context,
    toasts: &glib::WeakRef<adw::ToastOverlay>,
    update: impl FnOnce(&mut PerformancePreferences),
) {
    if rows.updating.get() {
        return;
    }
    let mut value = Preferences::load();
    update(&mut value.performance);
    let saved = value.save();
    let applied = context
        .engine
        .borrow()
        .as_ref()
        .is_none_or(|engine| engine.set_performance(value.performance.settings()).is_ok());
    if saved.is_err() || !applied {
        if let Some(toasts) = toasts.upgrade() {
            toasts.add_toast(adw::Toast::new(&gettext(if saved.is_err() {
                "Preferences could not be saved"
            } else {
                "Performance settings could not be applied"
            })));
        }
    }
    crate::services::system_conditions::refresh();
    rows.show(&Preferences::load().performance);
}

pub(super) fn build(
    context: &crate::application::Context,
    toasts: &adw::ToastOverlay,
) -> adw::PreferencesPage {
    let page = adw::PreferencesPage::new();

    let mode_group = adw::PreferencesGroup::builder()
        .title(gettext("Performance Mode"))
        .build();
    let mode = combo(
        "preferences-performance-mode",
        &gettext("Performance Mode"),
        &gettext("Automatic uses the recommended settings"),
        &[gettext("Automatic Mode"), gettext("Custom Mode")],
    );
    let restore = adw::ButtonRow::builder()
        .title(gettext("Restore Default Settings"))
        .build();
    restore.set_widget_name("preferences-performance-restore");
    mode_group.add(&mode);
    mode_group.add(&restore);
    page.add(&mode_group);

    let detection = adw::PreferencesGroup::builder()
        .title(gettext("Change Detection"))
        .description(gettext(
            "Shorter intervals find changes sooner but use more resources. Folder events and refresh requests are always handled immediately.",
        ))
        .build();
    let local = combo(
        "preferences-local-check-interval",
        &gettext("Local Check Interval"),
        &gettext("How often files and folders on this computer are checked for changes"),
        &LOCAL_CHECK_INTERVALS.map(interval_label),
    );
    let remote = combo(
        "preferences-remote-check-interval",
        &gettext("Remote Check Interval"),
        &gettext("How often the storage service is queried for remote changes"),
        &REMOTE_CHECK_INTERVALS.map(interval_label),
    );
    detection.add(&local);
    detection.add(&remote);
    page.add(&detection);

    let operations = adw::PreferencesGroup::builder()
        .title(gettext("Concurrent Operations"))
        .build();
    let concurrency = combo(
        "preferences-concurrent-operations",
        &gettext("Concurrent Operations per Account"),
        &gettext(
            "Maximum number of synchronization operations running at the same time in each account",
        ),
        &CONCURRENT_OPERATION_LIMITS.map(|value| value.to_string()),
    );
    operations.add(&concurrency);
    page.add(&operations);

    let transfers = adw::PreferencesGroup::builder()
        .title(gettext("Transfer Limits"))
        .description(gettext(
            "Limits are shared by all accounts and apply to file contents only.",
        ))
        .build();
    let download = limit_rows(
        "download",
        &gettext("Limit Download Speed"),
        &gettext("Restrict the bandwidth used to receive files from remote storage"),
        &gettext("Maximum Download Speed"),
    );
    let upload = limit_rows(
        "upload",
        &gettext("Limit Upload Speed"),
        &gettext("Restrict the bandwidth used to send files to remote storage"),
        &gettext("Maximum Upload Speed"),
    );
    for rows in [&download, &upload] {
        transfers.add(&rows.enabled);
        transfers.add(&rows.amount);
        transfers.add(&rows.unit);
    }
    page.add(&transfers);

    let conditions = adw::PreferencesGroup::builder()
        .title(gettext("Network and Power"))
        .description(gettext(
            "Synchronization resumes automatically when the condition ends. Conditions your system does not report never pause synchronization.",
        ))
        .build();
    let pause_switch = |name: &str, title: String, subtitle: String| {
        let row = adw::SwitchRow::builder()
            .title(title)
            .subtitle(subtitle)
            .build();
        row.set_widget_name(name);
        conditions.add(&row);
        row
    };
    let pause_metered = pause_switch(
        "preferences-pause-metered",
        gettext("Pause on Metered Connections"),
        gettext("Suspend automatic synchronization on networks identified as metered or limited"),
    );
    let pause_battery = pause_switch(
        "preferences-pause-battery",
        gettext("Pause on Battery Power"),
        gettext("Suspend automatic synchronization while the device is not plugged in"),
    );
    let pause_power_saver = pause_switch(
        "preferences-pause-power-saver",
        gettext("Pause in Power Saver Mode"),
        gettext("Suspend automatic synchronization while the system uses the power saver profile"),
    );
    let allow_downloads = pause_switch(
        "preferences-pause-allow-downloads",
        gettext("Allow On-Demand Downloads While Paused"),
        gettext("Download files you open explicitly during an automatic pause"),
    );
    page.add(&conditions);

    let rows = Rc::new(Rows {
        mode,
        restore,
        local,
        remote,
        concurrency,
        download,
        upload,
        pause_metered,
        pause_battery,
        pause_power_saver,
        allow_downloads,
        updating: Cell::new(false),
    });
    rows.show(&Preferences::load().performance);

    let toasts = toasts.downgrade();
    let handler = |update: Rc<Update>| {
        let weak = Rc::downgrade(&rows);
        let context = context.clone();
        let toasts = toasts.clone();
        move || {
            if let Some(rows) = weak.upgrade() {
                let update = update.clone();
                let snapshot = rows.clone();
                change(&rows, &context, &toasts, move |value| {
                    update(value, &snapshot)
                });
            }
        }
    };

    let on_mode = handler(Rc::new(|value, rows| {
        value.mode = if rows.mode.selected() == 1 {
            PerformanceMode::Custom
        } else {
            PerformanceMode::Automatic
        };
    }));
    rows.mode.connect_selected_notify(move |_| on_mode());
    let on_restore = handler(Rc::new(|value, _| *value = Default::default()));
    rows.restore.connect_activated(move |_| on_restore());
    let on_local = handler(Rc::new(|value, rows| {
        value.local_check_interval = LOCAL_CHECK_INTERVALS
            .get(rows.local.selected() as usize)
            .copied();
    }));
    rows.local.connect_selected_notify(move |_| on_local());
    let on_remote = handler(Rc::new(|value, rows| {
        value.remote_check_interval = REMOTE_CHECK_INTERVALS
            .get(rows.remote.selected() as usize)
            .copied();
    }));
    rows.remote.connect_selected_notify(move |_| on_remote());
    let on_concurrency = handler(Rc::new(|value, rows| {
        value.max_concurrent_operations = CONCURRENT_OPERATION_LIMITS
            .get(rows.concurrency.selected() as usize)
            .copied();
    }));
    rows.concurrency
        .connect_selected_notify(move |_| on_concurrency());

    type Rule = fn(&mut PerformancePreferences) -> &mut bool;
    type RuleRow = fn(&Rows) -> &adw::SwitchRow;
    let rules: [(Rule, RuleRow); 4] = [
        (
            |value| &mut value.pause.on_metered_network,
            |rows| &rows.pause_metered,
        ),
        (
            |value| &mut value.pause.on_battery,
            |rows| &rows.pause_battery,
        ),
        (
            |value| &mut value.pause.on_power_saver,
            |rows| &rows.pause_power_saver,
        ),
        (
            |value| &mut value.pause.allow_explicit_downloads,
            |rows| &rows.allow_downloads,
        ),
    ];
    for (rule, row) in rules {
        let on_rule = handler(Rc::new(move |value, rows| {
            *rule(value) = row(rows).is_active();
        }));
        row(&rows).connect_active_notify(move |_| on_rule());
    }

    type Pick = fn(&mut PerformancePreferences) -> &mut TransferLimit;
    type Shown = fn(&Rows) -> &LimitRows;
    let directions: [(Pick, Shown); 2] = [
        (|value| &mut value.download, |rows| &rows.download),
        (|value| &mut value.upload, |rows| &rows.upload),
    ];
    for (pick, shown) in directions {
        let on_enabled = handler(Rc::new(move |value, rows| {
            pick(value).enabled = shown(rows).enabled.is_active();
        }));
        shown(&rows)
            .enabled
            .connect_active_notify(move |_| on_enabled());
        let on_amount = handler(Rc::new(move |value, rows| {
            pick(value).amount = NonZeroU64::new(shown(rows).amount.value() as u64);
        }));
        shown(&rows)
            .amount
            .connect_value_notify(move |_| on_amount());
        let on_unit = handler(Rc::new(move |value, rows| {
            let limit = pick(value);
            let unit = RateUnit::ALL
                .get(shown(rows).unit.selected() as usize)
                .copied()
                .unwrap_or_default();
            // Keep the same rate when the unit changes, within the accepted range.
            let bytes = limit.amount_or_initial() * limit.unit.bytes();
            let (min, max) = unit.range();
            limit.amount = NonZeroU64::new((bytes / unit.bytes()).clamp(min, max));
            limit.unit = unit;
        }));
        shown(&rows)
            .unit
            .connect_selected_notify(move |_| on_unit());
    }
    // Row handlers hold only weak references, so the page owns the single strong
    // one; disposing the page disconnects this handler and releases the rows.
    page.connect_destroy(move |_| {
        let _ = &rows;
    });
    page
}
