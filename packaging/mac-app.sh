#!/bin/bash
set -euo pipefail
app="$2/Packover.app/Contents"
version=$(sed -n 's/^version = "\(.*\)"/\1/p' "$(dirname "$0")/../Cargo.toml")
mkdir -p "$app/MacOS" "$app/Resources"
cp "$(dirname "$0")/../assets/icon.icns" "$app/Resources/icon.icns"
cp "$1" "$app/MacOS/packover"
cat > "$app/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleName</key><string>Packover</string>
<key>CFBundleIdentifier</key><string>io.github.cha-afk.packover</string>
<key>CFBundleExecutable</key><string>packover</string>
<key>CFBundleIconFile</key><string>icon</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>$version</string>
<key>NSHighResolutionCapable</key><true/>
<key>NSDesktopFolderUsageDescription</key><string>Backups are kept in Claude-Backups on your Desktop.</string>
</dict></plist>
PLIST
codesign --force --sign - "$2/Packover.app"
