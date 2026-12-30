# Tessel component "keyboard". Built from one source tree per release: see
# distribution/fedora/README.md for how the sources are made.
%global debug_package %{nil}
%global tessel_libdir %{_prefix}/lib/tessel
%{!?tessel_cargo_target_dir:%global tessel_cargo_target_dir %{_builddir}/tessel-target}

# Sources come from GitHub: the commit this package is built from, and the
# vendored crates for that commit's Cargo.lock (see README.md, "Sources").
# build.sh overrides both to build the working tree.
%{!?commit:%global commit 4958c145e7d104c873f296071ad526f2ef570817}
%{!?vendorlock:%global vendorlock 5bc8d264974d}

Name:           tessel-keyboard
Version:        0.1.0
Release:        6%{?dist}
Summary:        Tessel on-screen keyboard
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
BuildRequires:  pkgconfig(libudev)
BuildRequires:  pkgconfig(pango)
BuildRequires:  pkgconfig(wayland-client)
BuildRequires:  pkgconfig(wayland-scanner)
BuildRequires:  pkgconfig(xkbcommon)
BuildRequires:  rust
BuildRequires:  systemd-rpm-macros

Requires:       tessel-common >= %{version}

%description
Tessel on-screen keyboard. Part of the Tessel desktop.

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
cargo build --release --offline --locked -p tessel-keyboard

%install
export CARGO_TARGET_DIR=%{tessel_cargo_target_dir}
install -d %{buildroot}%{tessel_libdir} %{buildroot}%{_bindir}
install -m755 "$CARGO_TARGET_DIR/release/tessel-keyboard" %{buildroot}%{tessel_libdir}/tessel-keyboard
ln -s ../lib/tessel/tessel-keyboard %{buildroot}%{_bindir}/tessel-keyboard
install -m755 "$CARGO_TARGET_DIR/release/tessel-keyboard-status" %{buildroot}%{tessel_libdir}/tessel-keyboard-status
ln -s ../lib/tessel/tessel-keyboard-status %{buildroot}%{_bindir}/tessel-keyboard-status
# Built by build.rs into the build output: the newest copy is this build's.
helper=$(find "$CARGO_TARGET_DIR/release/build" -name tessel-keyboard-input -printf '%T@ %p\n' | sort -n | tail -n 1 | cut -d' ' -f2-)
install -m755 "$helper" %{buildroot}%{tessel_libdir}/tessel-keyboard-input
install -d %{buildroot}%{_userunitdir}
sed 's|%h/.local/lib/tessel|%{tessel_libdir}|g' data/units/tessel-keyboard.service > %{buildroot}%{_userunitdir}/tessel-keyboard.service
chmod 644 %{buildroot}%{_userunitdir}/tessel-keyboard.service
install -d %{buildroot}%{_datadir}/applications
sed -e 's|@LIBDIR@|%{tessel_libdir}|g' -e 's#^\(Exec\|TryExec\)=tessel-#\1=%{tessel_libdir}/tessel-#' data/applications/org.tessel.OnScreenKeyboard.desktop > %{buildroot}%{_datadir}/applications/org.tessel.OnScreenKeyboard.desktop
chmod 644 %{buildroot}%{_datadir}/applications/org.tessel.OnScreenKeyboard.desktop

%files
%{tessel_libdir}/tessel-keyboard
%{_bindir}/tessel-keyboard
%{tessel_libdir}/tessel-keyboard-status
%{_bindir}/tessel-keyboard-status
%{tessel_libdir}/tessel-keyboard-input
%{_userunitdir}/tessel-keyboard.service
%{_datadir}/applications/org.tessel.OnScreenKeyboard.desktop

%changelog
* Wed Dec 30 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-6
- A dock click while the service is down starts the service instead of a second copy

* Mon Dec 28 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-5
- Keeps GTK 4's built-in theme when the system GTK theme is adw-gtk3, so Tessel's look does not change

* Sun Nov 29 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-4
- Runs on tessel-wc, Tessel's own compositor (was labwc)

* Wed Nov 11 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-3
- Window buttons are as far from the side of the window as from its top
- Rounded corners are 8 px, as browsers' own windows have

* Mon Nov 09 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-2
- Require tessel-common by version, so it can update on its own

* Sun Nov 08 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-1
- First package
