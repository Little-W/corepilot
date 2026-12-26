# CorePilot

[English](README.en.md) · [下载最新版](https://github.com/Little-W/corepilot/releases/latest) · [使用指南](GUIDE.md) · [构建与测试](BUILD.md)

CorePilot 是一款 Linux 桌面应用，用于监测电脑的运行状态和调整性能。你可以把处理器、显卡、风扇和键盘灯效保存在同一个方案中。设置自动切换规则后，启动游戏时可以切换到游戏方案，拔掉电源时可以切换到省电方案。

**硬件功能仅在 Dell G15 5511 上进行过实机测试。** 测试机搭载 Intel Core i7-11800H 和 NVIDIA GeForce RTX 3060 Laptop GPU，主板型号为 `0YC2KJ`，BIOS 版本为 `1.29.0`。

![CorePilot 概览，显示处理器频率、温度、功耗、负载和各核心的读数](docs/dashboard.png)

[浅色界面](docs/light.png) · [窄窗口](docs/narrow.png) · [精简视图](docs/compact.png) · [KDE 电源快捷面板](docs/quick-plasma.png)

截图使用示例方案，部分传感器读数和负载曲线采用模拟数据。

## 安装

### 下载 Linux x86-64 安装包

从 [GitHub Releases](https://github.com/Little-W/corepilot/releases/latest) 下载适合系统的安装包和同一版本的 `SHA256SUMS`。在下载目录中运行 `sha256sum --ignore-missing -c SHA256SUMS`，确认所选文件的校验结果为 `OK`。

| 格式 | 使用方式 |
| --- | --- |
| 兼容版 DEB | 在 Ubuntu 22.04 或 24.04 上运行 `sudo apt install ./corepilot-compat_*_amd64.deb` |
| 原生版 DEB | 在 Ubuntu 26.04 等满足依赖的系统上运行 `sudo apt install ./corepilot_*_amd64.deb` |
| RPM | 在 Fedora 上使用 `sudo dnf install ./文件名.rpm`，在 openSUSE 上使用 `sudo zypper install ./文件名.rpm` |
| AppImage | 运行 `chmod +x ./*.AppImage`，再执行 `./CorePilot-*-linux-x86_64.AppImage`。缺少 FUSE 时可加 `--appimage-extract-and-run` |
| tar.gz | 包含 `opt/` 和 `usr/` 目录，供手动部署或制作发行版软件包 |

DEB、RPM 和 tar.gz 各有两个版本，选择其中一个安装。原生版使用系统提供的 GTK 4.22、Libadwaita 1.9 和 GLib 2.88 或更高版本。较旧的发行版可选择文件名带 `compat` 的兼容版，要求 glibc 2.35 或更高版本。兼容版自带桌面运行库，使用私有加载器时会启用 GTK 电源快捷面板。

DEB 和 RPM 含桌面程序及两项系统服务。首次安装后，使用日常登录桌面的账户运行 `sudo corepilot-setup` 授权并启用服务。该命令将硬件管理权限授予一个本地账户。已有独立 LACT 服务或源代码安装的系统服务时，请先查看[部署说明](BUILD.md#安装包与系统服务)。

AppImage 包含桌面程序和监测组件，会根据系统的 glibc 版本自动选择运行库。请将 AppImage 放在固定目录后再启用登录启动。

#### 为 AppImage 安装系统服务

硬件调校需要运行 CorePilot 系统服务。从同一个 [GitHub Release](https://github.com/Little-W/corepilot/releases/latest) 下载与 AppImage 版本相同的 DEB 或 RPM。安装包包含桌面程序和两项系统服务；安装后仍可使用 AppImage 启动桌面程序。以下命令以 3.8.1 为例，在下载目录中根据发行版选择一条安装命令：

```sh
# Ubuntu 22.04 或 24.04
sudo apt install ./corepilot-compat_3.8.1_amd64.deb

# Fedora
sudo dnf install ./corepilot-compat-3.8.1-1.x86_64.rpm

# openSUSE
sudo zypper install ./corepilot-compat-3.8.1-1.x86_64.rpm
```

安装后，使用日常登录桌面的账户运行以下命令，授权该账户并启动服务：

```sh
sudo corepilot-setup
systemctl status corepilot.service corepilot-gpu.service
```

已有独立 LACT 服务或源代码安装的系统服务时，请先查看[部署说明](BUILD.md#安装包与系统服务)。

开发版可从 [GitHub Actions](https://github.com/Little-W/corepilot/actions/workflows/linux.yml) 的成功构建中下载，四种格式和校验文件都在 `CorePilot-linux-x86_64` 压缩包内。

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

## 硬件监测与调校

概览页的图表和进度条随标签切换。“性能”显示各核心的负载、频率和温度，[散热](docs/thermals.png)显示风扇转速和核心温度距最高结温的余量。“显卡”显示显卡负载、显存占用和功耗，[系统](docs/system.png)汇总内存、交换空间和根文件系统的用量。已用内存按总量减去可用内存计算。

- **处理器调校**通过 `intel_pstate` 和 CPUFreq 控制睿频、性能范围和能效偏好（EPP）。功耗页分别显示 MSR 和 MMIO 中的长期功耗上限（PL1）与短期功耗上限（PL2）。固件允许时，可通过 Intel OC Mailbox（MSR `0x150`）调节各电压域的偏移量。
- **显卡服务**基于 LACT，提供显卡监测和曲线调节。每个方案都可以单独启用 NVIDIA 动态加速，由 `nvidia-powerd` 管理功率分配。可在[显卡信息](docs/gpu-info.png)中查看当前生效的功率上限。
- **散热与灯效**分别由 Alienware WMI 和 AW-ELC 控制器管理。开启 G 模式时，CorePilot 会切换到高性能散热模式并提高两路风扇的转速。你也可以分别调节 CPU 和 GPU 风扇，或设置四个键盘灯区的颜色、亮度和动画。

### 内存与 BIOS

在[内存详情](docs/modules.png)中切换 DIMM 插槽，可以分别查看内存条规格、实际运行时序和 BIOS 保存的配置。

| 数据 | 来源与含义 |
| --- | --- |
| 内存条规格 | SMBIOS Type 17 记录每个插槽的容量、标称速率和本次启动的配置速率，速率单位为 MT/s。 |
| 运行时序 | CorePilot 通过 Intel 核显的 MCHBAR 镜像读取内存控制器寄存器，按通道解析 `tCL`、`tRCD`、`tRP`、`tRAS` 和 `tCWL`。各通道时序相同时，页面只显示一组数值。 |
| BIOS 保存的配置 | UEFI 变量 `SaSetup` 保存整机的速率上限、控制器分频和时序设置。选择“自动”时，固件在启动时训练内存，实际采用的数值可在运行时序中查看。 |

从侧边栏打开 [诊断 → BIOS 寄存器](docs/bios-registers.png)（`Ctrl+B`），可查看寄存器地址、原始值、各位域的含义以及电压和频率调校条件。选择 [UEFI 表单 · IFR](docs/ifr.png)，可解析本机固件，也可导入 Setup 模块、HII 包或 IFRExtractor 详细文本，按设置名称查找所属表单、变量内偏移、可选值和显示条件。

在[固件设置](docs/firmware.png)中保存[内存草稿](docs/memory-editor.png)后，点击“导出 RU 指引”。CorePilot 会[核对机型、主板、BIOS 版本和内存设置表](BUILD.md#核对内存设置)，逐项列出 `SaSetup` 的字节偏移、原值和目标值，供你在 RU.EFI 中核对并手动修改。

## 配置与帮助

方案和偏好默认保存在 `~/.config/corepilot/settings.json`。如果客户端无法连接服务，可运行以下命令查看两项服务的状态。

```sh
systemctl status corepilot.service corepilot-gpu.service
```

CorePilot 采用 [GNU 通用公共许可证](LICENSE)。主要组件及来源见[许可与技术资料](BUILD.md#许可与技术资料)。
