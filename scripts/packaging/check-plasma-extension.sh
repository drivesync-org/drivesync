#!/bin/sh
# Opens the installed application as a Plasma session would, without a display, and
# checks that the interface of its installed extension takes the window's name.
set -eu

app_id=${1:-com.rtosta.DriveSync}
if [ "${2:-}" != --on-bus ]; then
    # A private session bus: a DriveSync of the user is never reached.
    exec dbus-run-session -- "$0" "$app_id" --on-bus
fi

interface=/app/ui/Plasma/libexec/drivesync-plasma
if pgrep -f "^$interface" >/dev/null; then
    printf 'Erro: feche antes o DriveSync aberto.\n' >&2
    exit 1
fi
# Every library must come from the extension or from the application's runtime.
flatpak run --command=sh "$app_id" -ec '
    export LD_LIBRARY_PATH=/app/ui/Plasma/lib
    find /app/ui/Plasma/lib "$1" -type f \( -name "*.so*" -o -path "$1" \) -exec ldd -r {} + > /tmp/libraries 2>&1
    if grep -E "not found|undefined symbol" /tmp/libraries; then exit 1; fi
' sh "$interface"

flatpak run --env=XDG_CURRENT_DESKTOP=KDE --env=QT_QPA_PLATFORM=offscreen \
    --env=QT_QUICK_BACKEND=software "$app_id" &
quit() {
    gdbus call --session --dest "$app_id.Gui" --object-path "/$(printf '%s' "$app_id.Gui" | tr . /)" \
        --method org.freedesktop.Application.ActivateAction quit '[]' '{}' >/dev/null 2>&1 || true
}
trap quit EXIT
waited=0
until gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus \
        --method org.freedesktop.DBus.NameHasOwner "$app_id.Gui" | grep -q true; do
    if [ "$waited" -ge 30 ]; then
        printf 'Erro: nenhuma interface do %s abriu.\n' "$app_id" >&2
        exit 1
    fi
    sleep 1
    waited=$((waited + 1))
done
# The GTK interface would own the same name.
if ! pgrep -f "^$interface" >/dev/null; then
    printf 'Erro: o %s abriu outra interface em vez da do Plasma.\n' "$app_id" >&2
    exit 1
fi
printf 'A interface do Plasma abriu pela extensão instalada.\n'
