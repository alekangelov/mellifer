#!/bin/sh
# Make what people download, for the system this runs on, in dist/.
#   scripts/package.sh build    build everything and lay it out in dist/stage
#   scripts/package.sh pack     pack dist/stage: installer, dmg, archive, .deb, update
# Between the two is the moment to sign the programs (.github/workflows/release.yml).
# On Windows run it in Git Bash. docs/RELEASE.md has the rest.
#
# DIST: another folder than dist/. TARGET: another kind of computer to build
# for, as rustc names it. MELLIFER_BUILD_*: a test product (crates/sys/src/product.rs).
set -eu
cd "$(dirname "$0")/.."
dist="${DIST:-dist}"
stage="$dist/stage"
root="${CARGO_TARGET_DIR:-target}"
built="$root/${TARGET:+$TARGET/}release"
tools="$root/release"
name="${MELLIFER_BUILD_NAME:-Mellifer}"
id="${MELLIFER_BUILD_ID:-mellifer}"
version="${MELLIFER_BUILD_VERSION:-$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)}"
case "$(uname -s)" in
  Darwin) os=macos ;;
  Linux) os=linux ;;
  *) os=windows ;;
esac
case "${TARGET:-$(uname -m)}" in
  aarch64* | arm64*) arch=aarch64 ;;
  *) arch=x86_64 ;;
esac
kind="$os-$arch"
exe=""
[ "$os" = windows ] && exe=.exe

build() {
  t="${TARGET:+--target=$TARGET}"
  app="-p mellifer-app"
  # There is no app for Linux yet: the service and the command.
  [ "$os" = linux ] && app=""
  cargo build --release --locked $t $app -p mellifer-daemon -p mellifer-cli
  cargo build --release --locked $t -p mellifer-update --bins
  # Ours alone, for the computer that packs.
  cargo build --release --locked -p mellifer-update --bin mellifer-release --features release
  if [ -z "${BOX_HELPERS:-}" ]; then
    sh scripts/box-helper.sh "$built"
    # The service for boxes that stay on. Only a Linux with musl's C compiler
    # makes it, for its own kind; without it the app says it brings none.
    if command -v musl-gcc > /dev/null; then
      sh scripts/box-service.sh "$built"
    fi
    BOX_HELPERS="$built/box"
  fi
  rm -rf "$stage"
  if [ "$os" = macos ]; then
    c="$stage/$name.app/Contents"
    programs="$c/MacOS"
    box="$c/Resources/box"
    mkdir -p "$programs" "$c/Resources"
    plist "$c/Info.plist"
    picture "$c/Resources" || echo "no icon"
  else
    programs="$stage"
    box="$stage/box"
  fi
  mkdir -p "$programs" "$box"
  all="melliferd mellifer mellifer-setup"
  [ "$os" = linux ] || all="$all mellifer-app"
  [ "$os" = windows ] && all="$all mellifer-open mellifer-command"
  for p in $all; do
    cp "$built/$p$exe" "$programs/"
    [ "$os" = windows ] || strip "$programs/$p"
  done
  cp "$BOX_HELPERS"/mellifer-box-* "$box/"
  for p in "$BOX_HELPERS"/melliferd-*; do
    [ ! -f "$p" ] || cp "$p" "$box/"
  done
  cp LICENSE "$([ "$os" = macos ] && echo "$c/Resources" || echo "$stage")/" 2>/dev/null || true
  # A PC without Visual Studio's C library has to do.
  [ "$os" != windows ] || "$tools/mellifer-release$exe" needs "$stage"
  # Before the programs are signed: a Mac's signature covers it.
  MELLIFER_TARGET="$kind" "$tools/mellifer-release$exe" mark "$stage"
}

plist() {
  cat > "$1" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleName</key><string>$name</string>
<key>CFBundleDisplayName</key><string>$name</string>
<key>CFBundleIdentifier</key><string>dev.$id.app</string>
<key>CFBundleExecutable</key><string>mellifer-app</string>
<key>CFBundleIconFile</key><string>AppIcon</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>$version</string>
<key>CFBundleVersion</key><string>$version</string>
<key>NSHighResolutionCapable</key><true/>
<key>LSMinimumSystemVersion</key><string>13.0</string>
</dict></plist>
PLIST
}

