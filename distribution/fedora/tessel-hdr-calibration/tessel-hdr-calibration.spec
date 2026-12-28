# Tessel component "hdr-calibration". Built from one source tree per release: see
# distribution/fedora/README.md for how the sources are made.
%global debug_package %{nil}
%global tessel_libdir %{_prefix}/lib/tessel
%{!?tessel_cargo_target_dir:%global tessel_cargo_target_dir %{_builddir}/tessel-target}

# Sources come from GitHub: the commit this package is built from, and the
# vendored crates for that commit's Cargo.lock (see README.md, "Sources").
# build.sh overrides both to build the working tree.
%{!?commit:%global commit e6ee2f3223c42ef6c39f30aabff3a98510fe79a6}
%{!?vendorlock:%global vendorlock 5bc8d264974d}

Name:           tessel-hdr-calibration
Version:        0.1.0
Release:        11%{?dist}
Summary:        Tessel HDR calibration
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

Requires:       tessel-common >= %{version}
Requires:       tessel-wc >= 0.20.2-1
Requires:       lcms2

%description
Tessel HDR calibration. Part of the Tessel desktop.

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
cargo build --release --offline --locked -p tessel-hdr-calibration

%install
export CARGO_TARGET_DIR=%{tessel_cargo_target_dir}
install -d %{buildroot}%{tessel_libdir} %{buildroot}%{_bindir}
install -m755 "$CARGO_TARGET_DIR/release/tessel-hdr-calibration" %{buildroot}%{tessel_libdir}/tessel-hdr-calibration
# The test pattern client the window runs from beside itself ("Show pattern").
install -m755 "$CARGO_TARGET_DIR/release/hdr-pattern" %{buildroot}%{tessel_libdir}/hdr-pattern
ln -s ../lib/tessel/tessel-hdr-calibration %{buildroot}%{_bindir}/tessel-hdr-calibration
install -d %{buildroot}%{_datadir}/applications
sed -e 's|@LIBDIR@|%{tessel_libdir}|g' -e 's#^\(Exec\|TryExec\)=tessel-#\1=%{tessel_libdir}/tessel-#' data/applications/org.tessel.HDRCalibration.desktop > %{buildroot}%{_datadir}/applications/org.tessel.HDRCalibration.desktop
chmod 644 %{buildroot}%{_datadir}/applications/org.tessel.HDRCalibration.desktop

%files
%{tessel_libdir}/tessel-hdr-calibration
%{tessel_libdir}/hdr-pattern
%{_bindir}/tessel-hdr-calibration
%{_datadir}/applications/org.tessel.HDRCalibration.desktop

%changelog
* Mon Dec 28 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-11
- Keeps GTK 4's built-in theme when the system GTK theme is adw-gtk3, so Tessel's look does not change

* Mon Dec 28 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-10
- Saved calibrations follow the monitor when its connector name changes (#109)

* Tue Dec 15 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-9
- Plain instructions, advanced parts folded (#75)

* Mon Dec 14 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-8
- Pattern instructions are centred at the bottom, clear of the display identifier
- Descriptions name the square the patterns show, not a cross

* Wed Dec 09 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-7
- Explain why Import HDR correction is unavailable (it needs the Vulkan renderer)

* Wed Dec 09 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-6
- Install the hdr-pattern helper: "Show pattern" no longer fails with Errno 2

* Sun Nov 29 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-5
- Runs on tessel-wc, Tessel's own compositor (was labwc)

* Fri Nov 13 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-4
- Say that HDR needs the Vulkan renderer when the session is not using it

* Wed Nov 11 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-3
- Window buttons are as far from the side of the window as from its top
- Rounded corners are 8 px, as browsers' own windows have

* Mon Nov 09 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-2
- Require tessel-common by version, so it can update on its own

* Sun Nov 08 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-1
- First package
