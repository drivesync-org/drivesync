# Installation and user guide

This guide covers downloads, installation, account setup, optional desktop
extensions and synchronization behavior. For a short overview, see the
[main README](../README.md). Build and release procedures are in the
[development guide](DEVELOPMENT.md).

## Download and installation

Flatpak builds are intended for **x86_64 Linux** (64-bit Intel and AMD).

Check [GitHub Releases](https://github.com/drivesync-org/drivesync/releases) for published versions. Development builds can also be downloaded from successful [Production Flatpak workflow runs](https://github.com/drivesync-org/drivesync/actions/workflows/production-flatpak.yml) when available.

To download a workflow build, sign in to GitHub, select a successful run on `main` and download its `DriveSync-<commit>-x86_64` artifact. Extract the ZIP containing the application and its checksum. Workflow artifacts expire after 30 days.

Install Flatpak using your distribution's package manager or the [Flatpak setup guide](https://flatpak.org/setup/), then add Flathub for the required runtime:

```sh
flatpak remote-add --user --if-not-exists flathub https://dl.flathub.org/repo/flathub.flatpakrepo
```

Open a terminal in the directory containing the downloaded bundle and its checksum:

```sh
sha256sum -c DriveSync-*.sha256
```

Continue only if the checksum reports `OK`. Then install the bundle:

```sh
flatpak install --user ./DriveSync-<version>-x86_64.flatpak
flatpak run com.rtosta.DriveSync
```

You can also launch DriveSync from your desktop's application menu. The Flathub remote is used for runtime dependencies; DriveSync itself is not advertised as available on Flathub.

### Theme

DriveSync takes the look of your desktop: GNOME, KDE Plasma with the colors of your session, Xfce or Linux Mint. There is also a macOS style. To choose another, open **Preferences** and change **Theme** under **Appearance**. The change applies at once.

### Update or uninstall

Standalone Flatpak bundles do not update automatically. When a newer version is published, DriveSync shows it at the top of the sidebar; select it to open the download page. While its window is in use, DriveSync asks GitHub for the latest version at most once a day, without sending account or file information. To update, close DriveSync, download a newer bundle, verify its checksum and repeat the installation command.

Versions 0.1.0 and 0.1.1 used another Flatpak branch and stay installed beside newer ones. Remove them once after installing the new version. Accounts and settings are kept:

```sh
flatpak uninstall --user com.rtosta.DriveSync//master
```

Versions 0.1.1 to 0.1.4 had a separate download for KDE Plasma, now discontinued. Install the bundle above over it; accounts and settings are kept. The old interface is no longer used and can be removed:

```sh
flatpak uninstall --user com.rtosta.DriveSync.Extension.Plasma
```

To uninstall:

```sh
flatpak uninstall --user com.rtosta.DriveSync
```

## Getting started

Open DriveSync, start adding an account and choose Google Drive, Dropbox or OneDrive. The
in-app setup guides you through the steps of each one.

### Google Drive

Google needs one extra step: each account uses its own personal OAuth
credentials, created once for free in Google Cloud. The
[Google credentials guide](GOOGLE_CREDENTIALS.md) explains every step, and the
in-app setup guide follows the same order:

1. Start adding a Google Drive account.
2. Create personal Desktop app credentials in Google Cloud and download their JSON.
3. Import the JSON in DriveSync and authorize access in your browser.
4. Enable the Google Drive API in the same project and verify it in DriveSync.
5. Choose the remote folder, keep the suggested local folder in `~/DriveSync` or
   choose another one, review synchronization preferences and complete setup.

DriveSync does not ship a shared OAuth client. Google Personal Mode is intended
for the account that created the client; it is not public certification of
DriveSync by Google. Google API quotas and institutional account restrictions
may apply.

### Dropbox

Dropbox needs no credentials of your own:

1. Start adding a Dropbox account.
2. Sign in to Dropbox in your browser, authorize access and return to DriveSync.
3. Choose the remote folder, keep the suggested local folder in `~/DriveSync` or
   choose another one, review synchronization preferences and complete setup.

The suggested local folder ends in `(Dropbox)`, so it never mixes with a Google
account of the same address.

### OneDrive

OneDrive also needs no credentials of your own. Personal, work and school Microsoft
accounts can sign in. DriveSync was only tested with personal ones, and in the others:

- the administrator of the organization may have to approve DriveSync;
- a file deleted in OneDrive does not return there when you refuse its deletion, because
  Microsoft only offers that to personal accounts;
- Microsoft may add properties to Word, Excel and PowerPoint files that you send, and then
  the file is also updated on this computer.

1. Start adding a OneDrive account.
2. Sign in to Microsoft in your browser, authorize access and return to DriveSync.
3. Choose the remote folder, keep the suggested local folder in `~/DriveSync` or
   choose another one, review synchronization preferences and complete setup.

The suggested local folder ends in `(OneDrive)`.

### Single folder or selected folders

After you sign in, choose what to synchronize:

- **Single folder**: the whole account or one of its folders.
- **Selected folders**: several folders of the account, each one synchronized separately. Use
  **+** to add as many as you want, also folders inside other folders.

DriveSync suggests a local folder with the same name for each one, such as
`~/DriveSync/<account>/Photos`. When two have the same name, the second becomes `Photos (2)`.
Use **Choose…** beside the local folder of a selected one to keep it anywhere else, with any name, for
example in `~/Documents`. Two selected folders cannot use the same local folder, nor one inside
the other.

The local folder that you choose can already have files:

- Files that only exist on the computer are new, so they are sent to the cloud.
- Files that are equal on both sides are recognized and not transferred again.
- Files with the same name and different contents become a conflict for you to decide. Until
  then, both versions are kept.

Files that you save directly in `~/DriveSync/<account>`, outside the selected folders, are not
synchronized. In the file manager, the logo of the service and the status appear on each selected
folder, not on the folder of the account.

- Add or remove folders later in the account preferences. Removing one only stops its
  synchronization: the files stay on the computer and in the cloud.
- You can also choose another local folder later. The files stay in the old one, which stops
  synchronizing, and the new one is compared with the cloud from the start.
- On-demand files and the other account preferences apply to all of its folders.
- When you move a downloaded file from one selected folder to another, DriveSync tells you about
  it and takes it to the new folder in the cloud too. The old copy goes to the trash.
- A file that was not downloaded yet cannot be moved this way. It goes back to its folder and
  DriveSync warns you: open it first to download it, then move it.
- If you select a folder and another one inside it, the same files exist twice on the computer.
  Changing or deleting them in one place changes the other, as with two computers.
- To change from one mode to the other, disconnect the account and add it again with an empty
  local folder.
- Many selected folders check the cloud more often than a single one. If you want most of the
  account, a single folder is lighter.

### On-demand files

Enable on-demand synchronization in the account preferences to keep supported remote files as local `.dsync` placeholders. Open a placeholder to download the file and launch it with your default application.

Native Google Workspace documents are represented by local DriveSync references and open in your browser. They are not offline copies or exported Office documents.

OneNote notebooks in OneDrive are represented the same way, as a `.dsone` file. Dropbox documents that cannot be downloaded, such as Paper, are too. A `.web`, `.paper`, `.gdoc`, `.gsheet` or `.gslides` file created on this computer in a Dropbox folder becomes a document in Dropbox. With synchronization in both directions, DriveSync then moves the local file to the trash and leaves its reference in its place.

### Hidden folders

Folders whose name starts with a dot, such as `.config`, are not synchronized, and neither is what they contain. They stay as they are on your computer and in the cloud. Turn on **Sync hidden folders** in the account preferences to include them. If you turn it off later, nothing is deleted: each side keeps its copy. Hidden files outside these folders are always synchronized.

Moving a file into a hidden folder on your computer takes it out of the synchronization, so its cloud copy follows your settings for deletions. Deleting a folder also moves the hidden folders inside it to the trash.

### Performance

**Preferences → Performance** uses the recommended settings in **Automatic** mode. Choose **Custom** to set the local and remote check intervals, concurrent operations per account, download and upload speed limits shared by all accounts, and automatic pauses on metered connections, battery power or power saver mode. Automatic pauses are not errors: running operations finish, pending work is kept, and synchronization resumes when the condition ends. Switching back to Automatic keeps your custom values; **Restore Default Settings** clears them.

### Local folder and change detection

New accounts start with `~/DriveSync/<account>` as their local folder, or
`~/DriveSync/<account> (Dropbox)` for Dropbox and
`~/DriveSync/<account> (OneDrive)` for OneDrive. DriveSync
has direct access to `~/DriveSync` only, so it is notified of changes there as
they happen and reads only the affected items.

You can choose any other folder during setup or later in the account
preferences. Folders outside `~/DriveSync` are reached through the XDG Document
Portal, so DriveSync needs no broad file-system permission, but the portal does
not report file changes. DriveSync then checks the folder periodically: every
local check interval while files change, and up to every 30 seconds while
nothing changes. Its own operations are noticed immediately. Synchronization
stops if the folder permission is revoked. Once synchronized, a line at the bottom
of the window leads to **Preferences → Folder Access**, which lists these folders and
how to solve it.

Give each remote folder its own local folder. If the local folder you choose still has
items that were synchronized with another remote folder or account, DriveSync asks before
saving, because it would send ordinary files again as duplicates and could not open the
old references. Choose an empty folder to keep them apart.

To get immediate change detection for another folder, for example
`~/GoogleDrive`, grant it directly:

```bash
flatpak override --user --filesystem=~/GoogleDrive com.rtosta.DriveSync
```

You can also grant the same access with Flatseal, under **Filesystem → Other files**.
Then quit DriveSync from the menu and open it again; there is no need to choose the
folder again. To
remove the permission:

```bash
flatpak override --user --nofilesystem=~/GoogleDrive com.rtosta.DriveSync
```

## Desktop integration

DriveSync works without extensions. Optional integrations provide additional desktop feedback:

| Integration | Description |
| --- | --- |
| [GNOME Shell](https://github.com/drivesync-org/gnome-shell) | See the status of your accounts in the top bar, follow and stop downloads, and answer deletions. |
| [Nautilus](https://github.com/drivesync-org/nautilus) | See the service of each synchronized folder and the status of your files, and open DriveSync from the menu of a folder. |
| [Dolphin](https://github.com/drivesync-org/dolphin) | The same in the KDE Plasma file manager. The service logos need Dolphin 26.12.0. |

Follow the installation instructions in each integration repository. GNOME Shell can show basic status without sharing details. Enable **Share Synchronization Details** under **Preferences → Desktop Integration** for account display names and the file and folder states of Nautilus and Dolphin. **Show Service Logos on Folders**, in the same place, controls the Google Drive or Dropbox logo that they show on each synchronized folder. **Show Synchronization Status on Folders** controls the status emblem on that same folder; the files inside always show theirs. This makes names and local folder paths available to other applications in your session.

## System requirements

- A Linux desktop with Flatpak support on x86_64.
- GNOME 51 Flatpak runtime, installed automatically as needed.
- A working desktop Secret Service and XDG Desktop Portal for credential storage, folder access and desktop integration.
- A Google, Dropbox or personal Microsoft account, internet access and a web browser for authorization and online documents.

GNOME is the primary desktop target. Compatibility with other desktop environments depends on their system services and has not been comprehensively validated.

## Synchronization and safety

DriveSync only synchronizes configured folders. Each account synchronizes a single folder or several selected folders, as chosen when it was added.

Deletion propagation is enabled by default, with explicit confirmation for each proposed deletion. Missing folder access is not treated as evidence of deletion. Unsupported operations and uncertain changes may require user attention. Do not modify the reserved `.drivesync` directory inside a synchronization root.

On-demand files require a connection to download their contents, and native Google documents require online access for editing. Some Google file types and shortcuts are unsupported. Symbolic links and special files on your computer are not synchronized; the information icon on the account page lists them. Dropbox does not restore deleted folders, only files, so refusing the deletion of a folder deleted there creates the folder again and returns its files to it. Sharing settings of the old folder do not come back. OneNote notebooks in OneDrive only open in the browser, and items that other people shared with you there are not synchronized. Google Drive, Dropbox and OneDrive are the supported cloud providers; other providers are not included.

See [validation and known limitations](VALIDATION.md) for technical acceptance requirements and remaining validation gaps.
