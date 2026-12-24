#!/bin/sh
# Build the local checkout and install the selected Flatpak for the current user.
set -eu

usage() {
    printf 'Uso: %s normal|devel|plasma|plasma-devel\n' "$0"
    printf 'Verifica e instala as dependências, compila e instala o aplicativo para o usuário atual.\n'
    printf 'plasma e plasma-devel instalam só a extensão com a interface do KDE Plasma, sobre o\n'
    printf 'aplicativo já instalado com normal ou devel.\n'
    printf 'A instalação do Flatpak, se ausente, pode solicitar privilégios administrativos.\n'
}

if [ "$#" -ne 1 ]; then
    usage >&2
    exit 2
fi

case "$1" in
    normal)
        app_id=com.rtosta.DriveSync
        profile=normal
        ;;
    devel)
        app_id=com.rtosta.DriveSync.Devel
        profile=devel
        ;;
    plasma)
        app_id=com.rtosta.DriveSync
        profile=normal
        ;;
    plasma-devel)
        app_id=com.rtosta.DriveSync.Devel
        profile=devel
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
variant=$1
manifest="$project_dir/flatpak/$app_id.yml"
case "$variant" in
    plasma*) manifest="$project_dir/flatpak/com.rtosta.DriveSync.Extension.Plasma.yml" ;;
esac
build_dir="$project_dir/_build/$variant"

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

install_plasma() {
    extension=$app_id.Extension.Plasma
    # The application is the runtime of its extension and declares where to mount it.
    if ! flatpak info --user --show-metadata "$app_id//stable" 2>/dev/null | grep -Fqx "[Extension $extension]"; then
        printf 'Erro: instale antes esta versão do aplicativo com: %s %s\n' "$0" "$profile" >&2
        exit 1
    fi
    sdk=$(sed -n 's/^sdk: //p' "$manifest")
    locale="${sdk%%//*}.Locale//${sdk##*//}"
    printf 'Verificando e instalando o SDK do KDE…\n'
    flatpak install --user --noninteractive --or-update flathub "$sdk"
    # The extension carries the KDE catalogs of the languages it is translated to.
    if [ ! -d "$(flatpak info --user --show-location "$locale" 2>/dev/null)/files/pt/share/pt_BR" ]; then
        flatpak install --user --noninteractive --reinstall --subpath=/en --subpath=/pt flathub "$locale"
    fi
    prepared="$project_dir/_build/manifests/$variant-local.json"
    python3 "$project_dir/scripts/packaging/prepare-flatpak-manifest.py" \
        --local --profile "$variant" --output "$prepared"
    printf 'Compilando e instalando %s para o usuário atual…\n' "$extension"
    cd "$project_dir"
    "$@" --user --install --force-clean "$build_dir" "$prepared"
    printf '\nInstalação concluída. Encerre o DriveSync com Sair e abra-o de novo em uma sessão do Plasma.\n'
}

case "$variant" in
    plasma*)
        install_plasma "$@"
        exit 0
        ;;
esac

# Let Builder resolve SDK extension branches from the selected manifest.
printf 'Verificando e instalando runtime, SDK e extensões do manifesto…\n'
"$@" --user --install-deps-from=flathub --install-deps-only "$build_dir" "$manifest"

cd "$project_dir"
# Both identities package the same checkout with the same offline dependencies.
manifest="$project_dir/_build/manifests/$variant-local.json"
python3 scripts/packaging/prepare-flatpak-manifest.py --local --profile "$profile" --output "$manifest"
printf 'Compilando e instalando %s para o usuário atual…\n' "$app_id"
"$@" --user --install --force-clean "$build_dir" "$manifest"
printf '\nInstalação concluída. Para abrir:\nflatpak run %s\n' "$app_id"
