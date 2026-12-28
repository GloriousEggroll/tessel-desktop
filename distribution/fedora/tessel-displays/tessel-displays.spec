# Tessel component "displays". Built from one source tree per release: see
# distribution/fedora/README.md for how the sources are made.
%global debug_package %{nil}
%global tessel_libdir %{_prefix}/lib/tessel
%{!?tessel_cargo_target_dir:%global tessel_cargo_target_dir %{_builddir}/tessel-target}

# Sources come from GitHub: the commit this package is built from, and the
# vendored crates for that commit's Cargo.lock (see README.md, "Sources").
# build.sh overrides both to build the working tree.
%{!?commit:%global commit e6ee2f3223c42ef6c39f30aabff3a98510fe79a6}
%{!?vendorlock:%global vendorlock 5bc8d264974d}

Name:           tessel-displays
Version:        0.1.0
Release:        22%{?dist}
Summary:        Tessel display settings and layout daemon
License:        GPL-3.0-or-later
URL:            https://github.com/GloriousEggroll/tessel-desktop
Source0:        %{url}/archive/%{commit}/tessel-desktop-%{commit}.tar.gz
Source1:        %{url}/releases/download/vendor-%{vendorlock}/tessel-desktop-vendor-%{vendorlock}.tar.xz

BuildRequires:  cargo
BuildRequires:  gcc
BuildRequires:  pkgconfig(cairo)
BuildRequires:  pkgconfig(gdk-pixbuf-2.0)
BuildRequires:  pkgconfig(gio-2.0)
BuildRequires:  pkgconfig(glib-2.0)
BuildRequires:  pkgconfig(gobject-2.0)
BuildRequires:  pkgconfig(graphene-gobject-1.0)
BuildRequires:  pkgconfig(gtk4)
BuildRequires:  pkgconfig(gtk4-layer-shell-0)
BuildRequires:  pkgconfig(gtk4-wayland)
BuildRequires:  pkgconfig(pango)
BuildRequires:  pkgconfig(wayland-client)
BuildRequires:  rust
BuildRequires:  systemd-rpm-macros

Requires:       tessel-common >= %{version}
# Per-screen adaptive sync modes in rc.xml
Requires:       tessel-wc >= 0.20.2-1
Requires:       wlr-randr
Requires:       libnotify
Requires:       lcms2
Recommends:     tessel-hdr-calibration

%description
Tessel display settings and the daemon that applies them. Part of the Tessel desktop.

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
cargo build --release --offline --locked -p tessel-displays

%install
export CARGO_TARGET_DIR=%{tessel_cargo_target_dir}
install -d %{buildroot}%{tessel_libdir} %{buildroot}%{_bindir}
install -m755 "$CARGO_TARGET_DIR/release/tessel-displays" %{buildroot}%{tessel_libdir}/tessel-displays
ln -s ../lib/tessel/tessel-displays %{buildroot}%{_bindir}/tessel-displays
install -d %{buildroot}%{_userunitdir}
sed 's|%h/.local/lib/tessel|%{tessel_libdir}|g' data/units/tessel-displays.service > %{buildroot}%{_userunitdir}/tessel-displays.service
chmod 644 %{buildroot}%{_userunitdir}/tessel-displays.service
install -d %{buildroot}%{_datadir}/applications
sed -e 's|@LIBDIR@|%{tessel_libdir}|g' -e 's#^\(Exec\|TryExec\)=tessel-#\1=%{tessel_libdir}/tessel-#' data/applications/org.tessel.Displays.desktop > %{buildroot}%{_datadir}/applications/org.tessel.Displays.desktop
chmod 644 %{buildroot}%{_datadir}/applications/org.tessel.Displays.desktop
install -Dm644 packaging/defaults/etc/tessel/displays/cfg.yaml %{buildroot}%{_sysconfdir}/tessel/displays/cfg.yaml

%files
%dir %{_sysconfdir}/tessel/displays
%config(noreplace) %{_sysconfdir}/tessel/displays/cfg.yaml
%{_userunitdir}/tessel-displays.service
%{tessel_libdir}/tessel-displays
%{_bindir}/tessel-displays
%{_datadir}/applications/org.tessel.Displays.desktop

%changelog
* Mon Dec 28 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-22
- Keeps GTK 4's built-in theme when the system GTK theme is adw-gtk3, so Tessel's look does not change

* Mon Dec 28 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-21
- Per-display settings and the XWayland primary output follow the monitor when its connector name changes, and the primary is restored when the monitor is plugged in later (#109)

* Tue Dec 15 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-20
- Mirror another display (#85)
- Displays without a saved resolution use the one they prefer at its highest refresh rate (#87)

* Tue Dec 15 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-19
- One screen stays on when the saved settings would turn off all of them (#89)

* Thu Dec 10 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-18
- Adaptive Sync defaults to Off, as in KDE; Automatic is saved in VRR_AUTO

* Wed Dec 09 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-17
- Screens without a saved mode run at their largest resolution and highest refresh rate, not the 60 Hz preferred mode; Apply saves a mode only when it is not that one

* Wed Dec 09 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-16
- Arrangements with more than one row are kept (#44)

* Mon Dec 07 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-15
- A turned-off laptop panel stays off after reboot; the Displays window keeps its size

* Sun Dec 06 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-14
- New --login-screen mode applies a saved layout at the login screen without writing anything

* Sun Nov 29 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-13
- Runs on tessel-wc, Tessel's own compositor (was labwc)

* Thu Nov 19 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-12
- Keep running when the system bus drops the connection

* Fri Nov 13 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-11
- The HDR switch cannot be turned on, and says why, when the session is not on the Vulkan renderer
- Requires labwc 0.20.2-28, which tries the Vulkan renderer first so HDR works without setting WLR_RENDERER

* Thu Nov 12 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-10
- Saved display settings follow a monitor when its connector name changes (two graphics cards, or another port)

* Thu Nov 12 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-9
- The brightness and contrast sliders no longer jump back while they are dragged

* Thu Nov 12 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-8
- Adaptive Sync is Automatic (only while an app is fullscreen), Always or Off per screen; Automatic is the default
- A screen where Adaptive Sync is not available says so instead of failing

* Wed Nov 11 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-7
- Window buttons are as far from the side of the window as from its top
- Rounded corners are 8 px, as browsers' own windows have

* Mon Nov 09 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-6
- Keep a turned display's turned size in the layout preview, also after Apply

* Mon Nov 09 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-5
- Ship Tessel's own display defaults instead of relying on way-displays' file

* Mon Nov 09 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-4
- Automatic scale suits the screen size instead of making laptop panels far too large

* Sun Nov 08 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-3
- Apply asks for 10 seconds whether to keep display settings, and reverts them otherwise

* Sun Nov 08 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-2
- Saving in Global Settings no longer turns off a laptop's internal screen

* Sun Nov 08 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-1
- First package
