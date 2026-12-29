#!/usr/bin/env bash
set -euo pipefail

SOURCE=$1 VENDOR=$2 OUT=$(realpath -m "$3") TARGET=${4:-x86_64-unknown-linux-gnu}
STANDARD=$(cd "$(dirname "$0")/licenses" && pwd)
ALLOWED=' MIT MIT-0 Apache-2.0 LLVM-exception BSD-2-Clause BSD-3-Clause ISC Zlib BSL-1.0 Unicode-3.0 Unlicense 0BSD CC0-1.0 OFL-1.1 Ubuntu-font-1.0 '
OPTIONAL=' GPL-2.0-only '

WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT
(cd "$SOURCE" && cargo tree --locked --offline -p slicer-app -p slicer-printers -e normal --target "$TARGET" --prefix none --format '{p}|{l}') |
    sed 's/ (\*)$//; s/ (proc-macro)|/|/' | grep -v ' (/\| ([A-Za-z]:\|^$' | LC_ALL=C sort -u >"$WORK/crates"
[ -s "$WORK/crates" ] || { echo "no dependencies found" >&2; exit 1; }

{
    echo "3dy uses the following open source software. Each part keeps its own license."
    echo
    echo "================ Rust standard library"
    echo "Copyright The Rust Project contributors. License: MIT OR Apache-2.0 (texts at the end)."
} >"$OUT"
: >"$WORK/expressions"
while IFS='|' read -r package expression; do
    name=${package% v*} version=${package##* v}
    expression=$(sed 's# */ *# OR #g' <<<"$expression")
    for word in $(tr '()' '  ' <<<"$expression"); do
        case $word in OR | AND | WITH) continue ;; esac
        [[ $ALLOWED == *" $word "* ]] && continue
        [[ $OPTIONAL == *" $word "* && $expression == *" OR "* && $expression != *" AND "* ]] && continue
        echo "license not allowed: $name $version: $expression" >&2
        exit 1
    done
    echo "$expression" >>"$WORK/expressions"
    folder=$VENDOR/$name-$version
    [ -d "$folder" ] || { echo "not vendored: $name $version" >&2; exit 1; }
    printf '\n================ %s %s\nLicense: %s\n' "$name" "$version" "$expression" >>"$OUT"
    find "$folder" -type f \( -iname 'licen[sc]e*' -o -iname 'copying*' -o -iname 'notice*' -o -iname 'unlicense*' -o -iname 'copyright*' \) \
        ! -name '*.rs' | LC_ALL=C sort >"$WORK/texts"
    find "$folder/fonts" -type f -name '*.txt' 2>/dev/null | LC_ALL=C sort >>"$WORK/texts" || :
    while read -r text; do
        printf '\n---- %s\n' "${text#"$folder/"}"
        cat "$text"
    done <"$WORK/texts" >>"$OUT"
    if [ ! -s "$WORK/texts" ] || [ -d "$folder/fonts" ]; then
        authors=$(sed -n '/^authors = \[/,/\]/p' "$folder/Cargo.toml" | tr -d '\n' | sed 's/^authors = \[//; s/\].*//; s/"//g; s/ <[^>]*>//g; s/^ *//; s/, *$//')
        printf '\nCopyright (c) %s\nThe package has no license text of its own; the standard texts are at the end.\n' "${authors:-the $name authors}" >>"$OUT"
    fi
done <"$WORK/crates"
for font in "$SOURCE"/crates/app/assets/*LICENSE*.txt; do
    printf '\n================ font %s\n' "$(basename "$font")"
    cat "$font"
done >>"$OUT"
for text in "$STANDARD"/*.txt; do
    printf '\n================ standard text: %s\n' "$(basename "$text" .txt)"
    cat "$text"
done >>"$OUT"

LC_ALL=C sort -u "$WORK/expressions" | awk '{ part = / (OR|AND) / ? "(" $0 ")" : $0; line = line (NR > 1 ? " AND " : "") part } END { print line }'
