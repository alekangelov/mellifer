#!/bin/sh
# Wrap the mellifer-app binary (and melliferd + mellifer) in Mellifer.app.
# Usage: scripts/bundle-app.sh [debug|release]   (default: release)
set -eu
profile="${1:-release}"
if [ "$profile" = release ]; then cargo build --release -p mellifer-app -p mellifer-daemon -p mellifer-cli; else cargo build -p mellifer-app -p mellifer-daemon -p mellifer-cli; fi
out="target/$profile/Mellifer.app"
mkdir -p "$out/Contents/MacOS" "$out/Contents/Resources"
sh scripts/box-helper.sh "target/$profile"
cp -R "target/$profile/box" "$out/Contents/Resources/"
for bin in mellifer-app melliferd mellifer; do cp "target/$profile/$bin" "$out/Contents/MacOS/"; done
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
cat > "$out/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleName</key><string>Mellifer</string>
<key>CFBundleDisplayName</key><string>Mellifer</string>
<key>CFBundleIdentifier</key><string>dev.mellifer.app</string>
<key>CFBundleExecutable</key><string>mellifer-app</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>${version:-0.1.0}</string>
<key>NSHighResolutionCapable</key><true/>
<key>LSMinimumSystemVersion</key><string>13.0</string>
</dict></plist>
PLIST
echo "$out"
