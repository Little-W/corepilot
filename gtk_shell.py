# ruff: noqa: E402
"""Shared navigation, toolbar and transaction controls for CorePilot."""

import gi

from i18n import is_english, profile_name, tr

gi.require_version("Gtk", "4.0")
gi.require_version("Adw", "1")
from gi.repository import Adw, Gdk, Gio, Gtk, Pango

from gtk_host import ROOT, children, get_stack, widgets
from gtk_stats import action, box, label
from gtk_style import BASE_CSS, menu_item, plan_icon
from gtk_style import popover as choice_popover

THEME = """
.corepilot columnview.corepilot-table listview > row { min-height: 50px; }
.corepilot .nav button { min-height: 22px; padding: 5px 12px; border-radius: 9px; font-weight: 500; }
.corepilot .nav .active { background: alpha(var(--accent-bg-color),0.16); color: var(--accent-color); font-weight: 700; }
.corepilot .nav .active:hover {background: alpha(var(--accent-bg-color),0.23);}
.corepilot .nav .section {font-size: 0.84em; font-weight: 700; opacity: 0.65; margin: 8px 10px 3px;}
.corepilot button.dial { background: var(--card-bg-color); color: var(--card-fg-color); padding: 12px 3px; border-radius: 14px; box-shadow: 0 1px 4px alpha(black,.11); }
.corepilot button.dial:hover {background: color-mix(in srgb, var(--card-bg-color),var(--accent-bg-color) 6%);}
.corepilot button.chosen { box-shadow: inset 0 0 0 2px alpha(var(--accent-bg-color),.8), 0 1px 4px alpha(black,.08); }
.corepilot grid.inset progressbar trough { min-width: 44px; }
.corepilot .numeric { font-feature-settings: "tnum"; }
.corepilot .inset {padding:14px;}
.corepilot .owner {border-top: 1px solid var(--border-color); padding: 6px 10px;}
.corepilot .owner menubutton > button {padding: 7px 12px; border-radius: 11px;}
.corepilot .owner .profile-label {font-weight: 650;}
.profile-list separator { margin: 4px 10px; }
.profile-list .menu-caption { padding: 5px 10px 4px; }
.corepilot .transaction {padding: 7px 14px; border-top:1px solid var(--border-color);}
.corepilot .status-active {color: var(--accent-color);}
.corepilot .group-arrow {transition: transform 200ms ease-out;}
.corepilot .group-arrow.open {transform:rotate(90deg);}
"""
RESOURCES = "performance-page"
APPS = "apps-page"
SERVICES = "services-page"


def _monitor_table(widget):
    if isinstance(widget, Gtk.ColumnView):
        widget.add_css_class("corepilot-table")
        parent = widget.get_parent()
        while parent is not None and not isinstance(parent, Gtk.ScrolledWindow):
            parent = parent.get_parent()
        if parent is not None:
            parent.set_overlay_scrolling(False)
        return
    for child in children(widget):
        _monitor_table(child)


SECTIONS = [
    (
        tr("系统", "System"),
        [
            ("dashboard", tr("概览", "Overview"), "view-grid-symbolic"),
            (APPS, tr("应用与进程", "Processes"), "view-list-symbolic"),
            (SERVICES, tr("系统服务", "Services"), "system-run-symbolic"),
            ("devices", tr("设备信息", "Device information"), "computer-symbolic"),
            (RESOURCES, tr("资源监测", "Resources"), "drive-harddisk-symbolic"),
        ],
    ),
    (
        tr("性能调校", "Performance"),
        [
            ("profiles", tr("性能方案", "Profiles"), "power-profile-performance-symbolic"),
            ("rules", tr("自动切换", "Automatic switching"), "media-playlist-repeat-symbolic"),
            ("frequency", tr("处理器频率", "Processor speed"), "speedometer-symbolic"),
            ("power", tr("功耗与温度", "Power and heat"), "battery-symbolic"),
            ("voltage", tr("电压调节", "Voltage"), "weather-storm-symbolic"),
            ("gpu", tr("显卡调校", "Graphics"), "video-display-symbolic"),
            ("cooling", tr("风扇与散热", "Cooling"), "weather-windy-symbolic"),
            ("dell", tr("键盘灯效", "Keyboard lighting"), "input-keyboard-symbolic"),
            ("firmware", tr("固件设置", "Firmware"), "preferences-system-symbolic"),
        ],
    ),
    (
        tr("诊断", "Diagnostics"),
        [
            ("inspector", tr("线程与限制", "Threads and limits"), "view-reveal-symbolic"),
            ("bench", tr("压力测试", "Stress test"), "system-run-symbolic"),
            ("preferences", tr("偏好设置", "Preferences"), "preferences-system-symbolic"),
        ],
    ),
]
TITLES = {k: title for _, pages in SECTIONS for k, title, _ in pages}


