#!/bin/sh
# Build the helper Mellifer puts on boxes, for both kinds of Linux, into
# `box/` next to the programs of a build: scripts/box-helper.sh [target/release]
set -e
cd "$(dirname "$0")/.."
out="${1:-target/release}/box"
mkdir -p "$out"
export CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER=rust-lld
export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER=rust-lld
for arch in x86_64 aarch64; do
  cargo build --locked --profile box -p mellifer-keep --bin mellifer-box --target "$arch-unknown-linux-musl"
  cp "${CARGO_TARGET_DIR:-target}/$arch-unknown-linux-musl/box/mellifer-box" "$out/mellifer-box-$arch"
done
ls -l "$out"
