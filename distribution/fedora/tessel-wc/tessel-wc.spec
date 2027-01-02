# Tessel's Wayland compositor: labwc with Tessel's changes, under its own name.
# Sources: components/wc of the Tessel repository (labwc 0.20.2 and, as a private
# static subproject, wlroots 0.20.2); see components/wc/TESSEL.md.
# It shares no file, configuration directory or environment variable with labwc,
# so both can be installed and used side by side.
%{!?commit:%global commit 46bbd08f5f846a1f2fddf749cb66626b66236289}

Name:           tessel-wc
Version:        0.20.2
Release:        35%{?dist}
Summary:        The Tessel desktop's Wayland compositor

License:        GPL-2.0-only AND MIT
URL:            https://github.com/GloriousEggroll/tessel-desktop
Source0:        %{url}/archive/%{commit}/tessel-desktop-%{commit}.tar.gz

BuildRequires:  gcc
BuildRequires:  meson >= 0.59.0
BuildRequires:  cmake
BuildRequires:  pkgconfig(cairo)
BuildRequires:  pkgconfig(cmocka)
BuildRequires:  pkgconfig(glib-2.0)
BuildRequires:  pkgconfig(libdrm) >= 2.4.129
BuildRequires:  pkgconfig(libinput) >= 1.26
BuildRequires:  pkgconfig(libpng)
BuildRequires:  pkgconfig(librsvg-2.0) >= 2.46
BuildRequires:  pkgconfig(libsfdo-basedir) >= 0.1.3
BuildRequires:  pkgconfig(libsfdo-desktop) >= 0.1.3
BuildRequires:  pkgconfig(libsfdo-icon) >= 0.1.3
BuildRequires:  pkgconfig(libxml-2.0)
BuildRequires:  pkgconfig(pangocairo)
BuildRequires:  pkgconfig(pixman-1) >= 0.43.0
BuildRequires:  pkgconfig(scdoc)
BuildRequires:  pkgconfig(systemd)
BuildRequires:  pkgconfig(wayland-protocols) >= 1.47
BuildRequires:  pkgconfig(wayland-server) >= 1.24.0
# Private static wlroots: scene blur needs render hooks unavailable in the ABI.
# Keep the system wlroots package and all its headers/libraries untouched.
BuildRequires:  glslang
BuildRequires:  hwdata-devel
BuildRequires:  pkgconfig(egl)
BuildRequires:  pkgconfig(gbm)
BuildRequires:  pkgconfig(glesv2)
BuildRequires:  pkgconfig(vulkan) >= 1.2.182
BuildRequires:  pkgconfig(lcms2)
BuildRequires:  pkgconfig(libudev)
BuildRequires:  pkgconfig(libseat) >= 0.2.0
BuildRequires:  pkgconfig(libdisplay-info) >= 0.2.0
BuildRequires:  pkgconfig(libliftoff) >= 0.4.0
BuildRequires:  pkgconfig(wayland-client) >= 1.24.0
BuildRequires:  pkgconfig(xcb-composite)
BuildRequires:  pkgconfig(xcb-dri3)
BuildRequires:  pkgconfig(xcb-errors)
BuildRequires:  pkgconfig(xcb-present)
BuildRequires:  pkgconfig(xcb-render)
BuildRequires:  pkgconfig(xcb-renderutil)
BuildRequires:  pkgconfig(xcb-res)
BuildRequires:  pkgconfig(xcb-shm)
BuildRequires:  pkgconfig(xcb-sync)
BuildRequires:  pkgconfig(xcb-xfixes)
BuildRequires:  pkgconfig(xcb-xinput)
BuildRequires:  pkgconfig(xcb)
BuildRequires:  pkgconfig(xcb-ewmh)
BuildRequires:  pkgconfig(xcb-icccm)
BuildRequires:  pkgconfig(xkbcommon) >= 1.8.0
BuildRequires:  pkgconfig(xwayland) >= 21.1.9
# XTEST input of X11 clients (Steam Input) through the compositor
BuildRequires:  pkgconfig(libeis-1.0)

Provides:       bundled(labwc) = 0.20.2
Provides:       bundled(wlroots) = 0.20.2

Requires:       mesa-dri-drivers
Requires:       hicolor-icon-theme
Requires:       xdg-desktop-portal-tessel

