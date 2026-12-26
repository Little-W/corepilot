%global debug_package %{nil}
%global _build_id_links none
%global __os_install_post %{nil}
%global __provides_exclude_from ^/opt/corepilot/
%if %{corepilot_compat}
%global __requires_exclude_from ^/opt/corepilot/desktop/
%global __requires_exclude ^libdisplay-info\\.so\\..*$
%global __supplements_exclude_from ^/opt/corepilot/desktop/
%else
%global __requires_exclude_from ^/opt/corepilot/(plasma|monitor/tables)/
%global __supplements_exclude_from ^/opt/corepilot/plasma/
%endif

Name: corepilot
Version: @VERSION@
Release: 1
Summary: Desktop hardware monitoring and performance controls
License: GPL-3.0-only
URL: https://github.com/Little-W/corepilot
ExclusiveArch: x86_64

Requires: systemd
Requires: polkit
Requires: hicolor-icon-theme
%if %{corepilot_compat}
Requires: libc.so.6(GLIBC_2.35)(64bit)
Requires: libgbm.so.1()(64bit)
Requires: libudev.so.1()(64bit)
Requires: libGL.so.1()(64bit)
Requires: fontconfig
Requires: shared-mime-info
Requires: gsettings-desktop-schemas
%else
Requires: (libgtk-4-1 >= 4.22 or gtk4 >= 4.22)
Requires: (libadwaita-1-0 >= 1.9 or libadwaita >= 1.9)
Requires: (libglib-2_0-0 >= 2.88 or glib2 >= 2.88)
Requires: libdisplay-info.so.@DISPLAY_INFO_ABI@()(64bit)
%endif
Requires: libdrm.so.2()(64bit)
Requires: libEGL.so.1()(64bit)
Requires: libX11.so.6()(64bit)

%description
CorePilot provides a GTK desktop client, a hardware monitoring and profile
service, and a GPU control service. Run corepilot-setup as root to grant
the desktop account access and enable the services.

%install
mkdir -p "%{buildroot}"
cp -a -- "$COREPILOT_PACKAGE_PAYLOAD/." "%{buildroot}/"

%files
%defattr(-,root,root,-)
/opt/corepilot
/usr/bin/corepilot
/usr/bin/corepilot-setup
/usr/lib/systemd/system/corepilot.service
/usr/lib/systemd/system/corepilot-gpu.service
/usr/share/applications/io.corepilot.CorePilot.desktop
/usr/share/icons/hicolor/scalable/apps/corepilot.svg
/usr/share/icons/hicolor/scalable/apps/io.corepilot.CorePilot.svg
/usr/share/polkit-1/actions/io.corepilot.CorePilot.gpu.policy
