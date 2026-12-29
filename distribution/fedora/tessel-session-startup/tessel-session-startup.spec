# Tessel component "session-startup". Built from one source tree per release: see
# distribution/fedora/README.md for how the sources are made.
%global debug_package %{nil}
%global tessel_libdir %{_prefix}/lib/tessel
%{!?tessel_cargo_target_dir:%global tessel_cargo_target_dir %{_builddir}/tessel-target}

# Sources come from GitHub: the commit this package is built from, and the
# vendored crates for that commit's Cargo.lock (see README.md, "Sources").
# build.sh overrides both to build the working tree.
%{!?commit:%global commit dde651a3b2d01a05a69afd8c389d4508dd94b519}
%{!?vendorlock:%global vendorlock 5bc8d264974d}

Name:           tessel-session-startup
Version:        0.1.0
Release:        28%{?dist}
Summary:        Tessel session: tessel-wc configuration, autostart and login entry
License:        GPL-3.0-or-later
URL:            https://github.com/GloriousEggroll/tessel-desktop
Source0:        %{url}/archive/%{commit}/tessel-desktop-%{commit}.tar.gz
Source1:        %{url}/releases/download/vendor-%{vendorlock}/tessel-desktop-vendor-%{vendorlock}.tar.xz

BuildRequires:  cargo
BuildRequires:  gcc
BuildRequires:  pkgconfig(gio-2.0)
BuildRequires:  pkgconfig(glib-2.0)
BuildRequires:  pkgconfig(gobject-2.0)
BuildRequires:  rust
BuildRequires:  systemd-rpm-macros

Requires:       tessel-common >= %{version}
Requires:       tessel-wc >= 0.20.2-1
# Releases from before tessel-wc read and write labwc's files: all move together.
Conflicts:      tessel-capture < 0.1.0-5
Conflicts:      tessel-capture-picker < 0.1.0-5
Conflicts:      tessel-audio < 0.1.0-7
Conflicts:      tessel-common < 0.1.0-30
Conflicts:      tessel-displays < 0.1.0-13
Conflicts:      tessel-dock < 0.1.0-32
Conflicts:      tessel-hdr-calibration < 0.1.0-5
Conflicts:      tessel-keyboard < 0.1.0-4
Conflicts:      tessel-login < 0.1.0-10
Conflicts:      tessel-prompt < 0.1.0-4
Conflicts:      tessel-session < 0.1.0-6
Conflicts:      tessel-settings < 0.1.0-40
Conflicts:      tessel-shell < 0.1.0-9
Conflicts:      tessel-tiling < 0.1.0-6
Conflicts:      tessel-wayland-helpers < 0.1.0-3
Requires:       xdg-desktop-portal
Requires:       xdg-desktop-portal-tessel >= 0.8.4-1
Requires:       ptyxis
Requires:       glib2
Requires:       systemd
# The session makes the user folders (Documents, Pictures, ...) at sign-in.
Requires:       xdg-user-dirs
# GTK 3 apps follow the light/dark style through adw-gtk3 / adw-gtk3-dark.
Requires:       adw-gtk3-theme
Recommends:     playerctl
Recommends:     brightnessctl
Recommends:     tessel-meta

%description
Tessel session: tessel-wc configuration, autostart and login entry. Part of the Tessel desktop.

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
cargo build --release --offline --locked -p tessel-session-startup

