#!/usr/bin/env bash
set -euo pipefail

COMMIT=$1 RELEASE=$2 OUT=$(realpath -m "$3") TOOLCHAIN=${4:-}
REPO=$(cd "$(dirname "$0")/.." && pwd)
WORK=$(mktemp -d "${TMPDIR:-/var/tmp}/threedy-rpm.XXXXXX")
trap 'rm -rf "$WORK"' EXIT
[ -z "$TOOLCHAIN" ] || export PATH=$TOOLCHAIN/bin:$PATH
export LC_ALL=C TZ=UTC
if [ "$COMMIT" = worktree ]; then SOURCE_DATE_EPOCH=$(stat -c %Y "$REPO/Cargo.lock"); else SOURCE_DATE_EPOCH=$(git -C "$REPO" show -s --format=%ct "$COMMIT"); fi
export SOURCE_DATE_EPOCH
mkdir -p "$WORK"/{src,top/SOURCES} "$OUT"

if [ "$COMMIT" = worktree ]; then
    (cd "$REPO" && git ls-files -z -co --exclude-standard -- Cargo.toml Cargo.lock LICENSE crates assets | while IFS= read -r -d '' file; do [ -f "$file" ] && printf '%s\0' "$file"; done | tar --null -T - -cf -)
else
    git -C "$REPO" archive "$COMMIT" -- Cargo.toml Cargo.lock LICENSE crates assets
fi | tar -x -C "$WORK/src"
[ -z "${THREEDY_VERSION:-}" ] || sed -i "/^\[workspace.package\]/,/^\[/s/^version = .*/version = \"$THREEDY_VERSION\"/" "$WORK/src/Cargo.toml"
VERSION=$(sed -n '/^\[workspace.package\]/,/^\[/s/^version = "\(.*\)"/\1/p' "$WORK/src/Cargo.toml")
[ -z "${THREEDY_VERSION:-}" ] || (cd "$WORK/src" && cargo update --offline --workspace >/dev/null 2>&1)
pack() { tar --sort=name --owner=0 --group=0 --numeric-owner --mtime="@$SOURCE_DATE_EPOCH" -C "$1" -cf - "$2" | gzip -n -1 >"$3"; }

(cd "$WORK/src" && { cargo vendor --locked --offline --versioned-dirs "$WORK/vendor/vendor" || cargo vendor --locked --versioned-dirs "$WORK/vendor/vendor"; }) >/dev/null 2>"$WORK/vendor.log" ||
    { cat "$WORK/vendor.log" >&2; exit 1; }
"$REPO/packaging/notices.sh" "$WORK/src" "$WORK/vendor/vendor" "$WORK/top/SOURCES/THIRD-PARTY-NOTICES.txt" >"$WORK/licenses"
mv "$WORK/src" "$WORK/threedy-$VERSION"
pack "$WORK" "threedy-$VERSION" "$WORK/top/SOURCES/threedy-$VERSION.tar.gz"
pack "$WORK/vendor" vendor "$WORK/top/SOURCES/threedy-$VERSION-vendor.tar.gz"
rm -rf "$WORK/vendor"
cp "${GENERATOR:?the folder made by generator/build.sh}"/{trellis-cli,GENERATOR-NOTICES.txt} "$WORK/top/SOURCES/"
cp "$REPO"/share/io.github.celso_alexandre.threedy.{desktop,links.desktop,metainfo.xml} "$WORK/top/SOURCES/"

rpmbuild -bb "$REPO/packaging/threedy.spec" \
    --define "_topdir $WORK/top" \
    --define "pkg_version $VERSION" \
    --define "program_version $VERSION" \
    --define "pkg_release $RELEASE" \
    --define "dependency_licenses $(cat "$WORK/licenses")" \
    ${TOOLCHAIN:+--define "rust_folder $TOOLCHAIN"} ${SKIP_TESTS:+--define "skip_tests 1"} \
    ${APP_FEATURES:+--define "app_features $APP_FEATURES"}
find "$WORK/top/RPMS" -name '*.rpm' -exec cp -t "$OUT" {} +
(cd "$OUT" && sha256sum threedy-"$VERSION-$RELEASE".*.rpm)
