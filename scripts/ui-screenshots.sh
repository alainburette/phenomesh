#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
sizes=("$@")
((${#sizes[@]})) || sizes=(1600x1000 1440x900)
cargo test --release --lib --no-run
for size in "${sizes[@]}"; do
    out="target/ui-shots/$size"
    mkdir -p "$out"
    systemd-run --user --scope -q -p MemoryMax=8G \
        --setenv=PHENOMESH_UI_SHOTS="$PWD/$out" \
        --setenv=PHENOMESH_UI_WIDTH="${size%x*}" \
        --setenv=PHENOMESH_UI_HEIGHT="${size#*x}" \
        cargo test --release --lib -- --ignored --exact app::tests::ui_screenshots
    echo "wrote $out"
done
