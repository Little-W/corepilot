# SPDX-License-Identifier: GPL-3.0-only
"""使用模拟的 Linux 文件、时钟和进程测试 inventory.py。"""

import json
import os
import subprocess
import unittest
from copy import deepcopy
from pathlib import Path
from unittest.mock import call, patch

import inventory as inv

_SEPARATOR = "------------------------\n"


def record(
    mask="0x03",
    purpose="performance",
    codename="Core A",
    process="7",
    isa="x86-64-v3",
    vendor="GenuineIntel",
    family="6",
    model="151",
):
    return "\n".join((vendor, family, model, mask, purpose, codename, process, isa)) + "\n"


def cpu_info(**changes):
    group = dict(vendor_id="GenuineIntel", family=6, model_id=151, model="Example", cpus=[0, 1])
    return {"arch": "x86_64", "groups": [group | changes]}


class SimulatedInventory(unittest.TestCase):
    def setUp(self):
        self.platform = self.enterContext(patch.object(inv, "platform"))
        self.platform.freedesktop_os_release.return_value = {
            "PRETTY_NAME": "Test Linux 1",
            "NAME": "Test",
        }
        self.platform.system.return_value = "Linux"
        self.platform.release.return_value = "6.8-test"
        self.platform.machine.return_value = "x86_64"
        self.efi = self.enterContext(patch.object(Path, "is_dir", return_value=True))
        self.files = self.enterContext(patch.object(Path, "is_file", return_value=True))
        self.system = self.enterContext(patch.object(inv, "os"))
        self.system.environ = {"XDG_CURRENT_DESKTOP": "KDE:Plasma", "XDG_SESSION_TYPE": "wayland"}
        self.system.sysconf.return_value = 4096
        self.system.getloadavg.return_value = (1.25, 0.5, 0.0)
        self.system.access.return_value = True
        self.system.X_OK = os.X_OK
        self.clock = self.enterContext(patch.object(inv, "time"))
        self.clock.CLOCK_BOOTTIME = 7
        self.clock.clock_gettime.return_value = 7200.99
        self.clock.monotonic.return_value = 100.0
        self.mem = self.enterContext(patch.object(inv, "_MEMINFO")).read_text
        self.mem.return_value = "MemTotal: 1024 kB\nMemAvailable: 256 kB\n"
        self.online = self.enterContext(patch.object(inv, "_CPU_ONLINE")).read_text
        self.online.return_value = "0-1\n"
        self.run = self.enterContext(patch.object(subprocess, "run"))
        self.run.return_value.stdout = ""
        self.enterContext(patch.object(inv, "system_details", return_value={}))
        self.cpu = self.enterContext(patch.object(inv, "cpu_inventory")).read
        self.cpu.side_effect = cpu_info
        self.board = self.enterContext(patch.object(inv, "board_inventory")).read
        self.board.return_value = {"board": {"name": "Example board"}}
        self.graphics = self.enterContext(patch.object(inv, "GPUInventory")).return_value.read
        self.graphics.return_value = {"example": {}}


