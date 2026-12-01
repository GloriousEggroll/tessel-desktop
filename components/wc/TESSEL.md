# tessel-wc

The Tessel desktop's compositor. It is [labwc](https://github.com/labwc/labwc) 0.20.2 with
[wlroots](https://gitlab.freedesktop.org/wlroots/wlroots) 0.20.2 as a private static subproject
(`subprojects/wlroots`), plus Tessel's changes. labwc is GPL-2.0-only (`LICENSE`); wlroots is MIT.

## History in this repository

1. "Import labwc 0.20.2, wlroots 0.20.2 and xdg-desktop-portal-wlr 0.8.4": the unchanged release
   sources (without the upstream CI files).
2. "Apply the Nobara patches…": the 23 labwc and 8 wlroots patches of Nobara's labwc 0.20.2-32.
3. The rename, and everything after it.

`git diff <commit 1> -- components/wc` is everything that differs from upstream.

## What is renamed

| labwc | tessel-wc |
|---|---|
| `labwc`, `labnag`, `lab-sensible-terminal` | `tessel-wc`, `tessel-wc-nag`, `tessel-wc-terminal` |
| `~/.config/labwc`, `/etc/xdg/labwc` | `~/.config/tessel-wc`, `/etc/xdg/tessel-wc` (labwc's are never read) |
| window themes in `themes/<name>/labwc/` | `themes/<name>/tessel-wc/` (`openbox-3` themes are still read) |
| `LABWC_PID`, `LABWC_VER`, `LABWC_FALLBACK_OUTPUT`, `LABWC_UPDATE_ACTIVATION_ENV`, `LABWC_DEBUG_*` | `TESSEL_WC_…` |
| `XDG_CURRENT_DESKTOP=labwc:wlroots` | `Tessel:wlroots` |
| `$XDG_RUNTIME_DIR/labwc-color-$WAYLAND_DISPLAY.ini` | `tessel-wc-color-…` |
| translations `labwc.mo`, man pages `labwc*(1,5)`, `labwc-session.target` | `tessel-wc…` |
| icons `labwc.svg`, `labwc-symbolic.svg` (labwc's logo) | `tessel-wc.svg`, `tessel-wc-symbolic.svg`: Tessel's logo, copies of `branding/tessel-logo.svg` and `branding/tessel-symbolic.svg` (the package build fails if they differ). `tessel-wc` is the default `<fallbackAppIcon>`, drawn for a window that has no icon of its own. |
| `labwc.desktop` session entry, `labwc-portals.conf` | not installed: Tessel's session entry and `xdg-desktop-portal-tessel` provide them |

Not renamed, on purpose: the file formats inside the configuration directory (`rc.xml` with its
`<labwc_config>` root element, `menu.xml`, `themerc`, `autostart`, `environment`, `shutdown`), the
`# labwc-hdr-pq-correction-v1` marker of correction cubes, the Wayland interface names and the
tiling socket (`tessel-tiling-$WAYLAND_DISPLAY.sock`), and the C identifiers, so that upstream
changes still apply.

## Fixes made here (candidates for upstream wlroots)

- `types/wlr_compositor.c`: a buffer the renderer cannot upload no longer leaves the previous,
  differently sized texture on the surface. That pairing tripped the source box assertion in the
  next render pass and ended the session (a game's 11520x6528 `wl_shm` buffer did).
- `render/vulkan`: one upload larger than the 256 MB staging limit gets a staging buffer of its own
  size (up to 1 GB); the size of an upload is computed in 64 bits.
- `xwayland/selection/dnd.c`: a drag from a Wayland window over an X11 window sends one
  `XdndPosition` at a time and waits for its `XdndStatus`, as XDND asks. Chromium-based X11
  programs (Discord) lost the drag's data otherwise.

## Frame timing (not in upstream wlroots)

tessel-wc implements the three protocols a Vulkan program needs to present frames at chosen times
(`VK_EXT_present_timing`: the frame rate limiters of DXVK and VKD3D-Proton, Mesa's V-Sync):

- `fifo-v1` (`types/wlr_fifo_v1.c`): a content update can wait until the one before it has been
  through a refresh of the output. `wlr_scene` clears a surface's barrier after each frame of the
  output that paces it (`types/scene/surface.c`). A surface that no output shows gets its barrier
  cleared by a timer at the pace of the output that showed it last, so a hidden program keeps
  running at display rate instead of stopping (frame callbacks) or running free.
- `commit-timing-v1` (`types/wlr_commit_timing_v1.c`): a content update can carry a target time
  and is held back until the frame it goes into is shown at or after that time. On a fixed
  refresh rate that is the first refresh at or after the target; the refresh cycle comes from the
  output's present events. On a variable refresh rate (adaptive sync on, or tearing) the content
  update is applied at the target time and the frame goes out at once. The compositor calls
  `wlr_commit_timing_manager_v1_latch_output()` at the start of every output frame
  (`src/output.c`). The whole policy is `wlr_commit_timing_v1_release_time()`.
- `presentation-time` version 3: the feedback says whether the refresh interval it reports is a
  fixed rate or the shortest interval of a variable rate.

Mesa offers `presentAtAbsoluteTime` only when both fifo-v1 and commit-timing-v1 are there, and
SDL 3 (also SDL 2 programs, through sdl2-compat) runs as a native Wayland client instead of
through XWayland only when fifo-v1 is there. `<core><presentTiming>no</presentTiming>` in rc.xml
hides both protocols from programs started afterwards (Global Settings > Displays > Present
timing).

Tests: `subprojects/wlroots/tests/frame_timing.c` (meson option `wlroots:frame-timing-tests`) plays
Mesa's content update sequences against the three protocols over a real client connection, without
a GPU or a display. `WLR_HEADLESS_VSYNC=fixed|variable` makes a headless output keep time like a
display (present events with a refresh interval), for trying real Vulkan clients in a nested
session; unset, a headless output behaves as upstream.

## Taking a new upstream release

Diff the new labwc (and wlroots) release against the one imported in commit 1 and apply that diff
here; conflicts are in the files Tessel changed. Build and test with
`distribution/fedora/build.sh tessel-wc` (it runs the unit tests).
