// SPDX-License-Identifier: GPL-3.0-only
//! CorePilot native pure-Rust system service binary.
//!
//! Subcommands:
//!   run                 Run the Unix socket daemon (default)
//!   init-lock           Create /run/corepilot.lock (0600, O_NOFOLLOW)
//!   lact-worker U G     Privilege-dropped LACT profile worker
//!   restore-power       Restore masked system power-profile services
//!   restore-gpu-boost   Restore NVIDIA Dynamic Boost (nvidia-powerd)
//!   restore-gpu-target  Restore NVIDIA GPU target temperature
//!   check-rom <file>    Offline BIOS ROM verification

mod service;
mod session;

use corepilot_hw::board_inventory;
use corepilot_hw::power_owner::PowerOwner;
use corepilot_hw::telemetry::Telemetry;
use corepilot_hw::{bios_registers, gpu_boost, gpu_target, lact_client, memory_rom};
use corepilot_protocol::{LOCK_PATH, MAX_LINE_BYTES, PROTOCOL_VERSION, SOCKET_PATH, encode_line};
use serde_json::{Map, Value, json};
use service::{OutgoingEvent, Service, read_board};
use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::Read;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::{Mutex, Notify, mpsc};

type ClientTx = mpsc::Sender<Vec<u8>>;
type ClientMap = Arc<Mutex<HashMap<u64, ClientTx>>>;

fn configure_msr() {
    if !Path::new("/dev/cpu/0/msr").exists() && Path::new("/usr/sbin/modprobe").exists() {
        let status = Command::new("/usr/sbin/modprobe")
            .arg("msr")
            .stdin(Stdio::null())
            .status();
        if let Err(e) = status {
            log::warn!("msr: {e}");
        }
    }
}

fn init_lock_file() -> Result<(), String> {
    let f = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(LOCK_PATH)
        .map_err(|e| format!("无法创建锁文件 {LOCK_PATH}: {e}"))?;
    let _ = f.set_permissions(fs::Permissions::from_mode(0o600));
    Ok(())
}

fn acquire_service_lock() -> Result<fs::File, String> {
    let file = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(LOCK_PATH)
        .map_err(|e| format!("无法打开锁文件 {LOCK_PATH}: {e}"))?;
    let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    if rc != 0 {
        return Err("已有 CorePilot 服务正在运行".into());
    }
    Ok(file)
}

fn run_lact_worker(args: &[String]) -> i32 {
    if args.len() != 2 {
        return 1;
    }
    let (Ok(uid), Ok(gid)) = (args[0].parse::<u32>(), args[1].parse::<u32>()) else {
        return 1;
    };
    if uid == 0 || gid == 0 {
        return 1;
    }
    unsafe {
        let (mut ruid, mut euid, mut suid) = (0u32, 0u32, 0u32);
        let (mut rgid, mut egid, mut sgid) = (0u32, 0u32, 0u32);
        if libc::getresuid(&mut ruid, &mut euid, &mut suid) != 0
            || libc::getresgid(&mut rgid, &mut egid, &mut sgid) != 0
            || ruid != uid || euid != uid || suid != uid
            || rgid != gid || egid != gid || sgid != gid
        {
            return 1;
        }
        let mut groups = [0u32; 1];
        if libc::getgroups(1, groups.as_mut_ptr()) != 0 {
            return 1;
        }
    }
    let mut input = String::new();
    if std::io::stdin().read_to_string(&mut input).is_err() {
        return 1;
    }
    let selection: Option<String> = match serde_json::from_str(&input) {
        Ok(v) => v,
        Err(_) => return 1,
    };
    let out = lact_client::worker_run(selection.as_deref());
    println!("{out}");
    0
}

fn peer_uid(stream: &UnixStream) -> Option<u32> {
    stream.peer_cred().ok().map(|c| c.uid())
}

