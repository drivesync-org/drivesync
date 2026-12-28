# Public synchronization views

The Engine exposes immutable global and account-scoped synchronization views through its public Rust API. Consumers subscribe to changes independently of worker or page selection. See the Rustdoc of `drivesync_engine::sync_view` and `Engine` for types, signatures and examples.

## Consumer guarantees

- Global views represent the account roster; account views represent a known account across worker restarts. Unknown or removed accounts have no account view.
- Subscribers receive the latest available revision; intermediate samples may be coalesced. Dropping a subscriber does not stop synchronization.
- Action and stage identities are process-local. Progress can be unknown and sampled stages may be missed.
- Functional synchronization health, current activity, attention and availability are distinct. Idle or a completed transfer does not establish convergence.
- Confirmed effects require verified evidence and committed persistence. Conflict choices remain revision-bound.
- Consumers render public evidence and route user actions through public Engine contracts; they do not infer destructive decisions.

External desktop consumers use the versioned [D-Bus contract](DESKTOP_INTEGRATION.md).

## Per-item health

The Engine also offers a passive catalog of known items in a started account scope. It uses
existing Context observations, Inventory evidence and current coordination, without scanning,
requesting provider data or starting an audit. The catalog is a sample, not an event log.

Items distinguish unverified evidence, waiting work, synchronization in progress, confirmed
synchronization, conflicts and conditions requiring attention. The reason is separate from the
compact state. A stopped session cannot issue a fresh synchronized claim. Missing sessions have
no catalog; consumers must not interpret an absent entry as synchronized.

Identity is scoped by account and root and remains independent of the current path. Folder
metadata state is separate from the aggregate health of its known descendants. Per-item evidence
can confirm an unaffected file while another file blocks account convergence. A successful
transfer or an empty recent activity list alone never confirms an item.

Desktop consumers use the public views through the adapter described in
`DESKTOP_INTEGRATION.md`.

## On-demand content

`StartSynchronizationRequest::on_demand` selects retrieval policy for newly observed
remote binary content. `Engine::set_on_demand` and same-root configuration changes
apply it to the current worker. Disabling the policy materializes outstanding
placeholders; enabling it never evicts conventional local content. Applications
persist the choice with their account configuration.

Item availability is independent of synchronization health. A confirmed placeholder
can be synchronized and `RemoteOnly`. The `.dsync` descriptor is versioned and scoped
to account, provider, root and item. Its bytes alone never establish an Inventory
association. Copies and edited descriptors cannot authorize uploads or materialization.

Connecting an account again gives it a new identity. When the folder's persistent binding
proves that a connection no longer registered synchronized the same folder with the same
Drive root, its intact descriptors, folders and identical files are associated again, each
one after it matches the item currently observed in Drive. No local file is rewritten.
Anything that differs is preserved and reported as before.

`Engine::materialize` accepts account/item identity; `materialize_path` resolves a
local desktop activation inside an active root. Concurrent requests share the account
worker. Transfer integrity, staging, retained prior representations, confirmations
and recovery use Operations and Inventory. The returned path identifies conventional
content, which continues through normal bidirectional reconciliation. Cancellation of
a caller does not cancel a durable admitted operation while the Engine remains alive.
`Engine::cancel_materialization` gives up a requested download that is still running: its
callers receive `MaterializationCancelled` and the item stays available on demand. They
also receive it when the item is deleted here while it is being requested.

## Selected folders

An account synchronizes either a single folder pair (`Engine::configure_synchronization_with_preferences`)
or several selected cloud folders (`Engine::configure_selected_folders`), never both. Consumers
always name the account: the account manager (`engine/src/connection/manager`) owns the list of
folders, repeats each request for every one and joins their views, items, conflicts, deletions,
activity and problems. Paths in a joined answer start with the name of the folder. A single folder
is the same structure with one connection, which keeps the identity and the records it had before
the manager existed.

- Each selected folder has its own connection: worker, scope, Inventory and convergence. The
  account has one sign-in, renewed once for all of them. One folder failing does not stop the rest.
- `SelectedFolder::id` identifies the choice, not the cloud folder. A folder that is chosen again
  needs a new one, so that files removed in between are never repeated as deletions.
- `SelectedFolder::local_root` is any local folder, with any name, as long as it neither contains
  nor lies inside another synchronized one. `SelectedFoldersRequest::local_root` is only where an
  account proposes them; files placed directly there are not synchronized.
- The local folder may already have files. New ones are sent, a file that is equal on both sides
  is only recorded, and files with one name and different contents are a conflict. The same holds
  on demand: a file that is already here stands for the cloud file of its name, and only what is
  missing becomes a reference.
- Taking a folder off the list ends its synchronization and changes neither copy.
- A selected folder may contain another one. The two behave as two computers on one account.
- `Engine::selected_folders` tells the state of each folder and the recent moves between them.

An item moved from one selected folder to another is a new item in one and a deletion in the
other. Before a deletion is proposed, the session asks the manager what the other folders already
observed. The origin is only removed, without asking, when the destination holds the item on both
sides; until then it waits (`SynchronizationWait::OtherFolder`), and without that proof the usual
deletion review applies. A folder that cannot be read, such as one deleted in the service, only
holds the deletions of the others for some seconds. An item that is only available on demand has no content to move, so its
reference returns to the folder that it came from and the cloud does not change. Between file
systems, where a move is a copy and a deletion, the origin writes the reference again and only
then the manager removes the copy. Every removal
still goes to the trash.

The manager reads no provider by itself, and the provider modules do not know about it: each folder
observes its cloud folder exactly as an account with a single one, so the number of requests grows
with the number of folders.

## Account preferences and deletion review

Configured account scopes use safe synchronization preferences by default: bidirectional synchronization, recoverable deletion propagation and per-deletion confirmation. Consumers can configure an explicit account policy and review pending deletion requests through the public Engine API. Opaque review IDs belong to the active account scope and current evidence; a response containing an expired ID grants no permission. Headless consumers that do not answer leave deletion effects pending.

Audits expose the selected preferences and count records deliberately ignored by policy separately from converged records. One-way completion does not assert that destination-only files were copied back to the source. Low-level automatic startup entry points remain available for explicit consumers and isolated executor scenarios.
