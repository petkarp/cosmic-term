#!/usr/bin/env bash
# Build the VT library used by the Rust/C bridge. No system install required.
set -euo pipefail
cd "$(dirname "$0")/.."
rev=d898337d17433100ae042a47a91934160f80c758
zig=${ZIG:-zig}
if [[ "$("$zig" version)" != 0.17.0 ]]; then
    echo 'Set ZIG to the absolute path of Zig 0.17.0.' >&2
    exit 1
fi
root="$PWD/target"
src="$root/ghostty-src-$rev"
if [[ ! -d "$src/.git" ]]; then
    git init -q "$src"
fi
if ! git -C "$src" cat-file -e "$rev^{commit}" 2>/dev/null; then
    git -C "$src" fetch --depth 1 https://github.com/ghostty-org/ghostty.git "$rev"
fi
git -C "$src" checkout --detach "$rev"
cd "$src"
"$zig" build -Demit-lib-vt -Doptimize=ReleaseFast --prefix "$root/ghostty"
