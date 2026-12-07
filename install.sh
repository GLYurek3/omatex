#!/usr/bin/env bash
# Build OmaTeX and install it for the current user (no root needed):
#   ~/.local/bin/omatex
#   ~/.local/share/applications/omatex.desktop   (shows up in the Omarchy launcher)
#   ~/.local/share/icons/hicolor/scalable/apps/omatex.svg
#
# Usage: ./install.sh            build and install
#        ./install.sh --uninstall remove those three files (your projects are kept)
set -euo pipefail

cd "$(dirname "$0")"
BIN="$HOME/.local/bin/omatex"
DESKTOP="${XDG_DATA_HOME:-$HOME/.local/share}/applications/omatex.desktop"
ICON="${XDG_DATA_HOME:-$HOME/.local/share}/icons/hicolor/scalable/apps/omatex.svg"

if [[ "${1:-}" == "--uninstall" ]]; then
  rm -f "$BIN" "$DESKTOP" "$ICON"
  echo "Removed OmaTeX. Projects in ${XDG_DATA_HOME:-$HOME/.local/share}/omatex were left alone."
  exit 0
fi

missing=()
for cmd in cargo git latexmk pdftoppm pdfinfo synctex; do
  command -v "$cmd" >/dev/null || missing+=("$cmd")
done
if ((${#missing[@]})); then
  echo "Missing: ${missing[*]}"
  echo "On Omarchy/Arch: sudo pacman -S --needed rust git poppler texlive-bin texlive-binextra texlive-latexrecommended texlive-latexextra texlive-fontsrecommended"
  exit 1
fi

cargo build --release
install -Dm755 target/release/omatex "$BIN"
install -Dm644 assets/omatex.desktop "$DESKTOP"
install -Dm644 assets/omatex.svg "$ICON"
command -v update-desktop-database >/dev/null && update-desktop-database -q "$(dirname "$DESKTOP")" || true
command -v gtk-update-icon-cache >/dev/null && gtk-update-icon-cache -q -t "$(dirname "$(dirname "$(dirname "$ICON")")")" 2>/dev/null || true

echo "Installed $BIN"
case ":$PATH:" in *":$HOME/.local/bin:"*) ;; *) echo "Note: ~/.local/bin is not on your PATH." ;; esac
echo "Start it from the launcher (OmaTeX) or run: omatex"
