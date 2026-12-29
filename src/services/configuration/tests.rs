use super::storage::read;
use super::*;
use adw::gtk::glib;
use drivesync_engine::AccountId;
fn fixture() -> Configuration {
    Configuration {
        on_demand: false,
        preferences: Default::default(),
        account_id: AccountId("fixture/account".into()),
        local_uri: "file:///tmp/with%20spaces".into(),
        local_display_path: "/tmp/with spaces".into(),
        remote_id: "opaque:/folder".into(),
        remote_path: "My Drive / Folder".into(),
        folders: Vec::new(),
    }
}
#[test]
fn completed_record_rejects_incomplete_records_wrong_accounts_and_invalid_fields() {
    let value = fixture();
    assert_eq!(
        Configuration::decode(&value.account_id, &value.encode()).unwrap(),
        value
    );
    assert!(Configuration::decode(&AccountId("other".into()), &value.encode()).is_err());
    assert!(Configuration::decode(&value.account_id, "[Setup]\nlocal-uri=file:///tmp").is_err());
    let encoded = value.encode();
    for invalid in [
        encoded.replace("version=0", "version=9"),
        encoded.replace("local-display-path=/tmp/with spaces\n", ""),
        encoded
            .split("[Synchronization]")
            .next()
            .unwrap()
            .to_owned(),
    ] {
        assert!(Configuration::decode(&value.account_id, &invalid).is_err());
    }
    for bad in [
        Configuration {
            remote_id: String::new(),
            ..value.clone()
        },
        Configuration {
            local_uri: "https://example.invalid".into(),
            ..value.clone()
        },
    ] {
        assert!(Configuration::decode(&bad.account_id, &bad.encode()).is_err());
    }
    assert!(file(&AccountId("../../escape".into()))
        .basename()
        .unwrap()
        .to_str()
        .unwrap()
        .starts_with("2e2e2f"));
}
#[test]
fn completed_records_replace_atomically_and_corruption_is_not_absence() {
    use std::os::unix::fs::PermissionsExt;
    let dir = std::env::temp_dir().join(format!(
        "drivesync-completion-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let path = dir.join("connections/account.ini");
    let file = gio::File::for_path(&path);
    let context = glib::MainContext::new();
    context
        .with_thread_default(|| {
            context.block_on(async {
                let mut value = fixture();
                assert!(read(&file, &value.account_id).await.unwrap().is_none());
                write(&file, &value).await.unwrap();
                assert_eq!(
                    read(&file, &value.account_id).await.unwrap(),
                    Some(value.clone())
                );
                value.remote_id = "new-id".into();
                write(&file, &value).await.unwrap();
                assert_eq!(
                    read(&file, &value.account_id)
                        .await
                        .unwrap()
                        .unwrap()
                        .remote_id,
                    "new-id"
                );
                assert_eq!(
                    std::fs::metadata(&path).unwrap().permissions().mode() & 0o077,
                    0
                );
                let unsupported = value.encode().replace("version=0", "version=9");
                std::fs::write(&path, &unsupported).unwrap();
                assert!(read(&file, &value.account_id).await.is_err());
                assert_eq!(std::fs::read_to_string(&path).unwrap(), unsupported);
                std::fs::write(&path, "broken").unwrap();
                assert!(read(&file, &value.account_id).await.is_err());
            })
        })
        .unwrap();
    std::fs::remove_dir_all(dir).unwrap();
}
#[test]
fn final_validation_rejects_an_absent_account_without_persisting_choices() {
    let dir = std::env::temp_dir().join(format!(
        "drivesync-validation-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let context = glib::MainContext::new();
    context
        .with_thread_default(|| {
            context.block_on(async {
                let engine = drivesync_engine::Engine::open(drivesync_engine::EngineConfig {
                    data_directory: dir.clone(),
                    application_id: "com.rtosta.ConfigurationFixture".into(),
                    google_oauth_file: None,
                })
                .await
                .unwrap();
                let target = gio::File::for_path(dir.join("completed/record.ini"));
                let mut original = fixture();
                original.local_uri = gio::File::for_path(&dir).uri().into();
                original.local_display_path = dir.to_string_lossy().into_owned();
                write(&target, &original).await.unwrap();
                let mut changed = original.clone();
                changed.remote_id = "different-folder".into();
                let result = save_checked_to(
                    &crate::client::EngineClient::in_process(engine.clone()),
                    changed,
                    &target,
                    Some("Work"),
                )
                .await;
                assert_eq!(
                    result.unwrap_err(),
                    gettext("Authorize your account before completing setup.")
                );
                assert_eq!(
                    read(&target, &original.account_id).await.unwrap(),
                    Some(original)
                );
            })
        })
        .unwrap();
    std::fs::remove_dir_all(dir).unwrap();
}
/// UI fixtures may seed already completed records without touching real accounts.
pub(crate) async fn seed(value: &Configuration) {
    write(&file(&value.account_id), value).await.unwrap();
}

#[test]
fn on_demand_is_explicitly_persisted_without_legacy_defaults() {
    let mut configuration = fixture();
    for enabled in [false, true] {
        configuration.on_demand = enabled;
        assert_eq!(
            Configuration::decode(&configuration.account_id, &configuration.encode()).unwrap(),
            configuration
        );
    }
    let without_policy = configuration
        .encode()
        .lines()
        .filter(|line| !line.starts_with("on-demand="))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(Configuration::decode(&configuration.account_id, &without_policy).is_err());
}

#[test]
fn new_and_restored_scopes_build_the_same_request() {
    let new = fixture();
    let restored = Configuration::decode(&new.account_id, &new.encode()).unwrap();
    for config in [new, restored] {
        let request = synchronization::request(&config).unwrap();
        assert_eq!(request.account_id, config.account_id);
        assert_eq!(request.on_demand, config.on_demand);
        assert_eq!(
            request.local_root,
            std::path::PathBuf::from("/tmp/with spaces")
        );
        assert_eq!(request.remote_root_id.0, config.remote_id);
    }
}

#[test]
fn account_policy_round_trips_atomically_and_invalid_values_are_rejected() {
    use drivesync_engine::{
        SynchronizationDirection as Direction, SynchronizationPreferences as Policy,
    };
    let mut value = fixture();
    assert_eq!(value.preferences, Policy::default());
    for direction in [
        Direction::Bidirectional,
        Direction::DownloadOnly,
        Direction::UploadOnly,
    ] {
        value.preferences = Policy {
            direction,
            propagate_deletions: false,
            confirm_deletions: false,
            sync_hidden_folders: true,
        };
        value.on_demand = true;
        assert_eq!(
            Configuration::decode(&value.account_id, &value.encode()).unwrap(),
            value
        );
    }
    assert!(Configuration::decode(
        &value.account_id,
        &value
            .encode()
            .replace("direction=upload", "direction=invalid")
    )
    .is_err());
    assert!(Configuration::decode(
        &value.account_id,
        &value
            .encode()
            .replace("confirm-deletions=false", "confirm-deletions=invalid")
    )
    .is_err());
    let before = value.encode().replace("sync-hidden-folders=true\n", "");
    let restored = Configuration::decode(&value.account_id, &before).unwrap();
    assert!(!restored.preferences.sync_hidden_folders);
    assert!(Configuration::decode(
        &value.account_id,
        &value
            .encode()
            .replace("sync-hidden-folders=true", "sync-hidden-folders=invalid")
    )
    .is_err());
}

#[test]
fn restored_portal_configuration_keeps_engine_path_separate_from_native_display() {
    let mut value = fixture();
    value.local_uri = "file:///run/flatpak/doc/grant/Drive".into();
    value.local_display_path = "/home/user/Drive".into();
    let restored = Configuration::decode(&value.account_id, &value.encode()).unwrap();
    assert_eq!(
        synchronization::request(&restored).unwrap().local_root,
        std::path::Path::new("/run/flatpak/doc/grant/Drive")
    );
    value.local_display_path = "/untrusted/presentation".into();
    assert_eq!(
        synchronization::request(&value).unwrap().local_root,
        std::path::Path::new("/run/flatpak/doc/grant/Drive")
    );
}

#[test]
fn a_saved_configuration_tells_whether_it_started() {
    use synchronization::start_failure;
    let failure = |kind: serde_json::Value, retryable: bool| {
        serde_json::from_value::<drivesync_engine::EngineError>(serde_json::json!({
            "kind": kind, "retryable": retryable, "message": "", "recovery_url": null,
        }))
        .unwrap()
    };
    let synchronization = |kind: &str| serde_json::json!({ "Synchronization": kind });
    // What only the user can solve is never announced as a retry.
    for kind in [
        "RootInUse",
        "LocalRootUnavailable",
        "LocalRootIdentityChanged",
        "AccountUnavailable",
    ] {
        let error = failure(synchronization(kind), false);
        assert_eq!(
            start_failure(&error),
            Start::Blocked(crate::core::error_messages::engine_error(&error)),
            "{kind}"
        );
    }
    for error in [
        failure(synchronization("InventoryUnavailable"), false),
        failure("ProviderUnavailable".into(), true),
    ] {
        assert_eq!(start_failure(&error), Start::Retrying);
    }

    // Interfaces that only know the configuration still read it from the same object.
    let configuration = fixture();
    let saved = Saved {
        configuration: configuration.clone(),
        start: Start::Blocked("cause".into()),
    };
    let encoded = serde_json::to_value(&saved).unwrap();
    assert_eq!(encoded["start"], serde_json::json!({ "Blocked": "cause" }));
    assert_eq!(
        serde_json::from_value::<Configuration>(encoded.clone()).unwrap(),
        configuration
    );
    assert_eq!(serde_json::from_value::<Saved>(encoded).unwrap(), saved);
}

fn selected(paths: &[&str]) -> Configuration {
    let mut folders = Vec::new();
    for path in paths {
        let folder = SelectedFolder::new(format!("id of {path}"), (*path).into(), &folders);
        folders.push(folder);
    }
    Configuration {
        remote_id: String::new(),
        remote_path: String::new(),
        folders,
        ..fixture()
    }
}

#[test]
fn another_remote_folder_takes_the_place_of_a_selected_one() {
    let mut folders = selected(&["My Drive / Photos", "My Drive / Docs"]).folders;
    let place = LocalFolder {
        uri: "file:///home/user/Pictures".into(),
        display_path: "/home/user/Pictures".into(),
    };
    folders[0].keep_in(place.clone());
    let (first, second) = (folders[0].id.clone(), folders[1].clone());
    let mut choose = |replaced: Option<&str>, path: &str| {
        let id = format!("id of {path}");
        SelectedFolder::choose(&mut folders, replaced, id, path.into())
    };
    assert!(!choose(None, "My Drive / Docs"));
    assert!(!choose(Some(&first), "My Drive / Docs"));
    // The same folder again changes nothing.
    assert!(choose(Some(&first), "My Drive / Photos"));
    assert!(choose(Some(&first), "My Drive / Trips / Photos"));
    assert_eq!(folders.len(), 2);
    assert_eq!(folders[0].name, "Photos");
    assert_eq!(folders[0].local, Some(place));
    assert_ne!(folders[0].id, first);
    assert_eq!(folders[1], second);
}

#[test]
fn selected_folders_have_their_own_names_and_places() {
    let value = selected(&[
        "My Drive / Photos",
        "My Drive / Trips / photos",
        "My Drive / Projects",
        "My Drive / a%b / Photos",
    ]);
    let names: Vec<_> = value.folders.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(names, ["Photos", "photos (2)", "Projects", "Photos (3)"]);
    let pairs = value.pairs();
    assert_eq!(pairs.len(), 4);
    assert_eq!(pairs[1].local_uri, "file:///tmp/with%20spaces/photos%20(2)");
    assert_eq!(pairs[1].local_display_path, "/tmp/with spaces/photos (2)");
    assert_eq!(pairs[1].remote_id, "id of My Drive / Trips / photos");
    assert!(pairs.iter().all(|pair| pair.folders.is_empty()));
    let owner = |path: &str| {
        value
            .pair_of(Some(std::path::Path::new(path)))
            .map(|pair| pair.remote_path)
    };
    let photos = Some("My Drive / Trips / photos".to_owned());
    assert_eq!(owner("photos (2)/a.jpg"), photos);
    assert_eq!(owner("/tmp/with spaces/photos (2)/a.jpg"), photos);
    assert_eq!(owner("loose.txt"), None);
    assert_eq!(value.pair_of(None), None);
    assert_eq!(fixture().pair_of(None), Some(fixture()));
}

#[test]
fn selected_folders_are_stored_where_earlier_versions_do_not_look() {
    let value = selected(&["My Drive / Photos", "My Drive / Projects"]);
    let encoded = value.encode();
    let decode = |text: &str| Configuration::decode(&value.account_id, text);
    assert_eq!(decode(&encoded).unwrap(), value);
    assert!(!fixture().encode().contains("Folder 1"));
    assert_ne!(
        super::storage::file_of(&value).uri(),
        super::storage::file_of(&fixture()).uri()
    );
    assert_eq!(
        super::storage::file_of(&fixture()).uri(),
        file(&value.account_id).uri()
    );
    for name in ["..", "a/b", "", "/etc"] {
        assert!(decode(&encoded.replace("name=Photos", &format!("name={name}"))).is_err());
    }
}

#[test]
fn a_selected_folder_can_be_kept_in_any_local_folder() {
    let path = std::path::Path::new;
    let mut value = selected(&["My Drive / Reports", "My Drive / Photos"]);
    let first = value.folders[0].id.clone();
    let documents = LocalFolder {
        uri: "file:///home/alex/Documents".into(),
        display_path: "/home/alex/Documents".into(),
    };
    value.folders[0].keep_in(documents.clone());
    // The files of the previous place must not look deleted in the new one.
    let moved = value.folders[0].id.clone();
    assert_ne!(moved, first);
    value.folders[0].keep_in(documents.clone());
    assert_eq!(value.folders[0].id, moved);

    let encoded = value.encode();
    let decode = |text: &str| Configuration::decode(&value.account_id, text);
    assert_eq!(decode(&encoded).unwrap(), value);
    assert!(decode(&encoded.replace("file:///home/alex", "https://host")).is_err());

    let pairs = value.pairs();
    assert_eq!(pairs[0].local_uri, documents.uri);
    assert_eq!(pairs[0].local_display_path, documents.display_path);
    assert_eq!(pairs[1].local_uri, "file:///tmp/with%20spaces/Photos");
    for item in ["Reports/2026/a.txt", "/home/alex/Documents/2026/a.txt"] {
        let pair = value.pair_of(Some(path(item))).unwrap();
        assert_eq!(pair.remote_path, "My Drive / Reports");
        let file = value.file_of(path(item)).unwrap();
        assert_eq!(file.uri(), "file:///home/alex/Documents/2026/a.txt");
    }
    assert_eq!(
        value.file_of(path("Photos/a.jpg")).unwrap().uri(),
        "file:///tmp/with%20spaces/Photos/a.jpg"
    );
    assert!(value.file_of(path("Documents/a.txt")).is_none());
    assert_eq!(
        fixture().file_of(path("Reports/a.txt")).unwrap().uri(),
        "file:///tmp/with%20spaces/Reports/a.txt"
    );

    assert!(value.uses_account_folder());
    let request = super::synchronization::selected_request(&value).unwrap();
    assert_eq!(request.folders[0].name, "Reports");
    assert_eq!(request.folders[0].local_root, path("/home/alex/Documents"));
    assert_eq!(
        request.folders[1].local_root,
        path("/tmp/with spaces/Photos")
    );
}

#[test]
fn selected_folders_cannot_share_a_local_folder() {
    use super::validation::check_places;
    let mut value = selected(&["My Drive / Reports", "My Drive / Photos"]);
    assert!(check_places(&value).is_ok());
    let mut place = |place: &str| {
        value.folders[0].keep_in(LocalFolder {
            uri: gio::File::for_path(place).uri().into(),
            display_path: place.into(),
        });
        check_places(&value)
    };
    for shared in [
        "/tmp/with spaces/Photos",
        "/tmp/with spaces",
        "/tmp/with spaces/Photos/inside",
    ] {
        assert!(place(shared).is_err(), "{shared}");
    }
    assert!(place("/tmp/with spaces/Photos 2").is_ok());
}
