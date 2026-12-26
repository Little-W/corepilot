# CorePilot

[简体中文](README.md) · [Download the latest release](https://github.com/Little-W/corepilot/releases/latest) · [User guide](GUIDE.en.md) · [Build and test instructions in Chinese](BUILD.md)

CorePilot lets you monitor and tune your Linux computer. Save processor, graphics, fan and keyboard lighting settings in one profile. Set up rules to switch automatically to a gaming profile when you launch a game or to a battery saver profile when you unplug your laptop.

**Hardware features have been tested only on a Dell G15 5511.** The test system had an Intel Core i7-11800H, an NVIDIA GeForce RTX 3060 Laptop GPU, motherboard `0YC2KJ` and BIOS version `1.29.0`.

![CorePilot overview with clock speed, temperature, power draw, load and readings for each core](docs/dashboard.en.png)

[Light theme](docs/light.en.png) · [Narrow window](docs/narrow.en.png) · [Compact view](docs/compact.en.png) · [KDE Plasma quick settings](docs/quick-plasma.en.png)

Screenshots show example profiles and include simulated sensor readings and workload graphs.

## Install

### Linux x86-64 packages

Download a package for your system and the matching `SHA256SUMS` file from [GitHub Releases](https://github.com/Little-W/corepilot/releases/latest). In the download directory, run `sha256sum --ignore-missing -c SHA256SUMS` and check that it reports `OK` for your package.

| Format | How to install or run |
| --- | --- |
| Compatibility DEB | On Ubuntu 22.04 or 24.04, run `sudo apt install ./corepilot-compat_*_amd64.deb` |
| Native DEB | On Ubuntu 26.04 or a compatible distribution, run `sudo apt install ./corepilot_*_amd64.deb` |
| RPM | Replace `filename.rpm` with the downloaded file in `sudo dnf install ./filename.rpm` on Fedora or `sudo zypper install ./filename.rpm` on openSUSE |
| AppImage | Run `chmod +x ./*.AppImage`, then `./CorePilot-*-linux-x86_64.AppImage`. Append `--appimage-extract-and-run` if FUSE is unavailable |
| tar.gz | Extract the `opt/` and `usr/` trees for manual deployment or distribution packaging |

Install one variant of the DEB, RPM or tar.gz package. The native build uses the system's GTK 4.22, Libadwaita 1.9 and GLib 2.88 or later. For older distributions with glibc 2.35 or later, choose the file marked `compat`. It bundles the desktop libraries and uses the GTK quick panel when the private loader is active.

DEB and RPM packages include the desktop client and both system services. After installing, run `sudo corepilot-setup` from the desktop account that will control the hardware. The setup command grants access to one user and enables both services. Resolve any existing local CorePilot units or standalone `lactd.service` before setup.

The AppImage includes the desktop client and monitor and selects the runtime based on the system glibc version. Move the image to a permanent location before enabling automatic startup.

#### Install system services for the AppImage

Hardware tuning requires the CorePilot system services. Download the DEB or RPM matching the AppImage version from the same [GitHub Release](https://github.com/Little-W/corepilot/releases/latest). The package includes the desktop client and both system services; you can continue to launch the desktop client from the AppImage. The following commands use version 3.8.1 as an example. In the download directory, choose the install command for your distribution:

```sh
# Ubuntu 22.04 or 24.04
sudo apt install ./corepilot-compat_3.8.1_amd64.deb

# Fedora
sudo dnf install ./corepilot-compat-3.8.1-1.x86_64.rpm

# openSUSE
sudo zypper install ./corepilot-compat-3.8.1-1.x86_64.rpm
```

After installation, run these commands from your regular desktop account to grant it access and start the services:

```sh
sudo corepilot-setup
systemctl status corepilot.service corepilot-gpu.service
```

Resolve any existing local CorePilot units or standalone `lactd.service` before running setup. See the [deployment instructions in Chinese](BUILD.md#安装包与系统服务) for details.

For development builds, download the `CorePilot-linux-x86_64` archive from a successful [GitHub Actions run](https://github.com/Little-W/corepilot/actions/workflows/linux.yml). It contains all four formats and their checksums.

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

## Hardware monitoring and tuning

The overview charts and meters change with the selected tab. **Performance** shows load, clock speed and temperature for each core. [Cooling](docs/thermals.en.png) shows fan speeds and how far each core is from its maximum junction temperature. **Graphics** tracks GPU load, video memory usage and power draw. [System](docs/system.en.png) tracks memory, swap and root filesystem usage. Used memory is total memory minus available memory.

- **Processor controls** use `intel_pstate` and CPUFreq to manage Turbo Boost, performance limits and energy performance preference (EPP). The power page shows the long-term (PL1) and short-term (PL2) limits for MSR and MMIO separately. When firmware permits, CorePilot uses the Intel OC Mailbox (MSR `0x150`) to adjust voltage offsets for individual domains.
- **The graphics service** uses LACT for GPU monitoring and curve editing. You can enable NVIDIA Dynamic Boost per profile to let `nvidia-powerd` manage power allocation. Check the active power limit in [GPU details](docs/gpu-info.en.png).
- **Cooling and lighting** use Alienware WMI and the AW-ELC controller, respectively. G mode selects the performance thermal profile and boosts both fans. You can also adjust the CPU and GPU fans independently and set colors, brightness and effects for four keyboard zones.

### Memory and BIOS

Select a DIMM slot in [Memory](docs/modules.en.png) to compare module specifications, current timings and the settings stored by the BIOS.

| Data | Source and meaning |
| --- | --- |
| Module specifications | SMBIOS Type 17 reports capacity, rated speed and the speed configured at boot for each slot. Both speeds are in MT/s. |
| Current timings | CorePilot reads the memory controller registers through the Intel integrated GPU’s MCHBAR mirror and decodes `tCL`, `tRCD`, `tRP`, `tRAS` and `tCWL` per channel. If the timings match across channels, the page shows one set of values. |
| Saved BIOS settings | The UEFI variable `SaSetup` stores the system-wide memory speed limit, gear mode and timings. With automatic settings, firmware selects values during memory training at boot. Check current timings to see the result. |

Open [Diagnostics → BIOS registers](docs/bios-registers.en.png) (`Ctrl+B`) for register addresses, raw values, bit field descriptions and the requirements for voltage and frequency tuning. Select [UEFI forms · IFR](docs/ifr.en.png) to inspect local firmware or import a Setup module, HII packages or an IFRExtractor verbose dump. Search for a setting to find its form, offset within the variable store, available values and visibility conditions.

Save a [memory draft](docs/memory-editor.en.png) in [Firmware](docs/firmware.en.png) and click **Export RU guide**. CorePilot [checks the model, motherboard, BIOS version and memory settings table](GUIDE.en.md#memory-settings) and lists the byte offsets, original values and target values in `SaSetup`. Use the guide to verify and apply the changes manually in RU.EFI.

## Settings and help

CorePilot stores profiles and preferences in `~/.config/corepilot/settings.json` by default. If the app cannot connect, check both services with the following command.

```sh
systemctl status corepilot.service corepilot-gpu.service
```

CorePilot uses the [GNU General Public License](LICENSE). It includes components from [Mission Center](https://gitlab.com/mission-center-devs/mission-center), [LACT](gpu/LICENSE.LACT), [libcpuid](LICENSE.libcpuid) and [undervolt](LICENSE.undervolt). See [credits and sources in Chinese](BUILD.md#许可与技术资料).
