"""由已核实的固件读数和内存草稿生成 RU.EFI 操作指引。"""

import json
import socket
import struct

import memory_ifr as mem
import memory_rom
from i18n import tr
from service_text import message

_SOCKET = "/run/corepilot/control.sock"
_LIMIT = 512 * 1024


def _receive(reader, op):
    line = reader.readline(_LIMIT + 1)
    if len(line) > _LIMIT or not line.endswith(b"\n"):
        raise ConnectionError(tr("系统服务返回的数据不完整。", "The service returned incomplete data."))
    reply = json.loads(line)
    if type(reply) is not dict or reply.get("op") != op:
        raise ValueError(
            tr(
                "系统服务响应无效，请检查 CorePilot 版本。",
                "Invalid service response. Check the CorePilot version.",
            )
        )
    if reply.get("error"):
        raise RuntimeError(message(str(reply["error"])))
    return reply


def _request():
    with socket.socket(socket.AF_UNIX) as sock:
        sock.settimeout(10)
        sock.connect(_SOCKET)
        if struct.unpack("3i", sock.getsockopt(socket.SOL_SOCKET, socket.SO_PEERCRED, 12))[1] != 0:
            raise PermissionError(tr("系统服务身份无效。", "Could not verify the system service."))
        with sock.makefile("rb") as reader:
            if _receive(reader, "hello").get("protocol") != 2:
                raise ValueError(
                    tr(
                        "请同步更新 CorePilot 系统服务。",
                        "Update the CorePilot system service to match the client.",
                    )
                )
            sock.sendall(b'{"op":"ru_guide"}\n')
            return _receive(reader, "ru_guide")


def request_guide(data, changes):
    """在客户端生成文档，服务只收到读取指令。"""
    expected = memory_rom.snapshot(data)
    response = _request()
    if response.get("settings") != expected:
        raise ValueError(
            tr(
                "设备或内存设置已变化，请重新读取并核对草稿。",
                "The device or memory settings changed. Refresh and check the draft.",
            )
        )
    return render(expected, changes, response.get("rom"))


def _hex(value, size):
    return value.to_bytes(size, "little").hex(" ").upper()


def _location(address):
    return f"`0x{address:03X}` | `{address & ~255:03X}` | `{address & ~15:03X}` | `{address & 15:X}`"


def _edits(now, patch):
    edits = []
    for key, value in patch.items():
        field = mem.FIELDS[key]
        old = now[key].to_bytes(field.size, "little")
        new = value.to_bytes(field.size, "little")
        for i, (a, b) in enumerate(zip(old, new, strict=True)):
            if a != b:
                edits.append((field.offset + i, field.title, a, b))
    return sorted(edits)


def _navigate(edits):
    text = tr(
        "3. 从变量数据的第一个字节（`0x000`）开始计算偏移，每页 256 字节，每行 16 字节。",
        "3. Count offsets from the first data byte (`0x000`), with 256 bytes per page and 16 per row.",
    )
    if edits:
        first = edits[0][0]
        text += tr(
            "首个修改位置 `0x{:03X}` 在 `{:03X}` 行、`{:X}` 列。",
            " The first change is at `0x{:03X}`, row `{:03X}`, column `{:X}`.",
        ).format(first, first & ~15, first & 15)
        if edits[-1][0] >= 256:
            text += tr(
                "在首页按 `Ctrl+PgDn` 可进入第二页（`100`）。",
                " From the first page, press `Ctrl+PgDn` to reach page `100`.",
            )
    return text


def _plan(now, patch, edits):
    if not patch:
        return [
            tr(
                "当前没有改动。要生成修改表，请先在 CorePilot 保存内存草稿，再导出指引。",
                "No changes. To generate a list of edits, save a memory draft in CorePilot and export again.",
            )
        ]
    lines = [
        tr("地址和字节均用十六进制表示。", "Addresses and bytes are in hexadecimal."),
        "",
        tr(
            "| 设置 | 偏移 | 页首 | 行首 | 列 | 原值 | 目标值 |",
            "| Setting | Offset | Page | Row | Column | Original | Target |",
        ),
        "|---|---|---|---|---|---|---|",
    ]
    for offset, title, a, b in edits:
        lines.append(f"| {title} | {_location(offset)} | `{a:02X}` | `{b:02X}` |")
    lines.extend(["", tr("**核对完整字段**", "**Check the full fields**"), ""])
    for k, f in mem.FIELDS.items():
        if k in patch:
            value = patch[k]
            lines.append(
                f"- {f.title} · {mem.describe(k, now[k])} → {mem.describe(k, value)}"
                f" · `0x{f.offset:03X}` · `{_hex(now[k], f.size)}` → `{_hex(value, f.size)}`"
            )
    return lines


