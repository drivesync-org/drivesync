"""Validate the shared Cargo, AppStream and Flathub release identity."""

import argparse
import os
from pathlib import Path
import re
import tomllib
import xml.etree.ElementTree as ET


TAG = re.compile(r"v(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)(?:-(alpha|beta|rc)(?:\.(0|[1-9][0-9]*))?)?")


def metadata(root, tag):
    if not TAG.fullmatch(tag):
        raise ValueError("Expected vMAJOR.MINOR.PATCH[-alpha[.N]|-beta[.N]|-rc[.N]], without leading zeros")
    version = tag[1:]
    workspace = tomllib.loads((root / "Cargo.toml").read_text())["workspace"]["package"]["version"]
    if workspace != version:
        raise ValueError(f"Workspace version {workspace!r} differs from tag version {version!r}")
    for manifest in ("Cargo.toml", "engine/Cargo.toml"):
        actual = tomllib.loads((root / manifest).read_text())["package"]["version"]
        if actual != {"workspace": True}:
            raise ValueError(f"{manifest}: package version must inherit the workspace version")
    lock = tomllib.loads((root / "Cargo.lock").read_text())
    for name in ("drivesync", "drivesync-engine"):
        packages = [p for p in lock["package"] if p["name"] == name and "source" not in p]
        if len(packages) != 1 or packages[0]["version"] != version:
            raise ValueError(f"Cargo.lock: inconsistent version for {name}")
    component = ET.parse(root / "data/com.rtosta.DriveSync.metainfo.xml").getroot()
    devel = ET.parse(root / "data/com.rtosta.DriveSync.Devel.metainfo.xml").getroot()
    if component.findtext("id") != "com.rtosta.DriveSync" or devel.findtext("id") != "com.rtosta.DriveSync.Devel":
        raise ValueError("MetaInfo must preserve Production and Devel application IDs")
    for field in ("name", "summary", "description", "project_license", "developer", "url", "releases"):
        if [ET.tostring(node) for node in devel.findall(field)] != [
            ET.tostring(node) for node in component.findall(field)
        ]:
            raise ValueError(f"Production and Devel MetaInfo differ in {field}")
    releases = component.findall("releases/release")
    matches = [r for r in releases if r.get("version") == version]
    if len(matches) != 1 or not releases or releases[0] is not matches[0]:
        raise ValueError("MetaInfo must have exactly one matching release, listed first")
    for manifest in ("com.rtosta.DriveSync.yml", "com.rtosta.DriveSync.UI.Plasma.yml"):
        source_tags = re.findall(r"^        tag: (\S+)\s*$", (root / "flatpak" / manifest).read_text(), re.M)
        if source_tags != [tag]:
            raise ValueError(f"{manifest}: Flathub source tag differs from the release tag")
    interface = re.findall(r"^project\(drivesync-plasma VERSION (\S+)", (root / "plasma/CMakeLists.txt").read_text(), re.M)
    if interface != [version.split("-")[0]]:
        raise ValueError("The Plasma interface version differs from the release version")
    return version, "-" in version


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("tag")
    args = parser.parse_args()
    root = Path(__file__).resolve().parents[2]
    try:
        version, prerelease = metadata(root, args.tag)
    except (ValueError, KeyError, OSError, ET.ParseError) as error:
        parser.exit(1, f"Release validation failed: {error}\n")
    output = f"version={version}\nprerelease={str(prerelease).lower()}\n"
    if os.environ.get("GITHUB_OUTPUT"):
        with open(os.environ["GITHUB_OUTPUT"], "a") as stream:
            stream.write(output)
    print(output, end="")


if __name__ == "__main__":
    main()
