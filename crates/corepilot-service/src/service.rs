// SPDX-License-Identifier: GPL-3.0-only
//! CorePilot single-owner service state machine (protocol v2 compatible).

use crate::session::{Session, restore_patch};
use corepilot_automation::{Engine, check_policy, check_string, idle_policy, running};
use corepilot_hw::peripherals::Peripherals;
use corepilot_hw::power_owner::PowerOwner;
use corepilot_hw::telemetry::Telemetry;
use corepilot_hw::{bios_registers, board_inventory, controller, dell, firmware, gpu_boost, gpu_target, memory_rom, memory_timing};
use corepilot_protocol::{
    MAX_LINE_BYTES, encode_line, expected, field_name_zh, is_mode_control, json_eq, mode_diff,
    mode_patch, overlay_map, snapshot, store_json_atomic,
};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub fn include_firmware(mut data: Map<String, Value>) -> Map<String, Value> {
    let fw = firmware::read_settings();
    for (k, v) in fw {
        data.insert(k, v);
    }
    data
}

pub fn full_settings() -> Map<String, Value> {
    include_firmware(controller::read_settings(None))
}

pub fn read_board() -> Map<String, Value> {
    let mut board = board_inventory::read();
    if let Some(timing) = memory_timing::read() {
        board.insert("memory_timing".into(), timing);
    }
    let val = Value::Object(board.clone());
    if encode_line(&val).is_ok_and(|b| b.len() <= MAX_LINE_BYTES) {
        board
    } else {
        Map::new()
    }
}

pub fn local_minute_of_day() -> i64 {
    unsafe {
        let now = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&now, &mut tm);
        (tm.tm_hour as i64) * 60 + (tm.tm_min as i64)
    }
}

pub struct OutgoingEvent {
    pub client_id: u64,
    pub packet: Vec<u8>,
}

pub struct Service {
    pub uid: u32,
    pub path: PathBuf,
    pub sentinel: PathBuf,
    pub program_path: Option<PathBuf>,
    pub program: Option<Map<String, Value>>,
    pub session: Session,
    pub owner: Option<u64>,
    pub clients: HashSet<u64>,
    pub profile_watchers: HashSet<u64>,
    pub power: Arc<PowerOwner>,
    pub power_clients: HashSet<u64>,
    pub owned: bool,
    pub holds: HashMap<u64, Instant>,
    pub meter: Telemetry,
    pub devices: Peripherals,
    pub revision: u64,
    pub active: String,
    pub candidate: String,
    pub candidate_controls: Map<String, Value>,
    pub watched: BTreeMap<String, Value>,
    pub changed: Vec<String>,
    pub next_check: Option<Instant>,
    pub reason: String,
    pub issue: String,
    pub rule: String,
    pub policy: Map<String, Value>,
    pub engine: Engine,
    pub retry_time: Option<Instant>,
    pub failed: Option<(isize, String)>,
    pub stopping: bool,
    pub origin: Instant,
}