def _options(key, allowed):
    items = allowed.get(key)
    if not items:
        return tr("只读", "Read-only")
    if key == "rate":
        return tr("见速率表", "See rate table")
    separator = tr("、", ", ")
    if key in ("gear", "ref", "profile", "nmode"):
        return separator.join(f"`{v:02X}` {mem.describe(key, v)}" for v in items)
    if isinstance(items, range):
        return tr("{} 至 {}", "{} to {}").format(items.start, items[-1])
    if key == "ratio" and len(items) > 1:
        return tr("0 或 {} 至 {}", "0 or {} to {}").format(items[1], items[-1])
    return separator.join(map(str, items))


def _reference(snapshot, modules, target):
    now = snapshot["values"]
    allowed = mem.choices(snapshot, modules, target)
    lines = [
        tr("## BIOS 当前值与草稿选项", "## BIOS values and draft options"),
        "",
        tr(
            "字节按地址升序排列。可选范围用十进制表示。倍率、时序和速率上限为 0 时表示自动。",
            "Bytes are in address order. Ranges are decimal. For the multiplier, timings and data rate limit, 0 means Auto.",
        ),
        "",
        tr(
            "| 设置 | 起始偏移 | 字节数 | 原字节 | 当前值 | 草稿选项 |",
            "| Setting | Offset | Size (bytes) | Original bytes | Current value | Draft options |",
        ),
        "|---|---|---|---|---|---|",
    ]
    for key, f in mem.FIELDS.items():
        if key in now:
            v = now[key]
            lines.append(
                f"| {f.title} | `0x{f.offset:03X}` | {f.size} | `{_hex(v, f.size)}` | "
                f"{mem.describe(key, v)} | {_options(key, allowed)} |"
            )
    lines.extend(
        [
            "",
            tr(
                "选择自定义配置可调整倍率和时序。tRCD 和 tRP 共用 `0x016`。",
                "Select Custom to adjust the multiplier and timings. tRCD and tRP share `0x016`.",
            ),
        ]
    )
    if now["sagv"]:
        lines.append("")
        for n, point in enumerate(snapshot["points"], 1):
            lines.append(
                tr("- SA GV 性能点 {} · {} · {}", "- SA GV performance point {} · {} · {}").format(
                    n, mem.describe("rate", point["rate"]), mem.describe("gear", point["gear"])
                )
            )
    lines.extend(
        [
            "",
            tr("### 速率表 · 参考时钟 {}", "### Data rates · {} reference clock").format(
                mem.describe("ref", target["ref"])
            ),
            "",
            tr(
                "| 速率上限 | 十六进制 | 0x139 低字节 | 0x13A 高字节 |",
                "| Data rate limit | Hex | 0x139 low byte | 0x13A high byte |",
            ),
            "|---|---|---|---|",
        ]
    )
    for rate in allowed["rate"]:
        lines.append(
            f"| {mem.describe('rate', rate)} | `0x{rate:04X}` | `{rate & 255:02X}` | `{rate >> 8:02X}` |"
        )
    return lines


