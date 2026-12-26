// SPDX-License-Identifier: GPL-3.0-only

use super::*;
use gtk4::glib;
use std::fs;
use std::time::{Duration, Instant};

const TIMEOUT: Duration = Duration::from_secs(5);
const FIXTURE: &str = "plasma::tests::panel_fixture";

struct TestDir(PathBuf);

impl TestDir {
    fn new() -> Self {
        Self(glib::mkdtemp(env::temp_dir().join("corepilot-plasma-test-XXXXXX")).unwrap())
    }

    fn gate(&self) -> PathBuf {
        self.0.join("read")
    }

    fn host(&self, mode: &str) -> PlasmaHost {
        let panel = Panel::spawn(
            Command::new(env::current_exe().unwrap())
                .args(["--exact", FIXTURE, "--ignored", "--nocapture"])
                .env("COREPILOT_TEST_PLASMA_MODE", mode)
                .env("COREPILOT_TEST_PLASMA_GATE", self.gate()),
        )
        .unwrap();
        PlasmaHost {
            executable: None,
            panel: Some(panel),
            reaping: Vec::new(),
            visible: false,
            last_state: None,
        }
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

async fn until(mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + TIMEOUT;
    while !ready() {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for the test panel"
        );
        glib::timeout_future(Duration::from_millis(10)).await;
    }
}

async fn command(host: &mut PlasmaHost, wanted: &str) -> String {
    let mut value = None;
    until(|| {
        value = host
            .drain_commands()
            .into_iter()
            .find(|cmd| cmd.op == wanted);
        value.is_some()
    })
    .await;
    value.unwrap().value
}

async fn fill_pipe(host: &mut PlasmaHost) {
    let capacity = command(host, "prepared").await.parse::<usize>().unwrap();
    host.toggle(
        23,
        -7,
        json!({"seq": 0, "padding": "x".repeat(capacity * 2)}),
    );
    assert!(host.is_visible());
    command(host, "full").await;
}

#[test]
fn plasma_push_coalesces_while_main_context_keeps_dispatching() {
    glib::MainContext::new().block_on(verify_slow_panel());
}

#[test]
#[ignore = "requires a GTK display"]
fn plasma_slow_reader_does_not_block_gtk() {
    use gtk4::prelude::*;

    gtk4::test_synced(|| {
        let window = gtk4::Window::new();
        window.present();
        glib::MainContext::default().block_on(verify_slow_panel());
        window.close();
    });
}

async fn verify_slow_panel() {
    let dir = TestDir::new();
    let mut host = dir.host("slow");
    fill_pipe(&mut host).await;

    for seq in 1..=100 {
        host.push_state(json!({"seq": seq}));
    }
    // Only this main-context timer releases the blocked reader.
    glib::timeout_future(Duration::from_millis(25)).await;
    fs::write(dir.gate(), b"read").unwrap();

    let report = command(&mut host, "result").await;
    assert_eq!(report, "show:23,-7:0;state:100");
    until(|| {
        host.drain_commands();
        host.panel.is_none() && host.reaping.is_empty()
    })
    .await;
    assert!(!host.is_visible());
}

#[test]
fn plasma_shutdown_reaps_a_panel_with_a_full_pipe() {
    glib::MainContext::new().block_on(async {
        let dir = TestDir::new();
        let mut host = dir.host("slow");
        fill_pipe(&mut host).await;
        host.shutdown();
        assert!(!host.is_visible());
        assert!(host.panel.is_none());
        until(|| {
            host.reap_finished();
            host.reaping.is_empty()
        })
        .await;
    });
}

#[test]
fn plasma_detects_closed_stdin_and_reaps_the_helper() {
    glib::MainContext::new().block_on(async {
        let dir = TestDir::new();
        let mut host = dir.host("closed");
        command(&mut host, "prepared").await;
        host.toggle(0, 0, json!({"seq": 0}));
        until(|| {
            host.drain_commands();
            host.panel.is_none() && host.reaping.is_empty()
        })
        .await;
        assert!(!host.is_visible());
    });
}

#[test]
fn plasma_failed_start_keeps_the_panel_hidden() {
    let dir = TestDir::new();
    let mut host = PlasmaHost {
        executable: Some(dir.0.join("missing-helper")),
        panel: None,
        reaping: Vec::new(),
        visible: false,
        last_state: None,
    };
    host.toggle(0, 0, json!({"seq": 0}));
    assert!(!host.is_visible());
    assert!(host.panel.is_none());
    assert!(host.drain_commands().is_empty());
}

fn fixture_event(op: &str, value: &str) {
    let mut out = std::io::stdout().lock();
    writeln!(out, "{}", json!({"op": op, "value": value})).unwrap();
    out.flush().unwrap();
}

fn fixture_wait(mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + TIMEOUT * 3;
    while !ready() {
        assert!(Instant::now() < deadline, "test panel watchdog expired");
        thread::sleep(Duration::from_millis(5));
    }
}

fn read_frame(input: &mut impl BufRead) -> Value {
    let mut line = String::new();
    input.read_line(&mut line).unwrap();
    serde_json::from_str(&line).unwrap()
}

#[test]
#[ignore = "child process fixture"]
fn panel_fixture() {
    let Ok(mode) = env::var("COREPILOT_TEST_PLASMA_MODE") else {
        return;
    };
    let gate = PathBuf::from(env::var_os("COREPILOT_TEST_PLASMA_GATE").unwrap());
    if mode == "closed" {
        assert_eq!(unsafe { libc::close(libc::STDIN_FILENO) }, 0);
        fixture_event("prepared", "");
        fixture_wait(|| gate.exists());
        return;
    }

    let capacity = unsafe { libc::fcntl(libc::STDIN_FILENO, libc::F_GETPIPE_SZ) };
    assert!(capacity > 0);
    fixture_event("prepared", &capacity.to_string());
    fixture_wait(|| {
        let mut readable: libc::c_int = 0;
        assert_eq!(
            unsafe { libc::ioctl(libc::STDIN_FILENO, libc::FIONREAD, &mut readable) },
            0
        );
        readable >= capacity
    });
    fixture_event("full", "");
    fixture_wait(|| gate.exists());
    let mut input = std::io::stdin().lock();
    let first = read_frame(&mut input);
    let latest = read_frame(&mut input);
    assert_eq!(first["show"], json!([23, -7]));
    assert_eq!(first["state"]["seq"], 0);
    assert_eq!(latest, json!({"seq": 100}));
    fixture_event(
        "result",
        &format!(
            "show:{},{}:{};state:{}",
            first["show"][0], first["show"][1], first["state"]["seq"], latest["seq"]
        ),
    );
}
