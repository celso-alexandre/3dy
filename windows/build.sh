#!/usr/bin/env bash
# makes the installer: windows/build.sh FOLDER_WITH_THE_PROGRAMS OUT.exe   (the folder holds slicer-app.exe and 3dy-printer.exe)
set -euo pipefail; cd "$(dirname "$0")/.."
from=$1 out=$(realpath -m "$2"); version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
files=$(mktemp -d); trap 'rm -f "$files"/{3dy.exe,3dy-printer.exe,LICENSE.txt,NOTICES.txt}; rmdir "$files"' EXIT
cp "$from/slicer-app.exe" "$files/3dy.exe"; cp "$from/3dy-printer.exe" "$files/"; cp LICENSE "$files/LICENSE.txt"; cp THIRD-PARTY-NOTICES.txt "$files/NOTICES.txt"
if command -v cygpath >/dev/null; then files_for=$(cygpath -w "$files"); out=$(cygpath -w "$out"); else files_for=$files; fi
target=(); [ -d /usr/share/nsis/Stubs ] && target=(-DTARGET=amd64-unicode)
makensis -V2 -WX "${target[@]}" "-DVERSION=$version" "-DFILES=$files_for" "-DOUT=$out" windows/3dy.nsi
