// SPDX-License-Identifier: GPL-3.0-only
//! IPC host for the KDE Quick Power Panel (plasma/corepilot-plasma --standby).

use crate::host::data_file;
use serde_json::{Value, json};
use std::env;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::thread;

#[derive(Debug, Clone)]
pub struct PlasmaCommand {
    pub op: String,
    pub value: String,
}

#[derive(Default)]
struct Pending {
    show: Option<((i32, i32), Arc<Value>)>,
    state: Option<Arc<Value>>,
}

struct Outbox {
    pending: Mutex<Option<Pending>>,
    ready: Condvar,
}

impl Outbox {
    fn new() -> Self {
        Self {
            pending: Mutex::new(Some(Pending::default())),
            ready: Condvar::new(),
        }
    }

    fn send(&self, position: Option<(i32, i32)>, state: Arc<Value>) -> bool {
        let mut slot = self.pending.lock().unwrap();
        let Some(pending) = slot.as_mut() else {
            return false;
        };
        // The display frame must precede any replacements of the ordinary state.
        let replaced = if let Some(position) = position {
            pending
                .show
                .replace((position, state))
                .map(|(_, state)| state)
        } else {
            pending.state.replace(state)
        };
        drop(slot);
        self.ready.notify_one();
        drop(replaced);
        true
    }

    fn close(&self) -> bool {
        let pending = self.pending.lock().unwrap().take();
        self.ready.notify_one();
        pending.is_some()
    }

    fn is_closed(&self) -> bool {
        self.pending.lock().unwrap().is_none()
    }

    fn write(&self, mut input: ChildStdin) {
        loop {
            let (position, state) = {
                let mut slot = self.pending.lock().unwrap();
                loop {
                    let Some(pending) = slot.as_mut() else { return };
                    if let Some((position, state)) = pending.show.take() {
                        break (Some(position), state);
                    }
                    if let Some(state) = pending.state.take() {
                        break (None, state);
                    }
                    slot = self.ready.wait(slot).unwrap();
                }
            };
            let result = (|| -> std::io::Result<()> {
                let mut raw = if let Some(position) = position {
                    serde_json::to_vec(&json!({"show": position, "state": state.as_ref()}))
                } else {
                    serde_json::to_vec(state.as_ref())
                }
                .map_err(std::io::Error::other)?;
                raw.push(b'\n');
                input.write_all(&raw)
            })();
            if let Err(error) = result {
                if self.close() {
                    log::warn!("Plasma panel write failed: {error}");
                }
                return;
            }
        }
    }
}

fn read_commands(out: ChildStdout, tx: mpsc::Sender<PlasmaCommand>) {
    for line in BufReader::new(out).lines().map_while(Result::ok) {
        if let Ok(val) = serde_json::from_str::<Value>(&line)
            && let Some(op) = val.get("op").and_then(Value::as_str)
        {
            let value = val.get("value").and_then(Value::as_str).unwrap_or("");
            if tx
                .send(PlasmaCommand {
                    op: op.into(),
                    value: value.into(),
                })
                .is_err()
            {
                break;
            }
        }
    }
}

struct Panel {
    child: Child,
    outbox: Arc<Outbox>,
    writer: thread::JoinHandle<()>,
    reader: thread::JoinHandle<()>,
    commands: mpsc::Receiver<PlasmaCommand>,
}

impl Panel {
    fn spawn(command: &mut Command) -> std::io::Result<Self> {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let input = child.stdin.take().expect("piped panel input");
        let output = child.stdout.take().expect("piped panel output");
        let outbox = Arc::new(Outbox::new());
        let writer_outbox = outbox.clone();
        let writer = match thread::Builder::new()
            .name("plasma-writer".into())
            .spawn(move || writer_outbox.write(input))
        {
            Ok(writer) => writer,
            Err(error) => {
                reap(child, None, None);
                return Err(error);
            }
        };
        let (tx, commands) = mpsc::channel();
        let reader = match thread::Builder::new()
            .name("plasma-reader".into())
            .spawn(move || read_commands(output, tx))
        {
            Ok(reader) => reader,
            Err(error) => {
                outbox.close();
                reap(child, Some(writer), None);
                return Err(error);
            }
        };
        Ok(Self {
            child,
            outbox,
            writer,
            reader,
            commands,
        })
    }

    fn retire(self) -> thread::JoinHandle<()> {
        self.outbox.close();
        reap(self.child, Some(self.writer), Some(self.reader))
    }

    fn is_open(&self) -> bool {
        !self.reader.is_finished() && !self.outbox.is_closed()
    }
}

