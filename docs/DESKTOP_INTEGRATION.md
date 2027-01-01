# Public D-Bus API and desktop integration

This document specifies the status interfaces for **third-party applications and
extensions**. Start with the [D-Bus API](DBUS_API.md) for an overview of every interface,
including the full `Engine1` client interface. No access to DriveSync's database, account storage or
internal Rust crates is required. Desktop1 provides read-only synchronization
snapshots; Indicator1 provides the Shell presentation; Transfers1 provides file transfers;
Files1 provides shared roots, file states and account navigation actions.
These status interfaces expose no provider credentials. Their only synchronization control
is the cancellation of a download that the user requested.

Start with [Bus contract](#bus-contract), then [Snapshot model](#snapshot-model)
for status consumers, [Indicator1](#shell-indicator-presentation) for the Shell, [Transfers1](#transfers) for transfer progress, or [Files1](#files1-managed-synchronization-roots) for file-manager
consumers. [Privacy](#privacy), [Publication and lifecycle](#publication-and-lifecycle)
and [Inspecting the interface](#inspecting-the-interface) apply to external clients.

DriveSync publishes a read-only, versioned view of its synchronization state on the
user session bus. The API lets desktop components such as a GNOME Shell extension show
whether accounts are synchronized, what is currently happening and whether attention is
needed without linking to DriveSync's Rust crates or reading its files.

The adapter is an application-layer consumer of the [public synchronization views](SYNCHRONIZATION_API.md).
It subscribes once to `Engine::subscribe_synchronization_view()`, projects the latest
immutable sample and publishes semantic changes. It does not start workers, request audits,
query providers or read Inventory.

For file opening and installed-desktop acceptance, read [file activation](FILE_ACTIVATION.md).

## Extension availability

Installation, activation and permission to share synchronization details are independent.
The sharing switch controls publication privacy; it does not establish whether a consumer
is installed, enabled or connected. DriveSync works without desktop extensions.

When accessible with existing session permissions, preferences query GNOME Shell's
[GetExtensionInfo API](https://github.com/GNOME/gnome-shell/blob/main/data/dbus-interfaces/org.gnome.Shell.Extensions.xml)
for the DriveSync UUID. Only reported stable states are presented. Queries do not start
Shell, enable extensions or request additional Flatpak permissions. A denied request,
missing service, malformed reply or transitional state means unverified, not absent.
Observations refresh while the preferences row is visible and are not persisted.
GSettings enabled lists and filesystem paths are not used as proof of live activation.

The [Nautilus extension API](https://gnome.pages.gitlab.gnome.org/nautilus/) provides
in-process extension interfaces, not an external installed/active status query.
DriveSync therefore presents Nautilus installation and activation as unverified.
Neither a running file manager nor access to DriveSync's public D-Bus service proves
that its extension is loaded. Other desktops retain the same independent operation.

## Bus contract

| Item | Value |
| --- | --- |
| Production bus name | `com.rtosta.DriveSync.Desktop` |
| Devel bus name | `com.rtosta.DriveSync.Devel.Desktop` |
| Object path | `/com/rtosta/DriveSync/Desktop` |
| Interface | `com.rtosta.DriveSync.Desktop1` |
| API version | `0` |
| Transport | User session bus only |

The bus name is the native application identity plus `.Desktop`. The object path and
interface are shared by both profiles. The interfaces are published by the background
synchronization service (`drivesync --service`), which owns the application identity and keeps
running after the window closes when the user allows it; see
[GUI architecture](GUI_ARCHITECTURE.md#processes). The `.Desktop` name has no D-Bus activation
file of its own, and login autostart is configured independently. Consumers see the interfaces
only while the service is running.

The Desktop1 interface exposes two standard read-only properties. It defines no methods and no
private signals. `org.freedesktop.DBus.Properties` and
`org.freedesktop.DBus.Introspectable` are provided by GDBus.

The executable embeds the canonical [Desktop1, Indicator1 and Transfers1 XML](../src/services/desktop_integration/interface.xml). [Files1 XML](../src/services/desktop_integration/files.xml) defines the separate file-manager interface. Consult these definitions for exact wire signatures; the semantics below are part of the consumer contract.

`ApiVersion` is the unsigned integer `0`. A consumer must check it before interpreting
`Snapshot`. A future incompatible value model must use a new interface version.

`Snapshot` is a dictionary of string keys to variants. Every publication is complete; a
consumer replaces its previous snapshot instead of merging fields. Missing optional keys
mean "not available or not shared", never zero or false unless the field itself says so.

## Shell indicator presentation

`com.rtosta.DriveSync.Indicator1` shares the object path and exposes read-only
`ApiVersion` and `Presentation` properties. `Presentation` contains only
`revision`, `home_card`, `account_cards` and `panel_icon`. Cards use the same format
as Desktop1. `panel_icon` names the bundled symbolic cloud icon for the Home status.
The producer emits `PropertiesChanged` for this interface only when either card
presentation changes; action and progress changes alone do not trigger it. Consumers
subscribe to this interface rather than the detailed Desktop1 snapshot.

## Transfers

`com.rtosta.DriveSync.Transfers1` shares the object path. `Transfers` lists every upload and
download in progress, in all accounts, followed by the most recent results. Signals are
limited to one every 250 ms, and the last change is always sent.

| Key | Type | Meaning |
| --- | --- | --- |
| `id` | `s` | Opaque identity of this attempt, accepted by `Cancel`. |
| `item` | `s` | Opaque identity of the file, the same in every attempt. |
| `direction` | `s` | `download` or `upload`. |
| `state` | `s` | `running`, `waiting`, `retrying`, `done` or `failed`. |
| `file_name` | `s` | Only while the user shares synchronization details. |
| `requested` | `b` | The user asked for this file. Otherwise it is automatic synchronization. |
| `cancellable` | `b` | Whether `Cancel` can stop it. |
| `completed`, `total` | `t` | Bytes of the current attempt. Absent before the transfer starts and in results. |
| `bytes_per_second` | `t` | Current speed, when measured. |
| `message` | `s` | Translated reason of a failed download the user requested, when known. Never names an item. |

`retrying` is a requested download whose last attempt was interrupted, as by a lost
connection. DriveSync repeats it by itself, so it is not a failure. The entry has no
`completed` or `total`, can be cancelled, and gives way to the next attempt.

`done` and `failed` entries stay for at least ten seconds, until the next publication. A
transfer that leaves the list without a result was cancelled, or its file changed and
DriveSync will plan it again.

`Cancel` stops a file that is being downloaded, or waits to be, because the user opened it. The file stays
available on demand, and opening it again starts a new download. A file that automatic
synchronization brings down is not cancellable: DriveSync would only download it again.
A cancellation that arrives while the content is being put in place loses to it.

## Deletions

`com.rtosta.DriveSync.Deletions1` shares the object path. `Reviews` lists the deletions that
wait for the user, as one review for each account and destination.

| Key | Type | Meaning |
| --- | --- | --- |
| `id` | `s` | Opaque identity, accepted by `Answer`. |
| `target` | `s` | `remote`: files removed here go to the cloud trash. `computer`: files removed in the cloud go to the local trash. |
| `provider_name` | `s` | Name of the cloud service. |
| `count` | `u` | How many items the review covers. |
| `items` | `a(sb)` | Name and whether it is a folder, for at most 20 items. Only while the user shares synchronization details. |
| `account_name` | `s` | Email or display name. Only while the user shares synchronization details. |

An answer covers exactly the items of its review. When they change, the review gets another
`id` and an answer to the old one is not accepted. Silence is never an answer: a review waits
until the user decides, here or in the DriveSync window. Offer to move files to the trash only
when the user can see all of them, that is, when `items` has `count` entries.

## Surfaces that replace notifications

A surface calls `Present(true)` on `Transfers1` or `Deletions1` once it is ready to show what
that interface publishes, and `Present(false)` when it stops. Leaving the bus also withdraws
it. While at least one surface is declared and **Avoid Repeated Notifications** is on, which
is the default, the service does not notify:

- the start and the end of a download the user requested, when it is listed in `Transfers`
  within three seconds;
- its failure, when it is listed as `failed`; the reason is then published as `message`;
- deletions waiting for the user. A notification already shown is withdrawn, and a new one
  is sent if the surface leaves while they still wait.

Everything else is still notified: files that could not be opened, conflicts,
synchronization errors and running in the background. A surface that does not call `Present`,
such as an older extension, changes nothing.

## Snapshot model

### Top level

| Key | Type | Meaning |
| --- | --- | --- |
| `revision` | `t` | Monotonic publication revision for this process lifetime. Increases only when semantic content changes. |
| `updated_at_ms` | `t` | Publication time in milliseconds since the Unix epoch. |
| `state` | `s` | Engine-wide summary classification, displayed on Home. |
| `health` | `s` | Engine-wide functional health. |
| `progress` | `s` | Engine-wide progress coverage. |
| `pause_reason` | `s` | Optional. Present only while automatic synchronization is paused: `metered-network`, `battery` or `power-saver`. |
| `accounts` | `aa{sv}` | Every account known to the Engine, ordered by opaque account ID. |
| `active_accounts` | `u` | Engine counter: accounts with a started lifecycle (starting, active or stopping). |
| `working_accounts` | `u` | Engine counter: active accounts currently working. |
| `waiting_accounts` | `u` | Engine counter: active accounts currently waiting. |
| `attention_accounts` | `u` | Engine counter: accounts needing attention or unavailable. |
| `conflict_count` | `u` | Engine-wide conflict count. |
| `details_shared` | `b` | Whether item names and account labels are currently included. |
| `featured` | `a{sv}` | Optional Engine-selected action for the whole Engine. |
| `home_card` | `a{sv}` | Global Home card as displayed by DriveSync. See [Cards](#cards). |
| `account_cards` | `aa{sv}` | One Home account card per entry of `accounts`, in the same order. See [Cards](#cards). |

The counters and `featured` are copied from the Engine. The adapter does not add, subtract
or reclassify accounts.

### Account

| Key | Type | Meaning |
| --- | --- | --- |
| `id` | `s` | Opaque random account identifier. It is not an email address or provider user ID. |
| `label` | `s` | Optional local display name. Present only when details are shared. |
| `provider` | `s` | Optional provider kind such as `google`. Not a user identity. |
| `configured` | `b` | Whether the account currently has a configured synchronization root. |
| `state` | `s` | Account summary classification, displayed on Home and the account page. |
| `health` | `s` | Account functional health. |
| `convergence` | `s` | Engine convergence classification. |
| `pause_reason` | `s` | Optional automatic pause reason, with the same values as the top level. |
| `featured` | `a{sv}` | Optional Engine-selected action for this account. |
| `actions` | `aa{sv}` | Current actions published by this account. |
| `attention` | `a{sv}` | Account attention counters and flags. |

An account without a configured root and without a started lifecycle is reported as
`unconfigured`. A disconnected or unavailable account keeps its Engine summary, typically
`unavailable`. The account remains in `accounts` while the Engine knows it, even when it
has no running scope.

### Cards

`home_card` and `account_cards` are the presentation DriveSync itself renders on Home.
They are produced by the same code as the application's cards, so consumers that render
them unchanged follow future text, icon and classification changes without updates.
Consumers must not derive card text, icons or precedence from the status keys above.

Every card dictionary contains:

| Key | Type | Meaning |
| --- | --- | --- |
| `title` | `s` | Status title, translated to DriveSync's language. |
| `description` | `s` | Status explanation, translated to DriveSync's language. |
| `icon` | `s` | Themed symbolic icon name, for example `object-select-symbolic`. |
| `tone` | `s` | Visual emphasis: `neutral`, `success` or `warning`. Unknown values render as `neutral`. |

Each `account_cards` entry adds:

| Key | Type | Meaning |
| --- | --- | --- |
| `id` | `s` | Opaque account identifier, equal to the matching `accounts` entry. |
| `name` | `s` | Local display name when details are shared; otherwise a translated generic name such as `Account 1`. |
| `provider_name` | `s` | Optional registered provider name such as `Google Drive`. Absent until local metadata is known. |

The global card reports an automatic pause only when no account needs attention.
Account cards report functional health; pause is shown on the global card only.

### Action

| Key | Type | Meaning |
| --- | --- | --- |
| `id` | `s` | Opaque process-local action identity derived from `ActivityKey`. |
| `kind` | `s` | Action kind key, for example `sync.download`. |
| `direction` | `s` | Optional `to-local` or `to-remote`. |
| `file_name` | `s` | Optional single file-name component. Present only when details are shared. |
| `state` | `s` | `running`, `waiting`, or a terminal outcome. |
| `current_step` | `a{sv}` | Optional deepest current step selected by the Engine. |
| `progress` | `a{sv}` | Action progress. It is often indeterminate even when a step is measurable. |

Action identities are not stable across DriveSync restarts. A consumer must treat them as
opaque strings and match them only within one snapshot stream.

### Step

| Key | Type | Meaning |
| --- | --- | --- |
| `id` | `s` | Opaque action identity plus the phase transition. |
| `kind` | `s` | Step kind key, for example `step.transfer`. |
| `state` | `s` | `running`, `waiting`, or a terminal outcome. |
| `progress` | `a{sv}` | Step progress. Transfer steps can include a measured rate. |

`current_step` is the Engine's deepest current stage. Sibling steps remain visible through
the Engine's own `steps` collection only in the Rust view; this version publishes the
selected current step and the action progress.

### Progress

| Key | Type | Meaning |
| --- | --- | --- |
| `kind` | `s` | Coverage: `unavailable`, `indeterminate`, `partial` or `determined`. |
| `unit` | `s` | Optional Engine unit key. |
| `completed` | `t` | Optional processed quantity in `unit`. |
| `total` | `t` | Optional total quantity in `unit`. |
| `bytes_per_second` | `t` | Optional measured transfer rate for the current step. |

The adapter publishes the Engine's primary quantity and coverage. It never invents a
percentage, combines different units or converts a partial measurement into a total.

### Attention

| Key | Type | Meaning |
| --- | --- | --- |
| `conflicts` | `u` | Conflict count. |
| `failures` | `u` | Failure count. |
| `pending` | `u` | Pending item count. |
| `intervention` | `b` | Whether the Engine requires user intervention. |
| `unconfirmed_effects` | `b` | Whether an effect could not be confirmed. |
| `stalled` | `b` | Whether the verification stopped without an error and did not finish. |

## Stable value names

Consumers must ignore unknown values instead of failing. New Engine variants can appear
in a future release without changing the interface version.

### Summary and account state

| Engine classification | External value |
| --- | --- |
| `NotStarted` | `unconfigured` |
| `Starting` | `initializing` |
| `Synchronizing` | `syncing` |
| `Checking` | `checking` |
| `Waiting` | `waiting` |
| `Paused` | `paused` |
| `NeedsAttention` | `attention` |
| `Synchronized` | `synced` |
| `Unverified` | `unverified` |
| `Stopping` | `stopped` |
| `Stopped` | `stopped` |
| `Unavailable` | `unavailable` |

`paused` means an automatic pause requested by the user's network and power preferences.
It is not a problem: functional health is unchanged, running effects finish, and reported
problems keep precedence as `attention`. Consumers should present `pause_reason` when present.

### Functional health

`health` is `healthy`, `checking`, `pending`, or `needs-attention`. `checking` indicates an initializing session or verification without a successful audit yet, with no reported problem requiring intervention. Functional health tracks audit evidence and reported problems during routine activity. The dashboard displays the operational summary from `state`. Older producers may omit this additive field; consumers must treat missing or unknown values as unavailable, not as healthy or failed. Audit evidence remains private.

### Convergence

| Engine convergence | External value |
| --- | --- |
| `Unverified` | `unverified` |
| `Checking` | `checking` |
| `Confirmed` | `confirmed` |
| `Stale` | `stale` |
| `Pending` | `pending` |
| `CannotConfirm` | `cannot-confirm` |

### Activity state

| Engine activity state | External value |
| --- | --- |
| `Running` | `running` |
| `Waiting(_)` | `waiting` |
| `Finished(Completed)` | `completed` |
| `Finished(Confirmed)` | `confirmed` |
| `Finished(Failed)` | `failed` |
| `Finished(Skipped)` | `skipped` |
| `Finished(Interrupted)` | `interrupted` |
| `Finished(Unconfirmed)` | `unconfirmed` |
| `Finished(Inconclusive)` | `inconclusive` |

The specific wait reason is intentionally not published in version 0.

### Progress coverage

| Engine coverage | External value |
| --- | --- |
| `Unavailable` | `unavailable` |
| `Indeterminate` | `indeterminate` |
| `Partial` | `partial` |
| `Determined` | `determined` |

### Units

The adapter maps every current `Unit` variant to a distinct key: `bytes`, `bytes-read`,
`bytes-received`, `bytes-written`, `bytes-submitted`, `bytes-submitted-this-attempt`,
`bytes-confirmed`, `bytes-hashed`, `requests`, `pages`, `items`, `ancestors`,
`recovery-records`, `records`, `files`, `observations`, `entries-visited`,
`entries-completed`, `directories`, `snapshot-items`, `checksums-reused`,
`items-compared`, `pages-received`, `pages-requested`, `items-collected`,
`directories-pending`, `changes`, `items-checked`, `queries`, `analyses` and
`plan-operations`.

### Action and step kinds

Action kinds currently include `sync.prepare`, `sync.check-local`, `sync.check-remote`,
`sync.analyze`, `sync.download`, `sync.upload`, `sync.create-folder`, `sync.move`,
`sync.rename`, `sync.trash`, `sync.project-shortcut`, `sync.update-information`,
`sync.verify`, `sync.recover`, `sync.record-conflict`, `sync.read-information` and
`sync.materialize`.

Step kinds currently include `step.prepare`, `step.read-information`, `step.read-local`,
`step.read-remote`, `step.read-changes`, `step.check-access`, `step.check-identity`,
`step.check-destination`, `step.check-preconditions`, `step.analyze`,
`step.prepare-transfer`, `step.transfer`, `step.hash`, `step.verify-integrity`,
`step.dispatch`, `step.update-status`, `step.request-observation`, `step.apply`,
`step.publish`, `step.persist`, `step.confirm`, `step.check-prior-effect`, `step.recover`,
`step.resolve-parents`, `step.await-confirmation`, `step.await-resource`, `step.compare`,
`step.deliver` and `step.roll-back`.

These keys are not translated. Presentation text belongs to the consumer.

## Privacy

The default is restrictive. Unless the user enables **Share Synchronization Details** in
DriveSync preferences:

- no `label` key appears in an account;
- no `file_name` key appears in an action;
- `details_shared` is `false`.

Without shared details, `account_cards` names are generic and position-based.

When the preference is enabled:

- `label` and the account card `name` are the account's local display name, never its
  email address;
- `file_name` is a single name component taken from the item's display name or local path
  basename, never an absolute path.

Disabling the preference immediately publishes a new snapshot with those keys removed.
Applications that already received a snapshot cannot have that copy revoked. The
preference dialog states this limitation.

The adapter never publishes credentials, tokens, email addresses, provider user IDs,
absolute paths in Desktop1, remote IDs, file contents, Inventory records, authenticated URLs, raw
provider responses, internal errors or SQL. `provider` is the provider kind (for example
`google`), not a user identity. `id` is an opaque random account identifier.

## Files1: managed synchronization roots

The same profile bus name exposes `/com/rtosta/DriveSync/Files`, interface
`com.rtosta.DriveSync.Files1`. `GetSyncRoots() → (t, as)` returns the current
revision and complete sorted, deduplicated list of absolute UTF-8 local root paths.
`SyncRootsChanged(t, as)` carries the replacement list when it changes.
Revisions are independent of Desktop1 and scoped to the bus owner.

Roots come from completed local configuration restored or saved by the application,
filtered against the current Engine account roster. The adapter performs no filesystem
scan or provider query. The emblem indicates management, not synchronization health.
Paths are exposed only when **Share Synchronization Details** is enabled; disabling
it publishes an empty list. Any application with access to the session bus may read
the shared paths; this is not authentication of Nautilus. Desktop1 remains path-free.
Non-UTF-8 paths are omitted rather than converted lossily.

An account with selected folders publishes each of them as a root, with its own state and the
provider of the account. A root can be any folder of the user, such as `~/Documents`. The local
folder of the account only proposes a place for them, so it is not a root and has no state, and
neither do other files beside them.

### Root states and actions

`GetRootStates() → (t, a{ss})` returns a revision and complete mapping of published native root paths to state keys. `RootStatesChanged(t, a{ss})` replaces that mapping. Its revision is independent of the root-list and Desktop1 revisions. States are `attention`, `pending`, `checking`, `syncing` and `synced`; consumers must tolerate unknown values. Sharing disabled publishes an empty mapping. If accounts share a path, the most urgent state wins in that order. A root emblem alone denotes management, not a convergence proof. Attention and pending intervention take precedence. Running downloads, uploads, folder creation, moves, renames, trash and shortcut projection produce `syncing`, including during initial checking. Routine verification and waiting do not. Healthy idle roots produce `synced`. Every root is `hidden` while the user turned **Show Synchronization Status on Folders** off: consumers then show no emblem on the root itself, also while the service is not running, and go on showing the state of the items inside.

`GetRootProviders() → (t, a{ss})` returns an independent revision and complete mapping of published roots to the provider id of their account, for consumers that show the service's logo; `RootProvidersChanged(t, a{ss})` replaces it. A value is empty while the provider is unknown and when accounts of different providers share the folder; consumers keep what they show for such a folder. The mapping is empty while sharing is disabled or the user turned **Show Service Logos on Folders** off, and consumers then remove the logos.

`OpenRoot(s path, s action)` accepts only a currently published root while sharing is enabled. `open` presents the account page; `problems` presents its diagnostics. Unknown roots/actions are rejected with `org.freedesktop.DBus.Error.InvalidArgs`; unavailable application navigation returns `com.rtosta.DriveSync.Unavailable`. It does not grant synchronization or deletion consent.

Roots and item paths are validated native paths suitable for host file managers. Document Portal/FUSE sandbox paths are not published as native paths. The Engine continues using its authorized sandbox root; inability to resolve a native path omits it rather than granting broader filesystem access.

### Per-file queries

`Files1.GetFileStates(as paths) -> a(sssd)` is an additive query for up to 256 absolute
paths supplied by the caller; larger requests are rejected with
`org.freedesktop.DBus.Error.InvalidArgs`. Each returned tuple contains path, Engine item
state, content availability and transfer fraction from `0` to `1`, truncated to whole-percent
precision (`-1` when unknown). The
adapter queries public Engine views and returns no file details when sharing is disabled;
extensions do not access Inventory or providers.

Requested paths become observed, up to 16,384 paths, oldest first. After Engine view
changes, coalesced to at most one sample every 250 ms, the adapter samples observed paths
and emits `FileStatesChanged(t revision, a(sssd) states)` containing only entries whose
presented value differs from the last one delivered. An empty state and availability mean
the path no longer has details. Nothing is sampled or emitted while no path is observed or
nothing changed, so consumers must not poll. Queries and samples are processed one at a
time, so a reply never overtakes a newer change. A root or privacy change clears the
observed set; consumers query displayed items again after `SyncRootsChanged`. The set is
also cleared when the last process that queried files leaves the bus. Installed or
running extensions do not prove that a progress surface is visible. Activation retains native
transfer notifications unless [a surface declares itself](#surfaces-that-replace-notifications).

See [file activation](FILE_ACTIVATION.md) for desktop opening, placeholder notifications and native-reference acceptance.

## Publication and lifecycle

Publication follows the background service process, not the window. Semantic changes advance the publication revision. Consumers may briefly observe an earlier sample during startup; publication is not an atomic cross-process snapshot guarantee.

Privacy changes apply immediately, including when the bus name is unavailable. Removed accounts cannot reappear through delayed metadata. The service never replaces another owner. Name loss removes access to the object and stops publication; availability resumes after restart. Shutdown releases resources without blocking the caller.

## Flatpak

Flatpak lets an application own its application ID and its subnames, so
`com.rtosta.DriveSync.Desktop` (or `com.rtosta.DriveSync.Devel.Desktop`) needs no
`--own-name` permission in either manifest. Publishing the interfaces adds no bus or
filesystem permission. A sandboxed consumer needs its own `--talk-name` permission for the
corresponding bus name.

## Optional extensions

DriveSync starts, synchronizes and shuts down independently of installed extensions.
No consumer is a service dependency or a progress capability acknowledgement.
The production GNOME Shell extension renders the Indicator1 API 0 cards without
interpreting status keys; Nautilus consumes
Files1 using the native Nautilus 4 ABI. Devel has an isolated bus and is not consumed.
The [Dolphin plugins](https://github.com/drivesync-org/dolphin) for KDE Frameworks 6 also consume Files1;
their service logos use a private Dolphin model and load only in Dolphin 26.12.0.

Outside GNOME, the service publishes the Home status as a StatusNotifierItem when the
panel hosts one (`org.kde.StatusNotifierWatcher`, as in Plasma). The icon follows the
`Indicator1` status, its tooltip shows the Home card, a click opens the interface and
its menu lists each account with its status, which opens the account, and offers Open,
Show Problems while attention is needed, and Quit. Account names follow the sharing choice. Its icons are
exported with the application as `<app id>-tray-<status>` for Plasma, which applies its
color scheme to them, and as `<app id>-panel-<status>-symbolic` for the other panels,
such as Cinnamon's, which only recolor symbolic icons.

Fedora 44, 45 and Rawhide packages are prepared in the respective extension repositories:
[GNOME Shell](https://github.com/drivesync-org/gnome-shell),
[Nautilus](https://github.com/drivesync-org/nautilus) and
[Dolphin](https://github.com/drivesync-org/dolphin). After the first tagged COPR
build, install using:

```sh
sudo dnf copr enable rafatosta/drivesync
sudo dnf install gnome-shell-extension-drivesync drivesync-nautilus  # GNOME
sudo dnf install drivesync-dolphin  # KDE Plasma
```

Each package can be installed independently. Start a new login session and enable
`drivesync@drivesync-org.github.io` with GNOME Extensions; restart Nautilus or Dolphin after
installing/updating its extension. Update through `sudo dnf upgrade`. Refer to the
consumer repositories for Shell version constraints and standalone release packages.

Preferences → Desktop Integration links to both extensions. Sharing details is
optional for GNOME Shell basic health and required for Nautilus and Dolphin roots/file states.
Turning sharing off publishes no labels, file names, roots or file states, but still
publishes basic Desktop1 health. It does not disable synchronization or uninstall
extensions. Closing the window leaves status available while the background service
keeps running; quitting DriveSync stops the service and removes its D-Bus interfaces. Consumers clear live state and
reconnect to the new owner after restart. Nautilus may retain inactive cached root
markers, never cached synchronization health.

While an account is connected, each of its folders has a `.drivesync/root-*.json` file.
Disconnecting removes it, together with the whole `.drivesync` directory unless that keeps
the versions of a conflict. A consumer that remembers roots while the service is not running
checks for that file, and forgets the folders without it.

## Example snapshot

This abbreviated GVariant dictionary illustrates field types; omitted fields and populated account/action dictionaries are defined in the tables above:

```text
{'revision': <uint64 3>, 'updated_at_ms': <uint64 1700000000000>,
 'state': <'unconfigured'>, 'health': <'checking'>, 'progress': <'unavailable'>,
 'active_accounts': <uint32 0>, 'working_accounts': <uint32 0>,
 'waiting_accounts': <uint32 0>, 'attention_accounts': <uint32 0>,
 'conflict_count': <uint32 0>, 'details_shared': <false>, 'accounts': <@aa{sv} []>,
 'home_card': <{'title': <'Verifying synchronization'>,
   'description': <'Checking whether your files are up to date.'>,
   'icon': <'view-refresh-symbolic'>, 'tone': <'neutral'>}>,
 'account_cards': <@aa{sv} []>}
```

The field tables above define populated account, action and progress dictionaries. Contract tests in [desktop integration tests](../src/services/desktop_integration/tests/contract.rs) validate executable snapshots.

## Inspecting the interface

With DriveSync running:

```sh
busctl --user introspect \
  com.rtosta.DriveSync.Desktop \
  /com/rtosta/DriveSync/Desktop

gdbus call --session \
  --dest com.rtosta.DriveSync.Desktop \
  --object-path /com/rtosta/DriveSync/Desktop \
  --method org.freedesktop.DBus.Properties.Get \
  com.rtosta.DriveSync.Desktop1 ApiVersion

gdbus monitor --session --dest com.rtosta.DriveSync.Desktop
```

Replace the bus name with `com.rtosta.DriveSync.Devel.Desktop` for the Devel profile.

## Limitations

- The API exists only while the DriveSync service is running. The `.Desktop` name has no D-Bus activation file of its own; application login autostart is independent.
- Version 0 publishes the selected current step, not every concurrent step or pending item.
- Wait reasons, recent outcomes, source waits, audit horizons and unattached steps are not
  published.
- Action and step identities are process-local and change after restart.
- Action and step kind keys are raw Engine keys and may grow.
- `provider` is always visible. It identifies the provider kind, not the account.
- The snapshot is not paginated. A very large number of concurrent actions is bounded only
  by the Engine and D-Bus message limits.
- Name loss or a missing session bus at startup is not retried until the next process start.
- Isolated bus tests do not establish installed Flatpak or live desktop acceptance.
