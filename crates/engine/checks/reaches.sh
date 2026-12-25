#!/bin/bash
set -u
[ $# -ge 2 ] || { echo "usage: reaches.sh OUTPUT_FOLDER MACHINE [PART_OF_NAME]"; exit 2; }
output=$1 machine=$2 part=${3-}
export TMPDIR=${TMPDIR:-$HOME/.cache/3dy-checks}
cd "$(dirname "$0")/../../.." || exit 2
[ "$(df --output=avail -BG "$HOME" | tail -1 | tr -dc 0-9)" -ge 40 ] || { echo "not enough free disk"; exit 4; }
cargo build --release --offline -p slicer-engine --example reaches || exit 2
mkdir -p "$output" "$TMPDIR"
exec 9>>"$TMPDIR/3dy.lock"
flock -w 1500 9 || { echo "another slicer is running"; exit 3; }
[ "$(free -g | awk '/^Mem/{print $7}')" -ge 12 ] || { echo "not enough free memory"; exit 4; }
nice -n 10 "${CARGO_TARGET_DIR:?set it to a folder on disk}/release/examples/reaches" "$machine" "$output/reaches-$machine" ${part:+"$part"} 9>&-
result=$?
rm -rf "${output:?}/reaches-${machine:?}"
exit $result
