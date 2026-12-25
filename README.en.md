# CorePilot 3.7.0

[简体中文](README.md) · [User guide](GUIDE.en.md)

CorePilot is a Linux desktop app for monitoring your computer and adjusting its performance. Save processor, graphics and fan settings in a profile and switch profiles from the system tray.

![CorePilot dashboard](docs/dashboard.png)

## Install

You need 64-bit Linux on an x86 computer, systemd, Python 3.11 or later, PyGObject, PyCairo, GTK 4.22 or later and Libadwaita 1.9 or later. The first installation builds the graphics service with Rust and Cargo and needs an internet connection.

To build from source, also install Git, curl, C and C++ compilers, Clang, libclang, CMake, pkg-config, gettext, blueprint-compiler and the GLib build tools. Install the development packages for GTK, Libadwaita, GLib, Ministream and libdisplay-info. The optional KDE Plasma panel uses Qt 6 Quick, QML, Wayland and LayerShellQt.

If you are updating CorePilot, quit it from the tray first. Open a terminal in the extracted folder and run these commands as your desktop user.

```sh
./install.sh
~/.local/bin/corepilot
```

The installer uses `sudo` to set up the system services. After installation, open CorePilot from the application menu as your regular user. If the matching service version is already installed, use `./install.sh --client-only` to update just the app.

On the first installation, CorePilot imports an existing administrator-owned LACT configuration. Once the new graphics service starts successfully, the installer disables the previous LACT service.

## Get started

- Press `Ctrl+9` to open Preferences. In the first row, choose English under 界面语言 and click 重新启动 (Restart). CorePilot remembers your choice. Press `F1` for help in the selected language.
- Open [Device information](docs/devices.png) for hardware details and [Resources](docs/resources.png) for live graphs.
- Click the profile name in the bottom left corner to switch profiles or save your current settings. Set up [automatic switching](docs/rules.png) based on power source, temperature, time or running apps.
- Open [Quick settings](docs/quick-plasma.png) to change fan speeds temporarily. By default there is no time limit. Restore the previous values manually or disconnect from the service.
- On supported devices, you can edit [graphics curves](docs/gpu-curve.png) and [keyboard lighting](docs/lighting.png). Processor controls target the Intel Core i7-11800H. The Dell G15 5511 supports fan control and four lighting zones.

CorePilot takes over power management while connected, including when it runs in the tray. Press `Ctrl+Q` to quit. When the last client disconnects, the system resumes the power services that were running before.

## Memory settings

Open Device information to compare the rated and configured memory speeds. The current BIOS memory settings are read-only. Under [Firmware](docs/firmware.en.png), edit and save a [draft](docs/memory-editor.en.png), then choose Export RU guide. Follow the guide to make the changes manually in RU.EFI. This feature supports the Dell G15 5511 with BIOS 1.29.0.

## Settings and help

Profiles and preferences are stored in `~/.config/corepilot/settings.json`. If the app cannot connect, check the services with `systemctl status corepilot.service corepilot-gpu.service`.

CorePilot uses the [GPL-3.0-only license](LICENSE). Its components include [Mission Center](https://gitlab.com/mission-center-devs/mission-center), [LACT](gpu/LICENSE.LACT), [libcpuid](LICENSE.libcpuid) and [undervolt](LICENSE.undervolt). See [build instructions and credits in Chinese](BUILD.md) for source links and tests.
