#!/usr/bin/env python3
"""Regenerate the KDE Plasma gallery from the demonstration service's fictional accounts."""
import argparse
import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile
import time

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from common.compositor import run_headless

ROOT = Path(__file__).resolve().parents[2]
SDK = 'org.kde.Sdk//6.11'
SERVICE = 'com.rtosta.DriveSync.Devel'
BUILD = ROOT / '_build/plasma-gallery'
sys.dont_write_bytecode = True


def build():
    """Compile the interface against the KDE SDK, which already carries Qt and Frameworks."""
    script = (
        f'cmake -S "{ROOT}/plasma" -B "{BUILD}" -G Ninja -DCMAKE_BUILD_TYPE=Release'
        f' -DCMAKE_INSTALL_PREFIX="{BUILD}/install" -DDRIVESYNC_APP_ID={SERVICE} -DDRIVESYNC_GALLERY=ON'
        f' && cmake --build "{BUILD}" --target install'
    )
    BUILD.mkdir(parents=True, exist_ok=True)
    subprocess.run(
        ['flatpak', 'run', '--devel', '--unshare=network', f'--filesystem={ROOT}', '--command=sh', SDK, '-ec', script],
        check=True, stdout=subprocess.DEVNULL,
    )


def service_owns_name():
    reply = subprocess.run(
        ['gdbus', 'call', '--session', '--dest', 'org.freedesktop.DBus', '--object-path', '/org/freedesktop/DBus',
         '--method', 'org.freedesktop.DBus.NameHasOwner', SERVICE], capture_output=True, text=True)
    return 'true' in reply.stdout


def capture(output, language):
    """Runs on a private session bus: the user's own DriveSync is never reached."""
    locale = {'LANGUAGE': language, 'LANG': language + '.UTF-8', 'LC_ALL': language + '.UTF-8'}
    environment = [f'--env={name}={value}' for name, value in locale.items()]
    log_path = ROOT / '_build/screenshots' / f'plasma-{language}.log'
    log_path.parent.mkdir(parents=True, exist_ok=True)
    with log_path.open('w') as log, tempfile.TemporaryDirectory(prefix='.capture-', dir=output) as gallery:
        # Without a display the service cannot open an interface of its own. Its home,
        # shown in file paths, becomes /home/drivesync-demo inside the sandbox.
        service = subprocess.Popen(
            ['flatpak', 'run', *environment, '--unshare=network', '--no-talk-name=org.freedesktop.secrets',
             '--nosocket=wayland', '--nosocket=x11', '--nosocket=fallback-x11',
             '--command=sh', SERVICE, '-ec', 'export XDG_CACHE_HOME=/home; exec drivesync --demo'],
            stdout=log, stderr=subprocess.STDOUT, start_new_session=True,
        )
        try:
            deadline = time.monotonic() + 30
            while not service_owns_name():
                if service.poll() is not None or time.monotonic() >= deadline:
                    raise RuntimeError(f'O serviço de demonstração não iniciou. Consulte {log_path}')
                time.sleep(0.2)
            staging = Path(gallery)
            # Plasma's default fonts, which are not configured outside its session.
            settings = staging / 'kdeglobals'
            settings.write_text('[General]\nfont=Noto Sans,10\nsmallestReadableFont=Noto Sans,8\n')
            result = subprocess.run(
                ['flatpak', 'run', *environment, '--unshare=network', '--socket=wayland', '--socket=session-bus',
                 '--device=dri', f'--filesystem={ROOT}', f'--filesystem={staging}',
                 '--env=QT_QPA_PLATFORM=wayland', '--env=QT_SCALE_FACTOR=2',
                 f'--env=XDG_CONFIG_DIRS={staging}:/etc/xdg',
                 '--env=XDG_CURRENT_DESKTOP=KDE', '--env=KDE_SESSION_VERSION=6',
                 f'--env=DRIVESYNC_GALLERY_OUTPUT={staging}',
                 f'--command={BUILD}/install/bin/drivesync-plasma', SDK],
                stdout=log, stderr=subprocess.STDOUT, timeout=120,
            )
        finally:
            if service.poll() is None:
                os.killpg(service.pid, signal.SIGTERM)
                service.wait(timeout=30)
        if result.returncode:
            raise RuntimeError(f'A captura falhou. Consulte {log_path}')
        shots = json.loads((staging / 'manifest.json').read_text())['screenshots']
        for shot in shots:
            (staging / shot['file']).replace(output / shot['file'])
        (staging / 'manifest.json').replace(output / 'manifest.json')
        print(f'{len(shots)} screenshots atualizados em {output}', flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--language', choices=('pt_BR', 'en_US'), default='pt_BR', help='Idioma da interface (padrão: pt_BR).')
    parser.add_argument('--output', type=Path, help='Diretório de saída (padrão: data/screenshots/plasma/IDIOMA).')
    parser.add_argument('--on-bus', action='store_true', help=argparse.SUPPRESS)
    args = parser.parse_args()
    output = (args.output or ROOT / 'data/screenshots/plasma' / args.language).resolve()
    output.mkdir(parents=True, exist_ok=True)
    if args.on_bus:
        capture(output, args.language)
        return
    for needed in (SDK, SERVICE):
        if subprocess.run(['flatpak', 'info', needed], capture_output=True).returncode:
            raise RuntimeError(f'Instale {needed} antes de gerar a galeria do Plasma.')
    build()
    with tempfile.TemporaryDirectory(prefix='drivesync-screenshot-run-') as folder:
        command = ['dbus-run-session', '--', sys.executable, str(Path(__file__).resolve()), '--on-bus',
                   '--language', args.language, '--output', str(output)]
        if run_headless(command, Path(folder), monitor='2400x1800'):
            raise RuntimeError('A geração de screenshots falhou.')


if __name__ == '__main__':
    try:
        main()
    except (RuntimeError, subprocess.CalledProcessError, subprocess.TimeoutExpired, OSError) as error:
        sys.exit(str(error))
