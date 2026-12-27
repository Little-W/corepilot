// SPDX-License-Identifier: GPL-3.0-only
//! Threaded Unix socket JSON-lines bridge to corepilot-service + background peripherals/inventory.

use crate::i18n::tr;
use crate::inventory::{Inventory, merge_report};
use crate::service_text::{localize_reply, message};
use corepilot_hw::peripherals::Peripherals;
use corepilot_hw::telemetry::Telemetry;
use corepilot_protocol::{MAX_LINE_BYTES, PROTOCOL_VERSION, SOCKET_PATH};
use serde_json::{Map, Value, json};
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub enum BridgeEvent {
    Message(Map<String, Value>),
    Disconnected(String),
    Devices {
        latest: Map<String, Value>,
        report: Map<String, Value>,
    },
}

enum WorkerCmd {
    Poll,
    RefreshInventory,
    Stop,
}

const POLL_QUEUED: u8 = 1;
const POLL_PERIPHERALS: u8 = 2;

fn queue_poll(tx: &mpsc::Sender<WorkerCmd>, pending: &AtomicU8, peripherals: bool) {
    let flags = POLL_QUEUED | if peripherals { POLL_PERIPHERALS } else { 0 };
    if pending.fetch_or(flags, Ordering::AcqRel) & POLL_QUEUED == 0
        && tx.send(WorkerCmd::Poll).is_err()
    {
        pending.store(0, Ordering::Release);
    }
}

fn send_event(
    tx: &mpsc::Sender<BridgeEvent>,
    wake: &Mutex<Option<Box<dyn Fn() + Send + Sync>>>,
    wake_pending: &AtomicBool,
    ev: BridgeEvent,
) {
    if tx.send(ev).is_ok()
        && !wake_pending.swap(true, Ordering::AcqRel)
        && let Some(cb) = wake.lock().unwrap().as_ref()
    {
        cb();
    }
}

fn create_stop_event() -> Option<Arc<OwnedFd>> {
    let fd = unsafe { libc::eventfd(0, libc::EFD_NONBLOCK | libc::EFD_CLOEXEC) };
    (fd >= 0).then(|| Arc::new(unsafe { OwnedFd::from_raw_fd(fd) }))
}

fn signal_stop_event(efd: Option<&OwnedFd>) {
    if let Some(fd) = efd {
        let val = 1u64.to_ne_bytes();
        unsafe {
            libc::write(fd.as_raw_fd(), val.as_ptr().cast(), val.len());
        }
    }
}

