"""Desktop language selection, saved profile keys and power service continuity."""

import json
import os
import socket
import tempfile
import unittest
from pathlib import Path
from unittest.mock import Mock, patch

import automation
import i18n
import profiles


class LanguageTests(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.enterContext(patch.dict(os.environ, XDG_CONFIG_HOME=str(self.root)))
        self.enterContext(patch.object(i18n, "_language", "zh"))
        os.environ.pop("COREPILOT_LANGUAGE", None)
        self.path = self.root / "corepilot/settings.json"
        self.path.parent.mkdir()

    def test_config_and_command_override(self):
        for value in (None, 3, ["en"], "other", "en", "zh"):
            self.path.write_text(json.dumps({"language": value}))
            i18n.configure()
            self.assertEqual(i18n.language(), "en" if value == "en" else "zh")
        os.environ["COREPILOT_LANGUAGE"] = "en"
        i18n.configure()
        self.assertEqual(i18n.language(), "en")
        self.assertEqual(os.environ["LANGUAGE"], "en_US:en")
        self.assertEqual(json.loads(self.path.read_text()), {"language": "zh"})

    def test_unreadable_settings_do_not_get_replaced(self):
        i18n.configure()
        self.assertEqual(i18n.language(), "zh")
        self.path.write_bytes(b"bad json")
        i18n.configure()
        self.assertEqual(i18n.language(), "zh")
        self.assertEqual(self.path.read_bytes(), b"bad json")

    def test_display_names_are_distinct_and_policy_is_stable(self):
        saved = {"日常均衡": {"turbo": True}, "Balanced": {"turbo": False}}
        data = dict(profiles=saved, switch=True, ac="日常均衡", alarm="Balanced", temp_enabled=True)
        policy = automation.compile_policy(data, saved)
        profiles.store(self.path, data | {"language": "en"})
        i18n.configure()
        config = profiles.checked_config(json.loads(self.path.read_text()))
        self.assertEqual(i18n.profile_name("Balanced", saved), "Balanced")
        self.assertEqual(i18n.profile_name("日常均衡", saved), "Balanced (built-in)")
        self.assertEqual(i18n.profile_name("日常均衡"), "Balanced")
        self.assertEqual(config["profiles"], saved)
        self.assertEqual(automation.compile_policy(config, config["profiles"]), policy)

    def test_service_lease_survives_until_new_connection_takes_over(self):
        from gtk_bridge import Bridge, _previous_connection

        path = str(self.root / "control.sock")
        server = self.enterContext(socket.socket(socket.AF_UNIX))
        server.bind(path)
        server.listen(1)
        client = self.enterContext(socket.socket(socket.AF_UNIX))
        client.connect(path)
        service = self.enterContext(server.accept()[0])
        service.settimeout(0.05)
        old = Mock(ready=True, sock=client)
        fd = Bridge.handover(old).detach()
        self.assertTrue(old._handover)
        client.close()
        os.environ["COREPILOT_RESTART_FD"] = str(fd)
        prev = self.enterContext(_previous_connection(path))
        self.assertFalse(prev.get_inheritable())
        self.assertNotIn("COREPILOT_RESTART_FD", os.environ)
        new = Mock(_previous=prev)
        new.stop.is_set.return_value = False
        Bridge._deliver(new, None, {"op": "hello"})
        with self.assertRaises(TimeoutError):
            service.recv(1)
        Bridge._deliver(new, None, {"op": "take_power", "power_owner": {"active": True}})
        self.assertIsNone(new._previous)
        self.assertEqual(service.recv(1), b"")

    def test_restart_waits_for_changes_to_finish(self):
        from app import Window

        w = Mock(
            closing=False,
            save_error="",
            pending=True,
            working=False,
            quick_editing=False,
            recorder=None,
        )
        w.bench.running = False
        w.gpu.busy.return_value = False
        w.edited.return_value = False
        w.win.get_visible_dialog.return_value = None
        Window.restart_language(w)
        w.app.quit.assert_not_called()
        w.pending = False
        w.save.return_value = False
        Window.restart_language(w)
        w.app.quit.assert_not_called()
        w.save.return_value = True
        Window.restart_language(w)
        w.app.quit.assert_called_once()
        self.assertIs(w.app.restart_language, True)

    def test_preferences_restart_button(self):
        from gtk_prefs import Adw, Prefs

        Adw.init()
        changed, restart = Mock(), Mock()
        config = {}
        page = Prefs(config, changed, Mock(), restart)
        self.assertFalse(page.restart_row.get_visible())
        page.language.set_selected(1)
        self.assertEqual(config, {"language": "en"})
        self.assertTrue(page.restart_row.get_visible())
        changed.assert_called_once()
        page.set_busy(True)
        self.assertFalse(page.restart.is_sensitive())
        page.set_busy(False)
        page.restart.emit("clicked")
        restart.assert_called_once()
        page.language.set_selected(0)
        self.assertFalse(page.restart_row.get_visible())
