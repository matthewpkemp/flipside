# The binaries are stripped at link time (see Cargo.toml), so there's no debuginfo to ship.
%global debug_package %{nil}

Name:           flipside
Version:        %{version}
Release:        1%{?dist}
Summary:        Flip your monitor and its KVM between computers (DDC/CI)
License:        MIT
URL:            https://github.com/matthewpkemp/flipside
Source0:        %{name}-%{version}.tar.gz
BuildRequires:  cargo, rust, gcc, make, systemd-rpm-macros, pkgconfig(xkbcommon), pkgconfig(wayland-client)
Requires:       systemd-udev
Recommends:     pulseaudio-utils
Obsoletes:      dellkvm < 0.7.0
Provides:       dellkvm = %{version}-%{release}

%description
Switch a shared Dell monitor and its built-in KVM from your Linux computer
over DDC/CI: a CLI, a background service and a COSMIC panel applet.

%prep
%autosetup

%build
make all

%install
make install DESTDIR=%{buildroot} PREFIX=/usr UDEVDIR=%{_udevrulesdir}

%post
modprobe i2c-dev >/dev/null 2>&1 || :
udevadm control --reload >/dev/null 2>&1 || :
udevadm trigger -s i2c-dev >/dev/null 2>&1 || :
systemctl --global enable flipside.service >/dev/null 2>&1 || :

%preun
if [ $1 -eq 0 ]; then systemctl --global disable flipside.service >/dev/null 2>&1 || :; fi

%files
%{_bindir}/flipside
%{_bindir}/cosmic-applet-flipside
%{_udevrulesdir}/70-flipside.rules
/usr/lib/modules-load.d/flipside.conf
%{_userunitdir}/flipside.service
%{_datadir}/applications/io.github.flipside.desktop
%{_datadir}/applications/io.github.flipside.CosmicApplet.desktop
%{_datadir}/icons/hicolor/scalable/apps/io.github.flipside.svg
%{_datadir}/metainfo/io.github.flipside.metainfo.xml
%doc %{_datadir}/doc/flipside/README.md
%{_datadir}/doc/flipside/copyright
%license %{_datadir}/licenses/flipside/LICENSE
