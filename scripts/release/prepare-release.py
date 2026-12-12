#!/usr/bin/env python3
"""Prepare a release commit and tag locally; never contact a Git remote."""

import argparse
from datetime import date
import importlib.util
from pathlib import Path
import re
import shlex
import subprocess
import sys
import tomllib


ROOT = Path(__file__).resolve().parents[2]
FILES = (
    "Cargo.toml", "Cargo.lock", "data/com.rtosta.DriveSync.metainfo.xml",
    "data/com.rtosta.DriveSync.Devel.metainfo.xml", "flatpak/com.rtosta.DriveSync.yml",
)


def load_tool(root, path):
    spec = importlib.util.spec_from_file_location(Path(path).stem, root / path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def git(root, *args):
    return subprocess.check_output(["git", *args], cwd=root, text=True).strip()


def version_key(version, pattern):
    match = pattern.fullmatch("v" + version)
    if match is None:
        raise ValueError("Expected MAJOR.MINOR.PATCH[-alpha.N|-beta.N|-rc.N], without a leading v")
    major, minor, patch, stage, number = match.groups()
    return (int(major), int(minor), int(patch),
            {"alpha": 0, "beta": 1, "rc": 2, None: 3}[stage], int(number or 0))


def replace_once(text, pattern, replacement):
    text, count = re.subn(pattern, replacement, text, flags=re.M)
    if count != 1:
        raise ValueError(f"Expected exactly one match for {pattern!r}, found {count}")
    return text


def update_files(root, version):
    path = root / "Cargo.toml"
    path.write_text(replace_once(
        path.read_text(), r'(\[workspace\.package\]\nversion = ")[^"]+("\n)',
        lambda m: m[1] + version + m[2],
    ))
    kind = "development" if "-" in version else "stable"
    entry = f'    <release version="{version}" date="{date.today().isoformat()}" type="{kind}"/>\n'
    for name in FILES[2:4]:
        path = root / name
        path.write_text(replace_once(path.read_text(), r"^  <releases>\n", lambda _: "  <releases>\n" + entry))
    path = root / FILES[4]
    text = path.read_text()
    # A commit pin from an older release must not override the new tag. The new
    # release commit cannot be embedded in its own contents without a hash cycle.
    text = re.sub(r"^        commit: [0-9a-f]{40}\n", "", text, flags=re.M)
    path.write_text(replace_once(text, r"^        tag: \S+\s*$", lambda _: "        tag: v" + version))


def update_lockfile(root, cargo_home=None):
    manifest = (root / "flatpak/com.rtosta.DriveSync.Devel.yml").read_text()
    sdk = re.search(r"^sdk: (\S+)$", manifest, re.M).group(1)
    branch = re.search(r"^runtime-version: ['\"]?([^'\"\n]+)", manifest, re.M).group(1)
    rust_path = re.search(r"^  append-path: (\S+)$", manifest, re.M).group(1)
    sdk_ref = f"{sdk}//{branch}"
    installation = None
    for candidate in ("--user", "--system"):
        if subprocess.run(["flatpak", "info", candidate, sdk_ref],
                          stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL).returncode == 0:
            installation = candidate
            break
    if installation is None:
        raise ValueError(f"Required SDK {sdk_ref} is not installed; no components were installed")
    cache = root / "_build/cargo-home"
    cargo_home = Path(cargo_home).expanduser().resolve() if cargo_home else (
        cache if cache.is_dir() else Path.home() / ".cargo"
    )
    if not cargo_home.is_dir():
        raise ValueError(f"Cargo cache not found: {cargo_home}")
    script = (f'export PATH={shlex.quote(rust_path)}:"$PATH"; '
              f'cd {shlex.quote(str(root))} && '
              'cargo update --offline --workspace')
    subprocess.run([
        "flatpak", "run", installation, "--command=sh", f"--filesystem={root}",
        f"--filesystem={cargo_home}", f"--env=CARGO_HOME={cargo_home}",
        sdk_ref, "-c", script,
    ], check=True, stdout=subprocess.DEVNULL)


def prepare(root, version, cargo_home=None):
    validator = load_tool(root, ".github/scripts/release_metadata.py")
    key = version_key(version, validator.TAG)
    if git(root, "branch", "--show-current") != "main":
        raise ValueError("Switch to main before preparing a release")
    if git(root, "status", "--porcelain", "--untracked-files=all"):
        raise ValueError("The repository must be clean, including untracked files")
    tag = "v" + version
    if git(root, "tag", "--list", tag):
        raise ValueError(f"Local tag {tag} already exists; no references were changed")
    old = tomllib.loads((root / "Cargo.toml").read_text())["workspace"]["package"]["version"]
    if key <= version_key(old, validator.TAG):
        raise ValueError(f"Version must be newer than {old}")
    git(root, "var", "GIT_AUTHOR_IDENT")
    git(root, "var", "GIT_COMMITTER_IDENT")
    head = git(root, "rev-parse", "HEAD")
    original = {name: (root / name).read_bytes() for name in FILES}
    try:
        update_files(root, version)
        update_lockfile(root, cargo_home)
        validator.metadata(root, tag)
        load_tool(root, "scripts/packaging/prepare-flatpak-manifest.py").check_cargo_sources(root)
        git(root, "diff", "--check")
        changed = set(git(root, "diff", "--name-only").splitlines())
        if not changed or not changed <= set(FILES):
            raise ValueError(f"Unexpected release changes: {sorted(changed)}")
        git(root, "add", "--", *FILES)
        git(root, "commit", "-m", f"chore(release): prepare {version}", "-m",
            "Synchronize the workspace version, lockfile, AppStream releases and Flathub source tag. "
            "Publication and release notes are handled by GitHub Actions after a manual push.")
    except Exception:
        if git(root, "rev-parse", "HEAD") == head:
            git(root, "restore", "--staged", "--", *FILES)
            for name, contents in original.items():
                (root / name).write_bytes(contents)
            print("Preparation failed; release files and staging were restored. No tag was created.", file=sys.stderr)
        else:
            print("HEAD changed during preparation; retained the commit and files for review. No tag was created.", file=sys.stderr)
        raise
    commit = git(root, "rev-parse", "HEAD")
    if git(root, "status", "--porcelain", "--untracked-files=all"):
        raise ValueError(f"Commit {commit} was created but the repository is dirty; no tag was created")
    try:
        git(root, "tag", "-a", tag, commit, "-m", f"DriveSync {version}")
    except subprocess.CalledProcessError:
        print(f"Commit {commit} was retained; tag creation failed. Nothing was pushed.", file=sys.stderr)
        raise
    return commit, tag


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("version", help="For example: 0.1.0-alpha.2")
    parser.add_argument("--cargo-home", type=Path, help="Existing offline Cargo cache visible to the SDK")
    args = parser.parse_args()
    try:
        commit, tag = prepare(ROOT, args.version, args.cargo_home)
    except (ValueError, KeyError, OSError, subprocess.CalledProcessError) as error:
        parser.exit(1, f"Release preparation failed: {error}\n")
    print(f"Prepared local commit: {commit}\nLocal tag: {tag}\nNothing was pushed.\n"
          f"Publish manually:\n  git push --atomic origin main {tag}")


if __name__ == "__main__":
    sys.dont_write_bytecode = True
    main()
