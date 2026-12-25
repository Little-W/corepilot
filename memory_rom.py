"""从 Dell G15 5511 的只读 SPI 设备核对 UEFI 内存表单。"""

import hashlib
import lzma
import os
import stat
import struct
import threading
import uuid
from pathlib import Path

import firmware
import memory_ifr as mem

# Dell 1.29.0, Advanced FormSet. 所有位置均相对于所属区域起点。
_SECTION = 0x1D0090
_LENGTH = 0xA5AC4
_EXPANDED = 0x510010
_HII = 0x1172D0
_LZMA = uuid.UUID("ee4e5898-3914-4259-9d6e-dc7bd79403cf").bytes_le
_ADVANCED = uuid.UUID("e14f04fa-8706-4353-92f2-9c2424746f9f").bytes_le
_SECTION_HASH = "2194a41ad9403af928efde4b20cbd2219cd19a67e24a3e7df4780ed43c3b0bac"
_FORMS = {
    0x1028: "4bb9b9e0541d9d9e817d11a054c05beb8f82cd91e0b071945f18b3bdb45edcb9",
    0x101C: "3682dbd9824cf112f7bea1d0ee5313bc83ef7c0807a2ee6ef9dca9bc00e79233",
}
_LOCK = threading.Lock()


def _check(condition, what):
    if not condition:
        raise ValueError(f"本机 BIOS 的{what}与 Dell G15 5511 1.29.0 不匹配。")


def _base(descriptor):
    _check(len(descriptor) == 4096 and descriptor[16:20] == b"\x5a\xa5\xf0\x0f", "闪存描述符")
    entry = descriptor[22] * 16 + 4
    base, limit = struct.unpack_from("<HH", descriptor, entry)
    _check((base, limit) == (0x1000, 0x1FFF), "BIOS 区域")
    return base << 12


def _pread(fd, start, size):
    chunks = []
    for offset in range(0, size, 65536):
        count = min(size - offset, 65536)
        chunk = os.pread(fd, count, start + offset)
        if len(chunk) != count:
            raise OSError("BIOS 读取不完整，请重新导出。")
        chunks.append(chunk)
    return b"".join(chunks)


def _read_section():
    path = Path("/sys/class/mtd/mtd1")
    _check((path / "name").read_text().strip() == "BIOS", "设备名称")
    _check(int((path / "size").read_text()) == 32 << 20, "闪存容量")
    dev = (path.parent / "mtd1ro/dev").read_text().strip()
    fd = os.open("/dev/mtd1ro", os.O_RDONLY | os.O_NOFOLLOW | os.O_CLOEXEC)
    try:
        st = os.fstat(fd)
        _check(
            stat.S_ISCHR(st.st_mode) and dev == "90:3" and st.st_rdev == os.makedev(90, 3), "只读设备"
        )
        base = _base(_pread(fd, 0, 4096))
        return _pread(fd, base + _SECTION, _LENGTH)
    finally:
        os.close(fd)


def _expand(section):
    _check(len(section) == _LENGTH and hashlib.sha256(section).hexdigest() == _SECTION_HASH, "压缩段")
    _check(int.from_bytes(section[:3], "little") == len(section) and section[3] == 2, "节头")
    _check(section[4:20] == _LZMA and section[20:22] == b"\x18\x00", "压缩格式")
    decoder = lzma.LZMADecompressor(format=lzma.FORMAT_ALONE, memlimit=128 << 20)
    data = decoder.decompress(section[24:], max_length=_EXPANDED + 1)
    _check(decoder.eof and not decoder.unused_data and len(data) == _EXPANDED, "解压长度")
    return data


def _ops(data):
    pos = 0
    while pos < len(data):
        _check(pos + 2 <= len(data), "IFR 指令头")
        length = data[pos + 1] & 127
        _check(length >= 2 and pos + length <= len(data), "IFR 指令长度")
        yield pos, data[pos : pos + length]
        pos += length


def _forms(data):
    header = int.from_bytes(data[_HII : _HII + 4], "little")
    end = _HII + (header & 0xFFFFFF)
    _check(header >> 24 == 2 and end <= len(data), "HII 表单包")
    body = data[_HII + 4 : end]
    _check(body[:1] == b"\x0e" and body[2:18] == _ADVANCED, "Advanced 表单集")
    stores, forms, stack = {}, {}, []
    for pos, op in _ops(body):
        if op[0] == 0x26:
            _check(len(op) >= 27 and op[-1] == 0, "变量声明")
            name = op[26:-1].decode("ascii")
            if name in mem.STORES:
                ident, guid, attr, size = struct.unpack_from("<H16sIH", op, 2)
                _check(name not in stores and attr == 7, name)
                _check((str(uuid.UUID(bytes_le=guid)), size) == mem.STORES[name], name)
                stores[name] = ident
        if op[0] == 0x29:
            _check(stack and len(op) == 2, "IFR 作用域")
            offset, opening = stack.pop()
            if opening[0] == 1:
                key = int.from_bytes(opening[2:4], "little")
                if key in _FORMS:
                    raw = body[offset : pos + 2]
                    _check(
                        key not in forms and hashlib.sha256(raw).hexdigest() == _FORMS[key],
                        f"表单 0x{key:04X}",
                    )
                    forms[key] = raw
        elif op[1] & 128:
            stack.append((pos, op))
    _check(not stack and forms.keys() == _FORMS.keys(), "内存表单")
    _check(stores.keys() == mem.STORES.keys() and stores["SaSetup"] == 2, "变量列表")
    return forms


