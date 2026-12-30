# Tessel component "brightness". Built from one source tree per release: see
# distribution/fedora/README.md for how the sources are made.
%global debug_package %{nil}
%global tessel_libdir %{_prefix}/lib/tessel
%{!?tessel_cargo_target_dir:%global tessel_cargo_target_dir %{_builddir}/tessel-target}

# Sources come from GitHub: the commit this package is built from, and the
# vendored crates for that commit's Cargo.lock (see README.md, "Sources").
# build.sh overrides both to build the working tree.
%{!?commit:%global commit fd166a18b4c895149def31c0d4c20ea5cc5bd3a1}
%{!?vendorlock:%global vendorlock 5bc8d264974d}

Name:           tessel-brightness
Version:        0.1.0
Release:        12%{?dist}
Summary:        Tessel monitor brightness and automatic dimming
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
Requires:       swayidle
Requires:       wlopm
Requires:       wlr-randr
Recommends:     ddcutil

%description
Tessel monitor brightness and automatic dimming. Part of the Tessel desktop.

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
cargo build --release --offline --locked -p tessel-brightness

%install
export CARGO_TARGET_DIR=%{tessel_cargo_target_dir}
install -d %{buildroot}%{tessel_libdir} %{buildroot}%{_bindir}
install -m755 "$CARGO_TARGET_DIR/release/tessel-brightness" %{buildroot}%{tessel_libdir}/tessel-brightness
ln -s ../lib/tessel/tessel-brightness %{buildroot}%{_bindir}/tessel-brightness
install -m755 "$CARGO_TARGET_DIR/release/tessel-brightness-status" %{buildroot}%{tessel_libdir}/tessel-brightness-status
ln -s ../lib/tessel/tessel-brightness-status %{buildroot}%{_bindir}/tessel-brightness-status
install -d %{buildroot}%{_userunitdir}
sed 's|%h/.local/lib/tessel|%{tessel_libdir}|g' data/units/tessel-brightness.service > %{buildroot}%{_userunitdir}/tessel-brightness.service
chmod 644 %{buildroot}%{_userunitdir}/tessel-brightness.service
install -d %{buildroot}%{_datadir}/applications
sed -e 's|@LIBDIR@|%{tessel_libdir}|g' -e 's#^\(Exec\|TryExec\)=tessel-#\1=%{tessel_libdir}/tessel-#' data/applications/org.tessel.BrightnessManager.desktop > %{buildroot}%{_datadir}/applications/org.tessel.BrightnessManager.desktop
chmod 644 %{buildroot}%{_datadir}/applications/org.tessel.BrightnessManager.desktop

%files
%{tessel_libdir}/tessel-brightness
%{_bindir}/tessel-brightness
%{tessel_libdir}/tessel-brightness-status
%{_bindir}/tessel-brightness-status
%{_userunitdir}/tessel-brightness.service
%{_datadir}/applications/org.tessel.BrightnessManager.desktop

%changelog
* Wed Dec 30 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-12
- Log brightness key steps that never pause (#128)

* Wed Dec 30 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-11
- A dock click while the service is down starts the service instead of a second copy

* Tue Dec 29 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-10
- Log every popup show, hide and focus change (#128)

* Mon Dec 28 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-9
- Keeps GTK 4's built-in theme when the system GTK theme is adw-gtk3, so Tessel's look does not change

* Mon Dec 28 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-8
- Popups no longer leave invisible click-away layers on screen when they are hidden or fail to show, which could block the Super key and other shortcuts (#128)

* Fri Dec 18 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-7
- The display popup is titled Brightness & Contrast and no longer shows scaling (set in Global Settings > Displays)
- Its settings button opens Global Settings > Displays instead of the removed display manager

* Sun Nov 29 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-6
- Runs on tessel-wc, Tessel's own compositor (was labwc)

* Thu Nov 19 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-5
- Keep running when the system bus drops the connection

* Thu Nov 12 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-4
- The brightness and contrast sliders no longer jump back or stall while they are dragged
- Only the newest slider value waits for the monitor, so a drag does not queue every step

* Wed Nov 11 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-3
- Window buttons are as far from the side of the window as from its top
- Rounded corners are 8 px, as browsers' own windows have

* Mon Nov 09 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-2
- Require tessel-common by version, so it can update on its own

* Sun Nov 08 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-1
- First package