class LibcpuidTests(SimulatedInventory):
    def test_hybrid_groups_match_affinity_instead_of_record_order(self):
        cpu = cpu_info(online=[0, 1], cpus=[0, 1, 4])
        first = cpu["groups"][0]
        second = first | {"online": [2, 3], "cpus": [2, 3]}
        cpu["groups"].append(second)
        self.run.return_value.stdout = record("0x0C", "efficiency", "Core B") + _SEPARATOR + record()
        inv.enrich(cpu)
        self.assertEqual((first["purpose"], first["codename"]), ("performance", "Core A"))
        self.assertEqual((second["purpose"], second["codename"]), ("efficiency", "Core B"))
        self.assertEqual((second["process"], second["isa"]), ("7", "x86-64-v3"))
        self.assertEqual(first["cpus"], [0, 1, 4])
        self.run.assert_called_once()
        args, kwargs = self.run.call_args
        self.assertIn("--affi-mask", args[0])
        self.assertEqual(kwargs["env"]["LC_ALL"], "C")
        self.assertEqual(kwargs["stdin"], subprocess.DEVNULL)
        self.assertGreater(kwargs["timeout"], 0)
        self.assertTrue(kwargs["check"])

    def test_wide_mask_and_noncontiguous_ids(self):
        cpu = cpu_info(cpus=[0, 71, 127])
        self.run.return_value.stdout = record(hex((1 << 127) | (1 << 71) | 1))
        inv.enrich(cpu)
        self.assertEqual(cpu["groups"][0]["codename"], "Core A")

    def test_identity_conflicts_invalid_masks_and_incomplete_coverage(self):
        for output in (
            "",
            "truncated\n",
            record(mask="0x1"),
            record(mask="0x0"),
            record(vendor="AuthenticAMD"),
            record(model="152"),
            record(family="25"),
            record(mask="03"),
            record(mask="0xZZ"),
            record(mask="0x" + "f" * 4097),
            record(model="0x97"),
            record(family="-1"),
            record() + "unexpected\n",
            record() + _SEPARATOR + record("0xff", "efficiency", "Core B"),
        ):
            with self.subTest(output=output[:64]):
                self.run.return_value.stdout = output
                cpu = cpu_info()
                inv.enrich(cpu)
                self.assertEqual(cpu, cpu_info())

    def test_invalid_cpu_numbers_and_missing_identity(self):
        self.run.return_value.stdout = record()
        for cpu in (
            cpu_info(cpus=[]),
            cpu_info(cpus=[-1]),
            cpu_info(cpus=[16384]),
            cpu_info(model_id=None),
        ):
            before = deepcopy(cpu)
            inv.enrich(cpu)
            self.assertEqual(cpu, before)

    def test_bad_record_does_not_hide_valid_neighbors(self):
        text = record() + _SEPARATOR + "invalid\n" + _SEPARATOR + record(mask="0x30", model="154")
        self.assertEqual(
            [(model, mask) for _, _, model, mask, _ in inv._records(text)], [(151, 3), (154, 48)]
        )

    def test_missing_attributes_do_not_replace_existing_data(self):
        self.run.return_value.stdout = record(
            purpose="Generic", codename="Unknown CPU", process="N/A", isa="unidentified"
        )
        cpu = cpu_info(codename="Known", process="14")
        inv.enrich(cpu)
        self.assertEqual(cpu, cpu_info(codename="Known", process="14"))
        self.run.return_value.stdout = record(purpose="", codename="X" * 129)
        inv.enrich(cpu)
        self.assertEqual(cpu["groups"][0]["codename"], "Known")
        self.assertEqual(cpu["groups"][0]["isa"], "x86-64-v3")

    def test_empty_last_column_preserves_other_columns(self):
        for text in (record(isa=""), record(isa="") + _SEPARATOR + record("0xc")):
            with self.subTest(text=text):
                self.run.return_value.stdout = text
                cpu = cpu_info()
                inv.enrich(cpu)
                self.assertEqual(
                    cpu["groups"][0],
                    cpu_info(purpose="performance", codename="Core A", process="7")["groups"][0],
                )

    def test_non_x86_skips_tool(self):
        cpu = cpu_info() | {"arch": "aarch64"}
        inv.enrich(cpu)
        self.run.assert_not_called()
        self.assertNotIn("codename", cpu["groups"][0])

    def test_optional_command_errors_preserve_basic_data(self):
        for error in (
            subprocess.TimeoutExpired("cpuid_tool", 3),
            subprocess.CalledProcessError(1, "cpuid_tool"),
            FileNotFoundError(),
            PermissionError(),
            OSError(),
            ValueError(),
        ):
            with self.subTest(error=error):
                self.run.side_effect = error
                cpu = cpu_info()
                inv.enrich(cpu)
                self.assertEqual(cpu, cpu_info())

    def test_known_model_fallback_without_executable_or_successful_process(self):
        for mode in ("missing", "not_executable", "timeout", "failed"):
            with self.subTest(mode=mode):
                self.run.reset_mock()
                self.files.return_value = mode != "missing"
                self.system.access.return_value = mode != "not_executable"
                self.run.side_effect = (
                    subprocess.TimeoutExpired("cpuid_tool", 3)
                    if mode == "timeout"
                    else PermissionError()
                )
                cpu = cpu_info(model_id=141, model="11th Gen Intel(R) Core(TM) i7-11800H @ 2.30GHz")
                inv.enrich(cpu)
                group = cpu["groups"][0]
                self.assertEqual(group["package_type"], "FCBGA1787")
                self.assertEqual((group["codename"], group["process"]), ("Tiger Lake-H", "10SF"))
                if mode in ("missing", "not_executable"):
                    self.run.assert_not_called()
                else:
                    self.run.assert_called_once()

    def test_inaccessible_tool_path_allows_next_candidate(self):
        candidates = (Path("/mock/restricted/cpuid_tool"), Path("/mock/bin/cpuid_tool"))
        self.files.side_effect = [PermissionError(), True]
        self.run.return_value.stdout = record()
        with patch.object(inv, "_TOOLS", candidates):
            cpu = inv.Inventory().sample([], False)["cpu"]
        self.run.assert_called_once()
        self.assertEqual(self.run.call_args.args[0][0], str(candidates[1]))
        self.assertEqual(cpu["groups"][0]["codename"], "Core A")

    def test_local_fallback_requires_exact_model_and_preserves_tool_fields(self):
        self.run.return_value.stdout = record(model="141", codename="Reported", process="10")
        cpu = cpu_info(model_id=141, model="Intel i7-11800H")
        inv.enrich(cpu)
        self.assertEqual(
            (cpu["groups"][0]["codename"], cpu["groups"][0]["process"]), ("Reported", "10")
        )
        self.run.return_value.stdout = ""
        for changes in (
            dict(model="i7-11800HX"),
            dict(model="i7-11800H", vendor_id="AuthenticAMD"),
            dict(model="i7-11800H", family=7),
            dict(model="i7-11800H", model_id=142),
        ):
            original = cpu_info(**(dict(model_id=141) | changes))
            cpu = deepcopy(original)
            inv.enrich(cpu)
            self.assertEqual(cpu, original)


