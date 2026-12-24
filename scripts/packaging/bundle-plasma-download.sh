#!/bin/sh
# Packs the application, its Plasma extension and their installer as the single
# download for KDE Plasma: the extension alone does not work.
set -eu

if [ "$#" -ne 3 ]; then
    printf 'Uso: %s APLICATIVO.flatpak EXTENSÃO.flatpak SAÍDA.zip\n' "$0" >&2
    exit 2
fi
installer=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)/plasma-download/install.sh
output=$(CDPATH= cd -- "$(dirname -- "$3")" && pwd)/$(basename -- "$3")
name=$(basename -- "$3" .zip)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

mkdir -p "$work/$name/packages"
cp "$1" "$work/$name/packages/DriveSync.flatpak"
cp "$2" "$work/$name/packages/DriveSync-Plasma.flatpak"
install -m755 "$installer" "$work/$name/install.sh"
(cd "$work/$name/packages" && sha256sum DriveSync.flatpak DriveSync-Plasma.flatpak > SHA256SUMS)
rm -f "$output"
# The packages are already compressed.
(cd "$work" && zip -q -r -0 "$output" "$name")
