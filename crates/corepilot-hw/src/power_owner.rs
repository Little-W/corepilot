// SPDX-License-Identifier: GPL-3.0-only
//! Pause conflicting system power profile daemons while a CorePilot client holds ownership.

use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io::Write;
use std::os::unix::fs::{MetadataExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const ACTIVATABLE: &[&str] = &[
    "power-profiles-daemon.service",
    "tuned-ppd.service",
    "tlp-pd.service",
];
const UNITS: &[&str] = &[
    "power-profiles-daemon.service",
    "tuned-ppd.service",
    "tlp-pd.service",
    "tuned.service",
    "tlp.service",
    "auto-cpufreq.service",
];

pub fn systemctl(args: &[&str]) -> Result<String, String> {
    let mut cmd = Command::new("/usr/bin/systemctl");
    cmd.args(["--system", "--no-pager", "--no-ask-password", "--job-mode=fail"])
        .args(args)
        .stdin(Stdio::null())
        .env_clear()
        .env("PATH", "/usr/bin:/usr/sbin")
        .env("LC_ALL", "C");
    let out = cmd.output().map_err(|e| format!("systemctl 执行失败：{e}"))?;
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let code = out.status.code().unwrap_or(-1);
    let not_found = args.first() == Some(&"show")
        && code == 4
        && stdout.lines().any(|l| l == "LoadState=not-found");
    if !out.status.success() && !not_found {
        let stderr = String::from_utf8_lossy(&out.stderr);
        let msg = stderr.trim();
        let trimmed: String = msg.chars().take(240).collect();
        return Err(if trimmed.is_empty() {
            format!("systemctl {} 失败", args.first().copied().unwrap_or(""))
        } else {
            trimmed
        });
    }
    Ok(stdout)
}

struct PowerState {
    clients: HashSet<u64>,
    closed: bool,
    retry_at: Option<Instant>,
    active: bool,
    message: String,
}

pub struct PowerOwner {
    record: PathBuf,
    system: PathBuf,
    inner: Mutex<PowerState>,
}

impl Default for PowerOwner {
    fn default() -> Self {
        Self::new(PathBuf::from("/run/corepilot"), PathBuf::from("/run/systemd/system"))
    }
}

impl PowerOwner {
    pub fn new(runtime: PathBuf, system: PathBuf) -> Self {
        Self {
            record: runtime.join("power-owner.json"),
            system,
            inner: Mutex::new(PowerState {
                clients: HashSet::new(),
                closed: false,
                retry_at: None,
                active: false,
                message: "未接管系统电源管理".into(),
            }),
        }
    }

    pub fn status(&self) -> Value {
        let st = self.inner.lock().unwrap();
        json!({"active": st.active, "message": st.message})
    }

    pub fn is_active(&self) -> bool {
        self.inner.lock().unwrap().active
    }

    pub fn retry_due(&self) -> bool {
        let st = self.inner.lock().unwrap();
        st.retry_at.is_some_and(|t| Instant::now() >= t)
    }

    fn show(unit: &str) -> Result<(String, String, bool), String> {
        let output = systemctl(&["show", "--property=Id,LoadState,ActiveState,UnitFileState", unit])?;
        let mut id = None;
        let mut load = None;
        let mut active = None;
        let mut file_state = None;
        for line in output.lines() {
            if let Some((k, v)) = line.split_once('=') {
                match k {
                    "Id" => id = Some(v.to_string()),
                    "LoadState" => load = Some(v.to_string()),
                    "ActiveState" => active = Some(v.to_string()),
                    "UnitFileState" => file_state = Some(v.to_string()),
                    _ => {}
                }
            }
        }
        let (Some(id), Some(load), Some(active)) = (id, load, active) else {
            return Err(format!("无法核实 {unit} 的身份或运行状态"));
        };
        if id != unit {
            return Err(format!("无法核实 {unit} 的身份或运行状态"));
        }
        let masked = load == "masked"
            || matches!(file_state.as_deref(), Some("masked" | "masked-runtime"));
        Ok((load, active, masked))
    }

    fn save(&self, state: &BTreeMap<String, bool>) -> Result<(), String> {
        let tmp = self.record.with_extension("tmp");
        let bytes = serde_json::to_vec(state).map_err(|e| e.to_string())?;
        let mut f = fs::File::create(&tmp).map_err(|e| e.to_string())?;
        f.write_all(&bytes).map_err(|e| e.to_string())?;
        f.sync_all().map_err(|e| e.to_string())?;
        fs::rename(&tmp, &self.record).map_err(|e| e.to_string())?;
        Ok(())
    }

    fn read_record(&self) -> Result<BTreeMap<String, bool>, String> {
        let raw = fs::read_to_string(&self.record).map_err(|e| e.to_string())?;
        let val: Value = serde_json::from_str(&raw).map_err(|_| "系统电源管理恢复记录无效".to_string())?;
        let Some(obj) = val.as_object() else {
            return Err("系统电源管理恢复记录无效".into());
        };
        let mut out = BTreeMap::new();
        for (k, v) in obj {
            if !UNITS.contains(&k.as_str()) {
                return Err("系统电源管理恢复记录无效".into());
            }
            let Some(b) = v.as_bool() else {
                return Err("系统电源管理恢复记录无效".into());
            };
            out.insert(k.clone(), b);
        }
        Ok(out)
    }

    fn anchor(&self, unit: &str) -> PathBuf {
        self.system.join(format!(".corepilot-{unit}"))
    }

    fn mask(&self, unit: &str) -> Result<(), String> {
        let anchor = self.anchor(unit);
        symlink("/dev/null", &anchor).map_err(|e| e.to_string())?;
        let target = self.system.join(unit);
        fs::hard_link(&anchor, &target).map_err(|e| e.to_string())?;
        Ok(())
    }

    fn unmask(&self, unit: &str) -> Result<(), String> {
        let anchor = self.anchor(unit);
        let mask = self.system.join(unit);
        let Ok(target) = fs::read_link(&anchor) else {
            return Ok(());
        };
        if target != Path::new("/dev/null") {
            return Ok(());
        }
        if let (Ok(am), Ok(mm)) = (fs::symlink_metadata(&anchor), fs::symlink_metadata(&mask))
            && am.dev() == mm.dev()
            && am.ino() == mm.ino()
        {
            let _ = fs::remove_file(&mask);
        }
        fs::remove_file(&anchor).map_err(|e| e.to_string())?;
        Ok(())
    }

    fn acquire(&self) -> Result<Vec<String>, String> {
        let mut state: BTreeMap<String, bool> = BTreeMap::new();
        for &unit in UNITS {
            let (load, active, masked) = Self::show(unit)?;
            if masked || load == "not-found" {
                if !matches!(active.as_str(), "inactive" | "failed") {
                    return Err(format!("{unit} 仍在运行，无法安全接管"));
                }
                continue;
            }
            if load != "loaded" || !matches!(active.as_str(), "active" | "inactive" | "failed") {
                return Err(format!("{unit} 状态异常或正在切换，请稍后重试"));
            }
            if ACTIVATABLE.contains(&unit) || active == "active" {
                let anchor = self.anchor(unit);
                if fs::symlink_metadata(&anchor).is_ok() {
                    return Err(format!("{unit} 已存在待核实的恢复文件"));
                }
                state.insert(unit.to_string(), false);
            }
        }
        if state.is_empty() {
            return Ok(Vec::new());
        }
        self.save(&state)?;
        for unit in state.keys() {
            self.mask(unit)?;
        }
        systemctl(&["daemon-reload"])?;
        let keys: Vec<String> = state.keys().cloned().collect();
        for unit in &keys {
            let (load, active, _) = Self::show(unit)?;
            if load != "masked" {
                return Err(format!("{unit} 的运行时屏蔽未生效"));
            }
            if active == "active" {
                state.insert(unit.clone(), true);
                self.save(&state)?;
                systemctl(&["stop", unit])?;
            } else if !matches!(active.as_str(), "inactive" | "failed") {
                return Err(format!("{unit} 正在切换状态"));
            }
        }
        for unit in &keys {
            let (load, active, _) = Self::show(unit)?;
            if load != "masked" || !matches!(active.as_str(), "inactive" | "failed") {
                return Err(format!("无法暂停 {unit}"));
            }
        }
        Ok(state.into_iter().filter_map(|(k, v)| v.then_some(k)).collect())
    }

    fn restore_inner(&self) -> Result<(), String> {
        if !self.record.exists() {
            return Ok(());
        }
        let mut state = self.read_record()?;
        let mut errors: BTreeMap<String, String> = BTreeMap::new();
        for unit in state.keys() {
            if let Err(e) = self.unmask(unit) {
                errors.insert(unit.clone(), format!("{unit} {e}"));
            }
        }
        systemctl(&["daemon-reload"])?;
        for &unit in UNITS.iter().rev() {
            if errors.contains_key(unit) || state.get(unit) != Some(&true) {
                continue;
            }
            let res: Result<(), String> = (|| {
                let (load, active, masked) = Self::show(unit)?;
                let runtime_unit = self.system.join(unit);
                if masked || load == "not-found" || fs::symlink_metadata(&runtime_unit).is_ok() {
                    log::warn!("保留 {unit} 的当前状态，服务已被另行屏蔽、替换或移除");
                } else if active != "active" {
                    if load != "loaded" || !matches!(active.as_str(), "inactive" | "failed") {
                        return Err("服务状态尚未稳定".into());
                    }
                    systemctl(&["start", unit])?;
                    if Self::show(unit)?.1 != "active" {
                        return Err("启动后未进入运行状态".into());
                    }
                }
                state.insert(unit.to_string(), false);
                self.save(&state)?;
                Ok(())
            })();
            if let Err(e) = res {
                errors.insert(unit.to_string(), format!("{unit} {e}"));
            }
        }
        if !errors.is_empty() {
            return Err(errors.into_values().collect::<Vec<_>>().join("，"));
        }
        let _ = fs::remove_file(&self.record);
        Ok(())
    }

    fn recover_locked(&self, st: &mut PowerState) -> Result<(), String> {
        st.active = false;
        st.message = "正在恢复系统电源管理".into();
        if let Err(e) = self.restore_inner() {
            st.retry_at = Some(Instant::now() + Duration::from_secs(10));
            let msg: String = format!("恢复系统电源管理失败，{e}").chars().take(460).collect();
            st.message = msg;
            log::error!("Power service recovery failed: {e}");
            return Err(e);
        }
        st.retry_at = None;
        st.message = "未接管系统电源管理".into();
        Ok(())
    }

    pub fn cleanup(&self) -> Result<(), String> {
        let mut st = self.inner.lock().unwrap();
        if st.clients.is_empty() {
            self.recover_locked(&mut st)?;
        }
        Ok(())
    }

    pub fn take(&self, client_id: u64) -> Result<Value, String> {
        let mut st = self.inner.lock().unwrap();
        if st.closed {
            return Err("服务正在退出".into());
        }
        if st.clients.is_empty() {
            self.recover_locked(&mut st)?;
            let stopped = match self.acquire() {
                Ok(s) => s,
                Err(e) => {
                    let _ = self.recover_locked(&mut st);
                    let msg: String = format!("接管系统电源管理失败，{e}").chars().take(460).collect();
                    st.active = false;
                    st.message = msg.clone();
                    return Err(msg);
                }
            };
            let mut msg = "CorePilot 已接管系统电源管理".to_string();
            if !stopped.is_empty() {
                msg.push_str("，已暂停 ");
                msg.push_str(&stopped.join("、"));
            }
            st.active = true;
            st.message = msg;
        }
        st.clients.insert(client_id);
        Ok(json!({"active": st.active, "message": st.message}))
    }

    pub fn release(&self, client_id: u64) -> Result<(), String> {
        let mut st = self.inner.lock().unwrap();
        if st.clients.remove(&client_id) && st.clients.is_empty() {
            self.recover_locked(&mut st)?;
        }
        Ok(())
    }

    pub fn shutdown(&self) -> Result<(), String> {
        let mut st = self.inner.lock().unwrap();
        st.closed = true;
        st.clients.clear();
        self.recover_locked(&mut st)
    }

    pub fn status_map(&self) -> Map<String, Value> {
        self.status().as_object().unwrap().clone()
    }
}
