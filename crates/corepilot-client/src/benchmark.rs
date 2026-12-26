// SPDX-License-Identifier: GPL-3.0-only
//! Pure-Rust multithreaded CPU stress test & sum-of-squares verifier with 93 °C thermal guard.

use std::fs;
use std::hint::black_box;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const LIMIT_TEMP_C: f64 = 93.0;
const TERMS: u64 = 50_000;
const PERIOD_SECS: f64 = 0.2;
const REFERENCE: u64 = 41_667_916_675_000; // n(n+1)(2n+1)/6

#[derive(Clone, Debug)]
pub struct Snapshot {
    pub state: String,
    pub message: String,
    pub elapsed: f64,
    pub score: f64,
    pub errors: u64,
    pub peak_temp: Option<f64>,
    pub progress: f64,
}

impl Snapshot {
    fn new(
        state: &str,
        message: impl Into<String>,
        elapsed: f64,
        count: u64,
        errors: u64,
        peak_temp: Option<f64>,
        progress: f64,
    ) -> Self {
        Self {
            state: state.to_string(),
            message: message.into(),
            elapsed,
            score: if elapsed > 0.0 { count as f64 / elapsed } else { 0.0 },
            errors,
            peak_temp,
            progress: progress.clamp(0.0, 1.0),
        }
    }
}

fn find_coretemp_sensors() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    let Ok(entries) = fs::read_dir(Path::new("/sys/class/hwmon")) else {
        return paths;
    };
    for entry in entries.flatten() {
        let dir = entry.path();
        let Ok(name) = fs::read_to_string(dir.join("name")) else {
            continue;
        };
        if name.trim() != "coretemp" {
            continue;
        }
        if let Ok(files) = fs::read_dir(&dir) {
            for f in files.flatten() {
                let fname = f.file_name().to_string_lossy().to_string();
                if fname.starts_with("temp") && fname.ends_with("_input") {
                    paths.push(f.path());
                }
            }
        }
    }
    paths.sort();
    paths
}

fn read_temperature(paths: &[PathBuf]) -> Result<f64, String> {
    if paths.is_empty() {
        return Err("未找到 coretemp 温度传感器。".into());
    }
    let mut max_mc: Option<i64> = None;
    for p in paths {
        let raw = fs::read_to_string(p).map_err(|_| "无法读取 coretemp 温度。".to_string())?;
        let val: i64 = raw.trim().parse().map_err(|_| "无法读取 coretemp 温度。".to_string())?;
        max_mc = Some(max_mc.map_or(val, |m| m.max(val)));
    }
    Ok(max_mc.unwrap_or(0) as f64 / 1000.0)
}

#[inline(never)]
fn calculate_sum_of_squares() -> u64 {
    let mut total = 0u64;
    for i in 1..=TERMS {
        let x = black_box(i);
        total = total.wrapping_add(x.wrapping_mul(x));
    }
    total
}

fn duty_for_period(seed: u64, index: u64) -> f64 {
    // Deterministic splitmix64 PRNG shared across worker threads
    let mut z = seed.wrapping_add(index).wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^= z >> 31;
    let unit = ((z >> 11) as f64) / ((1u64 << 53) as f64);
    0.1 + unit * 0.8
}

fn quotas(threads: usize, millions: Option<u64>) -> Vec<u64> {
    let total = millions.unwrap_or(0) * 1_000_000 / TERMS;
    let base = total / (threads as u64);
    let extra = (total % (threads as u64)) as usize;
    (0..threads).map(|i| base + u64::from(i < extra)).collect()
}

pub fn max_threads() -> usize {
    thread::available_parallelism().map(|n| n.get()).unwrap_or(1).min(16)
}

pub struct Benchmark {
    result: Arc<Mutex<Snapshot>>,
    cancel: Arc<AtomicBool>,
    coordinator: Option<JoinHandle<()>>,
}

impl Default for Benchmark {
    fn default() -> Self {
        Self::new()
    }
}

impl Benchmark {
    pub fn new() -> Self {
        Self {
            result: Arc::new(Mutex::new(Snapshot::new("idle", "等待开始测试。", 0.0, 0, 0, None, 0.0))),
            cancel: Arc::new(AtomicBool::new(false)),
            coordinator: None,
        }
    }

