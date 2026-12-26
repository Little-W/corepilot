// SPDX-License-Identifier: GPL-3.0-only
//! Hardware transaction session with timeout watchdog, fan overrides, and safe rollback.

use corepilot_hw::controller::{self, ControlError};
use corepilot_hw::telemetry::Telemetry;
use corepilot_protocol::{
    FAN_DURATIONS, TRANSACTION_TIMEOUT_SECS, is_cooling_mode, is_fan_boost, is_known_field,
    is_mode_control, is_strict_int, json_eq,
};
use serde_json::{Map, Value};
use std::collections::BTreeSet;
use std::time::{Duration, Instant};

fn is_verified_field(key: &str) -> bool {
    matches!(key, "ratios" | "lact_profile" | "gpu_temp_target" | "gpu_dynamic_boost") || is_cooling_mode(key)
}

fn verify_ratios(target: &Value, actual: &Value) -> Result<(), String> {
    if !json_eq(target, actual) {
        return Err(format!("睿频倍率与 MSR 0x1AD 回读不一致，目标为 {target}，当前为 {actual}"));
    }
    Ok(())
}

pub fn previous(current: &Map<String, Value>, patch: &Map<String, Value>) -> Result<Map<String, Value>, String> {
    if patch.is_empty() || patch.keys().any(|k| !is_known_field(k)) {
        return Err("无法识别调校参数".into());
    }
    if patch.keys().any(|k| !current.contains_key(k)) {
        return Err("无法读取当前参数，未执行修改".into());
    }
    let mut result = Map::new();
    for k in patch.keys() {
        result.insert(k.clone(), current[k].clone());
    }
    if let Some(po_val) = patch.get("offsets") {
        let Some(po) = po_val.as_object() else {
            return Err("电压域不可用".into());
        };
        let Some(co) = current.get("offsets").and_then(Value::as_object) else {
            return Err("电压域不可用".into());
        };
        if po.is_empty() || po.keys().any(|d| !co.contains_key(d)) {
            return Err("电压域不可用".into());
        }
        let mut sub = Map::new();
        for d in po.keys() {
            sub.insert(d.clone(), co[d].clone());
        }
        result.insert("offsets".into(), Value::Object(sub));
    }
    Ok(result)
}

pub fn restore_patch(
    before: &Map<String, Value>,
    applied: &Map<String, Value>,
    current: &Map<String, Value>,
    attempted: Option<&Map<String, Value>>,
) -> (Map<String, Value>, Vec<String>) {
    let mut skipped: Vec<String> = Vec::new();
    let mut select_values = |old: &Map<String, Value>,
                             written: &Map<String, Value>,
                             now: &Map<String, Value>,
                             prefix: &str|
     -> Map<String, Value> {
        let mut res = Map::new();
        for (k, v) in old {
            if let Some(cur) = now.get(k) {
                if json_eq(cur, v) {
                    continue;
                }
                if !cur.is_null()
                    && written.get(k).is_some_and(|w| !json_eq(cur, w))
                    && attempted.is_none_or(|att| att.get(k).is_none_or(|a| !json_eq(cur, a)))
                {
                    skipped.push(format!("{prefix}{k}"));
                    continue;
                }
            }
            res.insert(k.clone(), v.clone());
        }
        res
    };

    let ordinary: Map<String, Value> = before
        .iter()
        .filter(|(k, _)| k.as_str() != "offsets")
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    let mut patch = select_values(&ordinary, applied, current, "");
    if patch.keys().any(|k| is_cooling_mode(k)) {
        for (k, v) in &ordinary {
            if is_mode_control(k) && current.get(k).is_some_and(|c| json_eq(c, v)) {
                patch.insert(k.clone(), v.clone());
            }
        }
    }
    if let (Some(Value::Object(bo)), Some(Value::Object(ao))) = (before.get("offsets"), applied.get("offsets")) {
        let empty = Map::new();
        let co = current.get("offsets").and_then(Value::as_object).unwrap_or(&empty);
        let offsets = select_values(bo, ao, co, "offsets.");
        if !offsets.is_empty() {
            patch.insert("offsets".into(), Value::Object(offsets));
        }
    }

    let mut warnings = Vec::new();
    if !skipped.is_empty() {
        warnings.push(format!("保留了外部修改的参数 {}", skipped.join("、")));
    }
    for (low, high) in [
        ("pl1", "pl2"),
        ("mmio_pl1", "mmio_pl2"),
        ("ring_min", "ring_max"),
        ("min_perf_pct", "max_perf_pct"),
    ] {
        if patch.contains_key(low)
            && !patch.contains_key(high)
            && let (Some(lv), Some(hv)) = (
                patch.get(low).and_then(Value::as_f64),
                current.get(high).and_then(Value::as_f64),
            )
            && lv > hv
        {
            patch.remove(low);
            warnings.push(format!("原 {low} 高于当前 {high}，未恢复 {low}"));
        }
        if patch.contains_key(high)
            && !patch.contains_key(low)
            && let (Some(hv), Some(lv)) = (
                patch.get(high).and_then(Value::as_f64),
                current.get(low).and_then(Value::as_f64),
            )
            && hv < lv
        {
            patch.remove(high);
            warnings.push(format!("原 {high} 低于当前 {low}，未恢复 {high}"));
        }
    }
    (patch, warnings)
}

