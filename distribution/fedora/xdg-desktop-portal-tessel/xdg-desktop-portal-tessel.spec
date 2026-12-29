# Tessel's xdg-desktop-portal backend: xdg-desktop-portal-wlr with Tessel's
# changes, under its own name. Sources: components/portal of the Tessel
# repository (xdg-desktop-portal-wlr 0.8.4); see components/portal/TESSEL.md.
# It shares no file, bus name or configuration with xdg-desktop-portal-wlr, so
# both can be installed side by side.
%{!?commit:%global commit dde651a3b2d01a05a69afd8c389d4508dd94b519}

Name:           xdg-desktop-portal-tessel
Version:        0.8.4
Release:        8%{?dist}
Summary:        xdg-desktop-portal backend for the Tessel desktop

License:        MIT
URL:            https://github.com/GloriousEggroll/tessel-desktop
Source0:        %{url}/archive/%{commit}/tessel-desktop-%{commit}.tar.gz

BuildRequires:  gcc
BuildRequires:  meson
BuildRequires:  systemd-rpm-macros
BuildRequires:  pkgconfig(gbm)
BuildRequires:  pkgconfig(inih)
BuildRequires:  pkgconfig(libdrm)
BuildRequires:  pkgconfig(libpipewire-0.3)
BuildRequires:  pkgconfig(libspa-0.2)
BuildRequires:  pkgconfig(libsystemd)
BuildRequires:  pkgconfig(scdoc)
BuildRequires:  pkgconfig(systemd)
BuildRequires:  pkgconfig(wayland-client)
BuildRequires:  pkgconfig(wayland-protocols) >= 1.47
BuildRequires:  pkgconfig(wayland-scanner)
BuildRequires:  pkgconfig(xkbcommon) >= 1.0.0

Provides:       bundled(xdg-desktop-portal-wlr) = 0.8.4

Requires:       dbus
# required for Screenshot portal implementation
Requires:       grim
# PickColor and interactive Screenshot: tessel-capture-picker --pick-color / --select-area
Requires:       tessel-capture-picker >= 0.1.0-6
Requires:       xdg-desktop-portal
# GlobalShortcuts: the approval window (tessel-global-shortcuts) and the compositor's protocol
Requires:       tessel-settings >= 0.1.0-68
Requires:       tessel-wc >= 0.20.2-21

%description
The screenshot, screencast, remote desktop, background and global shortcuts
xdg-desktop-portal interfaces for the Tessel desktop (XDG_CURRENT_DESKTOP=Tessel). It is
xdg-desktop-portal-wlr with Tessel's additions: output colorimetry for HDR
capture, the RemoteDesktop portal, the chooser's session context and 8-bit
frames for consumers that cannot take 10-bit ones. Its bus name is
org.freedesktop.impl.portal.desktop.tessel and its configuration is
xdg-desktop-portal-tessel/config.


%prep
%autosetup -n tessel-desktop-%{commit}
cp components/portal/LICENSE LICENSE


%build
cd components/portal
%meson \
    -Dsd-bus-provider=libsystemd
%meson_build


%check
cd components/portal
%meson_test


%install
cd components/portal
%meson_install


%post
%systemd_user_post %{name}.service

%preun
%systemd_user_preun %{name}.service


%files
%license LICENSE
%doc components/portal/TESSEL.md components/portal/contrib/config.sample
%{_libexecdir}/%{name}
%{_mandir}/man5/%{name}.5*
%{_datadir}/xdg-desktop-portal/portals/tessel.portal
%{_datadir}/xdg-desktop-portal/tessel-portals.conf
%{_datadir}/dbus-1/services/org.freedesktop.impl.portal.desktop.tessel.service
%{_userunitdir}/%{name}.service


%changelog
* Tue Dec 29 2026 GloriousEggroll <tcrider84@gmail.com> - 0.8.4-8
- Screen sharing can share all displays as one stream ("All screens")
- Selecting sources for an unknown session no longer frees a pointer that is no session

* Sat Dec 19 2026 GloriousEggroll <tcrider84@gmail.com> - 0.8.4-7
- Release held global shortcuts when the portal is stopped

* Sat Dec 19 2026 GloriousEggroll <tcrider84@gmail.com> - 0.8.4-6
- Global shortcuts portal: push to talk and other application keys work in every window

* Thu Dec 17 2026 GloriousEggroll <tcrider84@gmail.com> - 0.8.4-5
- PickColor and interactive Screenshot use Tessel's own picker instead of slurp (GIMP's screen colour picker)
- The portal keeps running while a picker is open; cancel answers 1; screenshots go to private files

* Tue Dec 15 2026 GloriousEggroll <tcrider84@gmail.com> - 0.8.4-4
- Background portal: Flatpak applications can run and start in the background (#97)

* Thu Dec 10 2026 GloriousEggroll <tcrider84@gmail.com> - 0.8.4-3
- Settings from xdg-desktop-portal-gtk only, never a KDE or GNOME backend (#62)

* Wed Dec 09 2026 GloriousEggroll <tcrider84@gmail.com> - 0.8.4-2
- File, app and print dialogs always use xdg-desktop-portal-gtk, also when KDE or GNOME portals are installed

* Sun Nov 29 2026 GloriousEggroll <tcrider84@gmail.com> - 0.8.4-1
- Tessel's own portal backend: xdg-desktop-portal-wlr 0.8.4 with the changes of Nobara's 0.8.4-5, renamed
- Bus name org.freedesktop.impl.portal.desktop.tessel, tessel.portal, tessel-portals.conf for XDG_CURRENT_DESKTOP=Tessel
- Configuration in xdg-desktop-portal-tessel/config; installs next to xdg-desktop-portal-wlr
