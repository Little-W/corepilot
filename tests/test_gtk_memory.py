"""在临时配置目录中验证内存草稿和固件确认流程。"""

import json
import os
import sys
import tempfile
import threading
import unittest
from copy import deepcopy
from pathlib import Path
from unittest.mock import Mock, patch

try:
    import gi

    gi.require_version("Gtk", "4.0")
    gi.require_version("Adw", "1")
    from gi.repository import Adw, Gdk, Gio, GLib, Gtk
except (ImportError, ValueError) as exc:
    raise unittest.SkipTest(str(exc)) from exc

import gtk_memory
import memory_ifr
import memory_rom
import ru_guide
from gtk_firmware import FirmwarePage
from i18n import tr


def settings(*, profile=0, xmp=True, sagv=0):
    raw = bytearray(0x44C)
    raw[2] = int(xmp)
    raw[0x139:0x13B] = (2933).to_bytes(2, "little")
    raw[0x13B] = profile
    raw[0x17D] = sagv
    raw[0x186:0x18A] = bytes([1, 1, 2, 2])
    raw[0x10] = 20
    return dict(
        fw_info=dict(product="Dell G15 5511", bios="1.29.0", date="04/11/2024"),
        fw_memory=[
            dict(slot=slot, type="DDR4", mib=8192, mt=2933, rated_mt=3200)
            for slot in ("DIMM A", "DIMM B")
        ],
        fw_ifr=dict(status="matched", protected=True, **memory_ifr.decode(raw)),
        fw_pending_reboot=False,
        fw_options={},
    )


def with_wmi():
    data = settings(profile=1)
    options = dict(
        fw_mem_max_rate=["2933 MT/s", "3200 MT/s"],
        fw_mem_gear=["Auto", "Gear 1", "Gear 2"],
        fw_mem_tcl=[20, 22],
        fw_mem_nmode=["Auto", "1N", "2N"],
        fw_thermal=["Quiet", "Cool"],
    )
    data.update({k: v[0] for k, v in options.items()}, fw_options=options)
    return data


def render():
    loop = GLib.MainLoop()
    GLib.timeout_add(80, loop.quit)
    loop.run()


