"""使用合成的表单和项目定义测试离线 IFR 校验。"""

import io
import sys
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch

from tools import check_memory_ifr as checker


def field(offset, size, values):
    return SimpleNamespace(offset=offset, size=size, values=values)


def layout():
    names = ["Setup", "SaSetup", "CpuSetup", "MeSetup", "PchSetup", "SiSetup"]
    stores = {name: (f"fde12345-7890-4567-a001-{i:012x}", 0x80 + i) for i, name in enumerate(names)}
    return SimpleNamespace(
        STORES=stores,
        FIELDS={
            "rate": field(8, 2, (0, 1067, 1400)),
            "gear": field(10, 1, (0, 1, 2)),
            "profile": field(11, 1, (0, 1)),
            "ref": field(12, 1, (0, 1)),
            "ratio": field(13, 1, range(1, 10)),
            "tcl": field(14, 1, range(4, 13)),
            "trcd_rp": field(15, 1, (5, 8)),
            "tras": field(16, 2, (0, 26)),
            "trefi": field(18, 2, (0, 65535)),
            "twr": field(20, 1, (0, 3)),
        },
        RATES={0: (0, 1067), 1: (0, 1400)},
    )


def question(title, qid, offset, size, high, options=None):
    kind = "Numeric" if options is None else "One Of"
    yield (
        f"{kind}: {title}, VarStoreInfo (VarOffset/VarName): {offset:#x}, VarStore: 0x2, "
        f"QuestionId: {qid:#x}, Size: {size}, Min: 0x0, Max {high:#x}, Step: {int(options is None):#x}"
    )
    if options is None:
        yield "End"
        return
    for label, value in options:
        yield f"One Of Option: {label}, Value ({size * 8} bit): {value:#x}"
    yield "End One Of"


def data(model):
    yield "Form Set: Other [00112233-4455-6677-8899-aabbccddeeff]"
    yield "Warning If: test\x00"
    yield "End Form Set"
    yield "Form Set: Intel Advanced Menu [aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee]"
    for i, (name, (guid, size)) in enumerate(model.STORES.items(), 1):
        yield f"VarStoreEFI: VarStoreId: {i:#x} [{guid.upper()}], Attrubutes: 7, Size: {size:X}, Name: {name}"
    yield "Form: Memory Configuration, FormId: 0x1028"
    for branch, speed in ((1, 1400), (0, 1067)):
        yield "Suppress If"
        yield f"QuestionId: 0x30 equals value {branch:#x}"
        yield "Not"
        yield "End"
        yield from question(
            "Maximum Memory Frequency",
            branch + 1,
            8,
            2,
            4000,
            [("Auto", 0), (str(speed), speed), ("4000", 4000)],
        )
        yield "End If"
    yield from question("Sets the gear ratio when SAGV is disabled", 3, 10, 1, 2)
    yield "End Form"
    yield "Form: Memory Overclocking Menu, FormId: 0x101C"
    yield from question(
        "Memory profile",
        4,
        11,
        1,
        2,
        [("Default profile", 0), ("Custom profile", 1), ("XMP profile 1", 2)],
    )
    yield from question("Memory Reference Clock", 0x30, 12, 1, 1, [("133", 0), ("100", 1)])
    yield from question("Memory Ratio", 6, 13, 1, 15)
    yield from question("tCL", 7, 14, 1, 24)
    yield from question("tRCD/tRP", 8, 15, 1, 9)
    yield from question("tRAS", 9, 16, 2, 35)
    yield from question("tREFI", 10, 18, 2, 65535)
    yield from question("tWR", 11, 20, 1, 7, [("Auto", 0), ("3", 3), ("7", 7)])
    yield "End Form"
    yield "End Form Set"


