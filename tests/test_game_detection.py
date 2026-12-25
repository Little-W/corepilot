"""Program matching for native Linux games and Windows games under Wine."""

import os
import unittest
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest.mock import patch

import automation


class GameDetection(unittest.TestCase):
    def setUp(self):
        temp = TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.enterContext(patch.object(automation, "_PROC", self.root))
        self.uid = os.getuid()

    def process(self, comm, exe, *args):
        directory = self.root / str(len(list(self.root.iterdir())) + 1)
        directory.mkdir()
        (directory / "comm").write_text(comm + "\n")
        (directory / "exe").symlink_to("/opt/wine/bin/" + exe)
        (directory / "cmdline").write_bytes(b"".join(arg.encode() + b"\0" for arg in args))
        return directory

    def test_main_thread_name_no_longer_contains_game_name(self):
        self.process("GameThread", "wine-preloader", r"Z:\Program Files\异环\HTGame.exe")
        self.assertIn("HTGame.exe", set(automation.process_names(self.uid)))
        self.assertEqual(automation.running(self.uid, {"htgame.EXE", "NTEGame.exe"}), {"htgame.EXE"})
        self.assertEqual(automation.running(self.uid + 1, {"HTGame.exe"}), set())

    def test_wine_loader_and_long_names(self):
        self.process(
            "GameThread", "wine64-preloader", "/opt/wine/bin/wine64", "/games/007FirstLight.exe"
        )
        names = {"007FirstLight.e", "007FirstLight.exe"}
        self.assertEqual(automation.running(self.uid, names), names)

    def test_only_match_wine_image_and_native_names(self):
        self.process("python3", "python3", "re9.exe", "re8.exe")
        self.process("updater", "wine", "Updater.exe", "re9.exe")
        self.process("worker", "GameBin", "./game")
        names = {"gamebin", "GameBin", "re9.exe", "re8.exe", "updater.exe"}
        self.assertEqual(automation.running(self.uid, names), {"GameBin", "updater.exe"})

    def test_disappearing_game_unterminated_command_and_partial_prefix(self):
        disappeared = self.process("GameThread", "wine-preloader", "test.exe")
        (disappeared / "cmdline").unlink()
        oversized = self.process("worker", "wine64")
        (oversized / "cmdline").write_bytes(b"X" * 8184 + b"test.exe.more\0")
        self.process("GameThread", "wine-preloader", "HTGame.exe")
        self.assertEqual(
            automation.running(self.uid, {"test.exe", "HTGame", "HTGame.exe"}), {"HTGame.exe"}
        )

    def test_reconnect_during_game_defers_fallback_until_initial_delay_expires(self):
        rule = dict(program="HTGame.exe", delay=3, profile="gaming")
        policy = dict(rules=[rule], fallback="normal")
        game = {"HTGame.exe"}
        engine = automation.Engine(policy, resuming=True)
        self.assertIsNone(engine.evaluate({}, game, 0, 30))
        self.assertIsNone(engine.evaluate({}, game, 0, 32))
        self.assertEqual(engine.evaluate({}, game, 0, 33), (0, "gaming"))
        self.assertIsNone(engine.evaluate({}, game, 0, 34))
        self.assertEqual(engine.evaluate({}, set(), 0, 35), (-1, "normal"))
        engine = automation.Engine(policy, resuming=True)
        self.assertIsNone(engine.evaluate({}, game, 0, 40))
        self.assertEqual(engine.evaluate({}, set(), 0, 41), (-1, "normal"))