async fn deliver_events(clients: &ClientMap, events: Vec<OutgoingEvent>) {
    if events.is_empty() {
        return;
    }
    let map = clients.lock().await;
    for ev in events {
        if let Some(tx) = map.get(&ev.client_id) {
            let _ = tx.try_send(ev.packet);
        }
    }
}

async fn handle_client(
    stream: UnixStream,
    client_id: u64,
    svc: Arc<Mutex<Service>>,
    clients: ClientMap,
    power: Arc<PowerOwner>,
    watch_wake: Arc<Notify>,
) {
    let mut requested_power = false;
    let allowed_uid = {
        let s = svc.lock().await;
        if s.stopping || s.clients.len() >= 12 {
            return;
        }
        s.uid
    };
    if peer_uid(&stream) != Some(allowed_uid) {
        return;
    }

    let (read_half, mut write_half) = stream.into_split();
    let (tx, mut rx) = mpsc::channel::<Vec<u8>>(32);
    {
        let mut s = svc.lock().await;
        if s.stopping || s.clients.len() >= 12 {
            return;
        }
        s.clients.insert(client_id);
    }
    clients.lock().await.insert(client_id, tx.clone());

    let writer_task = tokio::spawn(async move {
        while let Some(buf) = rx.recv().await {
            if tokio::time::timeout(Duration::from_secs(2), write_half.write_all(&buf))
                .await
                .is_err()
            {
                break;
            }
        }
        let _ = write_half.shutdown().await;
    });

    let mut meter = Some(Telemetry::new());
    let board = tokio::task::spawn_blocking(read_board).await.unwrap_or_default();
    let hello_pkt = {
        let s = svc.lock().await;
        let mut extra = Map::new();
        extra.insert("op".into(), Value::String("hello".into()));
        extra.insert("protocol".into(), Value::from(PROTOCOL_VERSION));
        extra.insert("memory".into(), Value::Array(board_inventory::memory_info(Some(&board))));
        extra.insert("board".into(), Value::Object(board));
        extra.insert("profile_events".into(), Value::Bool(true));
        encode_line(&Value::Object(s.power_reply(extra)))
    };
    if let Ok(bytes) = hello_pkt
        && tx.send(bytes).await.is_ok()
    {
        let mut reader = BufReader::new(read_half);
        let mut buf = Vec::with_capacity(1024);
        loop {
            buf.clear();
            let n = match reader.read_until(b'\n', &mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => n,
            };
            if n > MAX_LINE_BYTES || !buf.ends_with(b"\n") {
                break;
            }
            let mut op = String::new();
            let packet = match serde_json::from_slice::<Value>(&buf) {
                Ok(Value::Object(msg)) => {
                    if let Some(op_s) = msg.get("op").and_then(Value::as_str) {
                        op = op_s.chars().take(32).collect();
                    }
                    if op == "take_power" {
                        requested_power = true;
                        let valid_req = {
                            let s = svc.lock().await;
                            if s.stopping {
                                Err("服务正在退出".to_string())
                            } else if !s.clients.contains(&client_id) {
                                Err("客户端连接未通过验证".to_string())
                            } else if msg.len() != 1 {
                                Err("接管请求不接受额外参数".to_string())
                            } else {
                                Ok(())
                            }
                        };
                        let reply = match valid_req {
                            Ok(()) => {
                                let p_clone = power.clone();
                                let take_res = tokio::task::spawn_blocking(move || p_clone.take(client_id))
                                    .await
                                    .unwrap_or_else(|e| Err(e.to_string()));
                                let mut s = svc.lock().await;
                                match take_res {
                                    Ok(_) => {
                                        if s.clients.contains(&client_id) && s.power.is_active() {
                                            s.power_clients.insert(client_id);
                                        }
                                        let mut out = s.power_reply(Map::new());
                                        out.insert("op".into(), Value::String(op.clone()));
                                        encode_line(&Value::Object(out))
                                    }
                                    Err(err) => {
                                        let mut out = s.power_reply(s.pending_reply(Some(client_id)));
                                        out.insert("op".into(), Value::String(op.clone()));
                                        out.insert("error".into(), Value::String(err.chars().take(460).collect()));
                                        encode_line(&Value::Object(out))
                                    }
                                }
                            }
                            Err(err) => {
                                let s = svc.lock().await;
                                let mut out = s.power_reply(s.pending_reply(Some(client_id)));
                                out.insert("op".into(), Value::String(op.clone()));
                                out.insert("error".into(), Value::String(err));
                                encode_line(&Value::Object(out))
                            }
                        };
                        watch_wake.notify_one();
                        reply
                    } else if matches!(op.as_str(), "inventory" | "ru_guide" | "bios_registers" | "bios_ifr") {
                        let page = msg.get("page").and_then(Value::as_u64);
                        let valid = {
                            let s = svc.lock().await;
                            let fields_ok = if op == "bios_ifr" {
                                msg.len() == 2 && page.is_some()
                            } else {
                                msg.len() == 1
                            };
                            if s.stopping {
                                Err("服务正在退出".to_string())
                            } else if !s.clients.contains(&client_id) || !fields_ok {
                                Err(match op.as_str() {
                                    "inventory" => "只能从已验证的连接读取本机设备信息".to_string(),
                                    "bios_ifr" => "读取本机 IFR 需要已验证的连接和有效的页码。".to_string(),
                                    "bios_registers" => "只能从已验证的连接读取本机 BIOS 寄存器".to_string(),
                                    _ => "只能从已验证的连接核对本机 BIOS，不能指定路径或偏移。".to_string(),
                                })
                            } else {
                                Ok(())
                            }
                        };
                        let res = match valid {
                            Ok(()) if op == "inventory" => {
                                let b = tokio::task::spawn_blocking(read_board).await.unwrap_or_default();
                                let mut m = Map::new();
                                m.insert("board".into(), Value::Object(b));
                                Ok(m)
                            }
                            Ok(()) if op == "bios_ifr" => {
                                let page = page.expect("validated IFR page");
                                tokio::task::spawn_blocking(move || memory_rom::ifr_page(page))
                                    .await
                                    .unwrap_or_else(|e| Err(e.to_string()))
                            }
                            Ok(()) if op == "bios_registers" => {
                                let r = tokio::task::spawn_blocking(bios_registers::read)
                                    .await
                                    .unwrap_or_default();
                                let mut m = Map::new();
                                m.insert("registers".into(), Value::Object(r));
                                Ok(m)
                            }
                            Ok(()) => tokio::task::spawn_blocking(memory_rom::live)
                                .await
                                .unwrap_or_else(|e| Err(e.to_string())),
                            Err(e) => Err(e),
                        };
                        match res {
                            Ok(mut reply) => {
                                reply.insert("op".into(), Value::String(op.clone()));
                                encode_line(&Value::Object(reply))
                            }
                            Err(err) => {
                                let s = svc.lock().await;
                                let mut out = s.power_reply(s.pending_reply(Some(client_id)));
                                out.insert("op".into(), Value::String(op.clone()));
                                out.insert("error".into(), Value::String(err.chars().take(460).collect()));
                                encode_line(&Value::Object(out))
                            }
                        }
                    } else if op == "sample" {
                        let stopping = svc.lock().await.stopping;
                        if stopping {
                            let s = svc.lock().await;
                            let mut out = s.power_reply(s.pending_reply(Some(client_id)));
                            out.insert("op".into(), Value::String(op.clone()));
                            out.insert("error".into(), Value::String("服务正在退出".into()));
                            encode_line(&Value::Object(out))
                        } else {
                            let mut m = meter.take().unwrap_or_default();
                            let (returned, sample) = tokio::task::spawn_blocking(move || {
                                let sample = m.sample();
                                (m, sample)
                            })
                            .await
                            .unwrap_or_else(|_| (Telemetry::new(), Value::Null));
                            meter = Some(returned);
                            let s = svc.lock().await;
                            let mut extra = Map::new();
                            extra.insert("op".into(), Value::String(op.clone()));
                            extra.insert("sample".into(), sample);
                            encode_line(&Value::Object(s.power_reply(extra)))
                        }
                    } else {
                        let svc_clone = svc.clone();
                        let res = tokio::task::spawn_blocking(move || {
                            let mut s = svc_clone.blocking_lock();
                            s.request(client_id, &msg)
                        })
                        .await
                        .unwrap_or_else(|e| Err(e.to_string()));
                        watch_wake.notify_one();
                        match res {
                            Ok(mut reply) => {
                                reply.insert("op".into(), Value::String(op.clone()));
                                encode_line(&Value::Object(reply))
                            }
                            Err(err) => {
                                let s = svc.lock().await;
                                let mut out = s.power_reply(s.pending_reply(Some(client_id)));
                                out.insert("op".into(), Value::String(op.clone()));
                                let msg_s: String = err.chars().take(460).collect();
                                out.insert(
                                    "error".into(),
                                    Value::String(if msg_s.is_empty() { "请求格式不正确".into() } else { msg_s }),
                                );
                                encode_line(&Value::Object(out))
                            }
                        }
                    }
                }
                _ => {
                    let s = svc.lock().await;
                    let mut out = s.power_reply(s.pending_reply(Some(client_id)));
                    out.insert("op".into(), Value::String(op));
                    out.insert("error".into(), Value::String("请求格式不正确".into()));
                    encode_line(&Value::Object(out))
                }
            };
            if let Ok(bytes) = packet {
                if tx.send(bytes).await.is_err() {
                    break;
                }
            }
            tokio::task::yield_now().await;
        }
    }

    clients.lock().await.remove(&client_id);
    drop(tx);
    let _ = writer_task.await;

    let should_recover = {
        let mut s = svc.lock().await;
        s.holds.remove(&client_id);
        s.profile_watchers.remove(&client_id);
        s.clients.remove(&client_id);
        s.owner == Some(client_id)
    };
    if should_recover {
        let svc_clone = svc.clone();
        let _ = tokio::task::spawn_blocking(move || {
            let mut s = svc_clone.blocking_lock();
            if s.owner == Some(client_id)
                && let Err(e) = s.recover()
            {
                s.session.deadline = Some(Instant::now());
                log::error!("Client disconnect recovery failed: {e}");
            }
        })
        .await;
    }
    if requested_power {
        let p_clone = power.clone();
        let _ = tokio::task::spawn_blocking(move || {
            if let Err(e) = p_clone.release(client_id) {
                log::error!("Power service recovery will be retried: {e}");
            }
        })
        .await;
    }
    svc.lock().await.power_clients.remove(&client_id);
    watch_wake.notify_one();
}

