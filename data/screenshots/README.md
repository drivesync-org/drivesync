# Application screenshots

Run `scripts/screenshots/screenshots.sh` from any directory to regenerate both `en_US/` and
`pt_BR/`. Use `--language en_US` or `--language pt_BR` for one language, and
`--output /absolute/path` for an alternate destination. The KDE Plasma gallery has
its own runner, described [below](#kde-plasma).

The runner uses the GNOME 51 Flatpak SDK and Rust extension from the development
manifest, an installed DriveSync Flatpak, an existing offline Cargo cache, and
Mutter's isolated headless compositor. It opens real GTK widgets with fictional
accounts and files in temporary XDG directories. Network and Secret Service
access are disabled. Fixtures are compiled only into the test executable.
Dialogs are rendered over their application window. These images demonstrate
the interface, not live provider synchronization.

| Capture | State | Flathub | Website |
| --- | --- | --- | --- |
| 01-dashboard-synchronized.png | Multiple synchronized accounts | Yes | Yes |
| 02-dashboard-syncing.png | Synchronization in progress | Yes | Yes |
| 03-account-details.png | Account synchronization details | Yes | Yes |
| 04-operation-history.png | Operation history | Yes | Yes |
| 05-conflict-list.png | Conflict list | No | Yes |
| 06-conflict-resolution.png | Conflict resolution | Yes | Yes |
| 07-duplicate-names.png | Duplicate names | No | Yes |
| 08-diagnostics.png | Diagnostics | No | Yes |
| 09-deletion-confirmation.png | Deletion confirmation | No | Yes |

Each language directory includes a generated manifest with image dimensions.
All personal details are fictional. The English and Portuguese galleries use
the same scenarios with translated sample names. No other languages are generated.

## KDE Plasma

Run `scripts/screenshots/capture-plasma.py --language en_US` (or `pt_BR`) to
regenerate `plasma/en_US/` and `plasma/pt_BR/`. It needs `org.kde.Sdk//6.11`, an
installed DriveSync Devel Flatpak, the Noto Sans font and Mutter. The interface is
compiled from this checkout with `DRIVESYNC_GALLERY`, which adds a guided tour of its real pages, and
reads the fictional accounts of the Devel demonstration (`--demo`) on a private
session bus without network access. Images show the window contents at double
scale, without the title bar that the desktop draws. The application does not package
this interface yet, so the MetaInfo leaves its images out.

| Capture | State | Flathub | Website |
| --- | --- | --- | --- |
| 01-overview.png | Overview of all accounts | No | Yes |
| 02-account-syncing.png | Account being synchronized | No | Yes |
| 03-recent-activity.png | Recent file activity | No | Yes |
| 04-problems.png | Problems that need attention | No | Yes |
| 05-conflict-resolution.png | Conflict resolution | No | Yes |
| 06-folders-and-options.png | Folders and synchronization options | No | Yes |
| 07-settings.png | Settings | No | Yes |
