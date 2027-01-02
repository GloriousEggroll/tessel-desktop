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
- `types/wlr_linux_dmabuf_v1.c`: the `offset + stride * height <= size` check on plane 0 applies
  to linear buffers only. Mesa's Intel drivers pack the last row of tiles of a tiled plane to the
  image width, so a small GTK Vulkan popup (156x94, `I915_FORMAT_MOD_4_TILED_MTL_RC_CCS_CC`,
  pitch 1024) had its compression plane at 86016, below 1024 * 94, and wlroots disconnected the
  client with "invalid buffer stride or height for plane 0" (issue #69). The renderer's import
  still validates tiled buffers.
- `xwayland/xwm.c` `xwayland_surface_destroy()`: when the window that was offered focus
  (`WM_TAKE_FOCUS`) is destroyed, `offered_focus` returns to `focus_surface` ("no pending offer")
  instead of NULL. With NULL, deactivating the focused X11 window skipped resetting the X focus to
  PointerRoot; it stayed on that window, a later click on it sent no FocusIn, and its keys kept
  going to the Wayland window focused before (a Wine/Proton winex11 window such as the Battle.net
  login, after any other X client's window was offered focus and closed). Present in wlroots
  0.20.2 and master.
- `types/data_device/wlr_drag.c`: during a drag and drop the keyboard works as it does without
  one: the keyboard focus can change, and the focused client gets keys and modifiers (issue #67).
  Upstream's drag keyboard grab drops all of these, so with a button holding a drag, Alt+Tab
  showed tessel-shell's window switcher (an overlay layer surface that wants the keyboard), but
  the switcher never got the keyboard, never saw Alt go up and stayed on screen until a click; the
  drop then landed on the switcher and was lost. A window activated during a drag (the switcher,
  the dock's spring-loading, labwc's own window cycling) was raised but not focused or
  activated. KDE and GNOME allow both. The pointer side was already right: the drag enters
  whatever surface is under the pointer after a raise or an unmap, without a motion. Test:
  `t/dnd-switch/run.sh` (meson test `dnd-switch`): a drag held across an Alt+Tab overlay that
  chooses through wlr-foreign-toplevel, across `NextWindow`, with a key pressed, and onto a panel
  of the top layer.
- Background blur (`types/scene/wlr_scene.c` `scene_output_blur_frame_damage()`,
  `types/scene/background_blur.c`; the blur itself comes from the Nobara patches): with a
  blurred surface on an output (the dock, panels and their popups), every frame redrew the whole
  output, covered windows included, into the blur's scratch buffer and blurred it again, so a
  playing video, a game or a blinking cursor anywhere on that output kept the GPU busy (issue
  #105: 70% GPU for tessel-wc during a YouTube video). The scratch buffer keeps the previous
  composition, so a frame now draws only its damage there; blurred regions are blurred again,
  with the backdrop around them, only when the damage comes within their reach
  (`scene_background_blur_reach()`); the output buffer gets a copy of its own damage.
  `tests/background_blur.c` checks that a buffer committing beyond the reach redraws only itself,
  and that every partly redrawn frame matches a whole redraw (pixman, GLES2 and Vulkan).
  Issue #105 again, with a video wallpaper (mpvpaper) behind a maximized browser: on an output
  with blur, buffer damage was not culled to what is visible and every node was drawn whole, so
  the covered wallpaper redrew the whole output at its frame rate; and each blur drew every
  pyramid level over the whole output, so a wallpaper showing only under the dock cost as much
  as a blurred screen. `scene_output_update_blur_needed()` now computes per frame what is drawn of
  each node (`node->blur_needed`): its visible region plus the backdrop that blurred nodes above
  it sample (their region expanded by the reach, until an opaque node between covers it);
  rendering and buffer damage use it, so a covered wallpaper damages nothing. Each pyramid level
  is drawn only around the blurred region's reach (`level_clip()`), with the same pixels in the
  blurred region as whole levels. `tests/background_blur.c` checks both at scales 1, 1.5 and 2.

- `xwayland/xwm.c`, keyboard focus of X11 windows that take the focus themselves (globally active,
  `WM_TAKE_FOCUS`, as Wine/Proton windows do; issues #107, #122): `validate_focus_serial()` compares
  full 32-bit sequence numbers; the 16-bit comparison treated every FocusIn as stale once the window
  manager's connection had sent 32768 requests since its last `SetInputFocus` (each property change
  of any window costs one), so for the next 32768 requests no such window could take the keyboard.
  `wlr_xwayland_surface_offer_focus()` asks the server for the X focus and focuses the window at once
  when it already has it (its client set it while the Alt+Tab overlay held the keyboard; no FocusIn
  would come). New `wlr_xwayland_cancel_focus_offer()`, called by `handle_focus_change()` in
  src/seat.c when the keyboard goes to a surface that is not X11: a late answer to an earlier offer is
  refused instead of taking the keyboard back from the window just chosen. `x11_event_handler()`
  also handles, in the check after each dispatch (mask 0), the events xcb already queued
  (`xcb_poll_for_queued_event()`, never the socket): the blocking round trip of the offer let xcb
  read the game's FocusIn into its queue, epoll did not wake for it, and it waited for the next X
  event while the keys went to the previous window (mostly on a loaded machine; the x11-focus test
  failed on the COPR i386 builder). Reading the socket there instead would loop as long as X sends
  events. Present in wlroots 0.20.2 and master. Test: `t/x11-focus/run.sh` (meson test `x11-focus`).
- `types/scene/wlr_scene.c` `wlr_scene_output_direct_scanout_failed()`, `src/common/scene-helpers.c`: a direct
  scan-out that passed its test commit but whose real commit failed left the output showing its last frame while
  the program kept drawing: frame callbacks were still sent, every new buffer tried the scan-out again and failed
  again. The DRM backend never tests a commit on a secondary GPU (the copy to it happens only in the real commit),
  so a fullscreen game on a laptop's external monitor froze until the pointer showed up on it again (issue #130;
  `WLR_SCENE_DISABLE_DIRECT_SCANOUT=1` avoided it). The frame is now built again from the state before the failed
  build and composited; that buffer node is composited on that output for 5 s before scan-out is tried again; the
  first failure is logged as an error. wlroots' `wlr_scene_output_commit()` does the same. Headless backend:
  `WLR_HEADLESS_REFUSE_SCANOUT=<name>` makes real commits of buffers the output did not render fail while tests
  pass. Test: `t/scanout-fail/run.sh` (meson test `scanout-fail`).
- `backend/drm/util.c` `parse_edid()`: BT.2020 primaries, which HDR needs, came only from an EDID Colorimetry Data
  Block listing BT.2020. Built-in panels often have none and only list PQ in their HDR Static Metadata block, so HDR
  could not be turned on for them (issue #108, an NVIDIA laptop's eDP panel that Plasma drives in HDR). HDR10 is PQ
  in a BT.2020 container: BT.2020 is now offered when the EDID has BT.2020 colorimetry or PQ and the connector's
  Colorspace property lists BT2020_RGB (before: any Colorspace property). `src/color-management.c`: the colour
  status' `hdr_supported` is what turning HDR on checks (`output_supports_hdr()`), not PQ alone, and
  `hdr_unsupported_reason` says what is missing. Test: `drm-connectors` (`-Dwlroots:drm-tests=true`).

- `xwayland/xwm.c`, `_NET_WM_SYNC_REQUEST` (issue #131): X11 windows that list `_NET_WM_SYNC_REQUEST`
  and publish `_NET_WM_SYNC_REQUEST_COUNTER` (GTK, Chromium/CEF/Steam, Electron) get a sync request
  before each configure that changes their size; the extended counter is preferred when two are
  listed, as Mutter does; one XSync alarm per counter reports each increase (xcb-sync, part of
  libxcb). New in `wlr_xwayland_surface`: `sync_supported`, `sync_pending`, `sync_serial` and
  `events.sync_done` (`struct wlr_xwayland_sync_done_event`, with `timed_out`): it comes when the
  client has drawn at the new size, or after 200 ms anyway; after three unanswered requests in a row
  sync is off for that window, as KWin does for unresponsive clients. Unmap and a destroyed counter
  end a pending request. Interactive resize waits on it (below). Test: `t/xsync/run.sh`.

## Fixes made here (candidates for upstream labwc)

- `src/seat.c`: a keyboard joining the keyboard group no longer leaves the group keyboard (the
  one clients see) without the Num Lock that `<keyboard><numlock>` turned on: wlroots syncs only
  the layout of a joining keyboard, not its locked modifiers (issue #30).
- `src/input/keyboard.c` `set_layout()`: a reconfigure that changes the keymap keeps Caps Lock
  and Num Lock; `wlr_keyboard_set_keymap()` starts a new xkb state without locks.

## Two background effects for one surface (not in upstream labwc)

`src/background-blur.c`: a second `ext_background_effect_manager_v1.get_background_effect`
for a surface that already has a live effect object takes the surface over instead of
the protocol's `background_effect_exists` error; the older object stays alive and its
`set_blur_region` does nothing. GTK 4.24 creates an effect object for every surface it
makes, and Tessel's own blur client (crates/wayland/src/blur.rs, the same process) then
asks for its own: the error killed the shell (pull request #120), the dock and every
Tessel program with a blurred popup. GTK only sends a blur region for CSS backdrop
blur, which Tessel does not use. tessel-shell additionally keeps GTK from binding the
manager at all (`tessel_core::startup::GraphicsOverride`), which also covers other
compositors. Test: `t/blur-twice/run.sh` (meson test `blur-twice`).

## Desktop icons above wallpaper players (issue #118; not in upstream labwc)

`src/layers.c`: the shell's desktop icon grids (namespace `desktop-grid-<output>`) are raised above
every other surface of the background layer whenever another surface is created in or moved into it.
New layer surfaces stack over older ones, so a video wallpaper (mpvpaper) that mapped after the grid
covered the icons and took their clicks. Checked in a nested session with mpvpaper started 2.5 s late
and the 0.1.0-25 shell: covered before, icons shown after (3 of 3).

## Interactive resize pacing (issue #131; not in upstream labwc)

`src/input/cursor.c`, `src/view.c` `view_resize_paced()`, `src/xdg.c`, `src/xwayland.c`: a resize keeps
at most one configure in flight per window. The newest geometry the pointer asks for waits until the
client has answered (xdg-shell acked and committed; X11 committed the new size and, with
`_NET_WM_SYNC_REQUEST`, set its counter), or 250 ms pass. The per-refresh limit no longer drops the
last motion. During a resize a configure that times out never moves the window's origin with the
old size (upstream's 100 ms timeout shifted slow clients up or left and they snapped back at the late
commit, so the bottom or right edge jumped). Commits stay anchored to the opposite edge until the last
configure is answered, also after the button is released, and the Qt surface-extent fallback is
skipped mid-resize. At a fractional XWayland scale a resized X11 window gets X11 coordinates whose
both ends are rounded from layout units, with a size that maps back to the layout size, so the
anchored edge stays on its X11 pixel and the window is drawn 1:1. Test: `t/resize-pacing/run.sh`
(meson test `resize-pacing`): slow Wayland (also CSD with shadows) and X11 (also XSync) clients
resized from the top and left edges at scales 1 and 1.125, measured on every frame shown.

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

Frame callbacks of hidden surfaces (`types/scene/surface.c`): upstream `wlr_scene` sends a surface's
frame callbacks only after a frame of an output that shows it, so a surface on a workspace that is
not shown, minimized, or on an output that is off got none until it was shown again. Programs that
throttle on them wait in the meantime: EGL with a swap interval in `eglSwapBuffers()`, Mesa's Vulkan
FIFO in `vkQueuePresentKHR()` when fifo-v1 is not offered (`presentTiming` off, or on Sway; Unreal
Engine games end themselves after 60 s, proton-ge-custom#1120), Xwayland's Present (1 frame a
second). A mapped surface that no output paces and that has asked for a frame callback gets it from
a timer, at most once per refresh of the fastest output that showed it last (60 Hz if none did),
the same pace as the FIFO barrier timer above (`surface_hidden_refresh_msec()` in
`types/wlr_compositor.c`), counted from the surface's last frame callbacks
(`wlr_surface.last_frame_done_msec`): every window is also in a capture scene of its own, whose
scene surface has a timer too. The timer is armed only while a callback is pending, so a hidden program
that asks for none is not woken; visible surfaces get theirs from their output's frames as before.
A program that keeps drawing while hidden draws at display rate, as it would on X11.

Tests: `subprojects/wlroots/tests/frame_timing.c` (meson option `wlroots:frame-timing-tests`) plays
Mesa's content update sequences against the three protocols over a real client connection, without
a GPU or a display; `test_hidden_frame_callbacks` there runs a `wlr_scene` surface on a disabled
tree (a hidden workspace) plus a second scene without outputs, and on an enabled 120 Hz headless
output (pixman renderer). `WLR_HEADLESS_VSYNC=fixed|variable` makes a headless output keep time like a
display (present events with a refresh interval), for trying real Vulkan clients in a nested
session; unset, a headless output behaves as upstream.

## XWayland native scaling (not in upstream labwc or wlroots)

`<core><xwaylandNativeScaling>yes|no</xwaylandNativeScaling>` (default yes) makes X11 programs
draw in native pixels on scaled outputs, as KDE Plasma's "Apply scaling themselves" (the Plasma
default) and Hyprland's `xwayland:force_zero_scaling` do. Without it, a 3840x2160 output at
scale 2 is a 1920x1080 X11 screen: games offered 1080p only (issue #38) and X11 programs were
drawn at the scaled size and enlarged, blurry at scale 1.5 (issue #32).

- One factor for all of X11: the largest scale of the usable outputs (KWin does the same). X11
  coordinates are layout coordinates times it, so outputs keep their arrangement; an output at a
  lower scale is a larger X11 screen than its mode and X11 programs on it are drawn larger and
  shrunk. `xwayland_update_scale()` (`src/xwayland.c`) recomputes it on every output layout
  change, Xwayland start and reconfigure, and moves every open X11 window to the new units.
- `types/wlr_xdg_output_v1.c`: `wlr_xdg_output_manager_v1_set_client_scale()` sends one client
  (Xwayland) logical positions and sizes multiplied by the factor. Xwayland's RandR outputs come
  from them.
- `wlr_surface.content_scale` (`wlr_surface_set_content_scale()`): surface-local units per layout
  unit. `types/scene/surface.c` shows such a surface at its size divided by it (opaque region
  scaled too); input tests use surface-local units. The pointer, touch, tablet and
  drag-and-drop events wlroots sends to the client carry the layout-unit coordinates the
  compositor passes in, multiplied by it (`types/seat/wlr_seat_pointer.c`, `wlr_seat_touch.c`,
  `types/data_device/wlr_drag.c`, `types/tablet_v2/wlr_tablet_v2_tool.c`), so the compositor
  itself works in layout units only. Relative pointer motion is not scaled. Pointer constraint
  regions and cursor hints are converted in `src/input/cursor.c`.
- `src/xwayland.c`, `src/xwayland-unmanaged.c`: X11 geometry (window positions and sizes,
  configure requests, size hints, `_NET_WM_STRUT_PARTIAL`, `_NET_WORKAREA`) is converted at the
  boundary; a size or position the client asked for that maps to the same layout value is kept,
  so rounding does not change it by a pixel.
- `Xft.dpi` in the root window's `RESOURCE_MANAGER` (as `xrdb -merge` writes it) is 96 times the
  factor, written once the factor has been other than 1; other resources are kept.
- X11 cursors are unchanged (drawn at their size in layout units).

Tests: `target/gest/fork/xwscale/run.sh` (outside the source tree, through `pt.sh`) runs a
nested headless session with a 3840x2160 output at scale 1.5, checks `xrandr`, `xdpyinfo`,
`xrdb -query`, an X11 GTK window's X11 and layout geometry and the X11 coordinates of a virtual
pointer click, then changes the scale to 2 and 1 with the window open.

## XTEST input of X11 programs (issue #51; not in upstream labwc)

Steam Input's desktop mouse, xdotool and other X11 programs send synthetic input through XTEST.
Xwayland (built with libei) sends that input to an EIS server, the one in `LIBEI_SOCKET` (or the
RemoteDesktop portal's with `-enable-ei-portal`), and when there is none it handles XTEST on its
own: only X11 windows see the input, the cursor stays put and Wayland windows get nothing.

`src/xwayland-eis.c` is an EIS server (libeis) only Xwayland can reach: its socket's path is
unlinked as soon as it is opened, and wlroots hands Xwayland an `O_PATH` descriptor of it as
`LIBEI_SOCKET=/proc/self/fd/<n>` (`wlr_xwayland_server.libei_socket_fd`, `xwayland/server.c`),
as KWin does. No portal and no permission prompt are involved; X11 programs could already send
each other input through XTEST. Each XTEST client gets a relative pointer, an absolute pointer
(one region per output, in X11 coordinates, see XWayland native scaling) and a keyboard, fed into
a `wlr_pointer` (a virtual device of the seat) and a `wlr_keyboard` that joins the keyboard group,
as libextest's uinput keyboard did (issue #70): Xwayland gives every X client its own connection,
so Alt from one and Tab from another must still make Alt+Tab; keybindings match XTEST keys as
physical ones, and the modifiers they hold reach unfocused clients (the shell's window switcher
watches Alt that way). Keys a connection still holds when it goes away are released with their
modifiers. The meson option `xwayland-eis` (auto) needs `libeis-1.0`. `t/xtest/run.sh` (meson test
`xwayland-xtest`, skipped without Xwayland) checks in a headless session that XTEST motion,
clicks, a wheel step and a key reach a native Wayland window; `t/xtest/keybind.sh` (meson test
`xwayland-xtest-keybind`) that XTEST Alt+Tab, from one X client or two, switches windows, that
other rc.xml keybindings fire, and that no modifier stays held.

## Keys of applications without the focus (not in upstream labwc)

`src/global-shortcuts.c` implements `tessel-global-shortcuts-v1` (`protocols/`) for
xdg-desktop-portal-tessel's GlobalShortcuts portal: push to talk and the like. The client names a
keysym, modifiers and a mode, and gets `pressed` and `released`.

- `pass_through`: the focused window gets the key too, and further held modifiers do not matter
  (push to talk while Shift is held to run). `exclusive`: exactly these modifiers, the window does
  not get the key, and nothing happens while the window inhibits shortcuts. A modifier key is always
  passed through.
- Key bindings of `rc.xml` win. Nothing is triggered while the session is locked, but a key held
  before that is still reported as released.
- The key is looked up in the active layout first, then in the other configured ones.
- Not offered to sandboxed clients; `<privilegedInterfaces>` can also hide it.

`t/global-shortcuts/run.sh` (meson test `global-shortcuts`, skipped without Xwayland) checks this in
a headless session with XTEST keys.

## All displays as one capture source (issue #119; not in upstream labwc)

`src/workspace-capture.c` implements `tessel-workspace-capture-v1` (`protocols/`; the portal has a
copy in `components/portal/protocols/`, keep the two the same): one `ext_image_capture_source_v1`
for the whole output layout, which xdg-desktop-portal-tessel's ScreenCast offers as "Entire
workspace". Sessions use it with `ext-image-copy-capture-v1` like an output source.

- The image is the bounding box of the enabled outputs in the layout, in layout (logical)
  coordinates, times the largest output scale, scaled down so that neither side exceeds 16384
  pixels. Each output goes to its place at that scale (a 1x screen next to a 2x one is enlarged,
  so the 2x one keeps all its detail); rotated and flipped outputs are drawn upright; parts of the
  box no output covers are black. The image is 8-bit RGB, in the output's own format and modifiers
  when that is `XRGB8888`/`ARGB8888`, otherwise in one the driver chooses.
- Nothing is rendered twice: while a session runs, every output's committed buffer is copied into
  the image (GPU blit, only the output's own frame damage, one pixel wider for the filter), and
  each copy is a frame of the source with that damage in image coordinates. ext-image-copy-capture
  then copies only the damage into the client's buffer, so the stream gets frames as fast as the
  fastest output draws and none when nothing changes; the client's own frame rate limit paces it.
  A capture request with old damage is answered from the image without waiting for an output.
- While the source runs, the outputs compose every frame (no direct scan-out, as with the output
  sources of wlroots) and, with `paint_cursors`, use software cursors, so the cursor is in their
  buffers and therefore in the image, also when it sits across two outputs. As in wlroots, the
  first session to start decides about the cursor.
- The first frame waits until every output drew once (at most 250 ms; an output that does not
  draw stays black).
- When outputs are added, removed, moved, scaled, rotated, switched on or off or change their
  mode, the image follows the new layout from the next idle moment (one update for a burst of
  changes): with a new size it sends new buffer constraints, so the portal renegotiates the
  PipeWire stream to the new size; the image is cleared and redrawn from every output's next
  frame. Without any enabled output the last image and size stay until one is back. After a GPU
  reset the image is made again with the new renderer.
- The image (up to 16384x16384) exists only while a session runs.
- Privileged like the output source: not offered to sandboxed clients; `<privilegedInterfaces>`
  can hide it (`tessel_workspace_capture_source_manager_v1`).
- Colour: the outputs' buffers are copied as they are. An HDR output's PQ content is not tone
  mapped into the 8-bit image.

`components/portal/tests/workspace/run.sh` checks it end to end (see the portal's TESSEL.md).

## Moving a window without holding a button

The tiling socket request `move-window <id>` (`id` from the `windows` reply; every reply has
`"move_supported":true`) is the "Move" of a task bar menu: it unminimizes the window, switches
to its workspace, focuses and raises it, puts the pointer on the middle of its title bar (a
window without a server-side title bar: its horizontal middle, 20 px below its top; a window
that sticks out of its output: the middle of its visible part) and starts an interactive move
(`interactive_move_window()` in `src/interactive.c`). An open popup grab (the menu the request
came from) is closed first. Refusals, in `error`: `No such window.`, `This window cannot be
moved.` (fullscreen, no usable output, `fixedPosition`, panels), `Another window operation is in
progress.` (any input mode but passthrough, a pressed button, a drag and drop), `The session is
locked.`.

A move that begins while no pointer button is down (this request, or a keybind's `Move`) is
sticky (`seat->sticky_move`): the window follows the pointer; a click drops it (press and
release reach no client and no mousebind; the drop snaps to edges and regions as a release
does); Return or KP_Enter drop it too; Escape puts it back where it was (position, size, output,
workspace, maximized, edge or region tiling; Tessel tiling re-arranges it into its tile). Those
keys reach no client and do not repeat. Moves made by holding a button behave as in labwc
(Escape does nothing there).

Tests: `target/gest/fork/move/run-all.sh` (outside the source tree) drives nested headless
sessions with two outputs, a virtual pointer and keyboard, and checks with `WAYLAND_DEBUG`
logs that the clients (vkcube, a GTK app; glxgears through Xwayland) see no event of a drop.

## Sending a window to a workspace

The tiling socket request `send-window <id> <workspace>` (`id` from the `windows` reply; the
workspace is the rest of the line, a name that may contain spaces, or else a 1-based number) is
the "Move to Workspace" of a task bar menu, for any window, Steam with its own title bar
included, and with Tessel tiling on or off: the window moves to that workspace, the workspace
becomes the current one, and the window is focused and raised (a minimized one is restored).
Every reply has `"send_window_supported":true`; each entry of the `windows` reply has
`"workspace"`, the name of the window's workspace. Refusals, in `error`: `No such window.`,
`No such workspace.`, `The session is locked.`.

## Sending a window to another display

The tiling socket request `send-window-output <id> <output>` (`id` from the `windows` reply;
`output` a connector name as in its `"output_name"`, matched like `MoveToOutput`'s `output`) is the
"Move to Monitor" of a task bar menu, for any window, with Tessel tiling on or off. It moves the
window to that output and focuses and raises it, keeping its state (`view_send_to_output()` in
`src/view.c`, which the `MoveToOutput` action uses too): a fullscreen window stays fullscreen and
fills the new output, a maximized one stays maximized there, an edge- or region-snapped one snaps
there, one Tessel tiling arranges goes into that output's tiling, and a floating one keeps its
relative position, scaled into the new output's usable area and fully on it (made smaller if it
does not fit). The geometry a window gets back when it is restored, unmaximized or no longer tiled
moves along. A minimized window is restored there. The window's own output: success, nothing
happens. Every reply has `"send_output_supported":true`. Refusals, in `error`: `No such window.`,
`No such output.` (unknown, disabled or not usable), `The session is locked.`.

Keyboard: Super+Ctrl+Shift+Left/Right (built-in defaults, `MoveToOutput` with `direction` and
`wrap="yes"`; Super+Shift+Left/Right swap tiles while tiling is on). Test: `t/send-output/run.sh`
(meson test `send-window-output`): a private headless session with two outputs and a normal, a
maximized and a fullscreen Wayland window.

### The next or previous display (issue #115; not in upstream labwc)

`MoveToOutput` and `FocusOutput` take `direction="next"` and `direction="previous"` besides
`left`/`right`/`up`/`down`: the output after (before) the window's own one, in the order of the
connector names compared as people count (`DP-1`, `DP-2`, `DP-10`, `HDMI-A-1`; `output_get_cycled()`
in `src/output.c`), wrapping around (`wrap` does not matter). Where the outputs are arranged does
not matter, so a window cycles through all of them like a list. Only outputs in the layout count:
not mirrors (issue #85), not turned off ones. Tessel has no other numbering of displays: Settings >
Displays names them by make, model and connector, and lists them in the compositor's order, which
changes with hot plugging, so connector names are the order that stays. The window keeps its state
as with any `MoveToOutput`. tessel-wc's own defaults have no keys for them; Tessel's session
(`tessel-configure-session`'s keybinding block) binds Super+Shift+Right to `next` and
Super+Shift+Left to `previous`. Window tiling's block comes later in rc.xml and binds the same keys
to swap tiles; tessel-wc keeps the last keybind of a key (`deduplicate_key_bindings()`), so tiling's
win while it is on and the monitor keys work again once it is off. Settings > Keyboard Shortcuts >
Add Shortcut > Move window to another monitor offers "Move window to the next monitor" and "Move
window to the previous monitor" (written without `wrap`), and so does Mouse & Touchpad > Extra mouse
buttons. Test: `t/input-extras/run.sh` (also the suite keys under and without a tiling block).

## Mirroring a display (issue #85)

`src/output-mirror.c`: one output shows the same picture as another, scaled to fit and centred on black.
Control socket request: `mirror-output <output> <source>` or `mirror-output <output> off` (connector names).
Every reply carries `"mirror_supported":true` and `"mirrors":[{"output","source","active"}…]`. A mirror cannot
be a source, an output cannot mirror itself, and loops are refused, also through unplugged outputs. The request is
accepted while the session is locked, as output management is: the mirror then shows the source's lock screen.

- A mirror is not in the output layout and has no `wl_output`, workspace, panels, windows or lock surface. It
  stays a head in wlr-output-management, at its source's position; mode, scale and rotation can still be set.
- The wish is kept by connector name for as long as the compositor runs. While the source is unplugged, turned off
  or a mirror itself, the output is an ordinary one; it mirrors again when the source is back. So one screen always
  stays on (issue #89). Turning the source off for sleep (output power management) turns the mirror off too.
- The mirror draws the last buffer its source committed, not the scene a second time. Windows are not told about a
  second output, the source keeps its frame timing and direct scan-out, and whatever the source shows (lock screen,
  magnifier, a fullscreen game's own buffer) is what the mirror shows. A hardware cursor is drawn on top of it.
  The mirror draws at its own refresh rate and only after the source showed something new. With no mirror
  configured nothing listens and nothing is drawn.
- Colour: mirrors are always SDR without adaptive sync. An HDR source is converted; highlights above its SDR white
  clip. A source's ICC profile is undone (Vulkan renderer). Its gamma table (night light) is applied by the
  mirror's hardware if it has a table of the same size, else by the Vulkan renderer, else not at all.
- Screen capture cannot record a mirror, only its source: capture needs a `wl_output`.
- wlroots headless backend: `WLR_HEADLESS_DUMP=<directory>` writes what each output shows to `<name>.ppm`
  (as the panel gets it: not turned, without the hardware cursor) and removes the file when the output is turned off.

Test: `t/mirror`. `MIRROR_RENDERER=gles2|vulkan t/mirror/run.sh <tessel-wc> <mirror-client>` runs it on a GPU.

## Held keyboard modifiers

The tiling socket request `modifiers` answers the keyboard modifiers held now, as
`"modifiers":{"shift":…,"ctrl":…,"alt":…,"logo":…}` (the keyboard group and virtual keyboards,
`keyboard_get_all_modifiers()`, as mousebinds see them). Every other reply has `"modifiers":null`;
every reply has `"modifiers_supported":true`. Refused while the session is locked. The dock asks it
when the pointer scrolls on its volume icon, to step by 1 % while Shift is held: a panel never has
keyboard focus, so it cannot see Shift itself. Test: `t/modifiers/run.sh` (meson test `modifiers`,
skipped without wtype).

## Keys held while virtual keyboards come and go (issue #78; not in upstream labwc)

Fcitx 5 creates a virtual keyboard on activate and destroys it on deactivate with the modifiers it
passed on still pressed. `wlr_keyboard_finish()` releases such keys; it now sets
`wlr_keyboard.finishing` first, and `handle_key()` drops those releases for a key that another
keyboard of the seat still holds (the input method's own virtual keyboard does not count). Keys only
the virtual keyboard held are released as before. `src/seat.c`: a new virtual keyboard becomes the
seat's keyboard with its first key, not when it is created, so it no longer puts empty modifiers on
the focused client; when it goes away the seat returns to the keyboard group's keyboard and
modifiers. `t/held-keys/run.sh` (meson test `held-keys`, skipped without Xwayland) checks this with
two XTEST keyboards and an input method that does as Fcitx 5.

## Logout waits for the shutdown script

After the event loop ends (`--exit`, SIGTERM, SIGINT, the Exit action), `session_shutdown()` in
`src/config/session.c` runs the `shutdown` script and keeps serving clients until it ends, for at
most 5 s (`SHUTDOWN_SCRIPT_TIMEOUT_MS`); upstream closes the display at once, so the services the
script stops died with a broken pipe (issue #79). A script that takes longer goes on by itself,
detached as before. The commands that then clear the D-Bus and systemd activation environment get
2 s together (`SHUTDOWN_ENV_TIMEOUT_MS`) and are killed if stuck; upstream waits for them forever.
A compositor crash runs no script: the next sign-in's autostart stops what was left active
(components/session-startup/src/xdg.rs).

## Dead keys and the Compose key without an input method (issue #98; not in upstream labwc)

GTK 4.20 and later use text-input-v3 whenever the compositor offers it and leave compose sequences
to the input method behind it. With none, dead keys did nothing. `src/input/ime.c` now sends
text-input `enter` without an input method too, and `input_method_compose_key()` composes for the
enabled text input with xkbcommon's table: `~/.XCompose`, else that of LC_ALL, LC_CTYPE or LANG as
tessel-wc was started with. An input method that has grabbed the keyboard gets every key as before;
one without a grab (the on-screen keyboard) leaves composing to tessel-wc. In password fields the
pending accent is not shown.

## Outputs that are replaced, unplugged or refused (issues #88 and #89)

- wlroots DRM backend: a connector whose object ID the kernel gave to another connector (MST docks
  replaced during suspend) is announced as a new output with its own name, instead of keeping the old
  one. Every scan checks this, also one for a single connector. Test: `drm-connectors`
  (`-Dwlroots:drm-tests=true`, static wlroots).
- When the last output in the layout is unplugged, a connected one that is off is turned on, the
  built-in panel first. Outputs that are asleep stay so, and a client may still turn all of them off.
  An output configuration that fails turns the outputs it had turned off back on where they were, and
  the refused state is dropped instead of retried with every frame. An output that cannot be turned on
  is not kept in the layout. Test: `last-output`.
- wlroots headless backend: `WLR_HEADLESS_REFUSE=<name>` makes turning on that output fail, for tests.

## Window icons

The tiling socket request `icon <size> <app id>` answers the icon a window set itself, the one
labwc draws in its titlebar (`view->icon`: `_NET_WM_ICON` of X11 windows read in xwayland.c
`handle_set_icon`, the buffers and name of `xdg_toplevel_icon_v1` in xdg.c), for the dock: the
window-list protocols carry no icons, and programs Wine runs (`battle.net.exe`) have no desktop
entry naming one. The active window of that app id first, else the topmost one with an icon; its
image closest to `<size>` (16-256; the smallest at least that wide, else the largest), scaled down
to fit and sent as a base64 PNG with an FNV-1a `key` (halved until the reply fits a datagram),
plus the icon name if the client set one: `"icon":{"name","window","width","height","key","png"}`,
`null` when none has an icon. Every reply has `"icon_supported":true` and `"icon"` (`null` but for
this request). Refused while the session is locked; `Invalid icon request.` when malformed. Format:
contracts/tessel-tiling.md. Test: `t/icon/run.sh` (meson test `window-icon`, skipped without
Xwayland): an X11 window with WM_CLASS `battle.net.exe` sets 128 and 16 px icons, changes them and
removes them; the replies' PNGs are decoded and checked.

## Window processes

Every entry of the tiling socket's `windows` reply carries `"pid"` (the client's process:
`wl_client_get_credentials` for Wayland windows, `_NET_WM_PID` for X11 windows, never Xwayland's
own; `0` when unknown) and `"xwayland"` (true for X11 windows), through `view->impl->get_pid`.
GPU Screen Recorder UI (Nobara's patch) reads the active entry's title and pid to name replays
after the game, as it does with hyprctl/swaymsg/niri. The socket is 0600 and answers only the
same uid. Format: contracts/tessel-tiling.md. Test: `t/window-pid/run.sh` (meson test
`window-pid`, skipped without Xwayland).

## Title bars (issue #75; not in upstream labwc)

- `<titlebar><layout>` takes `above`: keep the window above the others (`ToggleAlwaysOnTop`), with
  normal, `toggled`, `hover` and `toggled_hover` images like `desk` (theme files `above*`, bitmap
  fallbacks in src/theme.c). `view_set_layer()` updates the title bar, so the button also follows
  the window menu and key bindings. Mouse bindings of its own: context `Above`.
- An rc.xml that names no theme uses the theme `Tessel`, which the dock writes to
  `$XDG_DATA_HOME/themes/Tessel/openbox-3`; while that does not exist, the built-in look as before.
- Global Settings > Desktop Behavior > Windows sets the buttons and the middle click.

## Focus stealing prevention (issue #75; not in upstream labwc)

`<focus><focusStealingPrevention>` (default `no`: every valid activation request is granted, as in
labwc). With `yes`, an xdg-activation request or X11 `_NET_ACTIVE_WINDOW` (and the focus of an
override-redirect X11 window) is granted only if one of these holds (`src/focus-stealing.c`):

- the user pressed a key, button or touched the screen in that program, or in the one that made the
  activation token, in the last 5 s; the token's input is judged when it is made, so a slow program
  can still use it;
- the same for the desktop itself: a layer-shell surface (dock, launcher, notification) or an
  `Execute` action;
- the active window is of the same program, or no window has the focus.

A refused window keeps its place and is marked `"wants_attention":true` in the `windows` reply of
the control socket until it is focused; nothing shows that mark yet. Not affected: new windows
(focused as before), and the dock, window switcher and other taskbars, which use
wlr-foreign-toplevel-management or the control socket. Programs are told apart by process and app
id, so two processes with one app id count as one program.

Tests: `t/windows/run.sh` (meson test `windows`): the buttons, a middle click, snapping at the
edges and corners, the policy with Wayland and (with Xwayland) X11 windows, and the next section.

## Menus and overlays that take the keyboard

A layer surface with exclusive keyboard interactivity that gets the focus closes an open menu
(`xdg_popup` with a grab) of another client (`end_popup_grabs_of_others()` in src/seat.c). The menu
kept all input before, so the first click on e.g. the screenshot overlay only closed it. A client's
own menus stay open.

## Popups of a program that stopped answering (issue #128; not in upstream labwc)

A tray popup is a layer surface on the overlay layer with on-demand keyboard focus, above
full-screen transparent click-catchers of the same program. If that program hangs, the popup
keeps the keyboard and the click-catchers take every click, so only the compositor's own key
bindings still work. src/unresponsive.c: a key pressed while a layer surface has the keyboard,
or a button pressed on one, sends its program an `xdg_wm_base.ping` (wlroots' own ping timer is
not armed, so only the pong clears the serial). Unanswered after 3 s, the program's mapped top
and overlay layer surfaces that reserve no space are hidden (scene node disabled) and the
keyboard goes back to the topmost window; panels stay. The journal (`tessel-session`) gets
"NAME (pid N) did not answer for 3000 ms". The ping stays in flight: when the program answers it,
the surfaces come back ("answers again"), and the keyboard stays where it went. Programs that
never bound `xdg_wm_base` cannot be pinged and are left alone.

Test: `t/hung-layer/run.sh` (meson test `hung-layer`): a popup and click-catcher stopped with
SIGSTOP; key bindings still run, the window gets the keys after the timeout, and after SIGCONT
the popup catches clicks again without taking the keyboard back.

## Snapping at an edge between two displays

While a floating window is moved, relative pointer motion stops at an edge shared with another
output (on its last pixel, inside the inner snap range), so letting go there snaps the window to
that display. Pushing on adds up; after `<snapping><barrier>` px (default 100, `0` turns it off)
the pointer and window cross. The count resets when the pointer moves more than the inner range
away from the edge. Not applied to absolute pointers, to windows Tessel tiling arranges, or to
"snap to output" moves (`interactive_edge_barrier()` in `src/interactive.c`, called from
`handle_motion()`). Stock labwc ignores the extra element.

## Extra mouse buttons (issue #117; not in upstream labwc)

- Mouse bindings name buttons beyond `Left` … `Task` by their Linux event code, decimal or hex:
  `<mousebind button="0x118" action="Press">` is the ninth button (codes `0x100` to `0x2ff`,
  `mousebind_button_from_str()`). Mice report buttons 9 to 16 as `0x118` to `0x11f`.
- `<mouse><buttonMap button="Task" to="Middle"/></mouse>`: a button that acts as another one, for
  applications and mouse bindings alike (`handle_button()` in `src/input/cursor.c`; up to 16, the
  last one of a button wins). Buttons are named as in mouse bindings.
- The action `SendKeys keys="C-c"` (keys as in `<keybind key="">`; `src/input/send-keys.c`): when a
  compositor key binding has exactly these keys, its actions run (so a button can open the
  application menu or take a screenshot); otherwise the keys are pressed and released for the
  focused window, with these modifiers only (Shift or AltGr added when the keymap needs them for
  a key, a key of another layout uses that layout for the moment), then the held modifiers are sent
  again. Applications' global shortcuts (tessel-global-shortcuts-v1) do not see these keys. A
  binding whose keys run SendKeys again does not loop.
- No mouse binding acts while the session is locked (a binding of context `All` matched the lock
  screen before).
- Global Settings > Mouse & Touchpad > Mouse defaults > Extra mouse buttons writes these (context
  `All`, action `Press`, and `buttonMap … to="Middle"` for a middle click) between
  `<!-- Tessel mouse buttons begin -->` and `<!-- Tessel mouse buttons end -->` in `<mouse>`, before
  the window drag block; the block holds `<default/>` when `<mouse>` has no bindings of its own, so
  the default mouse bindings stay (`components/settings/system/src/mouse_buttons_config.rs`).
  Buttons it offers: `Side` and up (left, right and middle are not offered), recorded by pressing
  them on the page.

Test: `t/input-extras/run.sh`: a button sends Ctrl+C (the window gets the keys, not the button),
`Task` becomes a middle click, `0x118` runs its binding, SendKeys of a bound key runs the binding,
an unbound button reaches the window.

## Finding the pointer (issue #114; not in upstream labwc)

`<findPointer ctrl="yes" shake="yes"/>` (also as elements; both `no` by default, `src/find-pointer.c`):

- `ctrl`: pressing and releasing Ctrl (left or right) alone, within 600 ms, shows two rings that
  close in on the pointer (0.7 s). Ctrl still reaches the application as always. Nothing is shown
  when another key or a button was held when Ctrl went down, when a key, button or scroll came
  while it was held, or when it was held longer.
- `shake`: moving the pointer back and forth quickly (the path in 0.8 s is 3.5 times the diagonal
  of the box it covers, at least 30 px) shows it three times as big: it grows in 0.12 s, stays while
  the shaking goes on and 0.6 s after, and shrinks in 0.25 s. Shown is the theme's arrow at its
  biggest fitting size, scaled to three times the pointer's size and the output's scale; meanwhile
  the cursor itself is hidden (also what clients set), and afterwards set again.
- Both are scene buffers above everything at the pointer, which never take input or the focus, and
  follow the pointer. With both off nothing is created and the input hooks return at once; nothing
  runs between effects. A reconfigure ends a bigger pointer.

Global Settings > Accessibility > Find the pointer sets them. Test: `t/input-extras/run.sh` checks
both with `WLR_HEADLESS_DUMP` (what is drawn), Ctrl in chords, held, with a click, and both off.

## Taking a new upstream release

Diff the new labwc (and wlroots) release against the one imported in commit 1 and apply that diff
here; conflicts are in the files Tessel changed. Build and test with
`distribution/fedora/build.sh tessel-wc` (it runs the unit tests).

## Custom snap layouts (issue #114)

Settings > Desktop Behavior > Snap layouts now splits a screen freely (any area side by side or top
and bottom, borders dragged, areas removed, layouts saved by name, an editor over the whole screen).
No compositor change was needed: it writes plain `<region output="…">` elements in its managed
`<!-- tessel snap layouts … -->` block of rc.xml, which `src/regions.c` already handles for any set of
rectangles (edge drags pick the nearest area, any modifier while dragging the area under the
pointer, Super+Arrow moves between areas). Areas of an equal grid keep their `tessel-<column>-<row>`
names; other areas are named by their place in the split tree (`tessel-1-2`, `tessel-2`, …), so a
window snapped into an area follows it when a border moves (the reconfigure evacuates and
re-matches by name). The space around a snapped window is `<core><gap>` (Settings: Window gap and
Gapless): the full gap at the screen's edges and half of it on either side of a border between
areas (`view_get_region_snap_box()` in src/view.c).

Tests: `t/snap-zones/run.sh` (meson test `snap-zones`): a wide centre with two stacked areas on
either side, windows dragged to the edges into each area with a gap of 12 and of 0, and a snapped
window following its area when the borders move.