picture() {
  set_="$dist/AppIcon.iconset"
  rm -rf "$set_" && mkdir -p "$set_" &&
    sips -s format png crates/app/assets/mellifer.ico --out "$dist/icon.png" > /dev/null || return 1
  for s in 16 32 128 256; do
    sips -z $s $s "$dist/icon.png" --out "$set_/icon_${s}x$s.png" > /dev/null || return 1
  done
  iconutil -c icns "$set_" -o "$1/AppIcon.icns"
  rm -rf "$set_" "$dist/icon.png"
}

pack() {
  MELLIFER_TARGET="$kind" "$tools/mellifer-release$exe" pack "$stage" "$dist/update-$kind.tar.gz"
  case "$os" in
    windows)
      "$tools/mellifer-release$exe" installer "$stage/mellifer-setup.exe" \
        "$dist/update-$kind.tar.gz" "$dist/$name-Setup.exe"
      ;;
    macos)
      d="$dist/dmg"
      rm -rf "$d" "$dist/$name-$arch.dmg"
      mkdir -p "$d"
      ditto "$stage/$name.app" "$d/$name.app"
      ln -s /Applications "$d/Applications"
      hdiutil create -volname "$name" -srcfolder "$d" -format UDZO "$dist/$name-$arch.dmg"
      rm -rf "$d"
      ;;
    linux)
      d="$id-$version-linux-$arch"
      rm -rf "$dist/$d"
      cp -R "$stage" "$dist/$d"
      tar -C "$dist" --owner=0 --group=0 -czf "$dist/$d.tar.gz" "$d"
      rm -rf "$dist/$d"
      deb
      ;;
  esac
  ls -l "$dist"
}

# A .deb is an `ar` archive of two tar archives; dpkg isn't needed to make one.
deb() {
  a=amd64
  [ "$arch" = aarch64 ] && a=arm64
  w="$dist/deb"
  rm -rf "$w"
  lib="$w/data/usr/lib/$id"
  mkdir -p "$lib" "$w/data/usr/bin" "$w/data/usr/lib/systemd/user" "$w/control" \
    "$w/data/usr/share/doc/$id"
  cp -R "$stage/." "$lib/"
  # apt puts versions in place here, so nothing of ours that does.
  rm -f "$lib/mellifer-setup"
  MELLIFER_TARGET="$kind" "$tools/mellifer-release" mark "$lib" --system
  [ -f "$lib/LICENSE" ] && mv "$lib/LICENSE" "$w/data/usr/share/doc/$id/copyright"
  ln -s "../lib/$id/mellifer" "$w/data/usr/bin/$id"
  ln -s "../lib/$id/melliferd" "$w/data/usr/bin/${id}d"
  sed "s|/usr/lib/mellifer/|/usr/lib/$id/|" scripts/melliferd.service \
    > "$w/data/usr/lib/systemd/user/${id}d.service"
  cat > "$w/control/control" <<CONTROL
Package: $id
Version: $(echo "$version" | sed 's/-/~/')
Architecture: $a
Maintainer: Mellifer <https://github.com/alekangelov/mellifer>
Installed-Size: $(du -sk "$w/data" | cut -f1)
Depends: libc6 (>= 2.35), git
Recommends: openssh-client, bubblewrap
Section: devel
Priority: optional
Homepage: https://github.com/alekangelov/mellifer
Description: Runs crews of coding agents on your own machine
 The background service and the mellifer command. Start it for yourself with
 "systemctl --user enable --now ${id}d".
CONTROL
  (cd "$w/data" && tar --owner=0 --group=0 -czf ../data.tar.gz .)
  (cd "$w/control" && tar --owner=0 --group=0 -czf ../control.tar.gz .)
  echo 2.0 > "$w/debian-binary"
  f="${id}_${version}_$a.deb"
  rm -f "$dist/$f"
  (cd "$w" && ar rcD "../$f" debian-binary control.tar.gz data.tar.gz)
  rm -rf "$w"
}

case "${1:-}" in
  build) build ;;
  pack) pack ;;
  *) echo "usage: scripts/package.sh build|pack" >&2; exit 2 ;;
esac
