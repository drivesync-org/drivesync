#!/usr/bin/env python3
"""Copy the parts of Qt and KDE Frameworks that the Plasma interface loads into its extension.

DriveSync runs on the GNOME runtime, which has neither. They are taken already compiled
from the KDE SDK that builds the interface, so both always come from the same versions.
"""

import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys

SOURCES = Path(__file__).resolve().parents[1]

# Loaded by name at run time, so no import or library dependency leads to them.
PLUGINS = (
    "iconengines",
    "imageformats/libqgif.so",
    "imageformats/libqico.so",
    "imageformats/libqjpeg.so",
    "imageformats/libqsvg.so",
    "imageformats/libqwebp.so",
    # Colors of the style below.
    "kf6/kirigami/platform/org.kde.desktop.so",
    "kf6/kwindowsystem",
    "kiconthemes6",
    "platforminputcontexts",
    "platforms/libqoffscreen.so",
    "platforms/libqwayland.so",
    "platforms/libqxcb.so",
    # File dialogs of the desktop, through its portal.
    "platformthemes/libqxdgdesktopportal.so",
    "styles/breeze6.so",
    "wayland-decoration-client",
    "wayland-graphics-integration-client",
    "wayland-shell-integration",
    "xcbglintegrations",
)
# Qt Quick Controls style selected in main.cpp.
STYLE = "org/kde/desktop"
# Qt Quick Controls names every style it could load; only its two fallbacks are kept.
UNUSED_STYLES = ("FluentWinUI3", "Imagine", "Material", "Universal")

# The GNOME runtime provides the remaining dependencies, in the same or newer versions.
LIBRARIES = re.compile(r"lib(Qt6|KF6|[Kk]irigami|icu)")

# Wording of the standard buttons, dialogs and components.
CATALOGS = (
    "kcolorscheme6.mo",
    "kconfig6_qt.qm",
    "kcoreaddons6_qt.qm",
    "ki18n6.mo",
    "kiconthemes6.mo",
    "kirigami-addons6.mo",
    "kwidgetsaddons6_qt.qm",
    "libkirigami6_qt.qm",
    "qqc2desktopstyle_qt.qm",
    "sonnet6_qt.qm",
)
QT_CATALOGS = ("qt", "qtbase", "qtdeclarative")


def output(*command):
    return subprocess.run(command, check=True, stdout=subprocess.PIPE, text=True).stdout


def qt_path(name):
    return Path(output("qtpaths", "--query", f"QT_INSTALL_{name}").strip())


def copy(source, target):
    target.parent.mkdir(parents=True, exist_ok=True)
    shutil.copy(source, target)


def stage_qml(root):
    """Copy the QML modules imported by the interface and by its style."""
    qml = qt_path("QML")
    modules = set()
    for origin in (SOURCES / "qml", qml / STYLE):
        imports = json.loads(output(qt_path("LIBEXECS") / "qmlimportscanner",
                                    "-rootPath", origin, "-importPath", qml))
        for module in imports:
            if "path" in module:
                modules.add(Path(module["path"]))
            elif module["type"] == "module" and module["name"] != "com.rtosta.DriveSync.Plasma":
                raise RuntimeError(f"The SDK has no QML module {module['name']}")
    for module in sorted(modules):
        name = module.relative_to(qml)
        if name.parts[:2] == ("QtQuick", "Controls") and set(name.parts) & set(UNUSED_STYLES):
            continue
        for directory, folders, files in os.walk(module):
            # A folder with its own qmldir is another module, copied only if imported.
            folders[:] = [f for f in folders if not (Path(directory) / f / "qmldir").exists()]
            for file in files:
                if not file.endswith(".qmltypes"):
                    source = Path(directory) / file
                    copy(source, root / "lib/qt6/qml" / source.relative_to(qml))


def stage_plugins(root):
    plugins = qt_path("PLUGINS")
    for name in PLUGINS:
        source = plugins / name
        if not source.exists():
            raise RuntimeError(f"The SDK has no Qt plugin {name}")
        for file in source.rglob("*.so") if source.is_dir() else (source,):
            copy(file, root / "lib/qt6/plugins" / file.relative_to(plugins))


def stage_libraries(root):
    """Copy the libraries of everything staged so far; ldd resolves the whole graph."""
    objects = [root / "libexec/drivesync-plasma", *(root / "lib/qt6").rglob("*.so")]
    for name, path in re.findall(r"^\s*(\S+) => (/\S+)", output("ldd", *objects), re.M):
        if LIBRARIES.match(name) and not (root / "lib" / name).exists():
            copy(path, root / "lib" / name)


def stage_translations(root):
    """Copy the catalogs of the languages the interface itself is translated to."""
    for folder in (SOURCES / "po").iterdir():
        if not folder.is_dir():
            continue
        language = folder.name
        for catalog in CATALOGS:
            name = Path(language, "LC_MESSAGES", catalog)
            source = Path("/usr/share/locale") / name
            if not source.exists():
                raise RuntimeError(f"{source} is missing; install the {language} translations of the KDE SDK"
                                   " (org.kde.Sdk.Locale)")
            copy(source, root / "share/locale" / name)
        for catalog in QT_CATALOGS:
            name = f"{catalog}_{language}.qm"
            copy(qt_path("TRANSLATIONS") / name, root / "share/qt6/translations" / name)


def stage_licenses(root):
    source = Path("/usr/share/licenses/kde")
    shutil.copytree(source, root / "share/licenses/kde", dirs_exist_ok=True, symlinks=False)
    shutil.copytree(source.parent / "freedesktop-sdk/icu", root / "share/licenses/icu", dirs_exist_ok=True)


def main():
    root = Path(sys.argv[1])
    stage_qml(root)
    stage_plugins(root)
    stage_libraries(root)
    stage_translations(root)
    stage_licenses(root)


if __name__ == "__main__":
    main()
