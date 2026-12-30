# Tessel component "network". Built from one source tree per release: see
# distribution/fedora/README.md for how the sources are made.
%global debug_package %{nil}
%global tessel_libdir %{_prefix}/lib/tessel
%{!?tessel_cargo_target_dir:%global tessel_cargo_target_dir %{_builddir}/tessel-target}

# Sources come from GitHub: the commit this package is built from, and the
# vendored crates for that commit's Cargo.lock (see README.md, "Sources").
# build.sh overrides both to build the working tree.
%{!?commit:%global commit 4958c145e7d104c873f296071ad526f2ef570817}
%{!?vendorlock:%global vendorlock 5bc8d264974d}

Name:           tessel-network
Version:        0.1.0
Release:        13%{?dist}
Summary:        Tessel network manager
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
Requires:       NetworkManager
Requires:       nm-connection-editor
Requires:       NetworkManager-libnm
Recommends:     wireguard-tools
Recommends:     NetworkManager-openvpn

%description
Tessel network manager. Part of the Tessel desktop.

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
cargo build --release --offline --locked -p tessel-network

%install
export CARGO_TARGET_DIR=%{tessel_cargo_target_dir}
install -d %{buildroot}%{tessel_libdir} %{buildroot}%{_bindir}
install -m755 "$CARGO_TARGET_DIR/release/tessel-network" %{buildroot}%{tessel_libdir}/tessel-network
ln -s ../lib/tessel/tessel-network %{buildroot}%{_bindir}/tessel-network
install -m755 "$CARGO_TARGET_DIR/release/tessel-network-status" %{buildroot}%{tessel_libdir}/tessel-network-status
ln -s ../lib/tessel/tessel-network-status %{buildroot}%{_bindir}/tessel-network-status
install -d %{buildroot}%{_userunitdir}
sed 's|%h/.local/lib/tessel|%{tessel_libdir}|g' data/units/tessel-network.service > %{buildroot}%{_userunitdir}/tessel-network.service
chmod 644 %{buildroot}%{_userunitdir}/tessel-network.service
install -d %{buildroot}%{_datadir}/applications
sed -e 's|@LIBDIR@|%{tessel_libdir}|g' -e 's#^\(Exec\|TryExec\)=tessel-#\1=%{tessel_libdir}/tessel-#' data/applications/org.tessel.NetworkManager.desktop > %{buildroot}%{_datadir}/applications/org.tessel.NetworkManager.desktop
chmod 644 %{buildroot}%{_datadir}/applications/org.tessel.NetworkManager.desktop

%files
%{tessel_libdir}/tessel-network
%{_bindir}/tessel-network
%{tessel_libdir}/tessel-network-status
%{_bindir}/tessel-network-status
%{_userunitdir}/tessel-network.service
%{_datadir}/applications/org.tessel.NetworkManager.desktop

%changelog
* Wed Dec 30 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-13
- A dock click while the service is down starts the service instead of a second copy

* Mon Dec 28 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-12
- Keeps GTK 4's built-in theme when the system GTK theme is adw-gtk3, so Tessel's look does not change

* Mon Dec 28 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-11
- Popups no longer leave invisible click-away layers on screen when they are hidden or fail to show, which could block the Super key and other shortcuts (#128)

* Mon Dec 28 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-10
- Available Wi-Fi networks stay listed while connected, so you can switch networks without disconnecting first (#121, thanks Hsky17)

* Tue Dec 15 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-9
- Disconnect errors no longer outlive the interface (#77)

* Fri Dec 11 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-8
- Network Settings and Connection Information windows close again after reopening (#74)

* Wed Dec 09 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-7
- NetworkManager's loopback profile is hidden from saved connections (#57)
- Notifications are titled Network instead of org.tessel.NetworkManager (#58)

* Sun Nov 29 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-6
- Runs on tessel-wc, Tessel's own compositor (was labwc)

* Thu Nov 19 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-5
- Keep running when the system bus drops the connection

* Mon Nov 16 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-4
- Connect to Wi-Fi: the Connect and Cancel buttons work again, so a network that needs a password can be joined from the form

* Wed Nov 11 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-3
- Window buttons are as far from the side of the window as from its top
- Rounded corners are 8 px, as browsers' own windows have

* Mon Nov 09 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-2
- Require tessel-common by version, so it can update on its own

* Sun Nov 08 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-1
- First package
