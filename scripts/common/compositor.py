"""Isolated Wayland compositor lifecycle for GTK checks and screenshots."""

import os
from pathlib import Path
import shutil
import signal
import subprocess
import time
import uuid


def run_headless(command, output, monitor="1280x960"):
    """Supply real compositor frames without borrowing the user's visible desktop."""
    for executable in ("dbus-run-session", "mutter"):
        if shutil.which(executable) is None:
            raise RuntimeError(f"--headless requires an installed {executable}")
    runtime = os.environ.get("XDG_RUNTIME_DIR")
    if not runtime:
        raise RuntimeError("--headless requires XDG_RUNTIME_DIR")
    display = "drivesync-gtk-" + uuid.uuid4().hex
    socket = Path(runtime) / display
    log_path = output / "compositor.log"
    with log_path.open("w") as log:
        compositor = subprocess.Popen(
            ["dbus-run-session", "--", "mutter", "--headless", "--no-x11",
             f"--wayland-display={display}", f"--virtual-monitor={monitor}"],
            stdout=log, stderr=subprocess.STDOUT, start_new_session=True,
        )
        try:
            deadline = time.monotonic() + 15
            while not socket.exists():
                if compositor.poll() is not None or time.monotonic() >= deadline:
                    raise RuntimeError(f"Isolated compositor did not start; see {log_path}")
                time.sleep(0.05)
            env = os.environ.copy()
            env["WAYLAND_DISPLAY"] = display
            return subprocess.run(command, env=env).returncode
        finally:
            # Only the process group created above belongs to this test run.
            try:
                os.killpg(compositor.pid, signal.SIGTERM)
            except ProcessLookupError:
                pass
            try:
                compositor.wait(timeout=10)
            except subprocess.TimeoutExpired:
                os.killpg(compositor.pid, signal.SIGKILL)
                compositor.wait()
            socket.unlink(missing_ok=True)
            Path(str(socket) + ".lock").unlink(missing_ok=True)
