# CorePilot 构建和测试

[中文说明](README.md) · [English](README.en.md)

## 系统依赖

目标环境为 Linux x86-64 和 systemd。Rust 工作区需要 GTK 4.16 和 Libadwaita 1.7 或更高版本。完整桌面应用还包含 Mission Center 监测组件，需要 GTK 4.22、Libadwaita 1.9 和 GLib 2.88 或更高版本。处理器调校需要内核 MSR 接口。NVIDIA 扩展监测使用 `nvidia-smi`。在支持 NVIDIA 动态加速的笔记本上，按方案启用动态加速需要安装 `nvidia-powerd.service`。

KDE Plasma 6 使用系统主题的仪表图标和原生电源快捷面板。编译面板需要 Qt 6 Quick、QML、Wayland 客户端、LayerShellQt 和 KWindowSystem 的开发库。运行时需要 Plasma Components、Kirigami、KSvg 以及 KWindowSystem 的 Wayland 插件。其他桌面以及缺少 KDE 组件的环境使用 GTK 快捷面板，Wayland 定位可使用 GTK4 Layer Shell，X11 定位使用 libX11。

源代码构建需要 Git、curl、Rust 与 Cargo、C/C++ 编译器、Clang、libclang、CMake、pkg-config、gettext、Blueprint Compiler、GLib 资源与设置编译工具，以及 GTK 4、Libadwaita、GLib、GBM、DRM、udev 和 libdisplay-info 的开发包。监测组件的构建过程使用 Python 3 和 GObject Introspection。首次编译需要联网下载依赖。

## 安装包与系统服务

[Linux CI](.github/workflows/linux.yml) 在推送到 `main`、推送 `v*` 标签、提交拉取请求或手动运行时启动。三个任务在 Ubuntu 26.04 上分别构建桌面端、显卡服务和监测组件。第四个任务在 Ubuntu 22.04 容器中构建兼容版的硬件服务、显卡服务与 libdisplay-info。打包任务生成原生版和兼容版的 DEB、RPM、tar.gz，一个 AppImage 以及 `SHA256SUMS`。CI 在 Ubuntu 22.04 和 24.04 容器内安装兼容版 DEB，核对服务版本，启动桌面客户端与 AppImage，打开 BIOS 寄存器页并测试卸载。构建结果以 `CorePilot-linux-x86_64` 保存 30 天。

推送形如 `v3.8.1` 的版本标签时，CI 会查找同名且没有附件的 GitHub Release 草稿。找到后会重新计算七个文件的 SHA-256，并将安装包和校验文件上传到草稿。维护者检查后手动发布。

在装有 Rust 稳定版和 Docker 的 Ubuntu 26.04 机器上，可在项目根目录重现构建。安装系统依赖时需要 `sudo`，其余步骤使用普通用户运行。

```bash
for part in desktop gpu monitor package; do
    .github/scripts/dependencies.sh "$part"
done
for part in desktop gpu monitor; do
    .github/scripts/component.sh "$part"
done
RUSTUP_TOOLCHAIN=stable .github/scripts/build-jammy.sh
packaging/export.sh
packaging/compat.sh
for version in 22.04 24.04; do
    docker run --rm -v "$PWD/build/packages/dist:/packages:ro" \
        -v "$PWD/.github/scripts:/checks:ro" "ubuntu:$version" \
        bash /checks/test-compat.sh "$version"
done
cd build/packages/dist
sha256sum -c SHA256SUMS
```

已有完整的发布版构建目录时，可直接运行 `packaging/export.sh`。它使用 `build/rust/release`、`build/gpu/release`、`build/gtk/out`、`build/cpuid` 和 `build/plasma` 的产物。打包过程不安装服务。AppImage 的系统依赖和离线构建方法见 [AppImage 说明](packaging/appimage/README.md)。

兼容版的两项服务面向 glibc 2.35 编译。显卡服务使用 `/opt/corepilot/lib` 中的 libdisplay-info。桌面程序将 GTK 及其运行库放在 `/opt/corepilot/desktop`，当系统 glibc 版本较低时，为客户端、监测进程和 CPUID 工具单独指定动态加载器。系统的库文件和其他程序的加载路径保持不变。原生版与兼容版共用软件包名 `corepilot`，请选择其中一种。

DEB、RPM 和 tar.gz 使用相同的系统目录布局。程序和资源位于 `/opt/corepilot`，桌面启动命令为 `/usr/bin/corepilot`。系统服务单元位于 `/usr/lib/systemd/system`。安装包不预设获授权的账户。首次配置时，在目标用户的桌面会话执行 `sudo corepilot-setup`。管理员也可执行 `sudo corepilot-setup 用户名`。程序将指定账户的 UID 写入 `/etc/corepilot/owner`，启动并启用两个服务。

独立的 `lactd.service` 与显卡服务会同时管理相同设备。若决定改用 CorePilot，请先备份现有显卡配置并停止、禁用独立服务。若已通过源码安装，请先检查 `systemctl cat corepilot.service corepilot-gpu.service`。保留 `/etc/systemd/system` 中的同名本地单元时，systemd 会优先使用它们。切换至软件包管理前，请备份并移走这两个本地单元。用户目录中的启动器也可能优先于系统版本，可用 `command -v corepilot` 进行检查。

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

