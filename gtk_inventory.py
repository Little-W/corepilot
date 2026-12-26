# SPDX-License-Identifier: GPL-3.0-only
"""设备信息的分类导航、硬件选择和参数清单。"""

import gi

from i18n import is_english, tr

gi.require_version("Gtk", "4.0")
gi.require_version("Adw", "1")
from gi.repository import Adw, Gtk, Pango  # noqa: E402

import gtk_specs as specs  # noqa: E402
from gtk_style import PAGE_MARGIN, SECTION_GAP, Fields, choice_factory, clamp, page_body, reading  # noqa: E402

KEYS = ("cpu", "caches", "board", "memory", "graphics", "system", "power")
TABS = (
    tr("处理器", "CPU"),
    tr("缓存", "Cache"),
    tr("主板", "Board"),
    tr("内存", "Memory"),
    tr("显卡", "GPU"),
    tr("系统", "System"),
    tr("电源", "Power"),
)
ICONS = (
    "power-profile-performance-symbolic",
    "view-grid-symbolic",
    "computer-symbolic",
    "drive-multidisk-symbolic",
    "video-display-symbolic",
    "preferences-system-symbolic",
    "battery-symbolic",
)


def _label(*classes, x=0, select=False):
    return reading(
        Gtk.Label(
            wrap=True,
            wrap_mode=Pango.WrapMode.WORD_CHAR,
            xalign=x,
            hexpand=True,
            css_classes=list(classes),
            selectable=select,
        )
    )


def _put(label, text):
    if label.get_text() != text:
        label.set_text(text)


def _action(icon, title, callback):
    b = Gtk.Button(icon_name=icon, tooltip_text=title, css_classes=["flat"], valign=Gtk.Align.CENTER)
    b.update_property([Gtk.AccessibleProperty.LABEL], [title])
    b.connect("clicked", lambda *_: callback())
    return b


class Selector(Gtk.DropDown):
    def __init__(self, label, callback):
        super().__init__(enable_search=False, tooltip_text=label, visible=False)
        self.update_property([Gtk.AccessibleProperty.LABEL], [label])
        self.set_list_factory(choice_factory())
        self.entries = []
        self.locked = False
        self.connect("notify::selected", self._changed, callback)

    def _changed(self, _, _prop, callback):
        if not self.locked:
            self.locked = True
            try:
                callback()
            finally:
                self.locked = False

    def populate(self, entries, selected=None):
        # 当前选择的通知结束后，下一次刷新才可替换该控件的列表。
        if self.locked:
            return self.key()
        previous = self.key() if selected is None else selected
        self.locked = True
        try:
            if self.entries != entries:
                self.entries = entries
                self.set_model(Gtk.StringList.new([name for _, name in entries]))
                self.set_enable_search(len(entries) > 10)
            if entries and previous != self.key():
                idx = next((i for i, (key, _) in enumerate(entries) if key == previous), 0)
                self.set_selected(idx)
            self.set_visible(len(entries) > 1)
            return self.key()
        finally:
            self.locked = False

    def key(self):
        i = self.get_selected()
        return self.entries[i][0] if i < len(self.entries) else None


class Table(Gtk.Box):
    def __init__(self):
        super().__init__(orientation=Gtk.Orientation.VERTICAL, spacing=SECTION_GAP)
        self.sections = []

    def show_data(self, sections):
        while len(self.sections) > len(sections):
            self.remove(self.sections.pop())
        for idx, (title, pairs) in enumerate(sections):
            if len(self.sections) == idx:
                part = Fields(title)
                self.append(part)
                self.sections.append(part)
            part = self.sections[idx]
            if part.get_title() != title:
                part.set_title(title)
            part.set_values(pairs)
        self.set_visible(bool(sections))


