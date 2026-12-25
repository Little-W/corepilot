"""通过模拟的硬件、单调时钟和输入输出测试会话及方案处理。"""

import io
import json
import signal
import unittest
from copy import deepcopy
from unittest.mock import call, patch

import helper
import profiles


class SessionTests(unittest.TestCase):
    def setUp(self):
        self.enterContext(patch.object(helper, "_stopping", False))
        self.read = self.enterContext(patch.object(helper, "read_settings"))
        self.write = self.enterContext(patch.object(helper, "apply_settings"))
        self.meter = self.enterContext(patch.object(helper, "Telemetry")).return_value
        self.clock = self.enterContext(patch.object(helper, "time")).monotonic
        self.clock.return_value = 100.0
        self.session = helper.Session()
        self.initial = {"pl1": 45, "turbo": True, "offsets": {"core": 0, "cache": -5}}
        self.change = {"pl1": 35, "offsets": {"core": -20}}
        self.before = {"pl1": 45, "offsets": {"core": 0}}
        self.applied = {"pl1": 35, "turbo": True, "offsets": {"core": -19.53125, "cache": -5}}
        self.request = {"op": "apply", "patch": self.change, "expected": self.before}
        self.read.side_effect = [self.initial, self.applied, self.applied, self.initial]

    def assert_idle(self):
        self.assertIsNone(self.session.applied)
        self.assertIsNone(self.session.pending)
        self.assertIsNone(self.session.deadline)

    def test_confirm_before_deadline(self):
        result = self.session.handle(self.request)
        self.assertEqual(
            result, {"seconds": helper.TIMEOUT, "previous": self.before, "settings": self.applied}
        )
        self.assertEqual(self.session.deadline, 100 + helper.TIMEOUT)
        self.clock.return_value = 100 + helper.TIMEOUT - 0.001
        self.assertEqual(self.session.handle({"op": "keep"}), {"kept": True})
        self.assert_idle()
        self.session.restore()
        with self.assertRaises(ValueError):
            self.session.handle({"op": "keep"})
        self.write.assert_called_once_with(self.change)

    def test_boosted_core_and_positive_voltage_revert_on_timeout(self):
        prior = {"ratios": [46, 46] + [45] * 6, "offsets": {"core": -49.8046875}}
        requested = {"ratios": [50, 46] + [45] * 6, "offsets": {"core": 50}}
        applied = requested | {"offsets": {"core": 49.8046875}}
        self.read.side_effect = [prior, applied, applied, prior]
        self.session.handle(dict(op="apply", patch=requested, expected=prior))
        self.clock.return_value = self.session.deadline
        with self.assertRaisesRegex(ValueError, "超时"):
            self.session.handle({"op": "keep"})
        self.assert_idle()
        self.assertEqual(self.write.call_args_list, [call(requested), call(prior)])

    def test_confirm_at_deadline_restores_once(self):
        self.session.handle(self.request)
        self.clock.return_value = 100 + helper.TIMEOUT
        with self.assertRaisesRegex(ValueError, "超时"):
            self.session.handle({"op": "keep"})
        self.assert_idle()
        self.session.restore()
        self.assertEqual(self.write.call_args_list, [call(self.change), call(self.before)])

    def test_revert_only_modified_fields_and_voltage_domains(self):
        self.session.handle(self.request)
        result = self.session.handle({"op": "revert"})
        self.assertEqual(result, {"settings": self.initial, "restored": True})
        self.assert_idle()
        self.session.restore()
        self.assertEqual(
            self.write.call_args_list, [call(self.change), call({"pl1": 45, "offsets": {"core": 0}})]
        )

    def test_external_power_change_preserved_on_revert(self):
        current = dict(self.applied, pl1=42)
        restored = dict(self.initial, pl1=42)
        self.read.side_effect = [self.initial, self.applied, current, restored]
        self.session.handle(self.request)
        reply = self.session.handle({"op": "revert"})
        self.assertFalse(reply["restored"])
        self.assertIn("pl1", reply["error"])
        self.assertIn("外部", reply["error"])
        self.assertEqual(reply["settings"], restored)
        self.assert_idle()
        self.assertEqual(self.write.call_args_list, [call(self.change), call({"offsets": {"core": 0}})])

    def test_conflicting_power_limits_do_not_prevent_independent_restore(self):
        for original, changed, external, blocked in (
            ((45, 60), (35, 50), (35, 40), "pl1"),
            ((35, 50), (45, 70), (55, 70), "pl2"),
        ):
            with self.subTest(blocked=blocked):
                old = {"pl1": original[0], "pl2": original[1], "turbo": True}
                applied = {"pl1": changed[0], "pl2": changed[1], "turbo": False}
                current = {"pl1": external[0], "pl2": external[1], "turbo": False}
                self.read.side_effect = [old, applied, current, dict(current, turbo=True)]
                self.session.handle({"op": "apply", "patch": applied, "expected": old})
                reply = self.session.handle({"op": "revert"})
                self.assertFalse(reply["restored"])
                self.assertIn("未恢复 " + blocked, reply["error"])
                self.assertIn("已恢复 turbo", reply["error"])
                self.write.assert_called_with({"turbo": True})
                self.assert_idle()

    def test_restore_voltage_domains_individually(self):
        request = {
            "op": "apply",
            "patch": {"offsets": {"core": -20, "cache": -15}},
            "expected": {"offsets": {"core": 0, "cache": -5}},
        }
        actual = {"offsets": {"core": -19.53125, "cache": -14.6484375}}
        current = {"offsets": {"core": -19.53125, "cache": -8}}
        restored = {"offsets": {"core": 0, "cache": -8}}
        self.read.side_effect = [self.initial, actual, current, restored]
        self.session.handle(request)
        reply = self.session.handle({"op": "revert"})
        self.assertFalse(reply["restored"])
        self.assertIn("offsets.cache", reply["error"])
        self.assertEqual(reply["settings"], restored)
        self.assertEqual(
            self.write.call_args_list, [call(request["patch"]), call({"offsets": {"core": 0}})]
        )

    def test_all_parameters_changed_externally(self):
        current = {"pl1": 41, "offsets": {"core": -8}}
        self.read.side_effect = [self.initial, self.applied, current, current]
        self.session.handle(self.request)
        reply = self.session.handle({"op": "revert"})
        self.assertFalse(reply["restored"])
        for field in ("pl1", "offsets.core"):
            self.assertIn(field, reply["error"])
        self.write.assert_called_once_with(self.change)
        self.assert_idle()

    def test_read_failure_does_not_prevent_restore(self):
        self.read.side_effect = [self.initial, self.applied, OSError(), OSError("设备不可用")]
        self.session.handle(self.request)
        reply = self.session.handle({"op": "revert"})
        self.assertTrue(reply["restored"])
        self.assertIn("读取失败", reply["error"])
        self.assertEqual(self.write.call_args_list, [call(self.change), call(self.before)])
        self.assert_idle()

    def test_restore_missing_domains_without_overwriting_known_changes(self):
        self.read.side_effect = [self.initial, self.applied, {"pl1": 38, "offsets": {"cache": -5}}]
        self.session.handle(self.request)
        warning = self.session.restore()
        self.assertIn("pl1", warning)
        self.write.assert_called_with({"offsets": {"core": 0}})
        self.assert_idle()

    def test_late_confirmation_preserves_external_changes(self):
        self.read.side_effect = [self.initial, self.applied, dict(self.applied, pl1=43)]
        self.session.handle(self.request)
        self.clock.return_value = self.session.deadline + 1
        with self.assertRaisesRegex(ValueError, "超时.*pl1"):
            self.session.handle({"op": "keep"})
        self.assert_idle()
        self.write.assert_called_with({"offsets": {"core": 0}})

    def test_undo_after_confirmation_uses_actual_voltage_reading(self):
        self.read.side_effect = [self.initial, self.applied, self.applied, self.initial]
        result = self.session.handle(self.request)
        self.session.handle({"op": "keep"})
        expected = {"pl1": 35, "offsets": {"core": -19.53125}}
        undo = self.session.handle({"op": "apply", "patch": result["previous"], "expected": expected})
        self.assertEqual(undo["previous"], expected)
        self.assertEqual(undo["settings"], self.initial)
        self.assertEqual(self.session.handle({"op": "keep"}), {"kept": True})
        self.assert_idle()
        self.assertEqual(self.write.call_args_list, [call(self.change), call(self.before)])

    def test_undo_rejects_change_since_confirmation(self):
        self.read.side_effect = [self.initial, self.applied, dict(self.applied, pl1=38)]
        result = self.session.handle(self.request)
        self.session.handle({"op": "keep"})
        with self.assertRaises(ValueError):
            self.session.handle(
                {
                    "op": "apply",
                    "patch": result["previous"],
                    "expected": {"pl1": 35, "offsets": {"core": -19.53125}},
                }
            )
        self.assert_idle()
        self.write.assert_called_once_with(self.change)

    def test_pending_change_prevents_second_apply(self):
        self.session.handle(self.request)
        with self.assertRaises(ValueError):
            self.session.handle({"op": "apply", "patch": {"turbo": False}, "expected": {"turbo": True}})
        self.assertEqual(self.session.pending, self.before)
        self.assertEqual(self.session.deadline, 100 + helper.TIMEOUT)
        self.write.assert_called_once_with(self.change)

    def test_reject_external_change_before_apply(self):
        for changed in ({"pl1": 42}, {"offsets": {"core": -1, "cache": -5}}):
            with self.subTest(changed=changed):
                self.read.side_effect = [dict(self.initial, **changed)]
                with self.assertRaisesRegex(ValueError, "变化"):
                    self.session.handle(self.request)
                self.assert_idle()
        self.write.assert_not_called()

    def test_unrelated_changes_do_not_prevent_apply(self):
        current = {"pl1": 45, "turbo": False, "offsets": {"core": 0, "cache": -8}}
        latest = {"pl1": 35, "turbo": False, "offsets": {"core": -19.53125, "cache": -8}}
        self.read.side_effect = [current, latest]
        result = self.session.handle(self.request)
        self.assertEqual(result["previous"], self.before)
        self.assertEqual(result["settings"], latest)
        self.write.assert_called_once_with(self.change)

    def test_missing_or_incomplete_expected_values(self):
        self.read.side_effect = None
        self.read.return_value = self.initial
        for extra in ({}, {"expected": {"pl1": 45}}, {"expected": self.initial}):
            with self.subTest(extra=extra), self.assertRaises(ValueError):
                self.session.handle({"op": "apply", "patch": self.change, **extra})
        self.assert_idle()
        self.write.assert_not_called()

    def test_invalid_or_unavailable_parameters(self):
        for change in (
            None,
            [],
            {},
            {"unknown": 1},
            {"pl2": 60},
            {"offsets": []},
            {"offsets": {}},
            {"offsets": {"gpu": -8}},
        ):
            with self.subTest(change=change), self.assertRaises(ValueError):
                helper.previous(self.initial, change)

    def test_unrestorable_original_values_prevent_write(self):
        for old, change in (
            ({"pl1": 151}, {"pl1": 40}),
            ({"tau": 0}, {"tau": 20}),
            ({"offsets": {"core": -201}}, {"offsets": {"core": -10}}),
            ({"ratios": [50] * 8}, {"ratios": [40] * 8}),
        ):
            with self.subTest(old=old):
                self.read.side_effect = [old]
                with self.assertRaisesRegex(ValueError, "原参数"):
                    self.session.handle({"op": "apply", "patch": change, "expected": old})
                self.assert_idle()
        self.write.assert_not_called()

    def test_unmodified_fields_do_not_require_validation(self):
        old = dict(self.initial, pl2=160, offsets={"core": 0, "cache": -210})
        self.read.side_effect = [old, self.applied]
        self.session.handle(self.request)
        self.write.assert_called_once_with(self.change)

    def test_incomplete_readback_restores_and_rejects_confirmation(self):
        for actual in (
            {"warnings": ["无法读取"]},
            {"offsets": {"core": -20}},
            {"pl1": 35},
            {"pl1": 35, "offsets": {"cache": -5}},
        ):
            with self.subTest(actual=actual):
                self.write.reset_mock()
                self.read.side_effect = [self.initial, actual]
                with self.assertRaisesRegex(ValueError, "写入后"):
                    self.session.handle(self.request)
                self.assert_idle()
                with self.assertRaises(ValueError):
                    self.session.handle({"op": "keep"})
                self.assertEqual(self.write.call_args_list, [call(self.change), call(self.before)])

    def test_unverified_write_cannot_be_confirmed_after_failed_restore(self):
        self.read.side_effect = [self.initial, {}]
        self.write.side_effect = [None, OSError("恢复失败"), None]
        with self.assertRaises(OSError):
            self.session.handle(self.request)
        with self.assertRaises(ValueError):
            self.session.handle({"op": "keep"})
        self.session.restore()
        self.assert_idle()
        self.assertEqual(
            self.write.call_args_list, [call(self.change), call(self.before), call(self.before)]
        )

    def test_read_failure_before_apply(self):
        self.read.side_effect = OSError("读取失败")
        with self.assertRaises(OSError):
            self.session.handle(self.request)
        self.assert_idle()
        self.write.assert_not_called()

    def test_apply_failure_does_not_schedule_restore(self):
        self.write.side_effect = RuntimeError("写入失败")
        with self.assertRaises(RuntimeError):
            self.session.handle(self.request)
        self.assert_idle()
        self.session.restore()
        self.write.assert_called_once_with(self.change)
        self.read.assert_called_once_with()

    def test_read_failure_after_apply_restores_previous_values(self):
        self.read.side_effect = [self.initial, OSError("读取失败")]
        with self.assertRaises(OSError):
            self.session.handle(self.request)
        self.assert_idle()
        self.assertEqual(self.write.call_args_list, [call(self.change), call(self.before)])

    def test_failed_restore_can_be_retried(self):
        self.read.side_effect = [self.initial, self.applied, self.applied, self.applied]
        self.write.side_effect = [None, OSError("恢复失败"), None]
        self.session.handle(self.request)
        with self.assertRaises(OSError):
            self.session.handle({"op": "revert"})
        self.assertEqual(self.session.pending, self.before)
        self.assertEqual(self.session.deadline, 100 + helper.TIMEOUT)
        self.assertEqual(self.read.call_count, 3)
        self.session.restore()
        self.assert_idle()
        self.assertEqual(
            self.write.call_args_list, [call(self.change), call(self.before), call(self.before)]
        )

    def serve_requests(self, *messages, expire=False, late_keep=False):
        """通过内存中的 JSON 消息执行服务循环，最后模拟输入管道关闭。"""
        data = b"".join(json.dumps(msg).encode() + b"\n" for msg in messages)
        output = io.StringIO()

        def events_in_order():
            yield [0], [], []
            if expire:
                self.clock.return_value = 100 + helper.TIMEOUT + 1
                yield [], [], []
            if late_keep:
                yield [0], [], []
            yield [0], [], []

        with (
            patch.object(helper, "os") as system,
            patch.object(helper, "fcntl"),
            patch.object(helper, "select") as events,
            patch("sys.stdout", output),
        ):
            system.geteuid.return_value = 0
            system.open.return_value = 17
            chunks = [data]
            if late_keep:
                chunks.append(b'{"op":"keep"}\n')
            system.read.side_effect = [*chunks, b""]
            events.select.side_effect = events_in_order()
            helper.serve()
            system.close.assert_called_once_with(17)
        return [json.loads(line) for line in output.getvalue().splitlines()]

    def test_timeout_without_client_request(self):
        replies = self.serve_requests(self.request, expire=True)
        self.assertIsInstance(replies[0].pop("memory"), list)
        self.assertEqual(replies[0], {"op": "hello", "protocol": 1})
        self.assertEqual(replies[1]["op"], "apply")
        self.assertEqual(replies[2:], [{"op": "timeout", "restored": True, "settings": self.initial}])
        self.assertEqual(self.write.call_args_list, [call(self.change), call(self.before)])

    def test_keep_after_automatic_timeout_is_rejected(self):
        replies = self.serve_requests(self.request, expire=True, late_keep=True)
        self.assertEqual([r["op"] for r in replies], ["hello", "apply", "timeout", "keep"])
        self.assertTrue(replies[2]["restored"])
        self.assertIn("超时", replies[3]["error"])
        self.assertNotIn("kept", replies[3])
        self.assertEqual(self.write.call_args_list, [call(self.change), call(self.before)])

    def test_timeout_reports_external_change(self):
        current = dict(self.applied, offsets={"core": -15})
        restored = dict(current, pl1=45)
        self.read.side_effect = [self.initial, self.applied, current, restored]
        reply = self.serve_requests(self.request, expire=True)[-1]
        self.assertEqual(reply["op"], "timeout")
        self.assertFalse(reply["restored"])
        self.assertIn("offsets.core", reply["error"])
        self.assertEqual(reply["settings"], restored)
        self.write.assert_called_with({"pl1": 45})

    def test_timeout_restore_failure_is_reported_and_retried_on_exit(self):
        self.write.side_effect = [None, OSError("暂时不能写入"), None]
        self.read.side_effect = [self.initial, self.applied, self.applied, self.applied]
        result = self.serve_requests(self.request, expire=True)[-1]
        self.assertEqual(result["op"], "timeout")
        self.assertFalse(result["restored"])
        self.assertIn("暂时不能写入", result["error"])
        self.assertEqual(
            self.write.call_args_list, [call(self.change), call(self.before), call(self.before)]
        )

    def test_sigterm_during_write_discards_queued_confirmation(self):
        def write(values):
            helper.stop(signal.SIGTERM, None)

        self.write.side_effect = write
        replies = self.serve_requests(self.request, {"op": "keep"})
        self.assertFalse(any(reply.get("kept") for reply in replies))
        self.assertEqual(self.write.call_args_list, [call(self.change), call(self.before)])

    def test_sigterm_during_readback_with_unavailable_sensor(self):
        def read():
            if self.write.called:
                helper.stop(signal.SIGTERM, None)
                raise OSError("读取失败")
            return self.initial

        self.read.side_effect = read
        self.serve_requests(self.request)
        self.assertEqual(self.write.call_args_list, [call(self.change), call(self.before)])

    def test_disconnect_restores_pending_change(self):
        self.serve_requests(self.request)
        self.assertEqual(self.write.call_args_list, [call(self.change), call(self.before)])

    def test_disconnect_preserves_confirmed_change(self):
        replies = self.serve_requests(self.request, {"op": "keep"})
        self.assertEqual(replies[-1], {"op": "keep", "kept": True})
        self.write.assert_called_once_with(self.change)

    def test_service_continues_after_rejected_request(self):
        self.read.side_effect = [self.initial, self.initial]
        self.meter.sample.return_value = {"temperature": 60}
        replies = self.serve_requests(
            {"op": "apply", "patch": self.change}, {"op": "sample"}, {"op": "read"}
        )
        self.assertEqual(replies[1]["op"], "apply")
        self.assertTrue(replies[1]["error"])
        self.assertEqual(replies[2], {"op": "sample", "sample": {"temperature": 60}})
        self.assertEqual(replies[3], {"op": "read", "settings": self.initial})
        self.write.assert_not_called()


