# Development and packaging

DriveSync is built with Rust, GTK4 and Libadwaita. This guide covers local builds,
Flatpak packaging and maintainer release procedures. For third-party applications
using the public session-bus API, start with the [D-Bus contract](DESKTOP_INTEGRATION.md)
instead. See [Contributing](../CONTRIBUTING.md) for contribution guidelines.

Run the commands below from the repository root. Rust tools run inside the
Flatpak SDK specified by `flatpak/com.rtosta.DriveSync.Devel.yml`; do not use host
Rust tools as a fallback. See [Validation](VALIDATION.md) for checks and test selection.

## Local builds

Build and install from a local checkout:

```sh
./scripts/packaging/install-user.sh normal
# Separate development installation:
./scripts/packaging/install-user.sh devel
```

The script prepares the required Flatpak build environment. Production and development variants share the same behavior (except the interface choice below and the [files it passes on](FILE_ACTIVATION.md)), permissions (except the one to do so), offline dependencies and personal credential setup. Application identity isolates account storage, Secret Service entries, D-Bus names and activation schemes. The Devel icon uses construction stripes to distinguish the installations visually.

### Plasma interface

The KDE Plasma interface in `plasma/` is packaged as `<app id>.Extension.Plasma`, an optional
extension with its own manifest, `flatpak/com.rtosta.DriveSync.Extension.Plasma.yml`. The
application manifests only declare where it is mounted (`/app/ui/Plasma`). It is built
on the installed application, so install that first:

```sh
./scripts/packaging/install-user.sh plasma        # extension of the normal installation
./scripts/packaging/install-user.sh plasma-devel  # extension of the Devel installation
```

Only the interface is compiled. The parts of Qt and KDE Frameworks that it loads are
copied from the KDE SDK by `plasma/flatpak/stage-runtime.py`, because the application's
GNOME runtime has neither. The Freedesktop base of that SDK must not be newer than the
one of the GNOME runtime. `scripts/packaging/check-plasma-extension.sh` checks an
installed extension without a display.

The service opens it in Plasma sessions and the GTK interface elsewhere. The Devel
installation can fix the interface for testing; the choice applies to the next window
and stays until changed, while production always follows the desktop:

```sh
flatpak run com.rtosta.DriveSync.Devel --interface=plasma   # or gtk, or auto
```

### Demonstration

To explore the interfaces without an account, the Devel build has a demonstration:

```sh
flatpak run com.rtosta.DriveSync.Devel --demo
```

It stops the Devel service, then serves fictional accounts in every state
(synchronizing, needing attention, synchronized, paused and needing sign-in) from
memory, without the Engine, Google or the user's folders. Actions answer as if they
succeeded; quitting discards them. Its home and configuration live in the Devel
cache under `drivesync-demo`, so the Devel profile's own setup is untouched. The
sign-in page is replaced by the project's website. The command stays attached to
the terminal until DriveSync quits.

### VS Code

`.vscode/launch.json` offers three configurations in Run and Debug, started with
F5: install a build, preview the checkout without installing it, or run the
installed application. Preview and run ask for the build, the interface and the
demonstration, through `scripts/packaging/dev-run.sh`. A preview stops the running
service of the same build and starts its own until the terminal is stopped; its
Plasma interface is the installed extension.

## Production Flatpak dependencies

Local production builds require Python 3.11 or later and Flatpak Builder.
Production dependencies are generated from the committed `Cargo.lock`:

```sh
flatpak run --command=flatpak-cargo-generator org.flatpak.Builder \
  Cargo.lock -o flatpak/cargo-sources.json
```

Regenerate and commit `flatpak/cargo-sources.json` whenever the lockfile changes.
Flatpak Builder downloads and verifies these archives before entering the build
sandbox; Cargo then builds with `--release --locked --offline` and no build-time
network permission. The application retains network access at runtime, has direct
access only to `~/DriveSync` and reaches other synchronization folders through the
Document Portal.

## Production source identity

The production manifest targets the tag selected by release preparation. Publish
that tag before building the manifest directly for Flathub. The release workflow
pins its source to the event's tag and commit. Local production installation uses
`scripts/packaging/prepare-flatpak-manifest.py --local` internally to build the current
checkout with the same offline dependencies. Pass `--profile devel` to prepare
the same local build for the separate development identity, and `--profile plasma` or
`--profile plasma-devel` to prepare the Plasma extension of either one.

