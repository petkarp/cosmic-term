#!/usr/bin/env bash
# Requires xvfb, xauth and xdotool. Pass a binary path to test another build.
set -eu
unset WAYLAND_DISPLAY WAYLAND_SOCKET
xvfb-run -a bash -s -- "${1:-target/debug/cosmic-term}" <<'TEST'
set -eu
tmp=$(mktemp -d)
export XDG_CONFIG_HOME="$tmp"
"$1" -e sh -c 'while read -r line; do echo "$line" >> "$1"; done' sh "$tmp/input" &
pid=$!
trap 'kill "$pid" 2>/dev/null || true; wait "$pid" || true; rm -rf "$tmp"' EXIT
id=$(timeout 10 xdotool search --sync --onlyvisible --pid "$pid" | head -1)
xdotool windowfocus --sync "$id"
sleep .5

check_input() {
    xdotool type "$1"
    xdotool key Return
    for _ in {1..40}; do
        if grep -qx "$1" "$tmp/input" 2>/dev/null; then return; fi
        sleep .05
    done
    echo "Shell did not receive '$1'" >&2
    exit 1
}

check_input before
xdotool key ctrl+comma
sleep .5
xdotool key Escape
# Wait until the drawer is removed. Typing during the animation can mask the bug.
sleep .5
check_input after
TEST