pub struct Session {
    pub deadline: Option<Instant>,
    pub pending: Option<Map<String, Value>>,
    pub applied: Option<Map<String, Value>>,
    pub restoring: bool,
    pub fan_override: bool,
    pub fan_attempt: Option<Map<String, Value>>,
    pub expired: bool,
    pub meter: Telemetry,
}

impl Default for Session {
    fn default() -> Self {
        Self::new()
    }
}

impl Session {
    pub fn new() -> Self {
        Self {
            deadline: None,
            pending: None,
            applied: None,
            restoring: false,
            fan_override: false,
            fan_attempt: None,
            expired: false,
            meter: Telemetry::new(),
        }
    }

    pub fn clear(&mut self) {
        self.deadline = None;
        self.pending = None;
        self.applied = None;
        self.restoring = false;
        self.fan_override = false;
        self.fan_attempt = None;
    }

    pub fn restore(&mut self) -> Result<String, ControlError> {
        let Some(pending) = self.pending.clone() else {
            return Ok(String::new());
        };
        self.restoring = true;
        let (patch, mut warnings) = if let Some(ref applied) = self.applied {
            let current = controller::read_settings(Some(&pending));
            restore_patch(&pending, applied, &current, self.fan_attempt.as_ref())
        } else {
            (pending, Vec::new())
        };

        let mut failed = Map::new();
        let mut errors: Vec<String> = Vec::new();
        for part in controller::device_parts(&patch) {
            let verified = part.keys().any(|k| is_verified_field(k));
            if let Err(e) = controller::apply_settings(&part, verified) {
                for (k, v) in part {
                    failed.insert(k, v);
                }
                errors.push(e.message().to_string());
            }
        }
        if !failed.is_empty() {
            self.pending = Some(failed.clone());
            if let Some(ref applied) = self.applied {
                self.applied = previous(applied, &failed).ok();
            }
            if errors.len() == 1 && failed == patch && warnings.is_empty() {
                return Err(ControlError::Message(errors.remove(0)));
            }
            let keys_str: Vec<&str> = failed.keys().map(String::as_str).collect();
            let mut details = warnings;
            details.extend(errors);
            return Err(ControlError::Restore {
                message: format!("未能恢复 {}。{}", keys_str.join("、"), details.join("。")),
                pending: failed,
            });
        }
        self.clear();
        if !warnings.is_empty() && !patch.is_empty() {
            let mut restored: Vec<String> = patch
                .keys()
                .filter(|k| k.as_str() != "offsets")
                .cloned()
                .collect();
            if let Some(Value::Object(offs)) = patch.get("offsets") {
                for k in offs.keys() {
                    restored.push(format!("offsets.{k}"));
                }
            }
            warnings.push(format!("已恢复 {}", restored.join("、")));
        }
        Ok(warnings.join("。"))
    }