def render(data, changes, proof):
    data = memory_rom.snapshot(data)
    if proof != memory_rom.manifest():
        raise ValueError(
            tr("无法核实本机 ROM 中的内存设置。", "Could not verify memory settings in the system ROM.")
        )
    snapshot, modules = data["fw_ifr"], data["fw_memory"]
    if not modules or any(
        m.get("type") != "DDR4" or type(m.get("rated_mt")) is not int or m["rated_mt"] <= 0
        for m in modules
    ):
        raise ValueError(
            tr(
                "无法确认 DDR4 内存条的额定速率。",
                "Could not verify the rated speed of the DDR4 modules.",
            )
        )
    patch = mem.validate_draft(snapshot, modules, changes)
    now = snapshot["values"]
    edits = _edits(now, patch)
    guid, size = mem.STORES["SaSetup"]
    lines = [
        tr("# Dell G15 5511 · RU.EFI 内存设置指引", "# Dell G15 5511 · RU.EFI memory guide"),
        "",
        tr(
            "主板 `{}` · BIOS `{}` · UEFI 变量 `SaSetup`",
            "Board `{}` · BIOS `{}` · UEFI variable `SaSetup`",
        ).format(proof["board"], proof["version"]),
        "",
        tr(
            "GUID `{}` · 数据长度 `0x{:03X}`（{} 字节）", "GUID `{}` · Data size `0x{:03X}` ({} bytes)"
        ).format(guid.upper(), size, size),
        "",
    ]
    for n, mod in enumerate(modules, 1):
        configured = f"{mod['mt']} MT/s" if mod.get("mt") else tr("未报告", "Not reported")
        capacity = f"{mod['mib']} MiB" if mod.get("mib") else tr("容量未知", "Unknown capacity")
        lines.append(
            tr(
                "- 内存条 {} · DDR4 · {} · 额定速率 {} MT/s · 配置速率 {}",
                "- Module {} · DDR4 · {} · Rated speed {} MT/s · Configured speed {}",
            ).format(n, capacity, mod["rated_mt"], configured)
        )
    if difference := mem.rate_difference(now, modules):
        lines.extend(["", difference])
    target = now | patch
    if patch.keys() & {"ratio", "ref", "rate", "gear", "profile", *mem.PRIMARY}:
        lines.extend(["", tr("**草稿预览**  ", "**Draft preview**  ") + mem.rate_summary(target)])
        lines.append(
            tr("内存配置为{}。", "Memory profile is {}.").format(
                mem.describe("profile", target["profile"])
            )
        )
        if "gear" in target:
            lines.append(
                tr("草稿中的控制器比例为 {}。", "The draft uses {} for the controller.").format(
                    mem.describe("gear", target["gear"])
                )
            )
        if target["profile"] == 1:
            cl, delay, active, command = (target[key] for key in mem.PRIMARY)
            if cl and delay and active:
                lines.append(
                    tr(
                        "主时序（tCL、tRCD、tRP、tRAS）为 `{}`，命令速率为 {}。",
                        "Primary timings (tCL, tRCD, tRP, tRAS) are `{}`. Command rate is {}.",
                    ).format(f"{cl}-{delay}-{delay}-{active}", mem.describe("nmode", command))
                )
    lines.extend(
        [
            "",
            tr("## 草稿修改表", "## Draft changes"),
            "",
            *_plan(now, patch, edits),
            "",
            tr("## 在 RU.EFI 中手动操作", "## Manual steps in RU.EFI"),
            "",
            tr(
                "1. 出现 Dell 标志时按 `F12`，选择 UEFI 启动介质，启动 RU.EFI。",
                "1. At the Dell logo, press `F12`, select the UEFI boot device and start RU.EFI.",
            ),
            tr(
                "2. 按 `Alt+=`，选择 `SaSetup` 并按 `Enter`。核对机型、主板、BIOS 版本、GUID、数据长度和原字节。如有不符，请退出并重新读取。",
                "2. Press `Alt+=`, select `SaSetup` and press `Enter`. Check the model, board, BIOS version, GUID, data size and original bytes. If anything differs, exit and refresh the readings.",
            ),
            _navigate(edits),
        ]
    )
    if patch:
        lines.extend(
            [
                tr(
                    "4. 用方向键选中表中的字节，按 `Enter`，输入两位十六进制目标值，再按 `Enter`。只修改表中列出的字节。",
                    "4. Use the arrow keys to select each listed byte. Press `Enter`, type the two-digit hex target and press `Enter` again. Edit only the listed bytes.",
                ),
                tr(
                    "5. 核对完整字段，按 `Ctrl+W` 保存。保存成功后重新打开 `SaSetup`，核对目标字节，再按 `Ctrl+Alt+Del` 重启。",
                    "5. Check the full fields and press `Ctrl+W` to save. After a successful save, reopen `SaSetup`, verify the target bytes and press `Ctrl+Alt+Del` to restart.",
                ),
                tr(
                    "6. 在 CorePilot 中重新读取 BIOS 内存设置，核对时序，并在内存详情中查看配置速率。",
                    "6. Refresh BIOS memory settings in CorePilot. Check the timings and open Memory details to verify the configured speed.",
                ),
                "",
                tr(
                    "**还原字节**　在 RU.EFI 中确认当前字节与目标值一致，逐项改回表中的原值。核对后按 `Ctrl+W` 保存并重启。",
                    "**Restore original bytes**  In RU.EFI, verify that the current bytes match the targets. Restore each original byte, check the values, press `Ctrl+W` to save and restart.",
                ),
            ]
        )
    else:
        lines.append(tr("4. 核对读数后退出。", "4. Check the readings and exit."))
    lines.extend(["", *_reference(snapshot, modules, now | patch)])
    return "\n".join(lines) + "\n"
