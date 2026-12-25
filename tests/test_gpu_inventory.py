"""显卡资料测试使用临时 PCI 设备目录和模拟的 CorePilot 显卡服务。"""

import json
import tempfile
import unittest
from copy import deepcopy
from pathlib import Path
from unittest.mock import call, patch

import gpu_inventory as inventory
import pci_names
from lact_client import LactError

_NVIDIA = "0000:0a:00.0"
_INTEL = "0000:00:02.0"
_AMD = "0001:0b:00.1"
_ID = "10DE:2560-1028:0A70-0000:0a:00.0"


class GPUInventoryTests(unittest.TestCase):
    def setUp(self):
        root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.pci = root / "devices"
        self.db = root / "pci.ids"
        self.db.write_text(
            "1028  Dell\n"
            "10de  NVIDIA Corporation\n"
            "\t2560  GA106M [GeForce RTX 3060 Mobile]\n"
            "\t\t1028 0a70  Laptop GPU\n"
            "\t2561  Other GPU\n"
            "\t\t1028 0a70  Other subsystem\n"
            "8086  Intel Corporation\n"
            "\t9a60  UHD Graphics\n"
        )
        self.enterContext(patch.object(inventory, "_PCI", self.pci))
        self.enterContext(patch.object(pci_names, "_DATABASES", (root / "missing", self.db)))
        self.client = self.enterContext(patch.object(inventory, "LactClient", autospec=True))
        self.service = self.client.return_value
        self.service._request.return_value = {}
        self.command = self.enterContext(patch("subprocess.Popen"))
        self.addCleanup(self.command.assert_not_called)
        self.clock = self.enterContext(patch.object(inventory, "time"))
        self.clock.monotonic.return_value = 10
        self.reader = inventory.GPUInventory()
        self.gpu = self.device(_NVIDIA, "10de", "2560", "nvidia")

    def device(self, address, vendor, device, driver):
        dev = self.pci / address
        (dev / "power").mkdir(parents=True)
        for key, value in {
            "class": "0x030000",
            "vendor": "0x" + vendor,
            "device": "0x" + device,
            "revision": "0xa1",
            "subsystem_vendor": "0x1028",
            "subsystem_device": "0x0a70",
            "power/runtime_status": "active",
            "power_state": "D0",
            "current_link_width": "8",
            "current_link_speed": "2.5 GT/s PCIe",
            "max_link_width": "16",
            "max_link_speed": "16.0 GT/s PCIe",
        }.items():
            (dev / key).write_text(value + "\n")
        module = self.pci.parent / driver
        (module / "module").mkdir(parents=True, exist_ok=True)
        (dev / "driver").symlink_to(module)
        return dict(pci=address, driver=driver, state="active", name="GPU", memory_total=None)

    def test_pci_database_driver_and_cached_device_info(self):
        dev = self.pci / _NVIDIA
        (dev / "driver/module/version").write_text("615.71.10\n")
        self.service._request.return_value = dict(
            driver="nvidia 600.00",
            vbios_version="94.06.22.00.47",
            drm_info=dict(
                device_name="GeForce RTX 3060 Laptop GPU",
                family_name="Ampere",
                cuda_cores=3840,
                streaming_multiprocessors=30,
                vram_type="GDDR6",
                vram_vendor="Samsung",
                vram_bit_width=192,
                memory_info=dict(cpu_accessible_total=8 << 30, resizeable_bar=True),
            ),
        )
        self.gpu.update(pci="00000000:0A:00.0", memory_total=6144)
        before = deepcopy(self.gpu)
        result = self.reader.read([self.gpu])
        self.assertEqual(self.gpu, before)
        self.assertEqual(list(result), [_NVIDIA])
        row = result[_NVIDIA]
        self.assertEqual(row["vendor"], "NVIDIA Corporation")
        self.assertEqual(row["model"], "GA106M [GeForce RTX 3060 Mobile]")
        self.assertEqual(row["subvendor"], "Dell")
        self.assertEqual(row["subsystem"], "Laptop GPU")
        self.assertEqual(row["pci_id"], "10de:2560")
        self.assertEqual(row["subsystem_id"], "1028:0a70")
        self.assertEqual(row["revision"], "a1")
        self.assertEqual(row["driver_version"], "615.71.10")
        self.assertEqual(row["vbios"], "94.06.22.00.47")
        self.assertEqual(row["architecture"], "Ampere")
        self.assertEqual(row["cuda_cores"], 3840)
        self.assertEqual(row["streaming_multiprocessors"], 30)
        self.assertEqual(row["vram_mib"], 6144)
        self.assertEqual(row["vram_type"], "GDDR6")
        self.assertEqual(row["vram_bit_width"], 192)
        self.assertIs(row["resizable_bar"], True)
        self.assertEqual(row["pcie_current"], "PCIe 1.0 ×8 (2.5 GT/s)")
        self.assertEqual(row["pcie_max"], "PCIe 4.0 ×16 (16 GT/s)")
        row["vbios"] = "changed"
        (dev / "current_link_speed").write_text("8.0 GT/s PCIe")
        (dev / "current_link_width").write_text("4")
        again = self.reader.read([self.gpu])[_NVIDIA]
        self.assertEqual(again["pcie_current"], "PCIe 3.0 ×4 (8 GT/s)")
        self.assertEqual(again["vbios"], "94.06.22.00.47")
        self.service.set_monitor_only.assert_called_once_with(True)
        self.service._request.assert_called_once_with("device_info", id=_ID, include_api_info=False)
        self.service.details.assert_not_called()
        self.service.snapshot.assert_not_called()

    def test_multi_vendor_order_independent_and_partial_results(self):
        intel = self.device(_INTEL, "8086", "9a60", "i915")
        amd = self.device(_AMD, "1002", "73bf", "amdgpu")
        (self.pci / _AMD / "mem_info_vram_total").write_text(str(16 << 30))
        (self.pci / _AMD / "vbios_version").write_text("113-AMD")
        (self.pci / _INTEL / "current_link_speed").write_text("Unknown")
        (self.pci / _INTEL / "max_link_width").write_text("0")

        def request(command, *, id, include_api_info):
            self.assertEqual(command, "device_info")
            self.assertFalse(include_api_info)
            if id == _ID:
                raise TimeoutError()
            if id.endswith(_INTEL):
                return dict(
                    drm_info=dict(
                        execution_units=32,
                        subslices=2,
                        memory_info=dict(cpu_accessible_total=0, resizeable_bar=True),
                    )
                )
            self.assertEqual(id, "1002:73BF-1028:0A70-0001:0b:00.1")
            return dict(
                drm_info=dict(chip_class="GFX10", compute_units=72),
                pci_info=dict(device_pci_info=dict(vendor="AMD", model="Navi 21")),
            )

        self.service._request.side_effect = request
        for cards in ([self.gpu, amd, intel], [intel, self.gpu, amd]):
            rows = self.reader.read(cards)
            self.assertEqual(rows[_AMD]["vram_mib"], 16384)
            self.assertEqual(rows[_AMD]["compute_units"], 72)
            self.assertEqual(rows[_AMD]["vbios"], "113-AMD")
            self.assertEqual(rows[_AMD]["model"], "Navi 21")
            self.assertEqual(rows[_INTEL]["execution_units"], 32)
            self.assertNotIn("pcie_current", rows[_INTEL])
            self.assertNotIn("pcie_max", rows[_INTEL])
            self.assertNotIn("resizable_bar", rows[_INTEL])
            self.assertNotIn("execution_units", rows[_NVIDIA])
        self.assertEqual(self.service._request.call_count, 3)
        self.assertLessEqual(self.client.call_args.kwargs["timeout"], 1)

    def test_sleeping_or_unknown_gpu_only_reads_identity(self):
        dev = self.pci / _NVIDIA
        metadata = {
            "vendor",
            "device",
            "revision",
            "subsystem_device",
            "subsystem_vendor",
            "runtime_status",
            "power_state",
            "version",
        }

        def passive(path):
            self.assertIn(path.name, metadata)
            return read(path)

        read = inventory._read
        with patch.object(inventory, "_read", side_effect=passive):
            for sample, kernel in (
                ("suspended", "active"),
                ("unknown", "active"),
                ("active", "suspended"),
                ("active", "suspending"),
                ("active", "resuming"),
                ("active", "unknown"),
            ):
                with self.subTest(sample=sample, kernel=kernel):
                    (dev / "power/runtime_status").write_text(kernel)
                    row = self.reader.read([dict(self.gpu, state=sample)])[_NVIDIA]
                    self.assertEqual(row["pci_id"], "10de:2560")
                    self.assertNotIn("pcie_current", row)
            (dev / "power/runtime_status").unlink()
            self.reader.read([self.gpu])
        self.client.assert_not_called()

    def test_d3cold_overrides_a_stale_active_sample_and_runtime_flag(self):
        dev = self.pci / _NVIDIA
        (dev / "power_state").write_text("D3cold")
        (dev / "driver/module/version").write_text("615.71.10")
        row = self.reader.read([self.gpu])[_NVIDIA]
        self.assertEqual(row["driver_version"], "615.71.10")
        self.assertNotIn("pcie_max", row)
        self.assertNotIn("pcie_current", row)
        self.assertEqual(self.reader.probe_apis([self.gpu], _NVIDIA), {})
        self.client.assert_not_called()

    def test_service_link_without_sysfs_is_not_reused_as_a_live_reading(self):
        dev = self.pci / _NVIDIA
        (dev / "max_link_speed").unlink()
        (dev / "current_link_speed").unlink()
        self.service._request.return_value = dict(
            link_info=dict(
                current_speed="2 GT/s Gen 1",
                current_width="8",
                max_speed="16 GT/s Gen 4",
                max_width="16",
            )
        )
        first = self.reader.read([self.gpu])[_NVIDIA]
        self.assertEqual(first["pcie_current"], "PCIe 1.0 ×8 (2.5 GT/s)")
        next_reading = self.reader.read([self.gpu])[_NVIDIA]
        self.assertNotIn("pcie_current", next_reading)
        self.assertEqual(next_reading["pcie_max"], "PCIe 4.0 ×16 (16 GT/s)")

    def test_power_transition_during_read_stops_further_active_queries(self):
        dev = self.pci / _NVIDIA
        read = inventory._read
        accessed = []

        def suspend(path):
            value = read(path)
            if path.name == "max_link_speed":
                (dev / "power/runtime_status").write_text("suspended")
            accessed.append(path.name)
            return value

        with patch.object(inventory, "_read", side_effect=suspend):
            row = self.reader.read([self.gpu])[_NVIDIA]
        self.assertIn("max_link_speed", accessed)
        self.assertFalse(
            {
                "max_link_width",
                "vbios_version",
                "mem_info_vram_total",
                "current_link_speed",
                "current_link_width",
            }
            & set(accessed)
        )
        self.assertNotIn("pcie_current", row)
        self.client.assert_not_called()

    def test_sleep_retains_static_values_and_discards_current_link(self):
        self.service._request.return_value = dict(vbios_version="1.0")
        self.reader.read([self.gpu])
        dev = self.pci / _NVIDIA
        (dev / "power/runtime_status").write_text("suspended")
        row = self.reader.read([self.gpu])[_NVIDIA]
        self.assertEqual(row["vbios"], "1.0")
        self.assertIn("pcie_max", row)
        self.assertNotIn("pcie_current", row)
        (dev / "power/runtime_status").write_text("active")
        self.assertIn("pcie_current", self.reader.read([self.gpu])[_NVIDIA])
        self.service._request.assert_called_once()

    def test_failed_service_retries_later_without_commands(self):
        self.service._request.side_effect = [LactError("服务不可用"), dict(driver="nvidia 615.71.10")]
        for _ in range(3):
            self.assertNotIn("driver_version", self.reader.read([self.gpu])[_NVIDIA])
        self.service._request.assert_called_once()
        self.clock.monotonic.return_value += 60
        self.assertEqual(self.reader.read([self.gpu])[_NVIDIA]["driver_version"], "615.71.10")

    def test_missing_sysfs_invalid_addresses_and_malformed_fields(self):
        self.assertEqual(self.reader.read([{}, None, {"pci": "../../etc"}, {"pci": "00:20.0"}]), {})
        self.service._request.return_value = dict(
            drm_info=dict(cuda_cores=False, compute_units=-1, vram_type=[], memory_info="bad"),
            pci_info=42,
            link_info=[],
            driver={},
        )
        rows = self.reader.read(
            [
                dict(self.gpu, memory_total=float("nan")),
                dict(pci="03:00.0", state="active", name="Other GPU"),
            ]
        )
        self.assertEqual(rows["0000:03:00.0"], {"model": "Other GPU"})
        self.assertNotIn("cuda_cores", rows[_NVIDIA])
        self.assertNotIn("vram_mib", rows[_NVIDIA])
        json.dumps(rows, allow_nan=False)

    def test_explicit_api_query_is_cached_per_device_and_invalidated_on_replacement(self):
        self.service._request.return_value = dict(vbios_version="1.0")
        self.service.details.return_value = dict(
            vulkan_instances=[
                dict(
                    api_version="1.4.321",
                    driver=dict(name="Mesa", driver_version="25.1"),
                    extensions={"VK_KHR_ray_tracing_pipeline": True},
                )
            ],
            opencl_instances=[dict(version="OpenCL 3.0", compute_units=30)],
        )
        self.assertNotIn("vulkan_version", self.reader.read([self.gpu])[_NVIDIA])
        self.service.details.assert_not_called()
        found = self.reader.probe_apis([self.gpu], _NVIDIA.upper())
        self.assertEqual(
            found,
            dict(
                vulkan_version="1.4.321",
                vulkan_driver="Mesa",
                vulkan_driver_version="25.1",
                ray_tracing=True,
                opencl_version="OpenCL 3.0",
                opencl_compute_units=30,
            ),
        )
        self.service.details.assert_called_once_with(_ID, "device_api_info")
        found.clear()
        self.assertIn("vulkan_version", self.reader.read([self.gpu])[_NVIDIA])
        self.service._request.return_value = dict(vbios_version="2.0")
        (self.pci / _NVIDIA / "device").write_text("0x2561")
        row = self.reader.read([self.gpu])[_NVIDIA]
        self.assertNotIn("vulkan_version", row)
        self.assertEqual(row["vbios"], "2.0")
        self.assertEqual(row["model"], "Other GPU")
        self.assertEqual(self.reader.read([]), {})
        self.service.details.assert_called_once()

    def test_explicit_api_query_skips_suspended_or_unlisted_adapters(self):
        intel = self.device(_INTEL, "8086", "9a60", "i915")
        self.assertEqual(self.reader.probe_apis([intel], _INTEL), {})
        self.assertEqual(self.reader.probe_apis([intel, dict(self.gpu, state="suspended")], _INTEL), {})
        (self.pci / _NVIDIA / "power/runtime_status").write_text("suspended")
        self.assertEqual(self.reader.probe_apis([intel, self.gpu], _INTEL), {})
        self.assertEqual(self.reader.probe_apis([intel, self.gpu], _NVIDIA), {})
        self.client.assert_not_called()
        self.reader.read([self.gpu, intel])
        self.assertEqual(
            self.service._request.call_args_list,
            [call("device_info", id="8086:9A60-1028:0A70-0000:00:02.0", include_api_info=False)],
        )

    def test_api_result_is_discarded_if_device_changed_during_query(self):
        def replace(*_):
            (self.pci / _NVIDIA / "device").write_text("0x2561")
            return dict(vulkan_instances=[dict(api_version="1.3")])

        self.service.details.side_effect = replace
        self.assertEqual(self.reader.probe_apis([self.gpu], _NVIDIA), {})
        self.assertNotIn("vulkan_version", self.reader.read([self.gpu])[_NVIDIA])

    def test_unavailable_api_and_negative_ray_tracing_capability(self):
        self.service.details.side_effect = [
            LactError("超时"),
            None,
            {"vulkan_instances": [{"features": {"rayTracingPipeline": False}}]},
        ]
        self.assertEqual(self.reader.probe_apis([self.gpu], _NVIDIA), {})
        self.assertEqual(self.reader.probe_apis([self.gpu], _NVIDIA), {})
        self.assertEqual(self.reader.probe_apis([self.gpu], _NVIDIA), {"ray_tracing": False})


if __name__ == "__main__":
    unittest.main()
