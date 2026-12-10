#!/usr/bin/env bash
# Modified from upstream by Bluetwinklez (renamed for Lantern); see NOTICE.
# Stage the Lantern Grid Nightly-only handoff for the Arch packager.
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
source_tree="$1"
work="$2"
destination="$3"
basename="$4"
stage="$work/$basename"

mkdir -p "$work"
cp -R "$source_tree" "$stage"
mkdir "$stage/bin/.lantern-grid-nightly"
mv "$stage/bin/lantern-grid" "$stage/bin/.lantern-grid-nightly/lantern-grid"
cp "$here/nightly-arch-launch.sh" "$stage/bin/lantern-grid"
chmod 755 "$stage/bin/lantern-grid"
tar -C "$work" -czf "$destination/$basename.tar.gz" "$basename"
echo "wrote $destination/$basename.tar.gz"
