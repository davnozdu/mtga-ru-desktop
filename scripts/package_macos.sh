#!/bin/sh
# Сборка «MTGA RU.app» и dist/mtga-ru-macos.zip.
#   приложение — universal (arm64 + x86_64), агент — нативный C++ для Apple Silicon (native-agent/)
# Локально: ./scripts/package_macos.sh   (нужны rustup-цели aarch64/x86_64-apple-darwin и Xcode CLT)
set -e
cd "$(dirname "$0")/.."
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
APP="dist/MTGA RU.app"

cargo build --release -p mtga-ru-app --target aarch64-apple-darwin
cargo build --release -p mtga-ru-app --target x86_64-apple-darwin
./native-agent/build_mac.sh

rm -rf "$APP" dist/mtga-ru-macos.zip
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
lipo -create \
  target/aarch64-apple-darwin/release/mtga-ru \
  target/x86_64-apple-darwin/release/mtga-ru \
  -output "$APP/Contents/MacOS/mtga-ru"
chmod +x "$APP/Contents/MacOS/mtga-ru"
cp native-agent/out/libmtga_ru.dylib "$APP/Contents/Resources/libmtga_ru.dylib"
cp assets/icon/icon.icns "$APP/Contents/Resources/AppIcon.icns"
cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>MTGA RU</string>
  <key>CFBundleDisplayName</key><string>MTGA RU</string>
  <key>CFBundleIdentifier</key><string>cz.davnozdu.mtga-ru-desktop</string>
  <key>CFBundleVersion</key><string>$VERSION</string>
  <key>CFBundleShortVersionString</key><string>$VERSION</string>
  <key>CFBundleExecutable</key><string>mtga-ru</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleIconFile</key><string>AppIcon</string>
  <key>LSMinimumSystemVersion</key><string>12.0</string>
</dict>
</plist>
PLIST
codesign --force --sign - --identifier cz.davnozdu.mtga-ru-desktop.agent "$APP/Contents/Resources/libmtga_ru.dylib"
codesign --force --deep --sign - --identifier cz.davnozdu.mtga-ru-desktop "$APP"
(cd dist && ditto -c -k --sequesterRsrc --keepParent "MTGA RU.app" mtga-ru-macos.zip)
ls -l dist/mtga-ru-macos.zip
