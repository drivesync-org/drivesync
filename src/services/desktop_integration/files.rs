//! Read-only root publication, separate from the path-free Desktop1 snapshot.
use super::Shared;
use adw::gtk::gio;
use adw::{gtk::glib, prelude::*};
use drivesync_engine::AccountId;
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    rc::{Rc, Weak},
};

pub(super) const PATH: &str = "/com/rtosta/DriveSync/Files";
pub(super) const INTERFACE: &str = "com.rtosta.DriveSync.Files1";
pub(super) const XML: &str = include_str!("files.xml");
pub(super) struct RootSnapshot {
    pub(super) paths: (u64, Vec<String>),
    pub(super) states: (u64, BTreeMap<String, String>),
    pub(super) providers: (u64, BTreeMap<String, String>),
}
pub(super) type Roots = Rc<RefCell<RootSnapshot>>;

thread_local! {
    static CONFIGURED: RefCell<BTreeMap<AccountId, Vec<Place>>> = const { RefCell::new(BTreeMap::new()) };
    static LISTENER: RefCell<Weak<RefCell<Shared>>> = const { RefCell::new(Weak::new()) };
}

pub(super) fn empty() -> Roots {
    Rc::new(RefCell::new(RootSnapshot {
        paths: (1, Vec::new()),
        states: (1, BTreeMap::new()),
        providers: (1, BTreeMap::new()),
    }))
}

/// A folder that an account synchronizes.
#[derive(Clone, PartialEq)]
pub(super) struct Place {
    /// Name of the selected folder, with which the Engine starts the paths of its items. An
    /// account with a single folder has none.
    name: Option<String>,
    path: String,
}

impl Place {
    /// How the Engine names an item, given its native path.
    pub(super) fn item(&self, path: &Path) -> Option<PathBuf> {
        let inside = path.strip_prefix(&self.path).ok()?;
        match &self.name {
            None => (!inside.as_os_str().is_empty()).then(|| inside.to_owned()),
            Some(name) if inside.as_os_str().is_empty() => Some(name.into()),
            Some(name) => Some(Path::new(name).join(inside)),
        }
    }

    /// Native path of an item, given as the Engine names it.
    pub(super) fn native(&self, item: &Path) -> Option<PathBuf> {
        let inside = match &self.name {
            Some(name) => item.strip_prefix(name).ok()?,
            None => item,
        };
        let plain = |part| matches!(part, std::path::Component::Normal(_));
        if !inside.components().all(plain) {
            return None;
        }
        crate::services::local_folder::validated_native_path(&Path::new(&self.path).join(inside))
    }
}

/// A synchronized folder, as file managers see it.
struct Root {
    path: String,
    state: &'static str,
    /// Absent until the metadata of the account arrives.
    provider: Option<String>,
}

/// Called on the application main context after a saved configuration is restored or changed.
/// An account has the folder at `path`, or selected `folders` with their names, or nothing.
pub(crate) fn configured(id: &AccountId, path: Option<&Path>, folders: &[(String, PathBuf)]) {
    let place = |name: Option<&String>, path: &Path| {
        let path = crate::services::local_folder::validated_native_path(path)?;
        Some(Place {
            name: name.cloned(),
            path: path.to_str()?.to_owned(),
        })
    };
    let single = path.and_then(|path| place(None, path));
    let selected = folders
        .iter()
        .filter_map(|(name, path)| place(Some(name), path));
    let places: Vec<_> = single.into_iter().chain(selected).collect();
    CONFIGURED.with(|roots| {
        let mut roots = roots.borrow_mut();
        if places.is_empty() {
            roots.remove(id);
        } else {
            roots.insert(id.clone(), places);
        }
    });
    LISTENER.with(|listener| {
        if let Some(shared) = listener.borrow().upgrade() {
            shared.borrow_mut().publish_roots();
        }
    });
}

pub(super) fn attach(shared: &Rc<RefCell<Shared>>) {
    LISTENER.with(|listener| *listener.borrow_mut() = Rc::downgrade(shared));
    shared.borrow_mut().publish_roots();
}

fn replace(roots: &Roots, paths: Vec<String>) -> Option<glib::Variant> {
    let mut snapshot = roots.borrow_mut();
    let current = &mut snapshot.paths;
    if current.1 == paths {
        return None;
    }
    current.0 = current.0.saturating_add(1);
    current.1 = paths;
    Some(current.to_variant())
}