    pub fn poll(&self) -> Snapshot {
        self.result.lock().unwrap().clone()
    }

    pub fn is_running(&self) -> bool {
        self.result.lock().unwrap().state == "running"
    }

    pub fn start(
        &mut self,
        threads: usize,
        seconds: f64,
        millions: Option<u64>,
        variable: bool,
    ) -> Result<(), String> {
        if self.is_running() {
            return Err("测试正在运行。".into());
        }
        let limit = max_threads();
        if threads == 0 || threads > limit {
            return Err(format!("线程数应为 1 至 {limit} 的整数。"));
        }
        if !seconds.is_finite() || seconds <= 0.0 {
            return Err("测试时长应为有限的正数，单位为秒。".into());
        }
        if let Some(m) = millions
            && !matches!(m, 120 | 960 | 7680)
        {
            return Err("定量测试仅支持 120、960 或 7680 百万个整数。".into());
        }

        if let Some(prev) = self.coordinator.take() {
            let _ = prev.join();
        }
        self.cancel.store(false, Ordering::SeqCst);
        *self.result.lock().unwrap() =
            Snapshot::new("running", "正在检查温度并准备工作线程。", 0.0, 0, 0, None, 0.0);

        let result_arc = self.result.clone();
        let cancel_arc = self.cancel.clone();
        self.coordinator = Some(thread::spawn(move || {
            run_coordinator(result_arc, cancel_arc, threads, seconds, millions, variable);
        }));
        Ok(())
    }

