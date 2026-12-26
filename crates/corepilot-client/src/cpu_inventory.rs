// SPDX-License-Identifier: GPL-3.0-only
//! Read unprivileged Linux CPU identity, topology, instructions and cache geometry.

use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};

fn read_str(path: &Path) -> String {
    fs::read_to_string(path)
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

fn parse_u64(s: &str) -> Option<u64> {
    let t = s.trim();
    if t.is_empty() {
        return None;
    }
    if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        u64::from_str_radix(hex, 16).ok()
    } else {
        t.parse::<u64>().ok()
    }
}

fn parse_cpu_list(text: &str) -> BTreeSet<u32> {
    let mut out = BTreeSet::new();
    for tok in text.split(|c: char| c == ',' || c.is_whitespace()) {
        if tok.is_empty() {
            continue;
        }
        let (a_s, b_s) = tok.split_once('-').unwrap_or((tok, tok));
        let (Ok(a), Ok(b)) = (a_s.parse::<u32>(), b_s.parse::<u32>()) else {
            return BTreeSet::new();
        };
        if a > b || b >= 1_048_576 {
            return BTreeSet::new();
        }
        for c in a..=b {
            out.insert(c);
        }
    }
    out
}

fn parse_size_bytes(text: &str) -> Option<u64> {
    let t = text.trim();
    if t.is_empty() {
        return None;
    }
    let digits_end = t.find(|c: char| !c.is_ascii_digit()).unwrap_or(t.len());
    let num: u64 = t[..digits_end].parse().ok()?;
    let unit = t[digits_end..].trim().to_ascii_uppercase();
    let mult: u64 = match unit.as_str() {
        "B" => 1,
        "" | "K" | "KB" | "KIB" => 1024,
        "M" | "MB" | "MIB" => 1024 * 1024,
        "G" | "GB" | "GIB" => 1024 * 1024 * 1024,
        _ => return None,
    };
    num.checked_mul(mult).filter(|&v| v > 0)
}

fn vendor_name(vid: Option<&str>) -> Option<String> {
    let v = vid?;
    Some(
        match v {
            "GenuineIntel" => "Intel",
            "AuthenticAMD" => "AMD",
            "HygonGenuine" => "Hygon",
            "CentaurHauls" => "VIA",
            "Shanghai" => "Zhaoxin",
            other => other,
        }
        .to_string(),
    )
}

fn categorize_instructions(flags: &[String], arch: &str) -> Map<String, Value> {
    const GROUPS: &[(&str, &[&str])] = &[
        ("加密与校验", &["aes", "vaes", "sha", "pclmul", "vpclmul", "pmull", "sm3", "sm4", "gfni", "crc32", "rdrand", "rdseed", "rng"]),
        ("SIMD", &["pni", "sse", "ssse", "avx", "mmx", "3dnow", "fma", "f16c", "xop", "amx", "asimd", "neon", "sve", "vfp", "i8mm", "bf16"]),
        ("虚拟化", &["vmx", "svm", "ept", "vpid", "npt", "hypervisor", "vme", "vnmi"]),
        ("整数与位操作", &["bmi", "adx", "abm", "popcnt", "lzcnt", "movbe", "cx8", "cx16", "atomics", "lse"]),
        ("安全", &["sgx", "smap", "smep", "pku", "ospke", "nx", "ibt", "ssbd", "ibrs", "ibpb", "stibp", "bti", "pac", "mte", "user_shstk", "sev"]),
        ("内存与缓存", &["clflush", "clwb", "clzero", "pat", "pse", "pae", "pge", "pdpe", "pcid", "invpcid", "la57", "dcpop", "dcpodp"]),
    ];
    let arm = arch.starts_with("arm") || arch.starts_with("aarch");
    let mut map: BTreeMap<&str, Vec<Value>> = BTreeMap::new();
    for flag in flags {
        let cat = if flag == "3dnowprefetch" {
            "内存与缓存"
        } else if flag.starts_with("sme") && flag != "smep" {
            if arm { "SIMD" } else { "安全" }
        } else {
            GROUPS
                .iter()
                .find(|(_, prefixes)| prefixes.iter().any(|p| flag.starts_with(p)))
                .map(|&(k, _)| k)
                .unwrap_or("其他")
        };
        map.entry(cat).or_default().push(Value::String(flag.clone()));
    }
    map.into_iter().map(|(k, v)| (k.to_string(), Value::Array(v))).collect()
}