impl Shared {
    pub(super) fn publish_roots(&self) {
        if self.stopped {
            return;
        }
        let published = self.published();
        let paths = published
            .iter()
            .map(|root| root.path.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let mut states = BTreeMap::<String, String>::new();
        for root in &published {
            states
                .entry(root.path.clone())
                .and_modify(|old| {
                    if state_priority(root.state) > state_priority(old) {
                        *old = root.state.into();
                    }
                })
                .or_insert_with(|| root.state.into());
        }
        let changed = {
            let mut roots = self.roots.borrow_mut();
            if roots.states.1 == states {
                None
            } else {
                roots.states.0 = roots.states.0.saturating_add(1);
                roots.states.1 = states;
                Some(roots.states.to_variant())
            }
        };
        if let (Some(parameters), Some(dbus)) = (changed, &self.dbus) {
            dbus.emit_root_states(&parameters);
        }
        self.publish_providers(&published);
        if let Some(parameters) = replace(&self.roots, paths) {
            // Consumers discard file details on a root change and query visible items again.
            super::file_states::reset();
            if let Some(dbus) = &self.dbus {
                dbus.emit_roots(&parameters);
            }
        }
    }
}

impl Shared {
    /// Synchronized folders of the known accounts, or none while sharing is disabled.
    fn published(&self) -> Vec<Root> {
        if !self.details_shared {
            return Vec::new();
        }
        CONFIGURED.with(|configured| {
            let mut published = Vec::new();
            for (id, places) in configured.borrow().iter() {
                let Some(account) = self.view.accounts.get(id) else {
                    continue;
                };
                let provider = self.metadata.get(id).map(|meta| meta.provider.clone());
                let views = if places.iter().all(|place| place.name.is_none()) {
                    Vec::new()
                } else {
                    super::file_states::folder_views(id)
                };
                for Place { name, path } in places {
                    // A folder without a view of its own answers for the whole account.
                    let view = views
                        .iter()
                        .find(|(folder, _)| Some(folder) == name.as_ref())
                        .map_or(account, |(_, view)| view);
                    published.push(Root {
                        path: path.clone(),
                        state: if self.folder_status {
                            root_state(view)
                        } else {
                            HIDDEN
                        },
                        provider: provider.clone(),
                    });
                }
            }
            published
        })
    }

    fn publish_providers(&self, published: &[Root]) {
        let providers = if self.service_logos {
            providers(
                published
                    .iter()
                    .map(|root| (root.path.as_str(), root.provider.as_deref())),
            )
        } else {
            BTreeMap::new()
        };
        let parameters = {
            let mut roots = self.roots.borrow_mut();
            if roots.providers.1 == providers {
                return;
            }
            roots.providers.0 = roots.providers.0.saturating_add(1);
            roots.providers.1 = providers;
            roots.providers.to_variant()
        };
        if let Some(dbus) = &self.dbus {
            dbus.emit_root_providers(&parameters);
        }
    }
}

/// Provider of each root. The value is empty while it is unknown and for a folder shared by
/// accounts of different providers, so consumers keep what they already show.
fn providers<'a>(
    roots: impl Iterator<Item = (&'a str, Option<&'a str>)>,
) -> BTreeMap<String, String> {
    let mut providers = BTreeMap::<String, String>::new();
    for (path, provider) in roots {
        let provider = provider.unwrap_or_default();
        providers
            .entry(path.to_owned())
            .and_modify(|known| {
                if known != provider {
                    known.clear();
                }
            })
            .or_insert_with(|| provider.to_owned());
    }
    providers
}

/// Tells file managers that the user wants no state on the folder.
const HIDDEN: &str = "hidden";

fn root_state(view: &drivesync_engine::sync_view::AccountView) -> &'static str {
    use crate::services::sync_health::{self, SyncHealth};
    match sync_health::account(view) {
        SyncHealth::NeedsAttention | SyncHealth::Stalled => "attention",
        SyncHealth::Pending => "pending",
        SyncHealth::Healthy | SyncHealth::Checking
            if view.actions().iter().any(|action| {
                action.state == drivesync_engine::sync_view::ActivityState::Running
                    && matches!(
                        action.kind.key(),
                        "sync.download"
                            | "sync.upload"
                            | "sync.create-folder"
                            | "sync.move"
                            | "sync.rename"
                            | "sync.trash"
                            | "sync.project-shortcut"
                    )
            }) =>
        {
            "syncing"
        }
        SyncHealth::Healthy => "synced",
        _ => "checking",
    }
}

fn state_priority(state: &str) -> u8 {
    match state {
        "attention" => 4,
        "pending" => 3,
        "checking" => 2,
        "syncing" => 1,
        _ => 0,
    }
}

pub(super) fn open_root(
    parameters: &glib::Variant,
    roots: &Roots,
    invocation: gio::DBusMethodInvocation,
) {
    let Some((path, action)) = parameters.get::<(String, String)>() else {
        invocation.return_dbus_error(
            "org.freedesktop.DBus.Error.InvalidArgs",
            "Expected root and action",
        );
        return;
    };
    let id = CONFIGURED.with(|configured| {
        configured
            .borrow()
            .iter()
            .find(|(_, places)| places.iter().any(|place| place.path == path))
            .map(|(id, _)| id.clone())
    });
    if !file_details_shared()
        || !roots.borrow().paths.1.contains(&path)
        || !matches!(action.as_str(), "open" | "problems")
        || id.is_none()
    {
        invocation.return_dbus_error(
            "org.freedesktop.DBus.Error.InvalidArgs",
            "Unknown root or action",
        );
        return;
    }
    let Some(app) = gio::Application::default().filter(|app| app.has_action("files-root")) else {
        invocation.return_dbus_error("com.rtosta.DriveSync.Unavailable", "Window unavailable");
        return;
    };
    app.activate_action("files-root", Some(&(id.unwrap().0, action).to_variant()));
    app.activate();
    invocation.return_value(Some(&().to_variant()));
}

