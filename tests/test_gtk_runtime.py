"""Check the client library selection and the compositor frame statistics."""

import hashlib
import os
import tempfile
import unittest
from pathlib import Path
from unittest.mock import Mock, patch

import gtk_runtime
from tests.measure_scroll import cadence, scenarios


class RuntimeTests(unittest.TestCase):
    def setUp(self):
        work = tempfile.TemporaryDirectory()
        self.addCleanup(work.cleanup)
        directory = Path(work.name)
        self.system = directory / "libgtk-4.so.1"
        self.system.write_bytes(b"gtk")
        self.local = directory / "tables"
        self.local.mkdir()
        self.library = self.local / "libgtk-4.so.1"
        self.library.touch()
        self.stamp = self.local / "system.sha256"
        self.stamp.write_text(f"{hashlib.sha256(b'gtk').hexdigest()}  {self.system}\n")
        env = patch.dict(os.environ, {"COREPILOT_MONITOR": work.name}, clear=True)
        env.start()
        self.addCleanup(env.stop)

    def test_system_update_or_missing_files_use_desktop_library(self):
        self.assertTrue(gtk_runtime.compatible(self.local))
        self.system.write_bytes(b"upgraded")
        self.assertFalse(gtk_runtime.compatible(self.local))
        self.system.unlink()
        self.assertFalse(gtk_runtime.compatible(self.local))
        self.stamp.write_text("bad data")
        self.assertFalse(gtk_runtime.compatible(self.local))
        self.stamp.unlink()
        self.assertFalse(gtk_runtime.compatible(self.local))

    @patch("gtk_runtime.os.execve")
    def test_local_path_is_removed_before_launching_other_programs(self, execute):
        for original in ("", "/lib/a:/lib/b"):
            with self.subTest(original=original):
                os.environ["LD_LIBRARY_PATH"] = original
                execute.reset_mock()
                gtk_runtime.select()
                execute.assert_called_once()
                env = execute.call_args.args[-1]
                self.assertEqual(env["LD_LIBRARY_PATH"].split(":")[0], str(self.local))
                os.environ.update(env)
                gtk_runtime.select()
                self.assertEqual(os.getenv("LD_LIBRARY_PATH", ""), original)
                self.assertNotIn("COREPILOT_TABLES_ACTIVE", os.environ)
                execute.assert_called_once()

    @patch("gtk_runtime.os.execve")
    def test_explicit_system_library(self, execute):
        os.environ["COREPILOT_SYSTEM_GTK"] = "1"
        gtk_runtime.select()
        execute.assert_not_called()

    def test_wayland_priority_does_not_change_child_environment(self):
        for source in ({"WAYLAND_DISPLAY": "wayland-1"}, {"WAYLAND_SOCKET": "3"}):
            with self.subTest(source=source), patch.dict(os.environ, source):
                gdk = Mock()
                gtk_runtime.prefer_wayland(gdk)
                gdk.set_allowed_backends.assert_called_once_with("wayland,x11")
                self.assertNotIn("GDK_BACKEND", os.environ)

    def test_display_choice_and_x11_session(self):
        for source in (
            {"DISPLAY": ":0"},
            {"WAYLAND_DISPLAY": "wayland-1", "GDK_BACKEND": "x11"},
            {"WAYLAND_DISPLAY": "wayland-1", "GDK_BACKEND": "wayland"},
        ):
            with self.subTest(source=source), patch.dict(os.environ, source):
                gdk = Mock()
                gtk_runtime.prefer_wayland(gdk)
                gdk.set_allowed_backends.assert_not_called()

    def test_presentation_counts_multiple_missing_periods(self):
        result = cadence([0, 6074, 12148, 30370, 36444], 165.014)
        self.assertEqual(result["single_refresh_pct"], 75)
        self.assertEqual(result["longest_run"], 2)
        self.assertEqual(result["missed_refreshes"], 2)
        self.assertEqual(result["p99_ms"], 18.22)

    def test_scrollbar_comparison_runs_on_the_same_list_only(self):
        pages = ("services-page", "dell")
        normal = [("services-page", "wheel"), ("dell", "animation")]
        self.assertEqual(list(scenarios(pages, False)), normal)
        self.assertEqual(
            list(scenarios(pages, True)), [normal[0], ("services-page", "scrollbar"), normal[1]]
        )
