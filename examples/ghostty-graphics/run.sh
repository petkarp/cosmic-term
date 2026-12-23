#!/usr/bin/env bash
# Run from the repository root with the Ghostty zig-out prefix as argument.
set -euo pipefail
prefix=$(realpath "${1:?pass the path to Ghostty zig-out}")
test -f "$prefix/lib/libghostty-vt.so" || { echo "Missing libghostty-vt.so in $prefix/lib" >&2; exit 1; }
work=$(mktemp -d)
trap 'rm "$work"/{fixture,frames} 2>/dev/null || true; rmdir "$work"' EXIT
cc -std=c11 -Wall -Wextra -Werror -I"$prefix/include" examples/ghostty-graphics/fixture.c \
    -L"$prefix/lib" -Wl,-rpath,"$prefix/lib" -lghostty-vt -o "$work/fixture"
"$work/fixture" > "$work/frames"
cargo run --locked --example ghostty-graphics < "$work/frames"
