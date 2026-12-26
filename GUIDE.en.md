# CorePilot user guide

[Installation](README.en.md) · [中文使用指南](GUIDE.md)

## System requirements

CorePilot runs on x86-64 Linux with systemd. The desktop client and monitor use GTK 4.22, Libadwaita 1.9 and GLib 2.88 or later. The AppImage and compatibility packages bundle these libraries. On Ubuntu 22.04 or 24.04, choose the DEB marked `compat`. The hardware and GPU services are included in the DEB and RPM packages.

To build from source, install Git, curl, Rust, Cargo, C and C++ compilers, Clang, libclang, CMake, pkg-config, gettext, Blueprint Compiler and the GLib build tools. The monitor build uses Python 3 with GObject introspection. Install the development packages for GTK, Libadwaita, GLib, GBM, DRM, udev and libdisplay-info. The first build downloads dependencies.

The optional KDE Plasma panel needs the development packages for Qt 6 Quick, QML, Wayland, LayerShellQt and KWindowSystem. It uses Plasma Components, Kirigami, KSvg and the KWindowSystem Wayland plugin. CorePilot uses the GTK panel when the Plasma panel is unavailable.

## Getting started

Open CorePilot from the desktop application menu. Choose a page in the sidebar. Press `F9` or click the top left button to show or hide the sidebar.

Click the pin at the top of the sidebar to keep it beside the page when you narrow the window. Click again to let it collapse automatically. CorePilot remembers your choice. You can also change it in `Preferences` under `Appearance`.

To start CorePilot in the system tray when you sign in, open `Preferences` and turn on `Start CorePilot at sign-in` under `Desktop`.

CorePilot starts in Chinese by default. Press `Ctrl+9` to open Preferences. In the first row, select English under `Language` and click `Restart`. Finish any edits, tests or recordings first. Your profiles and custom names stay the same.

The gauge in the title bar opens the profile menu. The round record button starts or stops recording sensor readings. Press `F1` to open this guide.

[Overview](docs/dashboard.en.png) · [Light theme](docs/light.en.png) · [Narrow window](docs/narrow.en.png) · [Compact view](docs/compact.en.png)

## Power management

CorePilot asks its system service to manage power at startup. Hover over the status at the bottom of the sidebar to see which services are paused. If the request fails, click the button beside the status to retry.

Power management continues in the tray. Choose Quit or press `Ctrl+Q` to exit. When the last client disconnects, the service restarts the previous power managers, which may change processor and fan settings.

Turn on `Monitor only` in Preferences to pause manual adjustments and automatic switching while readings continue. Linux still manages sleep, screen brightness and thermal protection.

## Try and restore settings

1. Save your work. Click the profile name at the bottom left and choose `Save current settings as a profile`.
2. Edit processor speed, power, voltage, cooling or keyboard settings. Click `Apply` to review changes from all these pages together.
3. Click `Try changes`. If the system runs well, click `Keep` within 25 seconds. To go back, click `Restore`, press `Esc` or let the timer expire.
4. Use `Undo last change` to go back one step, or choose `Restore startup settings` from the profile menu to return to the values CorePilot first read.

The system service runs the timer and tries to restore unconfirmed settings when the client disconnects or the service stops normally. It preserves changes made by other programs. A freeze, power loss or hardware error can prevent recovery.

## Monitor the system

Overview has four tabs. Switching tabs updates the gauges, chart and bars together. The chart menu lists only the four metrics on the current tab and remembers your selection for each tab.

- **Performance** shows load per physical core, followed by the load percentage, frequency and temperature.
- **Cooling** shows each core’s temperature relative to its maximum junction temperature. Headroom is the remaining temperature difference in degrees Celsius.
- **Graphics** shows GPU active time, requested clock, estimated shared memory usage and actual clock for integrated Intel graphics. For a discrete GPU, it shows GPU load, power, VRAM usage and core clock. On systems with multiple GPUs, use the selector here or in Cooling to switch devices.
- **System** shows physical memory, swap, root filesystem usage and battery charge. Used memory is total memory minus available memory.

Select a gauge and choose a 60-second or 5-minute chart. Hover over the line to see the time and value. Some readings, including package power, need two samples.

Expand [Resources](docs/resources.en.png) to see processor, memory, storage, network and graphics activity. Right-click a chart for display options, such as showing each logical processor separately. Open Monitor settings from the main menu for more options.

