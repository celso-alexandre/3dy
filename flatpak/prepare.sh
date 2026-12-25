#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
cargo vendor --locked ${CARGO_VENDOR_OPTIONS:-} --versioned-dirs vendor >/dev/null
packaging/notices.sh . vendor THIRD-PARTY-NOTICES.txt
