# Tessel component "capture". Built from one source tree per release: see
# distribution/fedora/README.md for how the sources are made.
%global debug_package %{nil}
%global tessel_libdir %{_prefix}/lib/tessel
%{!?tessel_cargo_target_dir:%global tessel_cargo_target_dir %{_builddir}/tessel-target}

# Sources come from GitHub: the commit this package is built from, and the
# vendored crates for that commit's Cargo.lock (see README.md, "Sources").
# build.sh overrides both to build the working tree.
%{!?commit:%global commit b44f93de8671c7355e04ab4a1790800a0ef647f2}
%{!?vendorlock:%global vendorlock 5bc8d264974d}

Name:           tessel-capture
Version:        0.1.0
Release:        12%{?dist}
Summary:        Tessel screenshots and screen recording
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
BuildRequires:  pkgconfig(libpipewire-0.3)
BuildRequires:  pkgconfig(pango)
BuildRequires:  pkgconfig(wayland-client)
BuildRequires:  rust

Requires:       tessel-common >= %{version}
Requires:       wl-clipboard
Requires:       pipewire
Requires:       pipewire-utils
Requires:       sound-theme-freedesktop
Requires:       /usr/bin/ffmpeg
Requires:       /usr/bin/ffprobe
Requires:       xdg-desktop-portal
Requires:       xdg-desktop-portal-tessel >= 0.8.4-1
Requires:       tessel-capture-picker
Requires:       libxkbcommon
Requires:       vulkan-loader
# pactl lists the system audio and microphones a recording can use
Requires:       pulseaudio-utils

%description
Tessel screenshots and screen recording. Part of the Tessel desktop.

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
cargo build --release --offline --locked -p tessel-capture

%install
export CARGO_TARGET_DIR=%{tessel_cargo_target_dir}
install -d %{buildroot}%{tessel_libdir} %{buildroot}%{_bindir}
install -m755 "$CARGO_TARGET_DIR/release/tessel-capture" %{buildroot}%{tessel_libdir}/tessel-capture
ln -s ../lib/tessel/tessel-capture %{buildroot}%{_bindir}/tessel-capture
# Built by build.rs into the build output: the newest copy is this build's.
helper=$(find "$CARGO_TARGET_DIR/release/build" -name libcapture-pipewire.so -printf '%T@ %p\n' | sort -n | tail -n 1 | cut -d' ' -f2-)
install -m755 "$helper" %{buildroot}%{tessel_libdir}/libcapture-pipewire.so
install -d %{buildroot}%{_datadir}/applications
sed -e 's|@LIBDIR@|%{tessel_libdir}|g' -e 's#^\(Exec\|TryExec\)=tessel-#\1=%{tessel_libdir}/tessel-#' data/applications/org.tessel.Capture.desktop > %{buildroot}%{_datadir}/applications/org.tessel.Capture.desktop
chmod 644 %{buildroot}%{_datadir}/applications/org.tessel.Capture.desktop
install -d %{buildroot}%{_datadir}/applications
sed -e 's|@LIBDIR@|%{tessel_libdir}|g' -e 's#^\(Exec\|TryExec\)=tessel-#\1=%{tessel_libdir}/tessel-#' data/applications/org.tessel.ScreenRecorder.desktop > %{buildroot}%{_datadir}/applications/org.tessel.ScreenRecorder.desktop
chmod 644 %{buildroot}%{_datadir}/applications/org.tessel.ScreenRecorder.desktop

%check
# The frame copy that turns a rotated display upright.
sh components/capture/tests/run_upright.sh

%files
%{tessel_libdir}/tessel-capture
%{_bindir}/tessel-capture
%{tessel_libdir}/libcapture-pipewire.so
%{_datadir}/applications/org.tessel.Capture.desktop
%{_datadir}/applications/org.tessel.ScreenRecorder.desktop

%changelog
* Tue Dec 29 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-12
- Uses the shared sound theme player from tessel-core (#99)

* Tue Dec 29 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-11
- Each saved screenshot plays the sound theme's camera sound, so it can be heard in full-screen games where notifications wait (on by default; Play a sound when a screenshot is taken)
- Requires pipewire-utils and sound-theme-freedesktop

* Mon Dec 28 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-10
- Keeps GTK 4's built-in theme when the system GTK theme is adw-gtk3, so Tessel's look does not change

* Mon Dec 28 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-9
- Screenshot shortcuts pressed while a screenshot is being saved are queued instead of dropped (#116)
- Popups no longer leave invisible click-away layers on screen when they are hidden or fail to show, which could block the Super key and other shortcuts (#128)

* Tue Dec 15 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-8
- Screenshots are taken at the key press and leave open menus alone (#75)
- Keys changed in Global Settings are shown and kept

* Tue Dec 15 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-7
- Recordings have system audio by default, from the default output (#94)

* Tue Dec 15 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-6
- Require pulseaudio-utils, which lists the audio sources for recordings (#94)

* Sun Nov 29 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-5
- Runs on tessel-wc, Tessel's own compositor (was labwc)

* Wed Nov 11 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-4
- Window buttons are as far from the side of the window as from its top
- Rounded corners are 8 px, as browsers' own windows have

* Tue Nov 10 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-3
- Capture a rotated display upright

* Sun Nov 08 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-2
- Build on 32-bit: warnings in PipeWire headers are not errors

* Sun Nov 08 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-1
- First package
