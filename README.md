# CorePilot

[English](README.en.md) · [使用指南](GUIDE.md) · [构建与测试](BUILD.md)

CorePilot 是一款 Linux 桌面应用，用于监测电脑的运行状态和调整性能。你可以把处理器、显卡、风扇和键盘灯效保存在同一个方案中。设置自动切换规则后，启动游戏时可以切换到游戏方案，拔掉电源时可以切换到省电方案。

![CorePilot 概览，显示处理器频率、温度、功耗、负载和各核心的读数](docs/dashboard.png)

[浅色界面](docs/light.png) · [窄窗口](docs/narrow.png) · [精简视图](docs/compact.png) · [KDE 电源快捷面板](docs/quick-plasma.png)

## 安装

### 下载 Linux x86-64 安装包

在 [GitHub Actions](https://github.com/Little-W/corepilot/actions/workflows/linux.yml) 打开一次成功的构建，下载并解压 `CorePilot-linux-x86_64`。在解压目录运行 `sha256sum -c SHA256SUMS` 核对文件，然后选择适合系统的格式。

| 格式 | 使用方式 |
| --- | --- |
| DEB | 在 Ubuntu 26.04 等满足依赖的系统上运行 `sudo apt install ./corepilot_*_amd64.deb` |
| RPM | 在 Fedora 上运行 `sudo dnf install ./corepilot-*.x86_64.rpm`，在 openSUSE 上使用 `sudo zypper install ./corepilot-*.x86_64.rpm` |
| AppImage | 运行 `chmod +x ./*.AppImage`，再执行 `./CorePilot-*-linux-x86_64.AppImage`。缺少 FUSE 时可加 `--appimage-extract-and-run` |
| tar.gz | 包含 `opt/` 和 `usr/` 目录，供手动部署或制作发行版软件包 |

DEB 和 RPM 含桌面程序及两项系统服务。首次安装后，使用日常登录桌面的账户运行 `sudo corepilot-setup` 授权并启用服务。该命令将硬件管理权限授予一个本地账户。已有独立 LACT 服务或源代码安装的系统服务时，请先查看[部署说明](BUILD.md#安装包与系统服务)。

AppImage 包含桌面程序和监测组件。硬件调校需配套的系统服务。请将 AppImage 放在固定目录后再启用登录启动。

### 从源代码安装

CorePilot 需要 x86-64 Linux 桌面系统和 systemd。先按[构建说明](BUILD.md#系统依赖)安装所需的软件包。首次构建需要联网。使用日常登录桌面的账户运行以下命令。

```sh
git clone https://github.com/Little-W/corepilot.git
cd corepilot
./install.sh
~/.local/bin/corepilot
```

安装程序通过 `sudo` 配置硬件和显卡服务，两项服务随系统启动。以后可以直接从应用菜单打开 CorePilot。首次安装时，如果管理员已配置 LACT，安装程序会导入其设置，并在确认 CorePilot 显卡服务正常运行后停用原来的 LACT 服务。

- 要让 CorePilot **登录时自动启动**，请运行 `./install.sh --autostart`，或在“偏好设置”中的“桌面集成”里开启“登录时启动 CorePilot”。
- **更新前**，请按 `Ctrl+Q` 退出 CorePilot，在项目目录中运行 `git pull --ff-only` 和 `./install.sh`。如果已安装配套的系统服务，可以用 `./install.sh --client-only` 只更新客户端。
- 要**切换语言**，请按 `Ctrl+9` 打开偏好设置，在“外观”中选择界面语言，然后点击“重新启动”。按 `F1` 查看当前语言的使用指南。

## 设置性能方案

| 性能方案 | 四区键盘灯效 |
| --- | --- |
| [![查看已保存的方案和当前正在使用的方案](docs/profiles.png)](docs/profiles.png) | [![在键盘预览中选择灯区并调整颜色](docs/lighting.png)](docs/lighting.png) |

1. 在[设备信息](docs/devices.png)中查看硬件参数，在[资源监测](docs/resources.png)中观察负载。窗口较窄时，点击侧边栏顶部的图钉可让侧边栏保持展开。
2. 调整[处理器频率](docs/frequency.png)、[功耗与温度](docs/power.png)、[显卡曲线](docs/gpu-curve.png)或[风扇](docs/cooling.png)。先试用设置，确认运行正常后再保留。
3. 点击左下角的方案名称，选择[保存当前配置为方案](docs/save-profile.png)。可以新建方案，也可以覆盖已有方案。覆盖后，方案名称和引用它的规则都会保留。
4. 在[自动切换](docs/rules.png)中选择方案并添加条件。使用 Wine 或 Proton 运行游戏时，请填写游戏程序的文件名。也可以按供电方式、时间、温度或电量切换。修改规则后，记得重新启用。

在主窗口或托盘中选择方案后，设置会立即生效。展开任一方案，可以为该方案开启“阻止自动睡眠和锁屏”。在电源快捷面板中拖动风扇滑块，松开后即可调整转速。风扇调节默认不限时，可随时恢复原值。自动切换方案或退出客户端时，临时调节会结束。

CorePilot 连接系统服务后会接管电源管理，在托盘运行时继续生效。最后一个客户端退出后，系统会恢复之前运行的电源管理服务。

## 硬件支持

可用的调节选项由硬件、驱动和固件决定。处理器调校主要针对 Intel Core i7-11800H。Dell G15 5511 支持 G 模式、双风扇调节和四区键盘灯效。如果笔记本支持 NVIDIA 动态加速，可以为每个方案单独开启，并在[显卡信息](docs/gpu-info.png)中查看当前生效的功率上限。截图中的读数和方案仅作示例。

在[内存详情](docs/modules.png)中可以比较内存条的额定速率和本次启动的配置速率。**当前 BIOS 内存配置只读。** 在[支持的固件](BUILD.md#核对内存设置)上，打开[固件设置](docs/firmware.png)，编辑并保存[内存草稿](docs/memory-editor.png)，再点击“导出 RU 指引”。实际修改需要在 RU.EFI 中手动完成。

## 配置与帮助

方案和偏好默认保存在 `~/.config/corepilot/settings.json`。如果客户端无法连接服务，可运行以下命令查看两项服务的状态。

```sh
systemctl status corepilot.service corepilot-gpu.service
```

CorePilot 采用 [GNU 通用公共许可证](LICENSE)。主要组件及来源见[许可与技术资料](BUILD.md#许可与技术资料)。