impl Service {
    pub fn new(uid: u32, root: &Path, runtime: Option<&Path>, power: Arc<PowerOwner>) -> Self {
        let path = root.join(format!("automation-{uid}.json"));
        let sentinel = root.join(format!("applying-{uid}"));
        let program_path = runtime.map(|r| r.join(format!("program-{uid}.json")));
        let mut policy = idle_policy();
        let mut issue = String::new();

        if path.exists() {
            match fs::read_to_string(&path)
                .map_err(|e| e.to_string())
                .and_then(|s| serde_json::from_str::<Value>(&s).map_err(|e| e.to_string()))
                .and_then(|v| {
                    check_policy(&v, controller::validate)?;
                    Ok(v.as_object().unwrap().clone())
                }) {
                Ok(p) => policy = p,
                Err(e) => issue = format!("规则未加载，{e}"),
            }
        }
        if sentinel.exists() {
            policy.insert("enabled".into(), Value::Bool(false));
            issue = "上次自动切换未完成，已暂停规则".into();
        }
        let engine = Engine::new(policy.clone(), true);
        let mut program = None;
        if let Some(ref pp) = program_path
            && pp.exists()
        {
            let load_res: Result<Map<String, Value>, String> = (|| {
                let raw = fs::read_to_string(pp).map_err(|e| e.to_string())?;
                let val: Value = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
                let obj = val.as_object().ok_or_else(|| "格式无效".to_string())?;
                check_string(obj.get("name"), 24, true)?;
                for key in ["original", "applied"] {
                    let sub = obj.get(key).and_then(Value::as_object).ok_or_else(|| key.to_string())?;
                    if !sub.is_empty() {
                        controller::validate(sub)?;
                    }
                }
                let orig = obj["original"].as_object().unwrap();
                let appl = obj["applied"].as_object().unwrap();
                if !json_eq(&Value::Object(expected(appl, orig)), &Value::Object(appl.clone())) {
                    return Err("参数不匹配".into());
                }
                Ok(obj.clone())
            })();
            match load_res {
                Ok(p) => program = Some(p),
                Err(e) => issue = format!("无法读取程序启动前的设置，{e}"),
            }
        }

        Self {
            uid,
            path,
            sentinel,
            program_path,
            program,
            session: Session::new(),
            owner: None,
            clients: HashSet::new(),
            profile_watchers: HashSet::new(),
            power,
            power_clients: HashSet::new(),
            owned: false,
            holds: HashMap::new(),
            meter: Telemetry::new(),
            devices: Peripherals::new(),
            revision: 0,
            active: String::new(),
            candidate: String::new(),
            candidate_controls: Map::new(),
            watched: BTreeMap::new(),
            changed: Vec::new(),
            next_check: None,
            reason: String::new(),
            issue,
            rule: String::new(),
            policy,
            engine,
            retry_time: None,
            failed: None,
            stopping: false,
            origin: Instant::now(),
        }
    }

    pub fn blocked(&self) -> bool {
        !self.holds.is_empty()
            || (self.session.pending.is_some() && (!self.session.fan_override || self.session.restoring))
    }

    fn notice(&self) -> String {
        if self.changed.is_empty() {
            String::new()
        } else {
            let names: Vec<&str> = self.changed.iter().map(|k| field_name_zh(k)).collect();
            format!("下列设置与方案不一致或暂时无法读取，{}", names.join("、"))
        }
    }

    pub fn status(&self) -> Value {
        let rules_len = self
            .policy
            .get("rules")
            .and_then(Value::as_array)
            .map(Vec::len)
            .unwrap_or(0);
        let issue = if !self.issue.is_empty() {
            self.issue.clone()
        } else {
            self.notice()
        };
        json!({
            "enabled": self.policy.get("enabled").and_then(Value::as_bool).unwrap_or(false),
            "active": self.active,
            "rule": self.rule,
            "reason": self.reason,
            "issue": issue,
            "revision": self.revision,
            "held": self.blocked(),
            "program_active": self.program.is_some(),
            "count": rules_len,
            "power_owner": self.power.status(),
        })
    }

    pub fn power_reply(&self, extra: Map<String, Value>) -> Map<String, Value> {
        let status = self.status();
        let po = status["power_owner"].clone();
        let mut out = extra;
        out.insert("service".into(), status);
        out.insert("power_owner".into(), po);
        out
    }

    pub fn pending_reply(&self, client_id: Option<u64>) -> Map<String, Value> {
        let is_owner = client_id.is_some() && self.owner == client_id;
        let mut out = Map::new();
        out.insert("pending".into(), Value::Bool(is_owner));
        if is_owner && self.session.fan_override {
            out.insert("fan_override".into(), Value::Bool(true));
            match self.session.deadline {
                None => {
                    out.insert("seconds".into(), Value::from(0));
                    out.insert("unlimited".into(), Value::Bool(true));
                }
                Some(dl) => {
                    let rem = dl.saturating_duration_since(Instant::now()).as_secs_f64();
                    out.insert("seconds".into(), Value::from(rem));
                }
            }
            if self.session.restoring {
                out.insert("recovery_only".into(), Value::Bool(true));
            }
        }
        out
    }

