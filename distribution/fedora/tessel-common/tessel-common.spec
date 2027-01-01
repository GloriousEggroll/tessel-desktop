# Files every Tessel component shares: translations, the logo, the program
# directory and the system defaults (packaging/defaults/README.md).
%global tessel_libdir %{_prefix}/lib/tessel

# Sources come from GitHub: the commit this package is built from, and the
# vendored crates for that commit's Cargo.lock (see README.md, "Sources").
# build.sh overrides both to build the working tree.
%{!?commit:%global commit 547fe0bbe7de5608ad76a9e40b8afdb4a08aa205}
%{!?vendorlock:%global vendorlock 5bc8d264974d}

Name:           tessel-common
Version:        0.1.0
Release:        58%{?dist}
Summary:        Tessel desktop: translations, logo and system defaults
License:        GPL-3.0-or-later
URL:            https://github.com/GloriousEggroll/tessel-desktop
Source0:        %{url}/archive/%{commit}/tessel-desktop-%{commit}.tar.gz
BuildArch:      noarch

Requires:       glib2
Requires:       hicolor-icon-theme
Requires:       papirus-icon-theme-dark
Requires:       papirus-icon-theme-light
Requires:       wlrctl

%description
Translations, the logo, the program directory and the system defaults shared by
every part of the Tessel desktop.

%prep
%autosetup -n tessel-desktop-%{commit}

%build

