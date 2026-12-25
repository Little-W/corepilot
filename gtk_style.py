# ruff: noqa: E402
"""Common page geometry and selection controls for the GTK client."""

import gi

gi.require_version("Gtk", "4.0")
gi.require_version("Adw", "1")
from gi.repository import Adw, GObject, Gtk, Pango

PAGE_MARGIN = 18
SECTION_GAP = 20


def _reading_cursor(label, *_):
    cursor = label.get_cursor()
    if cursor and cursor.get_name() == "text":
        label.set_cursor_from_name("default")


def reading(widget):
    """Keep selectable readings copyable without showing a text insertion cursor."""
    if isinstance(widget, Gtk.Label):
        if widget.get_selectable():
            # GTK updates the cursor on pointer entry and when selection changes.
            widget.connect("notify::cursor", _reading_cursor)
            _reading_cursor(widget)
    else:
        child = widget.get_first_child()
        while child:
            reading(child)
            child = child.get_next_sibling()
    return widget


def clamp(content):
    return Adw.Clamp(child=content, maximum_size=960, tightening_threshold=780)


def page_body(page):
    page.set_policy(Gtk.PolicyType.NEVER, Gtk.PolicyType.AUTOMATIC)
    page.set_vexpand(True)
    body = Gtk.Box(
        orientation=Gtk.Orientation.VERTICAL,
        spacing=SECTION_GAP,
        margin_start=PAGE_MARGIN,
        margin_end=PAGE_MARGIN,
        margin_top=PAGE_MARGIN,
        margin_bottom=24,
    )
    page.set_child(clamp(body))
    return body


def popover(**props):
    widget = Gtk.Popover(has_arrow=False, **props)
    widget.add_css_class("choice-menu")
    return widget


def menu_item(title, *, selected=None, icon=None):
    row = Gtk.Box(spacing=10)
    if icon:
        row.append(Gtk.Image(icon_name=icon, pixel_size=16))
    row.append(
        Gtk.Label(
            label=title,
            xalign=0,
            hexpand=True,
            max_width_chars=20,
            ellipsize=Pango.EllipsizeMode.END,
        )
    )
    if selected is not None:
        check = Gtk.Image(icon_name="object-select-symbolic", pixel_size=16)
        check.set_opacity(1 if selected else 0)
        row.append(check)
    return row


def plan_icon(name, values):
    if not name:
        return "preferences-other-symbolic"
    if name == "电池续航":
        return "battery-good-symbolic"
    epp = values.get("epp")
    if epp == "performance" or values.get("dell_profile") == "performance":
        return "power-profile-performance-symbolic"
    if epp in ("power", "balance_power") or values.get("dell_profile") == "quiet":
        return "power-profile-power-saver-symbolic"
    if epp == "balance_performance":
        return "power-profile-balanced-symbolic"
    return "preferences-system-symbolic"


def choice_factory():
    """Place all checkmarks at the trailing edge, independent of label length."""
    factory = Gtk.SignalListItemFactory()

    def setup(_factory, item):
        row = menu_item("")
        check = Gtk.Image(icon_name="object-select-symbolic", pixel_size=16)
        slot = Gtk.Box(width_request=16)
        slot.append(check)
        row.append(slot)
        item.bind_property("selected", check, "visible", GObject.BindingFlags.SYNC_CREATE)
        item.set_child(row)

    def bind(_factory, item):
        text = item.get_item().get_string()
        label = item.get_child().get_first_child()
        label.set_label(text)
        label.set_tooltip_text(text if len(text) > 20 else None)

    factory.connect("setup", setup)
    factory.connect("bind", bind)
    return factory