    fn track(&mut self, settings: &Map<String, Value>) {
        self.watched.clear();
        if settings.get("dell_profile").and_then(Value::as_str) == Some("performance") {
            for (k, v) in snapshot(settings) {
                if is_mode_control(&k) {
                    self.watched.insert(k, v);
                }
            }
        }
        self.changed.clear();
        self.next_check = None;
    }

    fn check_controls(&mut self, now: Instant) {
        if self.watched.is_empty() || self.next_check.is_some_and(|t| now < t) {
            return;
        }
        self.next_check = Some(now + Duration::from_secs(5));
        let query: Map<String, Value> = self
            .watched
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let current = controller::read_settings(Some(&query));
        let changed: Vec<String> = self
            .watched
            .iter()
            .filter(|(k, v)| current.get(*k).is_none_or(|c| !json_eq(c, v)))
            .map(|(k, _)| k.clone())
            .collect();
        if changed != self.changed {
            self.changed = changed;
            self.revision += 1;
            if !self.changed.is_empty() {
                log::warn!("{}", self.notice());
            }
        }
    }

    fn save_program(&mut self, state: Option<Map<String, Value>>) {
        if self.program == state {
            return;
        }
        self.program = state.clone();
        if let Some(ref pp) = self.program_path {
            match state {
                None => {
                    let _ = fs::remove_file(pp);
                }
                Some(ref data) => {
                    if let Err(e) = store_json_atomic(pp, &Value::Object(data.clone())) {
                        log::error!("Could not update the current program's settings in /run: {e}");
                    }
                }
            }
        }
    }

    pub fn configure(&mut self, policy_val: &Value) -> Result<Value, String> {
        check_policy(policy_val, controller::validate)?;
        let policy = policy_val.as_object().unwrap().clone();
        if self.policy != policy || self.sentinel.exists() {
            store_json_atomic(&self.path, policy_val).map_err(|e| e.to_string())?;
            self.policy = policy.clone();
            let enabled = policy.get("enabled").and_then(Value::as_bool).unwrap_or(false);
            let restore_on_exit = policy
                .get("restore_on_exit")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if enabled && !restore_on_exit {
                self.save_program(None);
            }
            self.engine = Engine::new(policy, true);
            self.failed = None;
            self.retry_time = None;
            let _ = fs::remove_file(&self.sentinel);
            self.issue.clear();
            self.rule.clear();
        }
        Ok(self.status())
    }

    fn apply_profile(
        &mut self,
        patch: &Map<String, Value>,
        exp: &Map<String, Value>,
    ) -> Result<Map<String, Value>, String> {
        let mut req = Map::new();
        req.insert("op".into(), Value::String("apply".into()));
        req.insert("patch".into(), Value::Object(patch.clone()));
        req.insert("expected".into(), Value::Object(exp.clone()));
        let res = self.session.handle(&req, self.stopping)?;
        let mut keep_req = Map::new();
        keep_req.insert("op".into(), Value::String("keep".into()));
        self.session.handle(&keep_req, self.stopping)?;
        let mut out = Map::new();
        out.insert("kept".into(), Value::Bool(true));
        out.insert("settings".into(), res["settings"].clone());
        out.insert("previous".into(), res["previous"].clone());
        Ok(out)
    }

    pub fn recover(&mut self) -> Result<Map<String, Value>, String> {
        if self.session.pending.is_none() {
            return Ok(Map::new());
        }
        let fan_override = self.session.fan_override;
        let res = self.session.restore_reply();
        if self.session.pending.is_none() {
            self.owner = None;
        }
        let mut reply = res.map_err(|e| e.message().to_string())?;
        if fan_override {
            reply.insert("fan_override".into(), Value::Bool(true));
        }
        if let Some(Value::Object(settings)) = reply.remove("settings") {
            reply.insert("settings".into(), Value::Object(include_firmware(settings)));
        }
        if let Some(err) = reply.get("error").and_then(Value::as_str) {
            self.issue = err.to_string();
        }
        Ok(reply)
    }

