# CorePilot AppImage

Run the packager on the same x86_64 distribution used to build the stage. With Ubuntu 26.04, the packaging tools are `squashfs-tools`, `binutils`, `patchelf`, `curl`, `ca-certificates` and `libglib2.0-bin`. Keep the GTK 4, Libadwaita and monitor dependencies used to build the staged client installed in the build environment. `pkg-config` with `libgdk-pixbuf-2.0-dev`, `librsvg2-common`, `adwaita-icon-theme`, `gsettings-desktop-schemas` and `shared-mime-info` provide additional loaders and desktop assets when available.

```sh
packaging/appimage.sh build/packages/root build/packages/CorePilot-x86_64.AppImage
build/packages/CorePilot-x86_64.AppImage --appimage-extract-and-run --version
```

The packager uses the x86_64 AppImage Type 2 runtime from release `20251108` and checks its SHA-256 against the published asset digest. Set `COREPILOT_APPIMAGE_RUNTIME` to a previously downloaded copy for an offline build. The same check applies to that file. [Upstream runtime release](https://github.com/AppImage/type2-runtime/releases/tag/20251108)

The image includes the GTK client, bundled shared libraries, monitor, guides and desktop resources. The host provides glibc, the graphics stack and device services. GTK versions that use Glycin also use the host's matching `glycin-loaders` and sandbox. The glibc compatibility floor is set by the build environment and the staged binaries.

The optional Plasma panel uses the host's Qt 6 and KDE libraries, platform plugin and QML modules. On KDE the launcher checks for these dependencies before selecting the panel. The GTK panel handles other sessions and missing Qt components. Set `COREPILOT_APPIMAGE_GTK_ONLY=1` to select the GTK panel explicitly.
