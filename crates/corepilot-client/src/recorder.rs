// SPDX-License-Identifier: GPL-3.0-only
//! Stream CorePilot telemetry and peripheral samples to a UTF-8 BOM CSV with a fixed header.

use serde_json::{Map, Value};
use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;

const LOG_FIELDS: &[&str] = &[
    "timestamp", "mhz", "load", "temp", "watts", "fan", "battery", "ac", "precise", "limits",
];
const LEGACY_CORE: &[&str] = &["mhz", "temp", "load"];
const PACKAGE_STATES: &[u32] = &[2, 3, 6, 7, 8, 9, 10];
const CORE_STATES: &[u32] = &[1, 3, 6, 7];

fn summary_cols() -> Vec<(String, String)> {
    let mut cols: Vec<(String, String)> = LOG_FIELDS
        .iter()
        .map(|&k| (k.to_string(), k.to_string()))
        .collect();
    for &(col, src) in &[
        ("time", "time"),
        ("model", "model"),
        ("limits_available", "limits_available"),
        ("monotonic_s", "monotonic"),
        ("bclk_mhz", "bclk"),
        ("tjmax_c", "tjmax"),
        ("dts_c", "dts"),
        ("tcc_c", "tcc"),
        ("power_psys_w", "power.psys"),
        ("multiplier", "multiplier"),
        ("vid_v", "vid"),
        ("mod_pct", "mod"),
        ("chip_mod_pct", "chip_mod"),
    ] {
        cols.push((col.into(), src.into()));
    }
    for d in ["CORE", "GPU", "RING"] {
        for k in ["active", "logged", "raw"] {
            cols.push((
                format!("limit_{}_{k}", d.to_ascii_lowercase()),
                format!("limit_reasons.{d}.{k}"),
            ));
        }
    }
    for d in ["package", "core", "uncore", "dram"] {
        cols.push((format!("power_{d}_w"), format!("power.{d}")));
    }
    for &n in PACKAGE_STATES {
        cols.push((format!("package_c{n}_pct"), format!("package_cstates.C{n}")));
    }
    cols
}

fn core_cols() -> Vec<(String, String)> {
    let mut cols: Vec<(String, String)> = vec![
        ("mhz".into(), "mhz".into()),
        ("temp".into(), "temp".into()),
        ("load".into(), "load".into()),
        ("id".into(), "id".into()),
        ("package".into(), "package".into()),
        ("thermal_raw".into(), "thermal_raw".into()),
        ("tjmax_c".into(), "tjmax".into()),
        ("dts_c".into(), "dts".into()),
        ("throttle_count".into(), "throttle.count".into()),
        ("throttle_total_time_ms".into(), "throttle.total_time_ms".into()),
        ("throttle_max_time_ms".into(), "throttle.max_time_ms".into()),
    ];
    for &n in CORE_STATES {
        cols.push((format!("c{n}_pct"), format!("cstates.C{n}")));
    }
    cols
}

fn thread_cols() -> Vec<(String, String)> {
    vec![
        ("id".into(), "id".into()),
        ("package".into(), "package".into()),
        ("core".into(), "core".into()),
        ("mhz".into(), "mhz".into()),
        ("perf_raw".into(), "perf_raw".into()),
        ("mod_raw".into(), "mod_raw".into()),
        ("load_pct".into(), "load".into()),
        ("c0_pct".into(), "c0".into()),
        ("temp_c".into(), "temp".into()),
        ("multiplier".into(), "multiplier".into()),
        ("vid_v".into(), "vid".into()),
        ("mod_pct".into(), "mod".into()),
        ("chip_mod_pct".into(), "chip_mod".into()),
        ("thermal_raw".into(), "thermal_raw".into()),
        ("tjmax_c".into(), "tjmax".into()),
        ("dts_c".into(), "dts".into()),
    ]
}

