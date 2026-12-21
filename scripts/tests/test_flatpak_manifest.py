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
        for excluded in (".git", "data/oauth", "target", "_build", ".flatpak-builder"):
            self.assertIn(excluded, source["skip"])
        self.assertEqual(module["sources"][1:], original_sources[1:])
        self.assertRegex(module["build-options"]["env"]["DRIVESYNC_BUILD_REVISION"], r"^[0-9a-f]{40}(-modified)?$")

    def with_plasma(self):
        manifest = copy.deepcopy(self.manifest)
        manifest["add-extensions"] = {"com.rtosta.DriveSync.UI.Plasma": {
            "directory": "ui/Plasma", "bundle": True, "subdirectories": True}}
        manifest["modules"] = [{"name": "plasma-dependencies", "modules": []}, *manifest["modules"], {
            "name": "drivesync-plasma",
            "sources": [{"type": "git", "url": "https://github.com/drivesync-org/drivesync.git", "tag": "v1.2.3"},
                        {"type": "script", "commands": ["true"]}],
        }]
        return manifest

    def test_plasma_is_built_from_the_same_revision_as_the_application(self):
        result = TOOL.prepare(self.with_plasma(), ROOT, local=False, tag="v1.2.3", commit="a" * 40)
        self.assertEqual([m["name"] for m in result["modules"]],
                         ["plasma-dependencies", "drivesync", "drivesync-plasma"])
        for module in result["modules"][1:]:
            self.assertEqual((module["sources"][0]["tag"], module["sources"][0]["commit"]), ("v1.2.3", "a" * 40))
        self.assertEqual(result["add-extensions"], {"com.rtosta.DriveSync.UI.Plasma": {
            "directory": "ui/Plasma", "bundle": True}})

        local = TOOL.prepare(self.with_plasma(), ROOT, local=True)["modules"]
        self.assertIn("plasma", local[1]["sources"][0]["skip"])
        self.assertNotIn("plasma", local[2]["sources"][0]["skip"])

    def test_plasma_can_be_left_out_and_still_be_mounted(self):
        for options in ({"plasma": False}, {"checks_only": True}):
            with self.subTest(options=options):
                result = TOOL.prepare(self.with_plasma(), ROOT, local=True, **options)
                self.assertEqual([m["name"] for m in result["modules"]], ["drivesync"])
                self.assertEqual(result["add-extensions"],
                                 {"com.rtosta.DriveSync.UI.Plasma": {"directory": "ui/Plasma"}})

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

    def test_devel_metadata_differs_only_in_application_identity(self):
        normal = "com.rtosta.DriveSync"
        devel = normal + ".Devel"
        for relative in ("flatpak/{}.yml", "data/{}.metainfo.xml"):
            self.assertEqual((ROOT / relative.format(normal)).read_text(),
                             (ROOT / relative.format(devel)).read_text().replace(devel, normal))
        self.assertEqual((ROOT / f"data/{normal}.desktop").read_text(),
                         (ROOT / f"data/{devel}.desktop").read_text()
                         .replace(devel, normal).replace("drivesync-devel;", "drivesync;"))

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