%description
tessel-wc is the window-stacking Wayland compositor of the Tessel desktop. It
is labwc with Tessel's additions (native tiling, background blur, HDR and color
management, per-output adaptive sync and snap regions, touchpad gestures) and
its own name: the program is tessel-wc, its configuration is read only from
~/.config/tessel-wc and /etc/xdg/tessel-wc, and it sets TESSEL_WC_PID. It does
not read or change labwc's files and can be installed next to labwc.


%prep
%autosetup -n tessel-desktop-%{commit}
cp components/wc/LICENSE LICENSE
cp components/wc/subprojects/wlroots/LICENSE WLROOTS-LICENSE
cp components/wc/NEWS.md LABWC-NEWS.md


%build
cd components/wc
%meson \
    --wrap-mode=nodownload \
    -Dtest=enabled \
    --force-fallback-for=wlroots-0.20 \
    -Dxwayland=enabled \
    -Dwlroots:default_library=static \
    -Dwlroots:install=false \
    -Dwlroots:examples=false \
    -Dwlroots:background-blur-tests=true \
    -Dwlroots:xwayland-tests=true \
    -Dwlroots:frame-timing-tests=true \
    -Dwlroots:renderers=gles2,vulkan \
    -Dwlroots:backends=drm,libinput,x11 \
    -Dwlroots:allocators=gbm,udmabuf \
    -Dwlroots:color-management=enabled \
    %{nil}
%meson_build


%check
# The compositor's own icon is Tessel's logo: the copies must not drift from the originals.
cmp branding/tessel-logo.svg components/wc/data/tessel-wc.svg
cmp branding/tessel-symbolic.svg components/wc/data/tessel-wc-symbolic.svg
cd components/wc
%meson_test


%install
cd components/wc
%meson_install
cd ../..
%find_lang %{name}


