#!/bin/sh
# Build the local checkout and install the selected Flatpak for the current user.
set -eu

usage() {
    printf 'Uso: %s normal|devel|plasma|plasma-devel\n' "$0"
    printf 'Verifica e instala as dependências, compila e instala o aplicativo para o usuário atual.\n'
    printf 'plasma e plasma-devel compilam a interface do KDE Plasma como extensão do aplicativo\n'
    printf 'normal ou devel já instalado.\n'
    printf 'A instalação do Flatpak, se ausente, pode solicitar privilégios administrativos.\n'
}

if [ "$#" -ne 1 ]; then
    usage >&2
    exit 2
fi

case "$1" in
    normal)
        app_id=com.rtosta.DriveSync
        ;;
    devel)
        app_id=com.rtosta.DriveSync.Devel
        ;;
    plasma)
        app_id=com.rtosta.DriveSync.UI.Plasma
        ;;
    plasma-devel)
        app_id=com.rtosta.DriveSync.Devel.UI.Plasma
        ;;
    -h|--help)
        usage
        exit 0
        ;;
    *)
        usage >&2
        exit 2
        ;;
esac

project_dir=$(CDPATH= cd -- "$(dirname -- "$0")/../.." && pwd)
manifest="$project_dir/flatpak/$app_id.yml"
if [ "$1" = plasma-devel ]; then
    manifest="$project_dir/flatpak/com.rtosta.DriveSync.UI.Plasma.yml"
fi
build_dir="$project_dir/_build/$1"

if [ ! -f "$manifest" ]; then
    printf 'Erro: manifesto não encontrado: %s\n' "$manifest" >&2
    exit 1
fi

install_flatpak() {
    # Only the host Flatpak package requires system privileges.
    if command -v apt-get >/dev/null 2>&1; then
        set -- apt-get install flatpak
    elif command -v dnf >/dev/null 2>&1; then
        set -- dnf install flatpak
    elif command -v pacman >/dev/null 2>&1; then
        set -- pacman -S --needed flatpak
    elif command -v zypper >/dev/null 2>&1; then
        set -- zypper install flatpak
    else
        printf 'Erro: instale o Flatpak com o gerenciador de pacotes da sua distribuição e execute novamente.\n' >&2
        exit 1
    fi

    if [ "$(id -u)" -eq 0 ]; then
        "$@"
    elif command -v sudo >/dev/null 2>&1; then
        sudo "$@"
    else
        printf 'Erro: instale o Flatpak com privilégios administrativos e execute novamente.\n' >&2
        exit 1
    fi
}

if ! command -v flatpak >/dev/null 2>&1; then
    printf 'Instalando o Flatpak…\n'
    install_flatpak
fi
if ! command -v flatpak >/dev/null 2>&1; then
    printf 'Erro: Flatpak continua indisponível após a instalação.\n' >&2
    exit 1
fi
flatpak --version

printf 'Verificando o Flathub para o usuário atual…\n'
flatpak remote-add --user --if-not-exists flathub https://flathub.org/repo/flathub.flatpakrepo

if command -v flatpak-builder >/dev/null 2>&1; then
    set -- flatpak-builder
else
    if ! flatpak info org.flatpak.Builder >/dev/null 2>&1; then
        printf 'Instalando o Flatpak Builder para o usuário atual…\n'
        flatpak install --user flathub org.flatpak.Builder
    fi
    set -- flatpak run org.flatpak.Builder
fi
"$@" --version

case "$app_id" in
    com.rtosta.DriveSync.UI.Plasma) parent=com.rtosta.DriveSync profile=normal ;;
    com.rtosta.DriveSync.Devel.UI.Plasma) parent=com.rtosta.DriveSync.Devel profile=devel ;;
    *) parent= ;;
esac
if [ -n "$parent" ]; then
    if ! flatpak info --user "$parent//master" >/dev/null 2>&1; then
        printf 'Erro: instale antes o aplicativo com: %s %s\n' "$0" "$profile" >&2
        exit 1
    fi
    if [ "$profile" = devel ]; then
        # The same extension, built for the isolated Devel identity.
        mkdir -p "$project_dir/_build/manifests"
        sed -e "s/com\.rtosta\.DriveSync\.UI\.Plasma/$app_id/" \
            -e "s/^runtime: com\.rtosta\.DriveSync$/runtime: $parent/" \
            -e "s/DRIVESYNC_APP_ID=com\.rtosta\.DriveSync$/DRIVESYNC_APP_ID=$parent/" \
            -e "s|^        path: \.\.$|        path: $project_dir|" \
            "$manifest" > "$project_dir/_build/manifests/plasma-devel.yml"
        manifest="$project_dir/_build/manifests/plasma-devel.yml"
    fi
    # The application itself is the runtime; only the SDK comes from Flathub.
    flatpak install --user --noninteractive --or-update flathub org.gnome.Sdk//50
    # Qt and KDE Frameworks are compiled once and reused from the builder cache.
    printf 'Compilando e instalando a interface do Plasma para o usuário atual…\n'
    "$@" --user --install --force-clean "$build_dir" "$manifest"
    printf '\nInstalação concluída. Em uma sessão do Plasma, o DriveSync abre esta interface.\n'
    exit 0
fi

# Let Builder resolve SDK extension branches from the selected manifest.
printf 'Verificando e instalando runtime, SDK e extensões do manifesto…\n'
"$@" --user --install-deps-from=flathub --install-deps-only "$build_dir" "$manifest"

cd "$project_dir"
# Both identities package the same checkout with the same offline dependencies.
profile=normal
if [ "$app_id" = com.rtosta.DriveSync.Devel ]; then
    profile=devel
fi
manifest="$project_dir/_build/manifests/$profile-local.json"
python3 scripts/packaging/prepare-flatpak-manifest.py --local --profile "$profile" --output "$manifest"
printf 'Compilando e instalando %s para o usuário atual…\n' "$app_id"
"$@" --user --install --force-clean "$build_dir" "$manifest"
printf '\nInstalação concluída. Para abrir:\nflatpak run %s\n' "$app_id"
