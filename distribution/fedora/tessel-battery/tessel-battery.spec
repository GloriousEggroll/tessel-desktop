# Tessel component "battery". Built from one source tree per release: see
# distribution/fedora/README.md for how the sources are made.
%global debug_package %{nil}
%global tessel_libdir %{_prefix}/lib/tessel
%{!?tessel_cargo_target_dir:%global tessel_cargo_target_dir %{_builddir}/tessel-target}

# Sources come from GitHub: the commit this package is built from, and the
# vendored crates for that commit's Cargo.lock (see README.md, "Sources").
# build.sh overrides both to build the working tree.
%{!?commit:%global commit 4958c145e7d104c873f296071ad526f2ef570817}
%{!?vendorlock:%global vendorlock 5bc8d264974d}

Name:           tessel-battery
Version:        0.1.0
Release:        8%{?dist}
Summary:        Tessel battery status and charging controls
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
Requires:       upower
Recommends:     tessel-bluetooth

%description
Tessel battery status and charging controls. Part of the Tessel desktop.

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
cargo build --release --offline --locked -p tessel-battery

%install
export CARGO_TARGET_DIR=%{tessel_cargo_target_dir}
install -d %{buildroot}%{tessel_libdir} %{buildroot}%{_bindir}
install -m755 "$CARGO_TARGET_DIR/release/tessel-battery" %{buildroot}%{tessel_libdir}/tessel-battery
ln -s ../lib/tessel/tessel-battery %{buildroot}%{_bindir}/tessel-battery
install -m755 "$CARGO_TARGET_DIR/release/tessel-battery-status" %{buildroot}%{tessel_libdir}/tessel-battery-status
ln -s ../lib/tessel/tessel-battery-status %{buildroot}%{_bindir}/tessel-battery-status
install -d %{buildroot}%{_userunitdir}
sed 's|%h/.local/lib/tessel|%{tessel_libdir}|g' data/units/tessel-battery.service > %{buildroot}%{_userunitdir}/tessel-battery.service
chmod 644 %{buildroot}%{_userunitdir}/tessel-battery.service
install -d %{buildroot}%{_datadir}/applications
sed -e 's|@LIBDIR@|%{tessel_libdir}|g' -e 's#^\(Exec\|TryExec\)=tessel-#\1=%{tessel_libdir}/tessel-#' data/applications/org.tessel.BatteryManager.desktop > %{buildroot}%{_datadir}/applications/org.tessel.BatteryManager.desktop
chmod 644 %{buildroot}%{_datadir}/applications/org.tessel.BatteryManager.desktop

%files
%{tessel_libdir}/tessel-battery
%{_bindir}/tessel-battery
%{tessel_libdir}/tessel-battery-status
%{_bindir}/tessel-battery-status
%{_userunitdir}/tessel-battery.service
%{_datadir}/applications/org.tessel.BatteryManager.desktop

%changelog
* Wed Dec 30 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-8
- A dock click while the service is down starts the service instead of a second copy

* Mon Dec 28 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-7
- Keeps GTK 4's built-in theme when the system GTK theme is adw-gtk3, so Tessel's look does not change

* Mon Dec 28 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-6
- Popups no longer leave invisible click-away layers on screen when they are hidden or fail to show, which could block the Super key and other shortcuts (#128)

* Mon Nov 30 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-5
- The tray status says when there is no battery at all (the computer's own or a device's), so the panel can hide the applet

* Sun Nov 29 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-4
- Runs on tessel-wc, Tessel's own compositor (was labwc)

* Wed Nov 11 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-3
- Window buttons are as far from the side of the window as from its top
- Rounded corners are 8 px, as browsers' own windows have

* Mon Nov 09 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-2
- Require tessel-common by version, so it can update on its own

* Sun Nov 08 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-1
- First package
