import importlib.util
from pathlib import Path
import tempfile
import unittest


spec = importlib.util.spec_from_file_location("release_notes", Path(__file__).with_name("release_notes.py"))
module = importlib.util.module_from_spec(spec)
spec.loader.exec_module(module)

RELEASE = """
    <release version="1.2.3" type="stable">
      <description>
        <p>One summary.</p>
        <p xml:lang="pt_BR">Um resumo.</p>
        <ul>
          <li>First
            change.</li>
          <li xml:lang="pt_BR">Primeira mudança.</li>
        </ul>
      </description>
    </release>"""


class ReleaseNotesTests(unittest.TestCase):
    def notes(self, releases, version="1.2.3"):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "data").mkdir()
            (root / "data/com.rtosta.DriveSync.metainfo.xml").write_text(
                f"<component><releases>{releases}</releases></component>")
            return module.notes(root, version)

    def test_separates_the_languages_of_the_requested_release(self):
        older = '<release version="1.2.2"><description><p>Older.</p></description></release>'
        english, portuguese = self.notes(RELEASE + older).split("## Em português")
        self.assertTrue(english.startswith("One summary.\n\n## Which file to download"))
        self.assertIn("## What's new\n\n- First change.\n", english)
        self.assertIn("Um resumo.", portuguese)
        self.assertIn("- Primeira mudança.\n", portuguese)
        self.assertNotIn("mudança", english)
        self.assertNotIn("Older", english + portuguese)

    def test_explains_the_downloads_without_a_description(self):
        text = self.notes('<release version="1.2.3"/>')
        self.assertIn("| KDE Plasma | `DriveSync-KDE-Plasma-1.2.3-x86_64.zip` |", text)
        self.assertIn("| GNOME and others | `DriveSync-1.2.3-x86_64.flatpak` |", text)
        self.assertNotIn("What's new", text)

    def test_requires_the_release(self):
        with self.assertRaisesRegex(ValueError, "no release 9.9.9"):
            self.notes(RELEASE, "9.9.9")


if __name__ == "__main__":
    unittest.main()