%install
export CARGO_TARGET_DIR=%{tessel_cargo_target_dir}
install -d %{buildroot}%{tessel_libdir} %{buildroot}%{_bindir}
install -m755 "$CARGO_TARGET_DIR/release/tessel-configure-session" %{buildroot}%{tessel_libdir}/tessel-configure-session
ln -s ../lib/tessel/tessel-configure-session %{buildroot}%{_bindir}/tessel-configure-session
install -m755 "$CARGO_TARGET_DIR/release/tessel-failed" %{buildroot}%{tessel_libdir}/tessel-failed
ln -s ../lib/tessel/tessel-failed %{buildroot}%{_bindir}/tessel-failed
install -m755 "$CARGO_TARGET_DIR/release/tessel-icon-theme" %{buildroot}%{tessel_libdir}/tessel-icon-theme
ln -s ../lib/tessel/tessel-icon-theme %{buildroot}%{_bindir}/tessel-icon-theme
install -m755 "$CARGO_TARGET_DIR/release/tessel-migrate" %{buildroot}%{tessel_libdir}/tessel-migrate
ln -s ../lib/tessel/tessel-migrate %{buildroot}%{_bindir}/tessel-migrate
install -m755 "$CARGO_TARGET_DIR/release/tessel-xdg-autostart" %{buildroot}%{tessel_libdir}/tessel-xdg-autostart
ln -s ../lib/tessel/tessel-xdg-autostart %{buildroot}%{_bindir}/tessel-xdg-autostart
install -d %{buildroot}%{_userunitdir}
sed 's|%h/.local/lib/tessel|%{tessel_libdir}|g' data/units/tessel-xdg-autostart.target > %{buildroot}%{_userunitdir}/tessel-xdg-autostart.target
chmod 644 %{buildroot}%{_userunitdir}/tessel-xdg-autostart.target
install -d %{buildroot}%{_userunitdir}
sed 's|%h/.local/lib/tessel|%{tessel_libdir}|g' data/units/tessel-failed@.service > %{buildroot}%{_userunitdir}/tessel-failed@.service
chmod 644 %{buildroot}%{_userunitdir}/tessel-failed@.service
for script in tessel-action tessel-shell-lock; do
    install -Dm755 data/bin/$script %{buildroot}%{tessel_libdir}/$script
    ln -s ../lib/tessel/$script %{buildroot}%{_bindir}/$script
done
install -Dm755 data/session/tessel-session-launch %{buildroot}%{tessel_libdir}/tessel-session-launch
echo '%{version}-%{release}' > %{buildroot}%{tessel_libdir}/session-version
sed 's|^Exec=tessel-wc$|Exec=%{tessel_libdir}/tessel-session-launch|' data/wayland-sessions/tessel.desktop > tessel.desktop
grep -q '^Exec=%{tessel_libdir}/tessel-session-launch$' tessel.desktop
install -Dm644 tessel.desktop %{buildroot}%{_datadir}/wayland-sessions/tessel.desktop
install -Dm644 packaging/defaults/usr/share/tessel/xdg/kded5rc %{buildroot}%{_datadir}/tessel/xdg/kded5rc
install -Dm644 packaging/defaults/etc/xdg/autostart/tessel-icon-theme.desktop %{buildroot}%{_sysconfdir}/xdg/autostart/tessel-icon-theme.desktop

%files
%{tessel_libdir}/tessel-configure-session
%{_bindir}/tessel-configure-session
%{tessel_libdir}/tessel-failed
%{_bindir}/tessel-failed
%{tessel_libdir}/tessel-icon-theme
%{_bindir}/tessel-icon-theme
%{tessel_libdir}/tessel-migrate
%{_bindir}/tessel-migrate
%{tessel_libdir}/tessel-xdg-autostart
%{_bindir}/tessel-xdg-autostart
%{_userunitdir}/tessel-xdg-autostart.target
%{_userunitdir}/tessel-failed@.service
%{tessel_libdir}/tessel-action
%{tessel_libdir}/tessel-shell-lock
%{_bindir}/tessel-action
%{_bindir}/tessel-shell-lock
%{tessel_libdir}/tessel-session-launch
%{tessel_libdir}/session-version
%{_datadir}/wayland-sessions/tessel.desktop
%dir %{_datadir}/tessel/xdg
%{_datadir}/tessel/xdg/kded5rc
%config(noreplace) %{_sysconfdir}/xdg/autostart/tessel-icon-theme.desktop

%changelog
* Tue Dec 29 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-28
- New default keys: Activities on Super+Shift+W, next/previous monitor on Super+Shift+Left/Right (while tiling is off), the snap layout editor on Super+Shift+T

