# Tessel component "settings". Built from one source tree per release: see
# distribution/fedora/README.md for how the sources are made.
%global debug_package %{nil}
%global tessel_libdir %{_prefix}/lib/tessel
%{!?tessel_cargo_target_dir:%global tessel_cargo_target_dir %{_builddir}/tessel-target}

# Sources come from GitHub: the commit this package is built from, and the
# vendored crates for that commit's Cargo.lock (see README.md, "Sources").
# build.sh overrides both to build the working tree.
%{!?commit:%global commit 413d5ff0f839b6405c05e398f1f31da473cf985a}
%{!?vendorlock:%global vendorlock 5bc8d264974d}

Name:           tessel-settings
Version:        0.1.0
Release:        77%{?dist}
Summary:        Tessel Global Settings and night light
License:        GPL-3.0-or-later
URL:            https://github.com/GloriousEggroll/tessel-desktop
Source0:        %{url}/archive/%{commit}/tessel-desktop-%{commit}.tar.gz
Source1:        %{url}/releases/download/vendor-%{vendorlock}/tessel-desktop-vendor-%{vendorlock}.tar.xz

BuildRequires:  cargo
BuildRequires:  cups-devel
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
BuildRequires:  pkgconfig(libpipewire-0.3)
BuildRequires:  pkgconfig(libudev)
BuildRequires:  pkgconfig(openssl)
BuildRequires:  pkgconfig(pango)
BuildRequires:  pkgconfig(wayland-client)
BuildRequires:  pkgconfig(wayland-scanner)
BuildRequires:  pkgconfig(xkbcommon)
BuildRequires:  rust
BuildRequires:  systemd-rpm-macros

Requires:       tessel-common >= %{version}
# Desktop Layout sends the desktop's desktop-icons request
Conflicts:      tessel-shell < 0.1.0-8
Conflicts:      tessel-tiling < 0.1.0-5
Requires:       tessel-wc >= 0.20.2-4
# The Remote control switch is read by the picker from this release on
Conflicts:      tessel-capture-picker < 0.1.0-4
Requires:       glib2
Requires:       libinput
Requires:       pciutils
Requires:       pipewire-utils
Requires:       wlr-randr
Requires:       wlsunset
Requires:       systemd
Requires:       NetworkManager-libnm
Requires:       gstreamer1
Requires:       gstreamer1-plugins-base
Requires:       gstreamer1-plugins-good
Requires:       lcms2
Requires:       libxkbcommon
Requires:       pipewire-gstreamer
Requires:       vulkan-loader
Requires:       wireplumber-libs
# Manage Fonts: fc-list, fc-query and fc-cache; bsdtar unpacks font archives.
Requires:       fontconfig
Requires:       bsdtar
Recommends:     flatpak
Recommends:     brightnessctl
Recommends:     playerctl
Recommends:     pulseaudio-utils

%description
Tessel Global Settings and night light. Part of the Tessel desktop.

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
cargo build --release --offline --locked -p tessel-settings

%install
export CARGO_TARGET_DIR=%{tessel_cargo_target_dir}
install -d %{buildroot}%{tessel_libdir} %{buildroot}%{_bindir}
install -m755 "$CARGO_TARGET_DIR/release/tessel-night-light" %{buildroot}%{tessel_libdir}/tessel-night-light
ln -s ../lib/tessel/tessel-night-light %{buildroot}%{_bindir}/tessel-night-light
install -m755 "$CARGO_TARGET_DIR/release/tessel-global-shortcuts" %{buildroot}%{tessel_libdir}/tessel-global-shortcuts
ln -s ../lib/tessel/tessel-global-shortcuts %{buildroot}%{_bindir}/tessel-global-shortcuts
install -m755 "$CARGO_TARGET_DIR/release/tessel-settings" %{buildroot}%{tessel_libdir}/tessel-settings
ln -s ../lib/tessel/tessel-settings %{buildroot}%{_bindir}/tessel-settings
install -d %{buildroot}%{_userunitdir}
sed 's|%h/.local/lib/tessel|%{tessel_libdir}|g' data/units/tessel-night-light.service > %{buildroot}%{_userunitdir}/tessel-night-light.service
chmod 644 %{buildroot}%{_userunitdir}/tessel-night-light.service
install -d %{buildroot}%{_datadir}/applications
sed -e 's|@LIBDIR@|%{tessel_libdir}|g' -e 's#^\(Exec\|TryExec\)=tessel-#\1=%{tessel_libdir}/tessel-#' data/applications/org.tessel.GlobalSettings.desktop > %{buildroot}%{_datadir}/applications/org.tessel.GlobalSettings.desktop
chmod 644 %{buildroot}%{_datadir}/applications/org.tessel.GlobalSettings.desktop
sed -e 's|@LIBDIR@|%{tessel_libdir}|g' -e 's#^\(Exec\|TryExec\)=tessel-#\1=%{tessel_libdir}/tessel-#' data/applications/org.tessel.DefaultApps.desktop > %{buildroot}%{_datadir}/applications/org.tessel.DefaultApps.desktop
chmod 644 %{buildroot}%{_datadir}/applications/org.tessel.DefaultApps.desktop

