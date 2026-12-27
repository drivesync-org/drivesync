# Desktop file activation

Read this for placeholder materialization, native document references and installed-desktop acceptance. The D-Bus [Files1 contract](DESKTOP_INTEGRATION.md#files1-managed-synchronization-roots) defines path queries and root actions; [public synchronization views](SYNCHRONIZATION_API.md) define Engine consumer guarantees.

## File activation and availability

The shared MIME package registers `application/x-drivesync-placeholder` with a magic
header and `.dsync` suffix. Desktop activation delivers file arguments to the background
service, which handles them without a window. Activation calls the public Engine
materialization API and opens the resulting conventional file through GIO's default
application, which uses the desktop portal inside Flatpak; when the windowed interface
receives file arguments directly, it uses `GtkFileLauncher`. Errors preserve recoverable
content and produce a native notification, unless [a surface outside DriveSync shows the
download](DESKTOP_INTEGRATION.md#surfaces-that-replace-notifications). No dedicated progress window is created.

A file may be what starts the service. It is then opened once the saved accounts were handed
to the Engine, since no account can answer for it before that.

The service passes the activation token of the request on to the opened application, so the
desktop can bring that application to the front. Without a valid token, for example after a
long download, the desktop may only announce that the application is ready.

The regular and Devel applications declare the same types, so the desktop may hand either one
a file of the other. When none of its synchronized folders holds the file, the Devel service
passes the request on to the regular application, with the token. The regular application
never forwards, so a request cannot return, and only the Devel manifest has the permission.

## Internet shortcuts

`.url` files and Dropbox `.web` files hold a web address and are ordinary content for
synchronization. Without a handler, GNOME opens them in the text editor, so both desktop
entries declare `application/x-mswinurl`. Activation reads at most 64 KiB, opens only an
`http` or `https` address and needs no account or Inventory association. It therefore
also applies to shortcuts outside the synchronized folders.

## Native Google document references

Docs, Sheets, Slides, Forms and Drawings use `.dsgdoc`, `.dsgsheet`, `.dsgslides`,
`.dsgform` and `.dsgdraw`, respectively, in both retrieval modes. These are DriveSync
formats, with distinct `application/x-drivesync-google-*` MIME types and icons. They
are not compatible with Google's `.gdoc`/`.gsheet`/`.gslides` pointer files, which
[Google already uses](https://knowledge.workspace.google.com/admin/drive/set-up-drive-for-desktop-for-your-organization).
Unknown native MIME types remain unsupported rather than being guessed or exported.
A remote name is preserved literally under the current path policy and receives one
managed suffix. Removing a logical `.txt` extension changes the remote name; the
managed suffix is never sent to Google. A binary ending in a similar suffix remains
binary unless its content and trusted association establish a reference.

The existing bounded, versioned reference envelope is reused with a separate
`DriveSync native reference` magic header and `OpenRemote` action. It carries account,
provider, root, logical item and remote item identities plus the provider MIME category.
It contains no URL, credential or document content. The schema rejects extra fields,
unknown versions, invalid identities and unsupported categories. An artifact digest
establishes reference integrity only. `.dsync` retains its own header and binary
materialization semantics.

| Owner | Responsibility |
| --- | --- |
| Google provider | Native categories, extensions, local MIME/icon keys, canonical artifact and fixed official HTTPS browser destination. |
| Reference envelope and scanner | Bounded parsing and normalized local representation evidence, without assigning identity from bytes. |
| Context and Inventory | Scope, inode association, current paths, baseline and observation revisions. |
| Analyzer | Metadata reconciliation and existing conflict choices. |
| Operations | Revalidation, anchored filesystem access, tagged staging, publication, trash receipts and durable confirmation. |
| Orchestrator and Engine | Existing identity/path reservations and per-session scheduling; public read-only activation request. |
| Application | Receive multiple file arguments in the background service, hold it during async activation, launch the default browser through GIO and report errors. |

Activation selects the account from an active authorized root, then checks the
Inventory association and freshly read descriptor/inode through the executor's
anchored filesystem mechanisms. Payload account fields cannot select another account.
The provider constructs the official HTTPS URL from a validated opaque ID, accepting
no user-supplied scheme, host, userinfo or command. The browser uses its own Google
session; delegation does not promise access. Previously confirmed references can be
delegated while offline, without claiming offline document availability. Account
removal, copies, edits, ambiguous associations and removed representation suffixes
refuse activation. Native references never request binary download or export.

Native metadata uses the existing B/L/R plans, conflict consent, revision revalidation,
identity/path reservations, dependencies and concurrency limit. Healthy references
remain synchronized with remote-only availability. Local and remote deletions retain
the ordinary session trash authorization and safety barriers. Copying or editing
reference bytes cannot create a document or upload the artifact.

Dropbox documents that cannot be downloaded, such as Paper, use the same mechanism. Their
reference replaces the extension of the document instead of adding one: `.dspaper`,
`.dspapert`, `.dsweb`, and the `.dsgdoc`, `.dsgsheet` and `.dsgslides` of Google accounts
for Google documents. The change applies to the local name only, and a reference cannot be
renamed to another type. Any other name receives `.dsdbxdoc`. All share one provider
category, so the desktop type and icon come from the extension. Activation asks
the service for the current address of the document and fails while offline. When the service
gives none, the browser shows the folder of the document with it selected.

OneNote notebooks of OneDrive also use the mechanism, with `.dsone` added to their name. The
address comes from the service and is only accepted in a Microsoft website that opens notebooks.

Dropbox turns a `.web`, `.paper`, `.gdoc`, `.gsheet` or `.gslides` file sent from the computer
into such a document. When its answer confirms the same content and synchronization is
bidirectional, the local file goes to the desktop trash and the reference takes its place.
Otherwise the file stays and is reported; deleting it also brings the reference. The same
happens when Dropbox starts to describe as a document an item already synchronized as a file:
an unchanged local copy goes to the trash, and an edited one stays until the user removes it.

HTML artifacts are preserved without conversion into native references. Interrupted
current operations retain their ordinary durable staging and recovery checks.

### Desktop acceptance procedure

Build/install the Devel manifest without changing default-application preferences.
Confirm each MIME and icon in Nautilus and with `gio info`. Test a double click and
multiple-file invocation with the application running, hidden and stopped; verify
browser launch via the portal, no main-window presentation and no transfer activity.
Repeat with an invalid descriptor, removed account, cross-root copy and offline
network. Confirm that the browser's own unauthorized session reports access failure.
Repeat after a package update and inspect both production and Devel MIME exports.
Automated SDK, isolated MIME-database and Harness tests do not establish these manual
installed-desktop checks; report them separately when they have actually run.
