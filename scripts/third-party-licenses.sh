#!/usr/bin/env bash
# Writes THIRD-PARTY-LICENSES.html: the licences of the fonts and libraries built into Phenomesh.
# Run it whenever Cargo.lock changes. With --check it writes nothing and fails if the page is out of date.
# It needs cargo-about 0.9.3: cargo install cargo-about --locked --version 0.9.3 --features cli
set -euo pipefail
cd "$(dirname "$0")/.."
out=THIRD-PARTY-LICENSES.html

if [[ "${1:-}" == --check ]]; then
    fresh="$(mktemp)"
    trap 'rm -f "$fresh"' EXIT
    cargo about generate --locked about.hbs -o "$fresh"
    if ! cmp -s "$fresh" "$out"; then
        echo "$out is out of date: run scripts/third-party-licenses.sh" >&2
        exit 1
    fi
    echo "$out is up to date"
else
    cargo about generate --locked about.hbs -o "$out"
    echo "wrote $out"
fi