在安装或打包前运行 `./monitor/build-tables.sh`，可为 CorePilot 单独编译带有[滚动优化](monitor/gtk-tables.patch)的 GTK。构建需要 Meson、Ninja、patch、patchelf、glslc 和 GTK 的编译依赖，包括 Xcursor 与 Xinerama 的开发包。Ubuntu 26.04 使用 GTK 4.22 系列，请启用与已安装版本对应的 `deb-src` 软件源并更新 APT 索引。脚本通过 APT 获取包含发行版补丁的源码。在 GTK 4.24.2 环境下，脚本下载并校验 [GNOME 提供的源码](https://download.gnome.org/sources/gtk/4.24/gtk-4.24.2.tar.xz)。

滚动时，指针从一个控件移入另一个控件，两者共同的上级控件会保持悬停状态。进程和服务列表按窗口高度保留可见行和附近的行，减少样式计算和布局更新。

完成后运行 `./install.sh --client-only` 或 `./packaging/export.sh`。原生包仅在系统 GTK 的路径与 SHA-256 校验值匹配时使用优化库。系统库更新后会自动使用新系统库，也可以设置 `COREPILOT_SYSTEM_GTK=1` 主动选择系统库。为不同发行版制作原生 RPM 时，可将 `COREPILOT_RPM_TABLES` 指向在目标系统上构建的 `build/gtk/out/tables` 目录。AppImage 和兼容包直接使用随包提供的 GTK。

在 Wayland 桌面，主窗口和 KDE 快捷面板会优先连接 Wayland。主窗口遵循用户指定的 `GDK_BACKEND`。在单独使用 X11 的桌面，两者均可通过 X11 打开。

使用 `cargo test --locked -p corepilot-app scroll::` 验证滚轮位移、换向、触控板边界行为和长列表的行高变化。可在偏好设置中启用或关闭平滑滚动。

## 许可与技术资料

本项目采用 [GPL-3.0-only](LICENSE)。电压转换及 OC mailbox 命令编码改编自 George Whewell 的 [undervolt.py 2d825f9](https://github.com/georgewhewell/undervolt/blob/2d825f962b3cc57cb3b24337fec69b5ab25928eb/undervolt.py)，上游使用 [GPL-2.0-or-later](LICENSE.undervolt)。

设备信息的分类参考 [CPU-X](https://github.com/TheTumultuousUnicornOfDarkness/CPU-X)。处理器识别使用 Linux 拓扑与缓存属性，并可用 [libcpuid 0.8.2](https://github.com/anrieff/libcpuid/tree/v0.8.2) 的 cpuid_tool 补充 x86 处理器代号、工艺及指令集级别。工具由普通用户运行，构建脚本位于 [tools/build_cpuid.sh](tools/build_cpuid.sh)，许可见 [LICENSE.libcpuid](LICENSE.libcpuid)。Core i7-11800H 的封装信息参考 [Intel 产品规格](https://www.intel.com/content/www/us/en/products/sku/213803/intel-core-i711800h-processor-24m-cache-up-to-4-60-ghz/specifications.html)。

资源监测、进程、服务管理与 Magpie 采样组件基于 [Mission Center 1.2.0](https://gitlab.com/mission-center-devs/mission-center/-/tree/985880706f6cc917ebc64ca17aa812db6f2bc0a1)。安装目录中的 `monitor` 包含上游许可文件。

寄存器解释参考 [Intel 架构手册第 4 卷](https://cdrdv2-public.intel.com/835765/335592-sdm-vol-4.pdf)以及[第 3B 卷的功耗管理章节](https://cdrdv2-public.intel.com/843857/253669-sdm-vol-3b-dec-24.pdf)。监测方法参考 [Linux turbostat](https://github.com/torvalds/linux/blob/master/tools/power/x86/turbostat/turbostat.c)，电压域编号参考 [PowerMonkey 中的 Tiger Lake 表](https://github.com/psyq321/PowerMonkey/blob/main/PowerMonkeyApp/CpuDataVR.c)。

Dell 模式参考 [Linux Alienware WMI 驱动文档](https://docs.kernel.org/admin-guide/laptops/alienware-wmi.html)和 [Dell Game Shift 说明](https://www.dell.com/support/kbdoc/en-us/000123108/maximizing-your-gaming-performance)。灯区编号与控制协议参考 [OpenRGB](https://github.com/CalcProgrammer1/OpenRGB/tree/master/Controllers/AlienwareController)、[AlienFX Tools](https://github.com/T-Troll/alienfx-tools/tree/master/AlienRGB-SDK)、[alienfx-leds](https://github.com/Zeecka/alienfx-leds/blob/main/data/models/dell-g15-5511.json) 和 [Dell G Series Controller](https://github.com/cemkaya-mpi/Dell-G-Series-Controller)。

显卡服务直接编译 [LACT 0.10.1](https://github.com/ilya-zlobintsev/LACT/tree/30dc182391e2c002f6f7c988e76aa477a4772aa2) 的 `lact-daemon` 与 `lact-schema`，并使用上游的方案脚本授权策略。显卡编辑器移植了同一版本的 [电压频率曲线与性能状态控件](https://github.com/ilya-zlobintsev/LACT/tree/30dc182391e2c002f6f7c988e76aa477a4772aa2/lact-gui/src/app/pages/oc_page) 和 [风扇曲线控件](https://github.com/ilya-zlobintsev/LACT/tree/30dc182391e2c002f6f7c988e76aa477a4772aa2/lact-gui/src/app/pages/thermals_page)。上游代码采用 [MIT 许可证](gpu/LICENSE.LACT)。固件访问使用 Linux 的 [firmware-attributes 接口](https://github.com/torvalds/linux/blob/master/Documentation/ABI/testing/sysfs-class-firmware-attributes)。
