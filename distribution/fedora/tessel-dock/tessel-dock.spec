# Tessel component "dock". Built from one source tree per release: see
# distribution/fedora/README.md for how the sources are made.
%global debug_package %{nil}
%global tessel_libdir %{_prefix}/lib/tessel
%{!?tessel_cargo_target_dir:%global tessel_cargo_target_dir %{_builddir}/tessel-target}

# Sources come from GitHub: the commit this package is built from, and the
# vendored crates for that commit's Cargo.lock (see README.md, "Sources").
# build.sh overrides both to build the working tree.
%{!?commit:%global commit 9e9c4c80eb3d0f95a5da951b592bb939f8d3d0b8}
%{!?vendorlock:%global vendorlock 5bc8d264974d}

Name:           tessel-dock
Version:        0.1.0
Release:        60%{?dist}
Summary:        Tessel Dock: application dock, panel and system tray
License:        GPL-3.0-or-later
URL:            https://github.com/GloriousEggroll/tessel-desktop
Source0:        %{url}/archive/%{commit}/tessel-desktop-%{commit}.tar.gz
Source1:        %{url}/releases/download/vendor-%{vendorlock}/tessel-desktop-vendor-%{vendorlock}.tar.xz

BuildRequires:  cargo
BuildRequires:  gcc
BuildRequires:  pkgconfig(cairo)
BuildRequires:  pkgconfig(gdk-pixbuf-2.0)
BuildRequires:  pkgconfig(gio-2.0)
BuildRequires:  pkgconfig(gio-unix-2.0)
BuildRequires:  pkgconfig(glib-2.0)
BuildRequires:  pkgconfig(gobject-2.0)
BuildRequires:  pkgconfig(graphene-gobject-1.0)
BuildRequires:  pkgconfig(gtk4)
BuildRequires:  pkgconfig(gtk4-layer-shell-0)
BuildRequires:  pkgconfig(gtk4-wayland)
BuildRequires:  pkgconfig(openssl)
BuildRequires:  pkgconfig(pango)
BuildRequires:  pkgconfig(wayland-client)
BuildRequires:  rust
BuildRequires:  systemd-rpm-macros

Requires:       tessel-common >= %{version}
Requires:       tessel-wc >= 0.20.2-15
Requires:       tessel-wayland-helpers
Requires:       tessel-shell
Requires:       pipewire-utils
Requires:       wireplumber
Requires:       xorg-x11-server-Xwayland
Recommends:     fontawesome-6-free-fonts
Recommends:     fontawesome-6-brands-fonts
Recommends:     lm_sensors
Recommends:     /usr/bin/ffmpeg
Recommends:     tessel-capture
Recommends:     tessel-media
Recommends:     tessel-session >= 0.1.0-5
# Its status says when there is no battery, which keeps the always-shown Battery applet hidden there
Conflicts:      tessel-battery < 0.1.0-5

%description
Tessel Dock: application dock, panel and system tray. Part of the Tessel desktop.

%prep
%autosetup -n tessel-desktop-%{commit} -a1
cat >> .cargo/config.toml <<'EOF'

[source.crates-io]
replace-with = "vendored-sources"

[source.vendored-sources]
directory = "vendor"
EOF

%build
export TESSEL_PACKAGED=1
export CARGO_TARGET_DIR=%{tessel_cargo_target_dir}
export CARGO_HOME=%{_builddir}/cargo-home
export RUSTFLAGS="-Clink-arg=-Wl,-z,relro -Clink-arg=-Wl,-z,now"
cargo build --release --offline --locked -p tessel-dock

%install
export CARGO_TARGET_DIR=%{tessel_cargo_target_dir}
install -d %{buildroot}%{tessel_libdir} %{buildroot}%{_bindir}
install -m755 "$CARGO_TARGET_DIR/release/tessel-capslock-status" %{buildroot}%{tessel_libdir}/tessel-capslock-status
ln -s ../lib/tessel/tessel-capslock-status %{buildroot}%{_bindir}/tessel-capslock-status
install -m755 "$CARGO_TARGET_DIR/release/tessel-dock" %{buildroot}%{tessel_libdir}/tessel-dock
ln -s ../lib/tessel/tessel-dock %{buildroot}%{_bindir}/tessel-dock
install -m755 "$CARGO_TARGET_DIR/release/tessel-dock-launch" %{buildroot}%{tessel_libdir}/tessel-dock-launch
ln -s ../lib/tessel/tessel-dock-launch %{buildroot}%{_bindir}/tessel-dock-launch
install -d %{buildroot}%{_userunitdir}
sed 's|%h/.local/lib/tessel|%{tessel_libdir}|g' data/units/tessel-dock.service > %{buildroot}%{_userunitdir}/tessel-dock.service
chmod 644 %{buildroot}%{_userunitdir}/tessel-dock.service
install -d %{buildroot}%{_datadir}/applications
sed -e 's|@LIBDIR@|%{tessel_libdir}|g' -e 's#^\(Exec\|TryExec\)=tessel-#\1=%{tessel_libdir}/tessel-#' data/applications/org.tessel.DockSettings.desktop > %{buildroot}%{_datadir}/applications/org.tessel.DockSettings.desktop
chmod 644 %{buildroot}%{_datadir}/applications/org.tessel.DockSettings.desktop

