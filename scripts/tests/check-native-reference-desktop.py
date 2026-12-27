#!/usr/bin/env python3
"""Check desktop metadata in an isolated MIME database; never change user defaults."""
import configparser
import os
from pathlib import Path
import shutil
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[2]
GOOGLE = (('document', 'dsgdoc'), ('spreadsheet', 'dsgsheet'),
          ('presentation', 'dsgslides'), ('form', 'dsgform'), ('drawing', 'dsgdraw'))
# Provider MIME, suffix, local MIME and icon category of each reference.
TYPES = [(f'application/vnd.google-apps.{category}', suffix,
          f'application/x-drivesync-google-{category}', category) for category, suffix in GOOGLE]
TYPES.append(('application/vnd.drivesync.document', 'dsdbxdoc',
              'application/x-drivesync-dropbox-document', 'document'))
TYPES.append(('application/vnd.drivesync.notebook', 'dsone',
              'application/x-drivesync-onenote-notebook', 'document'))

with tempfile.TemporaryDirectory(prefix='drivesync-native-mime-') as directory:
    root = Path(directory)
    mime = root / 'share/mime'
    (mime / 'packages').mkdir(parents=True)
    shutil.copy(ROOT / 'data/mime/com.rtosta.DriveSync.xml', mime / 'packages/drivesync.xml')
    subprocess.run(['update-mime-database', str(mime)], check=True, capture_output=True)
    environment = dict(os.environ, XDG_DATA_DIRS=str(root / 'share') + ':/usr/share')
    for provider_mime, suffix, local_mime, icon in TYPES:
        # MIME discovery is not descriptor authorization; parser/Engine tests validate that schema.
        content = ('DriveSync native reference\n{"source":{"method":"OpenRemote",'
                   '"mime_type":"' + provider_mime + '"}}\n')
        for name in (f'file.{suffix}', f'content-only-{suffix}'):
            path = root / name
            path.write_text(content)
            result = subprocess.check_output(
                ['gio', 'info', '-a', 'standard::content-type,standard::icon', str(path)],
                env=environment, text=True)
            assert local_mime in result, result
            assert f'com.rtosta.DriveSync-{icon}' in result, result
        print(f'{suffix}: MIME and icon recognized with and without suffix')
    # Dropbox references take their type from the extension that replaced the original one.
    content = ('DriveSync native reference\n{"source":{"method":"OpenRemote",'
               '"mime_type":"application/vnd.drivesync.document"}}\n')
    for suffix, expected in (
        *((suffix, 'dropbox-document') for suffix in ('dspaper', 'dspapert', 'dsweb')),
        *((suffix, f'google-{category}') for category, suffix in GOOGLE[:3]),
    ):
        path = root / f'dropbox.{suffix}'
        path.write_text(content)
        result = subprocess.check_output(['gio', 'info', '-a', 'standard::content-type', str(path)],
                                         env=environment, text=True)
        assert f'application/x-drivesync-{expected}' in result, result
    print('Dropbox references: MIME recognized by the extension')
    for name, content, expected in (
        ('real.html', '<!doctype html><html>user content</html>', 'text/html'),
        ('file.dsync', 'DriveSync placeholder\n{}\n', 'application/x-drivesync-placeholder'),
    ):
        path = root / name
        path.write_text(content)
        result = subprocess.check_output(['gio', 'info', '-a', 'standard::content-type', str(path)],
                                         env=environment, text=True)
        assert expected in result, result
    # Real placeholders carry magic; suffix classification must survive that sniffing.
    cloud_types = {
        'pdf': ('pdf',), 'image': ('png', 'jpeg', 'JPEG'), 'audio': ('flac',),
        'video': ('mp4',), 'archive': ('tar.gz',), 'document': ('docx',),
        'spreadsheet': ('xlsx',), 'presentation': ('odp',), 'text': ('txt',),
        'html': ('html', 'htm', 'HTML'), 'code': ('rs', 'py', 'tsx'),
        'ebook': ('epub', 'mobi'), 'font': ('ttf', 'woff2'),
    }
    for category, suffixes in cloud_types.items():
        for suffix in suffixes:
            path = root / f'file.{suffix}.dsync'
            path.write_text('DriveSync placeholder\n{}\n')
            result = subprocess.check_output(
                ['gio', 'info', '-a', 'standard::content-type,standard::icon', str(path)],
                env=environment, text=True)
            expected = f'application/x-drivesync-cloud-{category}'
            assert expected in result, result
            assert f'com.rtosta.DriveSync-cloud-{category}' in result, result
            for profile in ('', '.Devel'):
                desktop = configparser.ConfigParser(interpolation=None)
                desktop.read(ROOT / f'data/com.rtosta.DriveSync{profile}.desktop')
                assert expected in desktop['Desktop Entry']['MimeType'].split(';')
        print(f'{category}: cloud MIME, icon and activation handler recognized')
    for profile in ('', '.Devel'):
        app_id = f'com.rtosta.DriveSync{profile}'
        desktop = configparser.ConfigParser(interpolation=None)
        desktop.read(ROOT / f'data/{app_id}.desktop')
        assert desktop['Desktop Entry'].getboolean('DBusActivatable')
        assert f'x-scheme-handler/drivesync{"-devel" if profile else ""}' in desktop['Desktop Entry']['MimeType']
        service = configparser.ConfigParser(interpolation=None)
        service.read(ROOT / f'data/dbus/{app_id}.service')
        assert service['D-BUS Service']['Name'] == app_id
        assert service['D-BUS Service']['Exec'] == '/app/bin/drivesync --service'
        manifest = (ROOT / f'flatpak/{app_id}.yml').read_text()
        assert f'/app/share/dbus-1/services/{app_id}.service' in manifest
        subprocess.run(['desktop-file-validate', str(ROOT / f'data/com.rtosta.DriveSync{profile}.desktop')], check=True)
print('Desktop metadata passed; installed Nautilus/portal activation remains a separate check.')