Use Processes to find and inspect running programs. Services shows user and system services and their logs. Save your work before ending a process or stopping a service.

In [Threads and limits](docs/threads.en.png), C0 shows active time and C-states show idle time. VID is the requested voltage. DTS shows how many degrees remain before the maximum junction temperature. `Clear history` resets session statistics. The hardware log may include earlier events.

## Device information

Press `Ctrl+8` or choose Device information above a resource chart. Select a tab, then use the buttons at the top right to refresh or copy its details.

- [CPU and cache](docs/devices.en.png) show processor groups, logical processors, supported instructions and shared caches.
- [Board](docs/board.en.png) shows the computer model, chipset, BIOS and slots. In [Memory](docs/modules.en.png), select a slot to see the module's capacity, rated speed and configured speed. Linux may report less usable memory than the installed capacity.
- [GPU](docs/gpu-info.en.png) identifies each device by PCI address. Inspect [clock speeds and voltages](docs/clocks.en.png), sensors, displays and running programs. Search Vulkan features or extensions by name. Copying includes matches on every page.
- System shows the kernel, desktop, uptime and memory use. Power shows the power source, battery, charging limits, fans and processor power policy.

## Profiles

The bottom-left corner shows the matching profile, or `Custom` if none matches. If several match, CorePilot prefers the last profile you applied.

1. Open [Profiles](docs/profiles.en.png), click `New profile` and enter a name.
2. In the [profile editor](docs/editor.en.png), select the groups to save. Leave a group unchecked to keep its current values when you switch. Turn off `Save only existing and edited settings` to include every setting in a selected group.
3. Choose a graphics profile if needed, then click `Save`. To save pending edits from a tuning page, use `Save edits to a profile` in the bottom bar.
4. Choose a profile from the sidebar, title bar, Profiles page or tray. The profile takes effect immediately.

Choose [Save current settings as a profile](docs/save-profile.en.png) to save the active settings you can change. During a temporary fan adjustment, CorePilot saves the previous fan settings. Select `New profile` or choose `Replace existing` and select a profile from the list. Click `Continue`, check the name and click `Replace`. The profile keeps its name and switching rules. Editing, renaming or replacing a profile keeps automatic switching on or off as you set it.

Under Manage, choose `Export all profiles and switching rules` to make a backup. Use `Import profiles` to restore it, then check the rules before enabling them.

Expand or edit a profile in Profiles and enable `Prevent automatic sleep and screen locking`. While that profile is active, CorePilot asks the desktop to keep the screen on and prevent automatic sleep. Turning the switch off, switching to a profile with the option disabled, or quitting CorePilot releases both requests. You can still lock the screen or suspend manually.

On supported Dell G15 5511 laptops, you can set the gaming profile’s `GPU temperature target` to 87 °C. The graphics profile controls the voltage and frequency curve separately.

## Automatic switching

Test each profile manually first. Automatic switching applies profiles without asking for confirmation.

When CorePilot switches profiles automatically, a desktop notification shows the new profile and what triggered the change. Click it to view your profiles. To turn these alerts off, open Preferences and turn off Notifications.

1. Open [Automatic switching](docs/rules.en.png), click `Add rule` and choose a profile. You can combine a program, power source, time range and sensor reading. All conditions must match.
2. CorePilot checks only your processes. Linux program names are case-sensitive. For games running under Wine or Proton, enter the game executable, such as HTGame.exe for Neverness to Everness. A time range can cross midnight, for example 22:00 to 07:00.
3. Set the duration and `Reset gap`. For example, require a temperature of at least 85 °C for 5 seconds. With a gap of 3 °C, the rule clears at 82 °C.
4. Arrange rules by priority and turn on `Enable rules`. CorePilot checks alerts first, then rules from top to bottom, then the power source.
5. Under `If no conditions match`, choose `Restore the previous profile`. When the last matching game exits, CorePilot restores the settings you used before starting the game. Any other active rules take priority for the settings they control.

Turn on `Enable rules` again after editing the rules. Switching continues in the tray and pauses when you quit. To keep a manual selection, choose `Pause automatic switching` in the tray. If the sidebar shows `Auto switching paused`, open Automatic switching and turn off `Pause automatic switching` to resume.

## System tray and quick settings

Left-click the CorePilot tray icon to open the main window or bring it to the front. Middle-click the icon to hide the active window in the tray. Right-click for profiles and recording. In Preferences, use `Tray icon` to display a live reading and `Show power icon` to add a second icon.