fn reap(
    mut child: Child,
    writer: Option<thread::JoinHandle<()>>,
    reader: Option<thread::JoinHandle<()>>,
) -> thread::JoinHandle<()> {
    // The child can have stopped draining stdin. Terminating it releases both
    // pipes, and waiting for the process and workers belongs off the UI thread.
    let _ = child.kill();
    thread::spawn(move || {
        let _ = child.wait();
        for worker in [writer, reader].into_iter().flatten() {
            let _ = worker.join();
        }
    })
}

pub struct PlasmaHost {
    executable: Option<PathBuf>,
    panel: Option<Panel>,
    reaping: Vec<thread::JoinHandle<()>>,
    visible: bool,
    last_state: Option<Arc<Value>>,
}

impl PlasmaHost {
    pub fn new() -> Self {
        let is_kde = env::var("XDG_CURRENT_DESKTOP")
            .unwrap_or_default()
            .to_ascii_uppercase()
            .split(':')
            .any(|s| s.contains("KDE"));
        let exe = if is_kde {
            data_file("plasma/corepilot-plasma").filter(|p| {
                p.metadata()
                    .map(|m| (m.permissions().mode() & 0o111) != 0)
                    .unwrap_or(false)
            })
        } else {
            None
        };
        Self {
            executable: exe,
            panel: None,
            reaping: Vec::new(),
            visible: false,
            last_state: None,
        }
    }

    pub fn is_supported(&self) -> bool {
        self.executable.is_some()
    }

    pub fn is_visible(&self) -> bool {
        self.visible && self.panel.as_ref().is_some_and(Panel::is_open)
    }

    pub fn prepare(&mut self) {
        if self.panel.is_none() && self.executable.is_some() {
            self.start();
        }
    }

    fn start(&mut self) {
        let Some(ref exe) = self.executable else {
            return;
        };
        let mut cmd = Command::new(exe);
        cmd.arg("--standby").stderr(Stdio::null());
        if env::var_os("WAYLAND_DISPLAY").is_some()
            || env::var("XDG_SESSION_TYPE").ok().as_deref() == Some("wayland")
        {
            let plat = if env::var_os("DISPLAY").is_some() {
                "wayland;xcb"
            } else {
                "wayland"
            };
            cmd.env("QT_QPA_PLATFORM", plat);
        } else if env::var_os("DISPLAY").is_some() {
            cmd.env("QT_QPA_PLATFORM", "xcb");
        }
        match Panel::spawn(&mut cmd) {
            Ok(panel) => self.panel = Some(panel),
            Err(error) => log::warn!("Could not start Plasma panel: {error}"),
        }
    }

    pub fn toggle(&mut self, x: i32, y: i32, state: Value) {
        if self.is_visible() {
            self.hide();
            return;
        }
        if self.panel.as_ref().is_some_and(|panel| !panel.is_open()) {
            self.retire();
        }
        self.prepare();
        let state = Arc::new(state);
        if self
            .panel
            .as_ref()
            .is_some_and(|panel| panel.outbox.send(Some((x, y)), state.clone()))
        {
            self.visible = true;
            self.last_state = Some(state);
        }
    }

    pub fn hide(&mut self) {
        if self.visible {
            self.retire();
            self.prepare();
        }
    }

    pub fn push_state(&mut self, state: Value) {
        if !self.is_visible() || self.last_state.as_deref() == Some(&state) {
            return;
        }
        let state = Arc::new(state);
        if let Some(panel) = &self.panel
            && panel.outbox.send(None, state.clone())
        {
            self.last_state = Some(state);
        }
    }

    pub fn drain_commands(&mut self) -> Vec<PlasmaCommand> {
        self.reap_finished();
        let Some(panel) = &mut self.panel else {
            return Vec::new();
        };
        let status = panel.child.try_wait();
        let exited = matches!(status, Ok(Some(_)));
        if exited {
            panel.outbox.close();
        }
        let reader_finished = panel.reader.is_finished();
        let commands = panel.commands.try_iter().collect();
        if exited && !reader_finished {
            // Give stdout time to deliver the final commands through EOF.
            return commands;
        }
        if let Err(error) = &status {
            log::warn!("Could not check Plasma panel process: {error}");
        }
        if exited || status.is_err() || reader_finished || panel.outbox.is_closed() {
            let was_visible = self.visible;
            self.retire();
            if was_visible {
                self.prepare();
            }
        }
        commands
    }

    fn retire(&mut self) {
        self.visible = false;
        self.last_state = None;
        if let Some(panel) = self.panel.take() {
            self.reaping.push(panel.retire());
        }
    }

    fn reap_finished(&mut self) {
        let mut index = 0;
        while index < self.reaping.len() {
            if self.reaping[index].is_finished() {
                let _ = self.reaping.swap_remove(index).join();
            } else {
                index += 1;
            }
        }
    }

    pub fn shutdown(&mut self) {
        self.retire();
        self.reap_finished();
    }
}

impl Drop for PlasmaHost {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
#[path = "plasma/tests.rs"]
mod tests;
