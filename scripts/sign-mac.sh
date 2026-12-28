#!/bin/sh
# Sign the Mac app and have Apple check it, for the release workflow.
#   scripts/sign-mac.sh app    dist/stage/Mellifer.app
#   scripts/sign-mac.sh dmg    dist/*.dmg
# From the environment: CERTIFICATE (the .p12 in base64), CERTIFICATE_PASSWORD,
# APPLE_ID, APPLE_PASSWORD (an app-specific one), TEAM. Without a certificate
# the app only gets a signature that names nobody: it starts on a Mac that
# built it, and macOS refuses it when it was downloaded.
set -eu
cd "$(dirname "$0")/.."
dist="${DIST:-dist}"
app="$dist/stage/${MELLIFER_BUILD_NAME:-Mellifer}.app"
keys="${RUNNER_TEMP:-/tmp}/mellifer-sign.keychain-db"

notarize() {
  xcrun notarytool submit "$1" --apple-id "$APPLE_ID" --password "$APPLE_PASSWORD" \
    --team-id "$TEAM" --wait
}

sign() {
  # The programs first, then the bundle around them.
  for f in "$app"/Contents/MacOS/*; do
    codesign --force "$@" "$f"
  done
  codesign --force "$@" "$app"
}

case "${1:-}" in
  app)
    if [ -z "${CERTIFICATE:-}" ]; then
      sign --sign -
      echo "No certificate: signed by nobody."
      exit 0
    fi
    pass=$(uuidgen)
    p12="${RUNNER_TEMP:-/tmp}/mellifer-sign.p12"
    trap 'rm -f "$p12"' EXIT
    printf %s "$CERTIFICATE" | base64 --decode > "$p12"
    security create-keychain -p "$pass" "$keys"
    security set-keychain-settings -lut 21600 "$keys"
    security unlock-keychain -p "$pass" "$keys"
    security import "$p12" -P "$CERTIFICATE_PASSWORD" -A -t cert -f pkcs12 -k "$keys"
    security set-key-partition-list -S apple-tool:,apple: -s -k "$pass" "$keys" > /dev/null
    # shellcheck disable=SC2046
    security list-keychains -d user -s "$keys" $(security list-keychains -d user | tr -d '"')
    sign --sign "Developer ID Application: " --keychain "$keys" --options runtime --timestamp
    ditto -c -k --keepParent "$app" "$dist/check.zip"
    notarize "$dist/check.zip"
    rm "$dist/check.zip"
    # So that it opens without a connection too, and after an update.
    xcrun stapler staple "$app"
    ;;
  dmg)
    for d in "$dist"/*.dmg; do
      codesign --force --sign "Developer ID Application: " --keychain "$keys" --timestamp "$d"
      notarize "$d"
      xcrun stapler staple "$d"
    done
    security delete-keychain "$keys"
    ;;
  *) echo "usage: scripts/sign-mac.sh app|dmg" >&2; exit 2 ;;
esac
