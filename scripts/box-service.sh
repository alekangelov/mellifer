#!/bin/sh
# Build Mellifer's service for boxes that stay on (docs/BOXES.md), for this
# computer's kind of Linux, into `box/` next to the programs of a build:
# scripts/box-service.sh [target/release]
# It runs on any Linux, whatever its libc. Needs `musl-gcc` (Debian: musl-tools).
set -e
cd "$(dirname "$0")/.."
out="${1:-target/release}/box"
arch="$(uname -m)"
target="$arch-unknown-linux-musl"
mkdir -p "$out"
name="$(echo "$target" | tr - _)"
export "CARGO_TARGET_$(echo "$name" | tr a-z A-Z)_LINKER=rust-lld"
# SQLite and the cryptography of TLS are C.
export "CC_$name=${CC_MUSL:-musl-gcc}"
cargo build --profile box-service --locked -p mellifer-daemon --bin melliferd --target "$target"
cp "${CARGO_TARGET_DIR:-target}/$target/box-service/melliferd" "$out/melliferd-$arch"
"$out/melliferd-$arch" --version
ls -l "$out"