    pub fn restore_reply(&mut self) -> Result<Map<String, Value>, ControlError> {
        let warning = self.restore()?;
        let mut reply = Map::new();
        reply.insert("restored".into(), Value::Bool(warning.is_empty()));
        if !warning.is_empty() {
            reply.insert("error".into(), Value::String(warning.clone()));
        }
        let settings = controller::read_settings(None);
        reply.insert("settings".into(), Value::Object(settings));
        Ok(reply)
    }

    fn verify_fans(settings: &Map<String, Value>, values: &Map<String, Value>) -> Result<(), String> {
        let actual = previous(settings, values)?;
        controller::validate(&actual)?;
        if !json_eq(&Value::Object(actual), &Value::Object(values.clone())) {
            return Err("风扇回读与预期不一致，请先恢复当前设置".into());
        }
        Ok(())
    }

    pub fn override_fans(&mut self, msg: &Map<String, Value>, stopping: bool) -> Result<Map<String, Value>, String> {
        let deadline = self.deadline;
        if self.pending.is_some() {
            if !self.fan_override {
                return Err("请先确认或恢复当前参数".into());
            }
            if self.restoring || deadline.is_some_and(|d| Instant::now() >= d) {
                return Err("请先恢复当前风扇设置".into());
            }
        }
        let Some(seconds) = msg.get("seconds").and_then(is_strict_int) else {
            return Err("风扇临时调节时长须为 0、300、900 或 1800 秒".into());
        };
        if !FAN_DURATIONS.contains(&seconds) {
            return Err("风扇临时调节时长须为 0、300、900 或 1800 秒".into());
        }
        let Some(patch) = msg.get("patch").and_then(Value::as_object) else {
            return Err("风扇临时调节须提供相同字段的目标值和当前值".into());
        };
        let Some(expected) = msg.get("expected").and_then(Value::as_object) else {
            return Err("风扇临时调节须提供相同字段的目标值和当前值".into());
        };
        if patch.is_empty()
            || patch.keys().any(|k| !is_fan_boost(k))
            || patch.len() != expected.len()
            || patch.keys().any(|k| !expected.contains_key(k))
        {
            return Err("风扇临时调节须提供相同字段的目标值和当前值".into());
        }
        controller::validate(patch)?;
        controller::validate(expected)?;

        let tracked = self.applied.clone().unwrap_or_default();
        let mut query = tracked.clone();
        for (k, v) in patch {
            query.insert(k.clone(), v.clone());
        }
        let current = controller::read_settings(Some(&query));
        if !tracked.is_empty()
            && let Err(e) = Self::verify_fans(&current, &tracked)
        {
            self.restoring = true;
            return Err(e);
        }
        let mut before = previous(&current, patch)?;
        controller::validate(&before)?;
        let mut changes = Map::new();
        for (k, v) in patch {
            if !json_eq(&before[k], v) {
                changes.insert(k.clone(), v.clone());
            }
        }
        let locked: BTreeSet<&str> = current
            .get("locked")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        let check_lock_keys = if !tracked.is_empty() { &changes } else { patch };
        if check_lock_keys.keys().any(|k| locked.contains(k.as_str())) {
            return Err("部分参数已锁定".into());
        }
        if !json_eq(&Value::Object(before.clone()), &Value::Object(expected.clone())) {
            return Err("系统参数已有变化，请重新读取后再应用".into());
        }
        if stopping {
            return Err("服务正在退出".into());
        }
        if deadline.is_some_and(|d| Instant::now() >= d) {
            return Err("请先恢复当前风扇设置".into());
        }

        if !tracked.is_empty() {
            before.retain(|k, _| changes.contains_key(k));
        }
        let mut prior = tracked.clone();
        for (k, v) in &before {
            prior.insert(k.clone(), v.clone());
        }
        let mut original = before.clone();
        if let Some(ref pend) = self.pending {
            for (k, v) in pend {
                original.insert(k.clone(), v.clone());
            }
        }
        let mut target = prior.clone();
        for (k, v) in &changes {
            target.insert(k.clone(), v.clone());
        }

        let res: Result<Map<String, Value>, String> = (|| {
            if !changes.is_empty() {
                controller::apply_settings(&changes, false).map_err(|e| e.message().to_string())?;
            }
            let settings = controller::read_settings(None);
            Self::verify_fans(&settings, &target)?;
            Ok(settings)
        })();
        let settings = match res {
            Ok(s) => s,
            Err(err) => {
                let recheck = controller::read_settings(Some(&prior));
                if Self::verify_fans(&recheck, &prior).is_err() {
                    self.fan_attempt = Some(changes);
                    self.restoring = true;
                    self.fan_override = true;
                    self.pending = Some(original);
                    self.applied = Some(prior);
                    if tracked.is_empty() && seconds > 0 {
                        self.deadline = Some(Instant::now() + Duration::from_secs(seconds as u64));
                    }
                }
                return Err(err);
            }
        };

        self.fan_override = true;
        self.pending = Some(original.clone());
        self.applied = Some(target);
        self.deadline = if seconds > 0 {
            Some(Instant::now() + Duration::from_secs(seconds as u64))
        } else {
            None
        };
        self.expired = false;

        let mut reply = Map::new();
        reply.insert("previous".into(), Value::Object(original));
        reply.insert("settings".into(), Value::Object(settings));
        reply.insert("seconds".into(), Value::from(seconds));
        if seconds == 0 {
            reply.insert("unlimited".into(), Value::Bool(true));
        }
        Ok(reply)
    }

