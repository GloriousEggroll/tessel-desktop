# Tessel component "files". Built from one source tree per release: see
# distribution/fedora/README.md for how the sources are made.
%global debug_package %{nil}
%global tessel_libdir %{_prefix}/lib/tessel
%{!?tessel_cargo_target_dir:%global tessel_cargo_target_dir %{_builddir}/tessel-target}

# Sources come from GitHub: the commit this package is built from, and the
# vendored crates for that commit's Cargo.lock (see README.md, "Sources").
# build.sh overrides both to build the working tree.
%{!?commit:%global commit dde651a3b2d01a05a69afd8c389d4508dd94b519}
%{!?vendorlock:%global vendorlock 5bc8d264974d}

Name:           tessel-files
Version:        0.1.0
Release:        30%{?dist}
Summary:        Tessel file manager
License:        GPL-3.0-or-later
URL:            https://github.com/GloriousEggroll/tessel-desktop
Source0:        %{url}/archive/%{commit}/tessel-desktop-%{commit}.tar.gz
Source1:        %{url}/releases/download/vendor-%{vendorlock}/tessel-desktop-vendor-%{vendorlock}.tar.xz

BuildRequires:  cargo
BuildRequires:  gcc
BuildRequires:  gtksourceview5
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
BuildRequires:  pkgconfig(liblzma)
BuildRequires:  pkgconfig(openssl)
BuildRequires:  pkgconfig(pango)
BuildRequires:  pkgconfig(wayland-client)
BuildRequires:  rust

Requires:       tessel-common >= %{version}
Requires:       ptyxis
Requires:       acl
Requires:       gvfs
# Android phones and cameras over USB
Requires:       gvfs-mtp
Requires:       gvfs-gphoto2
Requires:       gvfs-smb
# Video thumbnails, in Files and on the desktop (tessel-shell)
Requires:       ffmpegthumbnailer
Requires:       tar
Requires:       gzip
Requires:       xdg-utils
Requires:       poppler-glib
Requires:       polkit
Requires:       gawk
Recommends:     tessel-archive
Recommends:     zstd
Recommends:     zip

%description
Tessel file manager. Part of the Tessel desktop.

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
cargo build --release --offline --locked -p tessel-files

%install
export CARGO_TARGET_DIR=%{tessel_cargo_target_dir}
install -d %{buildroot}%{tessel_libdir} %{buildroot}%{_bindir}
install -m755 "$CARGO_TARGET_DIR/release/tessel-files" %{buildroot}%{tessel_libdir}/tessel-files
ln -s ../lib/tessel/tessel-files %{buildroot}%{_bindir}/tessel-files
install -d %{buildroot}%{_datadir}/applications
sed -e 's|@LIBDIR@|%{tessel_libdir}|g' -e 's#^\(Exec\|TryExec\)=tessel-#\1=%{tessel_libdir}/tessel-#' components/files/data/org.tessel.Files.desktop > %{buildroot}%{_datadir}/applications/org.tessel.Files.desktop
chmod 644 %{buildroot}%{_datadir}/applications/org.tessel.Files.desktop
install -d %{buildroot}%{_datadir}/dbus-1/services
sed -e 's|@LIBDIR@|%{tessel_libdir}|g' components/files/data/org.tessel.Files.FileManager1.service > %{buildroot}%{_datadir}/dbus-1/services/org.tessel.Files.FileManager1.service
chmod 644 %{buildroot}%{_datadir}/dbus-1/services/org.tessel.Files.FileManager1.service
install -Dm755 packaging/defaults/usr/lib/tessel/tessel-take-ownership-check %{buildroot}%{tessel_libdir}/tessel-take-ownership-check
install -Dm644 packaging/defaults/usr/share/polkit-1/rules.d/50-tessel-take-ownership.rules %{buildroot}%{_datadir}/polkit-1/rules.d/50-tessel-take-ownership.rules

%files
%{tessel_libdir}/tessel-files
%{_bindir}/tessel-files
%{_datadir}/applications/org.tessel.Files.desktop
%{_datadir}/dbus-1/services/org.tessel.Files.FileManager1.service
%{tessel_libdir}/tessel-take-ownership-check
%{_datadir}/polkit-1/rules.d/50-tessel-take-ownership.rules