@unittest.skipUnless(Gdk.Display.get_default(), "需要图形显示环境")
class MemoryTestCase(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        Adw.init()

    def setUp(self):
        root = self.enterContext(tempfile.TemporaryDirectory())
        self.enterContext(patch.dict(os.environ, XDG_CONFIG_HOME=root))
        self.path = Path(root) / "corepilot" / "memory-draft.json"
        self.enterContext(patch.object(gtk_memory, "_path", return_value=self.path))
        for function in ("firmware.read_settings", "firmware.apply_settings", "memory_ifr.read"):
            hardware_call = self.enterContext(patch(function))
            self.addCleanup(hardware_call.assert_not_called)

        self.apply, self.refresh, self.notify = Mock(), Mock(), Mock()
        self.page = FirmwarePage(self.apply, self.refresh, self.notify)
        self.group = self.page.memory
        self.window = Adw.Window(default_width=610, default_height=760, content=self.page)
        self.addCleanup(self.window.destroy)
        self.window.present()


class MemoryTests(MemoryTestCase):
    def edit(self):
        self.assertTrue(self.group.edit.is_sensitive())
        self.group.edit.emit("clicked")
        dialog = self.group.dialog
        self.assertIsInstance(dialog, gtk_memory.Draft)
        return dialog

    def select(self, dialog, key, value):
        row = dialog.fields[key]
        self.assertTrue(row.get_visible())
        self.assertTrue(row.is_sensitive())
        if isinstance(row, Adw.ComboRow):
            row.set_selected(dialog.options[key].index(value))
        else:
            row.set_value(value)
        self.assertEqual(dialog.values[key], value)

    def save(self, dialog):
        self.assertTrue(dialog.save.is_sensitive())
        dialog.save.emit("clicked")
        for _ in range(12):
            if not self.group.dialog:
                break
            render()
        self.assertIsNone(self.group.dialog, dialog.note.get_text())
        self.apply.assert_not_called()

    def test_visibility_depends_on_identification_and_dell_options(self):
        self.assertFalse(self.group.get_visible())
        for status, message in (
            ("unsupported", "暂不支持读取此机型的 BIOS 内存设置。"),
            ("unavailable", "无法读取内存设置，请重试。"),
            ("unverified", "尚未核实此主板或 BIOS 版本的内存设置。"),
        ):
            with self.subTest(status=status):
                data = settings()
                data["fw_ifr"] = dict(status=status, message=message)
                self.page.load(data)
                self.assertTrue(self.group.get_visible())
                self.assertEqual(self.group.get_description(), memory_ifr.read_message(message))
                self.assertFalse(self.group.edit.get_visible())
                self.assertFalse(self.group.export.get_visible())
                self.assertFalse(self.page.timing.get_visible())
                self.page.load(data | {"fw_mem_rate": 2933})
                self.assertFalse(self.group.get_visible())
                self.assertTrue(self.page.timing.get_visible())
                row, label = self.page.readings["fw_mem_rate"]
                self.assertTrue(row.get_visible())
                self.assertEqual(label.get_text(), "2933 MT/s")
                self.assertNotIn("fw_mem_rate", self.page.controls)
        self.page.load(settings())
        self.assertTrue(self.group.get_visible())
        self.assertTrue(self.group.edit.get_visible())
        self.assertTrue(self.group.export.get_visible())
        for detail in (tr("只读", "read-only"), "RU.EFI", tr("手动", "manually")):
            self.assertIn(detail, self.group.get_description())
        self.assertFalse(self.page.timing.get_visible())
        self.page.load({})
        self.assertFalse(self.group.get_visible())
        self.assertFalse(self.group.export.get_visible())
        self.assertFalse(self.group.rows)
        self.apply.assert_not_called()

    def test_gear_one_3200_draft(self):
        data = settings(profile=1)
        data["fw_ifr"]["values"].update(gear=1, rate=0)
        self.page.load(data)
        d = self.edit()
        self.select(d, "ratio", 24)
        self.assertIn("3200 MT/s", d.note.get_text())
        self.assertIn("3200 MT/s", d.fields["ratio"].get_selected_item().get_string())
        self.assertEqual(d.changes, {"ratio": 24})
        self.select(d, "rate", 2933)
        self.assertFalse(d.save.is_sensitive())
        self.select(d, "rate", 0)
        self.save(d)
        self.assertEqual(gtk_memory.load_draft(data), {"ratio": 24})
        self.assertNotIn("3200 MT/s", self.group.get_description())

    def test_boot_speed_note_uses_firmware_even_with_a_gear_draft(self):
        data = settings(profile=1)
        data["fw_ifr"]["values"].update(gear=1, rate=0, ratio=24)
        before = deepcopy(data)
        self.page.load(data)
        render()
        description = self.group.get_description()
        adjustment = self.page.get_hadjustment()
        self.assertLessEqual(adjustment.get_upper(), adjustment.get_page_size())
        for label in ("3200 MT/s", "2933 MT/s", "Gear 2", tr("本次启动", "this boot")):
            self.assertIn(label, description)
        self.assertFalse(self.path.exists())
        self.assertFalse(self.group.draft)
        dialog = self.edit()
        self.select(dialog, "gear", 2)
        self.save(dialog)
        self.assertEqual(self.group.draft, {"gear": 2})
        self.assertEqual(self.group.get_description(), description)
        self.assertEqual(data, before)
        refreshed = deepcopy(data)
        for module in refreshed["fw_memory"]:
            module["mt"] = 3200
        self.page.load(refreshed)
        self.assertNotIn("2933 MT/s", self.group.get_description())
        self.assertNotIn("Gear 2", self.group.get_description())
        self.assertEqual(self.group.draft, {"gear": 2})
        self.apply.assert_not_called()

    def test_expansion_survives_refresh_and_draft_respects_sagv_and_xmp(self):
        data = settings(xmp=False, sagv=2)
        self.page.load(data)
        self.group.rows[0].set_expanded(True)
        self.page.load(deepcopy(data))
        self.assertTrue(self.group.rows[0].get_expanded())
        render()
        self.assertGreater(self.group.get_width(), 0)
        adjustment = self.page.get_hadjustment()
        self.assertLessEqual(adjustment.get_upper(), adjustment.get_page_size())
        d = self.edit()
        self.assertNotIn("gear", d.fields)
        self.assertEqual(tuple(d.options["profile"]), (0, 1))
        self.assertFalse(d.fields["ratio"].get_visible())
        self.assertFalse(any(group.get_visible() for group in d.manual))
        self.select(d, "profile", 1)
        self.assertTrue(all(group.get_visible() for group in d.manual))
        self.assertTrue(all(d.fields[k].get_visible() for k in memory_ifr.MANUAL))
        self.assertNotIn("voltage", d.fields)
        self.select(d, "ratio", 11)
        self.select(d, "tcl", 22)
        self.select(d, "profile", 0)
        self.assertEqual(d.changes, {})
        self.assertFalse(d.fields["tcl"].get_visible())
        d.force_close()
        self.assertFalse(self.path.exists())
        self.apply.assert_not_called()

    def test_reference_clock_limits_and_incompatible_rate_reset(self):
        data = settings()
        data["fw_memory"][1]["rated_mt"] = 2933
        self.page.load(data)
        d = self.edit()
        self.assertEqual(tuple(d.options["profile"]), (0, 1, 2, 3))
        self.assertIn("gear", d.fields)
        self.assertIn(2933, d.options["rate"])
        self.assertNotIn(3200, d.options["rate"])
        self.select(d, "ref", 1)
        self.assertEqual(d.values["rate"], 0)
        self.assertNotIn(2933, d.options["rate"])
        self.assertEqual(max(d.options["rate"]), 2900)
        self.select(d, "rate", 2900)
        self.select(d, "profile", 2)
        self.assertEqual(d.changes, dict(ref=1, rate=2900, profile=2))
        self.assertFalse(d.fields["tcl"].get_visible())
        d.force_close()
        self.assertFalse(self.path.exists())

    def test_read_only_edit_save_reopen_and_clear_never_submit(self):
        data = settings()
        original = deepcopy(data)
        self.page.load(data)
        d = self.edit()
        changes = dict(profile=1, ratio=11, tcl=22, twr=16, nmode=2)
        for key, value in changes.items():
            self.select(d, key, value)
        self.assertEqual(d.changes, changes)
        self.assertFalse(self.path.exists())
        self.save(d)
        self.assertEqual(json.loads(self.path.read_text())["changes"], changes)
        self.assertEqual(data, original)
        self.assertEqual(self.page.changes(), {})
        self.assertFalse(self.page.apply_button.is_sensitive())
        self.page.apply_button.emit("clicked")
        self.assertIsNone(self.page._dialog)
        self.page.load(deepcopy(data))
        self.assertEqual(self.group.draft, changes)
        self.assertEqual(self.group.rows[-1].get_subtitle(), tr("5 项改动", "5 changes"))
        reopened = self.edit()
        self.assertEqual(reopened.fields["tcl"].get_value(), 22)
        self.assertEqual(reopened.changes, changes)
        render()
        scroll = reopened.fields["tcl"].get_ancestor(Gtk.ScrolledWindow)
        self.assertGreater(scroll.get_width(), 0)
        self.assertLessEqual(
            scroll.get_hadjustment().get_upper(), scroll.get_hadjustment().get_page_size()
        )
        reset = reopened.note.get_parent().get_last_child()
        self.assertIsInstance(reset, Gtk.Button)
        self.assertIn(tr("重置", "Reset"), reset.get_label())
        reset.emit("clicked")
        self.assertEqual(reopened.values, original["fw_ifr"]["values"])
        self.assertEqual(reopened.changes, {})
        self.save(reopened)
        self.assertFalse(self.path.exists())
        self.assertEqual(self.group.draft, {})
        self.refresh.assert_not_called()

    def test_refresh_preserves_edits_until_the_snapshot_changes(self):
        data = settings(profile=1)
        self.page.load(data)
        d = self.edit()
        self.select(d, "tcl", 22)
        self.page.refresh.emit("clicked")
        self.refresh.assert_called_once_with()
        self.page.load(deepcopy(data))
        self.assertIs(self.group.dialog, d)
        self.assertEqual(d.changes, {"tcl": 22})
        updated = deepcopy(data)
        updated["fw_ifr"]["values"]["tcl"] = 21
        self.page.load(updated)
        self.assertIsNone(self.group.dialog)
        d.save.emit("clicked")
        self.assertFalse(self.path.exists())
        self.assertEqual(self.group.values["tcl"], 21)
        self.apply.assert_not_called()

    def test_mismatched_or_unreadable_draft_blocks_export(self):
        data = with_wmi()
        gtk_memory.save_draft(data, {"tcl": 22})
        bios, module, timing = (deepcopy(data) for _ in range(3))
        bios["fw_info"]["bios"] = "1.30.0"
        module["fw_memory"][0]["slot"] = "DIMM C"
        timing["fw_ifr"]["values"]["tcl"] = 21
        for key, changed in (("bios", bios), ("slot", module), ("tcl", timing)):
            with self.subTest(key=key):
                self.page.load(changed)
                self.assertEqual(self.group.draft, {})
                self.assertFalse(self.group.export.get_sensitive())
                self.assertIn(tr("草稿", "draft"), self.group.get_description())
        for content in (b"{", b"x" * 16385):
            self.path.write_bytes(content)
            self.page.load(data)
            self.assertEqual(self.group.draft, {})
            self.assertFalse(self.group.export.get_sensitive())
            self.assertEqual(self.path.read_bytes(), content)
        self.apply.assert_not_called()

    def test_failed_save_keeps_previous_file_and_unsaved_edits(self):
        data = settings(profile=1)
        gtk_memory.save_draft(data, {"tcl": 22})
        previous = self.path.read_bytes()
        self.page.load(data)
        d = self.edit()
        self.select(d, "tcl", 23)
        with patch("gtk_memory.os.replace", side_effect=PermissionError("拒绝访问")):
            d.save.emit("clicked")
        self.assertIs(self.group.dialog, d)
        self.assertIn("拒绝访问", d.note.get_text())
        self.assertEqual(d.changes, {"tcl": 23})
        self.assertEqual(self.path.read_bytes(), previous)
        self.assertEqual(list(self.path.parent.iterdir()), [self.path])
        self.save(d)
        self.assertEqual(gtk_memory.load_draft(data), {"tcl": 23})

    def test_monitor_only_closes_editor_and_preserves_draft(self):
        data = with_wmi()
        gtk_memory.save_draft(data, {"tcl": 22})
        self.page.load(data)
        d = self.edit()
        self.select(d, "tcl", 23)
        self.page.set_monitor_only(True)
        self.assertIsNone(self.group.dialog)
        self.assertFalse(self.group.edit.is_sensitive())
        d.save.emit("clicked")
        self.group.edit.emit("clicked")
        self.assertIsNone(self.group.dialog)
        self.assertEqual(gtk_memory.load_draft(data), {"tcl": 22})
        self.page.load(deepcopy(data))
        self.page.set_monitor_only(False)
        self.assertTrue(self.group.edit.is_sensitive())
        self.assertEqual(self.page.changes(), {})
        self.apply.assert_not_called()

    def test_wmi_options_never_submit_memory_draft(self):
        data = with_wmi()
        data.update(fw_mem_profile="Custom")
        data["fw_options"]["fw_mem_profile"] = ["Default", "Custom"]
        original = deepcopy(data)
        changes = dict(rate=3200, gear=1, tcl=22, nmode=2)
        gtk_memory.save_draft(data, changes)
        self.page.load(data)
        self.assertEqual(self.group.draft, changes)
        self.assertTrue(self.group.export.is_sensitive())
        self.assertTrue(self.page.readings.keys().isdisjoint(self.page.controls))
        self.assertTrue(self.page.readings.keys().isdisjoint(self.page._editable))
        self.assertEqual(self.page.changes(), {})
        self.page.apply_button.emit("clicked")
        self.assertIsNone(self.page._dialog)
        self.apply.assert_not_called()
        self.page.controls["fw_thermal"].set_selected(1)
        self.assertEqual(self.page.changes(), {"fw_thermal": "Cool"})
        self.page.apply_button.emit("clicked")
        dialog = self.page._dialog
        self.assertNotIn("3200 MT/s", dialog.get_body())
        dialog.emit("response", "apply")
        dialog.force_close()
        self.apply.assert_called_once_with({"fw_thermal": "Cool"})
        self.assertEqual(data, original)
        self.assertEqual(gtk_memory.load_draft(data), changes)

    def test_changed_values_invalidate_confirmation(self):
        self.page.load(with_wmi())
        row = self.page.controls["fw_thermal"]
        row.set_selected(1)
        self.page.apply_button.emit("clicked")
        dialog = self.page._dialog
        row.set_selected(0)
        dialog.emit("response", "apply")
        dialog.force_close()
        self.apply.assert_not_called()
        self.assertIn(tr("重新确认", "Review"), self.notify.call_args.args[0])


class GuideTests(MemoryTestCase):
    def setUp(self):
        super().setUp()
        self.data = settings(profile=1)
        self.target = self.path.parent.parent / "内存指引.md"
        self.guide = Mock(return_value="# 内存读数\n")
        self.enterContext(patch.dict(sys.modules, ru_guide=Mock(request_guide=self.guide)))
        self.picker = Mock()
        self.workers = []

        def choose(dialog, parent, cancel, selected):
            self.picker(dialog, parent, cancel, selected)

        def worker(**kwargs):
            thread = threading.Thread(**kwargs)
            self.workers.append(thread)
            return thread

        self.enterContext(patch.object(Gtk.FileDialog, "save", choose))
        self.enterContext(patch.object(gtk_memory, "Thread", worker))
        self.page.load(self.data)
        self.addCleanup(self.apply.assert_not_called)

    def choose(self):
        self.assertTrue(self.group.export.is_sensitive())
        self.group.export.emit("clicked")
        dialog, parent, cancel, selected = self.picker.call_args.args
        self.assertIs(parent, self.window)
        self.assertTrue(dialog.get_initial_name().endswith(".md"))
        self.assertFalse(self.group.export.is_sensitive())
        return cancel, selected

    def select_file(self, selected, file=None):
        source = Mock()
        source.save_finish.return_value = file or Gio.File.new_for_path(str(self.target))
        selected(source, object())

    def wait_worker(self):
        thread = self.workers[-1]
        thread.join(timeout=3)
        self.assertFalse(thread.is_alive())

    def wait_for_export_notification(self):
        # 后台线程结束后，GTK 主循环仍需执行导出回调才能发出通知。
        previous = self.notify.call_count
        context = GLib.MainContext.default()
        timeout = GLib.timeout_source_new(3000)
        timeout.set_callback(lambda *_: GLib.SOURCE_REMOVE)
        timeout.attach(context)
        try:
            while self.notify.call_count == previous and not timeout.is_destroyed():
                context.iteration(True)
        finally:
            timeout.destroy()
        self.assertGreater(self.notify.call_count, previous, "等待本次导出通知超时")

    def test_monitor_only_without_draft_and_matching_refresh(self):
        self.page.set_monitor_only(True)
        self.assertFalse(self.group.edit.is_sensitive())
        cancel, selected = self.choose()
        self.group.export.emit("clicked")
        self.picker.assert_called_once()
        self.page.load(deepcopy(self.data))
        self.assertFalse(cancel.is_cancelled())
        self.select_file(selected)
        self.wait_worker()
        self.wait_for_export_notification()
        self.guide.assert_called_once_with(self.data, {})
        self.assertEqual(self.target.read_text(), "# 内存读数\n")
        self.assertFalse(self.path.exists())
        self.assertTrue(self.group.export.is_sensitive())
        self.assertIn(self.target.name, self.notify.call_args.args[0])

    def test_export_uses_local_language_and_saved_bytes(self):
        self.data["fw_info"]["vendor"] = "Dell Inc."
        self.data["fw_memory"][0]["slot"] = "插槽 A"
        gtk_memory.save_draft(self.data, {"rate": 3200, "tcl": 22})
        original = self.path.read_bytes()
        self.page.load(self.data)
        reply = dict(settings=memory_rom.snapshot(self.data), rom=memory_rom.manifest())
        self.guide.side_effect = ru_guide.request_guide
        with patch.object(ru_guide, "_request", return_value=reply) as request:
            self.select_file(self.choose()[1])
            self.wait_worker()
            self.wait_for_export_notification()
        request.assert_called_once_with()
        text = self.target.read_text()
        self.assertIn(tr("草稿修改表", "Draft changes"), text)
        self.assertIn("`75 0B` → `80 0C`", text)
        self.assertIn("`14` → `16`", text)
        self.assertIn("3200 MT/s", text)
        self.assertEqual(self.path.read_bytes(), original)
        self.assertIn(self.target.name, self.notify.call_args.args[0])

    def test_saved_draft_and_service_run_on_worker(self):
        changes = {"tcl": 22}
        gtk_memory.save_draft(self.data, changes)
        self.page.load(self.data)
        draft = self.path.read_bytes()
        calls = []

        def request(data, edits):
            calls.append(threading.current_thread())
            return "# 已保存的改动\n"

        self.guide.side_effect = request
        self.target.write_text("previous")
        self.select_file(self.choose()[1])
        self.wait_worker()
        self.assertEqual(self.target.read_text(), "previous")
        self.wait_for_export_notification()
        self.guide.assert_called_once_with(self.data, changes)
        self.assertIsNot(self.guide.call_args.args[0]["fw_ifr"], self.data["fw_ifr"])
        self.assertEqual(calls, self.workers)
        self.assertEqual(self.target.read_text(), "# 已保存的改动\n")
        self.assertEqual(self.path.read_bytes(), draft)

    def test_file_dialog_cancel_nonlocal_and_wrong_extension(self):
        source = Mock()
        source.save_finish.side_effect = GLib.Error.new_literal(
            Gtk.dialog_error_quark(), "cancel", Gtk.DialogError.DISMISSED
        )
        self.choose()[1](source, object())
        self.notify.assert_not_called()
        for file in (
            Gio.File.new_for_uri("sftp://example.org/test.md"),
            Gio.File.new_for_path(str(self.target.with_suffix(".txt"))),
        ):
            self.select_file(self.choose()[1], file)
            self.assertIn(".md", self.notify.call_args.args[0])
        self.guide.assert_not_called()
        self.assertFalse(self.workers)
        self.assertTrue(self.group.export.is_sensitive())

    def test_superseded_chooser_cannot_start_an_export(self):
        cancel, old = self.choose()
        self.page.load(self.data | {"fw_pending_reboot": True})
        self.assertTrue(cancel.is_cancelled())
        active, selected = self.choose()
        self.select_file(old)
        self.assertFalse(self.workers)
        self.assertFalse(active.is_cancelled())
        self.assertFalse(self.group.export.is_sensitive())
        self.page.load({})
        self.select_file(selected)
        self.assertFalse(self.workers)
        self.assertFalse(self.target.exists())

    def test_draft_changed_on_disk_before_request_and_before_commit(self):
        gtk_memory.save_draft(self.data, {"tcl": 22})
        self.page.load(self.data)
        _, selected = self.choose()
        self.path.unlink()
        self.select_file(selected)
        self.wait_worker()
        self.wait_for_export_notification()
        self.guide.assert_not_called()
        self.assertIn(tr("草稿", "draft"), self.notify.call_args.args[0])
        self.page.load(self.data)
        self.select_file(self.choose()[1])
        self.wait_worker()
        gtk_memory.save_draft(self.data, {"tcl": 23})
        self.wait_for_export_notification()
        self.assertIn(tr("草稿", "draft"), self.notify.call_args.args[0])
        self.assertFalse(self.target.exists())

    def test_changed_settings_during_request_stop_export(self):
        started, release = threading.Event(), threading.Event()
        self.addCleanup(release.set)

        def request(*_):
            started.set()
            release.wait(3)
            return "# Guide"

        self.guide.side_effect = request
        self.select_file(self.choose()[1])
        self.assertTrue(started.wait(2))
        updated = deepcopy(self.data)
        updated["fw_ifr"]["values"]["tcl"] = 21
        self.page.load(updated)
        release.set()
        self.wait_worker()
        render()
        self.assertFalse(self.target.exists())
        self.assertTrue(self.group.export.is_sensitive())

    def test_superseded_result_cannot_replace_file_or_cancel_new_dialog(self):
        self.target.write_text("previous")
        self.select_file(self.choose()[1])
        self.wait_worker()
        self.page.load(self.data | {"fw_pending_reboot": True})
        active, _ = self.choose()
        render()
        self.assertFalse(active.is_cancelled())
        self.assertFalse(self.group.export.is_sensitive())
        self.assertEqual(self.target.read_text(), "previous")
        self.assertEqual(list(self.target.parent.iterdir()), [self.target])

    def test_unmap_cancels_pending_save(self):
        render()
        self.select_file(self.choose()[1])
        self.wait_worker()
        self.window.set_visible(False)
        render()
        self.assertFalse(self.target.exists())
        self.assertEqual(list(self.target.parent.iterdir()), [])

    def test_failures_keep_previous_file_and_release_button(self):
        self.target.write_text("previous")
        self.guide.side_effect = [RuntimeError("服务不可用"), "", "# Guide"]
        for message in ("服务不可用", tr("有效", "valid"), "拒绝访问"):
            self.select_file(self.choose()[1])
            self.wait_worker()
            with patch("gtk_memory.os.replace", side_effect=PermissionError("拒绝访问")):
                self.wait_for_export_notification()
            self.assertIn(message, self.notify.call_args.args[0])
            self.assertTrue(self.group.export.is_sensitive())
            self.assertEqual(self.target.read_text(), "previous")
            self.assertEqual(list(self.target.parent.iterdir()), [self.target])
