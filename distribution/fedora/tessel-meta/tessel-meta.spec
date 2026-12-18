# Installs the complete Tessel desktop. It ships no files of its own.
Name:           tessel-meta
Version:        0.1.0
Release:        12%{?dist}
Summary:        The complete Tessel desktop
License:        GPL-3.0-or-later
URL:            https://github.com/GloriousEggroll/tessel-desktop
BuildArch:      noarch

Requires:       tessel-common >= %{version}
Requires:       tessel-archive >= %{version}
Requires:       tessel-audio >= %{version}
Requires:       tessel-auth >= %{version}
Requires:       tessel-battery >= %{version}
Requires:       tessel-bluetooth >= %{version}
Requires:       tessel-brightness >= %{version}
Requires:       tessel-calculator >= %{version}
Requires:       tessel-calendar >= %{version}
Requires:       tessel-capture >= %{version}
Requires:       tessel-capture-picker >= %{version}
Requires:       tessel-clipboard >= %{version}
Requires:       tessel-displays >= %{version}
Requires:       tessel-dock >= %{version}
Requires:       tessel-files >= %{version}
Requires:       tessel-hdr-calibration >= %{version}
Requires:       tessel-keep-awake >= %{version}
Requires:       tessel-keyboard >= %{version}
Requires:       tessel-keyring >= %{version}
Requires:       tessel-language >= %{version}
Requires:       tessel-lock >= %{version}
Requires:       tessel-login >= %{version}
Requires:       tessel-media >= %{version}
Requires:       tessel-network >= %{version}
Requires:       tessel-network-discovery >= %{version}
Requires:       tessel-notifications >= %{version}
Requires:       tessel-pictures >= %{version}
Requires:       tessel-power >= %{version}
Requires:       tessel-printers >= %{version}
Requires:       tessel-prompt >= %{version}
Requires:       tessel-session >= %{version}
Requires:       tessel-session-startup >= %{version}-2
Requires:       tessel-settings >= %{version}
Requires:       tessel-shell >= %{version}
Requires:       tessel-system-monitor >= %{version}
Requires:       tessel-disks >= %{version}
Requires:       tessel-text-editor >= %{version}
Requires:       tessel-tiling >= %{version}
Requires:       tessel-wallpapers >= %{version}
# Nobara Hexfield, the default wallpaper (packaging/defaults/usr/share/tessel/default-wallpapers).
Requires:       nobara-community-wallpapers
# Folder icons follow the wallpaper colours: tessel-dock runs it on private
# copies of the Papirus themes, never the installed ones.
Requires:       papirus-folders
# AppImages (type 2) need libfuse 2
Requires:       fuse-libs
# Colour emoji in browsers and every toolkit; nothing else asks for a font with them
Requires:       google-noto-color-emoji-fonts
# The default PDF viewer (packaging/defaults tessel-mimeapps.list)
Requires:       pdf4qt
Requires:       tessel-wayland-helpers >= %{version}
Requires:       tessel-weather >= %{version}
Requires:       tessel-welcome >= %{version}

Requires:       tessel-wc >= 0.20.2-1
Requires:       ptyxis
Requires:       xdg-desktop-portal-tessel >= 0.8.4-4
Requires:       xdg-desktop-portal
Requires:       xdg-desktop-portal-gtk
Requires:       greetd
Requires:       NetworkManager
Requires:       nm-connection-editor
Requires:       pipewire
Requires:       wireplumber
Requires:       polkit

%description
Installs every part of the Tessel desktop and the programs it runs on: the tessel-wc
compositor, the Ptyxis terminal and the xdg-desktop-portal-tessel screen-share portal.

%files

%changelog
* Fri Dec 18 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-12
- Require google-noto-color-emoji-fonts: switching to Tessel removed it and emoji showed as boxes

* Tue Dec 15 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-11
- Require pdf4qt, the default PDF viewer (#87)
- Require xdg-desktop-portal-tessel 0.8.4-4

* Sun Dec 13 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-10
- Requires fuse-libs, so AppImages run

* Thu Dec 10 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-9
- Require papirus-folders: Papirus folder colours follow the wallpaper

* Thu Dec 10 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-8
- Require nobara-community-wallpapers

* Sat Dec 05 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-7
- Require tessel-disks

* Sun Nov 29 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-6
- Require tessel-wc and xdg-desktop-portal-tessel instead of labwc and xdg-desktop-portal-wlr

* Fri Nov 20 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-5
- Require tessel-printers, the new printer and print queue manager

* Thu Nov 12 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-4
- Require xdg-desktop-portal-gtk, which passes font and other interface settings to running GTK 4 applications

* Wed Nov 11 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-3
- Require tessel-wallpapers, the default wallpaper

* Sun Nov 08 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-2
- Allow Tessel packages to update one at a time

* Sun Nov 08 2026 GloriousEggroll <tcrider84@gmail.com> - 0.1.0-1
- First package
