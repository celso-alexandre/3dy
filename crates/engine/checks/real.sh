#!/bin/bash
set -u
usage="usage: real.sh OUTPUT_FOLDER LOCK_FILE HEAVY_FILE HEAVY_MACHINE [FILE MACHINE]..."
[ $# -ge 4 ] && [ $(($# % 2)) -eq 0 ] || { echo "$usage"; exit 2; }
output=$1 lock=$2 heavy=$3 machine=$4
shift 4
programs=${CARGO_TARGET_DIR:?set it to a folder on disk}/release/examples
cd "$(dirname "$0")/../../.." || exit 2
cargo build --release --offline -p slicer-engine --examples || exit 2
mkdir -p "$output"
exec 9>"$lock"
flock -w 1500 9 || { echo "another slicer is running"; exit 3; }
[ "$(df --output=avail -BG "$output" | tail -1 | tr -dc 0-9)" -ge 40 ] || [ "$(stat -f -c %T "$output")" = tmpfs ] || { echo "not enough free disk"; exit 4; }
[ "$(free -g | awk '/^Mem/{print $7}')" -ge 12 ] || { echo "not enough free memory"; exit 4; }
failed=0

"$programs/stress" "$heavy" "$output/stress" "$machine" 9>&- || failed=1

"$programs/slice" "$heavy" "$output/killed" "$machine" > /dev/null 2>&1 9>&- &
process=$!
seen=no
for _ in $(seq 200); do
    pgrep -f "/app/bin/.*$output/killed" > /dev/null && seen=yes && break
    sleep 0.05
done
sleep 1
[ $seen = yes ] && kill -0 $process || { echo "the engine was not running when the app was killed"; failed=1; }
kill -9 $process
wait $process 2> /dev/null
sleep 0.5
if pgrep -f "/app/bin/.*$output/killed" > /dev/null; then
    echo "the engine survived the app"
    failed=1
else
    echo "the engine died with the app"
fi

while [ $# -ge 2 ]; do
    "$programs/slice" "$1" "$output/$(basename "$1" .3mf)" "$2" 9>&- || failed=1
    shift 2
done
exit $failed