class SystemTests(SimulatedInventory):
    def test_system_identity_and_desktop(self):
        self.assertEqual(
            inv.system_info(),
            dict(
                name="Test Linux 1",
                kernel="Linux 6.8-test",
                machine="x86_64",
                desktop="KDE · Plasma",
                session="wayland",
                boot="UEFI",
                page_size=4096,
            ),
        )
        self.system.sysconf.assert_called_once_with("SC_PAGE_SIZE")
        self.platform.freedesktop_os_release.return_value = {"NAME": "Basic"}
        self.assertEqual(inv.system_info()["name"], "Basic")

    def test_no_desktop_and_unavailable_release(self):
        self.system.environ = {}
        self.efi.return_value = False
        for error in (PermissionError(), ValueError()):
            self.platform.freedesktop_os_release.side_effect = error
            data = inv.system_info()
            for key in ("name", "desktop", "session", "boot"):
                self.assertIsNone(data[key])
            self.assertEqual(data["machine"], "x86_64")

    def test_memory_in_bytes_uptime_and_load(self):
        self.mem.return_value = """MemTotal:  8192 kB
MemAvailable: 3072 kB
MemFree: 512 kB
Buffers: 16 kB
Cached: 900 kB
SReclaimable: 124 kB
Shmem: 42 kB
SwapTotal: 2048 kB
SwapFree: 768 kB
Dirty: 3 kB
Zswap: 32 kB
Zswapped: 67 kB
HugePages_Total: 3
"""
        expected = dict(
            total=8192,
            available=3072,
            used=5120,
            free=512,
            buffers=16,
            cached=900,
            reclaimable=124,
            cache=1024,
            shared=42,
            swap=2048,
            swap_free=768,
            swap_used=1280,
            dirty=3,
            zswap=32,
            zswapped=67,
        )
        self.assertEqual(
            inv.usage(),
            {k: v * 1024 for k, v in expected.items()} | dict(uptime=7200, loadavg=[1.25, 0.5, 0.0]),
        )
        self.clock.clock_gettime.assert_called_once_with(self.clock.CLOCK_BOOTTIME)

    def test_missing_invalid_and_inconsistent_counters(self):
        self.mem.return_value = (
            "MemTotal: 10 kB\nMemAvailable: 11 kB\nCached: 5 kB\nBuffers: 42 MB\n"
            "SwapTotal: 0 kB\nSwapFree: 1 kB\nDirty: -8 kB\nShmem: 1234567890123456789 kB"
        )
        data = inv.usage()
        self.assertEqual(data["cache"], 5120)
        for key in ("used", "swap_used", "dirty", "shared", "buffers"):
            self.assertNotIn(key, data)
        self.mem.return_value = "MemTotal: 10 kB\nMemFree: 4 kB\nSwapTotal: 0 kB\nSwapFree: 0 kB"
        data = inv.usage()
        self.assertNotIn("used", data)
        self.assertEqual(data["swap_used"], 0)

    def test_unavailable_usage_sources_and_invalid_load(self):
        self.mem.side_effect = PermissionError()
        self.clock.clock_gettime.side_effect = OSError()
        self.system.getloadavg.side_effect = OSError()
        self.assertEqual(inv.usage(), {})
        self.clock.clock_gettime.side_effect = AttributeError()
        self.system.getloadavg.side_effect = None
        for value in (-1, float("nan"), float("inf")):
            self.system.getloadavg.return_value = (0, value, 0)
            self.assertEqual(inv.usage(), {})


