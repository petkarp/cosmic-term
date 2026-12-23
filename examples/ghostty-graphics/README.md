# Kitty graphics smoke test

This standalone experiment checks whether COSMIC's wgpu renderer can draw
a Kitty image parsed by libghostty-vt. It leaves the terminal backend and
the system library unchanged.

Build [Ghostty](https://github.com/ghostty-org/ghostty/tree/d898337d17433100ae042a47a91934160f80c758)
at revision `d898337d17433100ae042a47a91934160f80c758` with Zig 0.17.0.

```sh
# In the Ghostty checkout
zig build -Demit-lib-vt -Doptimize=ReleaseFast

# In the cosmic-term checkout on Linux
examples/ghostty-graphics/run.sh /path/to/ghostty/zig-out
```

The C fixture sends the query and a four-color RGBA image one byte at a
time. It checks the acknowledgement, reads the visible image before and
after a one-line scroll, and checks that deletion removes the placement.
The Rust example draws each frame offscreen and checks every pixel, including
the empty final frame. The small binary stream between the two programs
is specific to this fixture.

This does not test a PTY, interactive applications, PNG decoding, text
compositing, or tab state. Run `cargo test --locked` for the terminal integration tests.