def _choices(raw, pos, width):
    options = []
    depth = 1
    for _, child in _ops(raw[pos:]):
        if child[0] == 0x29:
            depth -= 1
            if depth == 0:
                return options
        elif child[1] & 128:
            depth += 1
        if child[0] == 9:
            _check(len(child) == 6 + width and (1 << child[5]) == width, "选项宽度")
            options.append(int.from_bytes(child[6:], "little"))
    raise ValueError("未找到内存选项结束标记。")


def _fields(forms):
    by_offset = {f.offset: key for key, f in mem.FIELDS.items()}
    seen = set()
    rates = {}
    clock = None
    for raw in forms.values():
        for pos, op in _ops(raw):
            if op[0] not in (5, 7):
                continue
            _check(len(op) >= 14, "问题长度")
            question, store, offset = struct.unpack_from("<HHH", op, 6)
            if store != 2 or offset not in by_offset:
                continue
            key = by_offset[offset]
            field = mem.FIELDS[key]
            w = 1 << (op[13] & 3)
            _check(w == field.size and len(op) == 14 + 3 * w and op[1] & 128, field.title)
            if op[0] == 7:
                low, high, step = (
                    int.from_bytes(op[i : i + w], "little") for i in range(14, len(op), w)
                )
                _check(step == 1 and range(low, high + 1) == field.values, field.title)
            else:
                values = _choices(raw, pos + len(op), w)
                if key == "rate":
                    _check(
                        pos >= 10
                        and raw[pos - 10 : pos - 8] == b"\x12\x86"
                        and raw[pos - 4 : pos] == b"\x17\x02\x29\x02",
                        "速率条件",
                    )
                    ref_id, ref = struct.unpack_from("<HH", raw, pos - 8)
                    _check(ref not in rates and ref in mem.RATES, "速率分组")
                    _check(tuple(v for v in values if v <= 3200) == mem.RATES[ref], "速率编码")
                    rates[ref] = ref_id
                else:
                    _check(sorted(values) == list(field.values), field.title)
            _check(key == "rate" or key not in seen, field.title)
            seen.add(key)
            if key == "ref":
                clock = question
    _check(seen == mem.FIELDS.keys(), "内存字段")
    _check(clock is not None and rates == dict.fromkeys(mem.RATES, clock), "参考时钟条件")


def manifest():
    return dict(
        version="1.29.0",
        board="0YC2KJ",
        section=_SECTION_HASH,
        forms={f"0x{n:04X}": d for n, d in _FORMS.items()},
        fields=len(mem.FIELDS),
    )


def verify(section):
    """仅返回核实过的版本和摘要，不返回固件内容。"""
    _fields(_forms(_expand(section)))
    return manifest()


def inspect_image(data):
    """离线核验 16 MiB BIOS 区域或含 Intel 描述符的 32 MiB 镜像。"""
    _check(len(data) in (16 << 20, 32 << 20), "镜像大小")
    offset = _SECTION + (_base(data[:4096]) if len(data) == 32 << 20 else 0)
    return verify(data[offset : offset + _LENGTH])


def snapshot(data):
    info = data.get("fw_info", {})
    platform = {k: info.get(k) for k in ("vendor", "product", "bios", "date")}
    _check(
        tuple(platform.values()) == ("Dell Inc.", "Dell G15 5511", "1.29.0", "04/11/2024"), "设备和版本"
    )
    _check(data.get("fw_ifr", {}).get("status") == "matched", "EFI 变量")
    if data.get("fw_pending_reboot") is not False:
        raise ValueError("请确认 BIOS 没有待重启的设置，重新读取后再导出。")
    return dict(
        fw_info=platform, fw_ifr=data["fw_ifr"], fw_memory=data["fw_memory"], fw_pending_reboot=False
    )


def live():
    """在同一次请求内检查设置是否稳定，只访问已识别的本机设备。"""
    if not _LOCK.acquire(blocking=False):
        raise RuntimeError("正在核对 BIOS，请稍后再试。")
    try:
        settings = snapshot(firmware.read_settings())
        try:
            proof = verify(_read_section())
        except OSError as exc:
            raise RuntimeError("无法从本机只读设备读取 BIOS 表单。") from exc
        if settings != snapshot(firmware.read_settings()):
            raise RuntimeError("内存设置已变化，请重新读取后再导出。")
        return dict(settings=settings, rom=proof)
    finally:
        _LOCK.release()
