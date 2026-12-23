use super::*;

fn overview(status: ActivityStatus) -> Overview {
    Overview {
        remote: ActivityData {
            count: Some(Count {
                unit: Unit::ItemsCollected,
                value: 4567,
            }),
            status,
            partial: false,
        },
        synchronized: Synchronized {
            count: Some((3411, 4567)),
            partial: false,
            status,
            blocked: false,
        },
        initial: None,
    }
}

#[test]
fn synchronized_detail_reads_as_done_of_total() {
    let text = synchronized_detail(Synchronized {
        count: Some((3, 5)),
        partial: false,
        status: ActivityStatus::Running,
        blocked: false,
    });
    assert!(text.contains('3') && text.contains('5'), "{text}");
    let done = synchronized_detail(Synchronized {
        count: Some((5, 5)),
        partial: false,
        status: ActivityStatus::Idle,
        blocked: false,
    });
    assert!(
        done.starts_with("All up to date") && done.contains('5'),
        "{done}"
    );
    // Still running at N of N: the Engine has not confirmed completion yet.
    let running = synchronized_detail(Synchronized {
        count: Some((5, 5)),
        partial: false,
        status: ActivityStatus::Running,
        blocked: false,
    });
    assert!(!running.starts_with("All up to date"), "{running}");
    assert_eq!(
        synchronized_detail(Synchronized::default()),
        gettext("Waiting for the first check")
    );
    assert_eq!(
        synchronized_detail(Synchronized {
            blocked: true,
            ..Default::default()
        }),
        gettext("Waiting for the items that need attention")
    );
    assert_eq!(
        detail(ActivityData::default(), false),
        gettext("Waiting for the first check")
    );
    assert_eq!(
        detail(ActivityData::default(), true),
        gettext("Waiting for the items that need attention")
    );
}

#[test]
#[ignore = "Requires isolated GTK display"]
fn activities_rows_remain_allocated_across_states() {
    adw::init().unwrap();
    crate::core::i18n::init();
    if let Ok(dir) = std::env::var("DRIVESYNC_PREVIEW_LOCALEDIR") {
        gettextrs::bindtextdomain("drivesync", dir).unwrap();
    }
    let group = SyncActivitiesGroup::new();
    let rows = [&group.remote, &group.synchronized];
    for row in rows {
        assert_eq!(
            row.image.icon_name().as_deref(),
            Some("emoji-recent-symbolic")
        );
    }
    let window = gtk::Window::builder()
        .child(&group.widget)
        .default_width(620)
        .build();
    window.present();
    let settle = || {
        let end = std::time::Instant::now() + std::time::Duration::from_millis(150);
        while std::time::Instant::now() < end {
            while gtk::glib::MainContext::default().iteration(false) {}
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    };
    settle();
    let theme = gtk::IconTheme::for_display(&gtk::gdk::Display::default().unwrap());
    for icon in [
        "weather-overcast-symbolic",
        "emoji-recent-symbolic",
        "object-select-symbolic",
        "dialog-warning-symbolic",
    ] {
        assert!(theme.has_icon(icon), "{icon}");
    }
    let mut heights = None;
    for state in [
        ActivityStatus::Unknown,
        ActivityStatus::Running,
        ActivityStatus::Idle,
        ActivityStatus::Interrupted,
    ] {
        group.update(&overview(state));
        settle();
        let actual: Vec<_> = rows
            .iter()
            .map(|r| (r.row.height(), r.indicator.width(), r.indicator.height()))
            .collect();
        assert!(actual
            .iter()
            .all(|(height, width, indicator_height)| *height > 0
                && *width > 0
                && *indicator_height > 0));
        if let Some(expected) = &heights {
            assert_eq!(expected, &actual);
        } else {
            heights = Some(actual);
        }
        for row in rows {
            assert!(row.row.is_mapped());
            assert_eq!(row.spinner.is_spinning(), state == ActivityStatus::Running);
        }
    }
    assert!(group.remote.row.subtitle().unwrap().contains("4"));
    assert!(group.synchronized.row.subtitle().unwrap().contains("3"));
    for scheme in [adw::ColorScheme::ForceLight, adw::ColorScheme::ForceDark] {
        adw::StyleManager::default().set_color_scheme(scheme);
        settle();
        assert!(rows.iter().all(|row| row.row.is_mapped()));
        if let Ok(dir) = std::env::var("DRIVESYNC_GUI_CAPTURES") {
            let snapshot = gtk::Snapshot::new();
            gtk::WidgetPaintable::new(Some(&window)).snapshot(
                &snapshot,
                window.width() as f64,
                window.height() as f64,
            );
            window
                .renderer()
                .unwrap()
                .render_texture(snapshot.to_node().unwrap(), None)
                .save_to_png(format!("{dir}/sync-activities-{scheme:?}.png"))
                .unwrap();
        }
    }
    window.close();
}
