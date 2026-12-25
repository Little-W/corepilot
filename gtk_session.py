"""Bind editable hardware state and profile policy to a CorePilot service connection."""

import json
import math
import time
from copy import deepcopy
from pathlib import Path

import automation
import profiles
from gtk_modes import check_limits
from i18n import is_english, profile_name, tr

DURATIONS = (0, 300, 900, 1800)
DEFAULTS = {
    "性能优先": {"turbo": True, "epp": "performance"},
    "日常均衡": {"turbo": True, "epp": "balance_performance"},
    "安静节能": {"turbo": False, "epp": "balance_power"},
    "电池续航": {"turbo": False, "epp": "power"},
}


class Session:
    scroll = quick = None

    def init_session(self, filename):
        self.filename = Path(filename)
        self.config = {}
        self.save_error = ""
        try:
            self.config = profiles.checked_config(json.loads(self.filename.read_text(encoding="utf8")))
        except FileNotFoundError:
            pass
        except (OSError, ValueError) as e:
            self.save_error = tr(
                "无法读取配置，已保留原文件。",
                "Could not read settings. The original file is unchanged. ",
            ) + str(e)
        self.safe_start = self.config.get("unclean") and self.config.get("safe", True)
        if self.safe_start:
            self.config.update(auto_paused=True, sync_policy=True)
        self.fresh_profiles = "profiles" not in self.config
        self.saved = self.config.setdefault("profiles", deepcopy(DEFAULTS))
        self.records = self.config.setdefault("records", [])
        self.last_policy = automation.compile_policy(self.config, self.saved)
        self.inflight = None
        self.power_owner = {}
        self.service = {}
        self.settings = {}
        self.applied = {}
        self.startup = {}
        self.undo = {}
        self.previous = {}
        self.memory = []
        self.revision = None
        self.last_switch = 0
        self.working = self.pending = self.recovery_only = self.closing = False
        self.temporary_fans = False
        self.fan_duration = 0
        self.quick_editing = False
        self.preserve_hw = self.preserve_fw = False
        self.deadline = 0
        self.hold_at = 0
        self.scheduled = None
        self.previous_mode = "balanced"
        self.previous_fans = {}
        self.capture_requested = False
        self.requested = ""
        self.bridge = None

    def committed_settings(self):
        settings = self.applied
        if self.pending:
            settings = settings | self.previous
            if "offsets" in self.previous:
                settings["offsets"] = self.applied.get("offsets", {}) | self.previous["offsets"]
        return settings

    def matches_profile(self, name, *, explicit=False):
        if not self.saved.get(name) or not self.applied or not self.bridge or not self.bridge.ready:
            return False
        settings = self.committed_settings()
        desired = self.saved[name]
        try:
            if profiles.mode_diff(settings, desired):
                return False
            if explicit:
                return True
            reference = self.config.get("profile_reference", {})
            if self.config.get("selected_profile") == name:
                reference = self.config.get("selected_context", reference)
            return profiles.matches_context(settings, desired, reference)
        except (KeyError, ValueError):
            return False

    @property
    def selected_profile(self):
        remembered = self.config.get("selected_profile")
        if not self.settings or not self.bridge or not self.bridge.ready:
            return ""
        if self.service.get("program_active"):
            active = self.service.get("active")
            if self.matches_profile(active, explicit=True):
                return active
        if self.matches_profile(remembered):
            return remembered
        return next((name for name in self.saved if self.matches_profile(name)), "")

    @property
    def profile_title(self):
        return self.selection_title(self.selected_profile)

    def selection_title(self, name):
        if not self.bridge or not self.bridge.ready or not self.settings:
            return tr("正在读取方案…", "Reading profiles…")
        return profile_name(name, self.saved) or tr("自定义", "Custom")

    def remember_profile(self, name):
        if self.matches_profile(name, explicit=True):
            self.config["selected_profile"] = name
            self.config["selected_context"] = profiles.snapshot(self.committed_settings())
            self.save()

    @property
    def profile_applied(self):
        return (not self.pending or self.temporary_fans) and bool(self.selected_profile)

    @property
    def can_capture(self):
        return bool(
            not self.closing
            and self.bridge
            and self.bridge.ready
            and self.settings
            and not self.working
            and not self.gpu.busy()
            and (not self.pending or (self.temporary_fans and not self.recovery_only))
            and any(
                k in self.settings and k not in self.settings.get("locked", ()) for k in profiles.FIELDS
            )
        )

    def capture_profile(self):
        if not self.can_capture or self.win.get_visible_dialog():
            return
        self.win.present()
        if self.temporary_fans:
            self.modes.capture_settings(self.committed_settings(), temporary_fans=True)
            return
        self.preserve_hw = self.preserve_fw = True
        self.capture_requested = True
        self.read()
        if not self.working:
            self.capture_requested = False

    def save(self):
        if self.save_error:
            return
        try:
            profiles.store(self.filename, self.config)
            return True
        except (OSError, ValueError) as exc:
            self.notify((f"Could not save settings. {exc}" if is_english() else f"保存设置失败，{exc}"))

    def changed(self, *, require_save=False):
        if self.closing:
            return False
        if require_save and self.save_error:
            self.notify(self.save_error)
            return False
        policy = automation.compile_policy(self.config, self.saved)
        policy_changed = policy != self.last_policy
        if policy_changed:
            self.config["sync_policy"] = True
        saved = self.save()
        if require_save and not saved:
            return False
        if policy_changed:
            self.last_policy = deepcopy(policy)
        self.publish()
        self.sync()
        return True

    def publish(self):
        if self.closing:
            return
        if not (
            self.config.get("sync_policy")
            and self.bridge
            and self.bridge.ready
            and self.inflight is None
        ):
            return
        self.inflight = deepcopy(self.last_policy)
        if not self.bridge.send(
            "configure", policy=self.inflight if self.inflight["enabled"] else automation.IDLE
        ):
            self.inflight = None

    @property
    def available(self):
        return bool(
            not self.closing
            and self.bridge
            and self.bridge.ready
            and self.settings
            and self.power_owner.get("active")
            and not (
                self.config.get("monitor")
                or self.pending
                or self.working
                or self.bench.running
                or self.gpu.busy()
            )
        )

    def cpu_changes(self):
        return self.controls.changes() | self.dell.changes()

    def quick_block(self):
        if self.closing or not self.bridge or not self.bridge.ready:
            return tr("正在连接硬件服务…", "Connecting to the hardware service…")
        if not self.power_owner.get("active"):
            return tr("请先在主窗口接管电源管理。", "Enable power management in the main window first.")
        if self.config.get("monitor"):
            return tr("仅监测模式已开启", "Monitor only is on")
        if self.working or not self.settings:
            return tr("正在核对设置…", "Checking settings…")
        if self.pending and (not self.temporary_fans or self.recovery_only):
            return tr("请先处理当前设置。", "Finish reviewing your current settings first.")
        if self.bench.running or self.gpu.busy() or self.win.get_visible_dialog():
            return tr("请等待当前操作结束。", "Wait for the current operation to finish.")
        if self.edited():
            return tr(
                "请先处理主窗口中尚未应用的修改。",
                "Apply or discard your changes in the main window first.",
            )
        return ""

    def adjust_fans(self, values, seconds):
        if self.quick_block():
            return
        fans = {"dell_fan_cpu", "dell_fan_gpu"}
        if (
            not values
            or values.keys() - fans
            or type(seconds) is not int
            or seconds not in DURATIONS
            or any(type(n) is not int or not 0 <= n <= 255 for n in values.values())
        ):
            raise ValueError(tr("请检查风扇和临时调节时长。", "Check the fan settings and duration."))
        patch = profiles.diff(self.settings, values)
        if not patch and self.temporary_fans and seconds != self.fan_duration:
            # Renew only a fan already covered by the current override.
            for key in self.previous:
                if key in fans and key in self.settings and key not in self.settings.get("locked", ()):
                    patch[key] = self.settings[key]
                    break
            if not patch:
                raise ValueError(
                    tr("当前风扇不可调节，请先恢复原值。", "Restore the previous fan settings first.")
                )
        if not patch:
            return
        if patch.keys() & set(self.settings.get("locked", [])):
            raise ValueError(tr("当前风扇已锁定。", "Fan controls are locked."))
        check_limits(patch, self.settings)
        self.request(
            "fan_override",
            patch=patch,
            expected=profiles.expected(self.settings, patch),
            seconds=seconds,
        )

    def edited(self):
        try:
            return bool(self.cpu_changes() or self.firmware.changes() or self.gpu.has_edits())
        except (KeyError, ValueError):
            return True

    def maintain(self, now):
        if self.closing:
            return
        if not self.bridge.ready:
            return
        hold = (
            self.bench.running
            or self.gpu.busy()
            or self.edited()
            or self.quick_editing
            or self.win.get_visible_dialog() is not None
            or self.working
            or (self.pending and (not self.temporary_fans or self.recovery_only))
        )
        if (hold and now >= self.hold_at) or (not hold and self.hold_at):
            self.bridge.send("hold", value=hold)
            self.hold_at = now + 6 if hold else 0
        if not hold and self.revision is not None and self.service.get("revision") != self.revision:
            self.read()

    def request(self, op, **kwargs):
        if self.closing:
            return
        self.working = self.bridge.send(op, **kwargs)
        if not self.working:
            self.notify(tr("请等待硬件服务连接。", "Waiting for the hardware service."))
        self.sync()

    def read(self):
        if self.closing:
            return
        if not self.working and not self.pending:
            self.request("read")

    def reload(self):
        if self.closing:
            return
        if self.pending or self.working or self.gpu.busy():
            return

        def refresh():
            if self.closing:
                return
            self.gpu.reload()
            self.read()

        if self.edited():
            self.shell.confirm(
                tr("重新读取硬件设置", "Reload hardware settings"),
                tr(
                    "尚未应用的编辑将被当前硬件读数替换。",
                    "This replaces your edits with the current hardware settings.",
                ),
                tr("重新读取", "Reload"),
                refresh,
            )
        else:
            refresh()

    def load(self, data, op):
        preserve_hw = self.preserve_hw or op in ("firmware", "initialize_rgb")
        preserve_fw = self.preserve_fw or op in ("apply", "revert", "keep", "timeout", "initialize_rgb")
        old = self.settings
        self.applied = deepcopy(data)
        self.settings = deepcopy(data)
        if "fw_options" not in data:
            self.settings.update({k: v for k, v in old.items() if k.startswith("fw_")})
        if preserve_hw:
            try:
                preserve_hw = bool(self.cpu_changes())
            except ValueError:
                pass
        if preserve_fw:
            try:
                preserve_fw = bool(self.firmware.changes())
            except ValueError:
                pass
        if preserve_hw:
            for key in set(old).intersection(profiles.FIELDS):
                if key not in ("dell_rgb", "lact_profile", "gpu_temp_target", "gpu_dynamic_boost"):
                    self.settings[key] = old[key]
        else:
            self.controls.load(self.settings)
            self.dell.load(self.settings)
        if preserve_fw:
            self.settings.update({k: v for k, v in old.items() if k.startswith("fw_")})
        else:
            self.firmware.load(self.settings)
        self.preserve_hw = self.preserve_fw = False
        if self.fresh_profiles:
            self.fresh_profiles = False
            required = {"dell_profile", "dell_fan_cpu", "dell_fan_gpu"}
            if required <= profiles.snapshot(self.settings).keys():
                choices = self.settings.get("dell_profile_choices", [])
                cooling = {
                    "性能优先": "performance",
                    "日常均衡": "balanced",
                    "安静节能": "balanced",
                    "电池续航": "balanced",
                }
                for name, mode in cooling.items():
                    if mode in choices and self.saved.get(name) == DEFAULTS[name]:
                        boost = 100 if mode == "performance" else 0
                        self.saved[name].update(
                            dell_profile=mode, dell_fan_cpu=boost, dell_fan_gpu=boost
                        )
                self.save()
        self.modes.load(self.settings)
        if op == "read":
            if "profile_reference" not in self.config and (reference := profiles.snapshot(data)):
                self.config["profile_reference"] = reference
                self.save()
            active = self.service.get("active")
            if (
                (self.revision is not None or self.service.get("enabled"))
                and self.revision != self.service.get("revision")
                and not self.service.get("program_active")
            ):
                self.remember_profile(active)
        if not self.startup:
            self.startup = profiles.snapshot(self.settings)
        self.revision = self.service.get("revision")

    def gpu_profiles(self, state):
        if self.closing:
            return
        if "lact_profile" not in self.settings or self.pending or self.working:
            return
        active = state.get("current_profile")
        self.settings.update(
            lact_profiles=list(state["profiles"]),
            lact_current=active,
            lact_profile="auto"
            if state["auto_switch"]
            else "default"
            if active is None
            else "name:" + active,
        )
        values = {k: v for k, v in self.settings.items() if k.startswith("lact_")}
        self.modes.settings.update(values)
        self.applied.update(values)

    def lost(self, reason):
        if self.closing:
            return
        self.scheduled = self.inflight = None
        self.capture_requested = False
        self.revision = None
        self.power_owner = {}
        self.working = self.pending = self.recovery_only = False
        self.temporary_fans = False
        self.fan_duration = 0
        self.hold_at = 0
        self.service = {"issue": reason}
        self.sync()

    def receive(self, msg):
        if self.closing:
            return
        op = msg.get("op")
        if op == "profile_changed" and msg.get("service", {}).get("revision", 0) <= self.last_switch:
            return
        previous_service, previous_owner = self.service, self.power_owner
        if "service" in msg:
            self.service = msg["service"]
        owner = msg.get("power_owner", self.service.get("power_owner"))
        if owner is not None:
            self.power_owner = owner
        error = msg.get("error")
        if op == "inventory":
            if error:
                self.notify(error)
            return
        if op == "hello":
            self.memory = msg.get("memory", [])
            self.last_switch = self.service.get("revision", 0)
            if msg.get("profile_events"):
                self.bridge.send("watch_profiles")
            if self.settings:
                self.preserve_fw = self.preserve_hw = True
            self.bridge.send("take_power")
            self.publish()
            self.read()
            return
        if op == "watch_profiles":
            if error:
                self.notify(error)
            return
        if op == "profile_changed":
            self.last_switch = self.service["revision"]
            name = self.service.get("active")
            if name and not error and self.config.get("notifications", True):
                title = profile_name(name, self.saved)
                reason = self.service.get("reason")
                text = tr(f"已自动切换至「{title}」", f"Switched automatically to {title}")
                if reason and reason != title:
                    text += " · " + reason
                self.notify(text, automatic=True)
            elif not name and not error and self.config.get("notifications", True):
                self.notify(
                    tr(
                        "已恢复程序启动前的设置。", "Restored the settings from before the app started."
                    ),
                    automatic=True,
                )
            self.sync()
            return
        if op == "configure":
            sent, self.inflight = self.inflight, None
            if sent is not None and sent != self.last_policy:
                self.publish()
                return
            if sent is not None and not error:
                self.config.pop("sync_policy", None)
                self.save()
        if op in ("sample", "hold", "configure", "status", "take_power") or "sample" in msg:
            if error:
                if op == "take_power":
                    self.power_owner = {"active": False, "message": error}
                self.notify(error)
            if "sample" in msg:
                self.display(msg["sample"])
                if (
                    op == "sample"
                    and not error
                    and self.scroll
                    and self.scroll.tick
                    and not (self.pending or self.working)
                    and previous_service == self.service
                    and previous_owner == self.power_owner
                    and not (self.quick and self.quick.get_visible())
                ):
                    # The periodic window timer refreshes unchanged controls separately.
                    return
            self.sync()
            return
        self.working = False
        if "settings" in msg:
            self.load(msg["settings"], op)
        if error:
            self.scheduled = None
            self.capture_requested = False
            if msg.get("pending"):
                self.pending = True
                self.temporary_fans = bool(msg.get("fan_override"))
                self.recovery_only = not self.temporary_fans or bool(msg.get("recovery_only"))
                if self.temporary_fans:
                    if msg.get("unlimited"):
                        self.fan_duration = 0
                    self.deadline = time.monotonic() + msg["seconds"]
            elif op in ("keep", "revert", "timeout", "fan_override", "activate_profile"):
                self.pending = self.temporary_fans = False
                self.recovery_only = False
                if "settings" not in msg:
                    self.read()
            self.notify(error)
        elif msg.get("refresh"):
            self.preserve_hw = op in ("initialize_rgb", "firmware")
            self.preserve_fw = op == "initialize_rgb"
            self.read()
            self.notify(
                self.service.get("issue") or tr("已写入，正在刷新设置。", "Settings saved. Refreshing…")
            )
        elif op in ("apply", "fan_override"):
            self.temporary_fans = op == "fan_override"
            self.pending = True
            self.recovery_only = False
            self.previous = msg["previous"]
            if self.temporary_fans:
                self.fan_duration = msg["seconds"]
            self.deadline = time.monotonic() + msg["seconds"]
        elif msg.get("kept"):
            self.pending = self.temporary_fans = False
            self.remember_profile(self.service.get("active", ""))
            self.undo = msg["previous"] if op == "activate_profile" else self.previous
            self.revision = self.service.get("revision")
            if op != "activate_profile":
                self.notify(tr("已保留设置。", "Settings kept."))
        elif op in ("timeout", "revert") or msg.get("restored"):
            self.pending = self.temporary_fans = False
            self.recovery_only = False
            if not msg.get("switching_profile"):
                self.notify(tr("已恢复调整前的参数。", "Previous settings restored."))
        elif op == "read":
            if self.capture_requested:
                self.capture_requested = False
                self.modes.capture_settings(msg["settings"])
            elif self.scheduled:
                name, patch = self.scheduled
                self.scheduled = None
                self.submit(patch, name)
            elif self.requested:
                command, self.requested = self.requested, ""
                self.command(command)
        elif op in ("firmware", "initialize_rgb"):
            self.notify(
                tr("已更新固件设置。", "Firmware settings updated.")
                if op == "firmware"
                else tr("已初始化键盘灯效。", "Keyboard lighting set up.")
            )
        if not self.temporary_fans:
            self.fan_duration = 0
        self.sync()

    def schedule(self, patch, name=""):
        if self.closing:
            return
        if not name:
            self.win.present()
        if not self.available:
            self.notify(
                tr(
                    "请检查电源管理状态和仅监测设置，并等待当前操作结束。",
                    "Check power management and Monitor only, then wait for the current operation to finish.",
                )
            )
            return
        if self.edited():
            self.notify(
                tr(
                    "请先应用当前修改，或重新读取硬件设置。",
                    "Apply your changes or reload the hardware settings first.",
                )
            )
            return
        self.scheduled = (name, deepcopy(patch))
        self.read()

    def restore(self):
        self.schedule(self.startup)

    def undo_change(self):
        self.schedule(self.undo)

    def profile(self, name):
        if name in self.saved:
            self.schedule(self.saved[name], name)
        else:
            self.notify(tr("找不到此性能方案。", "Profile not found."))

    def game(self):
        current = self.settings.get("dell_profile")
        if not current:
            self.notify(tr("此设备未提供 G 模式。", "G mode is unavailable on this device."))
            return
        if current != "performance":
            self.previous_mode = current
            self.previous_fans = {
                k: self.settings[k] for k in profiles.FAN_BOOSTS if k in self.settings
            }
            self.schedule({"dell_profile": "performance"} | dict.fromkeys(self.previous_fans, 100))
        else:
            self.schedule(
                {"dell_profile": self.previous_mode}
                | {k: self.previous_fans.get(k, 0) for k in profiles.FAN_BOOSTS if k in self.settings}
            )

    def apply(self):
        try:
            self.submit(self.cpu_changes())
        except ValueError as exc:
            self.notify(str(exc))

    def submit(self, desired, name=""):
        if not self.available:
            return
        if name and (self.saved.get(name) != desired or self.edited()):
            self.notify(
                tr("方案或设置已有变化，请重新选择。", "Settings changed. Select the profile again.")
            )
            return
        try:
            patch = (
                profiles.mode_diff(self.settings, desired)
                if name
                else profiles.diff(self.settings, desired)
            )
            if not patch:
                if name and self.saved.get(name) == desired:
                    self.remember_profile(name)
                    self.sync()
                self.notify(tr("当前参数已符合所选设置。", "These settings are already active."))
                return
            if patch.keys() & set(self.settings.get("locked", [])):
                raise ValueError(
                    tr("方案中含有已锁定的参数。", "This profile contains locked settings.")
                )
            check_limits(patch, self.settings)
            before = profiles.expected(self.settings, patch)
            controls = profiles.mode_patch(self.settings, desired, patch)
            original = profiles.expected(self.settings, controls)
            if name:
                self.request("activate_profile", patch=controls, expected=original, name=name)
                return
            lines = [
                f"{profiles.NAMES[k]}　{profiles.describe(k, before[k])} → {profiles.describe(k, v)}"
                for k, v in profiles.visible_settings(patch).items()
            ]
        except (ValueError, KeyError) as e:
            self.notify(str(e))
            return
        lines.append(
            tr(
                "\n请先保存工作。频率或电压不稳定可能中断任务。应用后需在 25 秒内确认，否则会自动恢复。",
                "\nSave your work first. Unstable speeds or voltages can interrupt running tasks. Confirm within 25 seconds to keep the changes.",
            )
        )
        if {"mmio_pl1", "mmio_pl2"} & patch.keys():
            lines.append(
                tr(
                    "内核可能会屏蔽封装功率通知中断，恢复功率值无法恢复该中断。",
                    "The kernel may disable power notifications. Restoring the power limits will not restore those notifications.",
                )
            )

        def send():
            if self.available:
                self.request("apply", patch=controls, expected=original, name="")

        self.shell.confirm(
            tr("应用硬件设置", "Apply hardware settings"),
            "\n".join(lines),
            tr("临时应用", "Try changes"),
            send,
        )

    def finish(self, keep):
        if self.closing:
            return
        if not self.pending or self.working:
            return
        if keep and (self.temporary_fans or self.recovery_only or time.monotonic() >= self.deadline):
            return
        self.request("keep" if keep else "revert")

    def write_fw(self, patch):
        if not self.available:
            return
        if self.cpu_changes():
            self.notify(
                tr(
                    "请先应用已编辑的处理器、风扇或键盘设置。",
                    "Apply your processor, fan or keyboard changes first.",
                )
            )
            return
        if not patch.keys() <= self.settings.keys():
            self.notify(tr("请重新读取固件设置。", "Reload the firmware settings."))
            return
        self.request(
            "firmware", confirmed=True, patch=patch, expected=profiles.expected(self.settings, patch)
        )

    def rgb(self, rgb):
        if not self.available:
            return
        if self.cpu_changes():
            self.notify(
                tr("请先应用处理器或散热设置。", "Apply your processor or cooling changes first.")
            )
            return
        self.request("initialize_rgb", confirmed=True, rgb=rgb)

    def status_text(self):
        if self.pending:
            if self.recovery_only:
                return tr(
                    "待恢复的参数仍有部分未写入，请重试恢复。",
                    "Some settings still need to be restored. Try again.",
                )
            if self.temporary_fans:
                if not self.fan_duration:
                    return tr(
                        "风扇调节不限时，切换方案或退出时恢复",
                        "Fan settings stay active until you restore them, switch profiles or quit",
                    )
                left = max(0, math.ceil(self.deadline - time.monotonic()))
                return (
                    f"Fan settings revert in {left // 60}:{left % 60:02d}"
                    if is_english()
                    else f"风扇临时调节中，{left // 60}:{left % 60:02d} 后恢复"
                )
            return (
                f"Changes revert in {max(0, math.ceil(self.deadline - time.monotonic()))} seconds"
                if is_english()
                else f"设置试用中，{max(0, math.ceil(self.deadline - time.monotonic()))} 秒后自动恢复"
            )
        if self.working:
            return tr("正在读取或核对硬件参数…", "Checking hardware settings…")
        if self.config.get("monitor"):
            return tr("仅监测模式", "Monitor only")
        if not self.power_owner.get("active"):
            return self.power_owner.get("message") or tr(
                "等待电源服务接管", "Waiting for power management"
            )
        alerts = self.settings.get("warnings", []) + self.settings.get("dell_warnings", [])
        return (
            self.service.get("issue")
            or " · ".join(alerts)
            or (self.profile_title if self.service.get("active") else "")
            or tr("硬件控制已连接", "Hardware connected")
        )