fn parse_cpuinfo() -> BTreeMap<u32, HashMap<String, String>> {
    let text = fs::read_to_string("/proc/cpuinfo").unwrap_or_default();
    let mut records: BTreeMap<u32, HashMap<String, String>> = BTreeMap::new();
    let mut cur_id: Option<u32> = None;
    for line in text.lines() {
        let Some((k_raw, v_raw)) = line.split_once(':') else { continue };
        let key = k_raw.trim().to_ascii_lowercase();
        let val = v_raw.trim().to_string();
        if key == "processor"
            && let Ok(cpu) = val.parse::<u32>()
        {
            cur_id = Some(cpu);
            records.entry(cpu).or_default();
        } else if !val.is_empty()
            && let Some(cpu) = cur_id
        {
            records.entry(cpu).or_default().insert(key, val);
        }
    }
    records
}

fn uname_machine() -> String {
    unsafe {
        let mut uts: libc::utsname = std::mem::zeroed();
        if libc::uname(&mut uts) == 0 {
            let cstr = std::ffi::CStr::from_ptr(uts.machine.as_ptr());
            return cstr.to_string_lossy().to_string();
        }
    }
    std::env::consts::ARCH.to_string()
}

fn read_mhz(path: &Path) -> Option<f64> {
    let khz = parse_u64(&read_str(path))?;
    (khz > 0).then_some(khz as f64 / 1000.0)
}