Click the power icon, press `Ctrl+Shift+P` or run `corepilot --quick`. Select a profile card or choose a profile from `Custom profiles` to apply it immediately. On KDE Plasma, the pin keeps the panel open.

Drag either fan slider and release it to apply the change. Under `Duration`, choose `No limit` (the default), 5, 15 or 30 minutes. Closing the panel keeps the setting active. Changing the duration restarts the timer.

Click `Restore` to end temporary fan control early. The service also restores the previous fan settings when the timer ends, a rule switches profiles or the client disconnects. It then applies any fan settings in the new profile.

[KDE Plasma panel](docs/quick-plasma.en.png) · [GTK panel](docs/quick-power.en.png)

## Processor speed

CorePilot supports processor tuning on the Intel Core i7-11800H. Available controls depend on the firmware and Linux drivers.

On [Processor speed](docs/frequency.en.png), turbo ratios run from one active core to all cores. Each ratio must be no higher than the one to its left. CorePilot checks the maximum ratio and the number of extra steps the processor allows. On an i7-11800H with four extra steps, you can select up to 50× with one or two active cores and 46× with eight. System requests, temperature, current and power limits affect actual speeds.

On the Dell G15 5511 with an i7-11800H and BIOS 1.29.0, open BIOS registers, select `UEFI forms · IFR` and search for `8-Core Turbo Ratio Limit Ratio (TRLR) Override`. The form path is `Power & Performance → CPU - Power Management Control → View/Configure Turbo Options`. Dell's public F2 setup menu lists the Intel Turbo Boost switch and omits ratio settings for different active core counts. [Dell G15 5511 service manual](https://www.dell.com/support/manuals/en-us/g-series-15-5511-laptop/dell-g15-5511-service-manual/system-setup-options?guid=guid-bffa76a3-0626-42e1-9867-8ebfc7bda0dd&lang=en-us)

1. The original ratios with one through eight active physical cores were `46 / 46 / 45 / 45 / 45 / 44 / 43 / 42`. Hardware testing confirmed that the eight-core ratio can be raised from 42× to 43× with the other ratios unchanged. Setting the eight-core ratio to 44× requires a seven-core ratio of at least 44×. Starting from the original ratios, CorePilot also raises the seven-core ratio to 44×. Review all eight ratios in the `Apply hardware settings` dialog before submitting.
2. Pause automatic switching for the manual test. Click `Apply`, select `Try changes`, then click `Keep` within 25 seconds. Press `Ctrl+B` to open BIOS registers, press `F5` to refresh and search for `0x1AD`. Changing only the eight-core ratio from 42× to 43× produces `0x2B2B2C2D2D2D2E2E`. Expand the register to see each ratio.
3. `Keep` retains the runtime ratios without writing to BIOS firmware. Automatic switching can apply the ratios saved in the next profile. To reapply the target ratios after reboot and sign-in, save them in a profile and assign it to the appropriate automatic switching rules.

Speed Shift sets a performance range in percent. Choose an energy preference preset or enter a value from 0 to 255. Energy bias ranges from 0 to 15. Lower values favor performance. Set clock modulation to 100% to turn it off.

## Power and heat

On [Power and heat](docs/power.en.png), PL1 sets the sustained power limit and PL2 sets the short-term limit. Both range from 1 to 150 W. Keep PL1 at or below PL2.

The processor limits and the additional power limits can both take effect. Use `Copy processor limits` to give both sets the same PL1 and PL2 values. The hardware rounds time windows to supported values. Changing the additional limits may disable kernel power notifications. Restoring the limits cannot re-enable those notifications.

Power weights range from 0 to 31. A higher weight gives that component higher priority when the processor cores and integrated graphics share power. Set the temperature at which the processor should start reducing speed.

## Voltage

Open Voltage to adjust offsets for the processor cores, cache, integrated graphics and system agent. Enter a value from −200 to +50 mV. The processor uses steps of about 0.98 mV. Positive values raise the voltage and can increase heat and power use. Negative values lower the voltage and can cause calculation errors if set too low. Enter 0 to clear an offset. Check the reading after applying your changes.

## Cooling

On supported Dell laptops, use the `G mode` switch in [Cooling](docs/cooling.en.png). Turning it on sets both fan boosts to 100. You can then adjust each fan separately. Turning it off selects balanced cooling. The profile editor can save G mode and both fan boosts in the same performance profile.

