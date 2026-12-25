"""Exercise Linux CPU inventory with in-memory procfs and sysfs examples."""

import json
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch

import cpu_inventory as inv


def x86(cpu, package=0, core=0, vendor="GenuineIntel", flags="sse2 avx2 aes smep"):
    return (
        f"processor : {cpu}\nvendor_id : {vendor}\nmodel name : Example processor\n"
        f"cpu family : 6\nmodel : 151\nstepping : 0\nmicrocode : 0x101\n"
        f"physical id : {package}\ncore id : {core}\nflags : {flags}\n"
        "address sizes : 48 bits physical, 48 bits virtual\ncache size : 8192 KB\n"
    )


class InventoryTests(unittest.TestCase):
    def setUp(self):
        self.files = {}
        self.arch = "x86_64"

        def read(path, **kwargs):
            if path not in self.files:
                raise FileNotFoundError
            value = self.files[path]
            if value is None:
                raise PermissionError
            return str(value) + "\n"

        def glob(root, pattern):
            return {
                p for f in self.files for p in (f, *f.parents) if p.parent == root and p.match(pattern)
            }

        self.enterContext(patch.object(Path, "read_text", read))
        self.enterContext(patch.object(Path, "glob", glob))
        self.enterContext(
            patch.object(inv.os, "uname", side_effect=lambda: SimpleNamespace(machine=self.arch))
        )

    def add(self, path, **fields):
        for name, value in fields.items():
            self.files[inv._CPU / path / name] = value

    def cache(self, cpu, index, level, kind, size, shared=None, **extra):
        self.add(
            f"cpu{cpu}/cache/index{index}",
            level=level,
            type=kind,
            size=size,
            shared_cpu_list=shared,
            **extra,
        )

    def read(self):
        data = inv.read()
        self.assertEqual(data, json.loads(json.dumps(data, allow_nan=False)))
        self.assertEqual(
            sorted(n for g in data["groups"] for n in g["cpus"]), [r["cpu"] for r in data["topology"]]
        )
        for r in data["topology"]:
            self.assertIn(r["cpu"], data["groups"][r["group"]]["cpus"])
        return data

    def test_intel_hybrid_offline_thread_and_frequency_policy(self):
        self.files[inv._CPUINFO] = x86(0) + x86(2, core=1) + x86(5, core=2)
        self.add("", present="0-2,5", online="0,2,5", offline="1,6-15", possible="0-15")
        self.files[inv._PMU / "cpu_core/cpus"] = "0"
        self.files[inv._PMU / "cpu_atom/cpus"] = "2,5"
        self.add("cpu0/topology", core_cpus_list="0-1", die_id=0, cluster_id=3)
        self.add("cpu0/node1", cpulist="0-1")
        self.add(
            "cpufreq/policy7",
            related_cpus="0 1",
            cpuinfo_min_freq=800000,
            cpuinfo_max_freq=4900000,
            base_frequency=2300000,
            scaling_min_freq=900000,
            scaling_max_freq=4200000,
            scaling_driver="intel_pstate",
        )
        self.add("cpu2/cpufreq", cpuinfo_max_freq=3200000)
        self.add("cpu5/cpufreq", cpuinfo_max_freq=3300000)
        data = self.read()
        self.assertEqual(
            (data["packages"], data["threads"], data["cores"], data["online_cores"]), (1, 4, 3, 3)
        )
        self.assertEqual(data["offline"], [1])
        p, e = data["groups"]
        self.assertEqual((p["core_type"], p["cpus"], p["online"], p["cores"]), ("P", [0, 1], [0], 1))
        self.assertEqual((e["core_type"], e["cpus"], e["cores"], e["max_mhz"]), ("E", [2, 5], 2, 3300))
        self.assertEqual((p["vendor"], p["family"], p["model_id"], p["stepping"]), ("Intel", 6, 151, 0))
        self.assertEqual((p["min_mhz"], p["max_mhz"], p["base_mhz"]), (800, 4900, 2300))
        self.assertEqual(
            (p["policy_min_mhz"], p["policy_max_mhz"], p["driver"]), (900, 4200, "intel_pstate")
        )
        sibling = data["topology"][1]
        self.assertFalse(sibling["online"])
        self.assertEqual((sibling["siblings"], sibling["node"], sibling["cluster"]), ([0, 1], 1, 3))
        self.assertIsNone(p["codename"])
        self.assertIsNone(p["process_nm"])

    def test_amd_multiple_packages_dies_and_feature_intersection(self):
        self.files[inv._CPUINFO] = "\n".join(
            x86(
                i,
                package=i // 4,
                core=0,
                vendor="AuthenticAMD",
                flags="sme smep sev svm avx2" + (" vaes" if i == 0 else ""),
            )
            for i in range(8)
        )
        for i in range(8):
            self.add(f"cpu{i}/topology", die_id=(i // 2) % 2)
        self.add("cpu0/microcode", version="0x202")
        data = self.read()
        self.assertEqual((data["packages"], data["cores"], data["threads"]), (2, 4, 8))
        a, b = data["groups"]
        self.assertEqual((a["vendor"], a["cores"], a["cpus"]), ("AMD", 2, [0, 1, 2, 3]))
        self.assertEqual(b["cpus"], [4, 5, 6, 7])
        self.assertEqual(a["extra_flags"], {"0": ["vaes"]})
        self.assertEqual(a["instructions"]["安全"], ["sev", "sme", "smep"])
        self.assertEqual(a["instructions"]["SIMD"], ["avx2"])
        self.assertEqual(a["instructions"]["虚拟化"], ["svm"])
        self.assertIsNone(a["microcode"])
        self.assertEqual(a["microcodes"], ["0x101", "0x202"])
        self.assertEqual(b["microcode"], "0x101")

    def test_smep_is_not_a_vector_instruction(self):
        self.files[inv._CPUINFO] = x86(
            0, flags="smep smap sse2 avx2 sha_ni aes pni bmi1 3dnowprefetch custom"
        )
        group = self.read()["groups"][0]
        classes = group["instructions"]
        self.assertEqual(classes["安全"], ["smap", "smep"])
        self.assertEqual(classes["SIMD"], ["avx2", "pni", "sse2"])
        self.assertEqual(classes["内存与缓存"], ["3dnowprefetch"])
        self.assertEqual(classes["加密与校验"], ["aes", "sha_ni"])
        self.assertEqual(sorted(name for flags in classes.values() for name in flags), group["flags"])

    def test_arm_part_numbers_distinguish_clusters(self):
        self.arch = "aarch64"
        self.files[inv._CPUINFO] = "\n".join(
            f"processor : {n}\nCPU implementer : 0x41\nCPU part : {part}\nCPU architecture : 8\n"
            "CPU variant : 0x2\nCPU revision : 1\nFeatures : fp asimd aes sve sme sme2 sme_i16i64 smef64f64\n"
            for n, part in enumerate(("0xd05", "0xd05", "0xd0b"))
        )
        for n in range(3):
            self.add(f"cpu{n}/topology", physical_package_id=0, cluster_id=n // 2, core_id=n % 2)
        data = self.read()
        a, b = data["groups"]
        self.assertEqual(data["cores"], 3)
        self.assertEqual((a["vendor"], a["model"], a["cpus"]), ("Arm", "Cortex-A55", [0, 1]))
        self.assertEqual(
            (b["model"], b["model_id"], b["variant"], b["revision"]), ("Cortex-A76", 0xD0B, 2, 1)
        )
        self.assertEqual(
            b["instructions"]["SIMD"], ["asimd", "sme", "sme2", "sme_i16i64", "smef64f64", "sve"]
        )
        self.assertIsNone(b["stepping"])

    def test_arm_sysfs_midr_and_vendor_specific_parts(self):
        self.arch = "aarch64"
        self.add("", online="1,4")
        self.add("cpu1/regs/identification", midr_el1="0x00000000412fd053")
        self.add("cpu4/regs/identification", midr_el1="0x00000000510fd050")
        arm, other = self.read()["groups"]
        self.assertEqual((arm["model"], arm["variant"], arm["revision"]), ("Cortex-A55", 2, 3))
        self.assertEqual(other["vendor"], "Qualcomm")
        self.assertNotEqual(other["model"], arm["model"])
        self.assertIsNone(other["cores"])

    def test_procfs_only_does_not_invent_cache_instances(self):
        self.files[inv._CPUINFO] = x86(0) + x86(8) + x86(11, core=1)
        data = self.read()
        self.assertEqual(data["online"], [0, 8, 11])
        self.assertEqual(data["cores"], 2)
        self.assertEqual(data["topology"][0]["siblings"], [0, 8])
        group = data["groups"][0]
        self.assertIsNone(group["max_mhz"])
        self.assertEqual(group["reported_cache_bytes"], 8 * 1024 * 1024)
        self.assertEqual(data["caches"], [])

    def test_socket_counts_require_complete_package(self):
        self.files[inv._CPUINFO] = "".join(
            f"processor : {i}\nphysical id : 0\nsiblings : 4\ncpu cores : 2\n" for i in range(4)
        )
        self.assertEqual(self.read()["cores"], 2)
        self.files[inv._CPUINFO] = self.files[inv._CPUINFO].split("processor : 3")[0]
        self.assertIsNone(self.read()["cores"])

    def test_unidentified_offline_core_preserves_counts(self):
        self.files[inv._CPUINFO] = x86(0)
        self.add("cpu4", online=0)
        self.add("cpu0/topology", physical_package_id=-1, thread_siblings_list="0")
        data = self.read()
        self.assertEqual((data["offline"], data["threads"], data["online_cores"]), ([4], 2, 1))
        self.assertIsNone(data["cores"])
        self.assertIsNone(data["packages"])
        self.assertIsNone(data["groups"][-1]["model"])

    def test_split_caches_shared_instances_and_different_geometry(self):
        self.add("", online="0-3")
        for i in range(4):
            pair = "0-1" if i < 2 else "2,3"
            for index, kind in enumerate(("Data", "Instruction")):
                self.cache(
                    i,
                    index,
                    1,
                    kind,
                    "32K",
                    pair,
                    id=i // 2,
                    coherency_line_size=64,
                    ways_of_associativity=8,
                    number_of_sets=64,
                )
            self.cache(i, 2, 2, "Unified", "1280K" if i < 2 else "2 MiB", pair)
            self.cache(i, 3, 3, "Unified", "24M", "0-3", id=0)
        a, b, c, d, e = self.read()["caches"]
        self.assertEqual((a["type"], b["type"]), ("Data", "Instruction"))
        self.assertEqual(
            (a["instances"], a["total_bytes"], a["shared_cpus"]), (2, 65536, [[0, 1], [2, 3]])
        )
        self.assertEqual((a["ways"], a["sets"], a["line_bytes"]), (8, 64, 64))
        self.assertEqual((c["size_bytes"], d["size_bytes"]), (1280 * 1024, 2 * 1024 * 1024))
        self.assertEqual(
            (e["instances"], e["shared_cpus"], e["total_bytes"]), (1, [[0, 1, 2, 3]], 24 * 1024 * 1024)
        )

    def test_cache_ids_and_wide_bitmap(self):
        self.add("", online="0,33,40")
        for cpu in (0, 33):
            self.cache(cpu, 0, 1, "Data", "64K", shared_cpu_map="00000002,00000001")
            self.cache(cpu, 1, 2, "Unified", "512K", id=71)
        self.cache(40, 1, 2, "Unified", "512K", id=79)
        l1, l2 = self.read()["caches"]
        self.assertEqual((l1["instances"], l1["shared_cpus"]), (1, [[0, 33]]))
        self.assertEqual((l2["instances"], l2["shared_cpus"]), (2, [[0, 33], [40]]))
        self.assertFalse(l2["sharing_complete"])

    def test_unknown_cache_sharing_and_unreadable_attributes(self):
        self.files[inv._CPUINFO] = None
        self.add("", online="0-1", present="1-0")
        for cpu in (0, 1):
            self.cache(
                cpu, 0, 2, "Unified", "512K", ways_of_associativity=None, coherency_line_size="bad"
            )
        self.add("cpu0/cpufreq", cpuinfo_min_freq="invalid", cpuinfo_max_freq=0)
        data = self.read()
        cache = data["caches"][0]
        for name in ("instances", "total_bytes", "line_bytes", "ways"):
            self.assertIsNone(cache[name])
        self.assertIsNone(data["groups"][0]["min_mhz"])
        self.assertIsNone(data["groups"][0]["max_mhz"])

    def test_no_data(self):
        data = self.read()
        self.assertEqual((data["groups"], data["topology"], data["caches"]), ([], [], []))
        self.assertIsNone(data["threads"])
        self.assertIsNone(data["cores"])

    def test_package_and_core_masks_without_numeric_package_ids(self):
        self.add("", online="0-3")
        for cpu in range(4):
            self.add(
                f"cpu{cpu}/topology",
                package_cpus_list="0,1" if cpu < 2 else "2,3",
                core_cpus="00000003" if cpu < 2 else "0000000c",
            )
            self.cache(cpu, 0, 1, "Data", "48K", id=0)
        data = self.read()
        self.assertEqual((data["packages"], data["cores"]), (2, 2))
        self.assertEqual([g["cpus"] for g in data["groups"]], [[0, 1], [2, 3]])
        self.assertTrue(all(g["package"] is None for g in data["groups"]))
        self.assertEqual(data["caches"][0]["instances"], 2)

    def test_partial_sharing_reports_and_policy_limits(self):
        self.add("", online="0-2")
        self.add("cpufreq/policy0", affected_cpus="0 1 2", scaling_max_freq=2200000)
        self.cache(0, 0, 3, "Unified", "4M")
        self.cache(1, 1, 3, "Unified", None, "0-2")
        self.cache(2, 3, 3, "Unified", "4M", "0-2")
        data = self.read()
        (entry,) = data["caches"]
        self.assertEqual((entry["instances"], entry["total_bytes"]), (1, 4194304))
        self.assertEqual(entry["shared_cpus"], [[0, 1, 2]])
        self.assertTrue(entry["sharing_complete"])
        self.assertEqual(data["groups"][0]["policy_max_mhz"], 2200)
        self.assertIsNone(data["groups"][0]["max_mhz"])

    def test_new_snapshot_after_cpu_hotplug(self):
        self.files[inv._CPUINFO] = x86(0)
        self.add("", present="0,8", online="0")
        self.add("cpu0/topology", thread_siblings_list="0,8")
        first = self.read()
        self.add("", online="0,8")
        self.files[inv._CPUINFO] += x86(8)
        second = self.read()
        self.assertEqual(first["offline"], [8])
        self.assertEqual(second["offline"], [])
        self.assertEqual(first["groups"][0]["flag_cpus"], [0])
        self.assertEqual(second["groups"][0]["flag_cpus"], [0, 8])
        self.assertEqual(second["cores"], 1)
