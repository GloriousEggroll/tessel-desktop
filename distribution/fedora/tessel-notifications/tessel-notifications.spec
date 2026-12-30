# Tessel component "notifications". Built from one source tree per release: see
# distribution/fedora/README.md for how the sources are made.
%global debug_package %{nil}
%global tessel_libdir %{_prefix}/lib/tessel
%{!?tessel_cargo_target_dir:%global tessel_cargo_target_dir %{_builddir}/tessel-target}

# Sources come from GitHub: the commit this package is built from, and the
# vendored crates for that commit's Cargo.lock (see README.md, "Sources").
# build.sh overrides both to build the working tree.
%{!?commit:%global commit b44f93de8671c7355e04ab4a1790800a0ef647f2}
%{!?vendorlock:%global vendorlock 5bc8d264974d}

Name:           tessel-notifications
Version:        0.1.0
Release:        10%{?dist}
Summary:        Tessel notifications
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
Requires:       libnotify
Requires:       tessel-wayland-helpers
# Notification and device sounds (#99): pw-play and the event sounds.
Requires:       pipewire-utils
Requires:       sound-theme-freedesktop

%description
Tessel notifications. Part of the Tessel desktop.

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
cargo build --release --offline --locked -p tessel-notifications

%install
export CARGO_TARGET_DIR=%{tessel_cargo_target_dir}
install -d %{buildroot}%{tessel_libdir} %{buildroot}%{_bindir}
install -m755 "$CARGO_TARGET_DIR/release/tessel-notifications" %{buildroot}%{tessel_libdir}/tessel-notifications
ln -s ../lib/tessel/tessel-notifications %{buildroot}%{_bindir}/tessel-notifications
install -m755 "$CARGO_TARGET_DIR/release/tessel-notifications-status" %{buildroot}%{tessel_libdir}/tessel-notifications-status
ln -s ../lib/tessel/tessel-notifications-status %{buildroot}%{_bindir}/tessel-notifications-status
install -d %{buildroot}%{_userunitdir}
sed 's|%h/.local/lib/tessel|%{tessel_libdir}|g' data/units/tessel-notifications.service > %{buildroot}%{_userunitdir}/tessel-notifications.service
chmod 644 %{buildroot}%{_userunitdir}/tessel-notifications.service
install -d %{buildroot}%{_datadir}/applications
sed -e 's|@LIBDIR@|%{tessel_libdir}|g' -e 's#^\(Exec\|TryExec\)=tessel-#\1=%{tessel_libdir}/tessel-#' data/applications/org.tessel.Notifications.desktop > %{buildroot}%{_datadir}/applications/org.tessel.Notifications.desktop
chmod 644 %{buildroot}%{_datadir}/applications/org.tessel.Notifications.desktop

%files
%{tessel_libdir}/tessel-notifications
%{_bindir}/tessel-notifications
%{tessel_libdir}/tessel-notifications-status
%{_bindir}/tessel-notifications-status
%{_userunitdir}/tessel-notifications.service
%{_datadir}/applications/org.tessel.Notifications.desktop

%changelog
* Tue Dec 29 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-10
- Sounds for every notification type, chosen in Global Settings (theme sound, another theme sound, own file or none), and device connected/disconnected sounds for USB and Bluetooth devices (#99)

* Mon Dec 28 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-9
- Keeps GTK 4's built-in theme when the system GTK theme is adw-gtk3, so Tessel's look does not change

* Mon Dec 28 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-8
- Popups no longer leave invisible click-away layers on screen when they are hidden or fail to show, which could block the Super key and other shortcuts (#128)

* Wed Dec 09 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-7
- Show the app's desktop-file name instead of a raw application id (#58)

* Tue Dec 08 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-6
- Popups sit above the Notifications applet and move when the dock layout or edge changes

* Sun Nov 29 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-5
- Runs on tessel-wc, Tessel's own compositor (was labwc)

* Thu Nov 12 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-4
- Avatars and small or square images are shown as a thumbnail beside the text, and pictures are bounded in height, so popups are no longer oversized
- New setting: Notification size (Small, Medium, Large)

* Wed Nov 11 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-3
- Window buttons are as far from the side of the window as from its top
- Rounded corners are 8 px, as browsers' own windows have

* Mon Nov 09 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-2
- Require tessel-common by version, so it can update on its own

* Sun Nov 08 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-1
- First package