* Mon Dec 28 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-27
- Fixes a leftover GTK 3 theme (such as Breeze from KDE) at login so GTK 3 apps follow the light/dark style; requires adw-gtk3-theme (#109)

* Tue Dec 15 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-26
- graphical-session.target ends at logout, so services it wants start at the next sign-in (#79)
- User folders are made at every sign-in in the session's language (#91)
- The installer's keyboard layout is found behind a default us (#90)

* Fri Dec 11 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-25
- Shift+Volume Up/Down keybindings for 1% steps (#72)

* Thu Dec 10 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-24
- Tessel's portal config wins over a portals.conf another desktop left in ~/.config (#61)

* Wed Dec 09 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-23
- Reinstalling keeps changed shortcuts and keybind attributes (#53)

* Wed Dec 09 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-22
- The autostart reads /etc/profile and ~/.profile so that a broken line no longer stops the desktop

* Wed Dec 09 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-21
- Sign-in starts graphical-session-pre.target before graphical-session.target (#43); apps of the last session can be reopened (#50)

* Mon Dec 07 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-20
- Qt apps follow the light/dark style (QT_QPA_PLATFORMTHEME=xdgdesktopportal in Tessel sessions)

* Mon Dec 07 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-19
- Creates the XDG user folders at sign-in; Super+M opens the window menu

* Sun Dec 06 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-18
- Removes the old Alt+left-drag window move binding so games get Alt+click; adds Super+E (file manager) and Super+I (Global Settings)

* Fri Dec 04 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-17
- A user whose tessel-wc environment sets no keyboard layout gets the system's (localed's X11 layout, variant and options) instead of us

* Sun Nov 29 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-16
- The session runs on tessel-wc, Tessel's own compositor, and xdg-desktop-portal-tessel instead of labwc and xdg-desktop-portal-wlr
- A user's labwc configuration is copied to ~/.config/tessel-wc once at login; labwc's own files are left alone
- XDG_CURRENT_DESKTOP is Tessel:wlroots

* Fri Nov 27 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-15
- A new user's clock shows the time above the date, as the Tessel layout does

* Tue Nov 24 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-14
- Services and applications started from the dock get XAUTHORITY (with labwc 0.20.2-32) and the login session's identity: XDG_SESSION_ID, XDG_SESSION_CLASS, XDG_SESSION_DESKTOP, XDG_SEAT, XDG_VTNR and DESKTOP_SESSION

* Thu Nov 19 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-13
- Start tessel-keyring at login, before the portal and applications, so it works with gnome-keyring installed too
- A desktop name left by another desktop (KDE, GNOME) no longer sends screenshots and screen sharing to that desktop's portal backend

* Wed Nov 18 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-12
- Touchpad gestures by default: three- and four-finger swipes left and right switch workspace, up opens the window overview, down shows the desktop; added at sign-in to a labwc configuration that has no touchpad section; needs labwc 0.20.2-31

* Sun Nov 15 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-11
- Opening a KDE app such as Dolphin no longer replaces the icon theme, cursor, font and window buttons with KDE's: the KDE settings service it starts no longer writes KDE's GTK settings in a Tessel session

* Thu Nov 12 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-10
- Turn Num Lock on at sign-in unless rc.xml already says otherwise

* Thu Nov 12 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-9
- Session setup keeps the weight and slant of a window title font chosen in Global Settings

* Thu Nov 12 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-8
- At login, KDE's default icon theme (Breeze) is replaced by the theme chosen in Global Settings, or by Papirus-Dark: Breeze lacks many of Tessel's icons

* Wed Nov 11 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-7
- For bug reports: the file ~/.config/tessel/compositor-debug makes the
  compositor log in detail to the journal from the next login

* Wed Nov 11 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-6
- New users get the Tessel layout's window gap and clock
- labwc rounds window corners at 8 px, as the rest of the desktop does

* Tue Nov 10 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-5
- Clear failed marks left by a crashed session before starting services (black screen with a pointer after a compositor crash)

* Mon Nov 09 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-4
- Restart a screen-share portal left over from another desktop at login

* Mon Nov 09 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-3
- New users start without window gaps, as the Win layout has

* Sun Nov 08 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-2
- A new user gets complete labwc configuration: Alt+Tab, Super, screenshots, dialogs, mouse, menu

* Sun Nov 08 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-1
- First package
