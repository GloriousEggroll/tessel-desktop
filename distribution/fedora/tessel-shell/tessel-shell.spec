# Tessel component "shell". Built from one source tree per release: see
# distribution/fedora/README.md for how the sources are made.
%global debug_package %{nil}
%global tessel_libdir %{_prefix}/lib/tessel
%{!?tessel_cargo_target_dir:%global tessel_cargo_target_dir %{_builddir}/tessel-target}

# Sources come from GitHub: the commit this package is built from, and the
# vendored crates for that commit's Cargo.lock (see README.md, "Sources").
# build.sh overrides both to build the working tree.
%{!?commit:%global commit 4aa571070e5b790ae45228f42ce776246eb80bc3}
%{!?vendorlock:%global vendorlock 5bc8d264974d}

Name:           tessel-shell
Version:        0.1.0
Release:        30%{?dist}
Summary:        Tessel Shell: desktop, window switcher, overview and prompts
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
BuildRequires:  pkgconfig(pango)
BuildRequires:  pkgconfig(wayland-client)
BuildRequires:  rust
BuildRequires:  systemd-rpm-macros

Requires:       tessel-common >= %{version}
Requires:       tessel-wc >= 0.20.2-1
Requires:       ptyxis
Requires:       wl-clipboard
Requires:       /usr/bin/ffprobe
Requires:       tessel-wayland-helpers
Requires:       wireplumber-libs
Recommends:     mpv
Requires:       mpvpaper
# Nobara's ffmpeg-libs has every codec (H.264, HEVC, …) that .mp4 video wallpapers need.
Requires:       ffmpeg-libs
Recommends:     tessel-files
Recommends:     tessel-settings
Recommends:     tessel-capture

%description
Tessel Shell: desktop, window switcher, overview and prompts. Part of the Tessel desktop.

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
cargo build --release --offline --locked -p tessel-shell

%install
export CARGO_TARGET_DIR=%{tessel_cargo_target_dir}
install -d %{buildroot}%{tessel_libdir} %{buildroot}%{_bindir}
install -m755 "$CARGO_TARGET_DIR/release/tessel-shell" %{buildroot}%{tessel_libdir}/tessel-shell
ln -s ../lib/tessel/tessel-shell %{buildroot}%{_bindir}/tessel-shell
install -m755 "$CARGO_TARGET_DIR/release/tessel-shell-cli" %{buildroot}%{tessel_libdir}/tessel-shell-cli
ln -s ../lib/tessel/tessel-shell-cli %{buildroot}%{_bindir}/tessel-shell-cli
install -d %{buildroot}%{_userunitdir}
sed 's|%h/.local/lib/tessel|%{tessel_libdir}|g' data/units/tessel-shell.service > %{buildroot}%{_userunitdir}/tessel-shell.service
chmod 644 %{buildroot}%{_userunitdir}/tessel-shell.service

%files
%{tessel_libdir}/tessel-shell
%{_bindir}/tessel-shell
%{tessel_libdir}/tessel-shell-cli
%{_bindir}/tessel-shell-cli
%{_userunitdir}/tessel-shell.service

%changelog
* Tue Dec 29 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-30
- Desktop icons: no dead zones at the right and bottom edges; a dropped icon lands in the cell under the pointer, and hidden files no longer block empty-looking cells (#132)

* Tue Dec 29 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-29
- Activities (every open window) and window previews in the Alt+Tab switcher

* Mon Dec 28 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-28
- Day & Night also switches GTK 3 apps between adw-gtk3 and adw-gtk3-dark (#109)
- Keeps GTK 4's built-in theme when the system GTK theme is adw-gtk3, so Tessel's look does not change

* Mon Dec 28 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-27
- Desktop icons stay above a video wallpaper that starts late (#118)
- Wallpapers follow the monitor when its connector name changes (#109)

* Mon Dec 28 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-26
- GTK 4.24 no longer competes with Tessel for the blur behind the desktop menu and switcher, which closed the shell on a right-click (#120, thanks ZachrielForever)

* Wed Dec 16 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-25
- Wallpaper Settings: add the slideshow settings

* Tue Dec 15 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-24
- Fix the build on i386

* Tue Dec 15 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-23
- Wallpaper slideshow, with Next Wallpaper in the desktop menu (#96)

* Tue Dec 15 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-22
- Images and videos on the desktop show thumbnails (#93)
- Folder icons on the desktop change colour after a wallpaper change (#92)

* Fri Dec 11 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-21
- Day and night wallpaper and style schedule (#71)
- Desktop icons are real drags and can be dropped on Files (#67)

* Fri Dec 11 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-20
- Right-click Properties for desktop launchers: edit name, description, command, start folder, terminal and icon

* Thu Dec 10 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-19
- Ctrl + mouse wheel on the desktop changes the icon size

* Thu Dec 10 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-18
- Default wallpaper from the distribution's list (Nobara Hexfield), Slate as fallback

* Thu Dec 10 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-17
- Desktop icon sizes: Small, Medium and Large (right-click > Icon Size)

* Wed Dec 09 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-16
- Trash icon on the desktop with a Show Trash toggle; Hide Icons hides it too

* Wed Dec 09 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-15
- Drag Activities previews to another display; Menu key opens Move to display

* Wed Dec 09 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-14
- A desktop icon dropped on another goes to the nearest free spot; stacked icons are spread out (#54)

* Wed Dec 09 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-13
- Desktop icons stay on their own monitor and are saved per monitor
- Alt+Tab names Steam games, Wine programs and AppImages without desktop entries, and refreshes when entries change (#52)

* Mon Dec 07 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-12
- Requires ffmpeg-libs, the full-codec ffmpeg, so .mp4 video wallpapers play

* Mon Dec 07 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-11
- Requires mpvpaper, so video wallpapers work out of the box

* Mon Dec 07 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-10
- Video wallpapers are no longer hidden behind the desktop colour; desktop icons stay on the grid at fractional scale; the wallpaper chooser names the supported formats

* Sun Nov 29 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-9
- Runs on tessel-wc, Tessel's own compositor (was labwc)

* Sun Nov 29 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-8
- A desktop-icons request shows or hides the desktop icons for Desktop Layout

* Fri Nov 20 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-7
- Desktop icons: opening a program or AppImage runs it; executable scripts ask whether to run or open

* Thu Nov 19 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-6
- Desktop icons and Open File Manager use the XDG desktop folder and create it when missing
- A click on a desktop icon no longer goes to another icon with a similar or identical name

* Thu Nov 12 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-5
- Open terminal accepts a chosen terminal with arguments and Flatpak terminals

* Wed Nov 11 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-4
- Wallpaper Settings: the picker lists wallpapers in subfolders, such as the
  ones packages install below /usr/share/wallpapers
- A picture that comes in several sizes, or as a KDE wallpaper package, is
  offered once, in the size that fits the screen

* Wed Nov 11 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-3
- A screen with no wallpaper chosen shows the default wallpaper, Slate
- Window buttons are as far from the side of the window as from its top
- Rounded corners are 8 px, as browsers' own windows have

* Sun Nov 08 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-2
- Build on 32-bit: inode numbers are narrower there

* Sun Nov 08 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-1
- First package