%install
D=packaging/defaults
install -d %{buildroot}%{tessel_libdir} %{buildroot}%{_datadir}/tessel/locale
install -m644 i18n/locale/*.json %{buildroot}%{_datadir}/tessel/locale/
install -Dm644 branding/tessel-logo.svg %{buildroot}%{_datadir}/icons/hicolor/scalable/apps/tessel.svg
install -Dm644 branding/tessel-symbolic.svg %{buildroot}%{_datadir}/icons/hicolor/symbolic/apps/tessel-symbolic.svg
install -Dm644 -t %{buildroot}%{_datadir}/icons/hicolor/symbolic/apps branding/tessel-keep-awake-on-symbolic.svg branding/tessel-keep-awake-off-symbolic.svg branding/tessel-show-desktop-symbolic.svg
install -Dm644 $D/usr/share/glib-2.0/schemas/90_tessel.gschema.override %{buildroot}%{_datadir}/glib-2.0/schemas/90_tessel.gschema.override
install -Dm644 $D/usr/share/applications/tessel-mimeapps.list %{buildroot}%{_datadir}/applications/tessel-mimeapps.list
install -Dm644 $D/usr/share/tessel/default-wallpapers %{buildroot}%{_datadir}/tessel/default-wallpapers
install -Dm644 $D/etc/gtk-3.0/settings.ini %{buildroot}%{_sysconfdir}/gtk-3.0/settings.ini
install -Dm644 $D/etc/gtk-4.0/settings.ini %{buildroot}%{_sysconfdir}/gtk-4.0/settings.ini
install -Dm644 $D/etc/pam.d/tessel-login-auth %{buildroot}%{_sysconfdir}/pam.d/tessel-login-auth
install -Dm644 $D/etc/security/tessel-login-faillock.conf %{buildroot}%{_sysconfdir}/security/tessel-login-faillock.conf

%posttrans
glib-compile-schemas %{_datadir}/glib-2.0/schemas >/dev/null 2>&1 || :

%files
%dir %{tessel_libdir}
%dir %{_datadir}/tessel
%{_datadir}/tessel/locale
%{_datadir}/tessel/default-wallpapers
%{_datadir}/icons/hicolor/scalable/apps/tessel.svg
%{_datadir}/icons/hicolor/symbolic/apps/tessel-symbolic.svg
%{_datadir}/icons/hicolor/symbolic/apps/tessel-keep-awake-on-symbolic.svg
%{_datadir}/icons/hicolor/symbolic/apps/tessel-keep-awake-off-symbolic.svg
%{_datadir}/icons/hicolor/symbolic/apps/tessel-show-desktop-symbolic.svg
%{_datadir}/glib-2.0/schemas/90_tessel.gschema.override
%{_datadir}/applications/tessel-mimeapps.list
%config(noreplace) %{_sysconfdir}/gtk-3.0/settings.ini
%config(noreplace) %{_sysconfdir}/gtk-4.0/settings.ini
%config(noreplace) %{_sysconfdir}/pam.d/tessel-login-auth
%config(noreplace) %{_sysconfdir}/security/tessel-login-faillock.conf

%changelog
* Thu Dec 31 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-58
- Translations for Unlock without a password

* Thu Dec 31 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-57
- Translations for keyring unlock at automatic sign-in

* Thu Dec 31 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-56
- Translations for automatic sign-in

* Thu Dec 31 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-55
- Translations for desktop shortcuts, default-device moves and notification sounds

* Mon Dec 28 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-54
- Translations for the new keyboard options (#110)

* Mon Dec 21 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-53
- Translations for the System Monitor GPU and network columns

* Sat Dec 19 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-52
- Translations for application shortcuts

* Thu Dec 17 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-51
- Translations for the application menu position

* Thu Dec 17 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-50
- Translations for the screen colour picker

* Tue Dec 15 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-49
- Translations for the settings and menus of #75

* Tue Dec 15 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-48
- Translations for mirroring, the slideshow, shortcuts and bookmarks

* Tue Dec 15 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-47
- PDF4QT Viewer is the default for PDF files (#87)

* Fri Dec 11 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-46
- Translations for Day & Night, Dodge windows, volume shortcuts, Bluetooth Always Allow and layout re-apply

* Fri Dec 11 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-45
- Install KDE Nobara's current Peek at Desktop icon in place of the ring and dot

* Fri Dec 11 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-44
- Install KDE Nobara's show desktop icons

* Fri Dec 11 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-43
- Translations for the launcher Properties dialog

* Thu Dec 10 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-42
- Ship the default wallpaper list: Nobara Hexfield, then Slate; the login screen's picture follows it

* Wed Dec 09 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-41
- Translations for the shortcut changes (#53)

* Wed Dec 09 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-40
- Translations for workspace rules, session restore and display border resistance

* Tue Dec 08 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-39
- Translations for the Files keyboard shortcut editor and the dock's Reset layout

* Tue Dec 08 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-38
- .rpm packages open in DNF App Center (Archive Manager without it); .src.rpm
  packages still open in Archive Manager (rpm-sources#666)

* Mon Dec 07 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-37
- Translations for Manage Fonts and theme packs

* Mon Dec 07 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-36
- Files opens folders and Text Editor opens text in Tessel by default; translations

* Sun Dec 06 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-35
- Translations for custom shortcuts and the login screen display layout

* Sat Dec 05 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-34
- Translations for Tessel Disks and Files' Take Ownership

* Fri Dec 04 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-33
- Translations for the Keyboard page's system layout message

* Tue Dec 01 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-32
- Translations of Startup Apps and of the window preview menu

* Tue Dec 01 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-31
- Translations of the Present timing setting

* Sun Nov 29 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-30
- Default applications are in tessel-mimeapps.list (was labwc-mimeapps.list); the portal file of the keyring is used in the Tessel desktop; translations name tessel-wc

* Sun Nov 29 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-29
- Translations for the desktop icons layout setting

* Sat Nov 28 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-28
- Translations for the session actions' descriptions

* Fri Nov 27 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-27
- Translations for the session buttons and Notifications button settings

* Fri Nov 27 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-26
- Translations for the search flyout

* Fri Nov 27 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-25
- Translations for the search flyout

* Fri Nov 27 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-24
- Translations for the workspace indicator setting

* Fri Nov 27 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-23
- Translations for the System Applets title

* Fri Nov 27 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-22
- Translations for the More apps popup

* Sat Nov 21 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-21
- Coffee cup icons for Keep Awake

* Fri Nov 20 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-20
- Translations for the printer manager

* Fri Nov 20 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-19
- Translations for running programs from Files and the desktop
- Translations for copies to removable devices
- Translations for archives on removable devices
- Translations for avoiding the camera notch

* Wed Nov 18 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-18
- Translations for the touchpad gesture settings
- Translations for the window dragging setting

* Fri Nov 13 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-17
- Translations for the remote control settings

* Fri Nov 13 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-16
- Translations for Window positions

* Fri Nov 13 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-15
- Translations for the accent color and window background settings

* Fri Nov 13 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-14
- Translations for the HDR renderer messages

* Thu Nov 12 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-13
- Translations for resetting keyboard shortcuts

* Thu Nov 12 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-12
- Translations for Num Lock and the new Default Apps categories

* Thu Nov 12 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-11
- Translations for the pointer theme and the fonts

* Thu Nov 12 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-10
- Translations for snap layouts and the notification size

* Thu Nov 12 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-9
- Translations for the system tray icon size

* Thu Nov 12 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-8
- Translations for the Adaptive Sync modes

* Wed Nov 11 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-7
- Translations for the merged system tray

* Wed Nov 11 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-6
- Translations for the Media switch's description

* Wed Nov 11 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-5
- Dark style by default

* Tue Nov 10 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-4
- Translations for the bar islands option

* Tue Nov 10 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-3
- Translations for dragging the gap between tiles

* Mon Nov 09 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-2
- Translations for the display settings confirmation

* Sun Nov 08 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-1
- First package