The built-in processor and graphics fans each accept boost values from 0 to 255. At 0, firmware regulates that fan automatically in the current mode. `Clear boosts` sets both to 0. On the Dell G15 5511, a boost of 100 reaches full speed, and `Full speed` sets both boosts to 100. Use the measured revolutions per minute (RPM) in each row to check that fan’s actual speed.

## Keyboard lighting

1. In [Keyboard lighting](docs/lighting.en.png), set the keyboard backlight above zero. Click `Apply`, try the change and click `Keep`. Lighting brightness controls the intensity of the four zones separately from the backlight level.
2. Select a zone in the keyboard preview. Choose an effect, colors and step time. Use `Copy to all zones` for a uniform effect, such as [steady white](docs/white.en.png).
3. For the first setup, click `Set initial lighting…` and confirm with `Set lighting`. The controller cannot read back the previous colors, so this replaces them. Later changes use `Apply` and `Keep`.

Click `Resend` to repeat the last successful lighting command for this connection. Set up lighting again after restarting or reconnecting the device.

## Graphics

On supported laptops, install the NVIDIA driver’s `nvidia-powerd.service` and enable NVIDIA Dynamic Boost in a performance profile. CorePilot requests extra graphics power while the profile is active and releases the request when you switch to a profile with boost off. NVIDIA shares power between the processor and graphics card according to load and the available power budget. Device information shows actual power use, the limit in effect and the highest limit the driver reports.

Open [Graphics](docs/gpu.en.png) and select a device. Use `Device info` for specifications and Monitor for live readings. For supported AMD devices, open Clocks and power and select `Show all performance states` to edit intermediate levels. Intel integrated graphics use the clock range reported by the driver.

For Intel integrated graphics, CorePilot sums resident system memory from DRM client records the current user can read. It counts each combination of PCI address and client ID once and reports the result in MiB. Buffers shared by different clients may still be counted more than once, so the result is an estimate. The dashboard calculates the percentage using total system RAM.

The actual clock and the clock requested by the driver are shown separately in MHz. In the RC6 low-power state, the actual clock can read 0 MHz while the requested clock remains above zero. GPU active time is the share of the sampling interval spent outside RC6.

Click `Try settings` and review the changes. Choose `Keep settings` or `Revert now`. The graphics service restores the previous settings when the countdown expires.

## NVIDIA voltage and frequency curve

1. In Clocks and power, turn on `Enable curve editing`. This replaces the core clock offset controls for individual performance states. Click `Open editor` for a [larger view](docs/gpu-curve.en.png).
2. The horizontal axis shows voltage in mV and the vertical axis shows frequency in MHz. The dashed line shows the base curve and the solid line shows your edits. Click `Show all` for the full range.
3. Drag a point vertically or enter a frequency or offset. Drag over empty space to select several points, then drag one to move them together. Hold Shift while dragging to move the visible curve. Right-click a point for options to flatten part of the curve.
4. Use Left and Right to select a point and Up and Down to adjust it by 1 MHz. Press `Ctrl+Z` to undo or `Ctrl+Shift+Z` to redo.
5. Click `Revert edits` to reload the original curve or `Default curve` to set every offset to zero. Use `Try settings` to test the result.

## Graphics fans and profiles

In the Fan tab, select `Temperature curve` if available. Drag points or enter temperatures and fan duty cycles. With software control, choose the temperature source, sample interval, slowdown delay and temperature threshold. Use Cooling for the laptop's built-in fans.

Use GPU profiles to create or duplicate profiles and set switching rules. In a system profile, choose `Keep current settings` to leave graphics unchanged. A named or default graphics profile turns off automatic switching for graphics. Select `Automatic graphics switching` to resume it.

## BIOS registers and UEFI forms

Select `BIOS registers` under `Diagnostics` in the sidebar or press `Ctrl+B`. Press `F5` to refresh. Search by name, address or bit field. Both `0xE2` and `0x0E2` find the package C-state register. Expand a register to see its bit fields, their meanings and current values. Clear the search to see the status summary and tuning requirements again.

The voltage and frequency section checks hardware registers and Linux controls. Turbo requires Intel Turbo Boost and, on some systems, Intel SpeedStep. Adjusting the energy preference requires Intel Speed Shift and a driver that exposes EPP. Voltage offsets require firmware support and Adaptive mode. The page shows availability separately for CPU cores, cache, integrated graphics and system agent.

