#!/usr/bin/env python3
"""Derive local/CI manifests for the application or its Plasma extension without editing the originals."""

import argparse
import json
from pathlib import Path
import re
import shutil
import subprocess
import tomllib


ROOT = Path(__file__).resolve().parents[2]
MANIFESTS = {
    "normal": "com.rtosta.DriveSync.yml",
    "devel": "com.rtosta.DriveSync.Devel.yml",
    "plasma": "com.rtosta.DriveSync.Extension.Plasma.yml",
    "plasma-devel": "com.rtosta.DriveSync.Extension.Plasma.yml",
}
CHECKS = [
    "cargo fmt --all --check",
    "cargo clippy --locked --offline --workspace --all-targets -- -D warnings",
    "cargo test --locked --offline --workspace",
    "python3 -B scripts/tests/check-session-bus.py",
    "cargo doc --locked --offline --workspace --no-deps --document-private-items",
    "cargo test --locked --offline --workspace --doc",
]


def check_cargo_sources(root):
    """Reject stale or missing registry archives before a build starts."""
    lock = tomllib.loads((root / "Cargo.lock").read_text())
    expected = {}
    for package in lock["package"]:
        source = package.get("source")
        if source is None:
            continue
        if source != "registry+https://github.com/rust-lang/crates.io-index":
            raise ValueError("Review the Cargo source checker before adding non-crates.io dependencies")
        name, version = package["name"], package["version"]
        expected[f"cargo/vendor/{name}-{version}"] = (
            f"https://static.crates.io/crates/{name}/{name}-{version}.crate",
            package["checksum"],
        )
    sources = json.loads((root / "flatpak/cargo-sources.json").read_text())
    actual = {s["dest"]: (s["url"], s["sha256"]) for s in sources if s["type"] == "archive"}
    if actual != expected:
        raise ValueError("cargo-sources.json differs from Cargo.lock; regenerate with flatpak-cargo-generator")


def pin_source(module, root, *, local, tag, commit):
    """Point the module at the checkout or the release commit and return its revision."""
    source = module["sources"][0]
    if source["type"] != "git" or source["url"] != "https://github.com/drivesync-org/drivesync.git":
        raise ValueError("Expected the official production Git source")
    if local:
        module["sources"][0] = {
            "type": "dir",
            "path": str(root),
            "skip": [".git", "data/oauth", "target", "_build", ".flatpak-builder", "__pycache__"],
        }
        revision = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=root, text=True).strip()
        if subprocess.check_output(["git", "status", "--porcelain", "--untracked-files=no"], cwd=root):
            revision += "-modified"
        return revision
    else:
        if not re.fullmatch(r"v(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)(?:-(alpha|beta|rc)(?:\.(0|[1-9][0-9]*))?)?", tag or ""):
            raise ValueError("Invalid release tag")
        if not re.fullmatch(r"[0-9a-f]{40}", commit or ""):
            raise ValueError("A release requires its full Git commit")
        source.update(tag=tag, commit=commit)
        return commit


def prepare(manifest, root, *, local, tag=None, commit=None, validate=False, checks_only=False):
    # Standalone bundles do not distribute the separate Locale extension.
    manifest["separate-locales"] = False
    # The branch that Flathub gives to applications; flatpak-builder defaults to "master".
    manifest["default-branch"] = "stable"
    for extension in manifest.get("add-extensions", {}).values():
        # flatpak-builder --show-manifest reports "autodelete" as "subdirectories" too,
        # which would make Flatpak look for extensions below this one.
        extension.pop("subdirectories", None)
    module = next(m for m in manifest["modules"] if m["name"] == "drivesync")
    revision = pin_source(module, root, local=local, tag=tag, commit=commit)
    module["build-options"]["env"]["DRIVESYNC_BUILD_REVISION"] = revision
    if not manifest.get("id", manifest.get("app-id", "")).endswith(".Devel"):
        # No store updates these bundles, so the application announces new releases itself.
        module["build-options"]["env"]["DRIVESYNC_RELEASE_NOTICE"] = "1"
    if local:
        # The Plasma interface has its own manifest, so editing it keeps the compiled application.
        module["sources"][0]["skip"].append("plasma")
    if checks_only:
        module["build-commands"] = CHECKS.copy()
    elif validate:
        module["build-commands"] = CHECKS + module["build-commands"]
    return manifest


def prepare_extension(manifest, root, *, local, tag=None, commit=None, devel=False):
    """The Plasma interface, built for the installed application of either identity."""
    module = next(m for m in manifest["modules"] if m["name"] == "drivesync-plasma")
    pin_source(module, root, local=local, tag=tag, commit=commit)
    if devel:
        application = manifest["runtime"]
        manifest["runtime"] = application + ".Devel"
        manifest["id"] = manifest["id"].replace(application, manifest["runtime"], 1)
        option = "-DDRIVESYNC_APP_ID="
        module["config-opts"] = [
            option + manifest["runtime"] if value.startswith(option) else value
            for value in module["config-opts"]
        ]
    return manifest


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--local", action="store_true", help="Build the current checkout")
    mode.add_argument("--tag", help="Build a published release tag")
    parser.add_argument("--profile", choices=tuple(MANIFESTS), default="normal")
    parser.add_argument("--commit", help="Commit resolved from the release tag")
    checks = parser.add_mutually_exclusive_group()
    checks.add_argument("--validate", action="store_true", help="Include SDK tests and lint checks")
    checks.add_argument("--checks-only", action="store_true", help="Run SDK checks without packaging the application")
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    if args.local and args.commit:
        parser.error("--commit is only valid with --tag")
    extension = args.profile.startswith("plasma")
    if extension and (args.validate or args.checks_only):
        parser.error("SDK checks only apply to the application")
    try:
        check_cargo_sources(ROOT)
        builder = ["flatpak-builder"] if shutil.which("flatpak-builder") else ["flatpak", "run", "org.flatpak.Builder"]
        manifest = json.loads(subprocess.check_output(
            builder + ["--show-manifest", str(ROOT / "flatpak" / MANIFESTS[args.profile])], text=True
        ))
        if extension:
            manifest = prepare_extension(manifest, ROOT, local=args.local, tag=args.tag, commit=args.commit, devel=args.profile == "plasma-devel")
        else:
            manifest = prepare(manifest, ROOT, local=args.local, tag=args.tag, commit=args.commit, validate=args.validate, checks_only=args.checks_only)
    except (ValueError, subprocess.CalledProcessError) as error:
        parser.exit(1, f"Manifest preparation failed: {error}\n")
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(json.dumps(manifest, indent=2) + "\n")


if __name__ == "__main__":
    main()
