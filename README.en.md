# CorePilot

[简体中文](README.md) · [User guide](GUIDE.en.md) · [Build and test instructions in Chinese](BUILD.md)

CorePilot lets you monitor and tune your Linux computer. Save processor, graphics, fan and keyboard lighting settings in one profile. Set up rules to switch automatically to a gaming profile when you launch a game or to a battery saver profile when you unplug your laptop.

![CorePilot overview with clock speed, temperature, power draw, load and readings for each core](docs/dashboard.en.png)

[Light theme](docs/light.en.png) · [Narrow window](docs/narrow.en.png) · [Compact view](docs/compact.en.png) · [KDE Plasma quick settings](docs/quick-plasma.en.png)

## Install

### Linux x86-64 packages

Open a successful [GitHub Actions run](https://github.com/Little-W/corepilot/actions/workflows/linux.yml), download and extract `CorePilot-linux-x86_64`, then run `sha256sum -c SHA256SUMS` in the extracted directory.

| Format | How to install or run |
| --- | --- |
| DEB | On Ubuntu 26.04 or a compatible distribution, run `sudo apt install ./corepilot_*_amd64.deb` |
| RPM | Use `sudo dnf install ./corepilot-*.x86_64.rpm` on Fedora or `sudo zypper install ./corepilot-*.x86_64.rpm` on openSUSE |
| AppImage | Run `chmod +x ./*.AppImage`, then `./CorePilot-*-linux-x86_64.AppImage`. Append `--appimage-extract-and-run` if FUSE is unavailable |
| tar.gz | Extract the `opt/` and `usr/` trees for manual deployment or distribution packaging |

DEB and RPM packages include both system services. After installing, run `sudo corepilot-setup` from the desktop account that will control the hardware. The setup command grants access to one user and enables both services. Resolve any existing local CorePilot units or standalone `lactd.service` before setup.

AppImage provides the desktop client and monitor. Hardware tuning requires the system services. Move the image to a permanent location before enabling automatic startup.

### Build from source

CorePilot runs on x86-64 Linux desktops with systemd. Install the [build dependencies](GUIDE.en.md#system-requirements) first. The initial build needs an internet connection. Run these commands as your regular desktop user.

```sh
git clone https://github.com/Little-W/corepilot.git
cd corepilot
./install.sh
~/.local/bin/corepilot
```

The installer uses `sudo` to set up the hardware and graphics services. Both start at boot. After installation, open CorePilot from the application menu. If an administrator has configured LACT, the installer imports those settings on first install and disables the old LACT service once the CorePilot graphics service is running.

- To **start in the tray at sign-in**, run `./install.sh --autostart` during installation or turn on **Start CorePilot at sign-in** under **Preferences → Desktop**.
- To **update**, press `Ctrl+Q` to quit CorePilot. Run `git pull --ff-only` and `./install.sh` in the project directory. If the matching system services are already installed, use `./install.sh --client-only` to update just the desktop app.
- To **switch to English**, press `Ctrl+9` to open Preferences. Choose **English** in the first row and click the highlighted restart button. Press `F1` to open the guide in your chosen language.

## Set up a profile

| Profiles | Four-zone keyboard lighting |
| --- | --- |
| [![Saved profiles with the active profile marked](docs/profiles.en.png)](docs/profiles.en.png) | [![Keyboard preview with a different color for each zone](docs/lighting.en.png)](docs/lighting.en.png) |

1. Open [Device information](docs/devices.en.png) for hardware details and [Resources](docs/resources.en.png) for live graphs. Pin the sidebar to keep it open in a narrow window.
2. Adjust [processor speed](docs/frequency.en.png), [power and temperature limits](docs/power.en.png), the [graphics curve](docs/gpu-curve.en.png) or [fan settings](docs/cooling.en.png). Try the settings before you keep them.
3. Click the profile name at the bottom left and choose [Save current settings as a profile](docs/save-profile.en.png). Create a new profile or replace an existing one. Replacing a profile keeps its name and switching rules.
4. In [Automatic switching](docs/rules.en.png), choose a profile and add conditions. For games running under Wine or Proton, enter the file name of the game executable. You can also switch by power source, time, temperature or battery level. Turn rules back on after editing them.

Select a profile in the main window or the system tray to apply it immediately. Expand a profile to enable `Prevent automatic sleep and screen locking` for that profile. In quick settings, drag either fan slider and release it to apply the change. By default, the fan settings stay in effect until you select `Restore`, a rule switches profiles or you quit CorePilot.

CorePilot manages power while connected to its system service, including while running in the tray. When the last client exits, the system resumes the power services that were running before.

## Hardware support

Available controls depend on the hardware, drivers and firmware. Processor tuning targets the Intel Core i7-11800H. The Dell G15 5511 supports G mode, two fan controls and four keyboard lighting zones. On supported laptops, you can enable NVIDIA Dynamic Boost per profile and check the active power limit in [GPU details](docs/gpu-info.en.png). Screenshots show example profiles and readings.

Open [Memory](docs/modules.en.png) to compare each module’s rated speed with the speed reported at startup. **Current BIOS memory settings are read-only.** On [supported firmware](GUIDE.en.md#memory-settings), open [Firmware](docs/firmware.en.png), edit and save a [memory draft](docs/memory-editor.en.png), then click **Export RU guide**. Follow the guide to make the changes manually in RU.EFI.

## Settings and help

CorePilot stores profiles and preferences in `~/.config/corepilot/settings.json` by default. If the app cannot connect, check both services with the following command.

```sh
systemctl status corepilot.service corepilot-gpu.service
```

CorePilot uses the [GNU General Public License](LICENSE). It includes components from [Mission Center](https://gitlab.com/mission-center-devs/mission-center), [LACT](gpu/LICENSE.LACT), [libcpuid](LICENSE.libcpuid) and [undervolt](LICENSE.undervolt). See [credits and sources in Chinese](BUILD.md#许可与技术资料).