    pub fn handle(&mut self, msg: &Map<String, Value>, stopping: bool) -> Result<Map<String, Value>, String> {
        let op = msg.get("op").and_then(Value::as_str).unwrap_or("");
        match op {
            "sample" => {
                let mut m = Map::new();
                m.insert("sample".into(), self.meter.sample());
                Ok(m)
            }
            "read" => {
                let mut m = Map::new();
                m.insert("settings".into(), Value::Object(controller::read_settings(None)));
                Ok(m)
            }
            "apply" => {
                if self.pending.is_some() {
                    return Err("请先确认或恢复当前参数".into());
                }
                let Some(patch) = msg.get("patch").and_then(Value::as_object) else {
                    return Err("无法识别调校参数".into());
                };
                let current = controller::read_settings(None);
                let mut before = previous(&current, patch)?;
                let locked: BTreeSet<&str> = current
                    .get("locked")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(Value::as_str).collect())
                    .unwrap_or_default();
                if patch.keys().any(|k| locked.contains(k.as_str())) {
                    return Err("部分参数已锁定".into());
                }
                let expected_ok = msg
                    .get("expected")
                    .is_some_and(|exp| json_eq(&Value::Object(before.clone()), exp));
                if !expected_ok {
                    return Err("系统参数已有变化，请重新读取后再应用".into());
                }
                if patch.keys().any(|k| is_cooling_mode(k)) {
                    before = controller::mode_originals(&current, patch);
                }
                if let Err(e) = controller::validate(&before) {
                    return Err(format!("原参数无法恢复，未执行修改。{e}"));
                }
                if stopping {
                    return Err("服务正在退出".into());
                }
                if let Err(err) = controller::apply_settings(patch, false) {
                    if let ControlError::Restore { message, pending } = err {
                        self.pending = Some(pending);
                        self.deadline = Some(Instant::now() + Duration::from_secs(TRANSACTION_TIMEOUT_SECS));
                        self.expired = false;
                        self.restoring = true;
                        return Err(message);
                    }
                    return Err(err.message().to_string());
                }
                self.pending = Some(before.clone());
                self.expired = false;
                self.deadline = Some(Instant::now() + Duration::from_secs(TRANSACTION_TIMEOUT_SECS));

                let verify_res: Result<(Map<String, Value>, Map<String, Value>), String> = (|| {
                    let settings = controller::read_settings(None);
                    let actual = previous(&settings, &before)
                        .and_then(|a| controller::validate(&a).map(|()| a))
                        .map_err(|_| "写入后未能完整读取有效的调校参数".to_string())?;
                    if let Some(target) = patch.get("ratios") {
                        verify_ratios(target, &actual["ratios"])?;
                    }
                    if actual.get("lact_profile") != patch.get("lact_profile") {
                        return Err("显卡方案回读与请求不一致".into());
                    }
                    if actual.get("gpu_temp_target") != patch.get("gpu_temp_target") {
                        return Err("显卡目标温度回读与请求不一致".into());
                    }
                    if actual.get("gpu_dynamic_boost") != patch.get("gpu_dynamic_boost") {
                        return Err("NVIDIA 动态加速状态与请求不一致".into());
                    }
                    for k in patch.keys() {
                        if (is_cooling_mode(k) || is_fan_boost(k))
                            && !actual.get(k).is_some_and(|a| json_eq(a, &patch[k]))
                        {
                            return Err("散热策略或风扇增量与请求不一致".into());
                        }
                    }
                    Ok((settings, actual))
                })();
                match verify_res {
                    Ok((settings, actual)) => {
                        self.applied = Some(actual);
                        let mut reply = Map::new();
                        reply.insert("settings".into(), Value::Object(settings));
                        reply.insert("seconds".into(), Value::from(TRANSACTION_TIMEOUT_SECS));
                        reply.insert("previous".into(), Value::Object(before));
                        Ok(reply)
                    }
                    Err(e) => {
                        let _ = self.restore();
                        Err(e)
                    }
                }
            }
            "keep" => {
                if self.fan_override {
                    return Err("临时风扇设置仅可恢复".into());
                }
                if self.pending.is_some() && self.deadline.is_some_and(|d| Instant::now() >= d) {
                    self.expired = true;
                    let warning = self.restore().map_err(|e| e.message().to_string())?;
                    return Err(format!(
                        "确认已超时，{}",
                        if warning.is_empty() { "已恢复参数" } else { &warning }
                    ));
                }
                if self.expired {
                    return Err("确认已超时".into());
                }
                let Some(applied) = self.applied.clone() else {
                    return Err("请求已失效".into());
                };
                if self.restoring || stopping {
                    return Err("请求已失效".into());
                }
                if applied.keys().any(|k| is_verified_field(k)) {
                    let check: Result<(), String> = (|| {
                        if applied.keys().any(|k| is_cooling_mode(k)) {
                            let controls: Map<String, Value> = applied
                                .iter()
                                .filter(|(k, _)| is_mode_control(k))
                                .map(|(k, v)| (k.clone(), v.clone()))
                                .collect();
                            let actual = controller::read_settings(Some(&controls));
                            let cur = previous(&actual, &controls)?;
                            if !json_eq(&Value::Object(cur), &Value::Object(controls)) {
                                return Err("散热模式切换后，硬件参数再次发生变化".into());
                            }
                        }
                        if let Some(target) = applied.get("ratios") {
                            let live = corepilot_hw::hardware::turbo_ratios()?;
                            verify_ratios(target, &serde_json::json!(live))?;
                        }
                        if let Some(gt) = applied.get("gpu_temp_target") {
                            let mut req = Map::new();
                            req.insert("gpu_temp_target".into(), Value::from(0));
                            let cur = controller::read_settings(Some(&req));
                            if cur.get("gpu_temp_target") != Some(gt) {
                                return Err("显卡目标温度回读与请求不一致".into());
                            }
                        }
                        if let Some(gb) = applied.get("gpu_dynamic_boost") {
                            let mut req = Map::new();
                            req.insert("gpu_dynamic_boost".into(), Value::Bool(false));
                            let cur = controller::read_settings(Some(&req));
                            if cur.get("gpu_dynamic_boost") != Some(gb) {
                                return Err("NVIDIA 动态加速状态与请求不一致".into());
                            }
                        }
                        if let Some(lp) = applied.get("lact_profile") {
                            let live = controller::lact_values(None)?;
                            if live.get("lact_profile") != Some(lp) {
                                return Err("显卡方案已变化，无法确认".into());
                            }
                        }
                        if stopping {
                            return Err("服务正在退出".into());
                        }
                        if self.deadline.is_some_and(|d| Instant::now() >= d) {
                            return Err("确认已超时".into());
                        }
                        Ok(())
                    })();
                    if let Err(e) = check {
                        if e == "确认已超时" {
                            self.expired = true;
                        }
                        let _ = self.restore();
                        return Err(e);
                    }
                }
                self.clear();
                let mut m = Map::new();
                m.insert("kept".into(), Value::Bool(true));
                Ok(m)
            }
            "revert" => self.restore_reply().map_err(|e| e.message().to_string()),
            _ => Err("请求已失效".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn obj(v: Value) -> Map<String, Value> {
        v.as_object().unwrap().clone()
    }

    #[test]
    fn turbo_confirmation_checks_the_eight_core_byte_and_respects_external_changes() {
        let original = obj(json!({"ratios": [46,46,45,45,45,44,43,42]}));
        let trial = obj(json!({"ratios": [46,46,45,45,45,44,43,43]}));
        let other = obj(json!({"ratios": [46,46,45,45,45,44,44,44]}));
        assert!(is_verified_field("ratios"));
        let raw = 0x2b2b2c2d2d2d2e2eu64;
        assert!(verify_ratios(&trial["ratios"], &json!(raw.to_le_bytes())).is_ok());
        assert!(verify_ratios(&trial["ratios"], &original["ratios"]).is_err());
        assert_eq!(restore_patch(&original, &trial, &trial, None).0, original);
        let (patch, warnings) = restore_patch(&original, &trial, &other, None);
        assert!(patch.is_empty() && !warnings.is_empty());
    }

    #[test]
    fn test_restore_patch_preserves_external_changes_and_constraints() {
        let before = obj(json!({"pl1": 65.0, "pl2": 90.0, "turbo": true}));
        let applied = obj(json!({"pl1": 80.0, "pl2": 100.0, "turbo": false}));
        let current = obj(json!({"pl1": 80.0, "pl2": 50.0, "turbo": false}));
        let (patch, warnings) = restore_patch(&before, &applied, &current, None);
        assert!(!patch.contains_key("pl2"));
        assert!(!patch.contains_key("pl1"));
        assert_eq!(patch.get("turbo"), Some(&json!(true)));
        assert!(warnings.iter().any(|w| w.contains("pl2")));
        assert!(warnings.iter().any(|w| w.contains("pl1")));
    }

    #[test]
    fn test_restore_patch_offsets_partial_external_edit() {
        let before = obj(json!({"offsets": {"core": -50.0, "cache": -50.0}}));
        let applied = obj(json!({"offsets": {"core": -70.0, "cache": -70.0}}));
        let current = obj(json!({"offsets": {"core": -70.0, "cache": -30.0}}));
        let (patch, warnings) = restore_patch(&before, &applied, &current, None);
        let offs = patch["offsets"].as_object().unwrap();
        assert_eq!(offs.get("core"), Some(&json!(-50.0)));
        assert!(!offs.contains_key("cache"));
        assert!(warnings.iter().any(|w| w.contains("offsets.cache")));
    }
}
