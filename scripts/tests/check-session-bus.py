#!/usr/bin/env python3
"""Run the tests that need their own D-Bus daemon, each one in its own process.

GLib's test bus is not reliable when several start in one process, so an ordinary
`cargo test` ignores them. Tests that use the default session bus instead get a private
one, never the user's. Requires `dbus-run-session`, present in the GNOME SDK.
"""

import json
from pathlib import Path
import re
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[2]
MARKED = re.compile(
    r'#\[ignore = "requires an isolated session bus"\]\s*(?:#\[[^\]]*\]\s*)*(?:async )?fn (\w+)')
TIMEOUT = 60


def marked_tests(source):
    """Names of the functions ignored because of the bus."""
    return [name for path in sorted(source.rglob("*.rs")) for name in MARKED.findall(path.read_text())]


def select(marked, listing):
    """Full test names, refusing to leave out a marked test that was renamed or not compiled."""
    available = [line.removesuffix(": test") for line in listing.splitlines() if line.endswith(": test")]
    selected = []
    for name in marked:
        matches = [test for test in available if test.endswith("::" + name)]
        if len(matches) != 1:
            raise RuntimeError(f"Expected exactly one test named {name}: {matches}")
        selected += matches
    if not selected:
        raise RuntimeError("No test is marked as requiring a session bus")
    return selected


def executable():
    build = subprocess.run(
        ["cargo", "test", "--locked", "--offline", "--package", "drivesync", "--no-run",
         "--message-format=json"],
        cwd=ROOT, text=True, stdout=subprocess.PIPE, check=True)
    for line in build.stdout.splitlines():
        event = json.loads(line)
        if event.get("reason") == "compiler-artifact" and event["profile"]["test"] and event.get("executable"):
            return event["executable"]
    raise RuntimeError("Cargo did not report the application test executable")


def main():
    binary = executable()
    listing = subprocess.check_output([binary, "--ignored", "--list"], text=True)
    failed = []
    tests = select(marked_tests(ROOT / "src"), listing)
    for test in tests:
        try:
            result = subprocess.run(
                ["dbus-run-session", "--", binary, test, "--exact", "--ignored", "--nocapture"],
                text=True, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=TIMEOUT)
            passed = result.returncode == 0 and "test result: ok. 1 passed" in result.stdout
            output = result.stdout
        except subprocess.TimeoutExpired as error:
            passed = False
            output = f"{(error.stdout or b'').decode(errors='replace')}\nNo answer in {TIMEOUT} s"
        print(f"{'PASS' if passed else 'FAIL'} {test}", flush=True)
        if not passed:
            failed.append(test)
            print(output, flush=True)
    print(f"{len(tests) - len(failed)}/{len(tests)} session bus tests passed", flush=True)
    return bool(failed)


if __name__ == "__main__":
    sys.exit(main())
