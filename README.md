# cosmic-term
COSMIC terminal emulator, built using [alacritty\_terminal](https://docs.rs/alacritty_terminal) that is provided by the [alacritty](https://github.com/alacritty/alacritty) project. `cosmic-term` provides bidirectional rendering and ligatures with a custom renderer based on [cosmic-text](https://github.com/pop-os/cosmic-text).

The `wgpu` feature, enabled by default, supports GPU rendering using `glyphon`
and `wgpu`. If `wgpu` is not enabled or fails to initialize, then rendering falls
back to using `softbuffer` and `tiny-skia`.

## Moving tabs between windows

When a window has more than one terminal, drag a tab away from the tab bar and
release it to open a new window. Drop it on another tab bar to move it there.
The shell, running programs, and scrollback move with the tab.

You can also right-click a tab and choose **Detach tab**, or use **File → Detach tab**
in the main window. Use the menu when the tab bar shows overflow arrows.

Right-click a detached tab and choose **Reattach tab** to return it to the
original pane. If that pane has closed, the tab goes to the focused
pane in the main window. Windows opened separately with **New window** run in
their own processes and cannot exchange tabs.

## Experimental Kitty graphics on Linux

The optional `ghostty-graphics` feature sends each tab's PTY output to
libghostty-vt for image placement and to Alacritty for text and input.
COSMIC draws the images with its existing renderer. This uses additional
memory and CPU for the second terminal state. The two grids can diverge
on complex reflows or cursor operations.

To build, install the libpng development headers and use Zig 0.17.0 in a
[Ghostty checkout](https://github.com/ghostty-org/ghostty/tree/d898337d17433100ae042a47a91934160f80c758)
at commit `d898337d17433100ae042a47a91934160f80c758`.

```sh
# In Ghostty
zig build -Demit-lib-vt -Doptimize=ReleaseFast

# In cosmic-term
export GHOSTTY_VT_PREFIX=/absolute/path/to/ghostty/zig-out
cargo test --locked --features ghostty-graphics
cargo run --locked --features ghostty-graphics
```

The build also looks in `target/ghostty` for `include/ghostty/vt.h` and
`lib/libghostty-vt.a` if the environment variable is unset. Ghostty is
linked statically.

Run `python3 examples/ghostty-graphics/demo.py` from the repository in
the new terminal to show a color chart. Pass a PNG path to show a picture.
With Kitty tools installed, try `kitten icat image.png`.

The feature supports direct RGB, RGBA and PNG transfers, including chunked
data. Use `--transfer-mode=stream` for clients that need an explicit mode.
File and shared memory transfers are disabled. Animation playback and the
Kitty keyboard protocol are outside the scope of this feature.

## Color Schemes

Custom color schemes can be imported from the `View -> Color schemes...` menu item.
You can find templates for color schemes in the [color-schemes](color-schemes) folder.