%files
%{tessel_libdir}/tessel-capslock-status
%{_bindir}/tessel-capslock-status
%{tessel_libdir}/tessel-dock
%{_bindir}/tessel-dock
%{tessel_libdir}/tessel-dock-launch
%{_bindir}/tessel-dock-launch
%{_userunitdir}/tessel-dock.service
%{_datadir}/applications/org.tessel.DockSettings.desktop

%changelog
* Thu Dec 31 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-60
- Add Desktop Shortcut on application right-click menus

* Tue Dec 29 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-59
- Apps started from the dock, app menu or search no longer inherit the dock's GDK_BACKEND=wayland, so X11-only apps such as REAPER open their windows (#112)

* Tue Dec 29 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-58
- The application menu's Favorites are their own list, apart from the dock's pins; a tile's right-click menu pins or unpins it on the dock
- The menu leaves room for its session buttons on short screens

* Mon Dec 28 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-57
- The application menu's lock, log out, sleep, restart and power off buttons are a row of icons along its bottom, with tooltips

* Mon Dec 28 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-56
- Keeps GTK 4's built-in theme when the system GTK theme is adw-gtk3, so Tessel's look does not change

* Mon Dec 28 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-55
- Dock placement and hot corners follow the monitor when its connector name changes (#109)

* Sat Dec 26 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-54
- Files dropped on an application button open with that application, the button is highlighted while the drop would be accepted, and resting a drag on a running application brings its window forward (#67)

* Thu Dec 17 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-53
- Application menu position: centred, or at the menu button like a classic Start menu (#101)

* Tue Dec 15 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-52
- Optional Start menu and middle-click action (#75)
- Window title bars follow the style by default, with buttons that stand out (#75)

* Mon Dec 14 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-51
- Programs without a desktop entry (Wine games run by umu, Lutris or Wine)
  show their window's own icon instead of the generic Wine icon

* Fri Dec 11 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-50
- Application menu blurred from its first frame (#65)
- Dodge windows hide mode; auto-hide reveals only at the screen edge; Shift+scroll on the volume icon steps 1% (#72)
- Dock Settings: Apply keeps the window open, with OK and Cancel (#73)

* Fri Dec 11 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-49
- Minimize / restore windows applet: KDE Nobara's current Peek at Desktop icon
- Trash: the white symbolic can for empty and full

* Fri Dec 11 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-48
- Minimize / restore windows applet: KDE Nobara's ring and dot icons

* Fri Dec 11 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-47
- Application menu: right-click menu on apps with Pin/Unpin and Properties (edit the launcher, change its icon, Restore Defaults)

* Thu Dec 10 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-46
- Favorites category above All Applications, selected when the application menu opens
- Wallpaper colours: the default wallpaper comes from the distribution's list (Nobara Hexfield)

* Thu Dec 10 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-45
- The saved Theme style applies at login without waiting for the settings portal (#62)

* Wed Dec 09 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-44
- Scrolling on the audio icon uses the configured volume step (#60)

* Wed Dec 09 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-43
- Bar height setting with Fixed size / Scale with panel icons; Tessel layout 40 px, Windows layout 48 px with 24 px icons
- Smaller application menu with three larger tiles per row

* Wed Dec 09 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-42
- Move to Monitor in app and window preview menus

* Wed Dec 09 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-41
- Names and icons for Steam games, Wine programs and AppImages without desktop entries (#52)

* Wed Dec 09 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-40
- Bar islands follow Rounded corners; changing Layout mode no longer previews the other mode's corners and floating (#46)

* Tue Dec 08 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-39
- Notification popups follow the Notifications applet: the dock announces popup placement changes

* Tue Dec 08 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-38
- Reset layout returns to the current desktop layout's group positions

* Tue Dec 08 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-37
- DNF App Center and the default browser are pinned whenever settings start from the defaults
- Settings saved by a newer dock no longer fail to load; unreadable settings are kept as config.json.unreadable

* Tue Dec 08 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-36
- Minimize / restore windows can be its own panel button, placed anywhere; the tray applet stays

* Mon Dec 07 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-35
- Move to Workspace for running apps; reveal only at the screen edge; no reserved space while auto-hiding; hover style and magnification spread options

* Tue Dec 01 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-34
- Window previews have a right-click menu: Move, Minimize or Restore, and Close
- Move lets the window follow the pointer with no button held, to carry it to another screen; a click drops it and Escape puts it back (needs tessel-wc 0.20.2-5)

* Mon Nov 30 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-33
- Network and Battery are always shown in the system tray by default
- The Battery applet is hidden while there is no battery to report

* Sun Nov 29 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-32
- Runs on tessel-wc, Tessel's own compositor (was labwc)

* Sat Nov 28 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-31
- The application menu lists the session actions with their titles and descriptions

* Fri Nov 27 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-30
- Session buttons (lock, log out, sleep, restart, power off) in the application menu's bottom corner
- Notifications can be a panel button of its own, after the clock

* Fri Nov 27 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-29
- The search flyout and other popups without a text cursor are blurred as soon as they open

* Fri Nov 27 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-28
- The search flyout is blurred as soon as it opens, keeps the same gap to the bar as the application menu and is styled like it

* Fri Nov 27 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-27
- Search works like the Windows 11 taskbar search: type in the box in the bar, results in a flyout above it with recent searches, filters, best match and a details card

* Fri Nov 27 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-26
- Search opens its own flyout that finds applications, settings and files; the button is the size of the Windows search box

* Fri Nov 27 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-25
- New Search panel group (off by default) and a choice of which of Home, Settings and Trash to show

* Fri Nov 27 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-24
- Workspaces are shown as dots, the current one as a wider pill; Workspace indicator (Dots or Names) chooses

* Fri Nov 27 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-23
- A stacked clock shows the weekday at the start of its date line instead of beside both lines

* Fri Nov 27 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-22
- New users start on the new Tessel layout: one bottom bar with the applications in the middle and the clock and weather at the end

* Fri Nov 27 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-21
- The More apps popup wraps tray applications after six per row, like the applets, and titles the applets System Applets

* Fri Nov 27 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-20
- The More apps popup also lists the applets and tray applications the panel already shows

* Fri Nov 27 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-19
- More apps opens a popup with the other applets and tray applications instead of widening the panel; a right click on it lists the tray's display options
- The session button's icon is the same size as the system tray's

* Thu Nov 26 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-18
- A new user's bar sits on the top screen edge as one solid bar; floating and islands are still options

* Thu Nov 26 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-17
- A floating dock or bar takes clicks and scrolls in the gap at the screen edge and in the corner: they go to the item beside the pointer instead of the desktop

* Sat Nov 21 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-16
- Keep Awake shows a coffee cup that stays the same size on and off

* Fri Nov 20 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-15
- A Printers item in the system tray: shown while printing or when a printer needs attention, opens the print queue
- The window preview's mute and close buttons are the same size, aligned and easier to see; an application without sound shows no speaker

* Fri Nov 20 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-14
- On a MacBook with a camera notch, a top bar shows its middle items (time/date, weather) after More apps and before the session buttons

* Thu Nov 19 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-13
- Keep running when the system bus drops the connection: the dock stopped, and could not restart, after another program used up the user's bus quota

* Thu Nov 19 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-12
- Open the application menu centred at the top or bottom of the screen instead of at the menu button
- Restart the dock after any exit that was not requested, and log what stopped it
- System tray: Keep Awake, Screen recording, Window Tiling and More apps are centred like the other icons

* Fri Nov 13 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-11
- Apply a chosen accent color and window background while Match wallpaper colors is off

* Thu Nov 12 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-10
- Keep Awake and Weather applets use themed icons instead of icon fonts
- Recommend the Font Awesome fonts for the last-resort glyphs of themes without an icon

* Thu Nov 12 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-9
- Bigger system tray icons, and a System tray icon size setting (Small, Medium, Large)
- A left click on Keep Awake switches it on or off; a right click opens its controls

* Wed Nov 11 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-8
- One system tray: the applets and the tray icons share a section. It opens
  with the More apps button and no longer expands on hover
- Saved settings with a separate system tray are carried over

* Wed Nov 11 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-7
- The panel's Media switch turns media on and off: when off, the panel does
  not follow media players at all. It is off by default
- New users start with Media off

* Wed Nov 11 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-6
- The application menu button shows the Nobara mark
- New users start on the Tessel layout
- A screen with no wallpaper chosen gives the bar the colors of the default wallpaper
- Window buttons are as far from the side of the window as from its top, also in title bars drawn by labwc
- Rounded corners are 8 px, as browsers' own windows have

* Tue Nov 10 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-5
- New option: split the bar into islands

* Tue Nov 10 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-4
- Show the dock on the primary display chosen in Displays

* Mon Nov 09 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-3
- New users' Win layout has no monitor-specific settings

* Mon Nov 09 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-2
- Require tessel-common by version, so it can update on its own
- New users start on the Win layout

* Sun Nov 08 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-1
- First package
