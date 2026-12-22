#!/bin/sh
# Installe MCSM pour l'utilisateur courant, sans droits administrateur (archive Linux portable).
# Installs MCSM for the current user, without administrator rights (portable Linux archive).
#
#   ./install.sh              → ~/.local/bin/mcsm, entrée de menu, icône, service systemd utilisateur
#   ./install.sh --uninstall  → retire ces fichiers (les serveurs et la configuration restent)
#   PREFIX=/autre/dossier ./install.sh
set -eu

here=$(cd "$(dirname "$0")" && pwd)
prefix=${PREFIX:-"$HOME/.local"}
bin="$prefix/bin/mcsm"
desktop="$prefix/share/applications/mcsm.desktop"
icon="$prefix/share/icons/hicolor/scalable/apps/mcsm.svg"
service="${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user/mcsm-headless.service"

if [ "${1:-}" = "--uninstall" ]; then
    # Arrêter l'hôte (et ses serveurs, proprement) avant de retirer ses fichiers.
    if [ -e "$service" ] && command -v systemctl >/dev/null 2>&1; then
        systemctl --user disable --now mcsm-headless.service 2>/dev/null || true
    fi
    rm -f "$bin" "$desktop" "$icon" "$service"
    echo "MCSM retiré / removed (servers and settings are kept in ~/.local/share/mcsm and ~/.config/mcsm)."
    exit 0
fi

install -Dm755 "$here/mcsm" "$bin"
install -d "$(dirname "$desktop")" "$(dirname "$icon")"
# Chemin absolu : ~/.local/bin n'est pas dans le PATH de toutes les sessions graphiques.
sed "s|^Exec=mcsm|Exec=$bin|" "$here/mcsm.desktop" > "$desktop"
install -m644 "$here/mcsm.svg" "$icon"
if command -v systemctl >/dev/null 2>&1; then
    install -d "$(dirname "$service")"
    sed "s|/usr/bin/mcsm|$bin|" "$here/mcsm-headless.service" > "$service"
fi
command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database "$(dirname "$desktop")" 2>/dev/null || true

echo "MCSM installé / installed: $bin"
case ":$PATH:" in
    *":$prefix/bin:"*) ;;
    *) echo "Ajoute / add $prefix/bin à ton / to your PATH pour lancer \`mcsm\` dans un terminal." ;;
esac