async fn run_daemon(uid: u32, socket_path: &str, state_dir: &Path) -> Result<(), String> {
    let power = Arc::new(PowerOwner::default());
    let sock_p = Path::new(socket_path);
    let runtime_dir = sock_p.parent();
    let svc = Arc::new(Mutex::new(Service::new(uid, state_dir, runtime_dir, power.clone())));
    let clients: ClientMap = Arc::new(Mutex::new(HashMap::new()));

    let p_init = power.clone();
    let _ = tokio::task::spawn_blocking(move || {
        if let Err(e) = p_init.cleanup() {
            log::error!("Power service cleanup will be retried: {e}");
        }
    })
    .await;

    let _ = fs::remove_file(sock_p);
    let listener = UnixListener::bind(sock_p).map_err(|e| format!("无法监听 {socket_path}: {e}"))?;
    fs::set_permissions(sock_p, fs::Permissions::from_mode(0o600)).map_err(|e| e.to_string())?;
    unsafe {
        if let Ok(cpath) = std::ffi::CString::new(socket_path) {
            libc::chown(cpath.as_ptr(), uid, u32::MAX);
        }
    }

    let watch_wake = Arc::new(Notify::new());
    let (stop_tx, mut stop_rx) = tokio::sync::watch::channel(false);
    let stop_watch = stop_tx.clone();
    let svc_watch = svc.clone();
    let clients_watch = clients.clone();
    let power_watch = power.clone();
    let wake_watch = watch_wake.clone();

    let watch_task = tokio::spawn(async move {
        let mut due = Instant::now();
        let mut retry_in_flight = false;
        let (retry_tx, mut retry_rx) = mpsc::channel::<()>(1);
        loop {
            if *stop_watch.borrow() {
                break;
            }
            while retry_rx.try_recv().is_ok() {
                retry_in_flight = false;
            }
            let now = Instant::now();
            let (deadline, needs_tick) = {
                let s = svc_watch.lock().await;
                let active = power_watch.is_active() || s.owned || !s.holds.is_empty();
                (s.session.deadline, active)
            };
            let timeout_due = deadline.is_some_and(|d| now >= d);
            if timeout_due {
                let svc_c = svc_watch.clone();
                let (writer, fan_override, recovery_failed, packet) = tokio::task::spawn_blocking(move || {
                    let mut s = svc_c.blocking_lock();
                    let writer = s.owner;
                    let fan_override = s.session.fan_override;
                    match s.recover() {
                        Ok(mut reply) => {
                            reply.insert("op".into(), Value::String("timeout".into()));
                            (writer, fan_override, false, encode_line(&Value::Object(reply)).ok())
                        }
                        Err(e) => {
                            log::error!("Timeout recovery failed: {e}");
                            let mut reply = s.power_reply(s.pending_reply(writer));
                            reply.insert("op".into(), Value::String("timeout".into()));
                            reply.insert("restored".into(), Value::Bool(false));
                            reply.insert(
                                "error".into(),
                                Value::String(format!("超时恢复失败，{e}").chars().take(460).collect()),
                            );
                            (writer, fan_override, true, encode_line(&Value::Object(reply)).ok())
                        }
                    }
                })
                .await
                .unwrap_or((None, false, true, None));
                if let (Some(cid), Some(pkt)) = (writer, packet)
                    && (!recovery_failed || fan_override)
                {
                    deliver_events(&clients_watch, vec![OutgoingEvent { client_id: cid, packet: pkt }]).await;
                }
                if recovery_failed {
                    let _ = stop_watch.send(true);
                    break;
                }
            }
            let retry_due = power_watch.retry_due();
            let now = Instant::now();
            let mut sleep_for = if needs_tick || retry_due {
                if now >= due {
                    if retry_due && !retry_in_flight {
                        retry_in_flight = true;
                        let pc = power_watch.clone();
                        let rtx = retry_tx.clone();
                        let wake = wake_watch.clone();
                        tokio::task::spawn_blocking(move || {
                            if let Err(e) = pc.cleanup() {
                                log::error!("Power service recovery will be retried: {e}");
                            }
                            let _ = rtx.blocking_send(());
                            wake.notify_one();
                        });
                    }
                    if needs_tick {
                        let svc_c = svc_watch.clone();
                        let events = tokio::task::spawn_blocking(move || {
                            let mut s = svc_c.blocking_lock();
                            let mut evs = Vec::new();
                            s.tick(now, &mut evs);
                            evs
                        })
                        .await
                        .unwrap_or_default();
                        deliver_events(&clients_watch, events).await;
                    }
                    due = now + Duration::from_secs(1);
                }
                due.saturating_duration_since(Instant::now())
            } else {
                due = now;
                Duration::from_secs(5)
            };
            let current_deadline = svc_watch.lock().await.session.deadline;
            if let Some(dl) = current_deadline {
                sleep_for = sleep_for.min(dl.saturating_duration_since(Instant::now()));
            }
            if sleep_for.is_zero() {
                tokio::task::yield_now().await;
                continue;
            }
            tokio::select! {
                _ = tokio::time::sleep(sleep_for) => {}
                _ = wake_watch.notified() => {}
            }
        }
    });

    let mut sigterm = signal(SignalKind::terminate()).map_err(|e| e.to_string())?;
    let mut sigint = signal(SignalKind::interrupt()).map_err(|e| e.to_string())?;
    let next_id = AtomicU64::new(1);

    loop {
        tokio::select! {
            _ = sigterm.recv() => { let _ = stop_tx.send(true); break; }
            _ = sigint.recv() => { let _ = stop_tx.send(true); break; }
            _ = stop_rx.changed() => { if *stop_rx.borrow() { break; } }
            accepted = listener.accept() => {
                match accepted {
                    Ok((stream, _)) => {
                        let cid = next_id.fetch_add(1, Ordering::Relaxed);
                        tokio::spawn(handle_client(stream, cid, svc.clone(), clients.clone(), power.clone(), watch_wake.clone()));
                    }
                    Err(e) => {
                        log::warn!("Accept error: {e}");
                    }
                }
            }
        }
    }

    svc.lock().await.stopping = true;
    watch_task.abort();
    clients.lock().await.clear();

    let svc_fin = svc.clone();
    let _ = tokio::task::spawn_blocking(move || {
        let mut s = svc_fin.blocking_lock();
        if let Err(e) = s.recover() {
            log::error!("Shutdown recovery error: {e}");
        }
    })
    .await;
    let p_fin = power.clone();
    let _ = tokio::task::spawn_blocking(move || {
        if let Err(e) = p_fin.shutdown() {
            log::error!("Power shutdown error: {e}");
        }
    })
    .await;
    let _ = fs::remove_file(sock_p);
    Ok(())
}

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let args: Vec<String> = std::env::args().collect();
    let sub = args.get(1).map(String::as_str).unwrap_or("run");

    match sub {
        "--version" => println!("{}", env!("CARGO_PKG_VERSION")),
        "init-lock" => {
            if let Err(e) = init_lock_file() {
                eprintln!("{e}");
                std::process::exit(1);
            }
        }
        "lact-worker" => {
            std::process::exit(run_lact_worker(&args[2..]));
        }
        "restore-power" => {
            if unsafe { libc::geteuid() != 0 } {
                eprintln!("仅允许系统服务恢复电源管理");
                std::process::exit(1);
            }
            if let Err(e) = PowerOwner::default().cleanup() {
                eprintln!("{e}");
                std::process::exit(1);
            }
        }
        "restore-gpu-boost" => {
            if let Err(e) = gpu_boost::restore() {
                eprintln!("{e}");
                std::process::exit(1);
            }
        }
        "restore-gpu-target" => {
            if let Err(e) = gpu_target::restore() {
                eprintln!("{e}");
                std::process::exit(1);
            }
        }
        "check-rom" => {
            if args.get(2).map(String::as_str) == Some("--live") {
                match memory_rom::live() {
                    Ok(info) => println!("{}", serde_json::to_string(&info).unwrap()),
                    Err(e) => {
                        eprintln!("{e}");
                        std::process::exit(1);
                    }
                }
            } else {
                let Some(path) = args.get(2) else {
                    eprintln!("用法: corepilot-service check-rom <bios.rom|--live>");
                    std::process::exit(2);
                };
                match fs::read(path).map_err(|e| e.to_string()).and_then(|d| memory_rom::inspect_image(&d)) {
                    Ok(info) => println!("{}", serde_json::to_string_pretty(&info).unwrap()),
                    Err(e) => {
                        eprintln!("{e}");
                        std::process::exit(1);
                    }
                }
            }
        }
        "check-lact" => {
            if let Err(e) = lact_client::list_profiles(lact_client::SOCKET_PATH) {
                eprintln!("{e}");
                std::process::exit(1);
            }
        }
        "wait-ready" => {
            use std::io::BufRead;
            use std::os::unix::net::UnixStream as StdUnixStream;
            let mut connected = false;
            for _ in 0..60 {
                if let Ok(stream) = StdUnixStream::connect(SOCKET_PATH) {
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
                    let mut line = String::new();
                    let mut reader = std::io::BufReader::new(stream);
                    if reader.read_line(&mut line).is_ok()
                        && let Ok(val) = serde_json::from_str::<Value>(&line)
                        && val.get("protocol").and_then(Value::as_u64) == Some(u64::from(PROTOCOL_VERSION))
                    {
                        println!("已连接 CorePilot 系统服务");
                        connected = true;
                        break;
                    }
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            if !connected {
                eprintln!("连接服务失败。请查看 journalctl -u corepilot.service");
                std::process::exit(1);
            }
        }
        "bios-registers" => {
            let regs = bios_registers::read();
            println!("{}", serde_json::to_string_pretty(&regs).unwrap());
        }
        "probe" => {
            let board = read_board();
            let memory = board_inventory::memory_info(Some(&board));
            let settings = service::full_settings();
            let mut meter = Telemetry::new();
            let sample = meter.sample();
            let out = json!({
                "board": board,
                "memory": memory,
                "settings": settings,
                "sample": sample,
            });
            println!("{}", serde_json::to_string(&out).unwrap());
        }
        "run" => {
            let uid: u32 = std::env::var("COREPILOT_UID")
                .ok()
                .and_then(|s| s.parse().ok())
                .unwrap_or(0);
            if unsafe { libc::geteuid() != 0 } || uid == 0 {
                eprintln!("Invalid service identity");
                std::process::exit(1);
            }
            let _lock = match acquire_service_lock() {
                Ok(f) => f,
                Err(e) => {
                    eprintln!("{e}");
                    std::process::exit(1);
                }
            };
            configure_msr();
            let rt = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .expect("tokio runtime");
            if let Err(e) = rt.block_on(run_daemon(uid, SOCKET_PATH, Path::new("/var/lib/corepilot"))) {
                eprintln!("{e}");
                std::process::exit(1);
            }
        }
        other => {
            eprintln!("Unknown command: {other}");
            std::process::exit(2);
        }
    }
    let _ = json!(null);
}

#[cfg(test)]
mod client_tests {
    use super::*;

    #[test]
    fn independent_clients_can_sample_and_disconnect() {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let uid = unsafe { libc::geteuid() };
            let power = Arc::new(PowerOwner::default());
            let state = std::env::temp_dir().join(format!("corepilot-client-test-{}", std::process::id()));
            let svc = Arc::new(Mutex::new(Service::new(uid, &state, None, power.clone())));
            let clients: ClientMap = Arc::new(Mutex::new(HashMap::new()));
            let mut tasks = Vec::new();
            for id in [1, 2] {
                let (server, client) = UnixStream::pair().unwrap();
                let (s, c, p) = (svc.clone(), clients.clone(), power.clone());
                tasks.push(tokio::spawn(handle_client(server, id, s, c, p, Arc::new(Notify::new()))));
                tasks.push(tokio::spawn(async move {
                    let (input, mut output) = client.into_split();
                    let mut reader = BufReader::new(input);
                    let mut line = String::new();
                    reader.read_line(&mut line).await.unwrap();
                    assert_eq!(serde_json::from_str::<Value>(&line).unwrap()["op"], "hello");
                    for operation in std::iter::repeat_n("watch_profiles", 32).chain(["sample", "sample"]) {
                        output.write_all(format!("{{\"op\":\"{operation}\"}}\n").as_bytes()).await.unwrap();
                        line.clear();
                        reader.read_line(&mut line).await.unwrap();
                        let reply: Value = serde_json::from_str(&line).unwrap();
                        assert_eq!(reply["op"], operation);
                        assert!(reply.get("error").is_none(), "{reply}");
                        if operation == "sample" {
                            assert!(reply["sample"].is_object());
                        }
                    }
                }));
            }
            for task in tasks { task.await.unwrap(); }
            assert!(clients.lock().await.is_empty());
            assert!(svc.lock().await.clients.is_empty());
        });
    }
}
