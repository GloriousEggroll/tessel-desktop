# Tessel component "disks". Built from one source tree per release: see
# distribution/fedora/README.md for how the sources are made.
%global debug_package %{nil}
%global tessel_libdir %{_prefix}/lib/tessel
%{!?tessel_cargo_target_dir:%global tessel_cargo_target_dir %{_builddir}/tessel-target}

# Sources come from GitHub: the commit this package is built from, and the
# vendored crates for that commit's Cargo.lock (see README.md, "Sources").
# build.sh overrides both to build the working tree.
%{!?commit:%global commit e6ee2f3223c42ef6c39f30aabff3a98510fe79a6}
%{!?vendorlock:%global vendorlock 5bc8d264974d}

Name:           tessel-disks
Version:        0.1.0
Release:        3%{?dist}
Summary:        Tessel disk and partition editor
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
Requires:       tessel-wayland-helpers
Requires:       udisks2
Requires:       polkit
Requires:       util-linux
Requires:       parted
Requires:       e2fsprogs
Recommends:     btrfs-progs
Recommends:     xfsprogs
Recommends:     dosfstools
Recommends:     exfatprogs
Recommends:     ntfsprogs
Recommends:     f2fs-tools
Recommends:     udftools
Recommends:     cryptsetup
Recommends:     lvm2

%description
Tessel Disks: create, delete, resize, move, copy, format, check, label and
flag partitions, and create partition tables, with GParted's functionality in
Tessel's look. Devices are read through UDisks2; changes are queued and applied
by a polkit-authorized helper. Part of the Tessel desktop.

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
cargo build --release --offline --locked -p tessel-disks -p tessel-disks-helper

%install
export CARGO_TARGET_DIR=%{tessel_cargo_target_dir}
install -d %{buildroot}%{tessel_libdir} %{buildroot}%{_bindir}
install -m755 "$CARGO_TARGET_DIR/release/tessel-disks" %{buildroot}%{tessel_libdir}/tessel-disks
ln -s ../lib/tessel/tessel-disks %{buildroot}%{_bindir}/tessel-disks
install -m755 "$CARGO_TARGET_DIR/release/tessel-disks-helper" %{buildroot}%{tessel_libdir}/tessel-disks-helper
install -Dm644 components/disks/helper/data/org.tessel.disks.policy %{buildroot}%{_datadir}/polkit-1/actions/org.tessel.disks.policy
install -d %{buildroot}%{_datadir}/applications
sed -e 's|@LIBDIR@|%{tessel_libdir}|g' -e 's#^\(Exec\|TryExec\)=tessel-#\1=%{tessel_libdir}/tessel-#' components/disks/data/org.tessel.Disks.desktop > %{buildroot}%{_datadir}/applications/org.tessel.Disks.desktop
chmod 644 %{buildroot}%{_datadir}/applications/org.tessel.Disks.desktop

%files
%{tessel_libdir}/tessel-disks
%{_bindir}/tessel-disks
%{tessel_libdir}/tessel-disks-helper
%{_datadir}/polkit-1/actions/org.tessel.disks.policy
%{_datadir}/applications/org.tessel.Disks.desktop

%changelog
* Mon Dec 28 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-3
- Keeps GTK 4's built-in theme when the system GTK theme is adw-gtk3, so Tessel's look does not change

* Wed Dec 09 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-2
- Mount, unmount, lock, unlock and power off work again (#42)

* Sat Dec 05 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-1
- First package
