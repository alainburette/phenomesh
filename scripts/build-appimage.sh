#!/usr/bin/env bash
#   * Vulkan + Wayland/X11/xkbcommon are dlopen'd at runtime, so linuxdeploy's ELF NEEDED scan misses
#     them. We bundle ONLY the windowing libs and deliberately evict the Vulkan loader / Mesa / libGL /
#     libdrm / libgbm — those must come from the HOST so the real GPU driver and its ICDs are used.
#   * linuxdeploy/appimagetool run with APPIMAGE_EXTRACT_AND_RUN=1, so the build host needs no FUSE.
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
PACKAGING="$REPO_ROOT/packaging"
DIST="$REPO_ROOT/dist"
APPDIR="$DIST/Phenomesh.AppDir"
TOOLS="${PHENOMESH_APPIMAGE_TOOLS:-$DIST/tools}"
ARCH="x86_64"
export APPIMAGE_EXTRACT_AND_RUN=1

VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' "$REPO_ROOT/Cargo.toml" | head -1)"
OUT_APPIMAGE="$DIST/Phenomesh-${ARCH}.AppImage"
echo ">> Phenomesh $VERSION ($ARCH)"
mkdir -p "$DIST" "$TOOLS"

echo ">> cargo build --release"
( cd "$REPO_ROOT" && cargo build --release --locked --bin phenomesh )
BIN="$REPO_ROOT/target/release/phenomesh"

rm -rf "$APPDIR"
install -Dm755 "$BIN" "$APPDIR/usr/bin/phenomesh"
install -Dm644 "$PACKAGING/phenomesh.desktop" "$APPDIR/usr/share/applications/phenomesh.desktop"
install -Dm644 "$PACKAGING/phenomesh.png" "$APPDIR/usr/share/icons/hicolor/256x256/apps/phenomesh.png"
install -Dm644 "$PACKAGING/phenomesh-512.png" "$APPDIR/usr/share/icons/hicolor/512x512/apps/phenomesh.png"
install -Dm644 "$REPO_ROOT/LICENSE" "$APPDIR/usr/share/doc/phenomesh/LICENSE"
install -Dm644 "$REPO_ROOT/THIRD-PARTY-LICENSES.html" "$APPDIR/usr/share/doc/phenomesh/THIRD-PARTY-LICENSES.html"

fetch() {
  local url="$1" dest="$2" expected="$3"
  if [[ -f "$dest" && "$(sha256sum "$dest" | awk '{print $1}')" == "$expected" ]]; then
    chmod +x "$dest"
    return 0
  fi
  echo ">> downloading $(basename "$dest")"
  curl -fL --retry 3 -o "$dest.download" "$url"
  if [[ "$(sha256sum "$dest.download" | awk '{print $1}')" != "$expected" ]]; then
    rm -f "$dest.download"
    echo "!! SHA-256 mismatch for $url" >&2
    return 1
  fi
  mv "$dest.download" "$dest"
  chmod +x "$dest"
}
LINUXDEPLOY="$TOOLS/linuxdeploy-${ARCH}.AppImage"
APPIMAGETOOL="$TOOLS/appimagetool-${ARCH}.AppImage"
APPIMAGE_RUNTIME="$TOOLS/runtime-${ARCH}"
fetch "https://github.com/linuxdeploy/linuxdeploy/releases/download/1-alpha-20251107-1/linuxdeploy-${ARCH}.AppImage" \
  "$LINUXDEPLOY" "c20cd71e3a4e3b80c3483cef793cda3f4e990aca14014d23c544ca3ce1270b4d"
fetch "https://github.com/AppImage/appimagetool/releases/download/1.9.1/appimagetool-${ARCH}.AppImage" \
  "$APPIMAGETOOL" "ed4ce84f0d9caff66f50bcca6ff6f35aae54ce8135408b3fa33abfc3cb384eb0"
fetch "https://github.com/AppImage/type2-runtime/releases/download/20251108/runtime-${ARCH}" \
  "$APPIMAGE_RUNTIME" "2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d"

declare -a EXTRA_LIBS=()
LDCONFIG_CACHE="$(ldconfig -p || true)"
add_lib() {
  local soname="$1" found
  found="$(printf '%s\n' "$LDCONFIG_CACHE" | awk -v n="$soname" '
    $1 == n { if (fallback == "") fallback = $NF; if ($0 ~ /\(libc6,x86-64\)/) preferred = $NF }
    END { if (preferred != "") print preferred; else if (fallback != "") print fallback }')"
  if [[ -n "$found" && -e "$found" ]]; then
    EXTRA_LIBS+=("--library" "$found")
    echo "   + bundling $soname -> $found"
  else
    echo "   ! $soname not found on build host (skipping)"
  fi
}
echo ">> resolving dlopen'd windowing libs"
for so in libwayland-client.so.0 libwayland-cursor.so.0 libxkbcommon.so.0 \
          libX11.so.6 libX11-xcb.so.1 libxcb.so.1 libxcb-dri3.so.0; do
  add_lib "$so"
done

echo ">> linuxdeploy"
"$LINUXDEPLOY" --appdir "$APPDIR" \
  --executable "$APPDIR/usr/bin/phenomesh" \
  --desktop-file "$APPDIR/usr/share/applications/phenomesh.desktop" \
  --icon-file "$PACKAGING/phenomesh.png" \
  "${EXTRA_LIBS[@]}"

echo ">> removing bundled GPU/GL libs (must come from the host)"
find "$APPDIR" -type f \( \
       -name 'libvulkan.so*' -o -name 'libGL.so*' -o -name 'libGLX*.so*' -o \
       -name 'libEGL.so*' -o -name 'libGLdispatch.so*' -o \
       -name 'libdrm*.so*' -o -name 'libgbm.so*' -o -name 'libxcb-glx*.so*' \
     \) -print -delete || true

echo ">> appimagetool -> $OUT_APPIMAGE"
rm -f "$OUT_APPIMAGE"
( cd "$DIST" && ARCH="$ARCH" "$APPIMAGETOOL" --runtime-file "$APPIMAGE_RUNTIME" "$APPDIR" "$OUT_APPIMAGE" )
( cd "$DIST" && sha256sum "$(basename "$OUT_APPIMAGE")" > "$(basename "$OUT_APPIMAGE").sha256" )
echo ">> done: $OUT_APPIMAGE"
echo ">> it runs where glibc is at least this build host's ($(getconf GNU_LIBC_VERSION));"
echo "   scripts/build-appimage-docker.sh builds against glibc 2.35, for Ubuntu 22.04 and newer"
