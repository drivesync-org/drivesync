"""Exercise release gates without building the application or creating tags."""

import importlib.util
from pathlib import Path
import tempfile
import unittest

spec = importlib.util.spec_from_file_location("release_metadata", Path(__file__).with_name("release_metadata.py"))
release = importlib.util.module_from_spec(spec)
spec.loader.exec_module(release)


class ReleaseMetadataTests(unittest.TestCase):
    def fixture(self, root, version):
        (root / "engine").mkdir(exist_ok=True)
        (root / "data").mkdir(exist_ok=True)
        (root / "Cargo.toml").write_text(
            f'[workspace.package]\nversion = "{version}"\n[package]\nversion.workspace = true\n')
        (root / "engine/Cargo.toml").write_text('[package]\nversion.workspace = true\n')
        (root / "flatpak").mkdir(exist_ok=True)
        (root / "flatpak/com.rtosta.DriveSync.yml").write_text(f'        tag: v{version}\n')
        (root / "flatpak/com.rtosta.DriveSync.Extension.Plasma.yml").write_text(f'        tag: v{version}\n')
        (root / "plasma").mkdir(exist_ok=True)
        (root / "plasma/CMakeLists.txt").write_text(
            f'project(drivesync-plasma VERSION {version.partition("-")[0]} LANGUAGES CXX)\n')
        (root / "Cargo.lock").write_text("\n".join(
            f'[[package]]\nname = "{name}"\nversion = "{version}"\n'
            for name in ("drivesync", "drivesync-engine")
        ))
        self.xml = root / "data/com.rtosta.DriveSync.metainfo.xml"
        self.xml.write_text(f'''<component><id>com.rtosta.DriveSync</id><releases><release version="{version}">
          <description><p>New <em>release</em>.</p><p xml:lang="pt_BR">Tradução</p>
          <ul><li>First item</li></ul><ol><li>Second item</li></ol></description>
          </release><release version="0.0.1"/></releases></component>''')

        (root / "data/com.rtosta.DriveSync.Devel.metainfo.xml").write_text(
            self.xml.read_text().replace("<id>com.rtosta.DriveSync</id>", "<id>com.rtosta.DriveSync.Devel</id>")
        )

    def test_supported_versions_and_prereleases(self):
        for version in ("0.1.0", "0.1.1-alpha", "0.1.1-beta", "0.1.1-rc", "0.1.0-alpha.1", "0.1.0-beta.1", "0.1.0-rc.1", "12.3.4-rc.0"):
            with self.subTest(version=version), tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                self.fixture(root, version)
                actual, prerelease = release.metadata(root, "v" + version)
                self.assertEqual(actual, version)
                self.assertEqual(prerelease, "-" in version)

    def test_invalid_tags(self):
        for tag in ("0.1.0", "v01.1.0", "v0.1", "v0.1.0-alpha.", "v0.1.0-beta.01", "v0.1.0-dev.1", "v0.1.0+build.1", "v0.1.0\n", "v0.1.0;echo bad"):
            with self.subTest(tag=tag), self.assertRaises(ValueError):
                release.metadata(Path("/nonexistent"), tag)

    def test_inconsistent_metadata(self):
        mutations = {
            "Cargo.toml": '[workspace.package]\nversion = "0.2.0"\n[package]\nversion.workspace = true',
            "engine/Cargo.toml": '[package]\nversion = "0.2.0"',
            "flatpak/com.rtosta.DriveSync.yml": "        tag: v0.2.0\n",
            "flatpak/com.rtosta.DriveSync.Extension.Plasma.yml": "        tag: v0.2.0\n",
            "plasma/CMakeLists.txt": "project(drivesync-plasma VERSION 0.2.0 LANGUAGES CXX)\n",
            "Cargo.lock": '[[package]]\nname = "drivesync"\nversion = "0.2.0"',
            "data/com.rtosta.DriveSync.metainfo.xml": '<component><releases><release version="0.2.0"/></releases></component>',
        }
        for file, content in mutations.items():
            with self.subTest(file=file), tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                self.fixture(root, "0.1.0")
                (root / file).write_text(content)
                with self.assertRaises((ValueError, KeyError)):
                    release.metadata(root, "v0.1.0")

    def test_devel_metadata_drift(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            self.fixture(root, "0.1.0-alpha.1")
            path = root / "data/com.rtosta.DriveSync.Devel.metainfo.xml"
            path.write_text(path.read_text().replace("0.1.0-alpha.1", "0.1.0"))
            with self.assertRaises(ValueError):
                release.metadata(root, "v0.1.0-alpha.1")

    def test_release_notes_are_not_required(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            self.fixture(root, "0.1.0")
            for name in ("com.rtosta.DriveSync", "com.rtosta.DriveSync.Devel"):
                (root / f"data/{name}.metainfo.xml").write_text(
                    f'<component><id>{name}</id><releases><release version="0.1.0"/></releases></component>')
            self.assertEqual(release.metadata(root, "v0.1.0"), ("0.1.0", False))

    def test_missing_duplicate_and_old_releases(self):
        for entries in (
            '<release version="0.2.0"/>',
            '<release version="0.1.0"/><release version="0.1.0"/>',
            '<release version="0.2.0"/><release version="0.1.0"/>',
        ):
            with self.subTest(entries=entries), tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                self.fixture(root, "0.1.0")
                self.xml.write_text(f'<component><id>com.rtosta.DriveSync</id><releases>{entries}</releases></component>')
                (root / "data/com.rtosta.DriveSync.Devel.metainfo.xml").write_text(
                    self.xml.read_text().replace("<id>com.rtosta.DriveSync</id>", "<id>com.rtosta.DriveSync.Devel</id>")
                )
                with self.assertRaises((ValueError, KeyError)):
                    release.metadata(root, "v0.1.0")


if __name__ == "__main__":
    unittest.main()
