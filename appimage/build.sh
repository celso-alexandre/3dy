#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
PROGRAMS=$(realpath "$1") OUT=$(realpath -m "$2")
RUNTIME_URL=https://github.com/AppImage/type2-runtime/releases/download/20251108/runtime-x86_64
RUNTIME_SHA256=2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d
ID=io.github.celso_alexandre.threedy
VERSION=$(sed -n '/^\[workspace.package\]/,/^\[/s/^version = "\(.*\)"/\1/p' Cargo.toml)
WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT

if [ -n "${RUNTIME_FILE:-}" ]; then cp "$RUNTIME_FILE" "$WORK/runtime"; else curl -fsSL --retry 3 -o "$WORK/runtime" "$RUNTIME_URL"; fi
echo "$RUNTIME_SHA256  $WORK/runtime" | sha256sum -c --quiet
APP=$WORK/app
install -Dm755 -t "$APP/usr/bin" "$PROGRAMS"/3dy "$PROGRAMS"/3dy-printer "$PROGRAMS"/trellis-cli
install -Dm644 -t "$APP/usr/share/licenses/threedy" LICENSE THIRD-PARTY-NOTICES.txt "${NOTICES:-generated}/GENERATOR-NOTICES.txt"
install -Dm644 -t "$APP/usr/share/applications" "share/$ID.desktop"
install -Dm644 -t "$APP/usr/share/metainfo" "share/$ID.metainfo.xml"
install -Dm644 assets/icon.svg "$APP/usr/share/icons/hicolor/scalable/apps/$ID.svg"
install -Dm644 crates/app/assets/icon-128.png "$APP/usr/share/icons/hicolor/128x128/apps/$ID.png"
ln -s usr/bin/3dy "$APP/AppRun"
ln -s "usr/share/applications/$ID.desktop" "$APP/$ID.desktop"
ln -s "usr/share/icons/hicolor/128x128/apps/$ID.png" "$APP/$ID.png"
ln -s "$ID.png" "$APP/.DirIcon"
chmod 755 "$APP"
mksquashfs "$APP" "$WORK/content" -root-owned -noappend -comp zstd -quiet -no-progress
mkdir -p "$OUT"
cat "$WORK/runtime" "$WORK/content" >"$OUT/3dy-$VERSION-x86_64.AppImage"
chmod 755 "$OUT/3dy-$VERSION-x86_64.AppImage"
echo "$OUT/3dy-$VERSION-x86_64.AppImage"
