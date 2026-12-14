#!/usr/bin/env bash
# Package and sign a TV web app directory as a .wgt.
# usage: tv/package.sh <app-dir> <out-dir>
# Signs with the "padwing-tv" Tizen security profile (generic Tizen cert).
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
source "$here/env.sh"
app="$(cd "$1" && pwd)"; out="$(mkdir -p "$2" && cd "$2" && pwd)"
work="$(mktemp -d)"; trap 'rm -rf "$work"' EXIT
# Ship only the web assets, never sources or PC-side scripts.
cp -r "$app"/. "$work"/
find "$work" \( -name '*.cc' -o -name '*.h' -o -name '*.py' -o -name '*.sh' -o -name '*.md' -o -name '*.o' -o -name '*.a' \) -delete
find "$work" -depth -type d -empty -delete
cd "$work"
# The CLI cannot store passwords here (no keyring), so it prompts. Answer
# through a pseudo-terminal: author password, "don't save", distributor
# password (the public one shipped with the Tizen SDK), "don't save".
pw="$(cat "$here/../.devtools/keystore/tizen-password.txt")"
# Each run rewrites the profile to point at .pwd files it never creates;
# blank them so the CLI prompts instead of failing with "Invaild password".
sed -i -E 's#password="[^"]*\.pwd"#password=""#g' \
  "$here/../.devtools/tizen-studio-data/profile/profiles.xml"
answers() {
  sleep 5; printf '%s\n' "$pw"
  sleep 3; printf 'N\n'
  sleep 3; printf 'tizenpkcs12passfordsigner\n'
  sleep 3; printf 'N\n'
  sleep 15
}
answers | script -qec "tizen package -t wgt -s padwing-tv -- ." /dev/null \
  | tr -d '\r' | grep -E "Package File|rror" || true
f="$(ls "$work"/*.wgt)"; dst="$out/$(basename "$app").wgt"; mv "$f" "$dst"; echo "$dst"
