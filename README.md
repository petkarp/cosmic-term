# cosmic-term
COSMIC Terminal uses [libghostty-vt](https://lib.ghostty.org/vt/) for terminal
emulation. Each tab owns a single Ghostty session for text, scrollback,
terminal modes, replies, and Kitty images. Rustix provides the PTY and
[cosmic-text](https://github.com/pop-os/cosmic-text) shapes the text.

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

## Building on Linux

In addition to the COSMIC development dependencies, install a C compiler,
Git, the libpng development headers and Zig 0.17.0. Run these commands
from the repository root.

```sh
scripts/build-ghostty.sh
cargo test --locked
cargo run --locked
```

The script checks out the pinned Ghostty source and builds a static VT
library in `target/ghostty`. Set `ZIG` to an absolute executable path if
Zig 0.17.0 is outside your PATH. Rerun the script after `cargo clean`.

To use an existing build, set `GHOSTTY_VT_PREFIX` to the absolute path
of its `zig-out` directory. The C bridge targets Ghostty revision
[`d898337`](https://github.com/ghostty-org/ghostty/tree/d898337d17433100ae042a47a91934160f80c758).
The prefix must contain `include/ghostty/vt.h` and `lib/libghostty-vt.a`.

## Kitty graphics

Run `python3 examples/ghostty-graphics/demo.py` from the repository in
the new terminal to show a color chart. Pass a PNG path to show a picture.
With Kitty tools installed, try `kitten icat image.png`.

The terminal supports direct RGB, RGBA and PNG transfers, including chunked
data. Use `--transfer-mode=stream` for clients that need an explicit mode.
File and shared memory transfers are disabled. Animation playback is unsupported.

## Kitty keyboard protocol

Applications can enable the Kitty keyboard protocol independently in each tab.
This lets them distinguish Shift+Enter from Enter and Ctrl+I from Tab, and
request key repeats and releases. COSMIC Terminal shortcuts take priority.
When an application disables the protocol, regular terminal input resumes.

## Color Schemes

Custom color schemes can be imported from the `View -> Color schemes...` menu item.
You can find templates for color schemes in the [color-schemes](color-schemes) folder.
