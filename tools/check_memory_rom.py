"""离线核对本机导出的 BIOS 镜像，只输出内存表单的版本和摘要。"""

import argparse
import json
import stat
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import memory_rom  # noqa: E402


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("image", type=Path, help="16 MiB BIOS 区域或 32 MiB SPI 镜像")
    path = parser.parse_args().image
    try:
        entry = path.stat()
        if not stat.S_ISREG(entry.st_mode) or entry.st_size not in (16 << 20, 32 << 20):
            raise ValueError("请选择 16 MiB 或 32 MiB 的本地镜像文件。")
        with path.open("rb") as f:
            result = memory_rom.inspect_image(f.read(entry.st_size + 1))
    except (OSError, ValueError) as exc:
        parser.error(str(exc))
    print(json.dumps(result, ensure_ascii=False, indent=2))


if __name__ == "__main__":
    main()