class IfrTests(unittest.TestCase):
    def setUp(self):
        self.model = layout()
        self.text = "\r\n".join(
            f"0x{idx:X} \t{instruction} {{00 11}}" for idx, instruction in enumerate(data(self.model))
        )

    def reject(self, original, replacement, expected):
        self.assertIn(original, self.text)
        with self.assertRaisesRegex(ValueError, expected):
            checker.check_ifr(self.text.replace(original, replacement, 1), self.model)

    def test_project_subsets_nul_and_reversed_branches(self):
        self.assertEqual(checker.check_ifr(self.text, self.model), sorted(self.model.FIELDS))

    def test_store_identity_length_and_presence(self):
        self.reject("Attrubutes: 7", "Attrubutes: 3", "EFI 属性")
        self.reject("FormId: 0x1028", "FormId: 0x1027", "表单编号")
        self.reject("FormId: 0x101C", "FormId: 0x101D", "表单编号")
        self.reject("FDE12345", "FDE12346", "Setup GUID")
        self.reject("Size: 81", "Size: 82", "SaSetup 长度")
        self.reject("VarStoreId: 0x2", "VarStoreId: 0x7", "SaSetup")
        self.reject("VarStoreId: 0x3", "VarStoreId: 0x2", "SaSetup")
        self.reject("Name: MeSetup", "Name: Other", "MeSetup")
        self.reject("Name: MeSetup", "Name: Setup", "重复")

    def test_form_scope_and_truncation(self):
        self.reject("Intel Advanced Menu", "Other", "Intel Advanced Menu")
        self.reject("Memory Configuration,", "Other,", "Memory Configuration")
        self.reject("End Form {", "Other {", "结束")
        self.reject("End One Of", "End", "End One Of")
        self.reject("Numeric: tREFI,", "Numeric: Other,", "trefi")
        self.reject("Numeric: tREFI,", "Numeric: tRAS,", "tras")

    def test_each_required_field_is_checked_against_project(self):
        for key, spec in self.model.FIELDS.items():
            with self.subTest(key=key), self.assertRaisesRegex(ValueError, key):
                changed = layout()
                changed.FIELDS[key].offset = spec.offset + 1
                checker.check_ifr(self.text, changed)
        self.reject("0x10, VarStore: 0x2", "0x10, VarStore: 0x1", "tras")
        self.reject("0x9, Size: 2", "0x9, Size: 1", "tras")
        self.reject("0x1, Size: 2", "0x1, Size: 1", "rate")

    def test_numeric_bounds_and_steps(self):
        self.reject("Max 0xffff", "Max 0xfffe", "trefi")
        self.reject("Max 0x18, Step: 0x1", "Max 0x18, Step: 0x2", "tcl")
        self.reject("Max 0x9", "Max 0x100", "trcd_rp")
        self.reject("Max 0x2, Step: 0x1", "Max 0x2, Step: 0x0", "gear")

    def test_rate_branches_and_reference_clock(self):
        self.reject("equals value 0x1", "equals value 0x0", "rate")
        self.reject("0x30 equals", "0x31 equals", "rate")
        self.reject("Not {", "Other {", "rate")
        self.reject("Option: 133,", "Option: 100,", "ref")
        self.reject("1067, Value (16 bit): 0x42b", "1400, Value (16 bit): 0x578", r"rate\[0\]")
        self.reject("1400, Value (16 bit): 0x578", "1067, Value (16 bit): 0x42b", r"rate\[1\]")
        self.model.FIELDS["rate"].values = (0, 1067, 1400, 1800)
        with self.assertRaisesRegex(ValueError, "RATES"):
            checker.check_ifr(self.text, self.model)

    def test_option_encoding_and_allowed_values(self):
        self.reject("1400, Value (16 bit)", "1400, Value (8 bit)", "rate")
        self.reject(
            "Custom profile, Value (8 bit): 0x1", "Custom profile, Value (8 bit): 0x0", "profile"
        )
        self.model.FIELDS["twr"].values = (0, 4)
        with self.assertRaisesRegex(ValueError, "twr"):
            checker.check_ifr(self.text, self.model)

    def test_cli(self):
        with (
            patch.dict(sys.modules, memory_ifr=self.model),
            patch.object(Path, "read_text", return_value=self.text) as read,
            patch("sys.stdout", new_callable=io.StringIO) as out,
            patch("sys.stderr", new_callable=io.StringIO) as err,
        ):
            self.assertEqual(checker.main(["BIOS IFR.txt"]), 0)
            self.assertIn("校验通过", out.getvalue())
            read.return_value = ""
            self.assertEqual(checker.main(["BIOS IFR.txt"]), 1)
            self.assertIn("校验失败", err.getvalue())
            read.side_effect = FileNotFoundError("未找到文件")
            self.assertEqual(checker.main(["missing"]), 1)
            self.assertIn("未找到文件", err.getvalue())