/// The folders that an account synchronizes.
pub(super) fn places(id: &AccountId) -> Vec<Place> {
    CONFIGURED.with(|roots| roots.borrow().get(id).cloned().unwrap_or_default())
}

/// Whether a path is a synchronized folder or lies inside one.
pub(super) fn within_configured_root(path: &str) -> bool {
    CONFIGURED.with(|roots| {
        let roots = roots.borrow();
        let mut places = roots.values().flatten();
        places.any(|place| Path::new(path).starts_with(&place.path))
    })
}

/// Whether per-file details may currently be served.
pub(super) fn file_details_shared() -> bool {
    LISTENER.with(|listener| {
        listener.borrow().upgrade().is_some_and(|shared| {
            let shared = shared.borrow();
            shared.details_shared && !shared.stopped
        })
    })
}

/// Emits a per-file change signal while the service owns its name.
pub(super) fn emit_file_states(parameters: &glib::Variant) {
    LISTENER.with(|listener| {
        if let Some(shared) = listener.borrow().upgrade() {
            if let Some(dbus) = &shared.borrow().dbus {
                dbus.emit_file_states(parameters);
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn configured_roots_reject_sandbox_and_invalid_paths() {
        let id = AccountId("files-path-test".into());
        configured(&id, Some(Path::new("/home/user/Drive")), &[]);
        assert_eq!(places(&id)[0].path, "/home/user/Drive");
        for invalid in [
            "/run/flatpak/doc/grant/Drive",
            "relative",
            "/tmp/../outside",
        ] {
            configured(&id, Some(Path::new(invalid)), &[]);
            assert!(CONFIGURED.with(|roots| !roots.borrow().contains_key(&id)));
        }
    }

    #[test]
    fn items_are_named_as_the_engine_does_and_cannot_escape() {
        let place = |name: Option<&str>, path: &str| Place {
            name: name.map(str::to_owned),
            path: path.into(),
        };
        let single = place(None, "/home/user/Drive");
        let selected = place(Some("Reports"), "/home/user/Documents");
        for (place, item, path) in [
            (&single, "nested/a.txt", "/home/user/Drive/nested/a.txt"),
            (&selected, "Reports/a.txt", "/home/user/Documents/a.txt"),
            (&selected, "Reports", "/home/user/Documents"),
        ] {
            assert_eq!(place.item(Path::new(path)), Some(item.into()));
            assert_eq!(place.native(Path::new(item)), Some(path.into()));
        }
        assert_eq!(single.item(Path::new("/home/user/Drive")), None);
        assert_eq!(selected.item(Path::new("/home/user/Reports/a")), None);
        for item in [
            "/etc/passwd",
            "../outside",
            "Reports/../../outside",
            "Other/a",
        ] {
            assert_eq!(selected.native(Path::new(item)), None);
        }
        assert_eq!(single.native(Path::new("nested/../../outside")), None);
        let portal = place(None, "/run/flatpak/doc/grant/Drive");
        assert_eq!(portal.native(Path::new("file")), None);
    }

    #[test]
    fn unknown_or_ambiguous_providers_are_published_empty() {
        let published = providers(
            [
                ("/home/user/Drive", Some("google")),
                ("/home/user/Dropbox", Some("dropbox")),
                ("/home/user/Starting", None),
                ("/home/user/Shared", Some("google")),
                ("/home/user/Shared", Some("dropbox")),
                ("/home/user/Shared", Some("google")),
            ]
            .into_iter(),
        );
        let expected = [
            ("/home/user/Drive", "google"),
            ("/home/user/Dropbox", "dropbox"),
            ("/home/user/Shared", ""),
            ("/home/user/Starting", ""),
        ];
        assert_eq!(
            published,
            expected
                .map(|(path, provider)| (path.to_owned(), provider.to_owned()))
                .into()
        );
    }

    #[test]
    fn revisions_change_only_with_root_set() {
        let roots = empty();
        assert!(replace(&roots, Vec::new()).is_none());
        let paths = vec!["/tmp/Drive".to_owned()];
        let value = replace(&roots, paths.clone()).unwrap();
        assert_eq!(value.get::<(u64, Vec<String>)>(), Some((2, paths.clone())));
        assert!(replace(&roots, paths).is_none());
        assert_eq!(
            replace(&roots, Vec::new())
                .unwrap()
                .get::<(u64, Vec<String>)>(),
            Some((3, Vec::new()))
        );
    }
}
