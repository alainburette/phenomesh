#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
PACKAGING="$REPO_ROOT/packaging"
DIST="$REPO_ROOT/dist"
APP="$DIST/Phenomesh.app"
read -r -a ARCHS <<< "${PHENOMESH_MAC_ARCHS:-aarch64 x86_64}"

VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' "$REPO_ROOT/Cargo.toml" | head -1)"
if [[ ${#ARCHS[@]} -gt 1 ]]; then LABEL="universal"; else LABEL="${ARCHS[0]}"; fi
OUT_DMG="$DIST/Phenomesh-macos-${LABEL}.dmg"
echo ">> Phenomesh $VERSION (macOS ${ARCHS[*]})"
mkdir -p "$DIST"

BINS=()
for arch in "${ARCHS[@]}"; do
  target="${arch}-apple-darwin"
  rustup target add "$target" >/dev/null
  echo ">> cargo build --release --target $target"
  ( cd "$REPO_ROOT" && cargo build --release --locked --bin phenomesh --target "$target" )
  BINS+=("$REPO_ROOT/target/$target/release/phenomesh")
done

rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$REPO_ROOT/LICENSE" "$REPO_ROOT/THIRD-PARTY-LICENSES.html" "$APP/Contents/Resources/"
echo ">> lipo -> Phenomesh.app/Contents/MacOS/phenomesh"
lipo -create "${BINS[@]}" -output "$APP/Contents/MacOS/phenomesh"

echo ">> icon"
ICONSET="$DIST/phenomesh.iconset"
rm -rf "$ICONSET" && mkdir -p "$ICONSET"
for size in 16 32 128 256 512; do
  sips -z "$size" "$size" "$PACKAGING/phenomesh-512.png" --out "$ICONSET/icon_${size}x${size}.png" >/dev/null
  double=$((size * 2))
  if [[ $double -le 512 ]]; then
    sips -z "$double" "$double" "$PACKAGING/phenomesh-512.png" --out "$ICONSET/icon_${size}x${size}@2x.png" >/dev/null
  fi
done
iconutil -c icns "$ICONSET" -o "$APP/Contents/Resources/phenomesh.icns"
rm -rf "$ICONSET"

cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>Phenomesh</string>
  <key>CFBundleDisplayName</key><string>Phenomesh</string>
  <key>CFBundleIdentifier</key><string>org.phenomesh.Phenomesh</string>
  <key>CFBundleExecutable</key><string>phenomesh</string>
  <key>CFBundleIconFile</key><string>phenomesh</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>${VERSION}</string>
  <key>CFBundleVersion</key><string>${VERSION}</string>
  <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
  <key>LSApplicationCategoryType</key><string>public.app-category.graphics-design</string>
  <key>LSMinimumSystemVersion</key><string>11.0</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSSupportsAutomaticGraphicsSwitching</key><true/>
</dict>
</plist>
PLIST
plutil -lint "$APP/Contents/Info.plist" >/dev/null

echo ">> codesign (ad hoc)"
codesign --force --deep --sign - "$APP"
codesign --verify --strict "$APP"

echo ">> hdiutil -> $OUT_DMG"
STAGE="$DIST/dmg-stage"
rm -rf "$STAGE" "$OUT_DMG" && mkdir -p "$STAGE"
cp -R "$APP" "$STAGE/"
cp "$REPO_ROOT/LICENSE" "$REPO_ROOT/THIRD-PARTY-LICENSES.html" "$STAGE/"
ln -s /Applications "$STAGE/Applications"
hdiutil create -quiet -volname "Phenomesh $VERSION" -srcfolder "$STAGE" -fs HFS+ -format UDZO "$OUT_DMG"
rm -rf "$STAGE"
( cd "$DIST" && shasum -a 256 "$(basename "$OUT_DMG")" > "$(basename "$OUT_DMG").sha256" )
echo ">> done: $APP"
echo ">> done: $OUT_DMG"
echo ">> ad-hoc signed, not notarized: on another Mac, Gatekeeper blocks the first launch."
echo '   Right-click the app and choose Open, or run: xattr -dr com.apple.quarantine Phenomesh.app'