class Devices(Gtk.Box):
    def __init__(self, on_plan, *, notify=None, refresh=None, diagnostics=None):
        super().__init__(orientation=Gtk.Orientation.VERTICAL, vexpand=True)
        self.notify = notify or (lambda _: None)
        self.refresh = refresh
        self.on_plan = on_plan
        self.diagnostics = diagnostics
        self.tab = 0
        self.data = {}
        self.live = {}
        self.peaks = {}
        self.choices = {}
        self.page = None
        self.pci = None
        self.header = Gtk.Box(
            spacing=6, margin_start=PAGE_MARGIN, margin_end=PAGE_MARGIN, margin_top=10, margin_bottom=4
        )
        self.switcher = Adw.ToggleGroup(
            hexpand=True, homogeneous=not is_english(), valign=Gtk.Align.CENTER
        )
        for name in TABS:
            self.switcher.add(Adw.Toggle(label=name))
        self.switcher.connect("notify::active", self._choose)
        self.header.append(self.switcher)
        self.refresh_button = _action(
            "view-refresh-symbolic", tr("重新读取设备信息", "Refresh device information"), self.reload
        )
        self.copy_button = _action(
            "edit-copy-symbolic", tr("复制当前分类的参数", "Copy details for this tab"), self.copy
        )
        self.header.append(self.refresh_button)
        self.header.append(self.copy_button)
        self.copy_button.set_sensitive(False)
        self.refresh_button.set_sensitive(refresh is not None)
        self.append(clamp(self.header))
        self.scroll = Gtk.ScrolledWindow()
        self.append(self.scroll)
        body = page_body(self.scroll)
        self.loading = Adw.StatusPage(
            title=tr("正在读取设备信息", "Reading device information"), icon_name="computer-symbolic"
        )
        body.append(self.loading)
        self.root = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=SECTION_GAP, visible=False)
        body.append(self.root)
        head = Gtk.Box(spacing=12)
        self.root.append(head)
        self.icon = Gtk.Image(pixel_size=26, css_classes=["accent"])
        head.append(self.icon)
        labels = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=3, hexpand=True)
        self.name = _label("title-3", select=True)
        self.note = _label("dim-label", "caption", select=True)
        labels.append(self.name)
        labels.append(self.note)
        head.append(labels)
        self.picker = Selector(
            tr("选择处理器分组、插槽或显卡", "Select a CPU group, slot or GPU"), self._picked
        )
        self.thread = Selector(tr("选择逻辑处理器", "Select a logical CPU"), self._select)
        for select in (self.picker, self.thread):
            select.set_valign(Gtk.Align.CENTER)
            head.append(select)
        self.metrics = Gtk.Box(homogeneous=True, css_classes=["card"])
        self.cells = []
        for i in range(4):
            col = Gtk.Box(
                orientation=Gtk.Orientation.VERTICAL, spacing=6, margin_top=14, margin_bottom=14
            )
            t = _label("caption", "dim-label", x=0.5)
            v = _label("heading", "numeric", "accent", x=0.5, select=True)
            for label in (t, v):
                label.set_justify(Gtk.Justification.CENTER)
                col.append(label)
            self.cells.append((col, t, v))
            self.metrics.append(col)
        self.root.append(self.metrics)
        self.bars = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=10)
        self.root.append(self.bars)
        self.meters = []
        for _ in range(2):
            meter = Gtk.ProgressBar(show_text=True)
            self.meters.append(meter)
            self.bars.append(meter)
        if self.diagnostics is not None:
            self.root.append(self.diagnostics)
        self.table = Table()
        self.root.append(self.table)
        if self.diagnostics is not None:
            self.diagnostics.refresh.set_visible(False)
            self.diagnostics.category.connect("notify::selected", self._category)
        self.change = Gtk.Button(
            label=tr("管理电源方案", "Manage power profiles"), halign=Gtk.Align.START, visible=False
        )
        self.change.connect("clicked", self._manage_profiles)
        self.root.append(self.change)
        self.set_monitor_only(False)
        self.connect("map", lambda *_: self.render())

    def set_monitor_only(self, enabled):
        self.change.set_sensitive(not enabled and self.on_plan is not None)

    def _manage_profiles(self, *_):
        if self.change.is_sensitive():
            self.on_plan("profiles")

    @property
    def section(self):
        return KEYS[self.tab]

    def select(self, section, pci=None):
        if section == "graphics" and pci:
            self.choices[section] = pci.lower()
        if self.section == section:
            self._select()
        else:
            self.switcher.set_active(KEYS.index(section))

    def _choose(self, *_):
        tab = self.switcher.get_active()
        if 0 <= tab < len(TABS):
            self.tab = tab
            self._select()

    def _picked(self):
        self.choices[self.section] = self.picker.key()
        self._select()

    def _select(self):
        self.render()
        self.scroll.get_vadjustment().set_value(0)

    @property
    def specialized(self):
        return (
            self.section == "graphics"
            and self.pci is not None
            and self.diagnostics is not None
            and self.diagnostics.category.value is not None
        )

    def _category(self, *_):
        if self.page:
            if self.specialized:
                self.table.set_visible(False)
            else:
                self.table.show_data(self.page.sections)
            self.scroll.get_vadjustment().set_value(0)

    def reload(self):
        if self.refresh:
            if self.specialized and self.diagnostics.refresh.get_sensitive():
                self.diagnostics.refresh.emit("clicked")
            self.refresh()
            self.notify(tr("正在重新读取设备信息。", "Refreshing device information."))

    def copy(self):
        if not self.page:
            return
        if self.specialized:
            detail = self.diagnostics.text()
            if not detail:
                self.notify(tr("当前没有可复制的显卡详情。", "No GPU details to copy."))
                return
            text = "\n".join((self.page.title, self.pci, detail))
        else:
            text = self.page.text()
        self.get_clipboard().set(text)
        self.notify(tr("已复制{}参数。", "Copied {} details.").format(TABS[self.tab]))

    def _pick(self, entries):
        previous = self.choices.get(self.section)
        key = self.picker.populate(entries, previous)
        if key is not None:
            self.choices[self.section] = key
        return key

    def _build(self):
        cpu = self.data.get("cpu") or {}
        board = self.data.get("board") or {}
        usage = self.data.get("usage", {})
        system = self.data.get("system", {})
        if self.section != "cpu":
            self.thread.set_visible(False)
        if self.section not in ("cpu", "memory", "graphics"):
            self.picker.set_visible(False)
        if self.section != "system":
            self.bars.set_visible(False)
        if self.section == "cpu":
            groups = cpu.get("groups", ())
            idx = self._pick([(i, tr("分组 {}", "Group {}").format(i + 1)) for i in range(len(groups))])
            group = groups[idx] if idx is not None else {}
            thread = self.thread.populate(
                [(None, tr("全部线程", "All threads"))]
                + [(n, f"CPU {n}") for n in group.get("online", [])]
            )
            return specs.processor(cpu, group, self.live, thread)
        if self.section == "caches":
            return specs.caches(cpu)
        if self.section == "board":
            return specs.mainboard(board, system)
        if self.section == "memory":
            slots = {}
            entries = []
            for i, m in enumerate(board.get("modules") or []):
                label = m.get("slot") or tr("插槽 {}", "Slot {}").format(i + 1)
                key = (label, m.get("bank"), m.get("array_handle"))
                if key in slots:
                    key += (i,)
                slots[key] = m
                entries.append((key, label[:20] + "…" if len(label) > 21 else label))
            return specs.memory(
                {**board, "firmware_memory": self.data.get("firmware_memory")},
                slots.get(self._pick(entries), {}),
                usage,
            )
        if self.section == "graphics":
            cards = self.data.get("graphics") or {}
            entries = [(pci, f"GPU {i}") for i, pci in enumerate(cards)]
            target = self.choices.get("graphics")
            if target and target not in cards:
                self.pci = None
                self._pick([*entries, (target, tr("暂不可用", "Unavailable"))])
                return specs.Page(
                    tr("显卡暂不可用", "GPU unavailable"),
                    tr(
                        "未检测到 {}，可重新读取设备信息。",
                        "GPU {} was not detected. Refresh device information to try again.",
                    ).format(target),
                )
            self.pci = self._pick(entries)
            return specs.graphics(cards.get(self.pci, {}), peak=self.peaks.get(self.pci))
        if self.section == "system":
            shown = False
            for bar, (label, used, total) in zip(
                self.meters,
                (
                    (tr("物理内存", "Physical memory"), "used", "total"),
                    (tr("交换空间", "Swap"), "swap_used", "swap"),
                ),
                strict=True,
            ):
                n, cap = usage.get(used), usage.get(total)
                ok = n is not None and bool(cap)
                bar.set_visible(ok)
                if ok:
                    shown = True
                    bar.set_fraction(min(n / cap, 1))
                    bar.set_text(f"{label}   {specs.size(n)} / {specs.size(cap)}    {n / cap:.1%}")
            self.bars.set_visible(shown)
            return specs.operating(system, usage)
        return specs.power(self.data.get("power", {}))

    def metrics_update(self):
        metrics = self.page.metrics
        for i, (col, name, value) in enumerate(self.cells):
            col.set_visible(i < len(metrics))
            if i < len(metrics):
                label, text = metrics[i]
                _put(name, label)
                _put(value, text or "—")
        self.metrics.set_visible(bool(metrics))

    def render(self):
        if not self.data:
            return
        self.loading.set_visible(False)
        self.root.set_visible(True)
        self.copy_button.set_sensitive(True)
        self.change.set_visible(self.section == "power" and self.on_plan is not None)
        self.page = self._build()
        self.icon.set_from_icon_name(ICONS[self.tab])
        _put(self.name, self.page.title)
        _put(self.note, self.page.subtitle)
        self.note.set_visible(bool(self.page.subtitle))
        self.metrics_update()
        if self.diagnostics is not None:
            self.diagnostics.select((self.pci or "") if self.section == "graphics" else "")
        if self.specialized:
            self.table.set_visible(False)
        else:
            self.table.show_data(self.page.sections)

    def feed(self, report):
        self.data = report
        for pci, gpu in report.get("graphics", {}).items():
            temp = gpu.get("temp")
            if temp is not None:
                self.peaks[pci] = max(temp, self.peaks.get(pci, temp))
        if self.get_mapped() or self.page is None:
            self.render()

    def sample(self, r):
        self.live = r
        if self.get_mapped() and self.data and self.section == "cpu":
            self.page = self._build()
            self.metrics_update()
            self.table.show_data(self.page.sections)
