#!/bin/bash
set -euo pipefail
HERE=$(cd "$(dirname "$0")" && pwd)
OUT=$(realpath -m "$1")
URL=https://github.com/pwilkin/trellis.cpp
COMMIT=7c600c64b547fddb989c66df0b1cb045add788ed
GGML_URL=https://github.com/pwilkin/ggml
GGML_COMMIT=f8697b33795db2ee6a2569b40853ca6aaa69f9b9
WORK=$(mktemp -d "${TMPDIR:-/var/tmp}/threedy-generator.XXXXXX")
trap 'rm -rf "$WORK"' EXIT

get() {
    git init -q "$3"
    git -C "$3" fetch -q --depth 1 "$1" "$2"
    git -C "$3" checkout -q --detach FETCH_HEAD
    [ "$(git -C "$3" rev-parse HEAD)" = "$2" ]
}
get "${TRELLIS_SOURCE:-$URL}" $COMMIT "$WORK/source"
get "${GGML_SOURCE:-$GGML_URL}" $GGML_COMMIT "$WORK/source/thirdparty/ggml"
git -C "$WORK/source" apply "$HERE/stages.patch"

FLAGS="-ffile-prefix-map=$WORK/source=/generator"
cmake -S "$WORK/source" -B "$WORK/build" -DCMAKE_BUILD_TYPE=Release -DBUILD_SHARED_LIBS=OFF \
    -DGGML_VULKAN=ON -DGGML_NATIVE=OFF -DGGML_OPENMP=OFF -DGGML_CCACHE=OFF -DTRELLIS_WEBP=OFF \
    -DGGML_AVX=ON -DGGML_AVX2=ON -DGGML_FMA=ON -DGGML_F16C=ON -DGGML_BMI2=ON \
    -DCMAKE_C_FLAGS="$FLAGS" -DCMAKE_CXX_FLAGS="$FLAGS" \
    -DCMAKE_EXE_LINKER_FLAGS="${LINK--static-libstdc++ -static-libgcc} -Wl,-z,relro,-z,now"
cmake --build "$WORK/build" --target trellis-cli -j "${JOBS:-$(nproc)}"
strip "$WORK/build/trellis-cli"
if grep -aq "$WORK" "$WORK/build/trellis-cli"; then echo "a build path is in the program" >&2; exit 1; fi

mkdir -p "$OUT"
install -m 755 "$WORK/build/trellis-cli" "$OUT/trellis-cli"
{
    echo "trellis-cli is trellis.cpp $COMMIT with 3dy's generator/stages.patch."
    for file in LICENSE thirdparty/ggml/LICENSE thirdparty/cgltf/LICENSE thirdparty/fqms/LICENSE.md thirdparty/meshoptimizer/LICENSE.md; do
        printf '\n==== %s ====\n\n' "$file"
        cat "$WORK/source/$file"
    done
    printf '\n==== thirdparty/xatlas ====\n\n'
    sed -n '/^MIT License/,/^\*\//p' "$WORK/source/thirdparty/xatlas/xatlas.h" | head -60
    printf '\n==== thirdparty/stb ====\n\n'
    tail -45 "$WORK/source/thirdparty/stb/stb_image.h"
} >"$OUT/GENERATOR-NOTICES.txt"
