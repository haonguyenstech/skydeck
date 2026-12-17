#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
case "${1:-}" in
  "") profile=release; cargo build --release --locked ;;
  --debug) profile=debug; cargo build --locked ;;
  *) echo "Usage: $0 [--debug]" >&2; exit 1 ;;
esac
identity=${SKYDECK_SIGN_IDENTITY:-}
if test -z "$identity"; then
  identities=$(/usr/bin/security find-identity -v -p codesigning |
    awk '/"Apple Development:|"Developer ID Application:/ {print $2}' | sort -u)
  if test "$(printf '%s\n' "$identities" | awk 'NF {count++} END {print count+0}')" -eq 1; then
    identity="$identities"
  else
    identity=-
  fi
fi
app="dist/Skydeck.app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Frameworks" "$app/Contents/Resources/Fonts"
# Google Sans Flex (SIL OFL), same family as the AI Form Filler UI; registered at launch.
install -m 644 assets/fonts/GoogleSansFlex.ttf "$app/Contents/Resources/Fonts/GoogleSansFlex.ttf"
# App icon from assets/icon/skydeck-1024.png (regenerate with: swift scripts/make-icon.swift assets/icon).
iconset=$(mktemp -d)/AppIcon.iconset
mkdir -p "$iconset"
for size in 16 32 128 256 512; do
  /usr/bin/sips -z $size $size assets/icon/skydeck-1024.png --out "$iconset/icon_${size}x${size}.png" >/dev/null
  double=$((size * 2))
  /usr/bin/sips -z $double $double assets/icon/skydeck-1024.png --out "$iconset/icon_${size}x${size}@2x.png" >/dev/null
done
/usr/bin/iconutil -c icns "$iconset" -o "$app/Contents/Resources/AppIcon.icns"
rm -rf "$(dirname "$iconset")"
install -m 755 "target/$profile/skydeck" "$app/Contents/MacOS/skydeck"
bridge=$("target/$profile/skydeck" native-path)
install -m 755 "$bridge" "$app/Contents/Frameworks/libskydeck_native.dylib"
/usr/bin/codesign --force --timestamp=none --sign "$identity" "$app/Contents/Frameworks/libskydeck_native.dylib"
cat > "$app/Contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>Skydeck</string>
  <key>CFBundleDisplayName</key><string>Skydeck</string>
  <key>CFBundleExecutable</key><string>skydeck</string>
  <key>CFBundleIdentifier</key><string>local.skydeck.desktop</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleIconFile</key><string>AppIcon</string>
  <key>CFBundleShortVersionString</key><string>0.5.0</string>
  <key>CFBundleVersion</key><string>8</string>
  <key>LSUIElement</key><true/>
  <key>NSMicrophoneUsageDescription</key><string>Skydeck sends microphone audio to OpenAI Realtime or Gemini Live during Live sessions and listens locally or with Apple Speech in local mode.</string>
  <key>NSSpeechRecognitionUsageDescription</key><string>Skydeck transcribes your spoken desktop commands using Apple Speech.</string>
  <key>NSScreenCaptureUsageDescription</key><string>Skydeck sends frames from your screen to OpenAI Realtime or Gemini Live during Live sessions to locate on-screen controls.</string>
  <key>NSCalendarsFullAccessUsageDescription</key><string>Skydeck reads synced calendars on this Mac to find your next Microsoft Teams meeting.</string>
  <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
PLIST
/usr/bin/codesign --force --timestamp=none --sign "$identity" "$app"
printf '%s\n' "$app"
