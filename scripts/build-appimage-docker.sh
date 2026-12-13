#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
IMAGE="phenomesh-appimage-builder:22.04"

command -v docker >/dev/null || { echo "!! docker not found on PATH" >&2; exit 1; }

echo ">> repo:  $REPO_ROOT"
echo ">> image: $IMAGE"
docker build -t "$IMAGE" "$SCRIPT_DIR/appimage-docker"

docker run --rm \
  -v "$REPO_ROOT":/src/phenomesh \
  -v phenomesh-docker-target:/src/phenomesh/target \
  -v phenomesh-docker-cargo-registry:/opt/cargo/registry \
  -e HOST_UID="$(id -u)" -e HOST_GID="$(id -g)" \
  -w /src/phenomesh \
  "$IMAGE" \
  bash -euo pipefail -c '
    ldconfig
    scripts/build-appimage.sh
    chown -R "$HOST_UID:$HOST_GID" dist
  '

echo ">> done — AppImage is in $REPO_ROOT/dist (glibc 2.35 → runs on Ubuntu 22.04+)."
