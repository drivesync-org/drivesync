# DriveSync D-Bus API

DriveSync runs its synchronization Engine in a background service and exposes it on the
user session bus. Any process in the session can use this API to build another window,
a panel or Shell extension, a desktop widget, a file-manager extension or a script,
without linking to DriveSync's crates or reading its files.

This page is the API reference. Value tables for the status interfaces are in
[Desktop integration](DESKTOP_INTEGRATION.md).

## Choose an interface

| You are building | Use | Notes |
| --- | --- | --- |
| A status indicator or widget that only shows cards | [`Indicator1`](#indicator1) | Ready-made, translated cards. Smallest surface. |
| A status widget with its own presentation | [`Desktop1`](#desktop1) | Complete read-only snapshot. Respects the user's privacy setting. |
| A transfer progress surface | [`Transfers1`](#transfers1) | Uploads and downloads in progress. Can cancel a download the user requested. |
| A surface that reviews deletions | [`Deletions1`](#deletions1) | Deletions waiting for the user. Can answer them. |
| A file-manager extension | [`Files1`](#files1) | Managed folders, per-file states and navigation actions. |
| A complete client: accounts, folders, conflicts, deletions | [`Engine1`](#engine1) | Full control of the Engine. Not filtered by the privacy setting. |

`Desktop1`, `Indicator1`, `Transfers1` and `Files1` are safe to use from extensions that only
display state. `Deletions1` moves files to the trash: call `Answer` only for a choice the user
made after seeing what it covers. `Engine1` acts on the user's accounts and files; use it only for applications the
user deliberately runs to manage DriveSync.

## Connecting

| Profile | Engine bus name | Status bus name |
| --- | --- | --- |
| Production | `com.rtosta.DriveSync` | `com.rtosta.DriveSync.Desktop` |
| Development | `com.rtosta.DriveSync.Devel` | `com.rtosta.DriveSync.Devel.Desktop` |

| Interface | Bus name | Object path |
| --- | --- | --- |
| `com.rtosta.DriveSync.Engine1` | Engine bus name | `/com/rtosta/DriveSync/Engine` |
| `com.rtosta.DriveSync.Desktop1` | Status bus name | `/com/rtosta/DriveSync/Desktop` |
| `com.rtosta.DriveSync.Indicator1` | Status bus name | `/com/rtosta/DriveSync/Desktop` |
| `com.rtosta.DriveSync.Transfers1` | Status bus name | `/com/rtosta/DriveSync/Desktop` |
| `com.rtosta.DriveSync.Deletions1` | Status bus name | `/com/rtosta/DriveSync/Desktop` |
| `com.rtosta.DriveSync.Files1` | Status bus name | `/com/rtosta/DriveSync/Files` |

- All interfaces live in one process, the DriveSync service. They exist only while it runs.
- Calling a method on the Engine bus name starts the service through D-Bus activation when
  DriveSync is installed. The status bus name is not activatable: watch it with
  `NameOwnerChanged` and clear your state when its owner disappears.
- A Flatpak client needs `--talk-name=` for each bus name it uses.
- `busctl --user introspect <bus name> <object path>` lists the exact wire signatures.

## Stability rules

- The number in an interface name is its version. An incompatible change gets a new
  interface; the old one is not changed in place.
- New methods, keys, JSON fields and enum values can appear at any time. Ignore what you
  do not know instead of failing.
- Identifiers (accounts, items, actions, conflicts, review requests) are opaque strings or
  objects. Compare them; never parse them. Action identities change after a restart.
- Absence is not a value: a missing key or `null` means "not available", never zero,
  false or "synchronized".
- Idle activity never proves that files are synchronized. Use the reported health and
  convergence instead.

## Security and privacy

The session bus does not authenticate callers. Every process of the same user can call
these methods.

- `Desktop1`, `Indicator1`, `Transfers1`, `Deletions1` and `Files1` publish names and paths only while the user has
  enabled **Share Synchronization Details**.
- `Engine1` is not filtered by that setting. It returns account email addresses, folder
  paths and file names, and it can sign accounts in or out, start and stop
  synchronization, resolve conflicts and answer deletion reviews.
- No interface ever returns passwords, OAuth tokens or client secrets.
- DriveSync never deletes permanently. Every deletion goes to a trash, and approving a
  deletion review never bypasses its safety checks.

## Desktop1

Read-only overall and per-account status. Use it for widgets that render their own UI.

| Member | Kind | Signature | Meaning |
| --- | --- | --- | --- |
| `ApiVersion` | property | `u` | Currently `0`. Check it before reading `Snapshot`. |
| `Snapshot` | property | `a{sv}` | Complete status snapshot. Emits `PropertiesChanged`. |

Replace your copy on every change; do not merge fields. The keys and value names are
specified in [Snapshot model](DESKTOP_INTEGRATION.md#snapshot-model) and
[Stable value names](DESKTOP_INTEGRATION.md#stable-value-names).

## Indicator1

The status cards that DriveSync itself shows on its Home page.

| Member | Kind | Signature | Meaning |
| --- | --- | --- | --- |
| `ApiVersion` | property | `u` | Currently `0`. |
| `Presentation` | property | `a{sv}` | `revision`, `home_card`, `account_cards` and `panel_icon`. |

Render the cards' `title`, `description`, `icon` and `tone` unchanged; see
[Cards](DESKTOP_INTEGRATION.md#cards).

## Transfers1

Files being uploaded or downloaded, for a progress surface outside DriveSync.

| Member | Kind | Signature | Meaning |
| --- | --- | --- | --- |
| `ApiVersion` | property | `u` | Currently `0`. |
| `Transfers` | property | `aa{sv}` | Every transfer in progress and recent results. Emits `PropertiesChanged`. |
| `Cancel` | method | `(s id) → (b cancelled)` | Stops a `cancellable` download. `false` when it is no longer running. |
| `Present` | method | `(b active) → ()` | Declares that you show these transfers, so they are not notified. See [Surfaces](DESKTOP_INTEGRATION.md#surfaces-that-replace-notifications). |

Replace your copy on every change. The keys are specified in
[Transfers](DESKTOP_INTEGRATION.md#transfers).

## Deletions1

Deletions that wait for the user, for a surface outside DriveSync that can answer them.

| Member | Kind | Signature | Meaning |
| --- | --- | --- | --- |
| `ApiVersion` | property | `u` | Currently `0`. |
| `Reviews` | property | `aa{sv}` | One entry for each account and destination. Emits `PropertiesChanged`. |
| `Answer` | method | `(s id, b trash) → (b accepted)` | `true` moves the items to the trash, `false` keeps them. Not `accepted` when the review changed. |
| `Present` | method | `(b active) → ()` | Declares that you show these reviews, so they are not notified. |

Replace your copy on every change. The keys and rules are specified in
[Deletions](DESKTOP_INTEGRATION.md#deletions).

## Files1

Managed folders and file states for file managers. Paths are native absolute paths.
Everything is empty while detail sharing is disabled.

| Member | Kind | Signature | Meaning |
| --- | --- | --- | --- |
| `GetSyncRoots` | method | `() → (t revision, as roots)` | Synchronized local folders. |
| `SyncRootsChanged` | signal | `(t revision, as roots)` | Replacement folder list. Query displayed files again. |
| `GetRootStates` | method | `() → (t revision, a{ss} states)` | Folder path → `attention`, `pending`, `checking`, `syncing` or `synced`. |
| `RootStatesChanged` | signal | `(t revision, a{ss} states)` | Replacement mapping. |
| `GetRootProviders` | method | `() → (t revision, a{ss} providers)` | Folder path → provider id, such as `google` or `dropbox`; empty while unknown. |
| `RootProvidersChanged` | signal | `(t revision, a{ss} providers)` | Replacement mapping. |
| `GetFileStates` | method | `(as paths) → (a(sssd) states)` | Up to 256 paths: path, item state, availability, transfer fraction (`0`–`1`, `-1` unknown). |
| `FileStatesChanged` | signal | `(t revision, a(sssd) states)` | Changes for previously queried paths only; do not poll. |
| `OpenRoot` | method | `(s path, s action) → ()` | Shows the account page (`open`) or its problems (`problems`) in DriveSync. |

Details and error names are in [Files1](DESKTOP_INTEGRATION.md#files1-managed-synchronization-roots).

## Engine1

The complete Engine, as used by DriveSync's own window.

### Calling convention

Every method has the D-Bus signature `(s arguments) → (s result)`:

- `arguments` is a JSON array with the method's arguments in order, for example
  `["<account-id>"]`. A method without arguments takes `null`.
- `result` is JSON. Most results are `{"Ok": value}` or `{"Err": error}`; the
  [method tables](#methods) say which methods answer differently.
- Malformed arguments or an unknown method fail with the D-Bus error
  `org.freedesktop.DBus.Error.InvalidArgs`.
- Sign-in waits for the user's browser. Call with a long or infinite D-Bus timeout; the
  service bounds its own operations.

```sh
gdbus call --session --dest com.rtosta.DriveSync \
  --object-path /com/rtosta/DriveSync/Engine \
  --method com.rtosta.DriveSync.Engine1.ListAccounts '[{"provider": null}]'
```

```python
from gi.repository import Gio, GLib
import json

bus = Gio.bus_get_sync(Gio.BusType.SESSION)

def engine(method, *arguments):
    reply = bus.call_sync(
        "com.rtosta.DriveSync", "/com/rtosta/DriveSync/Engine",
        "com.rtosta.DriveSync.Engine1", method,
        GLib.Variant("(s)", (json.dumps(list(arguments)) if arguments else "null",)),
        GLib.VariantType("(s)"), Gio.DBusCallFlags.NONE, GLib.MAXINT, None)
    return json.loads(reply.unpack()[0])

print(engine("ListAccounts", {"provider": None}))
print(engine("SynchronizationView"))
```

### Signal

| Signal | Signature | Meaning |
| --- | --- | --- |
| `ViewChanged` | `(s scope)` | A view changed. Empty `scope`: the Engine view, including the account list. Otherwise an account ID: read that account's view; `null` means the account was removed. |

Views are not pushed. Read them when you need them; several changes can arrive as one
signal.

### JSON encoding

- Identifiers (`AccountId`, `ItemId`, conflict IDs, review IDs) are JSON strings.
- Paths are absolute local paths as strings, valid inside the DriveSync service. In
  Flatpak this can be a Document Portal path such as `/run/flatpak/doc/…`.
- Timestamps are `{"unix_millis": <integer>}`.
- Durations are `{"secs": <integer>, "nanos": <integer>}`. In views they are ages: time
  elapsed since the event when the view was produced.
- Enum values are strings such as `"Connected"`. Values that carry data are objects with
  one key, such as `{"Waiting": "Queue"}` or `{"Accounts": "NotFound"}`.

### Errors

Most methods fail with an `EngineError`:

```json
{"Err": {"kind": {"Synchronization": "Stopped"}, "retryable": false,
         "message": "Engine request failed: Synchronization(Stopped)",
         "recovery_url": null}}
```

- `kind` is one of `InvalidConfiguration`, `AuthorizationUnavailable`,
  `InvalidOAuthCredentials`, `OAuthAccountMismatch`, `AttemptNotFound`,
  `AlreadyInProgress`, `Cancelled`, `TimedOut`, `AuthorizationDenied`, `InvalidCallback`,
  `ProviderUnavailable`, `Internal`, `{"Accounts": …}`, `{"RemoteFolder": …}` or
  `{"Synchronization": …}`.
- `{"Accounts": …}`: `InvalidRequest`, `UnsupportedProvider`, `NotFound`, `AlreadyExists`,
  `IdentityMismatch`, `AuthorizationFailed`, `SecureStorageUnavailable`,
  `SecureStorageLocked`,
  `CredentialMissing`, `ProviderUnavailable`, `AccountInUse`, `StorageUnavailable`, `Internal`.
- `{"RemoteFolder": …}`: `AuthorizationRequired`, `ApiDisabled`, `PermissionDenied`,
  `NotFound`, `Unavailable`, `InvalidResponse`, `InvalidRequest`.
- `{"Synchronization": …}`: `InvalidConfiguration`, `AccountUnavailable`,
  `UnsupportedProvider`, `InventoryUnavailable`, `LocalRootUnavailable`,
  `LocalRootIdentityChanged`, `AlreadyRunning`, `RootInUse`, `NotStarted`, `Stopped`,
  `InvalidObservation`, `MaterializationFailed`.
- `retryable` says whether the same request can succeed later unchanged.
- `message` is English diagnostic text. Present your own translated text from `kind`.
- `recovery_url`, when present, is an official page of the provider that fixes the problem, such
  as enabling the Google Drive API. Open it only after the user asks.

Conflict methods fail with a plain string instead: `NotStarted`, `Unavailable`,
`NotFound`, `Stale` or `Unsupported`.

### Methods

Arguments are listed in order. "→" is the `Ok` value.

#### Service

| Method | Arguments | Result |
| --- | --- | --- |
| `Quit` | `null` | `null`. Stops synchronization safely, then ends the service. |

#### Application

Saved choices belong to the service, so every DriveSync interface reads and changes the
same ones.

| Method | Arguments | Result |
| --- | --- | --- |
| `Capabilities` | `null` | `{"interface_contract", "methods"}`, not wrapped in `Ok`. An interface checks the contract version it implements. |
| `Preferences` | `null` | Stored preferences, not wrapped in `Ok`. Unknown or missing entries use their defaults. |
| `SetPreferences` | `Preferences` | → `null`. Saves the complete object returned by `Preferences` with your changes, then applies performance, detail sharing and session startup. |
| `SavedConfiguration` | `account_id` | → the account's completed `Configuration` or `null`. |
| `SaveConfiguration` | `Configuration`, `nickname` or `null` | → `Configuration` plus `start`. Checks the account, the local folder and the Drive folder, saves, and starts synchronization. The error is a translated message and means that nothing was saved. |
| `LeftoverItems` | `Configuration` | Number of items directly inside the local folder that DriveSync synchronized with another cloud folder or account; not wrapped in `Ok`. Call it before `SaveConfiguration` and ask the user when it is not zero, because saving would mix both folders. Zero when nothing is left, when the pair of folders is already the saved one, or when it cannot be told. Changes nothing. |
| `RemoveConfiguration` | `account_id` | → `null`. Call after `DisconnectAccount`. |
| `PrepareDefaultFolder` | `label` | URI of `~/DriveSync/<label>`, created when missing, or `null`; not wrapped in `Ok`. |
| `AvailableVersion` | `null` | Published version that replaces the running one, such as `"0.1.2"`, or `null`; not wrapped in `Ok`. Asks GitHub at most once a day, and never in installations that a store updates. |

`Configuration` is `{"account_id", "local_uri", "local_display_path", "remote_id",
"remote_path", "on_demand", "preferences"}`; `preferences` is the synchronization
`Preferences` below. An account with selected folders also has `folders`, a list of `{"id",
"name", "remote_id", "remote_path"}` with one entry per cloud folder: `name` is its folder
inside `local_uri`, unless the entry also has `local`, `{"uri", "display_path"}` of another local
folder, which must exist; no two folders may be the same or contain each other. `id` is a new unique text for each choice, also when only the local folder changes, and the `remote_id` and
`remote_path` of the account are empty. An account keeps its mode until it is disconnected. In the answer of `SaveConfiguration`, `start` tells what happened after
saving: `"Started"`; `"Retrying"`, when the service tries again by itself; or
`{"Blocked": cause}`, when the user has to act on the translated `cause`, usually by choosing
another folder. `SetPreferences` and the configuration methods fail with `Storage`
when the files cannot be read or written.

#### Accounts and sign-in

| Method | Arguments | Result |
| --- | --- | --- |
| `ListAccounts` | `{"provider": null}` or `{"provider": "google"}` | → `{"accounts": [Account]}` in stable ID order. |
| `UpdateAccount` | `{"account_id", "display_name": string or null}` | → `{"account": Account}`. Changes only the local display name. |
| `DisconnectAccount` | `{"account_id"}` | → `{"removed": bool}`. Stops synchronization and removes the account's credentials. Files are never deleted. While references whose deletion was declined are still returning, it waits for them, up to 20 seconds without progress. |
| `ValidateCredentials` | `provider`, `path` | → `null` when the file is a valid credentials file of that provider (for `"google"`, a "Desktop app" credentials JSON). |
| `BeginSignInWithCredentials` | `{"provider", "account_id": null or id}`, `path` | → `{"connection_id", "authorization_url"}`. `null` adds an account; an ID reauthorizes it and must belong to `provider`. |
| `BeginSignIn` | `{"provider", "account_id": null or id}` | Same, with the application's own credentials for that provider. Production builds fail with `AuthorizationUnavailable`. |
| `FinishSignIn` | `{"connection_id"}` | → `{"account": Account, "created": bool}` after the user authorizes in the browser. |
| `CancelSignIn` | `{"connection_id"}` | `{"cancelled": bool}`, not wrapped in `Ok`. |

`Account` is `{"id", "provider", "provider_user_id", "email", "display_name", "state",
"created_at", "updated_at"}`; `state` is `Connected`, `ReauthorizationRequired` or
`Unavailable`.

Sign-in flow: call `BeginSignInWithCredentials`, open `authorization_url` in the browser,
then call `FinishSignIn` and wait. An attempt expires after five minutes. Cancel
it if the user closes your sign-in view. The credentials file must be readable by the
service; the [Google credentials guide](GOOGLE_CREDENTIALS.md) explains how users create it.

#### Remote folders

| Method | Arguments | Result |
| --- | --- | --- |
| `RemoteFolderRoot` | `account_id` | → `RemoteFolder` for "My Drive". |
| `RemoteFolder` | `account_id`, `folder_id` | → `RemoteFolder`. Checks that the folder still exists. |
| `ListRemoteFolders` | `{"account_id", "parent_id", "page_token": null or token}` | → `{"folders": [RemoteFolder], "next_page_token"}`. Pass the token back for the next page. |

`RemoteFolder` is `{"id", "name", "parent_id"}`. These methods only read Drive.

#### Synchronization

| Method | Arguments | Result |
| --- | --- | --- |
| `ConfigureSynchronization` | `StartRequest`, `Preferences` | → `Status`. Starts or reconfigures the account's synchronization. |
| `ConfigureSelectedFolders` | `SelectedRequest`, `Preferences` | → `{"failures": [{"name", "error"}]}` with the folders that did not start. Replaces the account's list of folders: new ones start and missing ones stop, without changing files on either side. |
| `SelectedFolders` | `account_id` | `{"local_root", "folders", "moves"}` or `null` for an account with a single folder, not wrapped in `Ok`. Each folder has `id`, `name`, `local_root`, `remote_root_id` and its own `state`. `moves` tells what went from one folder to another. |
| `StopSynchronization` | `account_id` | → `Status`. Stops safely; nothing is deleted. |
| `SynchronizationStatus` | `account_id` | → `Status`. |
| `SetPerformance` | `PerformanceSettings` | → `null`. Applies to all accounts immediately. |
| `RecentSynchronizationActivity` | `account_id`, `limit` | → list of `{"kind", "name", "size", "confirmed_at"}`: the newest confirmed effects, at most `limit`. |
| `SynchronizationFailureDetails` | `account_id` | List of `{"item", "code", "message"}`, not wrapped in `Ok`. |
| `RetryVerification` | `account_id` | → `null`. Reads both sides completely, verifies the account again and tries every item that failed once more, including those that DriveSync no longer retries by itself. It approves nothing: deletions and conflicts still wait for their answers. |
| `UnlockCredentials` | `account_id` | → `null`. Lets the user unlock the keyring that holds the account's access, waits for the answer without a time limit and then does the same as `RetryVerification`. Fails with `{"Accounts": "SecureStorageLocked"}` when the user closes the prompt. |
| `CompareAgain` | `account_id`, `item` | → `null`. For an item that keeps failing: forgets what DriveSync recorded about `item`, an item as it appears in the `pending` list of a view, and about everything inside a folder, then compares both copies as if they were new. It changes and removes no copy. Equal copies are associated, different ones become a conflict, and an item present on one side only is copied to the other, even if it had been deleted there. Fails with `ChangeUnfinished` while an operation on the item is not settled. |
| `DismissProblem` | `account_id`, `item` | → `bool`. Puts the notice of an item aside: it leaves `pending` and the attention counters, but the item stays unsynchronized and the account is not reported as synchronized. The notice returns with another problem, when a solved one comes back, and when the synchronization starts again. `false` when the item has no notice that can be put aside, as with conflicts and deletions waiting for an answer. |

- `StartRequest` is `{"account_id", "local_root", "remote_root_id", "on_demand": bool}`.
  `on_demand` keeps new remote files as placeholders until opened.
- `SelectedRequest` is `{"account_id", "local_root", "on_demand", "folders": [{"id", "name",
  "local_root", "remote_root_id"}]}`. The `local_root` of each folder already exists and may be
  anywhere; the one of the account is not synchronized.
- `Preferences` is `{"direction", "propagate_deletions": bool, "confirm_deletions": bool,
  "sync_hidden_folders": bool}`; `direction` is `Bidirectional`, `DownloadOnly` or
  `UploadOnly`. DriveSync's defaults are `Bidirectional`, `true`, `true`, `false`.
  `sync_hidden_folders` may be absent, which means `false`: folders whose name starts with a
  dot, and what is inside them, stay as they are on both sides.
- `PerformanceSettings` is `{"local_check_interval", "remote_check_interval",
  "max_concurrent_operations", "download_limit", "upload_limit"}`. Accepted values:
  local check 2, 5, 10, 15, 30 or 60 s; remote check 5, 10, 15, 30, 60, 120 or 300 s;
  1, 2, 4 or 8 operations; limits `null` (unlimited) or 16 KiB/s to 10 GiB/s.
- `Status` is the account's current work, item and issue. Prefer the
  [views](#views) for presentation.
- A failure detail with `code` `RemoteReadFailed` explains why reading the Drive folder is
  being retried; its item is empty and `message` carries only the provider's category,
  HTTP status and reason code. It disappears after a complete reading.
- While the keyring that holds the account's access is locked, that detail has the `code`
  `KeyringLocked` instead. `UnlockCredentials` lets the user unlock it. Synchronization also
  resumes by itself after the keyring is unlocked elsewhere.
- A failure detail with `code` `VerificationUnfinished` means that the verification stopped
  advancing without an error, also after DriveSync read everything again by itself. It
  stays until the verification finishes or `RetryVerification` starts another one. Details
  with `code` `VerificationRepeated` record earlier stops of the current session that
  were answered with a new reading. Their item is empty; `message` is a diagnostic text
  that can name waiting items.
- `kind` of recent activity is `Materialize`, `Upload`, `Download`, `Update`, `Rename`,
  `Move`, `Trash`, `CreateFolder` or `ProjectShortcut`.

The service restores choices saved with `SaveConfiguration` and `SetPreferences` when it
starts. Changes made only through `ConfigureSynchronization` and `SetPerformance`
last until the service stops.

#### Views

| Method | Arguments | Result |
| --- | --- | --- |
| `SynchronizationView` | `null` | `EngineView`, not wrapped in `Ok`. |
| `AccountSynchronizationView` | `account_id` | `AccountView` or `null` for an unknown account, not wrapped in `Ok`. |

Views are immutable samples. Re-read them after `ViewChanged`.

`EngineView` contains:

| Field | Meaning |
| --- | --- |
| `revision` | Increases when the view changes. |
| `state` | Overall `State`. |
| `accounts` | Object of account ID → `AccountView`. |
| `active_accounts`, `working_accounts`, `waiting_accounts`, `attention_accounts` | Account counters. |
| `actions`, `featured` | Current actions and the one the Engine suggests showing. |
| `progress` | `Unavailable`, `Indeterminate`, `Partial` or `Determined`. |

`AccountView` contains `account`, `revision`, `state` and `root`. `root` is `null` until
synchronization is configured; otherwise it holds the folder's `actions`, `featured`,
`progress`, the first-pass `initial` progress, `pending` items, `recent` results and the
last `audit`. Symbolic links and special files are listed last in `pending`, as
`Unsupported` with `SpecialLocalFile`. They are only reported: no counter includes them and
the account is synchronized without them, unless one of them takes the place of an item of
the service. A `pending` item with `RecoveryRequired` or `TrashRecoveryRequired` may have
`interruption`, `{"activity", "reason"}`: the operation that stopped and, once it was checked,
why its result is not known (`Unconfirmed`, `ItemChanged`, `DestinationChanged`,
`FolderChanged` or `RecordMismatch`).

`State` contains:

| Field | Values |
| --- | --- |
| `summary` | `NotStarted`, `Starting`, `Synchronizing`, `Checking`, `Waiting`, `Paused`, `NeedsAttention`, `Synchronized`, `Unverified`, `Stopping`, `Stopped`, `Unavailable`. Use it for a one-line status. |
| `functional` | `Checking`, `Synchronizing`, `Converged`, `NotEstablished`, `Interrupted`, `Unavailable`. |
| `lifecycle` | `NotStarted`, `Starting`, `Active`, `Stopping`, `Closed`. |
| `operational` | `Working`, `Waiting`, `Idle`. |
| `convergence` | `Unverified`, `Checking`, `Confirmed`, `Stale`, `Pending`, `CannotConfirm`. Only `Confirmed` means verified as synchronized. |
| `available` | Whether the account can synchronize now. |
| `attention` | `{"conflicts", "failures", "pending", "intervention", "unconfirmed_effects", "stalled"}`. `stalled` means that the verification stopped without an error. |
| `paused` | `null`, `MeteredNetwork`, `Battery` or `PowerSaver`. A pause is not a problem. |

An action has an opaque `id`, a `kind` (`Download`, `Upload`, `Materialize`,
`CreateFolder`, `Move`, `Rename`, `Trash`, …), the `item` (`display_name`, `local_path`),
`direction` (`ToLocal`, `ToRemote` or `null`), `state` (`"Running"`,
`{"Waiting": reason}` or `{"Finished": outcome}`), `progress` and its `steps`. `progress`
has a `coverage` and an optional `primary` quantity `{"unit", "processed", "total"}`;
never compute a percentage without a `total`.

Views also carry internal diagnostic fields. Treat any field not described here as
optional and subject to change; the Rustdoc of `drivesync_engine::sync_view` describes
every field.

#### Conflicts

| Method | Arguments | Result |
| --- | --- | --- |
| `ListConflicts` | `account_id` | → list of `Conflict`. |
| `ResolveConflict` | `{"account_id", "conflict_id", "expected_revision", "choice"}` | → `null`. `choice` is `KeepLocal` or `KeepRemote`. |
| `ConflictResolutionStatus` | `account_id`, `conflict_id` | → `Applying`, `Resolved`, `Stale` or `Failed`. |

`Conflict` is `{"id", "item_id", "revision", "local_path", "reason", "local", "remote",
"archive_path", "can_resolve", "resolution_pending"}`; `local` and `remote` are
`{"size", "checksum", "modified_at", "provider_version"}`. Send the `revision` you showed
to the user as `expected_revision`; if the conflict changed meanwhile, the answer is
`Stale` and nothing is applied. The replaced version is kept in `archive_path`.

#### Deletion reviews

By default DriveSync asks before propagating any deletion.

| Method | Arguments | Result |
| --- | --- | --- |
| `PendingDeletions` | `account_id` | → list of `{"id", "path", "target", "display_name", "is_directory"}`. `target` is `Computer` or `Remote`. |
| `AnswerDeletions` | `account_id`, `[id, …]`, `allow` | → `true` when applied; `false` when any ID expired and nothing was applied. |

Approved items go to the trash of the target side. Declined deletions are restored.
IDs expire when the files change, synchronization restarts or the service stops; a
headless client that never answers leaves the deletions pending. Show the user exactly
what you approve.

#### Files

| Method | Arguments | Result |
| --- | --- | --- |
| `MaterializePath` | `path` | → path of the downloaded file. Downloads an on-demand `.dsync` placeholder inside a synchronized folder. |
| `NativeReferenceUrl` | `path` | → official `https://` address of a Google Docs, Sheets, Slides, Forms or Drawings reference. |

Open the result with the user's default application or browser. See
[File activation](FILE_ACTIVATION.md) for placeholder and native-reference formats.

#### Desktop integration

These calls keep `Desktop1` and `Files1` in step with DriveSync's own window. Other
clients rarely need them.

| Method | Arguments | Result |
| --- | --- | --- |
| `PublishRoot` | `account_id`, `path` or `null`, optional `folders` | `null`. Publishes or removes the account's folder in `Files1`. For selected folders, `path` is `null` and `folders` is a list of `[name, path]`. |
| `ShareDetails` | `bool` | `null`. Turns detail sharing on or off until the service stops. |
| `ShowServiceLogos` | `bool` | `null`. Turns the folder providers of `Files1` on or off until the service stops. |
| `ShowFolderStatus` | `bool` | `null`. Turns the root states of `Files1` on, or into `hidden`, until the service stops. |
| `AccountsChanged` | `null` | `null`. Refreshes account names in the status interfaces. |

## Limitations

- An account synchronizes one pair of folders, or several selected cloud folders, each
  with its own local folder. Views, items and status join them under the account; paths start with the
  name of the selected folder.
- The API exists only while the service runs. `Engine1` can start it; the status
  interfaces cannot.
- Notifications are sent by the service according to the stored preferences, except for what
  a declared surface shows.
- `Engine1` has no per-client authorization; see [Security and privacy](#security-and-privacy).
