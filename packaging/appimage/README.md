# CorePilot AppImage

## System services

Hardware tuning requires the CorePilot system services. Download the DEB or RPM matching the AppImage version from the same [GitHub Release](https://github.com/Little-W/corepilot/releases/latest). The package installs the desktop client and both system services. You can continue to launch the client from the AppImage. For version 3.8.1, choose the install command for your distribution in the download directory:

```sh
# Ubuntu 22.04 or 24.04
sudo apt install ./corepilot-compat_3.8.1_amd64.deb

# Fedora
sudo dnf install ./corepilot-compat-3.8.1-1.x86_64.rpm

# openSUSE
sudo zypper install ./corepilot-compat-3.8.1-1.x86_64.rpm
```

Run the following commands from the regular desktop account to grant it access and start the services:

```sh
sudo corepilot-setup
systemctl status corepilot.service corepilot-gpu.service
```

Resolve existing local CorePilot units or a standalone `lactd.service` before setup; see the [deployment instructions in Chinese](../../BUILD.md#安装包与系统服务).

## Building

Run the packager on the same x86_64 distribution used to build the stage. With Ubuntu 26.04, the packaging tools are `squashfs-tools`, `binutils`, `patchelf`, `curl`, `ca-certificates` and `libglib2.0-bin`. Keep the GTK 4, Libadwaita and monitor dependencies used to build the staged client installed in the build environment. `pkg-config` with `libgdk-pixbuf-2.0-dev`, `librsvg2-common`, `adwaita-icon-theme`, `gsettings-desktop-schemas` and `shared-mime-info` provide additional loaders and desktop assets when available.

```sh
packaging/appimage.sh build/packages/root build/packages/CorePilot-x86_64.AppImage
build/packages/CorePilot-x86_64.AppImage --appimage-extract-and-run --version
```

The packager uses the x86_64 AppImage Type 2 runtime from release `20251108` and checks its SHA-256 against the published asset digest. Set `COREPILOT_APPIMAGE_RUNTIME` to a previously downloaded copy for an offline build. The same check applies to that file. [Upstream runtime release](https://github.com/AppImage/type2-runtime/releases/tag/20251108)

The packager records the highest glibc ABI required by the staged client, helpers and bundled desktop libraries. Hosts meeting that requirement use their own glibc. Older glibc hosts, such as Ubuntu 22.04 with glibc 2.35, use the matching private loader and libraries from the build machine. The loader receives a per-executable library search path for the client, monitor and CPUID helper. Host commands launched by the client keep their native loaders.

Use this command to test the private loader on a newer host.

```sh
COREPILOT_APPIMAGE_FORCE_GLIBC=1 build/packages/CorePilot-x86_64.AppImage --appimage-extract-and-run --version
```

The extracted desktop tree can also be installed and launched directly through its `AppRun`. The directory layout must remain intact. `COREPILOT_CLIENT_DIR` points to the selected client directory. The private launch also sets `COREPILOT_RELAUNCH` to `AppRun`. `COREPILOT_BIN` points to the AppImage when running one, or to `AppRun` when running the extracted tree.

The package includes the Vulkan loader when required by GTK. The host provides the graphics drivers, hardware services and matching Glycin loaders for GTK versions that use Glycin. The private runtime supports the glibc ABI of the bundled executables and libraries. Kernel and graphics compatibility still depend on the build and target systems.

The optional Plasma panel uses the host's Qt 6 and KDE libraries, platform plugin and QML modules. On KDE the launcher checks for those dependencies before selecting the panel. With the private loader it uses the GTK panel and keeps the host Qt stack separate. Set `COREPILOT_APPIMAGE_GTK_ONLY=1` to select the GTK panel on newer hosts as well.

The build records the packaged glibc version and available distribution source package identifier under `usr/share/licenses/glibc`. Distribution notices for the private glibc, libudev, libsystemd and Vulkan loader accompany the respective libraries.