pub fn read() -> Map<String, Value> {
    let arch = uname_machine();
    let cpu_root = Path::new("/sys/devices/system/cpu");
    let info = parse_cpuinfo();
    let online = parse_cpu_list(&read_str(&cpu_root.join("online")));
    let mut present = parse_cpu_list(&read_str(&cpu_root.join("present")));
    if present.is_empty() {
        present.extend(info.keys().copied());
        present.extend(online.iter().copied());
    }

    let mut policies: HashMap<u32, PathBuf> = HashMap::new();
    if let Ok(entries) = fs::read_dir(cpu_root.join("cpufreq")) {
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if name.starts_with("policy") {
                let p = e.path();
                let txt = read_str(&p.join("related_cpus"));
                let list = if !txt.is_empty() { txt } else { read_str(&p.join("affected_cpus")) };
                for c in parse_cpu_list(&list) {
                    policies.insert(c, p.clone());
                }
            }
        }
    }

    let mut pmu_types: HashMap<u32, &'static str> = HashMap::new();
    for (pmu, kind) in [("cpu_core", "P"), ("cpu_atom", "E")] {
        let txt = read_str(&Path::new("/sys/bus/event_source/devices").join(pmu).join("cpus"));
        for c in parse_cpu_list(&txt) {
            pmu_types.insert(c, kind);
        }
    }

    let mut topology = Vec::new();
    let mut pkgs = BTreeSet::new();
    let mut core_sets: BTreeSet<Vec<u32>> = BTreeSet::new();
    let mut online_core_sets: BTreeSet<Vec<u32>> = BTreeSet::new();
    let mut online_list = Vec::new();
    let mut offline_list = Vec::new();
    let mut all_flags: Option<BTreeSet<String>> = None;
    let mut microcodes = BTreeSet::new();
    let mut first_info: Option<&HashMap<String, String>> = None;
    let mut min_mhz: Option<f64> = None;
    let mut max_mhz: Option<f64> = None;
    let mut base_mhz: Option<f64> = None;
    let mut driver: Option<String> = None;

    for &cpu in &present {
        let is_online = online.is_empty() || online.contains(&cpu);
        if is_online {
            online_list.push(cpu);
        } else {
            offline_list.push(cpu);
        }
        let rec = info.get(&cpu);
        if first_info.is_none() && rec.is_some() {
            first_info = rec;
        }
        let cdir = cpu_root.join(format!("cpu{cpu}"));
        let topo = cdir.join("topology");
        let pkg = parse_u64(&read_str(&topo.join("physical_package_id")));
        if let Some(p) = pkg {
            pkgs.insert(p);
        }
        let core = parse_u64(&read_str(&topo.join("core_id")));
        let sib_str = read_str(&topo.join("core_cpus_list"));
        let sib_str = if sib_str.is_empty() {
            read_str(&topo.join("thread_siblings_list"))
        } else {
            sib_str
        };
        let sibs: Vec<u32> = parse_cpu_list(&sib_str).into_iter().collect();
        if !sibs.is_empty() {
            core_sets.insert(sibs.clone());
            if is_online {
                online_core_sets.insert(sibs.clone());
            }
        }
        let fdir = policies.get(&cpu).cloned().unwrap_or_else(|| cdir.join("cpufreq"));
        let c_min = read_mhz(&fdir.join("cpuinfo_min_freq"));
        let c_max = read_mhz(&fdir.join("cpuinfo_max_freq"));
        let c_base = read_mhz(&fdir.join("base_frequency"));
        if let Some(v) = c_min {
            min_mhz = Some(min_mhz.map_or(v, |m| m.min(v)));
        }
        if let Some(v) = c_max {
            max_mhz = Some(max_mhz.map_or(v, |m| m.max(v)));
        }
        if base_mhz.is_none() {
            base_mhz = c_base;
        }
        if driver.is_none() {
            let d = read_str(&fdir.join("scaling_driver"));
            if !d.is_empty() {
                driver = Some(d);
            }
        }
        let ucode = {
            let s = read_str(&cdir.join("microcode/version"));
            if !s.is_empty() {
                Some(s)
            } else {
                rec.and_then(|r| r.get("microcode").cloned())
            }
        };
        if let Some(ref u) = ucode {
            microcodes.insert(u.clone());
        }
        if is_online
            && let Some(fl) = rec.and_then(|r| r.get("flags").or_else(|| r.get("features")))
        {
            let set: BTreeSet<String> = fl.split_whitespace().map(str::to_string).collect();
            all_flags = Some(match all_flags {
                None => set,
                Some(prev) => prev.intersection(&set).cloned().collect(),
            });
        }
        topology.push(json!({
            "cpu": cpu,
            "online": is_online,
            "group": 0,
            "package": pkg,
            "die": parse_u64(&read_str(&topo.join("die_id"))),
            "cluster": parse_u64(&read_str(&topo.join("cluster_id"))),
            "core": core,
            "node": Value::Null,
            "siblings": sibs,
            "core_type": pmu_types.get(&cpu).copied(),
            "capacity": parse_u64(&read_str(&cdir.join("cpu_capacity"))),
            "min_mhz": c_min,
            "max_mhz": c_max,
            "base_mhz": c_base,
            "microcode": ucode,
        }));
    }

    // Cache geometry deduplicated by (level, type, shared_cpu_list)
    let mut cache_instances: BTreeMap<(u64, String, Vec<u32>), PathBuf> = BTreeMap::new();
    for &cpu in &present {
        let cdir = cpu_root.join(format!("cpu{cpu}/cache"));
        let Ok(entries) = fs::read_dir(&cdir) else { continue };
        for e in entries.flatten() {
            let p = e.path();
            let Some(level) = parse_u64(&read_str(&p.join("level"))).filter(|&l| l > 0) else {
                continue;
            };
            let kind = read_str(&p.join("type"));
            if kind.is_empty() {
                continue;
            }
            let shared: Vec<u32> = parse_cpu_list(&read_str(&p.join("shared_cpu_list")))
                .into_iter()
                .collect();
            cache_instances.entry((level, kind, shared)).or_insert(p);
        }
    }
    type GeoKey = (u64, String, Option<u64>, Option<u64>, Option<u64>, Option<u64>);
    let mut cache_groups: BTreeMap<GeoKey, (usize, Vec<Vec<u32>>)> = BTreeMap::new();
    for ((level, kind, shared), p) in cache_instances {
        let size = parse_size_bytes(&read_str(&p.join("size")));
        let line = parse_u64(&read_str(&p.join("coherency_line_size")));
        let ways = parse_u64(&read_str(&p.join("ways_of_associativity")));
        let sets = parse_u64(&read_str(&p.join("number_of_sets")));
        let entry = cache_groups
            .entry((level, kind, size, line, ways, sets))
            .or_insert((0, Vec::new()));
        entry.0 += 1;
        entry.1.push(shared);
    }
    let caches: Vec<Value> = cache_groups
        .into_iter()
        .map(|((level, kind, size_bytes, line_bytes, ways, sets), (instances, shared_cpus))| {
            let total_bytes = size_bytes.map(|s| s * instances as u64);
            json!({
                "level": level,
                "type": kind,
                "size_bytes": size_bytes,
                "line_bytes": line_bytes,
                "ways": ways,
                "sets": sets,
                "instances": instances,
                "total_bytes": total_bytes,
                "shared_cpus": shared_cpus,
                "sharing_complete": true,
            })
        })
        .collect();

    let flags: Vec<String> = all_flags.unwrap_or_default().into_iter().collect();
    let instructions = categorize_instructions(&flags, &arch);
    let vid = first_info.and_then(|r| r.get("vendor_id")).cloned();
    let model = first_info.and_then(|r| r.get("model name")).cloned();
    let family = first_info.and_then(|r| r.get("cpu family")).and_then(|s| parse_u64(s));
    let model_id = first_info.and_then(|r| r.get("model")).and_then(|s| parse_u64(s));
    let stepping = first_info.and_then(|r| r.get("stepping")).and_then(|s| parse_u64(s));
    let addr_sizes = first_info.and_then(|r| r.get("address sizes")).cloned();
    let microcode = if microcodes.len() == 1 {
        microcodes.iter().next().cloned()
    } else {
        None
    };

    let cores_count = (!core_sets.is_empty()).then_some(core_sets.len());
    let online_cores_count = (!online_core_sets.is_empty()).then_some(online_core_sets.len());
    let threads_count = (!present.is_empty()).then_some(present.len());

    let group = json!({
        "id": 0,
        "package": pkgs.iter().next().copied(),
        "core_type": Value::Null,
        "cpus": present.iter().copied().collect::<Vec<_>>(),
        "arch": arch,
        "vendor": vendor_name(vid.as_deref()),
        "vendor_id": vid,
        "model": model,
        "model_id": model_id,
        "family": family,
        "stepping": stepping,
        "codename": Value::Null,
        "process": Value::Null,
        "cores": cores_count,
        "online_cores": online_cores_count,
        "threads": threads_count,
        "online": online_list,
        "offline": offline_list,
        "flags": flags,
        "instructions": instructions,
        "microcode": microcode,
        "microcodes": microcodes.into_iter().collect::<Vec<_>>(),
        "driver": driver,
        "min_mhz": min_mhz,
        "max_mhz": max_mhz,
        "base_mhz": base_mhz,
        "address_sizes": addr_sizes,
    });

    let mut out = Map::new();
    out.insert("arch".into(), Value::String(arch));
    out.insert("packages".into(), Value::from(pkgs.len().max(1)));
    out.insert("cores".into(), cores_count.map(Value::from).unwrap_or(Value::Null));
    out.insert("online_cores".into(), online_cores_count.map(Value::from).unwrap_or(Value::Null));
    out.insert("threads".into(), threads_count.map(Value::from).unwrap_or(Value::Null));
    out.insert("online".into(), json!(online_list));
    out.insert("offline".into(), json!(offline_list));
    out.insert("groups".into(), Value::Array(vec![group]));
    out.insert("topology".into(), Value::Array(topology));
    out.insert("caches".into(), Value::Array(caches));
    out
}
