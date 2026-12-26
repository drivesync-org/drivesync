"""Check that generated icons match their sources."""

from pathlib import Path
import subprocess
import sys
import unittest


ROOT = Path(__file__).resolve().parents[2]


class IconTests(unittest.TestCase):
    def test_generated_icons_are_up_to_date(self):
        result = subprocess.run(
            [sys.executable, "-B", str(ROOT / "scripts/icons/build-icons.py"), "--check"],
            capture_output=True, text=True)
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_every_icon_is_referenced_by_the_mime_catalog(self):
        catalog = (ROOT / "data/mime/com.rtosta.DriveSync.xml").read_text()
        for icon in (ROOT / "data/icons/hicolor/scalable/mimetypes").glob("*.svg"):
            name = icon.name.removesuffix(".svg").removesuffix("-symbolic")
            self.assertIn(f'<icon name="{name}"/>', catalog, icon.name)

    def test_status_icons_use_only_what_the_plasma_panel_draws(self):
        # Qt ignores these elements, so the parts of the icon overlap in the panel.
        icons = list((ROOT / "data/icons/hicolor/scalable/status").glob("*-tray-*.svg"))
        self.assertEqual(len(icons), 4)
        for icon in icons:
            self.assertNotRegex(icon.read_text(), r"clip-?path|mask|<use|<filter", icon.name)


if __name__ == "__main__":
    unittest.main()
