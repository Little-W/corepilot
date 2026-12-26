// SPDX-License-Identifier: GPL-3.0-only
//! IPC host for the KDE Quick Power Panel (plasma/corepilot-plasma --standby).

use crate::host::data_file;
use serde_json::{Value, json};
use std::env;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc;
use std::thread;

#[derive(Debug, Clone)]
pub struct PlasmaCommand {
    pub op: String,
    pub value: String,
}

pub struct PlasmaHost {
    executable: Option<PathBuf>,
    child: Option<Child>,
    stdin: Option<ChildStdin>,
    rx: Option<mpsc::Receiver<PlasmaCommand>>,
    visible: bool,
    position: (i32, i32),
    sent_first: bool,
    last_state: Option<Value>,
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
            child: None,
            stdin: None,
            rx: None,
            visible: false,
            position: (0, 0),
            sent_first: false,
            last_state: None,
        }
    }

    pub fn is_supported(&self) -> bool {
        self.executable.is_some()
    }

    pub fn is_visible(&self) -> bool {
        self.visible
    }

    pub fn prepare(&mut self) {
        if self.child.is_none() && self.executable.is_some() {
            self.start();
        }
    }

    fn start(&mut self) {
        let Some(ref exe) = self.executable else {
            return;
        };
        let mut cmd = Command::new(exe);
        cmd.arg("--standby")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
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
        let Ok(mut child) = cmd.spawn() else { return };
        let stdin = child.stdin.take();
        let stdout = child.stdout.take();
        let (tx, rx) = mpsc::channel();
        if let Some(out) = stdout {
            thread::spawn(move || {
                let reader = BufReader::new(out);
                for line in reader.lines().map_while(Result::ok) {
                    if let Ok(val) = serde_json::from_str::<Value>(&line)
                        && let Some(op) = val.get("op").and_then(Value::as_str)
                    {
                        let v = val.get("value").and_then(Value::as_str).unwrap_or("");
                        let _ = tx.send(PlasmaCommand {
                            op: op.to_string(),
                            value: v.to_string(),
                        });
                    }
                }
            });
        }
        self.child = Some(child);
        self.stdin = stdin;
        self.rx = Some(rx);
        self.sent_first = false;
        self.last_state = None;
    }

    pub fn toggle(&mut self, x: i32, y: i32, state: Value) {
        if self.visible {
            self.hide();
            return;
        }
        self.position = (x, y);
        self.visible = true;
        if self.child.is_none() {
            self.start();
        }
        self.push_state(state);
    }

    pub fn hide(&mut self) {
        if !self.visible {
            return;
        }
        self.visible = false;
        self.sent_first = false;
        self.last_state = None;
        self.stdin.take();
        if let Some(mut c) = self.child.take() {
            std::thread::spawn(move || {
                let _ = c.wait();
            });
        }
        self.prepare();
    }

    pub fn push_state(&mut self, state: Value) {
        if !self.visible {
            return;
        }
        if self.last_state.as_ref() == Some(&state) && self.sent_first {
            return;
        }
        let payload = if !self.sent_first {
            self.sent_first = true;
            json!({"show": [self.position.0, self.position.1], "state": state})
        } else {
            state.clone()
        };
        self.last_state = Some(state);
        if let Some(ref mut stdin) = self.stdin
            && let Ok(mut raw) = serde_json::to_vec(&payload)
        {
            raw.push(b'\n');
            if stdin.write_all(&raw).is_err() || stdin.flush().is_err() {
                self.visible = false;
                self.child = None;
                self.stdin = None;
            }
        }
    }

    pub fn drain_commands(&mut self) -> Vec<PlasmaCommand> {
        // Reap exited child if panel closed itself
        if let Some(ref mut c) = self.child
            && let Ok(Some(_)) = c.try_wait()
        {
            self.child = None;
            self.stdin = None;
            self.visible = false;
            self.sent_first = false;
            self.last_state = None;
            self.prepare();
        }
        let mut cmds = Vec::new();
        if let Some(ref rx) = self.rx {
            while let Ok(cmd) = rx.try_recv() {
                cmds.push(cmd);
            }
        }
        cmds
    }

    pub fn shutdown(&mut self) {
        self.visible = false;
        self.stdin.take();
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

impl Drop for PlasmaHost {
    fn drop(&mut self) {
        self.shutdown();
    }
}
