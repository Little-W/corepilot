"""读取 BIOS 内存设置，编辑本地草稿并导出 RU 指引。"""

import json
import os
import tempfile
from contextlib import suppress
from copy import deepcopy
from pathlib import Path
from threading import Thread

import gi

gi.require_version("Gtk", "4.0")
gi.require_version("Adw", "1")
from gi.repository import Adw, Gio, GLib, Gtk  # noqa: E402

import firmware  # noqa: E402
import memory_ifr as mem  # noqa: E402
from gtk_style import choice_factory, page_body  # noqa: E402
from i18n import tr  # noqa: E402


def _path():
    return Path(GLib.get_user_config_dir()) / "corepilot" / "memory-draft.json"


def _identity(data):
    info = data["fw_info"]
    modules = [
        [m.get(k) for k in ("slot", "type", "mib", "rated_mt", "rank", "width")]
        for m in data["fw_memory"]
    ]
    snapshot = data["fw_ifr"]
    return [
        info["product"],
        info["bios"],
        modules,
        snapshot["values"],
        snapshot["points"],
        snapshot["xmp"],
    ]


def load_draft(data):
    try:
        with _path().open("rb") as f:
            raw = f.read(16385)
    except FileNotFoundError:
        return {}
    if len(raw) > 16384:
        raise ValueError(tr("内存草稿过大。", "The memory draft is too large."))
    saved = json.loads(raw)
    if not isinstance(saved, dict) or saved.get("source") != _identity(data):
        raise ValueError(tr("设备或 BIOS 设置已变化。", "The device or BIOS settings have changed."))
    return mem.validate_draft(data["fw_ifr"], data["fw_memory"], saved.get("changes"))


def save_draft(data, changes):
    changes = mem.validate_draft(data["fw_ifr"], data["fw_memory"], changes)
    path = _path()
    if not changes:
        path.unlink(missing_ok=True)
        return
    path.parent.mkdir(parents=True, exist_ok=True)
    fd, tmp = tempfile.mkstemp(dir=path.parent)
    try:
        with os.fdopen(fd, "w", encoding="utf-8") as f:
            json.dump(dict(source=_identity(data), changes=changes), f, ensure_ascii=False, indent=2)
        os.replace(tmp, path)
    finally:
        Path(tmp).unlink(missing_ok=True)


class _GuideExport:
    def __init__(self, data, changes):
        self.data = deepcopy(data)
        self.changes = changes.copy()
        self.cancellable = Gio.Cancellable()
        self.temp = None

    def matches(self, data, changes):
        keys = ("fw_info", "fw_ifr", "fw_memory", "fw_pending_reboot")
        return self.changes == changes and all(self.data.get(k) == data.get(k) for k in keys)

    def check_draft(self):
        try:
            if load_draft(self.data) == self.changes:
                return
        except (ValueError, OSError, RecursionError):
            pass
        raise ValueError(
            tr(
                "本地草稿已变化或无法读取，请重新读取固件设置。",
                "The draft changed or could not be read. Refresh the firmware settings.",
            )
        )

    def prepare(self, path, complete):
        """在后台请求指引，并在目标目录写入临时文件。"""
        error = None
        try:
            import ru_guide

            self.check_draft()
            if self.cancellable.is_cancelled():
                return
            text = ru_guide.request_guide(self.data, self.changes)
            if self.cancellable.is_cancelled():
                return
            if not isinstance(text, str) or not text.strip():
                raise ValueError(tr("未能生成有效的 RU 指引。", "Could not generate a valid RU guide."))
            with tempfile.NamedTemporaryFile(
                mode="w", encoding="utf-8", dir=path.parent, prefix=".corepilot-", delete=False
            ) as output:
                self.temp = Path(output.name)
                output.write(text)
        except Exception as exc:
            error = tr("无法导出 RU 指引。{}", "Could not export the RU guide. {}").format(exc)
        if self.cancellable.is_cancelled():
            self.cleanup()
        else:
            GLib.idle_add(complete, self, path, error)

    def cleanup(self):
        path = self.temp
        if path is not None:
            with suppress(OSError):
                path.unlink(missing_ok=True)


