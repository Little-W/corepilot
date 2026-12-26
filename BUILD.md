# CorePilot 构建和测试

[中文说明](README.md) · [English](README.en.md)

## 系统依赖

目标环境为 Linux x86-64、systemd、GTK 4.16 或更高版本及 Libadwaita 1.7 或更高版本。桌面客户端和系统服务由 Rust 编译。处理器调校需要内核 MSR 接口。NVIDIA 扩展监测使用 `nvidia-smi`。在支持 NVIDIA 动态加速的笔记本上，按方案启用动态加速需要安装 `nvidia-powerd.service`。

KDE Plasma 6 使用系统主题的仪表图标和原生电源快捷面板。编译面板需要 Qt 6 Quick、QML、Wayland 客户端、LayerShellQt 和 KWindowSystem 的开发库。运行时需要 Plasma Components、Kirigami、KSvg 以及 KWindowSystem 的 Wayland 插件。其他桌面以及缺少 KDE 组件的环境使用 GTK 快捷面板，Wayland 定位可使用 GTK4 Layer Shell，X11 定位使用 libX11。

源代码构建需要 Git、curl、Rust 与 Cargo、C/C++ 编译器、Clang、libclang、CMake、pkg-config、gettext、blueprint-compiler、GLib 资源与设置编译工具，以及 GTK 4、Libadwaita、GLib、Ministream 和 libdisplay-info 的开发包。首次编译需要联网下载依赖。Linux x86-64 客户端包已包含编译好的监测组件和 cpuid_tool，首次安装显卡服务仍会使用 Cargo。

## 配置与服务

| 内容 | 默认路径 |
| --- | --- |
| 启动器 | `~/.local/bin/corepilot` |
| 桌面入口 | `~/.local/share/applications/io.corepilot.CorePilot.desktop` |
| 图形界面与监测组件 | `~/.local/share/corepilot/gtk/` |
| 系统服务 | `/etc/systemd/system/corepilot.service` 与 `/opt/corepilot/` |
| 显卡服务 | `/etc/systemd/system/corepilot-gpu.service` 与 `/opt/corepilot/corepilot-gpu` |
| 显卡配置 | `/etc/corepilot/gpu/config.yaml` |
| 本地套接字 | `/run/corepilot/control.sock` 与 `/run/corepilot-gpu/control.sock` |
| 自动切换配置与本次连接的灯效记录 | `/var/lib/corepilot/` |
| 方案、偏好和测试记录 | `~/.config/corepilot/settings.json` |
| 可选的登录启动项 | `~/.config/autostart/corepilot.desktop` |

用户目录遵循 XDG 配置。系统服务只允许安装时指定的桌面用户访问，套接字权限为 0600。该用户下的程序可以请求受支持的调校操作。服务检查请求方身份、字段、范围和硬件原值。显卡方案请求由桌面用户身份的进程发出。服务通过 OC mailbox 查询电压时需要 MSR 写入权限。

可使用 `systemctl status corepilot.service corepilot-gpu.service` 查看服务，用 `journalctl -u corepilot.service -u corepilot-gpu.service` 查看日志。

## 硬件支持

处理器调校针对单封装 i7-11800H。硬件、内核与固件决定可用选项。MSR 和 MMIO 功耗限制独立生效。请参阅[使用指南](GUIDE.md)。

本机的 AW-ELC 控制器提供四区灯效，Alienware WMI 提供两路风扇。显卡服务可读取 Intel 核显与 NVIDIA GeForce RTX 3060 Laptop GPU。驱动未提供核显使用率时，可在“设备信息”中查看基于 RC6 驻留时间计算的活跃比例。

### 核对内存设置

