#!/bin/bash
# Wraps the release dbx-gpui binary in a macOS app ("DBX GPUI.app") so it opens
# from Finder, Launchpad, Spotlight or the Dock instead of ./target/release/dbx-gpui.
# Assets are embedded in the binary, so the bundle only needs the binary, the icon
# and an Info.plist.
#
# Usage: bash scripts/gpui/bundle-macos.sh [--build] [--install]
#   --build    run `cargo build --release -p dbx-gpui` first
#   --install  copy the app to /Applications (replaces an older "DBX GPUI.app")
# Env: DBX_SIGN_IDENTITY="<certificate name>" signs with a fixed identity (see below).
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
APP_NAME="DBX GPUI"
BUNDLE_ID="com.dbx.lite.gpui-dev" # same as app_paths::APP_IDENTIFIER
BIN="$ROOT/target/release/dbx-gpui"
ICON="$ROOT/src-tauri/icons/icon.icns"
OUT="$ROOT/target/release/bundle/$APP_NAME.app"

BUILD=0
INSTALL=0
for arg in "$@"; do
  case "$arg" in
    --build) BUILD=1 ;;
    --install) INSTALL=1 ;;
    *) echo "unknown option: $arg" >&2; exit 2 ;;
  esac
done

if [ "$BUILD" = 1 ]; then
  (cd "$ROOT" && cargo build --release -p dbx-gpui)
fi
if [ ! -x "$BIN" ]; then
  echo "missing $BIN — run with --build, or: cargo build --release -p dbx-gpui" >&2
  exit 1
fi

VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' "$ROOT/crates/dbx-gpui/Cargo.toml" | head -1)"

rm -rf "$OUT"
mkdir -p "$OUT/Contents/MacOS" "$OUT/Contents/Resources"
cp "$BIN" "$OUT/Contents/MacOS/dbx-gpui"
cp "$ICON" "$OUT/Contents/Resources/icon.icns"
cat > "$OUT/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>$APP_NAME</string>
  <key>CFBundleDisplayName</key><string>$APP_NAME</string>
  <key>CFBundleIdentifier</key><string>$BUNDLE_ID</string>
  <key>CFBundleExecutable</key><string>dbx-gpui</string>
  <key>CFBundleIconFile</key><string>icon</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$VERSION</string>
  <key>CFBundleVersion</key><string>$VERSION</string>
  <key>LSMinimumSystemVersion</key><string>11.0</string>
  <key>LSApplicationCategoryType</key><string>public.app-category.developer-tools</string>
  <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
PLIST

# Signing. The Keychain remembers "Always Allow" per signing identity. An ad-hoc
# signature ("-") changes with every build, so macOS asks again after each rebuild.
# Set DBX_SIGN_IDENTITY to a fixed code-signing certificate (for example a
# self-signed "DBX Local Signing" made in Keychain Access) to keep the approval.
IDENTITY="${DBX_SIGN_IDENTITY:--}"
codesign --force --deep --sign "$IDENTITY" "$OUT" >/dev/null
echo "signed with: $([ "$IDENTITY" = "-" ] && echo "ad-hoc (Keychain asks again after each rebuild)" || echo "$IDENTITY")"
echo "built: $OUT"

if [ "$INSTALL" = 1 ]; then
  rm -rf "/Applications/$APP_NAME.app"
  ditto "$OUT" "/Applications/$APP_NAME.app"
  echo "installed: /Applications/$APP_NAME.app"
fi