Select `UEFI forms · IFR` to browse firmware settings. CorePilot reads local setup forms on the Dell G15 5511 with BIOS 1.29.0. Use `Open file` to inspect an IFRExtractor verbose dump, a raw IFR form set, HII packages, a Setup module or a supported BIOS image. Files up to 32 MiB are parsed locally by the desktop app.

- Search Settings by form, variable, offset or option. Expand an entry to see its question ID, help, range, defaults, visibility conditions and related instructions. Offsets are relative to the variable store. Bit fields include the starting bit and width.
- Search Instructions by opcode, operand or raw bytes. Addresses refer to the parsed data. Text imports retain the addresses in the dump.
- Export saves all pages of the selected category, including entries hidden by a search. The firmware describes defaults and possible values. Use BIOS registers and Device information to check current hardware readings.

## Memory settings

The [Firmware](docs/firmware.en.png) page reads system-wide memory settings from the UEFI variable `SaSetup`. When exporting the RU guide, CorePilot checks the model, motherboard, BIOS version and memory settings table, then compares the draft with the saved settings byte by byte. This feature has been tested only on a Dell G15 5511 with motherboard `0YC2KJ` and BIOS `1.29.0`.

The multiplier sets a target. After restarting, check the configured speed in Device information. For example, 133⅓ MHz × 24 gives a target of 3200 MT/s. [Table 5-13 of the Intel processor data sheet](https://cdrdv2-public.intel.com/631121/631121_TGL%20Datasheet%20Volume1of2%20rev012_PUBLIC.pdf#page=91) lists 2933 MT/s with Gear 1 and 3200 MT/s with Gear 2 for H-series processors using DDR4.

1. Under BIOS memory settings, click [Edit draft](docs/memory-editor.en.png). Choose the values you want and click `Save draft`.
2. Click `Export RU guide` and save the Markdown file locally. The guide uses the current language and your saved draft.
3. In RU.EFI, follow the guide to check the original bytes and change the listed values manually.

## Firmware

On Dell laptops with a `G mode` switch, use Cooling to set G mode and both fan boosts. Firmware lists the available cooling options on devices that use firmware cooling controls.

Open Firmware to adjust charging and keyboard backlighting. You can set separate backlight timeouts for battery and external power. For custom charging, set the stop threshold at least 5 percentage points above the start threshold.

Click `Review changes`, check the values and click `Apply changes`. Firmware settings have a separate confirmation step and persist after restart. The 25-second timer does not apply. Restart if prompted, then click `Refresh`.

## Stress tests and recording

Open Stress test and choose the thread count. Set a time limit or select a workload of 120, 960 or 7,680 million integers. Turn on `Vary the load` to alternate work and rest periods. Click `Start test`.

Each run sums the squares of the integers from 1 to 50,000 and checks the result. Speed shows completed runs per second. Compare scores under the same conditions. The test stops if the processor temperature reaches 93 °C or the reading becomes unavailable.

Press `Ctrl+L` to record sensor readings in a CSV file. Press it again to stop. In Preferences, set the update interval between 0.25 and 5 seconds. Use `Pause updates` to freeze the display while sampling, alerts and recording continue.

## Scrolling

The page follows the speed of your mouse wheel. When you reverse direction, scrolling immediately changes direction from the current position. Drag the scrollbar to take control at any time. The touchpad uses your system settings. The process and service lists keep their order while you scroll and update when you stop. Sampling, alerts and recording continue in the background.

## Keyboard shortcuts

- `Ctrl+1`, `Ctrl+2`, `Ctrl+3` open Resources, Processes and Services.
- `Ctrl+4`, `Ctrl+5`, `Ctrl+6` open Overview, Stress test and Profiles.
- `Ctrl+7`, `Ctrl+8`, `Ctrl+9` open Threads and limits, Device information and Preferences.
- `Ctrl+B` opens BIOS registers.
- `Ctrl+Shift+1` through `Ctrl+Shift+4` select the first four profiles.
- `Ctrl+M` toggles compact view. `Ctrl+P` pauses or resumes display updates.
- `F5` refreshes the current device details on Device information or reads the registers again on BIOS registers. On other pages it reloads hardware settings and can discard pending edits.
- `F9` toggles the sidebar. `F1` opens this guide. `Ctrl+Q` quits CorePilot.
