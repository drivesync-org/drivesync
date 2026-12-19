#!/bin/sh
# Extracts the strings of the Plasma interface into po/drivesync-plasma.pot.
# Its catalogs are separate from the "drivesync" domain of the GTK interface.
# After running it, update each catalog with:
#   msgmerge -U po/<language>/drivesync-plasma.po po/drivesync-plasma.pot
set -eu
cd "$(dirname "$0")"
pot=po/drivesync-plasma.pot
keywords="-ki18n:1 -ki18nc:1c,2 -ki18np:1,2 -ki18ncp:1c,2,3"
common="--from-code=UTF-8 --add-comments=TRANSLATORS --kde --package-name=drivesync-plasma --msgid-bugs-address=https://github.com/drivesync-org/drivesync/issues"
# shellcheck disable=SC2086
xgettext $common --language=C++ $keywords -o "$pot" src/*.cpp
# shellcheck disable=SC2086
xgettext $common --language=JavaScript $keywords -j -o "$pot" qml/*.qml