def _row(key, value, target=None):
    text = mem.describe(key, value)
    if target is not None:
        text += "   →   " + mem.describe(key, target)
    info = mem.FIELDS[key]
    row = Adw.ActionRow(title=info.title, use_markup=False)
    row.set_tooltip_text(f"SaSetup · 0x{info.offset:03X} · {info.size} B")
    row.add_suffix(
        Gtk.Label(label=text, css_classes=["numeric", "accent" if target is not None else "dim-label"])
    )
    return row


class Draft(Adw.Dialog):
    def __init__(self, data, changes, on_save):
        super().__init__(title=tr("内存草稿", "Memory draft"), content_width=570, content_height=710)
        self.snapshot = data["fw_ifr"]
        self.saved = self.snapshot["values"]
        self.initial = changes
        self.modules = data["fw_memory"]
        self.on_save = on_save
        self.fields = {}
        self.options = {}
        self.busy = False
        view = Adw.ToolbarView()
        head = Adw.HeaderBar(show_start_title_buttons=False, show_end_title_buttons=False)
        cancel = Gtk.Button(label=tr("取消", "Cancel"))
        cancel.connect("clicked", lambda *_: self.close())
        head.pack_start(cancel)
        self.save = Gtk.Button(label=tr("保存草稿", "Save draft"), css_classes=["suggested-action"])
        self.save.connect("clicked", self._save)
        head.pack_end(self.save)
        view.add_top_bar(head)
        scroll = Gtk.ScrolledWindow()
        body = page_body(scroll)
        view.set_content(scroll)
        self.set_child(view)
        self.note = Gtk.Label(wrap=True, xalign=0, css_classes=["dim-label"])
        body.append(self.note)
        self.manual = []
        groups = (
            (
                tr("频率与控制器", "Frequency and controller"),
                ("profile", "ref", "rate", "gear", "ratio"),
            ),
            (tr("主时序", "Primary timings"), mem.PRIMARY),
            (tr("其他时序", "Other timings"), mem.SECONDARY),
        )
        for name, keys in groups:
            section = Adw.PreferencesGroup(title=name)
            body.append(section)
            if keys == mem.PRIMARY:
                section.set_description(
                    tr(
                        "单位为时钟周期，0 表示自动。tRCD 和 tRP 共用一个值。",
                        "Timings are in clock cycles. 0 means Auto. tRCD and tRP share one value.",
                    )
                )
            if keys[0] in mem.MANUAL:
                self.manual.append(section)
            for key in keys:
                if key not in self.saved:
                    continue
                info = mem.FIELDS[key]
                if key in ("profile", "ref", "rate", "gear", "ratio", "nmode", "trtp", "twr"):
                    row = Adw.ComboRow()
                    row.set_list_factory(choice_factory())
                    row.connect("notify::selected", self._change, key)
                else:
                    row = Adw.SpinRow.new_with_range(0, info.values[-1], 1)
                    row.set_numeric(True)
                    row.connect("notify::value", self._change, key)
                row.set_title(info.title)
                row.set_subtitle("BIOS    " + mem.describe(key, self.saved[key]))
                section.add(row)
                self.fields[key] = row
        reset = Gtk.Button(
            label=tr("将草稿重置为 BIOS 当前值", "Reset draft to BIOS values"), halign=Gtk.Align.CENTER
        )
        reset.connect("clicked", lambda *_: self._show(self.saved))
        body.append(reset)
        self._show(self.saved | changes)

    def _show(self, values):
        self.busy = True
        self.values = values.copy()
        enabled = mem.choices(self.snapshot, self.modules, self.values)
        for key, row in self.fields.items():
            row.set_visible(key in enabled)
            if key not in enabled:
                continue
            options = enabled[key]
            value = self.values[key]
            if value not in options:
                if value == self.saved[key]:
                    options = tuple(options) + (value,)
                else:
                    value = self.values[key] = 0
            if isinstance(row, Adw.ComboRow):
                if options != self.options.get(key) or key == "ratio":
                    self.options[key] = options
                    labels = [
                        f"×{v} · {mem.multiplier_rate(self.values['ref'], v)} MT/s"
                        if key == "ratio" and v
                        else mem.describe(key, v)
                        for v in options
                    ]
                    row.set_model(Gtk.StringList.new(labels))
                row.set_selected(options.index(value))
            else:
                row.get_adjustment().set_upper(max(value, options[-1]))
                row.set_value(value)
        for group in self.manual:
            group.set_visible(self.values["profile"] == 1)
        self.busy = False
        self._update()

    def _change(self, row, _prop, key):
        if self.busy:
            return
        if isinstance(row, Adw.ComboRow):
            if row.get_selected() >= len(self.options[key]):
                return
            value = self.options[key][row.get_selected()]
        else:
            value = int(row.get_value())
        self.values[key] = value
        if key == "ref" and self.values["rate"] not in mem.RATES[value]:
            self.values["rate"] = 0
        if key in ("ref", "profile"):
            self._show(self.values)
        else:
            self._update()

    def _update(self):
        enabled = mem.choices(self.snapshot, self.modules, self.values)
        patch = {k: v for k, v in self.values.items() if k in enabled and v != self.saved[k]}
        try:
            self.changes = mem.validate_draft(self.snapshot, self.modules, patch)
        except ValueError as exc:
            self.note.set_text(str(exc))
            self.save.set_sensitive(False)
            return
        self.save.set_sensitive(bool(self.initial or self.changes))
        self.save.set_label(
            tr("清除草稿", "Clear draft")
            if self.initial and not self.changes
            else tr("保存草稿", "Save draft")
        )
        text = tr("草稿仅用于导出 RU 指引。", "The draft is only used to generate the RU guide.")
        if self.values["profile"] == 1:
            text += " " + mem.rate_summary(self.values)
        else:
            text += tr(
                "选择自定义配置可调整倍率和时序。", " Select Custom to edit the multiplier and timings."
            )
        self.note.set_text(text)

    def _save(self, *_):
        self.set_focus(None)
        self._update()
        if self.save.get_sensitive():
            try:
                self.on_save(self.changes)
            except (OSError, ValueError) as exc:
                self.note.set_text(tr("无法保存草稿。{}", "Could not save the draft. {}").format(exc))
                return
            self.close()


