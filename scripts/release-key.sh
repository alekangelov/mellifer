#!/bin/sh
# Make the key that signs updates, once: scripts/release-key.sh <new file>
# Read "The key" in docs/RELEASE.md first. The file must be outside this folder.
set -eu
[ $# = 1 ] || { echo "usage: scripts/release-key.sh <new file, outside this folder>" >&2; exit 2; }
file="$1"
case "$file" in /* | [A-Za-z]:*) ;; *) file="$PWD/$file" ;; esac
cd "$(dirname "$0")/.."
cargo run --quiet --locked -p mellifer-update --bin mellifer-release --features release -- new-key "$file"
cat <<NOTE

Now:
 1. Copy the file to two places that are not online: a USB stick, and a
    password manager or a printed page. Delete it here once both are there.
 2. Put its last line into the GitHub secret MELLIFER_RELEASE_KEY of this
    repository (Settings > Secrets and variables > Actions).
 3. Add the public line above to crates/update/release-keys.txt and commit that.
NOTE
