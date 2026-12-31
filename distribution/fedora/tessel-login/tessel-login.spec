# Tessel component "login". Built from one source tree per release: see
# distribution/fedora/README.md for how the sources are made.
%global debug_package %{nil}
%global tessel_libdir %{_prefix}/lib/tessel
%{!?tessel_cargo_target_dir:%global tessel_cargo_target_dir %{_builddir}/tessel-target}

# Sources come from GitHub: the commit this package is built from, and the
# vendored crates for that commit's Cargo.lock (see README.md, "Sources").
# build.sh overrides both to build the working tree.
%{!?commit:%global commit 547fe0bbe7de5608ad76a9e40b8afdb4a08aa205}
%{!?vendorlock:%global vendorlock 5bc8d264974d}

Name:           tessel-login
Version:        0.1.0
Release:        23%{?dist}
Summary:        Tessel login screen (greetd greeter)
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
BuildRequires:  pkgconfig(libudev)
BuildRequires:  pkgconfig(openssl)
BuildRequires:  pkgconfig(pango)
BuildRequires:  pkgconfig(wayland-client)
BuildRequires:  pkgconfig(wayland-scanner)
BuildRequires:  pkgconfig(xkbcommon)
BuildRequires:  rust
BuildRequires:  systemd-rpm-macros

Requires:       tessel-common >= %{version}
Requires:       greetd
Requires:       tessel-wc >= 0.20.2-1
Requires:       /usr/bin/dbus-run-session
Requires:       pam
Requires(post): coreutils
Requires(post): systemd
# systemd-creds seals the keyring unlock of automatic sign-in (TPM2 or the host key).
Requires:       systemd >= 250
Requires:       tessel-keyboard
Requires:       tessel-wallpapers
Recommends:     at-spi2-core
# Applies the display layout chosen for the login screen (/etc/tessel/login/displays.json).
Recommends:     tessel-displays
Recommends:     orca

%description
Tessel login screen (greetd greeter). Part of the Tessel desktop.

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
cargo build --release --offline --locked -p tessel-login

%install
export CARGO_TARGET_DIR=%{tessel_cargo_target_dir}
install -d %{buildroot}%{tessel_libdir} %{buildroot}%{_bindir}
install -m755 "$CARGO_TARGET_DIR/release/tessel-login" %{buildroot}%{tessel_libdir}/tessel-login
install -m755 "$CARGO_TARGET_DIR/release/tessel-login-helper" %{buildroot}%{tessel_libdir}/tessel-login-helper
install -m755 "$CARGO_TARGET_DIR/release/tessel-session-transition" %{buildroot}%{tessel_libdir}/tessel-session-transition
for script in tessel-start-greeter tessel-start-session; do
    sed 's|/usr/local/lib/tessel|%{tessel_libdir}|g' data/login/$script > $script
    install -Dm755 $script %{buildroot}%{tessel_libdir}/$script
done
install -Dm644 packaging/defaults/etc/pam.d/tessel-login %{buildroot}%{_sysconfdir}/pam.d/tessel-login
install -Dm644 packaging/defaults/etc/greetd/tessel-config.toml %{buildroot}%{_sysconfdir}/greetd/tessel-config.toml
install -Dm644 packaging/defaults/etc/tessel/login/appearance.json %{buildroot}%{_sysconfdir}/tessel/login/appearance.json
install -Dm644 packaging/defaults/etc/tessel/login/tessel-wc/rc.xml %{buildroot}%{_sysconfdir}/tessel/login/tessel-wc/rc.xml
install -Dm755 packaging/defaults/etc/tessel/login/tessel-wc/autostart %{buildroot}%{_sysconfdir}/tessel/login/tessel-wc/autostart
install -Dm644 packaging/defaults/usr/lib/systemd/system/tessel-login.service %{buildroot}%{_unitdir}/tessel-login.service
# Sealed keyring unlocks of automatic sign-in (tessel-login-helper; read by pam_tessel_keyring).
install -d -m700 %{buildroot}%{_sharedstatedir}/tessel/login

%post
# First install only, so a user's later choice is never undone by an update.
# Takes over from greetd, whose own service and configuration stay untouched.
# Another display manager is left alone. The running login is never restarted.
if [ "$1" -eq 1 ]; then
    manager=$(readlink /etc/systemd/system/display-manager.service 2>/dev/null) || manager=
    case "${manager##*/}" in
        ""|greetd.service)
            systemctl --no-reload disable greetd.service >/dev/null 2>&1 || :
            systemctl --no-reload enable --force tessel-login.service >/dev/null 2>&1 || :
            # A system that had no display manager may start to the text
            # console (multi-user.target), where no login screen is started and
            # this one would never appear. Only that default is changed, and
            # only when there was no display manager at all.
            if [ -z "$manager" ] && [ "$(systemctl get-default 2>/dev/null)" = "multi-user.target" ]; then
                if systemctl set-default graphical.target >/dev/null 2>&1; then
                    echo "tessel-login: the system now starts to the graphical login. To go back to the text console: systemctl set-default multi-user.target"
                fi
            fi
            ;;
        *)
            echo "tessel-login: keeping ${manager##*/}. To use the Tessel login screen: systemctl enable --force tessel-login.service"
            ;;
    esac
