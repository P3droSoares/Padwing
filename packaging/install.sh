#!/usr/bin/env bash
# Instala o Padwing só para o seu usuário (sem sudo):
#   ~/.local/bin/padwing, entrada no menu, ícone, início automático e a
#   autorização do KWin para criar a tela virtual.
set -euo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"
BIN="$HOME/.local/bin"
mkdir -p "$BIN"
install -m 755 "$HERE/padwing" "$BIN/padwing"
"$BIN/padwing" --install
echo
echo "Pronto. Abra \"Padwing\" no menu de aplicativos."
echo "Para remover: $BIN/padwing --uninstall && rm $BIN/padwing"