class SampleTests(SimulatedInventory):
    def test_expiry_refresh_and_live_data(self):
        self.files.return_value = False
        monitor = inv.Inventory()
        first = monitor.sample([], False)
        self.assertEqual(set(first), {"cpu", "system", "board", "graphics", "usage"})
        self.assertEqual(first["board"], {})
        self.board.assert_not_called()
        self.clock.monotonic.return_value = 399.99
        self.clock.clock_gettime.return_value = 7500
        self.mem.return_value = "MemTotal: 100 kB"
        second = monitor.sample([1], True)
        self.assertEqual(second["board"], self.board.return_value)
        self.assertEqual(second["usage"]["uptime"], 7500)
        self.assertEqual(second["usage"]["total"], 102400)
        self.assertNotEqual(first["usage"], second["usage"])
        monitor.sample([], True)
        self.cpu.assert_called_once()
        self.board.assert_called_once()
        self.clock.monotonic.return_value = 400
        monitor.sample([], False)
        self.assertEqual(self.cpu.call_count, 2)
        self.board.assert_called_once()
        monitor.sample([], True)
        self.assertEqual(self.board.call_count, 2)
        self.platform.freedesktop_os_release.assert_called_once()
        self.platform.freedesktop_os_release.return_value = {"NAME": "Updated"}
        latest = monitor.sample([], True, refresh=True)
        self.assertEqual(latest["system"]["name"], "Updated")
        self.assertEqual((self.cpu.call_count, self.board.call_count), (3, 3))
        self.assertEqual(self.graphics.call_args_list, [call([]), call([1])] + [call([])] * 4)
        self.assertEqual(json.loads(json.dumps(latest, allow_nan=False)), latest)

    def test_hotplug_with_same_cpu_count_and_lost_online_file(self):
        monitor = inv.Inventory()
        self.cpu.side_effect = [cpu_info(cpus=ids) for ids in ([0, 1], [0, 2], [0], [0, 2])]
        monitor.sample([], True)
        self.online.return_value = "0,2\n"
        self.assertEqual(monitor.sample([], True)["cpu"], cpu_info(cpus=[0, 2]))
        self.online.side_effect = PermissionError()
        self.assertEqual(monitor.sample([], True)["cpu"], cpu_info(cpus=[0]))
        monitor.sample([], True)
        self.online.side_effect = None
        self.assertEqual(monitor.sample([], True)["cpu"], cpu_info(cpus=[0, 2]))
        self.assertEqual((self.cpu.call_count, self.board.call_count, self.run.call_count), (4, 4, 4))

    def test_tool_permission_error_keeps_cpu_snapshot(self):
        self.files.side_effect = PermissionError("拒绝访问")
        latest = inv.Inventory().sample([], False)
        self.assertEqual(latest["cpu"], cpu_info())
        self.run.assert_not_called()

    def test_independent_failures_and_explicit_retry(self):
        self.cpu.side_effect = [OSError(), cpu_info()]
        self.board.side_effect = [PermissionError(), {"recovered": True}]
        self.graphics.side_effect = [subprocess.TimeoutExpired("mock", 1), {"ready": True}]
        monitor = inv.Inventory()
        first = monitor.sample([], True)
        self.assertEqual([first[k] for k in ("cpu", "board", "graphics")], [{}, {}, {}])
        self.assertEqual(first["usage"]["used"], 768 * 1024)
        self.assertEqual(first["system"]["machine"], "x86_64")
        second = monitor.sample([], True, refresh=True)
        self.assertEqual(second["cpu"], cpu_info())
        self.assertEqual(second["board"], {"recovered": True})
        self.assertEqual(second["graphics"], {"ready": True})