内存设置读取和 RU 指引导出已适配 Dell G15 5511，主板型号为 `0YC2KJ`，BIOS 为 1.29.0。CorePilot 会核对机型、主板、处理器、固件和内存设置表，再根据[内存草稿](GUIDE.md#内存设置)生成指引。

在“诊断”分组中选择“BIOS 寄存器”或按 `Ctrl+B`，然后打开“UEFI 表单 · IFR”。可读取本机固件，或在桌面进程中离线解析 Setup 模块、HII 表单包、原始 IFR 表单集和 IFRExtractor 详细文本。镜像读取支持上述机型和版本的 16 MiB BIOS 区域与 32 MiB SPI 镜像。原始镜像可能包含设备私有信息，请妥善保管。

以下命令按变量名和偏移排序，输出 [SlimIFR](https://github.com/GeographicCone/SlimIFR) 支持的单选框、复选框、数值和字符串设置。完整设置与指令可在图形界面分别导出。

```sh
cargo run --locked -p corepilot-hw --example ifr -- "/path/to/IFR-Verbose.txt"
```

内存草稿的取值还参照 [Intel Tiger Lake FSPM 配置定义](https://github.com/intel/FSP/blob/master/TigerLakeFspBinPkg/Client/Include/FspmUpd.h)。

## 构建与测试

`monitor/build.sh` 获取指定版本的 Mission Center 和子模块，应用 [CorePilot 界面补丁](monitor/corepilot.patch)和[列表刷新补丁](monitor/scroll.patch)，并编译监测组件与 Magpie。默认输出目录为 `build/gtk/out`。显卡服务使用 `gpu/Cargo.lock` 构建。界面测试需要 Xvfb 和 D-Bus。GTK 测试在独立显示会话运行，使用临时配置目录。

```sh
./monitor/build.sh
export CARGO_TARGET_DIR="$PWD/build/rust"
cargo build --locked --release -p corepilot-app -p corepilot-service
test_dir=$(mktemp -d)
export XDG_CONFIG_HOME="$test_dir/config" XDG_CACHE_HOME="$test_dir/cache" XDG_DATA_HOME="$test_dir/data"
export GTK_A11Y=none GDK_BACKEND=x11 GSK_RENDERER=cairo GSETTINGS_BACKEND=memory GNOTIFICATION_BACKEND=gtk COREPILOT_TEST_PRIVATE_BUS=1
xvfb-run -a dbus-run-session -- cargo test --locked --workspace -- --test-threads=1
cargo test --locked -p corepilot-app -- --ignored --list | sed -n 's/: test$//p' |
while read -r test_name; do
    xvfb-run -a dbus-run-session -- cargo test --locked -p corepilot-app -- --ignored --exact "$test_name" || exit 1
done
```

使用 Qt 6 和 Plasma 组件时，可在独立显示环境中验证方案下拉列表、风扇时长和更新操作。

```sh
xvfb-run -a -s "-screen 0 1024x768x24" env QT_QPA_PLATFORM=xcb "$(pkg-config --variable=bindir Qt6Core)/qmltestrunner" -input tests/tst_powerpanel.qml
```

### 高刷新率显示器

使用 GTK 4.24.2 时，可在安装前运行 `./monitor/build-tables.sh`。脚本下载并核对 [GTK 4.24.2 源代码](https://download.gnome.org/sources/gtk/4.24/)，应用[列表补丁](monitor/gtk-tables.patch)，为服务和进程列表按窗口高度保留附近的行。构建需要 Meson、Ninja、patch、patchelf、glslc 和 GTK 的编译依赖，包括 Xcursor 与 Xinerama 的开发包。完成后运行 `./install.sh --client-only`。

这个版本只供 CorePilot 客户端使用。鼠标在列表项之间移动时，共同的上级控件会保持悬停状态，减少整页的样式计算。系统 GTK 更新后，客户端会使用系统库。设置 `COREPILOT_SYSTEM_GTK=1` 也可以选用系统库。

在 Wayland 桌面，主窗口和 KDE 快捷面板会优先连接 Wayland。主窗口遵循用户指定的 `GDK_BACKEND`。在单独使用 X11 的桌面，两者均可通过 X11 打开。

使用 `cargo test --locked -p corepilot-app scroll::` 验证滚轮位移、换向、触控板边界行为和长列表的行高变化。可在偏好设置中启用或关闭平滑滚动。

## 许可与技术资料

本项目采用 [GPL-3.0-only](LICENSE)。电压转换及 OC mailbox 命令编码改编自 George Whewell 的 [undervolt.py 2d825f9](https://github.com/georgewhewell/undervolt/blob/2d825f962b3cc57cb3b24337fec69b5ab25928eb/undervolt.py)，上游使用 [GPL-2.0-or-later](LICENSE.undervolt)。

设备信息的分类参考 [CPU-X](https://github.com/TheTumultuousUnicornOfDarkness/CPU-X)。处理器识别使用 Linux 拓扑与缓存属性，并可用 [libcpuid 0.8.2](https://github.com/anrieff/libcpuid/tree/v0.8.2) 的 cpuid_tool 补充 x86 处理器代号、工艺及指令集级别。工具由普通用户运行，构建脚本位于 [tools/build_cpuid.sh](tools/build_cpuid.sh)，许可见 [LICENSE.libcpuid](LICENSE.libcpuid)。Core i7-11800H 的封装信息参考 [Intel 产品规格](https://www.intel.com/content/www/us/en/products/sku/213803/intel-core-i711800h-processor-24m-cache-up-to-4-60-ghz/specifications.html)。

资源监测、进程、服务管理与 Magpie 采样组件基于 [Mission Center 1.2.0](https://gitlab.com/mission-center-devs/mission-center/-/tree/985880706f6cc917ebc64ca17aa812db6f2bc0a1)。安装目录中的 `monitor` 包含上游许可文件。

寄存器解释参考 [Intel 架构手册第 4 卷](https://cdrdv2-public.intel.com/835765/335592-sdm-vol-4.pdf)以及[第 3B 卷的功耗管理章节](https://cdrdv2-public.intel.com/843857/253669-sdm-vol-3b-dec-24.pdf)。监测方法参考 [Linux turbostat](https://github.com/torvalds/linux/blob/master/tools/power/x86/turbostat/turbostat.c)，电压域编号参考 [PowerMonkey 中的 Tiger Lake 表](https://github.com/psyq321/PowerMonkey/blob/main/PowerMonkeyApp/CpuDataVR.c)。

Dell 模式参考 [Linux Alienware WMI 驱动文档](https://docs.kernel.org/admin-guide/laptops/alienware-wmi.html)和 [Dell Game Shift 说明](https://www.dell.com/support/kbdoc/en-us/000123108/maximizing-your-gaming-performance)。灯区编号与控制协议参考 [OpenRGB](https://github.com/CalcProgrammer1/OpenRGB/tree/master/Controllers/AlienwareController)、[AlienFX Tools](https://github.com/T-Troll/alienfx-tools/tree/master/AlienRGB-SDK)、[alienfx-leds](https://github.com/Zeecka/alienfx-leds/blob/main/data/models/dell-g15-5511.json) 和 [Dell G Series Controller](https://github.com/cemkaya-mpi/Dell-G-Series-Controller)。

显卡服务直接编译 [LACT 0.10.1](https://github.com/ilya-zlobintsev/LACT/tree/30dc182391e2c002f6f7c988e76aa477a4772aa2) 的 `lact-daemon` 与 `lact-schema`，并使用上游的方案脚本授权策略。显卡编辑器移植了同一版本的 [电压频率曲线与性能状态控件](https://github.com/ilya-zlobintsev/LACT/tree/30dc182391e2c002f6f7c988e76aa477a4772aa2/lact-gui/src/app/pages/oc_page) 和 [风扇曲线控件](https://github.com/ilya-zlobintsev/LACT/tree/30dc182391e2c002f6f7c988e76aa477a4772aa2/lact-gui/src/app/pages/thermals_page)。上游代码采用 [MIT 许可证](gpu/LICENSE.LACT)。固件访问使用 Linux 的 [firmware-attributes 接口](https://github.com/torvalds/linux/blob/master/Documentation/ABI/testing/sysfs-class-firmware-attributes)。