    pub fn request(
        &mut self,
        client_id: u64,
        msg: &Map<String, Value>,
    ) -> Result<Map<String, Value>, String> {
        if self.stopping {
            return Err("服务正在退出".into());
        }
        let Some(op) = msg.get("op").and_then(Value::as_str) else {
            return Err("请求无效".into());
        };
        match op {
            "watch_profiles" => {
                if !self.clients.contains(&client_id) || msg.len() != 1 {
                    return Err("只能从已验证的连接订阅方案切换通知".into());
                }
                self.profile_watchers.insert(client_id);
                return Ok(Map::new());
            }
            "inventory" => {
                if msg.len() != 1 || !self.clients.contains(&client_id) {
                    return Err("只能从已验证的连接读取本机设备信息".into());
                }
                let mut m = Map::new();
                m.insert("board".into(), Value::Object(read_board()));
                return Ok(m);
            }
            "ru_guide" => {
                if msg.len() != 1 || !self.clients.contains(&client_id) {
                    return Err("只能从已验证的连接核对本机 BIOS，不能指定路径或偏移。".into());
                }
                return memory_rom::live();
            }
            "bios_ifr" => {
                if msg.len() != 2 || !self.clients.contains(&client_id) {
                    return Err("IFR 请求无效".into());
                }
                let page = msg.get("page").and_then(Value::as_u64).ok_or("IFR 页码无效")?;
                return memory_rom::ifr_page(page);
            }
            "bios_registers" => {
                if msg.len() != 1 || !self.clients.contains(&client_id) {
                    return Err("只能从已验证的连接读取本机 BIOS 寄存器".into());
                }
                let mut m = Map::new();
                m.insert("registers".into(), Value::Object(bios_registers::read()));
                return Ok(m);
            }
            "read" => {
                let mut m = Map::new();
                m.insert("settings".into(), Value::Object(full_settings()));
                m.insert("service".into(), self.status());
                return Ok(m);
            }
            "status" => return Ok(self.power_reply(Map::new())),
            "hold" => {
                match msg.get("value").and_then(Value::as_bool) {
                    Some(true) => {
                        self.holds.insert(client_id, Instant::now() + Duration::from_secs(15));
                    }
                    Some(false) => {
                        self.holds.remove(&client_id);
                    }
                    None => return Err("暂停状态无效".into()),
                }
                let mut m = Map::new();
                m.insert("service".into(), self.status());
                return Ok(m);
            }
            "configure" => {
                let Some(policy) = msg.get("policy") else {
                    return Err("自动切换配置格式无效".into());
                };
                let status = self.configure(policy)?;
                let mut m = Map::new();
                m.insert("service".into(), status);
                return Ok(m);
            }
            _ => {}
        }

        if self.owner.is_some() && self.owner != Some(client_id) {
            return Err("另一个窗口正在等待确认".into());
        }
        if op == "firmware" || op == "initialize_rgb" {
            if self.session.pending.is_some() || msg.get("confirmed").and_then(Value::as_bool) != Some(true) {
                return Err("请先完成确认".into());
            }
            if op == "firmware" {
                let Some(patch) = msg.get("patch").and_then(Value::as_object) else {
                    return Err("固件参数为空或含有不支持的项目".into());
                };
                firmware::validate(patch)?;
                let current = firmware::read_settings();
                let opts = current.get("fw_options").and_then(Value::as_object);
                let has_unknown = patch.keys().any(|k| !opts.is_some_and(|o| o.contains_key(k)));
                let exp_match = msg
                    .get("expected")
                    .is_some_and(|e| json_eq(&Value::Object(expected(&current, patch)), e));
                if has_unknown || !exp_match {
                    return Err("固件状态已改变，请重新读取后确认".into());
                }
                firmware::apply_settings(patch)?;
                self.devices.invalidate_supply();
            } else {
                let Some(rgb) = msg.get("rgb") else {
                    return Err("请指定四个灯区和 0 至 100 的灯效亮度".into());
                };
                dell::initialize_rgb(rgb, true)?;
            }
            self.revision += 1;
            self.active.clear();
            self.track(&Map::new());
            self.reason = if op == "firmware" {
                "固件设置已更新".into()
            } else {
                "已发送键盘灯效".into()
            };
            self.issue.clear();
            let mut m = Map::new();
            m.insert("settings".into(), Value::Object(full_settings()));
            m.insert("service".into(), self.status());
            return Ok(m);
        }

        if !matches!(op, "apply" | "activate_profile" | "fan_override" | "keep" | "revert") {
            return Err("未知操作".into());
        }
        if matches!(op, "activate_profile" | "fan_override")
            && (!self.power_clients.contains(&client_id) || !self.power.is_active())
        {
            return Err("请先通过当前连接接管系统电源管理".into());
        }
        if matches!(op, "apply" | "activate_profile") {
            if op == "activate_profile" {
                let ok_keys = msg.len() == 4
                    && msg.contains_key("op")
                    && msg.contains_key("name")
                    && msg.contains_key("patch")
                    && msg.contains_key("expected");
                if !ok_keys {
                    return Err("请求无效".into());
                }
            }
            let default_name = Value::String(String::new());
            let name = check_string(Some(msg.get("name").unwrap_or(&default_name)), 24, op == "apply")?;
            if self.owner.is_some() {
                return Err("已有待确认的设置".into());
            }
            self.candidate = name;
        } else if op == "fan_override" {
            if self.session.pending.is_some() && self.owner != Some(client_id) {
                return Err("请等待当前设置恢复".into());
            }
        } else if self.owner != Some(client_id) {
            return Err("没有可确认的设置".into());
        }

        let fan_override = op == "fan_override" || self.session.fan_override;
        let res = match op {
            "fan_override" => self.session.override_fans(msg, self.stopping),
            "activate_profile" => {
                let patch = msg.get("patch").and_then(Value::as_object).ok_or_else(|| "请求无效".to_string())?;
                let exp = msg.get("expected").and_then(Value::as_object).ok_or_else(|| "请求无效".to_string())?;
                self.apply_profile(patch, exp)
            }
            _ => self.session.handle(msg, self.stopping),
        };
        self.owner = if self.session.pending.is_some() {
            Some(client_id)
        } else {
            None
        };
        let mut reply = res?;
        if matches!(op, "apply" | "activate_profile")
            && let Some(Value::Object(settings)) = reply.get("settings")
        {
            self.candidate_controls = settings.clone();
        }
        if matches!(op, "keep" | "activate_profile") {
            self.save_program(None);
            let controls = self.candidate_controls.clone();
            self.track(&controls);
            self.active = self.candidate.clone();
            self.rule.clear();
            self.issue.clear();
            self.reason = "手动应用".into();
            self.failed = None;
            self.revision += 1;
        }
        if let Some(Value::Object(settings)) = reply.remove("settings") {
            reply.insert("settings".into(), Value::Object(include_firmware(settings)));
        }
        if fan_override {
            reply.insert("fan_override".into(), Value::Bool(true));
        }
        reply.insert("service".into(), self.status());
        Ok(reply)
    }