class SystemDetailsTests(unittest.TestCase):
    def test_collects_optional_versions_and_handles_missing_tools(self):
        with (
            patch.object(Path, "is_file", return_value=True),
            patch.object(inv.os, "access", return_value=True),
            patch.object(inv.subprocess, "run") as run,
        ):
            run.side_effect = [
                subprocess.CompletedProcess([], 0, stdout="plasmashell 6.8.4\n"),
                subprocess.CompletedProcess([], 0, stdout="zypper 1.14\n"),
            ]
            result = inv.system_details({"desktop": "KDE", "os_id": "opensuse-tumbleweed"})
            self.assertEqual(
                result,
                {
                    "desktop_version": "plasmashell 6.8.4",
                    "package_manager": "Zypper",
                    "package_manager_version": "zypper 1.14",
                },
            )
            self.assertTrue(all(c.kwargs["timeout"] == 2 for c in run.call_args_list))
            run.side_effect = subprocess.TimeoutExpired("test", 2)
            self.assertEqual(inv.system_details({"desktop": "KDE", "os_id": "debian"}), {})

    def test_system_details_are_cached_and_explicitly_refreshed(self):
        with (
            patch.object(inv, "system_info", return_value={}),
            patch.object(inv, "_read", return_value=""),
            patch.object(inv, "usage", return_value={}),
            patch.object(
                inv,
                "system_details",
                side_effect=[{"desktop_version": "one"}, {"desktop_version": "two"}],
            ) as details,
        ):
            monitor = inv.Inventory()
            with (
                patch.object(inv, "enrich"),
                patch.object(inv.cpu_inventory, "read", return_value={}),
                patch.object(monitor.gpus, "read", return_value={}),
                patch.object(monitor.gpus, "invalidate"),
            ):
                self.assertEqual(monitor.sample([], False)["system"]["desktop_version"], "one")
                self.assertEqual(monitor.sample([], False)["system"]["desktop_version"], "one")
                self.assertEqual(
                    monitor.sample([], False, refresh=True)["system"]["desktop_version"], "two"
                )
            self.assertEqual(details.call_count, 2)
