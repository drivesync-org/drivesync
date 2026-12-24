#!/bin/sh
# Installs or updates DriveSync and its KDE Plasma interface from the extracted
# download, for the current user. Opened from a file manager, it shows itself in a
# terminal.
set -u

application=com.rtosta.DriveSync
flathub=https://dl.flathub.org/repo/flathub.flatpakrepo

case "${LC_ALL:-${LC_MESSAGES:-${LANG:-}}}" in
    pt*) say() { printf '%s\n' "$2"; } ;;
    *) say() { printf '%s\n' "$1"; } ;;
esac

if [ "${1:-}" = --window ]; then
    trap 'say "Press Enter to close." "Pressione Enter para fechar."; read -r _' EXIT
elif [ ! -t 1 ] && [ -n "${WAYLAND_DISPLAY:-}${DISPLAY:-}" ]; then
    for terminal in konsole x-terminal-emulator xterm; do
        if command -v "$terminal" >/dev/null 2>&1; then
            exec "$terminal" -e "$0" --window
        fi
    done
fi

fail() {
    say "$1" "$2" >&2
    exit 1
}

cd "$(dirname "$0")/packages" 2>/dev/null || fail \
    "Extract the whole ZIP file first, then open install.sh in the extracted folder." \
    "Extraia primeiro o arquivo ZIP inteiro e abra o install.sh da pasta extraída."

command -v flatpak >/dev/null 2>&1 || fail \
    "Flatpak is not installed. Follow https://flatpak.org/setup/ and open this installer again." \
    "O Flatpak não está instalado. Siga https://flatpak.org/setup/ e abra este instalador de novo."

sha256sum --check --quiet SHA256SUMS || fail \
    "The files are incomplete or damaged. Download the ZIP file again." \
    "Os arquivos estão incompletos ou danificados. Baixe o arquivo ZIP de novo."

install() {
    if output=$(LC_ALL=C flatpak install --user --noninteractive "$1" 2>&1); then
        return
    fi
    # Flatpak refuses to repeat a package, which only means that nothing is missing.
    case "$output" in *"already installed"*) return ;; esac
    printf '%s\n' "$output" >&2
    fail "The installation failed. Check the message above and your connection, then try again." \
        "A instalação falhou. Veja a mensagem acima e a sua conexão e tente de novo."
}

say "Installing DriveSync. The first installation may download shared components…" \
    "Instalando o DriveSync. A primeira instalação pode baixar componentes compartilhados…"
flatpak remote-add --user --if-not-exists flathub "$flathub" || fail \
    "Flathub, which provides the shared components, could not be added. Check your connection." \
    "Não foi possível adicionar o Flathub, que fornece os componentes compartilhados. Verifique a sua conexão."
# The interface is an extension: it only works on the installed application.
install ./DriveSync.flatpak
# Releases before 0.1.2 used another Flatpak branch and extension ID, which would stay
# beside these. Removing the application removes its extension; accounts and settings
# belong to the application ID and are kept.
if flatpak info --user "$application//master" >/dev/null 2>&1; then
    flatpak uninstall --user --noninteractive "$application//master" >/dev/null || fail \
        "The previous version could not be removed. Close DriveSync with Quit and open this installer again." \
        "Não foi possível remover a versão anterior. Feche o DriveSync com Sair e abra este instalador de novo."
fi
say "Installing the KDE Plasma interface…" "Instalando a interface do KDE Plasma…"
install ./DriveSync-Plasma.flatpak

say "Done. Open DriveSync from the application menu." \
    "Pronto. Abra o DriveSync pelo menu de aplicativos."
if flatpak ps --columns=application 2>/dev/null | grep -Fqx "$application"; then
    say "DriveSync is running: choose Quit in it and open it again to use this version." \
        "O DriveSync está em execução: escolha Sair nele e abra-o de novo para usar esta versão."
fi
say "If it is not in the menu yet, sign out of your session and back in, or run: flatpak run $application" \
    "Se ele ainda não estiver no menu, saia da sua sessão e entre de novo, ou execute: flatpak run $application"
