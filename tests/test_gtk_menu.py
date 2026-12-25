"""Exercise the main window's two profile menus in a private GTK session."""

import unittest
from unittest.mock import Mock, patch

try:
    import gi

    gi.require_version("Gtk", "4.0")
    gi.require_version("Adw", "1")
    from gi.repository import Adw, Gdk, Gio, GLib, GObject, Gtk
except (ImportError, ValueError) as exc:
    raise unittest.SkipTest(str(exc)) from exc

from gtk_shell import APPS, RESOURCES, SERVICES, Shell


class MenuWindow(Adw.Window):
    summary_mode = GObject.Property(type=bool, default=False)


@unittest.skipUnless(Gdk.Display.get_default(), "需要图形显示环境")
class MenuTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        Adw.init()

    def setUp(self):
        self.window = MenuWindow(default_width=1000, default_height=460)
        self.addCleanup(self.window.destroy)
        split = Adw.OverlaySplitView()
        self.window.set_content(split)
        self.model = Gio.Menu()
        self.model.append("Main menu item", "win.example")
        parts = {
            "split_view": split,
            "menu_button": Gtk.MenuButton(menu_model=self.model),
            "nav_top": Gtk.Box(orientation=Gtk.Orientation.VERTICAL),
            "nav_bottom": Gtk.Box(orientation=Gtk.Orientation.VERTICAL),
            "sidebar": Gtk.ListBox(),
            "toggle_sidebar_edit_mode_button": Gtk.ToggleButton(),
            "notifications": Adw.ToastOverlay(),
            "power_state": Gtk.Box(),
            "main_actions": Gtk.Box(),
            "footer": Gtk.Box(),
            "system_about": Gtk.Button(),
            "page_title": Adw.WindowTitle(),
        }
        parts["resource_panel"] = Gtk.Revealer(child=parts["sidebar"])
        header = Adw.HeaderBar()
        header.pack_start(parts["toggle_sidebar_edit_mode_button"])
        side = Gtk.Box(orientation=Gtk.Orientation.VERTICAL)
        side.set_size_request(210, -1)
        for child in (
            header,
            parts["nav_top"],
            parts["resource_panel"],
            parts["nav_bottom"],
            parts["power_state"],
        ):
            side.append(child)
        split.set_sidebar(side)

        stack = Adw.ViewStack()
        for key in (APPS, SERVICES, RESOURCES):
            stack.add_named(Gtk.Box(), key)
        parts["notifications"].set_child(stack)
        top = Gtk.Box(spacing=6)
        for key in ("main_actions", "page_title", "system_about", "menu_button"):
            top.append(parts[key])
        content = Gtk.Box(orientation=Gtk.Orientation.VERTICAL)
        for child in (top, parts["notifications"], parts["footer"]):
            content.append(child)
        split.set_content(content)

        self.client = Mock(
            saved={"性能优先": {"epp": "performance"}, "工作": {"epp": "balance_performance"}},
            selected_profile="性能优先",
            available=True,
            can_capture=True,
            startup={"pl1": 40},
        )
        self.client.selection_title.side_effect = lambda selected: selected or "Custom"
        with (
            patch("gtk_shell.get_stack", return_value=stack),
            patch("gtk_shell.widgets", return_value=parts),
        ):
            self.shell = Shell(self.window, {"dashboard": Gtk.Label(label="Overview")}, self.client)
        self.window.present()
        loop = GLib.MainLoop()
        GLib.timeout_add(30, loop.quit)
        loop.run()

    def menus(self):
        return zip((self.shell.menu, self.shell.mode_button), self.shell._profile_menus)

    def test_both_open_without_rebuilding_and_run_the_selected_action(self):
        for button, menu in self.menus():
            with self.subTest(position=menu.popover.get_position()):
                scroller = menu.popover.get_child()
                original = menu.rows.copy()
                for _ in range(2):
                    button.popup()
                    self.assertTrue(menu.popover.get_visible())
                    self.assertIs(menu.popover.get_child(), scroller)
                    self.assertEqual(menu.rows, original)
                    self.assertTrue(menu.rows["性能优先"].has_css_class("selected"))
                    self.assertEqual(
                        menu.rows["性能优先"].get_child().get_last_child().get_opacity(), 1
                    )
                    self.assertEqual(menu.rows["工作"].get_child().get_last_child().get_opacity(), 0)
                    button.popdown()
                button.popup()
                menu.rows["工作"].emit("clicked")
                self.client.profile.assert_called_with("工作")
                self.assertFalse(menu.popover.get_visible())
        self.assertEqual(self.client.profile.call_count, 2)

    def test_profile_selection_keeps_the_natural_menu_width(self):
        longest = "My high performance profile"
        self.client.saved[longest] = {"epp": "performance"}
        widths = []
        for name in ("工作", longest, "性能优先"):
            self.shell.prepare_profile_menus(name, name, True, True)
            widths.append(
                tuple(
                    menu.popover.get_child().measure(Gtk.Orientation.HORIZONTAL, -1).natural
                    for _, menu in self.menus()
                )
            )
        self.assertGreater(min(widths[0]), 0)
        self.assertEqual(len(set(widths)), 1)

    def test_fallback_refreshes_names_icons_order_and_service_state(self):
        with patch("i18n.is_english", return_value=True):
            self.client.saved["Performance"] = {"epp": "power"}
            self.client.saved = {
                "工作": {"epp": "quiet"},
                "Performance": self.client.saved["Performance"],
                "性能优先": self.client.saved["性能优先"],
            }
            self.client.selected_profile = "Performance"
            self.client.available = False
            self.client.can_capture = False
            for button, menu in self.menus():
                original = menu.rows["性能优先"]
                button.popup()
                self.assertIs(menu.rows["性能优先"], original)
                self.assertEqual(
                    [row.get_tooltip_text() for row in menu.profiles],
                    ["工作", "Performance", "Performance (built-in)"],
                )
                self.assertEqual(
                    menu.rows["Performance"].get_child().get_first_child().get_icon_name(),
                    "power-profile-power-saver-symbolic",
                )
                self.assertIs(menu.selected, menu.rows["Performance"])
                self.assertFalse(any(row.is_sensitive() for row in menu.profiles))
                self.assertFalse(menu.capture.get_sensitive())
                self.assertFalse(menu.restore.get_sensitive())
                button.popdown()

            self.client.saved.pop("Performance")
            self.client.selected_profile = ""
            self.client.selection_title.side_effect = lambda _: "Reading profiles…"
            for button, menu in self.menus():
                button.popup()
                self.assertNotIn("Performance", menu.rows)
                self.assertEqual(menu.rows["性能优先"].get_tooltip_text(), "Performance")
                self.assertIsNone(menu.selected)
                self.assertTrue(menu.current.get_visible())
                self.assertEqual(menu.current_label.get_label(), "Reading profiles…")
                button.popdown()

    def test_prepared_state_updates_open_menu_and_avoids_session_reads(self):
        self.client.startup.clear()
        self.shell.prepare_profile_menus("工作", "工作", True, False)
        self.client.selection_title.reset_mock()
        for button, menu in self.menus():
            button.popup()
            self.assertIs(menu.selected, menu.rows["工作"])
            self.assertTrue(menu.rows["工作"].is_sensitive())
            self.assertFalse(menu.capture.get_sensitive())
            self.assertFalse(menu.restore.get_sensitive())
            button.popdown()

        self.shell.menu.popup()
        self.shell.prepare_profile_menus("", "Custom", False, True)
        for _, menu in self.menus():
            self.assertIsNone(menu.selected)
            self.assertFalse(menu.rows["工作"].is_sensitive())
            self.assertTrue(menu.capture.get_sensitive())
            self.assertEqual(menu.current_label.get_label(), "Custom")
        self.client.selection_title.assert_not_called()
        self.assertIs(self.shell.parts["menu_button"].get_menu_model(), self.model)


if __name__ == "__main__":
    unittest.main()