def icon_button(icon, text, callback):
    w = Gtk.Button(icon_name=icon, tooltip_text=text, css_classes=["flat"], valign=Gtk.Align.CENTER)
    w.connect("clicked", lambda *_: callback())
    return w


def _english_menu(menu):
    labels = {
        "app.tuning-preferences": "Preferences",
        "app.guide": "CorePilot user guide",
        "app.preferences": "Monitor settings",
        "app.open-wiki": "Monitor help",
        "app.first-run-dialog": "Monitoring permissions",
        "app.about-corepilot": "About CorePilot",
        "app.quit": "Quit",
    }
    for i in range(menu.get_n_items()):
        section = menu.get_item_link(i, Gio.MENU_LINK_SECTION)
        if section is not None:
            _english_menu(section)
        action = menu.get_item_attribute_value(i, Gio.MENU_ATTRIBUTE_ACTION, None)
        if action and action.unpack() in labels:
            item = Gio.MenuItem.new_from_model(menu, i)
            item.set_label(labels[action.unpack()])
            menu.remove(i)
            menu.insert_item(i, item)


class _ProfileMenu:
    def __init__(self, shell, popover):
        self.shell, self.popover = shell, popover
        self.rows = {}
        self.selected = None
        self.state = None
        panel = box(True, 2, width_request=216, css_classes=["profile-list"])
        panel.append(
            label(
                tr("切换性能方案", "Switch profiles"), "caption", "dim-label", "menu-caption", xalign=0
            )
        )
        self.current = menu_item("", icon=plan_icon("", {}), selected=True)
        self.current.add_css_class("current-state")
        self.current_label = self.current.get_first_child().get_next_sibling()
        panel.append(self.current)
        self.profiles = box(True, 2)
        panel.append(self.profiles)
        panel.append(Gtk.Separator())
        self.capture = self._button(
            tr("保存当前配置为方案", "Save current settings as a profile"),
            "document-save-as-symbolic",
            shell.client.capture_profile,
        )
        manage = self._button(
            tr("管理方案", "Manage profiles"),
            "preferences-system-symbolic",
            lambda: shell.go("profiles"),
        )
        self.restore = self._button(
            tr("恢复启动参数", "Restore startup settings"), "edit-undo-symbolic", shell.client.restore
        )
        for button in (self.capture, manage, self.restore):
            panel.append(button)
        popover.set_child(
            Gtk.ScrolledWindow(
                child=panel,
                hscrollbar_policy=Gtk.PolicyType.NEVER,
                propagate_natural_height=True,
                propagate_natural_width=True,
                max_content_height=390,
            )
        )

    def _button(self, title, icon, callback, *, selected=None):
        def activate():
            self.popover.popdown()
            self.shell.dismiss()
            callback()

        button = action(title, activate, "flat", tooltip_text=title)
        button.set_child(menu_item(title, icon=icon, selected=selected))
        return button

    def set_profiles(self, entries):
        names = {name for name, _, _ in entries}
        for name in self.rows.keys() - names:
            self.profiles.remove(self.rows.pop(name))
        previous = None
        for name, title, icon in entries:
            button = self.rows.get(name)
            if button is None:
                button = self._button(
                    title, icon, lambda n=name: self.shell.client.profile(n), selected=False
                )
                self.rows[name] = button
                self.profiles.insert_child_after(button, previous)
            else:
                image = button.get_child().get_first_child()
                if image.get_icon_name() != icon:
                    image.set_from_icon_name(icon)
                row_label = image.get_next_sibling()
                if row_label.get_label() != title:
                    row_label.set_label(title)
                    button.set_tooltip_text(title)
                if button.get_prev_sibling() != previous:
                    self.profiles.reorder_child_after(button, previous)
            previous = button
        self.profiles.set_visible(bool(entries))
        self.state = None

    def update_state(self, name, title, available, can_capture, can_restore):
        state = name, title, available, can_capture, can_restore
        if state == self.state:
            return
        self.state = state
        selected = self.rows.get(name)
        if self.selected is not selected:
            if self.selected is not None:
                self.selected.remove_css_class("selected")
                self.selected.get_child().get_last_child().set_opacity(0)
            if selected is not None:
                selected.add_css_class("selected")
                selected.get_child().get_last_child().set_opacity(1)
            self.selected = selected
        self.current.set_visible(selected is None)
        self.current_label.set_label(title)
        self.profiles.set_sensitive(available)
        self.capture.set_sensitive(can_capture)
        self.restore.set_sensitive(can_restore)