fn wait_for_stop(efd: Option<&OwnedFd>, timeout: Duration) {
    if let Some(fd) = efd {
        let mut pfd = libc::pollfd {
            fd: fd.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        let ms = timeout.as_millis().min(i32::MAX as u128) as i32;
        unsafe {
            libc::poll(&mut pfd, 1, ms);
        }
    } else {
        thread::sleep(timeout);
    }
}

pub struct Bridge {
    ready: Arc<AtomicBool>,
    lease: Arc<Mutex<Option<UnixStream>>>,
    sampling: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    stop_event: Option<Arc<OwnedFd>>,
    cmd_tx: mpsc::Sender<WorkerCmd>,
    pending_poll: Arc<AtomicU8>,
    out_tx: Arc<Mutex<Option<mpsc::Sender<Vec<u8>>>>>,
    event_rx: mpsc::Receiver<BridgeEvent>,
    wake: Arc<Mutex<Option<Box<dyn Fn() + Send + Sync>>>>,
    wake_pending: Arc<AtomicBool>,
    board: Arc<Mutex<Map<String, Value>>>,
    latest: Arc<Mutex<Map<String, Value>>>,
    report: Arc<Mutex<Map<String, Value>>>,
    net_thread: Option<JoinHandle<()>>,
    bg_thread: Option<JoinHandle<()>>,
}

impl Bridge {
    /// Read the previous instance's power connection before GTK or D-Bus
    /// starts any helper processes. Only accept the local service socket.
    pub fn inherited_power_connection() -> Option<UnixStream> {
        let val = std::env::var("COREPILOT_RESTART_FD").ok()?;
        let fd: i32 = val.parse().ok().filter(|&n| n >= 3)?;
        let copy = unsafe { libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 3) };
        if copy < 0 {
            return None;
        }
        // fcntl created a new descriptor owned by this stream.
        let stream = unsafe { UnixStream::from_raw_fd(copy) };
        let addr = stream.peer_addr().ok()?;
        if addr.as_pathname()? != std::path::Path::new(SOCKET_PATH) {
            return None;
        }
        unsafe { libc::close(fd) };
        Some(stream)
    }

    pub fn new(socket_path: Option<&str>) -> Self {
        Self::with_connection(socket_path, None)
    }

    pub fn with_connection(socket_path: Option<&str>, previous: Option<UnixStream>) -> Self {
        let path = socket_path.unwrap_or(SOCKET_PATH).to_string();
        let ready = Arc::new(AtomicBool::new(false));
        let sampling = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));
        let stop_event = create_stop_event();
        let (event_tx, event_rx) = mpsc::channel::<BridgeEvent>();
        let (cmd_tx, cmd_rx) = mpsc::channel::<WorkerCmd>();
        let pending_poll = Arc::new(AtomicU8::new(0));
        let wake: Arc<Mutex<Option<Box<dyn Fn() + Send + Sync>>>> = Arc::new(Mutex::new(None));
        let wake_pending = Arc::new(AtomicBool::new(false));
        let out_tx: Arc<Mutex<Option<mpsc::Sender<Vec<u8>>>>> = Arc::new(Mutex::new(None));
        let board = Arc::new(Mutex::new(Map::new()));
        let latest = Arc::new(Mutex::new(Map::new()));
        let report = Arc::new(Mutex::new(Map::new()));
        let lease = Arc::new(Mutex::new(previous));

        // Network reader/writer thread
        let net_ready = ready.clone();
        let net_sampling = sampling.clone();
        let net_stop = stop.clone();
        let net_stop_event = stop_event.clone();
        let net_events = event_tx.clone();
        let net_wake = wake.clone();
        let net_wake_pending = wake_pending.clone();
        let net_out = out_tx.clone();
        let net_board = board.clone();
        let net_prev = lease.clone();
        let net_path = path.clone();

        let net_thread = thread::spawn(move || {
            while !net_stop.load(Ordering::Relaxed) {
                let err = run_socket_session(
                    &net_path,
                    &net_ready,
                    &net_sampling,
                    &net_stop,
                    net_stop_event.as_deref(),
                    &net_events,
                    &net_wake,
                    &net_wake_pending,
                    &net_out,
                    &net_board,
                    &net_prev,
                );
                net_ready.store(false, Ordering::SeqCst);
                net_prev.lock().unwrap().take();
                net_sampling.store(false, Ordering::SeqCst);
                *net_out.lock().unwrap() = None;
                net_board.lock().unwrap().clear();
                if !net_stop.load(Ordering::Relaxed) {
                    send_event(
                        &net_events,
                        &net_wake,
                        &net_wake_pending,
                        BridgeEvent::Disconnected(message(&err)),
                    );
                    wait_for_stop(net_stop_event.as_deref(), Duration::from_secs(3));
                }
            }
        });

        // Background telemetry / peripherals / inventory thread
        let bg_ready = ready.clone();
        let bg_stop = stop.clone();
        let bg_events = event_tx;
        let bg_wake = wake.clone();
        let bg_wake_pending = wake_pending.clone();
        let bg_board = board.clone();
        let bg_latest = latest.clone();
        let bg_report = report.clone();
        let bg_pending_poll = pending_poll.clone();

        let bg_thread = thread::spawn(move || {
            let mut fallback = Telemetry::new();
            let mut periph = Peripherals::new();
            let mut inv = Inventory::new();
            while !bg_stop.load(Ordering::Relaxed) {
                let Ok(cmd) = cmd_rx.recv() else { break };
                match cmd {
                    WorkerCmd::Stop => break,
                    WorkerCmd::RefreshInventory => {
                        let devs_val = periph.sample();
                        let devs = devs_val.as_object().cloned().unwrap_or_default();
                        let gpus = devs
                            .get("gpus")
                            .and_then(Value::as_array)
                            .cloned()
                            .unwrap_or_default();
                        let b = bg_board.lock().unwrap().clone();
                        let details = inv.sample(&gpus, b.is_empty(), true);
                        let merged = merge_report(&details, &devs, (!b.is_empty()).then_some(&b));
                        *bg_latest.lock().unwrap() = devs.clone();
                        *bg_report.lock().unwrap() = merged.clone();
                        send_event(
                            &bg_events,
                            &bg_wake,
                            &bg_wake_pending,
                            BridgeEvent::Devices { latest: devs, report: merged },
                        );
                    }
                    WorkerCmd::Poll => {
                        let peripherals = bg_pending_poll.swap(0, Ordering::AcqRel) & POLL_PERIPHERALS != 0;
                        if peripherals {
                            let devs_val = periph.sample();
                            let devs = devs_val.as_object().cloned().unwrap_or_default();
                            let gpus = devs
                                .get("gpus")
                                .and_then(Value::as_array)
                                .cloned()
                                .unwrap_or_default();
                            let b = bg_board.lock().unwrap().clone();
                            let details = inv.sample(&gpus, b.is_empty(), false);
                            let merged = merge_report(&details, &devs, (!b.is_empty()).then_some(&b));
                            *bg_latest.lock().unwrap() = devs.clone();
                            *bg_report.lock().unwrap() = merged.clone();
                            send_event(
                                &bg_events,
                                &bg_wake,
                                &bg_wake_pending,
                                BridgeEvent::Devices { latest: devs, report: merged },
                            );
                        }
                        if !bg_ready.load(Ordering::Relaxed) {
                            let sample = fallback.sample();
                            if !bg_ready.load(Ordering::Relaxed) && !bg_stop.load(Ordering::Relaxed) {
                                let mut m = Map::new();
                                m.insert("sample".into(), sample);
                                send_event(
                                    &bg_events,
                                    &bg_wake,
                                    &bg_wake_pending,
                                    BridgeEvent::Message(m),
                                );
                            }
                        }
                    }
                }
            }
        });

        Self {
            ready,
            lease,
            sampling,
            stop,
            stop_event,
            cmd_tx,
            pending_poll,
            out_tx,
            event_rx,
            wake,
            wake_pending,
            board,
            latest,
            report,
            net_thread: Some(net_thread),
            bg_thread: Some(bg_thread),
        }
    }

    pub fn set_wake(&self, callback: impl Fn() + Send + Sync + 'static) {
        *self.wake.lock().unwrap() = Some(Box::new(callback));
    }

    pub fn is_ready(&self) -> bool {
        self.ready.load(Ordering::Relaxed)
    }

    pub fn drain_events(&self) -> Vec<BridgeEvent> {
        self.wake_pending.store(false, Ordering::Release);
        let mut out = Vec::new();
        while let Ok(ev) = self.event_rx.try_recv() {
            out.push(ev);
        }
        out
    }

    pub fn send_op(&self, op: &str) -> bool {
        self.send_json(json!({"op": op}))
    }

    pub fn send_json(&self, val: Value) -> bool {
        if !self.is_ready() {
            return false;
        }
        let Ok(mut raw) = serde_json::to_vec(&val) else {
            return false;
        };
        raw.push(b'\n');
        if raw.len() > MAX_LINE_BYTES {
            return false;
        }
        let guard = self.out_tx.lock().unwrap();
        if let Some(ref tx) = *guard {
            tx.send(raw).is_ok()
        } else {
            false
        }
    }

    pub fn poll(&self, peripherals: bool) {
        let ready = self.is_ready();
        if peripherals || !ready {
            queue_poll(&self.cmd_tx, &self.pending_poll, peripherals);
        }
        if ready && !self.sampling.swap(true, Ordering::SeqCst)
            && !self.send_op("sample")
        {
            self.sampling.store(false, Ordering::SeqCst);
        }
    }

    pub fn refresh_inventory(&self) {
        if self.is_ready() {
            self.send_op("inventory");
        }
        let _ = self.cmd_tx.send(WorkerCmd::RefreshInventory);
    }

    pub fn request_bios_registers(&self) -> bool {
        self.send_op("bios_registers")
    }

    pub fn board(&self) -> Map<String, Value> {
        self.board.lock().unwrap().clone()
    }

    pub fn latest_devices(&self) -> Map<String, Value> {
        self.latest.lock().unwrap().clone()
    }

    pub fn report(&self) -> Map<String, Value> {
        self.report.lock().unwrap().clone()
    }

    /// Keep power management active across a language restart until the
    /// replacement client gets a reply to its own take_power request.
    pub fn handover(&self) -> Option<UnixStream> {
        self.lease.lock().unwrap().take()
    }

    pub fn close(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        *self.out_tx.lock().unwrap() = None;
        *self.wake.lock().unwrap() = None;
        signal_stop_event(self.stop_event.as_deref());
        let _ = self.cmd_tx.send(WorkerCmd::Stop);
        if let Some(h) = self.net_thread.take() {
            let _ = h.join();
        }
        if let Some(h) = self.bg_thread.take() {
            let _ = h.join();
        }
    }
}