    fn end_fan_override(&mut self, events: &mut Vec<OutgoingEvent>) -> bool {
        let writer = self.owner;
        let reply = match self.recover() {
            Ok(r) => r,
            Err(exc) => {
                self.issue = format!("风扇恢复失败，{exc}").chars().take(460).collect();
                let mut m = self.pending_reply(writer);
                m.insert("error".into(), Value::String(self.issue.clone()));
                m
            }
        };
        if let Some(cid) = writer {
            let mut pkt = reply;
            pkt.insert("op".into(), Value::String("timeout".into()));
            pkt.insert("switching_profile".into(), Value::Bool(true));
            if let Ok(bytes) = encode_line(&Value::Object(pkt)) {
                events.push(OutgoingEvent { client_id: cid, packet: bytes });
            }
        }
        self.session.pending.is_none()
    }

    pub fn transition(&mut self, index: isize, mut name: String, events: &mut Vec<OutgoingEvent>) -> bool {
        let rules = self
            .policy
            .get("rules")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        self.rule = if index < 0 {
            String::new()
        } else {
            let r = rules.get(index as usize).and_then(Value::as_object);
            let rname = r.and_then(|o| o.get("name")).and_then(Value::as_str).unwrap_or("");
            if !rname.is_empty() {
                rname.to_string()
            } else {
                format!("规则 {}", index + 1)
            }
        };
        let entering = self
            .policy
            .get("restore_on_exit")
            .and_then(Value::as_bool)
            .unwrap_or(false)
            && index >= 0
            && rules
                .get(index as usize)
                .and_then(Value::as_object)
                .and_then(|r| r.get("program"))
                .and_then(Value::as_str)
                .is_some_and(|s| !s.is_empty());
        let returning = self.program.is_some() && !entering;

        if name.is_empty() && !returning {
            let _ = gpu_boost::restore();
            return true;
        }
        if self.session.fan_override {
            if name == self.active && !returning {
                self.reason = if self.rule.is_empty() { "默认方案".into() } else { self.rule.clone() };
                return true;
            }
            if !self.end_fan_override(events) {
                return false;
            }
        }

        if let Ok(f) = OpenOptions::new().create(true).write(true).truncate(false).open(&self.sentinel) {
            let _ = f.set_permissions(fs::Permissions::from_mode(0o600));
        }

        let res: Result<(bool, Map<String, Value>, String, String, Vec<String>), String> = (|| {
            let old = controller::read_settings(None);
            let mut desired = if !name.is_empty() {
                self.policy
                    .get("profiles")
                    .and_then(Value::as_object)
                    .and_then(|p| p.get(&name))
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default()
            } else {
                Map::new()
            };
            let mut warnings = Vec::new();
            if returning
                && let Some(ref prog) = self.program
            {
                let orig = prog["original"].as_object().unwrap();
                let appl = prog["applied"].as_object().unwrap();
                let (restore, w) = restore_patch(orig, appl, &old, None);
                warnings = w;
                desired = overlay_map(&restore, &desired);
            }
            let changes = if !name.is_empty() {
                mode_diff(&old, &desired)?
            } else {
                corepilot_protocol::diff(&old, &desired)?
            };
            let patch = mode_patch(&old, &desired, &changes);
            let mut settings = old.clone();
            let mut prev = Map::new();
            if !patch.is_empty() {
                let exp = expected(&old, &patch);
                let reply = self.apply_profile(&patch, &exp)?;
                settings = reply["settings"].as_object().unwrap().clone();
                prev = reply["previous"].as_object().unwrap().clone();
            }
            let mut reason = if self.rule.is_empty() { "默认方案".into() } else { self.rule.clone() };
            if entering {
                let state = self.program.clone().unwrap_or_else(|| {
                    json!({"name": self.active, "original": {}, "applied": {}})
                        .as_object()
                        .unwrap()
                        .clone()
                });
                let st_orig = state["original"].as_object().unwrap();
                let st_appl = state["applied"].as_object().unwrap();
                for (key, other) in [("epp", "epp_value"), ("epp_value", "epp")] {
                    if prev.contains_key(key) && st_orig.contains_key(other) {
                        prev.remove(key);
                        prev.insert(other.into(), st_orig[other].clone());
                        break;
                    }
                }
                let new_orig = overlay_map(&prev, st_orig);
                let new_appl = overlay_map(st_appl, &expected(&settings, &prev));
                let mut new_prog = Map::new();
                new_prog.insert("name".into(), state["name"].clone());
                new_prog.insert("original".into(), Value::Object(new_orig));
                new_prog.insert("applied".into(), Value::Object(new_appl));
                self.save_program(Some(new_prog));
            } else if returning {
                if name.is_empty() {
                    if warnings.is_empty() {
                        name = self
                            .program
                            .as_ref()
                            .and_then(|p| p.get("name"))
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                    }
                    reason = "程序已退出".into();
                }
                self.save_program(None);
            }
            let announce = name != self.active
                && (!self.active.is_empty() || !patch.is_empty() || !self.rule.is_empty() || returning);
            Ok((announce, settings, name.clone(), reason, warnings))
        })();

        match res {
            Ok((announce, settings, final_name, reason, warnings)) => {
                self.track(&settings);
                self.active = final_name;
                self.reason = reason;
                self.issue = warnings.join("。");
                self.revision += 1;
                log::info!("Applied profile {:?}", self.active);
                let _ = fs::remove_file(&self.sentinel);
                if announce && !self.profile_watchers.is_empty() {
                    let pkt = json!({"op": "profile_changed", "service": self.status()});
                    if let Ok(bytes) = encode_line(&pkt) {
                        for &cid in &self.profile_watchers {
                            events.push(OutgoingEvent { client_id: cid, packet: bytes.clone() });
                        }
                    }
                }
                true
            }
            Err(exc) => {
                let target_label = if name.is_empty() { "原设置" } else { &name };
                self.issue = format!("自动应用 {target_label} 失败，{exc}")
                    .chars()
                    .take(460)
                    .collect();
                log::warn!("{}", self.issue);
                let _ = self.recover();
                let _ = fs::remove_file(&self.sentinel);
                false
            }
        }
    }