fn package_cols() -> Vec<(String, String)> {
    let mut cols: Vec<(String, String)> = vec![
        ("id".into(), "id".into()),
        ("temp_c".into(), "temp".into()),
        ("bclk_mhz".into(), "bclk".into()),
        ("tcc_c".into(), "tcc".into()),
        ("tcc_offset_c".into(), "tcc_offset".into()),
        ("thermal_raw".into(), "thermal_raw".into()),
        ("tjmax_c".into(), "tjmax".into()),
        ("dts_c".into(), "dts".into()),
        ("throttle_count".into(), "throttle.count".into()),
        ("throttle_total_time_ms".into(), "throttle.total_time_ms".into()),
        ("throttle_max_time_ms".into(), "throttle.max_time_ms".into()),
    ];
    for &n in PACKAGE_STATES {
        cols.push((format!("c{n}_pct"), format!("cstates.C{n}")));
    }
    for d in ["package", "core", "uncore", "dram"] {
        cols.push((format!("power_{d}_w"), format!("power.{d}")));
    }
    for d in ["CORE", "GPU", "RING"] {
        for k in ["active", "logged", "raw"] {
            cols.push((
                format!("limit_{}_{k}", d.to_ascii_lowercase()),
                format!("limit_reasons.{d}.{k}"),
            ));
        }
    }
    cols
}

fn constraint_cols() -> Vec<(String, String)> {
    vec![
        ("zone".into(), "zone".into()),
        ("name".into(), "name".into()),
        ("package".into(), "package".into()),
        ("domain".into(), "domain".into()),
        ("power_w".into(), "watts".into()),
        ("window_s".into(), "seconds".into()),
    ]
}

fn gpu_cols() -> Vec<(String, String)> {
    vec![
        ("pci".into(), "pci".into()),
        ("name".into(), "name".into()),
        ("vendor".into(), "vendor".into()),
        ("driver".into(), "driver".into()),
        ("state".into(), "state".into()),
        ("pstate".into(), "pstate".into()),
        ("mhz".into(), "mhz".into()),
        ("memory_mhz".into(), "memory_mhz".into()),
        ("fan_pct".into(), "fan_pct".into()),
        ("active_pct".into(), "active_pct".into()),
        ("temp_c".into(), "temp".into()),
        ("load_pct".into(), "load".into()),
        ("power_w".into(), "watts".into()),
        ("memory_used_mib".into(), "memory_used".into()),
        ("memory_total_mib".into(), "memory_total".into()),
        ("memory_load_pct".into(), "memory_load".into()),
        ("requested_mhz".into(), "requested_mhz".into()),
        ("shared_memory".into(), "shared_memory".into()),
    ]
}

fn fan_cols() -> Vec<(String, String)> {
    vec![
        ("name".into(), "name".into()),
        ("source".into(), "source".into()),
        ("rpm".into(), "rpm".into()),
        ("max_rpm".into(), "max_rpm".into()),
    ]
}

fn battery_cols() -> Vec<(String, String)> {
    vec![
        ("name".into(), "name".into()),
        ("status".into(), "status".into()),
        ("wh".into(), "wh".into()),
        ("full_wh".into(), "full_wh".into()),
        ("design_wh".into(), "design_wh".into()),
        ("cycles".into(), "cycles".into()),
        ("charge_pct".into(), "percent".into()),
        ("voltage_v".into(), "volts".into()),
        ("current_a".into(), "amps".into()),
        ("power_w".into(), "watts".into()),
        ("remaining_s".into(), "seconds".into()),
        ("health_pct".into(), "health".into()),
        ("wear_pct".into(), "wear".into()),
        ("charge_start_pct".into(), "charge_start".into()),
        ("charge_end_pct".into(), "charge_end".into()),
    ]
}

fn cpu_dev_cols() -> Vec<(String, String)> {
    [
        "driver", "governor", "epp", "platform_profile", "min_mhz", "max_mhz",
        "turbo", "governors", "epp_choices", "platform_profiles",
    ]
    .iter()
    .map(|&k| (k.into(), k.into()))
    .collect()
}

fn device_cols() -> Vec<(String, String)> {
    vec![
        ("ac".into(), "ac".into()),
        ("primary_battery_name".into(), "primary_battery_name".into()),
    ]
}

