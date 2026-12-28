# Tessel component "archive". Built from one source tree per release: see
# distribution/fedora/README.md for how the sources are made.
%global debug_package %{nil}
%global tessel_libdir %{_prefix}/lib/tessel
%{!?tessel_cargo_target_dir:%global tessel_cargo_target_dir %{_builddir}/tessel-target}

# Sources come from GitHub: the commit this package is built from, and the
# vendored crates for that commit's Cargo.lock (see README.md, "Sources").
# build.sh overrides both to build the working tree.
%{!?commit:%global commit e6ee2f3223c42ef6c39f30aabff3a98510fe79a6}
%{!?vendorlock:%global vendorlock 5bc8d264974d}

Name:           tessel-archive
Version:        0.1.0
Release:        8%{?dist}
Summary:        Tessel archive manager
License:        GPL-3.0-or-later
URL:            https://github.com/GloriousEggroll/tessel-desktop
Source0:        %{url}/archive/%{commit}/tessel-desktop-%{commit}.tar.gz
Source1:        %{url}/releases/download/vendor-%{vendorlock}/tessel-desktop-vendor-%{vendorlock}.tar.xz

BuildRequires:  cargo
BuildRequires:  gcc
BuildRequires:  libarchive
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

Requires:       tessel-common >= 0.1.0-19
Requires:       tar
Requires:       gzip
Recommends:     7zip
Recommends:     unar
Recommends:     unzip
Recommends:     zip
Recommends:     zstd
Recommends:     lz4
Recommends:     lzip
Recommends:     lzop
Recommends:     cpio

%description
Tessel archive manager. Part of the Tessel desktop.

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
cargo build --release --offline --locked -p tessel-archive

%install
export CARGO_TARGET_DIR=%{tessel_cargo_target_dir}
install -d %{buildroot}%{tessel_libdir} %{buildroot}%{_bindir}
install -m755 "$CARGO_TARGET_DIR/release/tessel-archive" %{buildroot}%{tessel_libdir}/tessel-archive
ln -s ../lib/tessel/tessel-archive %{buildroot}%{_bindir}/tessel-archive
install -d %{buildroot}%{_datadir}/applications
sed -e 's|@LIBDIR@|%{tessel_libdir}|g' -e 's#^\(Exec\|TryExec\)=tessel-#\1=%{tessel_libdir}/tessel-#' components/archive/data/org.tessel.ArchiveManager.desktop > %{buildroot}%{_datadir}/applications/org.tessel.ArchiveManager.desktop
chmod 644 %{buildroot}%{_datadir}/applications/org.tessel.ArchiveManager.desktop

%files
%{tessel_libdir}/tessel-archive
%{_bindir}/tessel-archive
%{_datadir}/applications/org.tessel.ArchiveManager.desktop

%changelog
* Mon Dec 28 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-8
- Keeps GTK 4's built-in theme when the system GTK theme is adw-gtk3, so Tessel's look does not change

* Fri Dec 11 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-7
- Rebuild with the current theme: the information panel divider is a thin line

* Wed Dec 09 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-6
- Information pane divider is a thin line with wallpaper colours

* Sun Nov 29 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-5
- Runs on tessel-wc, Tessel's own compositor (was labwc)

* Fri Nov 20 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-4
- Extracting, creating or changing an archive on a USB device or network share finishes when the data is on the device

* Wed Nov 11 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-3
- Window buttons are as far from the side of the window as from its top
- Rounded corners are 8 px, as browsers' own windows have

* Mon Nov 09 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-2
- Require tessel-common by version, so it can update on its own

* Sun Nov 08 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-1
- First package
