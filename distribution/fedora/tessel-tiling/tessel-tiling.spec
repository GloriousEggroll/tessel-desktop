# Tessel component "tiling". Built from one source tree per release: see
# distribution/fedora/README.md for how the sources are made.
%global debug_package %{nil}
%global tessel_libdir %{_prefix}/lib/tessel
%{!?tessel_cargo_target_dir:%global tessel_cargo_target_dir %{_builddir}/tessel-target}

# Sources come from GitHub: the commit this package is built from, and the
# vendored crates for that commit's Cargo.lock (see README.md, "Sources").
# build.sh overrides both to build the working tree.
%{!?commit:%global commit dde651a3b2d01a05a69afd8c389d4508dd94b519}
%{!?vendorlock:%global vendorlock 5bc8d264974d}

Name:           tessel-tiling
Version:        0.1.0
Release:        10%{?dist}
Summary:        Tessel window tiling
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

%description
Tessel window tiling. Part of the Tessel desktop.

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
cargo build --release --offline --locked -p tessel-tiling

%install
export CARGO_TARGET_DIR=%{tessel_cargo_target_dir}
install -d %{buildroot}%{tessel_libdir} %{buildroot}%{_bindir}
install -m755 "$CARGO_TARGET_DIR/release/tessel-tiling" %{buildroot}%{tessel_libdir}/tessel-tiling
ln -s ../lib/tessel/tessel-tiling %{buildroot}%{_bindir}/tessel-tiling
install -m755 "$CARGO_TARGET_DIR/release/tessel-tiling-status" %{buildroot}%{tessel_libdir}/tessel-tiling-status
ln -s ../lib/tessel/tessel-tiling-status %{buildroot}%{_bindir}/tessel-tiling-status
install -d %{buildroot}%{_datadir}/applications
sed -e 's|@LIBDIR@|%{tessel_libdir}|g' -e 's#^\(Exec\|TryExec\)=tessel-#\1=%{tessel_libdir}/tessel-#' data/applications/org.tessel.Tiling.desktop > %{buildroot}%{_datadir}/applications/org.tessel.Tiling.desktop
chmod 644 %{buildroot}%{_datadir}/applications/org.tessel.Tiling.desktop

%files
%{tessel_libdir}/tessel-tiling
%{_bindir}/tessel-tiling
%{tessel_libdir}/tessel-tiling-status
%{_bindir}/tessel-tiling-status
%{_datadir}/applications/org.tessel.Tiling.desktop

%changelog
* Tue Dec 29 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-10
- A gap between tiled windows can be set

* Mon Dec 28 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-9
- Keeps GTK 4's built-in theme when the system GTK theme is adw-gtk3, so Tessel's look does not change

* Mon Dec 28 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-8
- Popups no longer leave invisible click-away layers on screen when they are hidden or fail to show, which could block the Super key and other shortcuts (#128)

* Wed Dec 09 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-7
- Changed tiling shortcuts are kept across toggling tiling and signing in (#53)

* Sun Nov 29 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-6
- Runs on tessel-wc, Tessel's own compositor (was labwc)

* Thu Nov 19 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-5
- Turning tiling on keeps the window dragging key chosen in Global Settings

* Wed Nov 11 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-4
- Window buttons are as far from the side of the window as from its top
- Rounded corners are 8 px, as browsers' own windows have

* Tue Nov 10 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-3
- Gapless off after a zero gap uses 10 px; the shortcut list names dragging the gap between tiles

* Mon Nov 09 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-2
- Require tessel-common by version, so it can update on its own

* Sun Nov 08 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-1
- First package