fn flatten(val: &Map<String, Value>, prefix: &str, out: &mut BTreeMap<String, Value>) {
    for (k, v) in val {
        let key = if prefix.is_empty() {
            k.clone()
        } else {
            format!("{prefix}.{k}")
        };
        if let Some(sub) = v.as_object() {
            flatten(sub, &key, out);
        } else {
            out.insert(key, v.clone());
        }
    }
}

fn put_record(
    row: &mut HashMap<String, Value>,
    extra: &mut Map<String, Value>,
    prefix: &str,
    record: &Map<String, Value>,
    columns: &[(String, String)],
) {
    let mut fields = BTreeMap::new();
    flatten(record, "", &mut fields);
    for (col, src) in columns {
        let val = fields.remove(src).unwrap_or(Value::Null);
        row.insert(format!("{prefix}{col}"), val);
    }
    if !fields.is_empty() {
        let key = prefix.trim_end_matches('_');
        let key = if key.is_empty() { "telemetry" } else { key };
        let m: Map<String, Value> = fields.into_iter().collect();
        extra.insert(key.to_string(), Value::Object(m));
    }
}

fn item_identity(kind: &str, item: &Map<String, Value>) -> Option<String> {
    match kind {
        "cores" | "threads" | "packages" => {
            let id = match item.get("id")? {
                Value::Number(n) => n.to_string(),
                Value::String(s) => s.clone(),
                _ => return None,
            };
            if !id.bytes().all(|b| b.is_ascii_digit() || b == b':') || id.is_empty() {
                return None;
            }
            if kind == "cores" && !id.contains(':')
                && let Some(pkg) = item.get("package").and_then(Value::as_i64)
            {
                return Some(format!("{pkg}:{id}"));
            }
            Some(id)
        }
        "gpus" => item
            .get("pci")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_ascii_lowercase),
        "fans" => {
            let name = item.get("name").and_then(Value::as_str).filter(|s| !s.is_empty())?;
            let src = item.get("source").and_then(Value::as_str).unwrap_or("");
            Some(format!("{src}\0{name}"))
        }
        "batteries" => item
            .get("name")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        _ => {
            let zone = item.get("zone").and_then(Value::as_str).filter(|s| !s.is_empty())?;
            let name = item.get("name").and_then(Value::as_str).filter(|s| !s.is_empty())?;
            let pkg = item.get("package").and_then(Value::as_i64).map(|n| n.to_string()).unwrap_or_default();
            let dom = item.get("domain").and_then(Value::as_str).unwrap_or("");
            Some(format!("{zone}\0{pkg}\0{dom}\0{name}"))
        }
    }
}

struct Group {
    kind: &'static str,
    columns: Vec<(String, String)>,
    slots: HashMap<String, String>,
    prefixes: Vec<String>,
}

impl Group {
    fn new(kind: &'static str, prefix: &str, columns: Vec<(String, String)>, initial: &[Value], reserve: usize) -> Self {
        let mut g = Self {
            kind,
            columns,
            slots: HashMap::new(),
            prefixes: Vec::new(),
        };
        if reserve > 0 {
            for i in 0..initial.len().max(reserve) {
                g.prefixes.push(format!("{prefix}{i}_"));
            }
            g.bind(initial);
        } else {
            for item in initial {
                let Some(obj) = item.as_object() else { continue };
                let Some(ident) = item_identity(kind, obj) else { continue };
                let id_str = match obj.get("id") {
                    Some(Value::Number(n)) => n.to_string(),
                    Some(Value::String(s)) => s.clone(),
                    _ => continue,
                };
                let label = format!("{prefix}{id_str}_");
                if !g.slots.contains_key(&ident) && !g.prefixes.contains(&label) {
                    g.slots.insert(ident, label.clone());
                    g.prefixes.push(label);
                }
            }
        }
        g
    }