class ProfileTests(unittest.TestCase):
    def setUp(self):
        self.current = {
            "pl1": 45,
            "turbo": True,
            "warnings": [],
            "locked": [],
            "offsets": {"core": -10, "cache": 0, "gpu": -5},
        }

    def test_diff_selects_only_changed_settings_and_domains(self):
        desired = {"pl1": 40, "turbo": True, "name": "安静", "offsets": {"core": -20, "cache": -0.25}}
        original = deepcopy((self.current, desired))
        self.assertEqual(profiles.diff(self.current, desired), {"pl1": 40, "offsets": {"core": -20}})
        self.assertEqual((self.current, desired), original)

    def test_positive_offsets_in_saved_profiles(self):
        saved = {"offsets": {"core": 50}, "ratios": [50, 50, 49, 49, 49, 48, 47, 46]}
        profiles.validate_saved(saved)
        self.assertIn("+50.0 mV", profiles.describe("offsets", saved["offsets"]))
        state = saved | {"voltage_locked": ["cache"], "offsets": {"core": 49.8046875, "cache": 0}}
        self.assertEqual(profiles.snapshot(state)["offsets"], {"core": 49.8046875})
        self.assertEqual(profiles.diff(state, saved), {})
        self.assertNotIn("offsets", profiles.snapshot(state | {"voltage_locked": ["core", "cache"]}))
        self.assertIn("cache", state["offsets"])

    def test_voltage_tolerance_in_both_directions(self):
        for delta, changed in (
            (-0.481, True),
            (-0.48, False),
            (0, False),
            (0.48, False),
            (0.481, True),
        ):
            with self.subTest(delta=delta):
                desired = {"offsets": {"cache": delta}}
                self.assertEqual(profiles.diff(self.current, desired), desired if changed else {})

    def test_voltage_tolerance_at_nonzero_offset(self):
        for value in (-10.48, -9.52):
            with self.subTest(value=value):
                self.assertEqual(profiles.diff(self.current, {"offsets": {"core": value}}), {})
        for value in (-10.480001, -9.519999):
            with self.subTest(value=value):
                desired = {"offsets": {"core": value}}
                self.assertEqual(profiles.diff(self.current, desired), desired)

    def test_expected_values_for_partial_undo(self):
        change = {"pl1": 35, "offsets": {"core": -20}}
        before = profiles.expected(self.current, change)
        self.assertEqual(before, {"pl1": 45, "offsets": {"core": -10}})
        latest = {"pl1": 35, "offsets": {"core": -19.53125, "cache": -8}}
        undo = profiles.diff(latest, before)
        self.assertEqual(undo, {"pl1": 45, "offsets": {"core": -10}})
        self.assertEqual(profiles.expected(latest, undo), {"pl1": 35, "offsets": {"core": -19.53125}})

    def test_unchanged_settings_and_metadata_produce_no_changes(self):
        self.assertEqual(
            profiles.diff(
                self.current,
                {"warnings": ["提示"], "locked": ["pl1"], "pl1": 45, "offsets": {"core": -10}},
            ),
            {},
        )
        self.assertEqual(profiles.expected(self.current, {}), {})

    def test_unavailable_setting_or_domain_rejects_entire_profile(self):
        for invalid in ({"pl2": 60}, {"offsets": []}, {"offsets": {"core": -20, "uncore": -5}}):
            with self.subTest(invalid=invalid), self.assertRaises(ValueError):
                profiles.diff(self.current, {"pl1": 40, **invalid})


class ProfileStorageTests(unittest.TestCase):
    def setUp(self):
        self.path = self.enterContext(patch.object(profiles, "Path")).return_value
        temp = self.enterContext(patch.object(profiles, "tempfile"))
        self.file = temp.NamedTemporaryFile.return_value.__enter__.return_value
        self.system = self.enterContext(patch.object(profiles, "os"))

    def test_invalid_number_does_not_replace_profile(self):
        with self.assertRaises(ValueError):
            profiles.store("profile.json", {"pl1": float("nan")})
        self.system.replace.assert_not_called()

    def test_write_failure_does_not_replace_profile(self):
        self.file.write.side_effect = OSError("写入失败")
        with self.assertRaises(OSError):
            profiles.store("profile.json", {"pl1": 35})
        self.system.replace.assert_not_called()

    def test_replace_failure_is_reported(self):
        self.system.replace.side_effect = PermissionError("权限不足")
        with self.assertRaises(PermissionError):
            profiles.store("profile.json", {"pl1": 35})
        self.system.replace.assert_called_once_with(self.file.name, self.path)


if __name__ == "__main__":
    unittest.main()
