#!/usr/bin/env bash
# makes the installer: windows/build.sh FOLDER_WITH_THE_PROGRAMS OUT.exe   (the folder holds slicer-app.exe and 3dy-printer.exe)
set -euo pipefail; cd "$(dirname "$0")/.."
from=$1 out=$(realpath -m "$2"); version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
for program in slicer-app 3dy-printer; do ! grep -aqi "vcruntime140" "$from/$program.exe" || { echo "$program.exe needs VCRUNTIME140.dll, which a clean Windows does not have" >&2; exit 1; }; done
files=$(mktemp -d) vendor=$(mktemp -d); trap 'rm -rf "$files" "$vendor"' EXIT
cargo vendor --locked --versioned-dirs "$vendor/vendor" >/dev/null
packaging/notices.sh . "$vendor/vendor" "$files/NOTICES.txt" x86_64-pc-windows-msvc >/dev/null
cp "$from/slicer-app.exe" "$files/3dy.exe"; cp "$from/3dy-printer.exe" "$files/"; cp LICENSE "$files/LICENSE.txt"
if command -v cygpath >/dev/null; then files_for=$(cygpath -w "$files"); out=$(cygpath -w "$out"); else files_for=$files; fi
target=(); [ -d /usr/share/nsis/Stubs ] && target=(-DTARGET=amd64-unicode)
makensis -V2 -WX "${target[@]}" "-DVERSION=$version" "-DFILES=$files_for" "-DOUT=$out" windows/3dy.nsi
