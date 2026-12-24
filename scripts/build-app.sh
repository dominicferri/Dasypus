#!/bin/zsh
set -euo pipefail

ROOT="${0:A:h:h}"
VERSION="$(awk -F'"' '/^version = / {print $2; exit}' "$ROOT/Cargo.toml")"
# Fresh staging folder per build, so files from an older bundle layout
# (such as the 0.2 Terminal launcher) never end up sealed into this one.
STAGE="$HOME/.local/share/dasypus/stage-$(date +%Y%m%d-%H%M%S)"
APP="$STAGE/Dasypus.app"
FINAL_DIR="$ROOT/build/$VERSION"
FINAL="$FINAL_DIR/Dasypus.app"
# Apple silicon only: macOS 27 warns that apps carrying Intel code will not
# open in macOS 28, and every Mac that runs macOS 28 is Apple silicon.
ARM="${CARGO_TARGET_DIR:-$ROOT/target}/aarch64-apple-darwin/release/Dasypus"
ICON="$ROOT/assets/Dasypus.icns"

if [[ ! -f "$ICON" ]]; then
    echo "error: missing $ICON" >&2
    exit 1
fi
if [[ -e "$FINAL" ]]; then
    echo "error: $FINAL already exists; move it aside before rebuilding this version" >&2
    exit 1
fi

export MACOSX_DEPLOYMENT_TARGET=12.0
cargo build --locked --manifest-path "$ROOT/Cargo.toml" --release --target aarch64-apple-darwin

mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$ROOT/LICENSE" "$APP/Contents/Resources/LICENSE"
cp "$ICON" "$APP/Contents/Resources/Dasypus.icns"
cp "$ARM" "$APP/Contents/MacOS/Dasypus"
if [[ "$(lipo -archs "$APP/Contents/MacOS/Dasypus")" != "arm64" ]]; then
    echo "error: the executable must contain only arm64 code" >&2
    exit 1
fi

cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleDisplayName</key><string>Dasypus</string>
    <key>CFBundleIconFile</key><string>Dasypus</string>
    <key>CFBundleIconName</key><string>Dasypus</string>
    <key>CFBundleExecutable</key><string>Dasypus</string>
    <key>CFBundleIdentifier</key><string>com.dferri.dasypus</string>
    <key>CFBundleName</key><string>Dasypus</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>$VERSION</string>
    <key>CFBundleVersion</key><string>19</string>
    <key>LSApplicationCategoryType</key><string>public.app-category.utilities</string>
    <key>LSMinimumSystemVersion</key><string>12.0</string>
    <key>NSHighResolutionCapable</key><true/>
    <key>NSSupportsAutomaticGraphicsSwitching</key><true/>
    <key>NSDesktopFolderUsageDescription</key><string>Dasypus looks for leftover installer files and measures folder sizes on your Desktop. It moves nothing without your review.</string>
    <key>NSDocumentsFolderUsageDescription</key><string>Dasypus looks for leftover installer files and measures folder sizes in Documents. It moves nothing without your review.</string>
    <key>NSDownloadsFolderUsageDescription</key><string>Dasypus looks for leftover installer files and measures folder sizes in Downloads. It moves nothing without your review.</string>
    <key>NSRemovableVolumesUsageDescription</key><string>Dasypus looks for files to clean up on a drive that you choose, and measures its folders. It moves nothing without your review.</string>
    <key>NSNetworkVolumesUsageDescription</key><string>Dasypus looks for files to clean up on a network share that you choose, and measures its folders. It moves nothing without your review.</string>
    <key>NSAppleEventsUsageDescription</key><string>When macOS does not let Dasypus move an item you reviewed, Dasypus asks Finder to move it to the Trash instead. Put Back still works.</string>
</dict>
</plist>
PLIST

chmod 755 "$APP/Contents/MacOS/Dasypus"
xattr -cr "$APP"
signed=0
for attempt in 1 2 3; do
    if codesign --force --options runtime --entitlements "$ROOT/scripts/Dasypus.entitlements" --sign - "$APP" 2>/dev/null; then
        signed=1
        break
    fi
    xattr -cr "$APP"
    /bin/sleep 1
done
if [[ $signed -ne 1 ]]; then
    echo "error: ad-hoc codesign failed" >&2
    exit 1
fi
codesign --verify --deep --strict "$APP"
mkdir -p "$FINAL_DIR"
ditto --noextattr --norsrc "$APP" "$FINAL"
codesign --verify --deep --strict "$FINAL"
plutil -lint "$FINAL/Contents/Info.plist"
lipo -info "$FINAL/Contents/MacOS/Dasypus"
echo "Built: $FINAL"
