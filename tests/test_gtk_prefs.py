"""Preference editor tests use temporary login entries and in-process GTK settings."""

import os
import tempfile
import unittest
from pathlib import Path
from unittest.mock import Mock, patch

import gtk_prefs
from gtk_prefs import Adw, GLib, Gtk, Prefs


class PreferencesTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        Adw.init()

    def setUp(self):
        self.tmp = self.enterContext(tempfile.TemporaryDirectory())
        self.entry = Path(self.tmp) / "autostart/corepilot.desktop"
        self.binary = self.tmp + "/应用 程序/corepilot"
        self.enterContext(
            patch.dict(os.environ, {"XDG_CONFIG_HOME": self.tmp, "COREPILOT_BIN": self.binary})
        )
        self.style = Adw.StyleManager.get_default()
        self.addCleanup(self.style.set_color_scheme, self.style.get_color_scheme())
        self.config = {}
        self.changed = Mock()
        self.notify = Mock()
        self.p = Prefs(self.config, self.changed, self.notify)

    def test_defaults_and_refresh(self):
        self.assertFalse(self.p.sidebar_pinned.get_active())
        self.assertTrue(self.p.safe.get_active())
        self.assertTrue(self.p.notifications.get_active())
        self.assertFalse(self.p.monitor.get_active())
        self.assertFalse(self.p.top.get_sensitive())
        self.assertEqual(self.p.interval.get_selected(), 2)
        self.config.update(
            sidebar_pinned=True,
            period=2000,
            monitor=True,
            safe=False,
            top=True,
            icon="gpu",
            tray=True,
            start_hidden=True,
            notifications=False,
            theme="dark",
        )
        self.p.refresh()
        self.assertTrue(self.p.sidebar_pinned.get_active())
        self.assertEqual(self.p.interval.get_selected(), 3)
        self.assertEqual(self.p.icon.get_selected(), 4)
        self.assertFalse(self.p.safe.get_active())
        self.assertFalse(self.p.notifications.get_active())
        self.assertTrue(self.p.monitor.get_active())
        self.assertTrue(self.p.tray.get_active())
        self.assertTrue(self.p.hide.get_active())
        self.assertEqual(self.style.get_color_scheme(), Adw.ColorScheme.FORCE_DARK)
        self.changed.assert_not_called()

    def test_changes(self):
        self.p.icon.set_selected(1)
        self.p.interval.set_selected(0)
        self.p.safe.set_active(False)
        self.p.notifications.set_active(False)
        self.p.hide.set_active(True)
        self.p.tray.set_active(True)
        self.assertEqual(
            self.config,
            dict(
                icon="temp", period=250, safe=False, notifications=False, start_hidden=True, tray=True
            ),
        )
        self.assertEqual(self.changed.call_count, 6)
        self.p.toggle_pause()
        self.p.refresh()
        self.assertTrue(self.p.paused)
        self.assertNotIn("paused", self.config)
        self.p.pause.set_active(False)
        self.assertFalse(self.p.paused)
        self.assertEqual(self.changed.call_count, 8)

    def test_busy_and_tray(self):
        self.assertTrue(self.p.power_tray.get_active())
        self.p.power_tray.set_active(False)
        self.assertFalse(self.config["power_tray"])
        self.changed.reset_mock()
        self.p.set_busy(True)
        self.assertFalse(self.p.monitor.get_sensitive())
        self.p.monitor.set_active(True)
        self.assertFalse(self.p.monitor.get_active())
        self.changed.assert_not_called()
        self.p.set_busy(False)
        self.p.monitor.set_active(True)
        self.assertTrue(self.config["monitor"])
        self.changed.assert_called_once_with()
        self.p.set_tray_available(False)
        self.p.refresh()
        for row in (self.p.icon, self.p.power_tray, self.p.tray, self.p.hide):
            self.assertFalse(row.get_sensitive())
        self.p.set_tray_available(True)
        self.assertTrue(self.p.icon.get_sensitive())
        self.assertTrue(self.p.power_tray.get_sensitive())
        self.assertFalse(self.p.power_tray.get_active())

    def test_theme_and_animation(self):
        self.config.update(theme="light")
        page = Prefs(self.config, self.changed, self.notify)
        self.assertEqual(self.style.get_color_scheme(), Adw.ColorScheme.FORCE_LIGHT)
        page.theme.set_selected(1)
        self.assertEqual(self.config["theme"], "dark")
        self.assertEqual(self.style.get_color_scheme(), Adw.ColorScheme.FORCE_DARK)
        page.theme.set_selected(0)
        self.assertEqual(self.style.get_color_scheme(), Adw.ColorScheme.DEFAULT)
        settings = Gtk.Settings.get_default()
        previous = settings.get_property("gtk-enable-animations")
        self.addCleanup(settings.reset_property, "gtk-enable-animations")
        page.animations.set_active(False)
        self.assertFalse(settings.get_property("gtk-enable-animations"))
        page.animations.set_active(True)
        self.assertEqual(settings.get_property("gtk-enable-animations"), previous)

    def test_autostart(self):
        self.assertFalse(self.entry.exists())
        self.p.launch.set_active(True)
        key = GLib.KeyFile()
        key.load_from_file(str(self.entry), GLib.KeyFileFlags.NONE)
        self.assertEqual(key.get_string("Desktop Entry", "Exec"), f'"{self.binary}" --tray')
        self.assertEqual(key.get_string("Desktop Entry", "TryExec"), self.binary)
        self.assertFalse(key.get_boolean("Desktop Entry", "StartupNotify"))
        self.assertEqual(key.get_string("Desktop Entry", "Icon"), "io.corepilot.CorePilot")
        self.p.refresh()
        self.assertTrue(self.p.launch.get_active())
        self.p.launch.set_active(False)
        self.assertFalse(self.entry.exists())
        self.notify.assert_not_called()
        self.assertEqual(self.changed.call_count, 2)

    def test_incomplete_and_disabled_login_entries(self):
        self.entry.parent.mkdir()
        for fields, enabled in (
            ("Name=CorePilot", False),
            ("Exec=corepilot --tray\nHidden=true", False),
            ("Exec=corepilot --tray\nHidden=false", True),
        ):
            self.entry.write_text(f"[Desktop Entry]\nType=Application\n{fields}\n")
            self.p.refresh()
            self.assertEqual(self.p.launch.get_active(), enabled)
        self.changed.assert_not_called()

    def test_autostart_write_failure(self):
        with patch.object(gtk_prefs, "_autostart", side_effect=OSError("无写入权限")):
            self.p.launch.set_active(True)
        self.assertFalse(self.p.launch.get_active())
        self.notify.assert_called_once()
        self.changed.assert_not_called()

    def test_render(self):
        window = Adw.Window(content=self.p, default_width=610, default_height=680)
        self.addCleanup(window.destroy)
        window.present()
        loop = GLib.MainLoop()
        GLib.timeout_add(120, loop.quit)
        loop.run()
        self.assertTrue(self.p.get_mapped())
        self.assertLessEqual(self.p.get_width(), 610)
        self.assertGreater(self.p.get_width(), 500)
        self.assertEqual(self.p.get_policy()[0], Gtk.PolicyType.NEVER)
        self.assertGreater(self.p.get_vadjustment().get_upper(), self.p.get_height())
        self.assertLessEqual(self.p.get_hadjustment().get_upper(), self.p.get_width() + 1)


if __name__ == "__main__":
    unittest.main()
