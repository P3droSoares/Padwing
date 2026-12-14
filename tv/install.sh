#!/usr/bin/env bash
# Installs and launches a .wgt on a Samsung TV over sdb. The TV must be in
# Developer Mode with this PC's IP as "Host PC IP" (see docs/tv-setup.md).
# usage: tv/install.sh <file.wgt> <tv-ip>
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
source "$here/env.sh"
[ $# -eq 2 ] || { echo "uso: $0 <arquivo.wgt> <ip-da-tv>"; exit 2; }
wgt="$1"; serial="$2:26101"
# The first connect after the TV wakes up often fails; retry once.
sdb connect "$serial" | grep -q "connected" || { sdb kill-server >/dev/null 2>&1; sleep 1; sdb connect "$serial"; }
sdb -s "$serial" get-state | grep -q device || { echo "TV não respondeu. Modo Desenvolvedor ligado com o IP deste PC?"; exit 1; }
tizen install -s "$serial" -n "$wgt"
id="$(python3 -I -c 'import sys,zipfile,re; print(re.search(r"tizen:application id=\"([^\"]+)\"", zipfile.ZipFile(sys.argv[1]).read("config.xml").decode()).group(1))' "$wgt")"
tizen run -s "$serial" -p "$id"
