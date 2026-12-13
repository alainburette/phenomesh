#!/usr/bin/env bash
# Each test runs in a process of its own: the peak RSS a test reports is its process's VmHWM,
# which an earlier test in the same process would have set.
#
# The tests read meshes that are not in the repository. Name them in the environment, or in
# scripts/example-tests.env, which is not tracked:
#   PHENOMESH_EXAMPLE      an STL of one object (default: the lab's example STL in this folder)
#   PHENOMESH_EXAMPLE_OBJ  a Pleiad OBJ with more than one region
#   PHENOMESH_PAIR_KO      a second STL, compared with the first
set -euo pipefail
cd "$(dirname "$0")/.."
if [[ -f scripts/example-tests.env ]]; then
    set -a
    source scripts/example-tests.env
    set +a
fi

cargo test --release --lib --no-run
listing=$(cargo test --release --lib -- --ignored --list "${1:-}")
mapfile -t tests < <(sed -n 's/: test$//p' <<<"$listing")
if ((${#tests[@]} == 0)); then
    echo "no ignored tests match '${1:-}'" >&2
    exit 1
fi
failed=()
for name in "${tests[@]}"; do
    systemd-run --user --scope -p MemoryMax=8G \
        cargo test --release --lib -- --ignored --exact "$name" --nocapture ||
        failed+=("$name")
done
if ((${#failed[@]})); then
    printf 'failed: %s\n' "${failed[@]}" >&2
    exit 1
fi
