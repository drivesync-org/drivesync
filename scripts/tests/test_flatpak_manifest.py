"""Regression checks for production sources and local/release build isolation."""

import copy
import importlib.util
import json
from pathlib import Path
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[2]
SPEC = importlib.util.spec_from_file_location("flatpak_manifest", ROOT / "scripts/packaging/prepare-flatpak-manifest.py")
TOOL = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(TOOL)


class FlatpakManifestTests(unittest.TestCase):
    def setUp(self):
        self.manifest = {"modules": [{
            "name": "drivesync", "build-options": {"env": {}},
            "build-commands": ["cargo build --release --locked --offline"],
            "sources": [{"type": "git", "url": "https://github.com/drivesync-org/drivesync.git", "tag": "v0.1.0-alpha.1"},
                        {"type": "inline", "contents": "vendored dependency"}],
        }]}

    def test_local_checkout_excludes_credentials_and_build_outputs(self):
        original_sources = copy.deepcopy(self.manifest["modules"][0]["sources"])
        result = TOOL.prepare(self.manifest, ROOT, local=True)
        module = result["modules"][0]
        source = module["sources"][0]
        self.assertEqual(source["type"], "dir")
        self.assertEqual(source["path"], str(ROOT))
        for excluded in (".git", "data/oauth", "target", "_build", ".flatpak-builder", "plasma"):
            self.assertIn(excluded, source["skip"])
        self.assertEqual(module["sources"][1:], original_sources[1:])
        self.assertRegex(module["build-options"]["env"]["DRIVESYNC_BUILD_REVISION"], r"^[0-9a-f]{40}(-modified)?$")

    def test_the_extension_itself_is_mounted(self):
        # flatpak-builder adds "subdirectories" to the manifest it prints.
        self.manifest["add-extensions"] = {"com.rtosta.DriveSync.Extension.Plasma": {
            "directory": "ui/Plasma", "autodelete": True, "subdirectories": True}}
        result = TOOL.prepare(self.manifest, ROOT, local=True)
        self.assertEqual(result["add-extensions"], {"com.rtosta.DriveSync.Extension.Plasma": {
            "directory": "ui/Plasma", "autodelete": True}})

    def test_the_application_has_the_flathub_branch_and_its_extension_uses_it(self):
        result = TOOL.prepare(self.manifest, ROOT, local=True)
        self.assertEqual(result["default-branch"], "stable")
        self.assertIn("\nruntime-version: stable\n",
                      (ROOT / "flatpak/com.rtosta.DriveSync.Extension.Plasma.yml").read_text())

    def extension(self):
        return {"id": "com.rtosta.DriveSync.Extension.Plasma", "runtime": "com.rtosta.DriveSync",
                "modules": [{
                    "name": "drivesync-plasma",
                    "config-opts": ["-DCMAKE_BUILD_TYPE=Release", "-DDRIVESYNC_APP_ID=com.rtosta.DriveSync"],
                    "sources": [{"type": "git", "url": "https://github.com/drivesync-org/drivesync.git", "tag": "v1.2.3"}],
                }]}

    def test_release_pins_the_plasma_extension_like_the_application(self):
        result = TOOL.prepare_extension(self.extension(), ROOT, local=False, tag="v1.2.3", commit="a" * 40)
        source = result["modules"][0]["sources"][0]
        self.assertEqual((source["tag"], source["commit"]), ("v1.2.3", "a" * 40))
        self.assertEqual(result["id"], "com.rtosta.DriveSync.Extension.Plasma")
        with self.assertRaises(ValueError):
            TOOL.prepare_extension(self.extension(), ROOT, local=False, tag="v1.2.3", commit=None)

    def test_devel_plasma_extension_belongs_to_the_devel_application(self):
        result = TOOL.prepare_extension(self.extension(), ROOT, local=True, devel=True)
        module = result["modules"][0]
        self.assertEqual(result["id"], "com.rtosta.DriveSync.Devel.Extension.Plasma")
        self.assertEqual(result["runtime"], "com.rtosta.DriveSync.Devel")
        self.assertIn("-DDRIVESYNC_APP_ID=com.rtosta.DriveSync.Devel", module["config-opts"])
        self.assertEqual(module["sources"][0]["path"], str(ROOT))
        self.assertNotIn("plasma", module["sources"][0]["skip"])

    def test_the_contract_version_is_the_same_everywhere(self):
        contract = (ROOT / "plasma/compat").read_text().strip()
        self.assertIn(f"INTERFACE_CONTRACT: u32 = {contract};", (ROOT / "src/service/interface.rs").read_text())
        for name in ("com.rtosta.DriveSync.yml", "com.rtosta.DriveSync.Devel.yml"):
            self.assertIn(f"    version: '{contract}'\n", (ROOT / "flatpak" / name).read_text())
        self.assertIn(f"\nbranch: '{contract}'\n",
                      (ROOT / "flatpak/com.rtosta.DriveSync.Extension.Plasma.yml").read_text())

    def test_unnumbered_alpha_tag_can_be_packaged(self):
        result = TOOL.prepare(self.manifest, ROOT, local=False, tag="v0.1.1-alpha", commit="a" * 40)
        self.assertEqual(result["modules"][0]["sources"][0]["tag"], "v0.1.1-alpha")

    def test_release_pins_tag_and_commit_without_local_sources(self):
        result = TOOL.prepare(self.manifest, ROOT, local=False, tag="v1.2.3-rc.1", commit="a" * 40, validate=True)
        module = result["modules"][0]
        self.assertEqual(module["sources"][0]["commit"], "a" * 40)
        self.assertEqual(module["sources"][0]["tag"], "v1.2.3-rc.1")
        self.assertNotIn("path", module["sources"][0])
        self.assertEqual(module["build-options"]["env"]["DRIVESYNC_BUILD_REVISION"], "a" * 40)
        self.assertIn("cargo build --release --locked --offline", module["build-commands"])
        for command in module["build-commands"]:
            if command.startswith("cargo ") and not command.startswith("cargo fmt"):
                self.assertIn("--offline", command)

    def test_sdk_checks_do_not_build_or_install_the_production_package(self):
        result = TOOL.prepare(self.manifest, ROOT, local=False,
                              tag="v1.2.3", commit="a" * 40, checks_only=True)
        commands = result["modules"][0]["build-commands"]
        self.assertIn("cargo test --locked --offline --workspace", commands)
        self.assertIn("python3 -B scripts/tests/check-session-bus.py", commands)
        self.assertFalse(any(command.startswith(("cargo build", "install ")) for command in commands))

    def test_packaging_does_not_run_sdk_checks(self):
        result = TOOL.prepare(self.manifest, ROOT, local=False,
                              tag="v1.2.3", commit="a" * 40)
        self.assertEqual(result["modules"][0]["build-commands"],
                         ["cargo build --release --locked --offline"])

    def test_standalone_manifests_keep_translations_in_the_application(self):
        for local in (True, False):
            with self.subTest(local=local):
                manifest = copy.deepcopy(self.manifest)
                manifest["separate-locales"] = True
                result = TOOL.prepare(manifest, ROOT, local=local,
                                      tag="v1.2.3", commit="a" * 40)
                self.assertIs(result["separate-locales"], False)

    def test_release_rejects_unpinned_or_malformed_identity(self):
        for tag, commit in (("main", "a" * 40), ("v1.0.0", None), ("v01.0.0", "a" * 40), ("v1.0.0", "short")):
            with self.subTest(tag=tag, commit=commit), self.assertRaises(ValueError):
                TOOL.prepare(copy.deepcopy(self.manifest), ROOT, local=False, tag=tag, commit=commit)

    def test_devel_metadata_differs_only_in_application_identity_and_forwarding(self):
        normal = "com.rtosta.DriveSync"
        devel = normal + ".Devel"
        # Only Devel hands files over to the other application, never the regular one.
        forwarding = (
            "  # Both applications declare the same file types: files of the regular one go to it.\n"
            f"  - --talk-name={normal}\n"
        )
        manifest = (ROOT / f"flatpak/{devel}.yml").read_text()
        self.assertEqual(manifest.count(forwarding), 1)
        self.assertEqual((ROOT / f"flatpak/{normal}.yml").read_text(),
                         manifest.replace(forwarding, "").replace(devel, normal))
        self.assertEqual((ROOT / f"data/{normal}.metainfo.xml").read_text(),
                         (ROOT / f"data/{devel}.metainfo.xml").read_text().replace(devel, normal))
        self.assertEqual((ROOT / f"data/{normal}.desktop").read_text(),
                         (ROOT / f"data/{devel}.desktop").read_text()
                         .replace(devel, normal).replace("drivesync-devel;", "drivesync;"))

    def test_only_standalone_production_bundles_announce_new_releases(self):
        variable = "DRIVESYNC_RELEASE_NOTICE"
        for app_id, announced in (("com.rtosta.DriveSync", True), ("com.rtosta.DriveSync.Devel", False)):
            for key in ("id", "app-id"):
                with self.subTest(app_id=app_id, key=key):
                    manifest = {key: app_id, **copy.deepcopy(self.manifest)}
                    result = TOOL.prepare(manifest, ROOT, local=False, tag="v1.2.3", commit="a" * 40)
                    self.assertEqual(variable in result["modules"][0]["build-options"]["env"], announced)
            # A store builds the committed manifest and delivers its own updates.
            self.assertNotIn(variable, (ROOT / f"flatpak/{app_id}.yml").read_text())

    def test_current_generated_sources_match_lockfile(self):
        TOOL.check_cargo_sources(ROOT)

    def test_stale_generated_sources_are_rejected(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "flatpak").mkdir()
            (root / "Cargo.lock").write_text('''[[package]]
name = "example"
version = "1.0.0"
source = "registry+https://github.com/rust-lang/crates.io-index"
checksum = "expected"
''')
            (root / "flatpak/cargo-sources.json").write_text(json.dumps([{
                "type": "archive", "dest": "cargo/vendor/example-1.0.0",
                "url": "https://static.crates.io/crates/example/example-1.0.0.crate", "sha256": "stale",
            }]))
            with self.assertRaisesRegex(ValueError, "regenerate"):
                TOOL.check_cargo_sources(root)


if __name__ == "__main__":
    unittest.main()
