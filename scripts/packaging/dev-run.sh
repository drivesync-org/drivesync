#!/bin/sh
# Development shortcuts used by the VS Code launch configurations: install a build,
# preview the checkout without installing it, or run the installed application,
# choosing the desktop it sees and the demonstration.
set -eu

usage() {
    printf 'Uso:\n'
    printf '  %s install normal|devel\n' "$0"
    printf '  %s preview normal|devel [gnome|plasma|xfce|mint|auto] [demo|no-demo]\n' "$0"
    printf '  %s run normal|devel [gnome|plasma|xfce|mint|auto] [demo|no-demo]\n' "$0"
    printf 'preview compila a cópia local sem instalar. O ambiente faz o DriveSync abrir como\n'
    printf 'nele, com o tema correspondente. O modo de demonstração existe só na Devel.\n'
}

project_dir=$(CDPATH= cd -- "$(dirname -- "$0")/../.." && pwd)
action=${1:-}
profile=${2:-}
desktop=${3:-auto}
demo=${4:-no-demo}

case "$action" in
    install)
        [ "$#" -eq 2 ] || { usage >&2; exit 2; }
        exec "$project_dir/scripts/packaging/install-user.sh" "$profile"
        ;;
    preview|run) ;;
    -h|--help) usage; exit 0 ;;
    *) usage >&2; exit 2 ;;
esac
case "$profile" in
    normal) app_id=com.rtosta.DriveSync ;;
    devel) app_id=com.rtosta.DriveSync.Devel ;;
    *) usage >&2; exit 2 ;;
esac
case "$desktop" in auto|gnome|plasma|xfce|mint) ;; *) usage >&2; exit 2 ;; esac
case "$demo" in demo|no-demo) ;; *) usage >&2; exit 2 ;; esac

# Unless the preferences fix a theme, DriveSync takes the one of this desktop.
case "$desktop" in
    gnome) export XDG_CURRENT_DESKTOP=GNOME ;;
    plasma) export XDG_CURRENT_DESKTOP=KDE ;;
    xfce) export XDG_CURRENT_DESKTOP=XFCE ;;
    mint) export XDG_CURRENT_DESKTOP=X-Cinnamon ;;
esac
set --
if [ "$demo" = demo ]; then
    if [ "$profile" != devel ]; then
        printf 'Erro: o modo de demonstração existe só na Devel.\n' >&2
        exit 2
    fi
    set -- --demo
fi

if [ "$action" = run ]; then
    exec flatpak run "$app_id" "$@"
fi

owned() {
    gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus \
        --method org.freedesktop.DBus.NameHasOwner "$1" 2>/dev/null | grep -q true
}
service_running() { owned "$app_id"; }

# An open window would receive the preview's launch instead of a new interface, so
# it is asked to quit, which also stops its service.
close_window() {
    owned "$app_id.Gui" || return 0
    gdbus call --session --dest "$app_id.Gui" \
        --object-path "/$(printf '%s' "$app_id.Gui" | tr . /)" \
        --method org.freedesktop.Application.ActivateAction quit '[]' '{}' >/dev/null 2>&1 || true
    waited=0
    while owned "$app_id.Gui" && [ "$waited" -lt 40 ]; do
        sleep 1
        waited=$((waited + 1))
    done
    if owned "$app_id.Gui"; then
        printf 'Erro: feche a janela do %s aberta e tente de novo.\n' "$app_id" >&2
        exit 1
    fi
}

stop_service() {
    service_running || return 0
    gdbus call --session --dest "$app_id" --object-path /com/rtosta/DriveSync/Engine \
        --method com.rtosta.DriveSync.Engine1.Quit '[]' >/dev/null 2>&1 || true
    waited=0
    while service_running && [ "$waited" -lt 40 ]; do
        sleep 1
        waited=$((waited + 1))
    done
}

if command -v flatpak-builder >/dev/null 2>&1; then
    builder() { flatpak-builder "$@"; }
else
    builder() { flatpak run org.flatpak.Builder "$@"; }
fi

build_dir="$project_dir/_build/preview-$profile"
manifest="$project_dir/_build/manifests/$profile-local.json"
cd "$project_dir"
python3 scripts/packaging/prepare-flatpak-manifest.py --local \
    --profile "$profile" --output "$manifest"
printf 'Compilando %s sem instalar…\n' "$app_id"
builder --user --install-deps-from=flathub --force-clean "$build_dir" "$manifest"

# An installed service would answer instead of the preview, so it is stopped first.
printf 'Encerrando o %s em execução, se houver…\n' "$app_id"
close_window
stop_service
if [ "$demo" = demo ]; then
    exec builder --run "$build_dir" "$manifest" drivesync "$@"
fi
# The session bus would start the installed service, so the preview starts its own.
builder --run "$build_dir" "$manifest" drivesync --service &
service=$!
trap 'stop_service; wait "$service" 2>/dev/null || true' EXIT INT TERM
waited=0
until service_running; do
    if [ "$waited" -ge 30 ] || ! kill -0 "$service" 2>/dev/null; then
        printf 'Erro: o serviço da pré-visualização não iniciou.\n' >&2
        exit 1
    fi
    sleep 1
    waited=$((waited + 1))
done
builder --run "$build_dir" "$manifest" drivesync "$@"
printf 'Janela fechada. Pressione Ctrl+C para encerrar o serviço da pré-visualização.\n'
wait "$service"