class Shell:
    def __init__(self, window, pages, client):
        self.win, self.client = window, client
        self.stack = get_stack(window)
        self.parts = p = widgets(window)
        if is_english():
            _english_menu(p["menu_button"].get_menu_model())
        self.split = p["split_view"]
        self.split.set_min_sidebar_width(260)
        self.split.set_max_sidebar_width(260)
        self.split.set_sidebar_width_fraction(0.184)
        self.split.set_sidebar_width_unit(Adw.LengthUnit.SP)
        p["system_about"].set_action_name("app.about-corepilot")
        p["system_about"].set_tooltip_text(tr("关于 CorePilot", "About CorePilot"))
        p["system_about"].set_sensitive(True)
        window.add_css_class("corepilot")
        window.set_icon_name("corepilot")
        provider = Gtk.CssProvider()
        provider.load_from_string(BASE_CSS + THEME)
        Gtk.StyleContext.add_provider_for_display(
            Gdk.Display.get_default(), provider, Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION
        )
        self.buttons = {}
        self.details = p["resource_panel"]
        self.details.connect("notify::reveal-child", self._update_resource_panel_visibility)
        self.details.connect("notify::child-revealed", self._update_resource_panel_visibility)
        self._update_resource_panel_visibility(self.details)
        self.arrow = Gtk.Image(icon_name="go-next-symbolic", css_classes=["group-arrow"])
        self.editor = p["toggle_sidebar_edit_mode_button"]
        self.editor.set_visible(False)
        logo = Gtk.Image.new_from_file(str(ROOT / "corepilot.svg"))
        logo.set_pixel_size(23)
        brand = box(gap=7)
        brand.append(logo)
        brand.append(label("CorePilot", "title-4"))
        header = self.editor.get_ancestor(Adw.HeaderBar)
        header.set_title_widget(brand)
        self.pin = Gtk.ToggleButton(
            icon_name="view-pin-symbolic",
            css_classes=["flat"],
            tooltip_text=tr("固定显示侧边栏", "Pin the sidebar"),
        )
        header.pack_start(self.pin)
        self.overlay = p["notifications"]
        for i, (title, items) in enumerate(SECTIONS):
            nav = box(True, gap=2, margin_start=10, margin_end=10, css_classes=["nav"])
            (p["nav_top"] if not i else p["nav_bottom"]).append(nav)
            nav.append(label(title, "section", xalign=0))
            for key, name, icon in items:
                if key in pages:
                    self.stack.add_titled(pages[key], key, name)
                b = Gtk.Button(css_classes=["flat"])
                content = box(gap=12)
                content.append(Gtk.Image(icon_name=icon, pixel_size=17))
                content.append(label(name, xalign=0, hexpand=True))
                if key == RESOURCES:
                    content.append(self.arrow)
                b.set_child(content)
                b.connect("clicked", lambda _, k=key: self.go(k))
                self.buttons[key] = b
                nav.append(b)
        self.buttons[SERVICES].set_tooltip_text(
            tr("查看系统服务和用户服务", "View system and user services")
        )
        for key in (APPS, SERVICES):
            _monitor_table(self.stack.get_child_by_name(key))
        service_page = self.stack.get_page(self.stack.get_child_by_name(SERVICES))
        service_page.connect(
            "notify::visible", lambda page, _: self.buttons[SERVICES].set_sensitive(page.get_visible())
        )
        status = box(gap=2, css_classes=["owner"])
        self.mode_button = Gtk.MenuButton(
            direction=Gtk.ArrowType.UP,
            hexpand=True,
            css_classes=["flat"],
            tooltip_text=tr("切换性能方案", "Switch profiles"),
        )
        self.mode_popover = choice_popover(position=Gtk.PositionType.TOP)
        self.mode_button.set_popover(self.mode_popover)
        self.mode_popover.connect("show", self.make_menu)
        content = box(gap=12)
        self.power_icon = Gtk.Image(icon_name="power-profile-balanced-symbolic", pixel_size=17)
        self.owner = label(
            tr("正在连接服务", "Connecting…"),
            "caption",
            "dim-label",
            xalign=0,
            hexpand=True,
            ellipsize=Pango.EllipsizeMode.END,
        )
        self.mode = label("", "profile-label", xalign=0, ellipsize=Pango.EllipsizeMode.END)
        col = box(True, gap=2, hexpand=True)
        col.append(self.mode)
        col.append(self.owner)
        content.append(self.power_icon)
        content.append(col)
        content.append(Gtk.Image(icon_name="pan-up-symbolic", css_classes=["dim-label"]))
        self.mode_button.set_child(content)
        status.append(self.mode_button)
        self.retry = icon_button(
            "view-refresh-symbolic",
            tr("重新接管系统电源管理", "Take over power management"),
            client.reconnect,
        )
        status.append(self.retry)
        p["power_state"].append(status)
        self.menu = Gtk.MenuButton(
            icon_name="power-profile-performance-symbolic",
            tooltip_text=tr("切换性能方案", "Switch profiles"),
            css_classes=["flat"],
        )
        self.popover = choice_popover()
        self.menu.set_popover(self.popover)
        self.popover.connect("show", self.make_menu)
        self._profile_menus = (_ProfileMenu(self, self.popover), _ProfileMenu(self, self.mode_popover))
        self._profile_menu_entries = None
        self._profile_menus_prepared = False
        self.make_menu(self.popover)
        self.rec = icon_button(
            "media-record-symbolic", tr("开始记录 CSV", "Record sensor readings"), client.log
        )
        for b in (self.menu, self.rec):
            p["main_actions"].append(b)
        self.bar = Gtk.Revealer(
            transition_type=Gtk.RevealerTransitionType.SLIDE_UP, transition_duration=180
        )
        p["footer"].append(self.bar)
        foot = box(gap=7, css_classes=["transaction"])
        self.bar.set_child(foot)
        self.status = label("", "caption", hexpand=True, xalign=0, ellipsize=Pango.EllipsizeMode.END)
        self.reload = icon_button(
            "view-refresh-symbolic", tr("重新读取硬件设置", "Reload hardware settings"), client.reload
        )
        self.undo = icon_button(
            "edit-undo-symbolic", tr("撤销上一次调整", "Undo last change"), client.undo_change
        )
        self.store = icon_button(
            "document-save-as-symbolic",
            tr("将编辑后的参数保存为方案", "Save edits to a profile"),
            client.save_draft,
        )
        self.apply = action(tr("应用修改", "Apply"), client.apply, "suggested-action", "pill")
        self.revert = action(tr("恢复原值", "Restore"), lambda: client.finish(False))
        self.keep = action(
            tr("保留设置", "Keep"), lambda: client.finish(True), "suggested-action", "pill"
        )
        for b in (self.status, self.reload, self.undo, self.store, self.apply, self.revert, self.keep):
            foot.append(b)
        self.stack.connect("notify::visible-child-name", self.selected)
        self.split.connect("notify::collapsed", self.resize)
        p["sidebar"].connect("row-activated", lambda *_: self.dismiss())
        self.resource_rows = p["sidebar"].observe_children()
        self.resource_rows.connect("items-changed", self._fit_resource_rows)
        self.pin.connect("toggled", self._sidebar_layout)
        self.win.connect_after("notify::summary-mode", self._sidebar_layout)
        self.win.connect("notify::current-breakpoint", self._sidebar_breakpoint)
        self.win.connect("notify::summary-mode", lambda *_: self.client.sync())
        self.win.connect("map", self._table_visibility)
        self.win.connect("unmap", self._table_visibility)
        self._sidebar_layout()
        self.go("dashboard")
        self._table_visibility()

    def _table_visibility(self, *_):
        visible = self.win.get_mapped() and self.current in (APPS, SERVICES)
        self.client.scroll.show_tables(self.win, visible)

    def _fit_resource_rows(self, rows, start, _removed, added):
        for index in range(start, start + added):
            summary = rows.get_item(index).get_child()
            if summary is None or summary.__gtype__.name != "SummaryGraph":
                continue
            graph = summary.get_template_child(summary.__gtype__, "graph_widget")
            text = summary.get_template_child(summary.__gtype__, "label_heading").get_parent()
            if not hasattr(summary, "_original_widths"):
                summary._original_widths = graph.props.width_request, text.props.width_request
            widths = (52, -1)
            graph.props.width_request, text.props.width_request = widths
            text.set_hexpand(True)

    def _sidebar_breakpoint(self, *_):
        # The monitor also uses this breakpoint to simplify tables in narrow windows.
        if self.pin.get_active() and not self.win.props.summary_mode:
            self.split.set_collapsed(False)
            self.split.set_show_sidebar(True)

    def _sidebar_layout(self, *_):
        pinned = self.pin.get_active()
        self._fit_resource_rows(self.resource_rows, 0, 0, self.resource_rows.get_n_items())
        self.pin.set_tooltip_text(
            tr("取消固定侧边栏", "Unpin the sidebar")
            if pinned
            else tr("固定显示侧边栏", "Pin the sidebar")
        )
        summary = self.win.props.summary_mode
        self.win.set_size_request(862 if pinned and not summary else 660, 480)
        narrow = self.win.get_current_breakpoint() is not None
        self.split.set_collapsed(summary or (narrow and not pinned))
        self.resize()

    def resize(self, *_):
        if not self.win.props.summary_mode:
            # The monitor can collapse the sidebar after its first readings arrive.
            if self.pin.get_active() and self.split.get_collapsed():
                self.split.set_collapsed(False)
            self.split.set_show_sidebar(not self.split.get_collapsed())
        self.parts["system_about"].set_visible(not self.split.get_collapsed())

    def dismiss(self):
        if self.split.get_collapsed():
            self.split.set_show_sidebar(False)

    def make_menu(self, _popover):
        if not self._profile_menus_prepared:
            client = self.client
            selected = client.selected_profile
            self._refresh_profile_menus(
                selected, client.selection_title(selected), client.available, client.can_capture
            )

    def prepare_profile_menus(self, selected, title, available, can_capture):
        """Refresh both popovers during the client's state synchronization."""
        self._refresh_profile_menus(selected, title, available, can_capture)
        self._profile_menus_prepared = True

    def _refresh_profile_menus(self, selected, title, available, can_capture):
        saved = self.client.saved
        entries = tuple((name, plan_icon(name, values)) for name, values in saved.items())
        if entries != self._profile_menu_entries:
            self._profile_menu_entries = entries
            profiles = [(name, profile_name(name, saved), icon) for name, icon in entries]
            for menu in self._profile_menus:
                menu.set_profiles(profiles)
        can_restore = available and bool(self.client.startup)
        for menu in self._profile_menus:
            menu.update_state(selected, title, available, can_capture, can_restore)

    def go(self, key):
        if key not in self.buttons or not self.buttons[key].get_sensitive():
            return
        if self.win.props.summary_mode and key != RESOURCES:
            self.stack.get_child_by_name(RESOURCES).activate_action("graph.summary", None)
        if key == RESOURCES and self.current == key:
            self.expand(not self.details.get_reveal_child())
        else:
            self.stack.set_visible_child_name(key)
        if key != RESOURCES:
            self.dismiss()

    @property
    def current(self):
        return self.stack.get_visible_child_name()

    @staticmethod
    def _update_resource_panel_visibility(panel, *_):
        # A retracted vertical revealer still contributes its child's minimum width.
        panel.set_visible(panel.get_reveal_child() or panel.get_child_revealed())

    def expand(self, reveal):
        self.details.set_reveal_child(reveal)
        self.editor.set_visible(reveal)
        if not reveal:
            self.editor.set_active(False)
        (self.arrow.add_css_class if reveal else self.arrow.remove_css_class)("open")

    def selected(self, *_):
        key = self.current
        self._table_visibility()
        for k, b in self.buttons.items():
            (b.add_css_class if k == key else b.remove_css_class)("active")
            b.update_state([Gtk.AccessibleState.SELECTED], [int(k == key)])
        self.expand(key == RESOURCES)
        self.parts["page_title"].set_title(TITLES.get(key, "CorePilot"))
        self.client.sync()

    def toast(self, text):
        self.overlay.add_toast(Adw.Toast(title=str(text), use_markup=False, timeout=4))

    def confirm(self, title, text, button, done):
        dlg = Adw.AlertDialog(heading=title, body=text)
        dlg.add_response("cancel", tr("取消", "Cancel"))
        dlg.add_response("ok", button)
        dlg.set_response_appearance("ok", Adw.ResponseAppearance.SUGGESTED)
        dlg.set_close_response("cancel")
        dlg.set_default_response("cancel")
        dlg.connect("response", lambda _, r: done() if r == "ok" else None)
        dlg.present(self.win)