    pub fn stop(&mut self) {
        self.cancel.store(true, Ordering::SeqCst);
        if let Some(handle) = self.coordinator.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for Benchmark {
    fn drop(&mut self) {
        self.stop();
    }
}

fn run_coordinator(
    result: Arc<Mutex<Snapshot>>,
    cancel: Arc<AtomicBool>,
    threads: usize,
    seconds: f64,
    millions: Option<u64>,
    variable: bool,
) {
    let paths = find_coretemp_sensors();
    let mut peak: Option<f64> = None;
    let check_temp = |peak: &mut Option<f64>| -> Result<Option<String>, String> {
        let cur = read_temperature(&paths)?;
        *peak = Some(peak.map_or(cur, |m| m.max(cur)));
        if cur >= LIMIT_TEMP_C {
            return Ok(Some(format!("处理器温度达到 {cur:.1} °C，已停止测试。")));
        }
        Ok(None)
    };

    if cancel.load(Ordering::SeqCst) {
        *result.lock().unwrap() = Snapshot::new("stopped", "测试已停止。", 0.0, 0, 0, peak, 0.0);
        return;
    }
    match check_temp(&mut peak) {
        Err(e) => {
            *result.lock().unwrap() = Snapshot::new("error", e, 0.0, 0, 0, peak, 0.0);
            return;
        }
        Ok(Some(msg)) => {
            *result.lock().unwrap() = Snapshot::new("stopped", msg, 0.0, 0, 0, peak, 0.0);
            return;
        }
        Ok(None) => {}
    }

    let q_list = quotas(threads, millions);
    let target: u64 = q_list.iter().sum();
    let counts: Vec<Arc<AtomicU64>> = (0..threads).map(|_| Arc::new(AtomicU64::new(0))).collect();
    let errors = Arc::new(AtomicU64::new(0));
    let started = Instant::now();
    let deadline = started + Duration::from_secs_f64(seconds);
    let seed = if variable {
        started.elapsed().as_nanos() as u64 ^ 0x517C_C1B7_2722_0A95
    } else {
        0
    };

    let mut handles = Vec::with_capacity(threads);
    for (idx, &quota) in q_list.iter().enumerate() {
        let c_arc = counts[idx].clone();
        let e_arc = errors.clone();
        let stop_arc = cancel.clone();
        handles.push(thread::spawn(move || {
            unsafe { libc::nice(10) };
            let mut local_count = 0u64;
            let mut last_period: i64 = -1;
            let mut busy_until = started;
            let mut next_period = started;
            while !stop_arc.load(Ordering::Relaxed) {
                let now = Instant::now();
                if now >= deadline {
                    return None;
                }
                if variable {
                    let p_idx = (now.saturating_duration_since(started).as_secs_f64() / PERIOD_SECS) as i64;
                    if p_idx != last_period {
                        last_period = p_idx;
                        let duty = duty_for_period(seed, p_idx as u64);
                        busy_until = started + Duration::from_secs_f64((p_idx as f64 + duty) * PERIOD_SECS);
                        next_period = started + Duration::from_secs_f64((p_idx as f64 + 1.0) * PERIOD_SECS);
                    }
                    if now >= busy_until {
                        let wait = deadline.min(next_period).saturating_duration_since(now);
                        thread::sleep(wait.min(Duration::from_millis(20)));
                        continue;
                    }
                }
                if calculate_sum_of_squares() != REFERENCE {
                    e_arc.fetch_add(1, Ordering::SeqCst);
                    stop_arc.store(true, Ordering::SeqCst);
                    return None;
                }
                let completed = Instant::now();
                if completed > deadline {
                    return None;
                }
                local_count += 1;
                c_arc.store(local_count, Ordering::Relaxed);
                if quota > 0 && local_count == quota {
                    return Some(completed.saturating_duration_since(started).as_secs_f64());
                }
            }
            None
        }));
    }

    let mut final_state = "stopped";
    let mut final_msg = "测试已停止。".to_string();

    loop {
        let err_count = errors.load(Ordering::SeqCst);
        let cur_counts: Vec<u64> = counts.iter().map(|c| c.load(Ordering::Relaxed)).collect();
        let total_done: u64 = cur_counts.iter().sum();
        let now = Instant::now();
        let elapsed = now.saturating_duration_since(started).as_secs_f64();

        if err_count > 0 {
            final_state = "error";
            final_msg = format!("平方和计算校验失败 {err_count} 次。");
            break;
        }
        if now >= deadline || (target > 0 && cur_counts == q_list) {
            final_state = "finished";
            final_msg = "测试完成，计算校验通过。".into();
            break;
        }
        let progress = if target > 0 {
            total_done as f64 / target as f64
        } else {
            elapsed / seconds
        };
        *result.lock().unwrap() =
            Snapshot::new("running", "正在测试，分数单位为次/秒。", elapsed, total_done, err_count, peak, progress);

        let sleep_dur = deadline.saturating_duration_since(now).min(Duration::from_millis(100));
        thread::sleep(sleep_dur);

        if cancel.load(Ordering::SeqCst) {
            break;
        }
        match check_temp(&mut peak) {
            Err(e) => {
                final_state = "error";
                final_msg = e;
                break;
            }
            Ok(Some(msg)) => {
                final_state = "stopped";
                final_msg = msg;
                break;
            }
            Ok(None) => {}
        }
    }

    cancel.store(true, Ordering::SeqCst);
    let mut finish_times = Vec::new();
    for h in handles {
        if let Ok(Some(t)) = h.join() {
            finish_times.push(t);
        }
    }

    let cur_counts: Vec<u64> = counts.iter().map(|c| c.load(Ordering::SeqCst)).collect();
    let total_done: u64 = cur_counts.iter().sum();
    let err_count = errors.load(Ordering::SeqCst);
    let mut elapsed = started.elapsed().as_secs_f64().min(seconds);

    if err_count > 0 {
        final_state = "error";
        final_msg = format!("平方和计算校验失败 {err_count} 次。");
    } else if final_state == "finished" && target > 0 {
        if cur_counts != q_list {
            final_state = "error";
            final_msg = format!("测试超时，已校验 {} 个整数，未完成指定计算量。", total_done * TERMS);
        } else if let Some(max_t) = finish_times.into_iter().reduce(f64::max) {
            elapsed = max_t.min(seconds);
        }
    } else if final_state == "finished" {
        elapsed = seconds;
        if total_done == 0 {
            final_state = "error";
            final_msg = "未完成一次计算，请延长测试时间。".into();
        }
    }

    let progress = if target > 0 {
        total_done as f64 / target as f64
    } else {
        elapsed / seconds
    };
    *result.lock().unwrap() =
        Snapshot::new(final_state, final_msg, elapsed, total_done, err_count, peak, progress);
}
