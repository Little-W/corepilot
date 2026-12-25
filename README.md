# CorePilot 3.7.0

[English](README.en.md) · [使用指南](GUIDE.md) · [构建和测试](BUILD.md)

CorePilot 是一款 Linux 桌面应用。你可以查看电脑的运行状态，把处理器、显卡和风扇设置保存为性能方案，再从系统托盘切换方案。

![CorePilot 仪表盘](docs/dashboard.png)

## 安装

需要 Linux x86-64、systemd、Python 3.11 或更高版本、PyGObject、PyCairo、GTK 4.22 或更高版本，以及 Libadwaita 1.9 或更高版本。首次安装显卡服务需要 Rust、Cargo 和网络连接。从源代码安装前，请先查看[所需的软件包](BUILD.md)。

更新前请从托盘退出 CorePilot。用桌面账户在解压后的项目目录中运行以下命令。

```sh
./install.sh
~/.local/bin/corepilot
```

安装程序会通过 `sudo` 配置系统服务，日常使用时直接从应用菜单启动即可。如果本机已有相同版本的服务，可以运行 `./install.sh --client-only` 只更新客户端。

首次安装时，程序会导入由管理员维护的 LACT 显卡配置。CorePilot 的显卡服务启动成功后，安装程序会停用原来的 LACT 服务。

## 开始使用

- 按 `Ctrl+9` 打开偏好设置，在“外观”中选择界面语言，然后点击“重新启动”。按 `F1` 打开相应语言的帮助。
- 打开[设备信息](docs/devices.png)查看处理器、主板、内存和显卡参数。打开[资源监测](docs/resources.png)查看负载变化。
- 点击左下角的方案名称切换方案。选择“保存当前配置为方案”可以记录当前设置。还可按供电方式、温度、时间或运行中的程序[自动切换](docs/rules.png)。
- 打开[电源快捷面板](docs/quick-plasma.png)可以临时调节风扇。默认不限时，手动恢复或断开连接后会恢复原值。
- 在支持的设备上，可以编辑[显卡曲线](docs/gpu-curve.png)和[键盘灯效](docs/lighting.png)。处理器调节功能主要针对 Intel Core i7-11800H，风扇和四区灯效已适配 Dell G15 5511。

CorePilot 连接系统服务后会暂时接管电源管理。隐藏到托盘时继续接管。按 `Ctrl+Q` 退出最后一个客户端后，系统会恢复之前运行的电源管理服务。

## 内存设置

在“设备信息”中查看内存条的额定速率和配置速率。当前 BIOS 内存配置只读。打开[固件设置](docs/firmware.png)，编辑并保存[草稿](docs/memory-editor.png)，然后点击“导出 RU 指引”。在 RU.EFI 中按指引手动修改。此功能已适配 Dell G15 5511 的 BIOS 1.29.0。

## 配置与帮助

方案和偏好保存在 `~/.config/corepilot/settings.json`。程序无法连接服务时，可运行 `systemctl status corepilot.service corepilot-gpu.service` 查看状态。

项目采用 [GPL-3.0-only](LICENSE) 许可。主要组件和来源见[许可与技术资料](BUILD.md#许可与技术资料)。
