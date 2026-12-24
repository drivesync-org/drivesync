"""Write the page of a GitHub release from its MetaInfo entry."""

import argparse
from pathlib import Path
import xml.etree.ElementTree as ET


REPOSITORY = "https://github.com/drivesync-org/drivesync"
LANGUAGE = "{http://www.w3.org/XML/1998/namespace}lang"

# Release pages keep every line break, so each paragraph stays on one line.
DOWNLOADS = """\
## Which file to download

| Your desktop | File |
| --- | --- |
| KDE Plasma | `{plasma}` |
| GNOME and others | `{app}` |

**KDE Plasma:** extract the whole ZIP file and open `install.sh`. It installs DriveSync and its Plasma interface.

**GNOME and others:** install the file with Flatpak:

```sh
flatpak install --user ./{app}
```

See the [installation guide]({repository}/blob/{tag}/docs/USER_GUIDE.md#download-and-installation).
"""

DOWNLOADS_PT_BR = """\
**Qual arquivo baixar:** no KDE Plasma, baixe o `{plasma}`, extraia o ZIP inteiro e abra o `install.sh`, que instala o DriveSync e a interface Plasma. No GNOME e nos demais ambientes, baixe o `{app}`.
"""


def description(release, language):
    """The paragraphs and list items of a release in one language, as Markdown."""
    def text(tag):
        return [" ".join("".join(node.itertext()).split())
                for node in release.findall(f"description//{tag}") if node.get(LANGUAGE) == language]
    return "\n\n".join(text("p")), "\n".join(f"- {item}" for item in text("li"))


def notes(root, version):
    component = ET.parse(root / "data/com.rtosta.DriveSync.metainfo.xml").getroot()
    release = next((r for r in component.findall("releases/release") if r.get("version") == version), None)
    if release is None:
        raise ValueError(f"MetaInfo has no release {version}")
    values = {
        "app": f"DriveSync-{version}-x86_64.flatpak",
        "plasma": f"DriveSync-KDE-Plasma-{version}-x86_64.zip",
        "repository": REPOSITORY,
        "tag": f"v{version}",
    }
    summary, changes = description(release, None)
    translated_summary, translated_changes = description(release, "pt_BR")
    sections = [
        summary,
        DOWNLOADS.format(**values),
        changes and f"## What's new\n\n{changes}",
        "## Em português",
        translated_summary,
        DOWNLOADS_PT_BR.format(**values),
        translated_changes,
    ]
    return "\n\n".join(section.strip() for section in sections if section) + "\n"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("version", help="For example: 0.1.1")
    args = parser.parse_args()
    try:
        print(notes(Path(__file__).resolve().parents[2], args.version), end="")
    except (ValueError, OSError, ET.ParseError) as error:
        parser.exit(1, f"Release notes failed: {error}\n")


if __name__ == "__main__":
    main()
