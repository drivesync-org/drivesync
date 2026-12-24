"""Exercise editable release preparation without changing Git history or staging."""

import importlib.util
from pathlib import Path
import shutil
import re
import tempfile
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]
SPEC = importlib.util.spec_from_file_location("prepare_release", ROOT / "scripts/release/prepare-release.py")
TOOL = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(TOOL)


class PrepareReleaseTests(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory()
        self.addCleanup(self.directory.cleanup)
        self.root = Path(self.directory.name)
        for name in (*TOOL.FILES, "engine/Cargo.toml", ".github/scripts/release_metadata.py",
                     "scripts/packaging/prepare-flatpak-manifest.py", "flatpak/cargo-sources.json"):
            path = self.root / name
            path.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(ROOT / name, path)
        # Fixtures must remain stable after the real project advances its version.
        path = self.root / "Cargo.toml"
        path.write_text(TOOL.replace_once(
            path.read_text(), r'(\[workspace\.package\]\nversion = ")[^"]+("\n)',
            lambda m: m[1] + "0.1.0-alpha.1" + m[2]))
        path = self.root / "Cargo.lock"
        text = path.read_text()
        for name in ("drivesync", "drivesync-engine"):
            text = TOOL.replace_once(text, rf'(name = "{name}"\nversion = ")[^"]+("\n)',
                                     lambda m: m[1] + "0.1.0-alpha.1" + m[2])
        path.write_text(text)
        for name in TOOL.FILES[2:4]:
            path = self.root / name
            path.write_text(re.sub(r"<releases>.*?</releases>",
                                   '<releases>\n    <release version="0.1.0-alpha.1"/>\n  </releases>',
                                   path.read_text(), flags=re.S))
        for name in TOOL.FILES[4:7]:
            path = self.root / name
            path.write_text(re.sub(r"^        tag: \S+$", "        tag: v0.1.0-alpha.1",
                                   path.read_text(), flags=re.M))
        path = self.root / "plasma/CMakeLists.txt"
        path.write_text(TOOL.replace_once(path.read_text(), r"^(project\(drivesync-plasma VERSION )\S+",
                                         lambda m: m[1] + "0.1.0"))
        self.git("init", "-b", "main")
        self.git("config", "user.name", "Release test")
        self.git("config", "user.email", "release@example.invalid")
        self.git("config", "commit.gpgsign", "false")
        self.git("config", "tag.gpgsign", "false")
        self.git("add", ".")
        self.git("commit", "-m", "Fixture")
        self.initial = self.git("rev-parse", "HEAD")
        self.original = {name: (self.root / name).read_bytes() for name in TOOL.FILES}
        self.cache = patch.object(TOOL, "update_lockfile", side_effect=self.update_lock)
        self.cache.start()
        self.addCleanup(self.cache.stop)

    def git(self, *args):
        return TOOL.git(self.root, *args)

    def update_lock(self, root, cargo_home):
        path = root / "Cargo.lock"
        text = path.read_text()
        for name in ("drivesync", "drivesync-engine"):
            text = TOOL.replace_once(
                text, rf'(name = "{name}"\nversion = ")[^"]+("\n)',
                lambda m: m[1] + "0.1.0-alpha.2" + m[2])
        path.write_text(text)

    def test_prerelease_order_allows_alpha_without_a_counter(self):
        validator = TOOL.load_tool(self.root, ".github/scripts/release_metadata.py")
        versions = ["0.1.1-alpha", "0.1.1-alpha.0", "0.1.1-alpha.1", "0.1.1-beta", "0.1.1-beta.0", "0.1.1-rc", "0.1.1"]
        keys = [TOOL.version_key(version, validator.TAG) for version in versions]
        self.assertTrue(all(left < right for left, right in zip(keys, keys[1:])))

    def test_prepares_editable_files_without_git_mutations(self):
        real_git = TOOL.git

        def read_only_git(root, *args):
            self.assertIn(args[0], ("branch", "status", "tag", "diff"))
            if args[0] == "tag":
                self.assertEqual(args[1], "--list")
            return real_git(root, *args)

        # Reading the status may refresh file times in the index, so its entries are compared.
        index_before = self.git("ls-files", "--stage")
        with patch.object(TOOL, "git", side_effect=read_only_git):
            tag = TOOL.prepare(self.root, "0.1.0-alpha.2")
        self.assertEqual(tag, "v0.1.0-alpha.2")
        self.assertEqual(self.git("rev-parse", "HEAD"), self.initial)
        self.assertEqual(self.git("tag", "--list"), "")
        self.assertEqual(self.git("diff", "--cached", "--name-only"), "")
        self.assertEqual(self.git("ls-files", "--stage"), index_before)
        # The interface keeps the numeric version both prereleases lead to.
        self.assertEqual(set(self.git("diff", "--name-only").splitlines()),
                         set(TOOL.FILES) - {"plasma/CMakeLists.txt"})
        validator = TOOL.load_tool(self.root, ".github/scripts/release_metadata.py")
        self.assertEqual(validator.metadata(self.root, tag), ("0.1.0-alpha.2", True))
        for name in TOOL.FILES[2:4]:
            path = self.root / name
            self.assertIn('version="0.1.0-alpha.1"', path.read_text())
            path.write_text(path.read_text().replace('type="development"/>',
                            'type="development"><description><p>Release details.</p></description></release>', 1))
        self.assertEqual(validator.metadata(self.root, tag), ("0.1.0-alpha.2", True))

    def test_a_new_version_reaches_the_plasma_interface(self):
        TOOL.update_files(self.root, "0.2.0-beta.1")
        self.assertIn("project(drivesync-plasma VERSION 0.2.0 ",
                      (self.root / "plasma/CMakeLists.txt").read_text())
        for name in ("com.rtosta.DriveSync.yml", "com.rtosta.DriveSync.Extension.Plasma.yml"):
            self.assertEqual((self.root / "flatpak" / name).read_text().count("tag: v0.2.0-beta.1"), 1)

    def test_refuses_dirty_worktree_including_untracked_files(self):
        (self.root / "untracked.txt").write_text("keep")
        with self.assertRaisesRegex(ValueError, "clean"):
            TOOL.prepare(self.root, "0.1.0-alpha.2")
        self.assertEqual((self.root / "untracked.txt").read_text(), "keep")
        self.assertEqual(self.git("rev-parse", "HEAD"), self.initial)

    def test_refuses_existing_tag_and_non_main_branch(self):
        self.git("tag", "v0.1.0-alpha.2")
        with self.assertRaisesRegex(ValueError, "already exists"):
            TOOL.prepare(self.root, "0.1.0-alpha.2")
        self.git("checkout", "-b", "other")
        with self.assertRaisesRegex(ValueError, "main"):
            TOOL.prepare(self.root, "0.1.0-alpha.3")

    def test_refuses_invalid_or_non_increasing_versions(self):
        for version in ("v0.1.0-alpha.2", "0.1.0-alpha.1", "0.0.9", "0.1.0-alpha.02", "x;echo bad"):
            with self.subTest(version=version), self.assertRaises(ValueError):
                TOOL.prepare(self.root, version)
        self.assertEqual(self.git("status", "--porcelain"), "")

    def test_sdk_failure_restores_files_without_commit_or_tag(self):
        with patch.object(TOOL, "update_lockfile", side_effect=ValueError("SDK unavailable")):
            with self.assertRaisesRegex(ValueError, "SDK unavailable"):
                TOOL.prepare(self.root, "0.1.0-alpha.2")
        self.assertEqual(self.git("rev-parse", "HEAD"), self.initial)
        self.assertEqual(self.git("tag", "--list"), "")
        self.assertEqual(self.git("status", "--porcelain"), "")
        for name, contents in self.original.items():
            self.assertEqual((self.root / name).read_bytes(), contents)

    def test_validation_failure_restores_all_release_changes(self):
        with patch.object(TOOL, "update_lockfile"):
            with self.assertRaisesRegex(ValueError, "Cargo.lock"):
                TOOL.prepare(self.root, "0.1.0-alpha.2")
        self.assertEqual(self.git("status", "--porcelain"), "")
        self.assertEqual(self.git("rev-parse", "HEAD"), self.initial)
        self.assertEqual(self.git("tag", "--list"), "")

    def test_replaces_a_previous_flathub_commit_pin(self):
        path = self.root / "flatpak/com.rtosta.DriveSync.yml"
        path.write_text(path.read_text().replace("        tag:", "        commit: " + "a" * 40 + "\n        tag:"))
        TOOL.update_files(self.root, "0.1.0-alpha.2")
        self.assertNotIn("        commit:", path.read_text())
        self.assertIn("        tag: v0.1.0-alpha.2", path.read_text())



if __name__ == "__main__":
    unittest.main()
