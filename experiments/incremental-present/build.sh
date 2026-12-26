#!/usr/bin/env bash
# Linux only. Keep even Cargo's git source checkouts private to this experiment.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
cd "$root"
base=f04e5b5beab7753f03078dd057642c00d3d491c1
cache=${CARGO_HOME:-$HOME/.cargo}
export GHOSTTY_VT_PREFIX=${GHOSTTY_VT_PREFIX:-$root/target/ghostty}
test -f "$GHOSTTY_VT_PREFIX/lib/libghostty-vt.a"
mkdir -p target
work=$(mktemp -d "$root/target/present.XXXXXXXX")
echo "Private build in $work"
mkdir "$work"/{home,app}
git archive "$base" | tar -xf - -C "$work/app"
cp -a --reflink=auto "$cache"/{git,registry} "$work/home/"
export CARGO_HOME="$work/home" CARGO_TARGET_DIR="$work/build" CARGO_NET_OFFLINE=true
cd "$work"
cp -a home/registry/src/*/wgpu-hal-28.0.1 hal
apply_patch_file() {
    patch --batch --forward --fuzz=0 -p1 -d "$1" < "$here/$2.patch"
}
apply_patch_file app app
apply_patch_file hal wgpu-hal
apply_patch_file home/git/checkouts/libcosmic-*/772881a/iced/wgpu iced-wgpu
apply_patch_file home/git/checkouts/cryoglyph-*/e429a02 cryoglyph
cd app
if [[ ${1:-} == --prepare-only ]]; then
    cargo tree --locked --offline --depth 1
    exit
fi
cargo build --offline --release --locked
cp "$CARGO_TARGET_DIR/release/cosmic-term" "$work/candidate"
echo "$work/candidate"
