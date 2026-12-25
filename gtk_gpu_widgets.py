"""Shared GTK controls for GPU settings."""

import gi

gi.require_version("Gtk", "4.0")
gi.require_version("Adw", "1")
from gi.repository import Adw, Gtk, Pango  # noqa: E402

from gtk_style import choice_factory  # noqa: E402


def _fmt(value, scale=1, digits=0):
    return "—" if value is None else f"{value / scale:.{digits}f}"


def _label(text="", *styles):
    return Gtk.Label(
        label=text,
        xalign=0,
        wrap=True,
        wrap_mode=Pango.WrapMode.WORD_CHAR,
        hexpand=True,
        css_classes=list(styles),
    )


def _button(label, action, style=None):
    button = Gtk.Button(label=label, valign=Gtk.Align.CENTER)
    if style:
        button.add_css_class(style)
    button.connect("clicked", lambda *_: action())
    return button


def _row(*children):
    box = Gtk.Box(spacing=8)
    for child in children:
        box.append(child)
    return box


def _group(parent, title, description=None):
    group = Adw.PreferencesGroup(title=title, description=description)
    parent.append(group)
    return group


def _field(group, title, *controls, subtitle="", check=None):
    row = Adw.ActionRow(title=title, subtitle=subtitle, use_markup=False)
    if check is not None:
        row.add_prefix(check)
        row.set_activatable_widget(check)
    for widget in controls:
        widget.set_valign(Gtk.Align.CENTER)
        row.add_suffix(widget)
    group.add(row)
    return row


def _spin(lo, hi, value, digits=0):
    spin = Gtk.SpinButton.new_with_range(lo, hi, 10**-digits)
    spin.set_numeric(True)
    spin.set_digits(digits)
    spin.set_value(lo if value is None else value)
    spin.set_valign(Gtk.Align.CENTER)
    return spin


def _value(spin):
    return spin.get_value() if spin.get_digits() else spin.get_value_as_int()


class _Choice(Gtk.DropDown):
    def __init__(self, items=(), value=None):
        factory = Gtk.SignalListItemFactory()
        factory.connect(
            "setup",
            lambda _, item: item.set_child(
                Gtk.Label(xalign=0, ellipsize=Pango.EllipsizeMode.END, max_width_chars=28)
            ),
        )
        factory.connect("bind", lambda _, item: item.get_child().set_text(item.get_item().get_string()))
        super().__init__(factory=factory, valign=Gtk.Align.CENTER)
        self.set_list_factory(choice_factory())
        self.fill(items, value)

    def fill(self, items, value=None):
        pairs = list(items)
        self.values = [v for _, v in pairs]
        self.set_model(Gtk.StringList.new([s for s, _ in pairs]))
        self.choose(value)

    def choose(self, value):
        if value in self.values:
            self.set_selected(self.values.index(value))

    @property
    def value(self):
        index = self.get_selected()
        return self.values[index] if index < len(self.values) else None