    fn bind(&mut self, items: &[Value]) -> (Vec<Option<String>>, HashMap<String, usize>) {
        let idents: Vec<Option<String>> = items
            .iter()
            .map(|v| v.as_object().and_then(|o| item_identity(self.kind, o)))
            .collect();
        let mut counts: HashMap<String, usize> = HashMap::new();
        for id in idents.iter().flatten() {
            *counts.entry(id.clone()).or_insert(0) += 1;
        }
        for id in idents.iter().flatten() {
            if counts.get(id) == Some(&1)
                && !self.slots.contains_key(id)
                && self.slots.len() < self.prefixes.len()
            {
                let pref = self.prefixes[self.slots.len()].clone();
                self.slots.insert(id.clone(), pref);
            }
        }
        (idents, counts)
    }

    fn put(&mut self, row: &mut HashMap<String, Value>, extra: &mut Map<String, Value>, items: &[Value]) {
        let (idents, counts) = self.bind(items);
        for (item, ident) in items.iter().zip(idents.into_iter()) {
            let bound = ident
                .as_ref()
                .filter(|id| counts.get(*id) == Some(&1))
                .and_then(|id| self.slots.get(id));
            match (bound, item.as_object()) {
                (Some(pref), Some(obj)) => put_record(row, extra, pref, obj, &self.columns),
                _ => {
                    extra
                        .entry(self.kind.to_string())
                        .or_insert_with(|| Value::Array(Vec::new()))
                        .as_array_mut()
                        .unwrap()
                        .push(item.clone());
                }
            }
        }
    }
}

fn normalize_devices(devices: Option<&Map<String, Value>>) -> Map<String, Value> {
    let mut out = devices.cloned().unwrap_or_default();
    if let Some(primary) = out.remove("battery").filter(|v| !v.is_null()) {
        if let Some(name) = primary.get("name").cloned() {
            out.insert("primary_battery_name".into(), name);
        }
        let bats = out.get("batteries").and_then(Value::as_array);
        if bats.is_none_or(Vec::is_empty) {
            out.insert("batteries".into(), Value::Array(vec![primary]));
        } else if !bats.unwrap().contains(&primary) {
            out.insert("primary_battery".into(), primary);
        }
    }
    out
}

fn format_cell(key: &str, value: Option<&Value>) -> String {
    let Some(val) = value else {
        return String::new();
    };
    match val {
        Value::Null => String::new(),
        Value::Bool(b) => if *b { "True".into() } else { "False".into() },
        Value::Number(n) => {
            if key.ends_with("_raw")
                && let Some(u) = n.as_u64()
            {
                return format!("0x{u:08X}");
            }
            n.to_string()
        }
        Value::Array(arr) => {
            if key.ends_with("limits") || key.ends_with("_active") || key.ends_with("_logged") {
                let s = arr
                    .iter()
                    .map(|v| v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string()))
                    .collect::<Vec<_>>()
                    .join(" | ");
                sanitize_string(&s)
            } else {
                sanitize_string(&serde_json::to_string(arr).unwrap_or_default())
            }
        }
        Value::Object(obj) => sanitize_string(&serde_json::to_string(obj).unwrap_or_default()),
        Value::String(s) => sanitize_string(s),
    }
}

fn sanitize_string(raw: &str) -> String {
    let mut s = raw.to_string();
    for ch in raw.chars() {
        if ch.is_whitespace() || ch.is_control() {
            continue;
        }
        if matches!(ch, '=' | '+' | '-' | '@') {
            s.insert(0, '\'');
        }
        break;
    }
    s.replace('\r', "\\r")
        .replace('\n', "\\n")
        .replace('\t', "\\t")
        .replace('\0', "\\0")
}

fn csv_escape(cell: &str) -> String {
    if cell.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", cell.replace('"', "\"\""))
    } else {
        cell.to_string()
    }
}

pub struct Recorder {
    pub fieldnames: Vec<String>,
    processors: Vec<Group>,
    peripherals: Vec<Group>,
    summary_cols: Vec<(String, String)>,
    cpu_cols: Vec<(String, String)>,
    device_cols: Vec<(String, String)>,
    writer: BufWriter<File>,
}