impl Drop for Bridge {
    fn drop(&mut self) {
        self.close();
    }
}

#[allow(clippy::too_many_arguments)]
fn run_socket_session(
    path: &str,
    ready: &AtomicBool,
    sampling: &AtomicBool,
    stop: &AtomicBool,
    stop_event: Option<&OwnedFd>,
    events: &mpsc::Sender<BridgeEvent>,
    wake: &Mutex<Option<Box<dyn Fn() + Send + Sync>>>,
    wake_pending: &AtomicBool,
    out_slot: &Mutex<Option<mpsc::Sender<Vec<u8>>>>,
    board_slot: &Mutex<Map<String, Value>>,
    prev_fd: &Mutex<Option<UnixStream>>,
) -> String {
    let mut stream = match UnixStream::connect(path) {
        Ok(s) => s,
        Err(e) => return e.to_string(),
    };
    if path == SOCKET_PATH {
        unsafe {
            let mut cred: libc::ucred = std::mem::zeroed();
            let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
            if libc::getsockopt(
                stream.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_PEERCRED,
                (&mut cred as *mut libc::ucred).cast(),
                &mut len,
            ) != 0
                || cred.uid != 0
            {
                return tr("系统服务身份无效", "Could not verify the system service").into();
            }
        }
    }
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    let mut writer_stream = match stream.try_clone() {
        Ok(s) => s,
        Err(e) => return e.to_string(),
    };
    let (tx, rx) = mpsc::channel::<Vec<u8>>();
    *out_slot.lock().unwrap() = Some(tx);
    let writer_err: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let writer_err_slot = writer_err.clone();
    let writer = thread::Builder::new()
        .name("corepilot-bridge-tx".into())
        .spawn(move || {
            while let Ok(pkt) = rx.recv() {
                if let Err(e) = writer_stream.write_all(&pkt) {
                    *writer_err_slot.lock().unwrap() = Some(e.to_string());
                    break;
                }
            }
        });
    let writer = match writer {
        Ok(w) => w,
        Err(e) => {
            *out_slot.lock().unwrap() = None;
            return e.to_string();
        }
    };

    let mut buf = Vec::with_capacity(65536);
    let mut tmp = [0u8; 32768];
    let mut hello_seen = false;
    let started = Instant::now();
    let mut err_msg = String::new();

    while !stop.load(Ordering::Relaxed) {
        if let Some(err) = writer_err.lock().unwrap().take() {
            err_msg = err;
            break;
        }
        let timeout_ms = if hello_seen {
            if stop_event.is_some() { -1 } else { 250 }
        } else {
            let rem = Duration::from_secs(5).saturating_sub(started.elapsed());
            if rem.is_zero() {
                err_msg = tr("系统服务没有响应", "The system service did not respond").into();
                break;
            }
            let ms = rem.as_millis().min(i32::MAX as u128) as i32;
            if stop_event.is_some() { ms } else { ms.min(250) }
        };
        let mut fds = [
            libc::pollfd {
                fd: stream.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: stop_event.map_or(-1, AsRawFd::as_raw_fd),
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        let nfds = if stop_event.is_some() { 2 } else { 1 };
        let rc = unsafe { libc::poll(fds.as_mut_ptr(), nfds, timeout_ms) };
        if rc < 0 {
            let e = std::io::Error::last_os_error();
            if e.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            err_msg = e.to_string();
            break;
        }
        if rc == 0 {
            if !hello_seen && started.elapsed() >= Duration::from_secs(5) {
                err_msg = tr("系统服务没有响应", "The system service did not respond").into();
                break;
            }
            continue;
        }
        if nfds == 2 && (fds[1].revents & libc::POLLIN) != 0 {
            break;
        }
        if (fds[0].revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR)) == 0 {
            continue;
        }
        match stream.read(&mut tmp) {
            Ok(0) => {
                err_msg = tr("系统服务已断开", "System service disconnected").into();
                break;
            }
            Ok(n) => {
                buf.extend_from_slice(&tmp[..n]);
                let mut consumed = 0usize;
                let mut failed = false;
                while let Some(rel) = buf[consumed..].iter().position(|&b| b == b'\n') {
                    let end = consumed + rel + 1;
                    let val: Value = match serde_json::from_slice(&buf[consumed..end]) {
                        Ok(v) => v,
                        Err(e) => {
                            err_msg = e.to_string();
                            failed = true;
                            break;
                        }
                    };
                    consumed = end;
                    let Some(obj) = val.as_object().cloned() else {
                        err_msg = tr("服务响应无效", "Invalid service response").into();
                        failed = true;
                        break;
                    };
                    let op = obj.get("op").and_then(Value::as_str).unwrap_or("");
                    if !hello_seen {
                        if op != "hello"
                            || obj.get("protocol").and_then(Value::as_u64) != Some(u64::from(PROTOCOL_VERSION))
                        {
                            err_msg = obj
                                .get("error")
                                .and_then(Value::as_str)
                                .map(str::to_string)
                                .unwrap_or_else(|| tr("系统服务版本不匹配", "Service version mismatch").into());
                            failed = true;
                            break;
                        }
                        hello_seen = true;
                        ready.store(true, Ordering::SeqCst);
                    }
                    if op == "sample" {
                        sampling.store(false, Ordering::SeqCst);
                    }
                    if op == "take_power" {
                        *prev_fd.lock().unwrap() = stream.try_clone().ok();
                    }
                    if matches!(op, "hello" | "inventory")
                        && let Some(b) = obj.get("board").and_then(Value::as_object)
                    {
                        *board_slot.lock().unwrap() = b.clone();
                    }
                    send_event(
                        events,
                        wake,
                        wake_pending,
                        BridgeEvent::Message(localize_reply(obj)),
                    );
                }
                if failed {
                    break;
                }
                if consumed > 0 {
                    buf.drain(..consumed);
                }
                if buf.len() > MAX_LINE_BYTES * 2 {
                    err_msg = tr("系统服务响应过长", "The service response is too large").into();
                    break;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => {
                err_msg = e.to_string();
                break;
            }
        }
    }
    *out_slot.lock().unwrap() = None;
    let _ = writer.join();
    err_msg
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slow_sampler_coalesces_polls_and_preserves_device_refresh() {
        let (tx, rx) = mpsc::channel();
        let pending = AtomicU8::new(0);
        queue_poll(&tx, &pending, false);
        assert!(matches!(rx.try_recv(), Ok(WorkerCmd::Poll)));
        assert_eq!(pending.swap(0, Ordering::AcqRel), POLL_QUEUED);

        // The worker is busy. Repeated polls leave one follow-up request,
        // including a device refresh requested among the other polls.
        for index in 0..1000 {
            queue_poll(&tx, &pending, index == 500);
        }
        assert!(matches!(rx.try_recv(), Ok(WorkerCmd::Poll)));
        assert!(rx.try_recv().is_err());
        assert_eq!(pending.swap(0, Ordering::AcqRel), POLL_QUEUED | POLL_PERIPHERALS);

        queue_poll(&tx, &pending, false);
        assert!(matches!(rx.try_recv(), Ok(WorkerCmd::Poll)));
        assert_eq!(pending.swap(0, Ordering::AcqRel), POLL_QUEUED);
    }

    #[test]
    fn socket_bridge_wakes_immediately_and_closes_without_polling() {
        use std::io::{BufRead, BufReader};
        use std::os::unix::net::UnixListener;

        let dir = std::env::temp_dir().join(format!("corepilot-bridge-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let sock_path = dir.join("test.sock");
        let listener = UnixListener::bind(&sock_path).unwrap();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let hello = json!({"op": "hello", "protocol": PROTOCOL_VERSION});
            writeln!(stream, "{hello}").unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap() > 0 {
                let req: Value = serde_json::from_str(&line).unwrap();
                assert_eq!(req["op"], "status");
                let reply = json!({"op": "status", "ok": true});
                writeln!(stream, "{reply}").unwrap();
            }
        });

        let (wake_tx, wake_rx) = mpsc::channel();
        let mut bridge = Bridge::new(Some(sock_path.to_str().unwrap()));
        bridge.set_wake(move || {
            let _ = wake_tx.send(Instant::now());
        });
        let started = Instant::now();
        let mut saw_hello = false;
        while !saw_hello && started.elapsed() < Duration::from_secs(2) {
            if let Ok(events) = wake_rx.recv_timeout(Duration::from_millis(50)) {
                let _ = events;
            }
            for ev in bridge.drain_events() {
                if matches!(ev, BridgeEvent::Message(ref m) if m.get("op") == Some(&json!("hello"))) {
                    saw_hello = true;
                }
            }
        }
        assert!(bridge.is_ready() && saw_hello);
        let send_at = Instant::now();
        assert!(bridge.send_op("status"));
        let woke_at = wake_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        assert!(woke_at.duration_since(send_at) < Duration::from_millis(200));
        let events = bridge.drain_events();
        assert!(events.iter().any(|ev| matches!(ev, BridgeEvent::Message(m) if m.get("op") == Some(&json!("status")))));
        let close_at = Instant::now();
        bridge.close();
        assert!(close_at.elapsed() < Duration::from_millis(250));
        server.join().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