%files
%{tessel_libdir}/tessel-global-shortcuts
%{_bindir}/tessel-global-shortcuts
%{tessel_libdir}/tessel-night-light
%{_bindir}/tessel-night-light
%{tessel_libdir}/tessel-settings
%{_bindir}/tessel-settings
%{_userunitdir}/tessel-night-light.service
%{_datadir}/applications/org.tessel.GlobalSettings.desktop
%{_datadir}/applications/org.tessel.DefaultApps.desktop

%changelog
* Thu Dec 31 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-77
- Lock Screen: Unlock without a password switch

* Thu Dec 31 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-76
- Login Screen: automatic sign-in can unlock your keyring too (enter your password once)

* Thu Dec 31 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-75
- Back and Forward buttons, including back to search results; Login Screen: Sign in automatically

* Thu Dec 31 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-74
- Search entry for Add Desktop Shortcut

* Wed Dec 30 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-73
- Search entry for moving apps to the new default audio device

* Tue Dec 29 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-72
- Notification and device sounds in Notifications settings and search (#99)

* Tue Dec 29 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-71
- Screenshots: Play a sound when a screenshot is taken

* Tue Dec 29 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-70
- Info buttons explain features and list their current shortcuts
- Custom snap layouts with an on-screen editor (Super+Shift+T), and a window gap
- Extra mouse buttons, find the pointer, next/previous monitor shortcuts
- Window switcher: Alt+Tab previews, Activities on Super+Shift+W

* Mon Dec 28 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-69
- Keyboard: new Caps Lock behavior and Ctrl position options, e.g. swap Esc and Caps Lock (#110)
- GTK 3 apps such as Lutris follow the light/dark style: Light/Dark sets adw-gtk3 / adw-gtk3-dark unless you picked another installed GTK theme (#109)
- Keeps GTK 4's built-in theme when the system GTK theme is adw-gtk3, so Tessel's look does not change

* Sat Dec 19 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-68
- Window to approve or change the keys an application asks for, and Keyboard Shortcuts > Application shortcuts

* Thu Dec 17 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-67
- Dock/Panel: Application menu position; GNOME (Ubuntu), KDE and Mac layouts open the menu at its button (#101)

* Tue Dec 15 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-66
- Fix the build on i386

* Tue Dec 15 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-65
- Desktop Behavior: Windows, with title bar buttons, middle click and focus stealing prevention (#75)
- Keyboard: third-level key and Esperanto letters (#75)
- Dock/Panel: Application menu style and middle click (#75)

* Tue Dec 15 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-64
- Theme & Wallpaper: Slideshow (#96)
- Displays: Mirror another display (#85)
- Keyboard Shortcuts: monitor above and below (#82), Left Super for the application menu (#87)

* Tue Dec 15 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-63
- Default Apps shows the terminal that opens when none was chosen (#87)
- Network: disconnect errors no longer outlive the interface (#77)

* Fri Dec 11 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-62
- Network page: its dialogs close again after reopening (#74)

* Fri Dec 11 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-61
- Day & Night page: wallpaper and style by sunrise and sunset (#71)
- Layout: the layout in use can be applied again
- Dodge windows search entry; Shift volume shortcuts (#72)

* Thu Dec 10 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-60
- Default wallpaper from the distribution's list (Nobara Hexfield), Slate as fallback

* Thu Dec 10 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-59
- Desktop Layout: Desktop icon size

* Thu Dec 10 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-58
- Displays: Adaptive Sync defaults to Off, as in KDE

* Wed Dec 09 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-57
- Mouse polling rate starts ratbagd/OpenRazer when needed instead of waiting for Piper (#55)
- Searchable Volume key step entry (#60)

* Wed Dec 09 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-56
- Bar height, icon sizing and Show Trash on the desktop settings, searchable

* Wed Dec 09 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-55
- Keyboard Shortcuts: move-window-to-monitor shortcuts and Add Shortcut action

* Wed Dec 09 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-54
- Every keyboard shortcut, tiling ones included, can be changed to any key, and the old key stops working (#53)

* Wed Dec 09 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-53
- Theme packs keep the dock placement shown on screen; Dock & Panel follows changes made elsewhere (#47)

* Wed Dec 09 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-52
- Workspace rules (#41), display border resistance (#49), last-session apps (#50), Keyboard Shortcuts search fix (#48), Displays 2D arrangements (#44)

* Tue Dec 08 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-51
- Applying a desktop layout records it, so Dock Settings > Reset layout returns to it

* Tue Dec 08 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-50
- Applying a layout before the dock has run keeps App Center and the browser pinned

* Tue Dec 08 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-49
- Win, KDE and Tessel layouts put the Minimize / restore windows button at the end of the bar instead of in the tray

* Tue Dec 08 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-48
- Visible groups and search list the Minimize / restore windows button

* Mon Dec 07 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-47
- Manage Fonts: add fonts from files, folders or archives and remove your own; theme packs to save, export, import and apply a look

* Mon Dec 07 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-46
- Rename the device in System Information; X11 apps scale themselves switch in Displays; supported wallpaper formats listed; night light no longer starts outside Tessel

* Sun Dec 06 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-45
- Window dragging defaults to Super; Shortcuts can add shortcuts that start programs; Login Screen can use your display layout and primary display

* Fri Dec 04 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-44
- Keyboard: layout changes also set the system layout, which the login screen and new users use

* Tue Dec 01 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-43
- New section Startup Apps: see the applications that start when you sign in, turn them on or off, add an application or a command, edit and remove your own

* Tue Dec 01 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-42
- Displays: a Present timing switch. It turns tessel-wc's frame timing protocols (fifo-v1, commit-timing-v1) off or on for programs started afterwards; they are on by default and need tessel-wc 0.20.2-4

* Mon Nov 30 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-41
- Every desktop layout always shows Network and Battery in the system tray

* Sun Nov 29 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-40
- Runs on tessel-wc, Tessel's own compositor (was labwc)

* Sun Nov 29 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-39
- Desktop layouts show or hide the desktop icons: shown in Tessel, Win, Mac and KDE, hidden in the GNOME layouts

* Fri Nov 27 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-38
- The Win layout shows Notifications in place of the session button
- Settings for the application menu's session buttons and the Notifications button

* Fri Nov 27 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-37
- --find lists matching settings for the panel search and --section with --key opens a page at a setting

* Fri Nov 27 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-36
- Win layout: Search after the menu button, Home as the first pinned application, no Settings or Trash buttons

* Fri Nov 27 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-35
- Dock/Panel gains Workspace indicator: Dots or Names

* Fri Nov 27 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-34
- The Tessel layout is one bottom bar as tall as the Win layout: session button and workspaces, applications in the middle, then the system tray, stacked clock and weather

* Thu Nov 26 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-33
- The Tessel desktop layout is one solid bar attached to the top edge, no longer floating islands

* Sat Nov 21 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-32
- The Keep Awake section uses the coffee cup icon

* Fri Nov 20 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-31
- A Printers section: add and manage printers, the print queue, and the printer icon and notification settings

* Thu Nov 19 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-30
- Keep running when the system bus drops the connection
- Dock/Panel > Appearance: Avoid the camera notch (Automatic, Always, Never)

* Wed Nov 18 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-29
- Mouse & Touchpad: Touchpad defaults gets a Swipe & pinch gestures card to choose what three- and four-finger swipes and four-finger pinches do; needs labwc 0.20.2-31
- Mouse & Touchpad: choose whether Super, Alt or both drag windows

* Mon Nov 16 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-28
- Connect to Wi-Fi: the Connect and Cancel buttons work again, so a network that needs a password can be joined from the form

* Fri Nov 13 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-27
- Screenshots: add Remote control, a switch to allow remote control without
  asking and the screen to hand out

* Fri Nov 13 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-26
- Desktop Behavior: Window positions saves where an app's window is, so the app opens there next time; needs labwc 0.20.2-29

* Fri Nov 13 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-25
- Theme & Wallpaper: choose an accent color and a window background by hand

* Fri Nov 13 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-24
- Displays: the HDR switch cannot be turned on, and says why, when the session is not on the Vulkan renderer

* Thu Nov 12 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-23
- Keyboard Shortcuts: reset one shortcut or all of them to the shipped keys; the default key is shown

* Thu Nov 12 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-22
- Keyboard: turn on Num Lock at sign-in (on by default)
- Default Apps: own launcher entry, Document viewer and Archive manager, terminal choice applies at once

* Thu Nov 12 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-21
- Fix Settings freezing on the Battery page with Breeze-based icon themes

* Thu Nov 12 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-20
- Displays: saved settings follow a monitor when its connector name changes

* Thu Nov 12 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-19
- Theme: pointer theme with a preview, and the cursor size
- Theme: interface, document, monospace and window title fonts

* Thu Nov 12 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-18
- Desktop Behavior: snap layouts per screen (columns and rows with editable sizes); needs labwc 0.20.2-27
- Notifications: Notification size
- Keyboard shortcuts: typing a shortcut in the Change Shortcut dialog works, Enter saves
- Displays: the brightness and contrast sliders no longer jump back while they are dragged

* Thu Nov 12 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-17
- Dock: System tray icon size

* Thu Nov 12 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-16
- The icon theme chosen in Global Settings is recorded, so it survives a Plasma login

* Thu Nov 12 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-15
- Displays: Adaptive Sync is Automatic, Always or Off per screen

* Wed Nov 11 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-14
- Dock/Panel: one System tray switch replaces System tray and Applets
- Layouts use the single system tray

* Wed Nov 11 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-13
- Dock/Panel: the Media switch says what it does; search finds it under Media
- Win and Mac layouts start with one workspace and no workspace indicator
- Media is off in every layout

* Wed Nov 11 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-12
- Theme & Wallpaper and Login Screen: the picker lists wallpapers in
  subfolders, such as the ones packages install below /usr/share/wallpapers
- A picture that comes in several sizes, or as a KDE wallpaper package, is
  offered once, in the size that fits the screen

* Wed Nov 11 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-11
- Layout previews show the Nobara mark on the menu button
- Theme & Wallpaper shows the default wallpaper for a screen with none chosen
- Desktop Layout shows Tessel as the layout a new user is on
- Window buttons are as far from the side of the window as from its top
- Rounded corners are 8 px, as browsers' own windows have

* Tue Nov 10 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-10
- Layouts: add Tessel, the desktop's own layout (one top bar in islands)

* Tue Nov 10 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-9
- Layouts: the Ubuntu-style GNOME layout is now GNOME (Ubuntu); add a stock GNOME layout

* Tue Nov 10 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-8
- Date & Time page: the current time shows every second and is easier to read

* Mon Nov 09 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-7
- Displays page: keep a turned display's turned size in the layout preview

* Mon Nov 09 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-6
- The GNOME, KDE and Mac layouts have no monitor-specific settings

* Mon Nov 09 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-5
- The Win layout has no monitor-specific settings

* Mon Nov 09 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-4
- New users start on the Win layout

* Sun Nov 08 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-3
- Displays: Apply asks for 10 seconds whether to keep display settings, and reverts them otherwise

* Sun Nov 08 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-2
- Rebuild with the 32-bit fixes in tessel-capture and tessel-shell

* Sun Nov 08 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-1
- First package