impl Recorder {
    pub fn new(
        path: &Path,
        sample: &Map<String, Value>,
        devices: Option<&Map<String, Value>>,
    ) -> Result<Self, String> {
        let dev = normalize_devices(devices);
        fn arr<'a>(m: &'a Map<String, Value>, k: &str) -> &'a [Value] {
            m.get(k).and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[])
        }

        let processors = vec![
            Group::new("cores", "core", core_cols(), arr(sample, "cores"), 0),
            Group::new("threads", "thread", thread_cols(), arr(sample, "threads"), 0),
            Group::new("packages", "package", package_cols(), arr(sample, "packages"), 0),
            Group::new("power_limits", "power_limit", constraint_cols(), arr(sample, "power_limits"), 2),
        ];
        let peripherals = vec![
            Group::new("gpus", "gpu", gpu_cols(), arr(&dev, "gpus"), 2),
            Group::new("batteries", "battery", battery_cols(), arr(&dev, "batteries"), 1),
            Group::new("fans", "fan", fan_cols(), arr(&dev, "fans"), 2),
        ];
        let sum_cols = summary_cols();
        let cpu_cols = cpu_dev_cols();
        let device_cols = device_cols();

        let mut names: Vec<String> = LOG_FIELDS.iter().map(|&s| s.to_string()).collect();
        for pref in &processors[0].prefixes {
            for &k in LEGACY_CORE {
                names.push(format!("{pref}{k}"));
            }
        }
        for (k, _) in &sum_cols {
            if !LOG_FIELDS.contains(&k.as_str()) {
                names.push(k.clone());
            }
        }
        for group in processors.iter().chain(peripherals.iter()) {
            for pref in &group.prefixes {
                for (k, _) in &group.columns {
                    if group.kind != "cores" || !LEGACY_CORE.contains(&k.as_str()) {
                        names.push(format!("{pref}{k}"));
                    }
                }
            }
        }
        for (k, _) in &cpu_cols {
            names.push(format!("cpu_{k}"));
        }
        for (k, _) in &device_cols {
            names.push(format!("device_{k}"));
        }
        names.push("extra_json".into());

        let file = File::create(path).map_err(|e| e.to_string())?;
        let mut writer = BufWriter::new(file);
        writer.write_all(&[0xEF, 0xBB, 0xBF]).map_err(|e| e.to_string())?;
        let header = names.iter().map(|s| csv_escape(s)).collect::<Vec<_>>().join(",");
        writeln!(writer, "{header}").map_err(|e| e.to_string())?;
        writer.flush().map_err(|e| e.to_string())?;

        Ok(Self {
            fieldnames: names,
            processors,
            peripherals,
            summary_cols: sum_cols,
            cpu_cols,
            device_cols,
            writer,
        })
    }

    pub fn write(
        &mut self,
        sample: &Map<String, Value>,
        devices: Option<&Map<String, Value>>,
    ) -> Result<(), String> {
        let mut row: HashMap<String, Value> = HashMap::new();
        let mut extra = Map::new();
        let mut telemetry = sample.clone();
        let mut dev = normalize_devices(devices);

        for group in &mut self.processors {
            let items = telemetry
                .remove(group.kind)
                .and_then(|v| v.as_array().cloned())
                .unwrap_or_default();
            group.put(&mut row, &mut extra, &items);
        }
        for group in &mut self.peripherals {
            let items = dev
                .remove(group.kind)
                .and_then(|v| v.as_array().cloned())
                .unwrap_or_default();
            group.put(&mut row, &mut extra, &items);
        }
        put_record(&mut row, &mut extra, "", &telemetry, &self.summary_cols);
        let cpu_obj = dev
            .remove("cpu")
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default();
        put_record(&mut row, &mut extra, "cpu_", &cpu_obj, &self.cpu_cols);
        put_record(&mut row, &mut extra, "device_", &dev, &self.device_cols);
        if !extra.is_empty() {
            row.insert("extra_json".into(), Value::Object(extra));
        }

        let line = self
            .fieldnames
            .iter()
            .map(|k| csv_escape(&format_cell(k, row.get(k))))
            .collect::<Vec<_>>()
            .join(",");
        writeln!(self.writer, "{line}").map_err(|e| e.to_string())?;
        self.writer.flush().map_err(|e| e.to_string())?;
        Ok(())
    }
}