%changelog
* Tue Dec 29 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-30
- Add to Bookmarks in a folder's right-click menu
- File operations show overall progress and the time left

* Mon Dec 28 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-29
- Keeps GTK 4's built-in theme when the system GTK theme is adw-gtk3, so Tessel's look does not change

* Mon Dec 28 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-28
- "Show in folder" from a browser starts Files when needed and selects the file (#111)

* Thu Dec 17 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-27
- Network: a host opens at its shares and asks for the user name and password, instead of Network again in a new tab (#102)
- Require gvfs-smb, so Network shows and opens Windows and Samba shares (#102)

* Tue Dec 15 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-26
- Open in New Window, drop on Places, mouse back and forward, Ctrl+scroll zoom, blank space between icons (#75)

* Tue Dec 15 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-25
- Rename Bookmark in the sidebar menu (#80)

* Tue Dec 15 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-24
- PDF files on a phone no longer crash Files; Android phones and cameras are supported by default (#95)
- Folder icons change colour in open windows after a wallpaper change (#92)
- Require ffmpegthumbnailer for video thumbnails (#93)

* Fri Dec 11 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-23
- Accept files dragged from the desktop; move like internal drags (#67)

* Fri Dec 11 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-22
- Sidebar Trash shows the full can when the Trash has items

* Fri Dec 11 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-21
- Sidebar Trash keeps the white symbolic can

* Fri Dec 11 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-20
- Sidebar Trash uses the full-colour Papirus can, as in Dolphin

* Thu Dec 10 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-19
- Generate missing thumbnails with the registered XDG thumbnailers (#63)

* Wed Dec 09 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-18
- File-operation notifications are titled Files

* Wed Dec 09 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-17
- Preview pane divider is a thin line with wallpaper colours (was a thick grey bar)

* Wed Dec 09 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-16
- No permission error for unreadable folders (such as /root) in Details view
- Thin dividers before the Preview pane and between split panes

* Tue Dec 08 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-15
- Keyboard shortcuts can be changed in Files Settings > Keyboard Shortcuts…

* Tue Dec 08 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-14
- Dragging files to another folder moves them (Ctrl copies, Ctrl+Shift links)

* Sat Dec 05 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-13
- A Linux drive whose top folder belongs to root is made writable when it is opened, without a button: the top folder is given to the user (polkit rule: no password for local administrators, only for drives mounted under /run/media or /media)

* Sat Dec 05 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-12
- A drive whose top folder belongs to root (ext4, btrfs, xfs, f2fs) offers Take Ownership

* Fri Dec 04 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-11
- Move to Trash works for items on system mounts such as folders under /mnt on the root filesystem: they go to the home Trash

* Mon Nov 30 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-10
- An archive entry dragged from Archive Manager and dropped on a file's tile is extracted into the open folder (the drop did nothing)

* Sun Nov 29 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-9
- Runs on tessel-wc, Tessel's own compositor (was labwc)

* Thu Nov 19 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-8
- Opening a program or AppImage runs it; an AppImage that may not run yet asks first, and an executable script asks whether to run or open it
- Copies and moves to USB devices and network shares finish when the data is on the device; moves keep their sources until then
- Extracting or creating an archive on a USB device or network share finishes when the data is on the device

* Fri Nov 13 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-7
- Previewing a video no longer makes GTK copy each frame at full size; that copy crashed Files on NVIDIA (issue 17)

* Thu Nov 12 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-6
- Places pane no longer jumps while disk space loads or when mounts change

* Thu Nov 12 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-5
- Open in Terminal uses the terminal chosen in Default Apps at once

* Thu Nov 12 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-4
- Empty Trash and Delete permanently remove trashed folders instead of failing
- Inside the Trash, the Delete key deletes for good after asking

* Wed Nov 11 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-3
- Window buttons are as far from the side of the window as from its top
- Rounded corners are 8 px, as browsers' own windows have

* Mon Nov 09 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-2
- Require tessel-common by version, so it can update on its own

* Sun Nov 08 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-1
- First package
