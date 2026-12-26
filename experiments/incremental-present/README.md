# Incremental presentation experiment

This Linux prototype targets cosmic-term `f04e5b5`, libcosmic `772881a`, cryoglyph
`e429a02` and wgpu-hal 28.0.1. The default build stays unchanged.

Run `experiments/incremental-present/build.sh` with the checkout's dependencies
already cached and the static Ghostty VT library under `target/ghostty` or
`GHOSTTY_VT_PREFIX`. The script copies Cargo's git and registry directories into
a fresh private directory under target, patches only those copies and an archive
of the pinned commit, and prints the candidate path. Allow disk space for both
the cache copies and a release build. Use `--prepare-only` to check patch
application and offline dependency resolution. No installation is performed.

## How it works

The terminal marks one eligible pane during drawing and supplies cursor geometry
and a generation counter. Broad refreshes bypass ink tracking. The existing row
cache, PTY deduplication and pointer event handling are unchanged. The renderer
still clears and draws the complete swapchain image on every submission.

Iced compares the ordered solid quads and cryoglyph's prepared physical glyphs
with the preceding frame. Ink identity includes raster key, color, depth, origin
and clipped extent. Changed spans include removed ink, new ink and both cursor
locations. The result is rounded outward, padded by two physical pixels and
clipped to the buffer. This avoids inferring ink extents from terminal cells.

Selection, scrolling, graphics, nonempty IME preedit, multiple panes, changes
outside the pane, uncertain image or layer state, large deltas and geometry
changes fall back to full damage. Static SVG decorations must match. A fresh
baseline can cost an additional full frame. Eligible scenes require a linear
comparison and extra CPU memory proportional to visible glyphs.

The Vulkan HAL checks Wayland, an identity surface transform and the enabled
extension. It consumes one staged rectangle at present time and chains
`VkPresentRegionsKHR` into the existing present info. A per-swapchain token
must match the last successful presentation. Failed or suboptimal presents
invalidate history. Other backends follow their existing presentation path.
See the [Vulkan present regions specification](https://docs.vulkan.org/refpages/latest/refpages/source/VkPresentRegionsKHR.html).

## Verification

The local experiment directory is `target/present-w38`. From the repository root,
inspect the paired client and compositor traces with

```sh
python3 experiments/incremental-present/report.py \
  target/present-w38/nested/{cos-w38-base1,ala-w38-base1,ip-w38-final1,ip-w38-final2}.time
```

The report filters host damage to v42 render events with client commits.
Other compositor redraws are excluded. The host trace measures what nested
COSMIC reports to Weston, which can differ from both client damage and GPU
work. The local visual checks use an isolated headless Sway instance.

## Observations on Intel LNL

The release candidate SHA256 starts with `de9e92e1ae7b`. Installed control
`e148678aeb88`. Two 1920×1080 runs on nested v42 using v39/workload.py
gave the following counts **per run**.

| Case | Client damage_buffer | v42 to Weston on client commits |
| --- | --- | --- |
| Candidate, 18 identical writes | 1 full | 1 window |
| Candidate, 18 changing values | 16 × 21×24 and 2 × 30×24 | 12 × 21×24, 2 × 30×24 and 4 × 1920×1080 |
| Installed, changing values (base1 and base3) | 18 full | 13 or 15 × 1904×1064, remaining frames full output |

A separate Alacritty control sent 18 × 45×27 for each phase. Four changing
updates also became full output. One extra installed run (base2) had startup
resizes during the repeat phase. Its changing phase had 18 full client updates.

For a separate six-second run at 150 ms per change, both builds produced 43
v42 render events with client commits including startup. Process CPU is a
percentage of one core. GPU is the Xe fdinfo render-cycle ratio per process.

| Process | Installed CPU | Candidate CPU | Installed GPU | Candidate GPU |
| --- | ---: | ---: | ---: | ---: |
| Terminal | 1.66% | 1.50% | 0.551% | 0.545% |
| v42 | 3.66% | 3.16% | 1.697% | 0.805% |

At 40 writes/s, two six-second runs per binary averaged 3.57% to 1.06%
v42 GPU, 1.65% to 1.64% terminal GPU and 5.66% to 6.00% terminal CPU.
These runs had about 120 client render events per 240 writes. The samples
are short, with concurrent build activity. They do not measure energy or
establish a CPU improvement.

All 48 paired captures matched the installed build, with no changed reference
pixels outside the reported damage. Cases included 100% and 125% scale,
cursor motion and shape, clearing, italics, combining and wide glyphs, color,
Kitty graphics, selection, scrollback, settings and resize. In the fire test
at a requested 1 ms pointer interval, maximum submission gaps were 54.27 and
52.89 ms versus 48.50 and 54.04 ms installed. No gaps exceeded 100 ms.
Release tests passed 35 with one ignored microbenchmark.

Forced GL sent full damage. Short-lived headless Sway clients intermittently
segfaulted during teardown with both binaries on Vulkan and GL. In five
traced launches per backend, Vulkan failed twice installed and once with
the candidate. GL failed once each. Keep this experimental pending shutdown
diagnosis, longer power measurements and upstream API review.