Production manifests prepared by that script also set `DRIVESYNC_RELEASE_NOTICE`, which
makes both interfaces announce newer GitHub releases. The committed manifest leaves it
out, because a store such as Flathub delivers its own updates.

## Flathub checks

Strict Flathub package linting is also available on manual workflow runs through
`flathub_checks`; these submission checks are separate from automatic GitHub
bundle publication. The MetaInfo references published screenshots, but the exported
repository must also contain them as mirrored by the Flathub build infrastructure
(`--mirror-screenshots-url`). Without that mirror, repository linting reports
`appstream-screenshots-not-mirrored-in-ostree`; do not treat a successful offline
build as a completed Flathub submission check.

For local packaging checks without installation:

```sh
python3 scripts/packaging/prepare-flatpak-manifest.py --local --validate \
  --output _build/manifests/production-validation.json
flatpak run org.flatpak.Builder --user --force-clean \
  --repo=_build/production-repo _build/production-validation \
  _build/manifests/production-validation.json
flatpak run --command=flatpak-builder-lint org.flatpak.Builder \
  manifest flatpak/com.rtosta.DriveSync.yml
flatpak run --command=flatpak-builder-lint org.flatpak.Builder \
  builddir _build/production-validation
flatpak run --command=flatpak-builder-lint org.flatpak.Builder \
  repo _build/production-repo
```

See the [technical documentation index](README.md) for Engine architecture, development requirements, desktop integration and the test Harness.

## GitHub Releases

Release publication runs only when a `v*` tag is pushed. Supported tags are
`vMAJOR.MINOR.PATCH` and prereleases ending in `-alpha`, `-beta` or `-rc`,
optionally followed by a numeric counter such as `-alpha.1`. Numeric components
must not have leading zeros.

From a clean `main` checkout, prepare the next version locally:

```sh
python3 scripts/release/prepare-release.py 0.1.1
```

The version is defined once in `[workspace.package]` in `Cargo.toml`; both
packages inherit it. The script updates that value, synchronizes `Cargo.lock`
offline inside the installed Devel SDK, adds dated AppStream release entries
without requiring notes, and updates the source tags and
the version of the Plasma interface. Existing release history is preserved. It validates consistency and leaves the changes unstaged
for review and editing. It does not create commits or tags. Existing local tags
and versions that are not newer are refused. No remote is contacted or modified.

The existing Cargo cache defaults to `_build/cargo-home` when present, otherwise
`~/.cargo`; use `--cargo-home PATH` to select another cache. Missing SDKs,
extensions or offline dependencies are reported without automatic installation.
A preparation failure restores the release files. Git staging and references
are never changed.

Review the changes and optionally add release descriptions in both Production
and Devel MetaInfo XML files, keeping their release entries identical. Then run
the validation, staging, commit, tag and push commands printed by the script:


```sh
python3 .github/scripts/release_metadata.py v0.1.1
git add -- Cargo.toml Cargo.lock data/com.rtosta.DriveSync.metainfo.xml data/com.rtosta.DriveSync.Devel.metainfo.xml flatpak/com.rtosta.DriveSync.yml flatpak/com.rtosta.DriveSync.Devel.yml flatpak/com.rtosta.DriveSync.Extension.Plasma.yml plasma/CMakeLists.txt
git commit -m "chore(release): prepare 0.1.1"
git tag -a v0.1.1 -m "DriveSync 0.1.1"
git push --atomic origin main v0.1.1
```

The workflow validates workspace inheritance, the lockfile, the matching newest
AppStream entries, the source tags and the Plasma interface version. No notes file is required.

After validation, the release workflow runs the production Flatpak build,
formatting checks, Clippy, workspace tests and documentation checks in the SDK.
It then builds the Plasma extension on the packaged application and publishes
`DriveSync-{version}-x86_64.flatpak`, `DriveSync-KDE-Plasma-{version}-x86_64.zip` and
their `.sha256` files. The page explains which file each desktop needs and repeats the
MetaInfo description of the release, in English and Portuguese, before the list generated
by GitHub; `python3 .github/scripts/release_notes.py 0.1.1` shows it. Alpha, Beta and RC versions
are GitHub pre-releases; stable versions are regular releases. Validation on
`main`, pull requests to `main` and manual validation runs never publish a release.