class MemoryGroup(Adw.PreferencesGroup):
    def __init__(self, notify):
        super().__init__(title=tr("BIOS 内存设置", "BIOS memory settings"))
        self.notify = notify
        self.data = {}
        self.dialog = None
        self.rows = []
        self.monitor = False
        self._export = None
        self._draft_valid = False
        self.export = Gtk.Button(
            label=tr("导出 RU 指引", "Export RU guide"), valign=Gtk.Align.CENTER, visible=False
        )
        self.export.connect("clicked", self._choose_guide)
        self.connect("unmap", lambda *_: self._cancel_export())
        self.edit = Gtk.Button(label=tr("编辑草稿", "Edit draft"), valign=Gtk.Align.CENTER)
        self.edit.connect("clicked", self._edit)
        actions = Gtk.Box(spacing=6)
        actions.append(self.export)
        actions.append(self.edit)
        self.set_header_suffix(actions)

    def _cancel_export(self):
        job, self._export = self._export, None
        if job:
            job.cancellable.cancel()
            job.cleanup()
            self.export.set_sensitive(self._draft_valid)

    def _choose_guide(self, *_):
        if self._export or not self.get_root() or not self._draft_valid:
            return
        job = self._export = _GuideExport(self.data, self.draft)
        self.export.set_sensitive(False)
        dialog = Gtk.FileDialog(
            title=tr("导出 RU 指引", "Export RU guide"), initial_name="CorePilot-RU.md"
        )
        markdown = Gtk.FileFilter(name="Markdown (*.md)")
        markdown.add_suffix("md")
        filters = Gio.ListStore.new(Gtk.FileFilter)
        filters.append(markdown)
        dialog.set_filters(filters)
        dialog.set_default_filter(markdown)

        def selected(source, result):
            if job is not self._export:
                return
            try:
                file = source.save_finish(result)
                local = file.get_path() if file and file.is_native() else None
                if not local or Path(local).suffix.lower() != ".md":
                    raise ValueError(tr("请选择本地 .md 文件。", "Choose a local .md file."))
                if not job.matches(self.data, self.draft):
                    raise ValueError(
                        tr(
                            "固件设置或草稿已变化，请重新导出。",
                            "Firmware settings or the draft changed. Export again.",
                        )
                    )
                Thread(target=job.prepare, args=(Path(local), self._finish_guide), daemon=True).start()
                return
            except GLib.Error as exc:
                if not any(
                    exc.matches(Gtk.dialog_error_quark(), code)
                    for code in (Gtk.DialogError.CANCELLED, Gtk.DialogError.DISMISSED)
                ):
                    self.notify(
                        tr("无法选择文件。{}", "Could not select a file. {}").format(exc.message)
                    )
            except (ValueError, OSError, RuntimeError) as exc:
                self.notify(str(exc))
            self._cancel_export()

        try:
            dialog.save(self.get_root(), job.cancellable, selected)
        except (GLib.Error, OSError, RuntimeError) as exc:
            self._cancel_export()
            self.notify(tr("无法打开保存对话框。{}", "Could not open the save dialog. {}").format(exc))

    def _finish_guide(self, job, path, error):
        try:
            if job is not self._export:
                return
            if error:
                self.notify(error)
                return
            if not job.matches(self.data, self.draft):
                raise ValueError(
                    tr(
                        "固件设置或草稿已变化，请重新导出。",
                        "Firmware settings or the draft changed. Export again.",
                    )
                )
            job.check_draft()
            os.replace(job.temp, path)
            job.temp = None
            self.notify(tr("已将 RU 指引导出到 {}", "RU guide exported to {}").format(path.name))
        except (ValueError, OSError) as exc:
            self.notify(tr("无法保存 RU 指引。{}", "Could not save the RU guide. {}").format(exc))
        finally:
            if job is self._export:
                self._cancel_export()

    def _add(self, row):
        self.add(row)
        self.rows.append(row)

    def _section(self, title, icon, keys, subtitle):
        group = Adw.ExpanderRow(title=title, subtitle=subtitle, use_markup=False)
        group.add_prefix(Gtk.Image(icon_name=icon))
        for k in keys:
            if k in self.values:
                group.add_row(_row(k, self.values[k]))
        self._add(group)
        return group

    def set_monitor_only(self, enabled):
        self.monitor = enabled
        self.edit.set_sensitive(not enabled)
        if self.dialog and enabled:
            self.dialog.force_close()
            self.dialog = None

    def load(self, data):
        snapshot = data.get("fw_ifr", {})
        if self.dialog and any(
            data.get(k) != self.data.get(k) for k in ("fw_ifr", "fw_memory", "fw_info")
        ):
            self.dialog.force_close()
            self.dialog = None
        self.data = data
        self.draft = {}
        self.values = snapshot.get("values", {})
        was_open = {row.get_title() for row in self.rows if row.get_expanded()}
        for row in self.rows:
            self.remove(row)
        self.rows.clear()
        matched = snapshot.get("status") == "matched"
        self.edit.set_visible(matched)
        self.export.set_visible(matched)
        self._draft_valid = matched
        if matched:
            try:
                self.draft = load_draft(data)
            except (ValueError, OSError, RecursionError):
                self._draft_valid = False
        if self._export and (not self._draft_valid or not self._export.matches(data, self.draft)):
            self._cancel_export()
            self.notify(
                tr(
                    "固件设置或草稿已变化，已取消导出。",
                    "Export canceled because the firmware settings or draft changed.",
                )
            )
        self.export.set_sensitive(self._draft_valid and not self._export)
        self.export.set_tooltip_text(
            tr("导出当前设置、可选值和草稿改动", "Export current settings, options and draft changes")
            if self.draft
            else tr("导出当前设置和可选值", "Export current settings and options")
        )
        if not matched:
            self.set_visible(
                bool(data.get("fw_info"))
                and not any(data.get(key) is not None for key in firmware.MEMORY_NAMES)
            )
            self.set_tooltip_text(None)
            self.set_description(
                mem.read_message(
                    snapshot.get(
                        "message",
                        tr("尚未读取 BIOS 内存设置。", "BIOS memory settings have not been read yet."),
                    )
                )
            )
            return
        self.set_visible(True)
        description = tr(
            "当前内存配置只读。草稿仅用于导出 RU 指引，需在 RU.EFI 中手动修改设置。",
            "Memory settings are read-only. Export a guide from your draft and make changes manually in RU.EFI.",
        )
        if difference := mem.rate_difference(self.values, data["fw_memory"]):
            description += "\n" + difference
        self.set_description(description)
        self.set_tooltip_text("SaSetup · " + data["fw_info"]["product"])

        v = self.values

        def summary(keys):
            return "   ·   ".join(mem.describe(k, v[k]) for k in keys if k in v)

        clock = self._section(
            tr("频率与控制器", "Frequency and controller"),
            "power-profile-performance-symbolic",
            ("profile", "ref", "rate", "ratio", "gear", "sagv", "voltage"),
            summary(("profile", "ref", "gear" if "gear" in v else "sagv")),
        )
        for i, point in enumerate(snapshot["points"], 1):
            row = Adw.ActionRow(
                title=tr("性能点 {}", "Performance point {}").format(i),
                subtitle="   ·   ".join(mem.describe(k, point[k]) for k in ("rate", "gear")),
            )
            if v["sagv"] == i:
                row.add_suffix(Gtk.Label(label=tr("固定", "Fixed"), css_classes=["accent"]))
            clock.add_row(row)
        if v["profile"] != 1:
            timing = tr("由 BIOS 设置", "Set by the BIOS")
        elif any(v[k] for k in mem.PRIMARY):
            timing = summary(mem.PRIMARY)
        else:
            timing = tr("自动", "Auto")
        self._section(tr("主时序", "Primary timings"), "alarm-symbolic", mem.PRIMARY, timing)
        self._section(
            tr("其他时序与选项", "Other timings and options"),
            "preferences-system-symbolic",
            (*mem.SECONDARY, "dynamic", "realtime", "fast_boot", "warm_test", "safe_mode"),
            tr(
                "刷新间隔、读写延迟和启动选项",
                "Refresh interval, read and write delays, and boot options",
            ),
        )
        if not self._draft_valid:
            self.set_description(
                self.get_description()
                + tr(
                    " 草稿与当前设置不匹配或无法读取。",
                    " The draft does not match these settings or could not be read.",
                )
            )
        if self.draft:
            diff = self._section(
                tr("本地草稿", "Local draft"),
                "document-edit-symbolic",
                (),
                tr("{} 项改动", "{} change" if len(self.draft) == 1 else "{} changes").format(
                    len(self.draft)
                ),
            )
            for k, target in self.draft.items():
                diff.add_row(_row(k, self.values[k], target))
            actions = Adw.ActionRow(title=tr("草稿内容", "Draft details"))
            copy = Gtk.Button(label=tr("复制清单", "Copy list"), valign=Gtk.Align.CENTER)
            copy.connect("clicked", self._copy)
            actions.add_suffix(copy)
            diff.add_row(actions)
        for row in self.rows:
            row.set_expanded(row.get_title() in was_open)

    def _copy(self, *_):
        info = self.data["fw_info"]
        lines = [
            tr("{} · BIOS {} · 内存草稿", "{} · BIOS {} · Memory draft").format(
                info["product"], info["bios"]
            )
        ]
        for k, v in self.draft.items():
            lines.append(
                f"{mem.FIELDS[k].title}    {mem.describe(k, self.values[k])} → {mem.describe(k, v)}"
            )
        self.get_clipboard().set("\n".join(lines))
        self.notify(tr("已复制内存草稿。", "Memory draft copied."))

    def _edit(self, *_):
        if not self.get_root() or self.monitor or self.dialog or not self.values:
            return

        def commit(changes):
            if self.monitor or self.dialog is not editor:
                raise ValueError(tr("请重新打开草稿。", "Reopen the draft."))
            save_draft(self.data, changes)
            self.load(self.data)
            self.notify(
                tr("内存草稿已保存在本机。", "Memory draft saved locally.")
                if changes
                else tr("已清除本地内存草稿。", "Memory draft cleared.")
            )

        def closed(*_):
            if self.dialog is editor:
                self.dialog = None

        self.dialog = editor = Draft(self.data, self.draft, commit)
        editor.connect("closed", closed)
        editor.present(self.get_root())