    pub fn tick(&mut self, now: Instant, events: &mut Vec<OutgoingEvent>) {
        self.holds.retain(|_, &mut until| now < until);
        if !self.power.is_active() {
            if self.owned {
                let _ = gpu_boost::restore();
                let _ = gpu_target::restore();
                self.owned = false;
                self.track(&Map::new());
                self.engine = Engine::new(self.policy.clone(), true);
                self.active.clear();
                self.rule.clear();
                self.reason.clear();
                self.failed = None;
            }
            return;
        }
        self.owned = true;
        if self.owner.is_none() && self.holds.is_empty() {
            self.check_controls(now);
        }
        let enabled = self
            .policy
            .get("enabled")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if self.blocked() || !enabled {
            self.engine.retain_latched_since();
            return;
        }
        let rules = self
            .policy
            .get("rules")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let mut names = BTreeSet::new();
        let mut needs_cpu = false;
        let mut needs_gpu = false;
        for r in rules {
            if r.get("enabled").and_then(Value::as_bool) == Some(false) {
                continue;
            }
            if let Some(prog) = r.get("program").and_then(Value::as_str)
                && !prog.is_empty()
            {
                names.insert(prog.to_string());
            }
            if r.get("power").and_then(Value::as_str).is_some_and(|p| p != "any") {
                needs_cpu = true;
            }
            if let Some(metric) = r.get("metric").and_then(Value::as_str)
                && !metric.is_empty()
            {
                if matches!(metric, "gpu" | "gpu_load") {
                    needs_gpu = true;
                } else {
                    needs_cpu = true;
                }
            }
        }
        if self.session.fan_override && self.engine.active.is_none() && names.is_empty() && self.program.is_none() {
            return;
        }
        let programs = if names.is_empty() {
            BTreeSet::new()
        } else {
            running(self.uid, &names)
        };
        let mut values = if needs_cpu {
            self.meter.sample().as_object().cloned().unwrap_or_default()
        } else {
            Map::new()
        };
        if needs_gpu {
            let devs = self.devices.sample_for_rules();
            if let Some(gpus) = devs.get("gpus").and_then(Value::as_array) {
                for (k, src) in [("gpu", "temp"), ("gpu_load", "load")] {
                    let max_val = gpus
                        .iter()
                        .filter_map(|g| g.get(src).and_then(Value::as_f64))
                        .reduce(f64::max);
                    values.insert(k.into(), max_val.map(Value::from).unwrap_or(Value::Null));
                }
            }
        }
        let minute = local_minute_of_day();
        let elapsed = now.saturating_duration_since(self.origin).as_secs_f64();
        let target = match self.engine.evaluate(&values, &programs, minute, elapsed) {
            Some(t) => Some(t),
            None => {
                if let Some(ref f) = self.failed
                    && self.retry_time.is_none_or(|rt| now >= rt)
                {
                    Some(f.clone())
                } else {
                    None
                }
            }
        };
        let Some((idx, name)) = target else { return };
        self.failed = None;
        if !self.transition(idx, name.clone(), events) {
            self.failed = Some((idx, name));
            self.retry_time = Some(now + Duration::from_secs(30));
        }
    }
}
