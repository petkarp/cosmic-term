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

## Color Schemes

Custom color schemes can be imported from the `View -> Color schemes...` menu item.
You can find templates for color schemes in the [color-schemes](color-schemes) folder.
