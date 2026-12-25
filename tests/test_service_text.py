"""Client-side localization of simulated CorePilot service replies."""

import unittest
from copy import deepcopy
from unittest.mock import patch

from service_text import localize_reply, message


class ServiceTextTests(unittest.TestCase):
    def setUp(self):
        self.enterContext(patch("i18n._language", "en"))

    def test_chinese_reply_is_unchanged(self):
        data = {
            "op": "read",
            "power_owner": {"active": False, "message": "未接管系统电源管理"},
            "service": {"reason": "手动应用", "issue": "请先完成确认"},
            "settings": {"warnings": ["温度上限已锁定"]},
            "error": "服务正在退出",
        }
        original = deepcopy(data)
        with patch("i18n._language", "zh"):
            self.assertEqual(localize_reply(data), original)
            self.assertEqual(message("服务正在退出"), "服务正在退出")

    def test_only_service_text_is_translated(self):
        name = "服务正在退出"
        owner = {"active": True, "message": "CorePilot 已接管系统电源管理"}
        data = {
            "op": "sample",
            "protocol": 2,
            "power_owner": owner,
            "service": dict(power_owner=owner, reason=name, active=name, rule=name, issue=name),
            "board": {"name": name, "message": name, "warnings": [name]},
            "sample": {"gpus": [{"name": name, "error": name}], "limits": [name]},
            "settings": {
                "lact_profile": "name:" + name,
                "lact_profiles": [name],
                "fw_options": {"fw_thermal": [name]},
                "fw_info": {"product": name},
                "fw_ifr": {
                    "values": {"key": name},
                    "status": "unverified",
                    "message": "变量长度不匹配。",
                },
                "dell_rgb": {"name": name},
                "warnings": [name],
            },
            "error": name,
        }
        original = deepcopy(data)
        expected = deepcopy(data)
        expected["service"]["issue"] = expected["error"] = "The service is shutting down."
        expected["settings"]["warnings"] = [expected["error"]]
        expected["settings"]["fw_ifr"]["message"] = "Unexpected EFI variable size."
        expected["power_owner"]["message"] = "CorePilot is managing system power."
        result = localize_reply(data)
        self.assertEqual(data, original)
        self.assertEqual(result, expected)
        self.assertEqual(localize_reply(result), result)

    def test_power_management(self):
        for source, expected in (
            ("未接管系统电源管理", "not managing"),
            ("正在恢复系统电源管理", "Restoring"),
            (
                "CorePilot 已接管系统电源管理，已暂停 tuned.service、tlp.service",
                "tuned.service, tlp.service",
            ),
            ("接管系统电源管理失败，tuned.service 仍在运行，无法安全接管", "tuned.service"),
            ("接管系统电源管理失败，tlp.service 状态异常或正在切换，请稍后重试", "tlp.service"),
            (
                "恢复系统电源管理失败，tlp.service 启动后未进入运行状态，tuned.service 服务状态尚未稳定",
                "tuned.service",
            ),
        ):
            with self.subTest(source=source):
                result = localize_reply({"service": {"power_owner": {"message": source}}})
                text = result["service"]["power_owner"]["message"]
                self.assertIn(expected, text)
                self.assertNotRegex(text, r"[一-鿿]")

    def test_service_reason_is_distinct_from_rule_and_profile_names(self):
        for reason, rule, expected in (
            ("手动应用", "", "Applied manually"),
            ("默认方案", "", "Default profile"),
            ("默认方案", "默认方案", "默认方案"),
            ("规则 12", "规则 12", "Rule 12"),
            ("接通电源", "接通电源", "Plugged in"),
            ("使用电池", "使用电池", "On battery"),
            ("CPU 温度提醒", "CPU 温度提醒", "CPU temperature alert"),
            ("GPU 温度提醒", "GPU 温度提醒", "GPU temperature alert"),
            ("剩余电量提醒", "剩余电量提醒", "Battery level alert"),
            ("我的温度提醒", "我的温度提醒", "我的温度提醒"),
        ):
            with self.subTest(reason=reason, rule=rule):
                status = dict(active="日常均衡", rule=rule, reason=reason)
                self.assertEqual(
                    localize_reply({"service": status})["service"], status | {"reason": expected}
                )

    def test_nested_issues_preserve_profile_name_and_details(self):
        issue = "自动应用 自定义，{CPU} 失败，显卡服务请求失败，找不到名为“游戏”的显卡方案。"
        result = localize_reply({"service": {"issue": issue}})
        self.assertIn("自定义，{CPU}", result["service"]["issue"])
        self.assertIn("GPU profile “游戏”", result["service"]["issue"])
        name = "游戏。恢复失败，{模式}"
        self.assertIn(name, message(f"显卡服务请求失败，找不到名为“{name}”的显卡方案。"))
        detail = "[Errno 13] /sys/设备/文件"
        self.assertTrue(message("规则未加载，" + detail).endswith(detail))
        self.assertIn(
            "Keyboard lighting sent", message("已发送键盘灯效，重新读取硬件时出错，" + detail)
        )

    def test_warnings_and_lact_errors(self):
        settings = {
            "warnings": [
                "offsets.cache 读取失败，OC mailbox 电压域 2 状态码 3，响应 0x000000000000000f",
                "idle_limit 不可修改，已启用的空闲状态不连续",
                "功率 MSR 不可用，MSR 0x610 读取不完整",
                "pp1 能量计数读取失败，permission denied",
            ],
            "dell_warnings": [
                "处理器风扇增量读取失败，EIO",
                "系统键盘背光当前为零，若灯效不可见，请调高背光亮度。",
            ],
            "fw_warnings": ["此机型仅提供固件信息查看。"],
            "lact_error": "显卡服务请求失败，显卡服务响应格式无效。",
        }
        result = localize_reply({"settings": settings})["settings"]
        self.assertNotRegex(str(result), r"[一-鿿]")
        for detail in (
            "offsets.cache",
            "0x000000000000000f",
            "idle_limit",
            "MSR 0x610",
            "pp1",
            "permission denied",
        ):
            self.assertIn(detail, str(result["warnings"]))
        self.assertIn("EIO", result["dell_warnings"][0])
        self.assertIn("Fans", result["dell_warnings"][0])
        self.assertTrue(result["dell_warnings"][1].startswith("The keyboard backlight is off"))

    def test_recovery(self):
        source = "确认已超时，保留了外部修改的参数 pl1、offsets.core。原 pl2 低于当前 pl1，未恢复 pl2。已恢复 turbo，恢复后读取失败，EIO"
        result = localize_reply(dict(op="timeout", error=source, restored=False, pending=True))
        self.assertFalse(result["restored"])
        self.assertTrue(result["pending"])
        self.assertNotRegex(result["error"], r"[一-鿿]")
        for word in ("pl1", "offsets.core", "pl2", "turbo", "EIO"):
            self.assertIn(word, result["error"])
        for text in (
            "超时恢复失败，未能恢复 pl1、pl2。部分参数已锁定",
            "未能恢复 offsets、turbo。电压域不可用。在线处理器列表已改变",
            "设置失败，temp_limit 回读不符，预期 90，读取到 80，回滚失败 temp_limit 温度上限已锁定",
            "部分参数已锁定。恢复失败，电压域不可用、显卡方案不存在",
        ):
            with self.subTest(text=text):
                self.assertNotRegex(message(text), r"[一-鿿]")

    def test_bios_and_hardware_details(self):
        for source, detail in (
            ("本机 BIOS 的表单 0x101C与 Dell G15 5511 1.29.0 不匹配。", "0x101C"),
            ("本机 BIOS 的SaSetup与 Dell G15 5511 1.29.0 不匹配。", "SaSetup"),
            ("本机 BIOS 的CAS 延迟 · tCL与 Dell G15 5511 1.29.0 不匹配。", "tCL"),
            ("正在核对 BIOS，请稍后再试。", "BIOS verification"),
            ("内存设置已变化，请重新读取后再导出。", "Memory"),
            ("固件写入失败，以下参数未能确认恢复原值。CAS 延迟 tCL、内存传输速率上限", "tCL"),
            ("AlienFX 命令 21 00 03 应答无效，收到 64 字节，开头为 00 aa 42。请重试。", "00 aa 42"),
            ("处理器风扇增量最终回读不符，预期 80，实际 32", "80"),
            ("ring_min 必须为 8 至 38 的整数", "ring_min"),
        ):
            with self.subTest(source=source):
                text = message(source)
                self.assertIn(detail, text)
                self.assertNotRegex(text, r"[一-鿿]")
                if "Dell G15" in source:
                    self.assertIn("Dell G15 5511", text)
                    self.assertIn("1.29.0", text)

    def test_unknown_details_and_missing_values(self):
        for text in ("驱动原始信息。请先完成确认", "custom: 请求无效", "未识别的消息", None, 0):
            self.assertEqual(message(text), text)
        for msg in (
            {},
            {"settings": None},
            {"error": None, "service": {"issue": None}},
            {"settings": {"warnings": [None, {"message": "请求无效"}]}},
        ):
            self.assertEqual(localize_reply(msg), msg)
