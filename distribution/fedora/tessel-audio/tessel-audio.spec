# Tessel component "audio". Built from one source tree per release: see
# distribution/fedora/README.md for how the sources are made.
%global debug_package %{nil}
%global tessel_libdir %{_prefix}/lib/tessel
%{!?tessel_cargo_target_dir:%global tessel_cargo_target_dir %{_builddir}/tessel-target}

# Sources come from GitHub: the commit this package is built from, and the
# vendored crates for that commit's Cargo.lock (see README.md, "Sources").
# build.sh overrides both to build the working tree.
%{!?commit:%global commit 4958c145e7d104c873f296071ad526f2ef570817}
%{!?vendorlock:%global vendorlock 5bc8d264974d}

Name:           tessel-audio
Version:        0.1.0
Release:        10%{?dist}
Summary:        Tessel audio manager and PipeWire loopbacks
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
Requires:       pipewire
Requires:       pipewire-utils
Requires:       wireplumber
Requires:       gstreamer1
Requires:       gstreamer1-plugins-base
Requires:       gstreamer1-plugins-good
Requires:       pipewire-gstreamer
Requires:       wireplumber-libs

%description
Tessel audio manager and PipeWire loopbacks. Part of the Tessel desktop.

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
cargo build --release --offline --locked -p tessel-audio

%install
export CARGO_TARGET_DIR=%{tessel_cargo_target_dir}
install -d %{buildroot}%{tessel_libdir} %{buildroot}%{_bindir}
install -m755 "$CARGO_TARGET_DIR/release/tessel-audio" %{buildroot}%{tessel_libdir}/tessel-audio
ln -s ../lib/tessel/tessel-audio %{buildroot}%{_bindir}/tessel-audio
install -m755 "$CARGO_TARGET_DIR/release/tessel-audio-loopbacks" %{buildroot}%{tessel_libdir}/tessel-audio-loopbacks
ln -s ../lib/tessel/tessel-audio-loopbacks %{buildroot}%{_bindir}/tessel-audio-loopbacks
install -d %{buildroot}%{_userunitdir}
sed 's|%h/.local/lib/tessel|%{tessel_libdir}|g' data/units/tessel-audio-loopbacks.service > %{buildroot}%{_userunitdir}/tessel-audio-loopbacks.service
chmod 644 %{buildroot}%{_userunitdir}/tessel-audio-loopbacks.service

%files
%{tessel_libdir}/tessel-audio
%{_bindir}/tessel-audio
%{tessel_libdir}/tessel-audio-loopbacks
%{_bindir}/tessel-audio-loopbacks
%{_userunitdir}/tessel-audio-loopbacks.service

%changelog
* Wed Dec 30 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-10
- Apps follow a newly chosen default output or input device

* Mon Dec 28 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-9
- Keeps GTK 4's built-in theme when the system GTK theme is adw-gtk3, so Tessel's look does not change

* Mon Dec 28 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-8
- Popups no longer leave invisible click-away layers on screen when they are hidden or fail to show, which could block the Super key and other shortcuts (#128)

* Fri Dec 11 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-7
- Shift+Volume keys and Shift+scroll on volume sliders step 1% (#72)

* Wed Dec 09 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-6
- Configurable volume-key step, 1-25%, default 5% (#60)

* Sun Nov 29 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-5
- Runs on tessel-wc, Tessel's own compositor (was labwc)

* Fri Nov 20 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-4
- The volume popup and Audio Settings keep the default output device after PipeWire restarts or another default device changes

* Wed Nov 11 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-3
- Window buttons are as far from the side of the window as from its top
- Rounded corners are 8 px, as browsers' own windows have

* Mon Nov 09 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-2
- Require tessel-common by version, so it can update on its own

* Sun Nov 08 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-1
- First package