BASE_CSS = """
:root {
  --cp-control-radius: 10px;
  --cp-surface-radius: 16px;
  --cp-selection: alpha(var(--accent-bg-color), .15);
  --cp-hover: alpha(var(--accent-bg-color), .09);
}
label {
  caret-color: transparent;
  -gtk-secondary-caret-color: transparent;
}
popover.choice-menu, popover.menu {
  background: transparent;
  border: none;
  border-radius: var(--cp-surface-radius);
}
popover.choice-menu > contents, popover.menu > contents {
  border-radius: var(--cp-surface-radius);
  background: var(--popover-bg-color);
  color: var(--popover-fg-color);
  box-shadow: 0 0 0 1px alpha(black, .09), 0 3px 10px alpha(black, .12),
              0 10px 22px alpha(black, .07);
}
popover.choice-menu > contents { padding: 6px; }
popover.choice-menu { padding: 5px 0; }
popover.choice-menu button.flat, popover.choice-menu .current-state,
popover.menu modelbutton, .choice-options > row,
popover.menu listview > row, popover.menu list > row {
  min-height: 32px;
  padding: 2px 10px;
  border-radius: var(--cp-control-radius);
  font-weight: 500;
}
popover.choice-menu .current-state, popover.choice-menu button.selected,
popover.menu listview > row:selected, popover.menu list > row:selected {
  background: var(--cp-selection);
  color: var(--accent-color);
}
popover.choice-menu button.flat:hover, popover.menu modelbutton:hover,
popover.menu listview > row:hover, popover.menu list > row:hover,
.choice-options > row:hover {
  background: var(--cp-hover);
}
popover.choice-menu button.flat.selected:hover,
popover.menu listview > row:selected:hover, popover.menu list > row:selected:hover {
  background: alpha(var(--accent-bg-color), .22);
}
popover.menu listview > row, popover.menu list > row { margin: 1px 6px; }
popover.menu listview > row > box, popover.menu list > row > box { border-spacing: 10px; }
popover.menu listview, popover.menu list, .choice-options { background: transparent; }
dropdown popover.menu > contents, row.combo popover.menu > contents { min-width: 156px; }
dropdown > button, spinbutton, entry, searchentry { border-radius: var(--cp-control-radius); }
dropdown > button > box { border-spacing: 8px; }
dropdown > button:checked, row.combo.has-open-popup listview.inline {
  color: var(--accent-color);
}
.card, list.boxed-list { border-radius: 14px; }
.segments {
  padding: 3px;
  background: alpha(currentColor, .065);
  border-radius: 12px;
}
.segments > button {
  padding: 2px 14px;
  min-height: 26px;
  background: transparent;
  font-weight: 550;
  border-radius: 9px;
  box-shadow: none;
}
.segments > button:hover { background: var(--cp-hover); }
.segments > button:checked {
  background: var(--card-bg-color);
  color: var(--accent-color);
  box-shadow: 0 1px 3px alpha(black, .12);
}
"""


class Fields(Adw.PreferencesGroup):
    """设备参数表。保留选中文本和未变化的行。"""

    def __init__(self, title):
        super().__init__(title=title)
        self.rows = []

    def text(self):
        def clean(text):
            return text.replace("\t", " ").replace("\r", " ").replace("\n", " ")

        return "\n".join(
            [
                self.get_title(),
                *(f"{clean(k.get_text())}\t{clean(v.get_text())}" for _, k, v in self.rows),
            ]
        )

    def set_values(self, values):
        while len(self.rows) > len(values):
            self.remove(self.rows.pop()[0])
        for i, (name, value) in enumerate(values):
            if i == len(self.rows):
                row = Adw.PreferencesRow(activatable=False)
                line = Gtk.Box(
                    spacing=14, margin_top=12, margin_bottom=12, margin_start=16, margin_end=16
                )
                key = Gtk.Label(
                    wrap=True,
                    wrap_mode=Pango.WrapMode.WORD_CHAR,
                    xalign=0,
                    css_classes=["dim-label"],
                    max_width_chars=18,
                )
                key.set_size_request(135, -1)
                text = Gtk.Label(
                    wrap=True,
                    wrap_mode=Pango.WrapMode.WORD_CHAR,
                    xalign=1,
                    hexpand=True,
                    selectable=True,
                    css_classes=["numeric"],
                    justify=Gtk.Justification.RIGHT,
                )
                line.append(key)
                line.append(reading(text))
                row.set_child(line)
                self.add(row)
                self.rows.append((row, key, text))
            _, key, text = self.rows[i]
            if key.get_text() != name:
                key.set_text(name)
            if text.get_text() != value:
                text.set_text(value)
