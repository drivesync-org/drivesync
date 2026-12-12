# Development scripts

Run commands below from the repository root. Entry points also resolve project
resources relative to their own location, so they can be called from another directory.

```sh
./scripts/packaging/install-user.sh devel
python3 scripts/packaging/prepare-flatpak-manifest.py --help
python3 scripts/release/prepare-release.py --help
python3 scripts/harness/engine-harness.py --help
./scripts/screenshots/screenshots.sh --help
python3 -B -m unittest discover -s scripts/tests -p 'test_*.py'
```

See [Development](../docs/DEVELOPMENT.md) for installation and release procedures,
[Engine Harness](../docs/ENGINE_TEST_HARNESS.md) for scenario selection, and
[Validation](../docs/VALIDATION.md) for required checks and SDK setup. Commands
that invoke Rust tooling must run in the manifest Flatpak SDK. The installer
builds and installs the selected app; release preparation leaves editable,
unstaged files for manual commit and tagging. Use `--help` before running either command.

[Gallery instructions](../data/screenshots/README.md) describe screenshot output
and languages. GTK checks and screenshot capture share the isolated Wayland
compositor lifecycle in `common/compositor.py`.