%files -f %{name}.lang
%license LICENSE WLROOTS-LICENSE
%doc LABWC-NEWS.md components/wc/TESSEL.md
%{_bindir}/tessel-wc
%{_bindir}/tessel-wc-terminal
%{_bindir}/tessel-wc-nag
%{_docdir}/%{name}/*
%{_mandir}/man1/tessel-wc*.1*
%{_mandir}/man5/tessel-wc*.5*
%{_datadir}/icons/hicolor/scalable/apps/tessel-wc*.svg
%{_userunitdir}/tessel-wc-session.target

%changelog
* Sat Jan 02 2027 GloriousEggroll <tcrider84@gmail.com> - 0.20.2-35
- The control socket's window list includes each window's pid and whether it is X11 (for GPU Screen Recorder replay folders)

* Thu Dec 31 2026 GloriousEggroll <tcrider84@gmail.com> - 0.20.2-34
- Fix the x11-focus test failing on slow builders (the test client slept on a queued focus event)

* Thu Dec 31 2026 GloriousEggroll <tcrider84@gmail.com> - 0.20.2-33
- Monitors on a second GPU light up when the Vulkan renderer can't draw for them: fall back to GLES2 at startup (#83)

* Wed Dec 30 2026 GloriousEggroll <tcrider84@gmail.com> - 0.20.2-32
- A key whose release never comes no longer repeats its binding forever; no repeated layer configures (#128)

* Tue Dec 29 2026 GloriousEggroll <tcrider84@gmail.com> - 0.20.2-31
- Hide the popups of a program that stopped answering and give the keyboard back (#128)

* Tue Dec 29 2026 GloriousEggroll <tcrider84@gmail.com> - 0.20.2-30
- Move a window, or the focus, to the next or previous monitor (MoveToOutput/FocusOutput direction="next"/"previous")
- Extra mouse buttons: numeric button codes, <mouse><buttonMap>, and the SendKeys action; no mouse binding runs over the lock screen
- Find the pointer: rings after pressing Ctrl alone, a bigger pointer when the mouse is shaken (both off by default)
- tessel-workspace-capture-v1: all displays as one screen-share source

* Mon Dec 28 2026 GloriousEggroll <tcrider84@gmail.com> - 0.20.2-29
- The X11 focus test no longer fails on the i386 builder

* Mon Dec 28 2026 GloriousEggroll <tcrider84@gmail.com> - 0.20.2-28
- The global shortcuts test no longer fails at random on build machines

* Mon Dec 28 2026 GloriousEggroll <tcrider84@gmail.com> - 0.20.2-27
- The keyboard follows a Wine/Proton window reliably on a busy machine; the X11 focus test no longer fails on slow builders (#107)

* Mon Dec 28 2026 GloriousEggroll <tcrider84@gmail.com> - 0.20.2-26
- Interactive resizing waits for the window to draw each size, keeps the opposite edge still, synchronises X11 apps through _NET_WM_SYNC_REQUEST and rounds X11 windows exactly at fractional scales (#131)

* Mon Dec 28 2026 GloriousEggroll <tcrider84@gmail.com> - 0.20.2-25
- Keyboard focus follows Wine/Proton windows again after Alt+Tab, clicks and long sessions (#107, #122)
- A fullscreen game no longer freezes when direct scan-out of its frame fails, as on a laptop external monitor driven by the other GPU (#130)
- HDR can be turned on for panels whose EDID lists PQ without BT.2020 colorimetry, such as many laptop panels (#108)
- Desktop icons stay above video wallpapers (#118)

* Mon Dec 28 2026 GloriousEggroll <tcrider84@gmail.com> - 0.20.2-24
- A second blur request for a window takes over from the first instead of closing the program; with GTK 4.24 the desktop, dock and blurred popups no longer crash (#120)

* Sat Dec 26 2026 GloriousEggroll <tcrider84@gmail.com> - 0.20.2-23
- Alt+Tab and window activation work while dragging and dropping; the window switcher no longer stays on screen and the drag goes on into the chosen window (#67)

* Mon Dec 21 2026 GloriousEggroll <tcrider84@gmail.com> - 0.20.2-22
- Covered video wallpapers no longer keep a blurred output redrawing; blur only around blurred surfaces

* Sat Dec 19 2026 GloriousEggroll <tcrider84@gmail.com> - 0.20.2-21
- Applications can get the keys the user allowed while another window has the focus (tessel-global-shortcuts-v1)

* Fri Dec 18 2026 GloriousEggroll <tcrider84@gmail.com> - 0.20.2-20
- Blur behind the dock and panels no longer redraws the whole screen for every frame of a video or other change elsewhere on the screen (#105)

* Thu Dec 17 2026 GloriousEggroll <tcrider84@gmail.com> - 0.20.2-19
- X11 windows (Wine/Proton) get the keyboard back after another X window that was offered focus closes

* Tue Dec 15 2026 GloriousEggroll <tcrider84@gmail.com> - 0.20.2-18
- Optional keep above title bar button and focus stealing prevention (#75)
- Title bars follow the desktop's style when rc.xml names no theme (#75)
- An overlay that takes the keyboard closes other applications' menus

* Tue Dec 15 2026 GloriousEggroll <tcrider84@gmail.com> - 0.20.2-17
- A display can show the same picture as another one (mirror-output, #85)
- Super+Ctrl+Shift+Up/Down move the window to the monitor above or below (#82)

* Tue Dec 15 2026 GloriousEggroll <tcrider84@gmail.com> - 0.20.2-16
- Ctrl+Tab switchers stay open with Fcitx 5: a virtual keyboard that goes away no longer releases held keys (#78)
- Dead keys and the Compose key work in GTK 4 applications without an input method (#98)
- The display stays open until the logout script is done, for at most 5 seconds (#79)
- Monitors behind a replaced dock connector get their own names after resume (#88)
- A connected screen turns on when the last one is unplugged (#89)
- tessel-wc-terminal finds Ptyxis (#87)

* Mon Dec 14 2026 GloriousEggroll <tcrider84@gmail.com> - 0.20.2-15
- New control request `icon`: a window's own icon for the dock

* Sat Dec 12 2026 GloriousEggroll <tcrider84@gmail.com> - 0.20.2-14
- Hidden and minimized windows keep getting frame callbacks at display pace, so
  vsynced games no longer stall or crash while on another workspace

* Fri Dec 11 2026 GloriousEggroll <tcrider84@gmail.com> - 0.20.2-13
- Tiled dmabufs packed tighter than stride * height are accepted; GTK Vulkan popups
  on Intel Arrow Lake no longer disconnect the client (#69)

* Fri Dec 11 2026 GloriousEggroll <tcrider84@gmail.com> - 0.20.2-12
- XTEST keys join the keyboard group, so Steam Input's Alt+Tab works (#70)
- Control socket modifiers request (#72)

* Wed Dec 09 2026 GloriousEggroll <tcrider84@gmail.com> - 0.20.2-11
- Fix a race in the send-window-output test that failed the build

* Wed Dec 09 2026 GloriousEggroll <tcrider84@gmail.com> - 0.20.2-10
- New send-window-output control request and Super+Ctrl+Shift+Left/Right: move windows to another display keeping fullscreen, maximized, tiled and floating state
- X11 windows lose X focus while the Alt+Tab switcher has the keyboard, so games no longer keep Alt held after Alt+Tab

* Wed Dec 09 2026 GloriousEggroll <tcrider84@gmail.com> - 0.20.2-9
- X11 programs' XTEST input (Steam Input's desktop mouse, xdotool) moves the real cursor and reaches Wayland windows (#51)

* Wed Dec 09 2026 GloriousEggroll <tcrider84@gmail.com> - 0.20.2-8
- Dragged windows stop at the border between two displays so they snap there; pushing on crosses (#49)

* Mon Dec 07 2026 GloriousEggroll <tcrider84@gmail.com> - 0.20.2-7
- X11 apps and games see scaled displays at full resolution and draw sharp (xwaylandNativeScaling, on by default); Num Lock set at start works; new send-window request

* Sun Dec 06 2026 GloriousEggroll <tcrider84@gmail.com> - 0.20.2-6
- Alt+Space no longer opens the window menu, so games get it

* Tue Dec 01 2026 GloriousEggroll <tcrider84@gmail.com> - 0.20.2-5
- A window can be moved without holding a mouse button: the control socket request "move-window" (the dock's new Move entry) and a keybind's Move action make the window follow the pointer until a click or Return drops it; Escape puts it back where it was
- The click that ends such a move no longer reaches the window under the pointer

* Mon Nov 30 2026 GloriousEggroll <tcrider84@gmail.com> - 0.20.2-4
- Present timing: the frame timing protocols fifo-v1 and commit-timing-v1, and presentation-time version 3. A Vulkan program can give each frame the time it is meant to be shown (VK_EXT_present_timing: the frame rate limiters of DXVK and VKD3D-Proton with V-Sync on), and frames then come evenly spaced on a variable refresh rate monitor
- Vulkan programs with V-Sync keep running at display rate while their window is hidden or minimized, instead of stopping
- SDL 3 programs (and SDL 2 ones through sdl2-compat) run as native Wayland windows instead of through XWayland, as SDL does on any compositor with fifo-v1
- <core><presentTiming>no</presentTiming> in rc.xml turns the two new protocols off for programs started afterwards

* Mon Nov 30 2026 GloriousEggroll <tcrider84@gmail.com> - 0.20.2-3
- The tessel-wc icon is Tessel's logo instead of labwc's: windows without an icon of their own show it in their title bar

* Mon Nov 30 2026 GloriousEggroll <tcrider84@gmail.com> - 0.20.2-2
- A window whose buffer the renderer cannot upload no longer ends the session: nothing is drawn for it until a buffer arrives that can be (a game sending an 11520x6528 buffer aborted the compositor)
- The Vulkan renderer draws a single buffer larger than 256 MB (up to 1 GB) instead of refusing it
- Dragging from a Wayland window onto an X11 window follows XDND's position and status exchange, so Chromium-based X11 programs such as Discord receive the dragged files

* Sun Nov 29 2026 GloriousEggroll <tcrider84@gmail.com> - 0.20.2-1
- Tessel's own compositor: labwc 0.20.2 with the changes of Nobara's labwc 0.20.2-32, renamed
- Program tessel-wc, with tessel-wc-nag and tessel-wc-terminal; configuration only in ~/.config/tessel-wc and /etc/xdg/tessel-wc; window themes in themes/<name>/tessel-wc
- Environment variables TESSEL_WC_PID, TESSEL_WC_VER and TESSEL_WC_*; XDG_CURRENT_DESKTOP is Tessel:wlroots
- Installs next to labwc: no shared files, directories or variables