fi

%preun
# Never stopped here: stopping the login screen would end every open session.
if [ "$1" -eq 0 ]; then
    systemctl --no-reload disable tessel-login.service >/dev/null 2>&1 || :
fi

%postun
# Uninstalled: the sealed keyring unlocks of automatic sign-in go with it.
if [ "$1" -eq 0 ]; then
    rm -f %{_sharedstatedir}/tessel/login/keyring-unlock-*.cred %{_sharedstatedir}/tessel/login/.keyring-unlock-* || :
fi

%files
%{tessel_libdir}/tessel-login
%{tessel_libdir}/tessel-login-helper
%{tessel_libdir}/tessel-session-transition
%{tessel_libdir}/tessel-start-greeter
%{tessel_libdir}/tessel-start-session
%config(noreplace) %{_sysconfdir}/pam.d/tessel-login
%dir %{_sysconfdir}/tessel
%dir %{_sysconfdir}/tessel/login
%dir %{_sysconfdir}/tessel/login/tessel-wc
%config(noreplace) %{_sysconfdir}/greetd/tessel-config.toml
%config(noreplace) %{_sysconfdir}/tessel/login/appearance.json
# Written only by tessel-login-helper (Global Settings > Login Screen).
%ghost %config(noreplace) %{_sysconfdir}/tessel/login/displays.json
%config(noreplace) %{_sysconfdir}/tessel/login/tessel-wc/rc.xml
%config(noreplace) %{_sysconfdir}/tessel/login/tessel-wc/autostart
%{_unitdir}/tessel-login.service
%dir %{_sharedstatedir}/tessel
%dir %attr(0700,root,root) %{_sharedstatedir}/tessel/login

%changelog
* Thu Dec 31 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-23
- Automatic sign-in can unlock the signed-in user's Tessel keyring: tessel-login-helper seals a keyring unlock secret with systemd-creds (TPM2 when present) in /var/lib/tessel/login

* Thu Dec 31 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-22
- tessel-login-helper can turn automatic sign-in on and off (greetd initial_session in tessel-config.toml)

* Mon Dec 28 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-21
- Keeps GTK 4's built-in theme when the system GTK theme is adw-gtk3, so Tessel's look does not change

* Mon Dec 28 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-20
- Sessions whose Exec= is a bare program name (such as Steam Deck Mode) are listed again, and the screen reader button shows; greetd sets no PATH (#106)

* Tue Dec 15 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-19
- The installer's keyboard layout is found behind a default us (#90)

* Fri Dec 11 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-18
- A wrong password goes straight back to the password field; show-password eye shows its state (#64)

* Thu Dec 10 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-17
- A screen that appears during sign-in no longer leaves typing going nowhere (#59)

* Thu Dec 10 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-16
- Default login picture from the distribution's list (Nobara Hexfield), Slate as fallback

* Wed Dec 09 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-15
- Plasma and GNOME sessions started from the Tessel login screen find KWallet and GNOME Keyring unlocked

* Wed Dec 09 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-14
- The login screen runs its screens at their largest resolution and highest refresh rate when no layout is chosen for it

* Wed Dec 09 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-13
- A broken line in ~/.profile (such as a leftover rustup line) no longer stops the session from starting

* Sun Dec 06 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-12
- The login screen can use the display layout and primary display chosen in Global Settings

* Fri Dec 04 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-11
- The login screen starts on the system keyboard layout (localed's X11 layout, variant and options) instead of us

* Sun Nov 29 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-10
- The login screen runs on tessel-wc; its compositor files are in /etc/tessel/login/tessel-wc

* Thu Nov 19 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-9
- Keep running when the system bus drops the connection

* Fri Nov 13 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-8
- The login screen keeps the GLES2 renderer first with labwc 0.20.2-28

* Thu Nov 12 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-7
- Num Lock is on at the login screen

* Wed Nov 11 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-6
- First install on a system with no display manager: also start to the
  graphical login when the system was set to start to the text console, where
  the login screen was enabled but never started

* Wed Nov 11 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-5
- The login screen's compositor and greeter write to the journal (identifier
  tessel-login-greeter), so a login screen that does not appear can be diagnosed

* Wed Nov 11 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-4
- The default background is the dark Slate wallpaper, the desktop's default
- Each screen shows the render made for its shape
- Require tessel-wallpapers

* Tue Nov 10 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-3
- Send the compositor's output to the journal (identifier tessel-session)

* Sun Nov 08 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-2
- Use /etc/greetd/tessel-config.toml, separate from greetd's own configuration
- Enable the login screen on first install, unless another display manager is in use

* Sun Nov 08 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-1
- First package
