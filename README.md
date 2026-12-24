<p align="center">
  <img src="data/icons/hicolor/scalable/apps/com.rtosta.DriveSync.svg" width="128" alt="DriveSync icon">
</p>

<h1 align="center">DriveSync</h1>

<p align="center"><strong>Cloud file synchronization for Linux.</strong></p>

<p align="center">
  <a href="https://drivesync-org.github.io/">Website</a> ·
  <a href="https://github.com/drivesync-org/drivesync/releases">Releases</a> ·
  <a href="https://github.com/drivesync-org/drivesync/issues">Feedback</a>
</p>

DriveSync is a free and open-source desktop application for keeping your local files in sync with the cloud. It supports Google Drive and Dropbox. Connect multiple accounts, choose which folders to synchronize and monitor their status from a single application.

DriveSync follows GNOME design guidelines. An optional extension adds a native KDE Plasma interface, and DriveSync can also be used on other Linux desktops with compatible system services.

> **Early release:** DriveSync is young software. Keep backups of important files, as with any synchronization tool.

## Features

- Synchronize multiple accounts independently.
- Choose local and remote folders, with bidirectional, download-only or upload-only synchronization.
- Save disk space with on-demand files and open Google Workspace documents in your browser.
- Review conflicts and send supported deletions to the trash.
- Monitor synchronization status, transfers and recent activity.
- Keep synchronization running in the background, subject to desktop permissions.
- Add optional [GNOME Shell](https://github.com/drivesync-org/gnome-shell) and [Nautilus](https://github.com/drivesync-org/nautilus) extensions. DriveSync works without them.
- Use a [native interface on KDE Plasma](docs/USER_GUIDE.md#kde-plasma-interface).

## Install

DriveSync runs on **x86_64 Linux** with [Flatpak](https://flatpak.org/setup/). It is not on Flathub yet, so download the file for your desktop from [GitHub Releases](https://github.com/drivesync-org/drivesync/releases/latest):

| Your desktop | File |
| --- | --- |
| KDE Plasma | `DriveSync-KDE-Plasma-<version>-x86_64.zip` |
| GNOME and others | `DriveSync-<version>-x86_64.flatpak` |

**KDE Plasma:** extract the whole ZIP file and open `install.sh`. If your file manager asks, choose to execute it. It installs DriveSync and its Plasma interface.

**GNOME and others:** in the download folder, replace `<version>` with the version you downloaded and run:

```sh
flatpak remote-add --user --if-not-exists flathub https://dl.flathub.org/repo/flathub.flatpakrepo
flatpak install --user ./DriveSync-<version>-x86_64.flatpak
```

Then open DriveSync from the application menu. Google accounts need your own Google OAuth credentials; the application guides you through setup, and the [Google credentials guide](docs/GOOGLE_CREDENTIALS.md) explains each step. Dropbox accounts only need a sign-in in the browser.

### Update

These packages do not update by themselves. DriveSync shows a notice in the sidebar when a new version is available. Close it with **Quit**, download the new file and install it the same way. Your accounts and settings are kept. After updating from 0.1.0 or 0.1.1 without the KDE Plasma installer, [remove the previous version](docs/USER_GUIDE.md#update-or-uninstall) once.

The [user guide](docs/USER_GUIDE.md) also covers checksums, removal and synchronization behavior.

## Current limitations

Google Drive and Dropbox are the supported services. Each account uses one local and remote folder pair. On-demand downloads and Google Workspace documents require internet access. GNOME is the primary desktop target. KDE Plasma has its own interface, but Dolphin integration is not included yet.

See the [user guide](docs/USER_GUIDE.md) for requirements and synchronization behavior.

## Build on DriveSync

DriveSync keeps synchronizing in the background, and other programs on your computer can talk to it. Developers can use this to create their own tools around DriveSync, for example:

- a desktop widget or panel indicator that shows whether your files are up to date;
- a file-manager extension that marks synchronized folders and files;
- a different window for managing accounts, folders, conflicts and deletions.

These tools do not need to know how DriveSync works inside. The [DriveSync API guide](docs/DBUS_API.md) describes everything they can use. Nothing is shared outside your computer. Simple status tools only see folder and file names when you enable **Share Synchronization Details** in Preferences, while a full management tool can act on your accounts like DriveSync itself, so install only tools you trust.

## Contributing

For builds, see [Development](docs/DEVELOPMENT.md). To contribute feedback, translations, documentation or code, see [Contributing](CONTRIBUTING.md) and the [documentation index](docs/README.md).

## Feedback

[Report a problem or suggest an improvement](https://github.com/drivesync-org/drivesync/issues). Include your DriveSync version and reproduction steps; do not share credentials or private files.

## Support development

DriveSync is free and open source, developed and maintained in my spare time. You can support its development through:

| Method | Link |
| --- | --- |
| GitHub Sponsors | [Sponsor on GitHub](https://github.com/sponsors/rafatosta) |
| Ko-fi | [Support on Ko-fi](https://ko-fi.com/rafaeltosta) |
| PayPal | [Donate with PayPal](https://www.paypal.com/donate/?business=E7R4BVR45GRC2) |
| Wise | [Donate with Wise](https://wise.com/pay/me/rafaelt2487) |
| Pix (Brazil) | [Donate with Pix](https://nubank.com.br/pagar/3c3r2/LS2hiJJKzv) |

All contributions are voluntary.

## License

Copyright (C) 2026 Rafael Tosta Santos.

DriveSync is distributed under the [GNU General Public License, version 3.0 only (GPL-3.0-only)](LICENSE).

DriveSync is an independent project and is not affiliated with Google.
