<p align="center">
  <img src="data/icons/hicolor/scalable/apps/com.rtosta.DriveSync.svg" width="128" alt="DriveSync icon">
</p>

<h1 align="center">DriveSync</h1>

<p align="center"><strong>Your Google Drive, Dropbox and OneDrive files on your Linux computer.</strong></p>

<p align="center">
  <a href="https://drivesync-org.github.io/">Website</a> ·
  <a href="https://github.com/drivesync-org/drivesync/releases/latest">Download</a> ·
  <a href="docs/USER_GUIDE.md">User guide</a> ·
  <a href="#report-a-problem">Report a problem</a>
</p>

DriveSync keeps folders on your computer and in the cloud up to date with each other. Change a file in one place and it changes in the other. It is free and open source.

<p align="center">
  <img src="data/screenshots/en_US/01-dashboard-synchronized.png" width="45%" alt="DriveSync on GNOME, showing four synchronized accounts">
  <img src="data/screenshots/kde-plasma.png" width="45%" alt="DriveSync with the KDE Plasma theme, showing the Home page and five accounts">
</p>

## What you can do

- Use several Google Drive, Dropbox and OneDrive accounts at the same time.
- Synchronize a whole account, one of its folders or several folders that you select.
- Save disk space by downloading files only when you open them.
- Download large files without starting over: if the connection drops, DriveSync continues from where it stopped.
- Open Google Docs, Sheets and Slides in your browser, straight from your folder.
- Choose which version to keep when a file changes in two places.
- Leave it running in the background and check what is happening at any time.

> DriveSync is new. Keep a backup of your important files.

## Install

You need a 64-bit Intel or AMD computer with [Flatpak](https://flatpak.org/setup/).

1. Open the [download page](https://github.com/drivesync-org/drivesync/releases/latest) and get the file that ends with **.flatpak**.
2. Open a terminal in the folder where you saved it.
3. Run these two commands, replacing `VERSION` with the number in the file name:

   ```sh
   flatpak remote-add --user --if-not-exists flathub https://dl.flathub.org/repo/flathub.flatpakrepo
   flatpak install --user ./DriveSync-VERSION-x86_64.flatpak
   ```

## Add your account

Open DriveSync from the application menu, add an account and follow the steps on the screen.

- **Dropbox and OneDrive:** just sign in with your browser. OneDrive was tested with personal Microsoft accounts; work and school accounts can also sign in.
- **Google Drive:** the first time, you also create a free personal access key on Google's website. It takes about five minutes, and the [step-by-step guide](docs/GOOGLE_CREDENTIALS.md) shows how.

## Update

DriveSync tells you when there is a new version. Choose **Quit** in DriveSync, download the new file and install it the same way. Your accounts and settings are kept.

If you have version 0.1.0 or 0.1.1, see [how to remove the old version](docs/USER_GUIDE.md#update-or-uninstall) after updating. The separate download for KDE Plasma no longer exists: the same file now works on every desktop.

## Extras for your desktop

These are optional. DriveSync works without them.

### GNOME: top bar

The [GNOME Shell extension](https://github.com/drivesync-org/gnome-shell) shows the status of your accounts in the top bar. While a file downloads, a small panel shows the progress and lets you stop it. It can also ask you there before files go to the trash.

<p align="center">
  <img src="docs/images/gnome-shell-download.png" width="60%" alt="A small panel below the GNOME clock with the name of a file, its progress at 41% and the icons to stop the download or hide the panel">
</p>

### GNOME: file manager

The [Files (Nautilus) extension](https://github.com/drivesync-org/nautilus) shows the logo of Google Drive or Dropbox on your synchronized folders, in the colors of your theme. Small icons show what is synchronized, in progress, only online or in need of attention.

<p align="center">
  <img src="docs/images/nautilus-folders.png" width="80%" alt="Three DriveSync folders in the GNOME file manager: two with the Google Drive logo and one with the Dropbox logo, each with an icon that shows its status">
</p>

### KDE Plasma: file manager

The [Dolphin extension](https://github.com/drivesync-org/dolphin) shows the same logos and status icons in the KDE Plasma file manager. You can also open DriveSync from the menu of a folder.

<p align="center">
  <img src="docs/images/dolphin-folders.png" width="80%" alt="Three DriveSync folders in Dolphin: two with the Google Drive logo and one with the Dropbox logo, each with an icon that shows its status">
</p>

Open a file that is only online and follow the download on its icon:

<p align="center">
  <img src="docs/images/dolphin-on-demand.gif" width="80%" alt="A video with a cloud icon is opened in Dolphin, shows a download arrow and then becomes a normal file with a green check">
</p>

## Need help?

The [user guide](docs/USER_GUIDE.md) explains each feature, the current limitations and how to uninstall.

## Report a problem

1. Open the [problem reports page](https://github.com/drivesync-org/drivesync/issues) and choose **New issue**. You need a free GitHub account.
2. Tell us what you did, what you expected and what happened instead. A screenshot helps.
3. Include your Linux distribution, your desktop (such as GNOME or KDE Plasma) and the DriveSync version, shown in **About DriveSync**.

Do not include passwords, access keys or private files. You can suggest improvements on the same page.

## Support DriveSync

I develop DriveSync in my spare time. If it is useful to you, you can support it through
[GitHub Sponsors](https://github.com/sponsors/rafatosta),
[Ko-fi](https://ko-fi.com/rafaeltosta),
[PayPal](https://www.paypal.com/donate/?business=E7R4BVR45GRC2),
[Wise](https://wise.com/pay/me/rafaelt2487) or
[Pix (Brazil)](https://nubank.com.br/pagar/3c3r2/LS2hiJJKzv).

## License

Copyright (C) 2026 Rafael Tosta Santos. DriveSync is distributed under the [GNU General Public License, version 3.0 only](LICENSE).

DriveSync is an independent project and is not affiliated with Google, Dropbox or Microsoft.
