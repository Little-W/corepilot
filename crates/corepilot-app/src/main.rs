// SPDX-License-Identifier: GPL-3.0-only
//! CorePilot pure-Rust GTK4 + Libadwaita desktop application entrypoint.

mod about;
mod bench_page;
mod bios_regs_page;
mod canvas;
mod controls_page;
mod dashboard_page;
mod dell_page;
mod devices_page;
mod firmware_page;
mod gpu_page;
mod host;
mod ifr_view;
mod inspector_page;
mod modes_page;
mod plasma;
mod prefs_page;
mod profile;
mod quick;
mod screen_idle;
mod scroll;
mod shell;
mod style;
mod tray;

use bench_page::BenchPage;
use bios_regs_page::BiosRegsPage;
use controls_page::ControlsPages;
use corepilot_client::bridge::{Bridge, BridgeEvent};
use corepilot_client::config::{default_profiles, default_settings_path, load_config, save_config};
use corepilot_client::i18n::{configure as configure_i18n, language, profile_name, tr};
use corepilot_client::recorder::{Recorder, RecordingCompletion};
use corepilot_protocol::{expected, field_name_zh, mode_diff, mode_patch, snapshot};
use dashboard_page::DashboardPage;
use dell_page::DellPages;
use devices_page::DevicesPage;
use firmware_page::FirmwarePage;
use gpu_page::GpuPage;
use gtk4::prelude::*;
use gtk4::{self as gtk, gio, glib};
use host::{VERSION, load_application, preload_layer_shell_and_wayland, select_runtime};
use inspector_page::InspectorPage;
use libadwaita as adw;
use modes_page::ModesPages;
use plasma::PlasmaHost;
use prefs_page::PrefsPage;
use serde_json::{Map, Value, json};
use shell::{Shell, ShellCallbacks};
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::env;
use std::rc::Rc;
use std::time::{Duration, Instant};
use tray::{MainTrayMenu, PowerTrayMenu, Tray, TrayNotification, TrayProfiles};
type Dispatch = Rc<dyn Fn(&str)>;

struct AppState {
    config: Rc<RefCell<Map<String, Value>>>,
    bridge: Bridge,
    plasma: PlasmaHost,
    settings: Map<String, Value>,
    profile_recovery: Option<profile::Recovery>,
    verification: profile::Verification,
    startup: Map<String, Value>,
    undo: Map<String, Value>,
    previous: Map<String, Value>,
    service: Map<String, Value>,
    power_owner: Map<String, Value>,
    latest_sample: Map<String, Value>,
    latest_devices: Map<String, Value>,
    latest_report: Map<String, Value>,
    recorder: Option<Recorder>,
    recording_completion: Option<(RecordingCompletion, bool)>,
    working: bool,
    pending: bool,
    temporary_fans: bool,
    fan_duration: u64,
    fan_sequence: u64,
    recovery: bool,
    panel_message: Option<(Instant, String)>,
    game_previous: Map<String, Value>,
    bench_running: bool,
    gpu_busy: bool,
    edited: bool,
    quick_editing: bool,
    revision: Option<u64>,
    deadline: Option<Instant>,
    next_sample: Instant,
    next_devices: Instant,
    paused: bool,
}

fn ratio_summary(previous: &Value, next: &Value) -> Option<String> {
    let (old, new) = (previous.as_array()?, next.as_array()?);
    if old.len() != 8 || new.len() != 8 {
        return None;
    }
    let changes: Vec<_> = old
        .iter()
        .zip(new)
        .enumerate()
        .filter(|(_, (before, after))| before != after)
        .map(|(i, (before, after))| {
            let n = i + 1;
            let label = if language() == "en" {
                if n == 1 {
                    "1 active core".into()
                } else {
                    format!("{n} active cores")
                }
            } else {
                format!("{n} 个活跃核心")
            };
            format!("{label}  {before}× → {after}×")
        })
        .collect();
    (!changes.is_empty()).then(|| {
        format!(
            "{} · MSR 0x1AD\n{}",
            tr("睿频倍率", "Turbo ratios"),
            changes.join("\n")
        )
    })
}

fn run_cli_args() -> String {
    let mut args = env::args().skip(1);
    let mut cmd = String::new();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--version" | "-V" => {
                println!("{VERSION}");
                std::process::exit(0);
            }
            "--tray" => cmd = "tray".into(),
            "--quick" => cmd = "quick".into(),
            "--g-mode" => cmd = "g".into(),
            "--page" => {
                if let Some(p) = args.next() {
                    cmd = format!("page:{p}");
                }
            }
            "--profile" => {
                if let Some(n) = args.next() {
                    cmd = n;
                }
            }
            "--profile-name" => {
                if let Some(n) = args.next() {
                    cmd = format!("name:{n}");
                }
            }
            _ => {}
        }
    }
    cmd
}

fn has_control_changes(controls: &ControlsPages, dell: &DellPages, gpu: &GpuPage) -> bool {
    dell.has_changes() || !controls.changes().is_empty() || !gpu.changes().is_empty()
}

fn collect_all_changes(
    controls: &ControlsPages,
    dell: &DellPages,
    gpu: &GpuPage,
) -> Map<String, Value> {
    let mut out = controls.changes();
    for (k, v) in dell.changes() {
        out.insert(k, v);
    }
    for (k, v) in gpu.changes() {
        out.insert(k, v);
    }
    out
}

// Dispatch secondary invocations without creating another GTK application.
fn forward_to_desktop(command: &str) -> bool {
    let Ok(bus) = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE) else {
        return false;
    };
    let args = (
        "control",
        vec![command.to_variant()],
        std::collections::HashMap::<String, glib::Variant>::new(),
    )
        .to_variant();
    match bus.call_sync(
        Some(host::APP_ID),
        "/io/corepilot/CorePilot",
        "org.gtk.Actions",
        "Activate",
        Some(&args),
        None,
        gio::DBusCallFlags::NO_AUTO_START,
        5000,
        gio::Cancellable::NONE,
    ) {
        Ok(_) => true,
        Err(err)
            if err.matches(gio::DBusError::ServiceUnknown)
                || err.matches(gio::DBusError::NameHasNoOwner)
                || err.matches(gio::DBusError::UnknownMethod) =>
        {
            false
        }
        // A delayed reply does not mean the command was never delivered.
        Err(err) => {
            eprintln!("{err}");
            true
        }
    }
}

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    select_runtime();
    let inherited = Rc::new(RefCell::new(Bridge::inherited_power_connection()));
    unsafe { env::remove_var("COREPILOT_RESTART_FD") };
    configure_i18n();
    let initial_cmd = run_cli_args();
    if forward_to_desktop(&initial_cmd) {
        return;
    }
    preload_layer_shell_and_wayland();

    let app = match load_application() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    };

    if let Err(e) = app.register(gio::Cancellable::NONE) {
        eprintln!("Failed to register application: {e}");
        std::process::exit(1);
    }
    if app.is_remote() {
        app.activate_action("control", Some(&glib::Variant::from(initial_cmd.as_str())));
        if let Some(conn) = app.dbus_connection() {
            let _ = conn.flush_sync(gio::Cancellable::NONE);
        }
        return;
    }

    let initialized = Rc::new(RefCell::new(false));
    let restart_flag = Rc::new(RefCell::new(false));
    let shell_slot: Rc<RefCell<Option<Shell>>> = Rc::new(RefCell::new(None));
    let state_slot: Rc<RefCell<Option<Rc<RefCell<AppState>>>>> = Rc::new(RefCell::new(None));
    let tray_slot: Rc<RefCell<Option<(Tray, Option<Tray>)>>> = Rc::new(RefCell::new(None));
    let bench_slot: Rc<RefCell<Option<BenchPage>>> = Rc::new(RefCell::new(None));
    let prefs_slot: Rc<RefCell<Option<PrefsPage>>> = Rc::new(RefCell::new(None));

    let dispatcher: Rc<RefCell<Option<Dispatch>>> = Rc::default();
    // Register core application actions & keyboard shortcuts
    {
        let act = gio::SimpleAction::new("about-corepilot", None);
        let sh = shell_slot.clone();
        act.connect_activate(move |_, _| {
            if let Some(ref s) = *sh.borrow() {
                about::show_about(&s.win);
            }
        });
        app.add_action(&act);
    }
    {
        let act = gio::SimpleAction::new("guide", None);
        let sh = shell_slot.clone();
        act.connect_activate(move |_, _| {
            if let Some(ref s) = *sh.borrow() {
                let s2 = s.clone();
                about::show_guide(&s.win, move |err| s2.toast(err));
            }
        });
        app.add_action(&act);
        app.set_accels_for_action("app.guide", &["F1"]);
    }
    {
        let act = gio::SimpleAction::new("tuning-preferences", None);
        let sh = shell_slot.clone();
        act.connect_activate(move |_, _| {
            if let Some(ref s) = *sh.borrow() {
                s.win.present();
                s.go("preferences");
            }
        });
        app.add_action(&act);
        app.set_accels_for_action("app.tuning-preferences", &["<Control>comma"]);
    }
    {
        let act = gio::SimpleAction::new("pause", None);
        let pf = prefs_slot.clone();
        act.connect_activate(move |_, _| {
            if let Some(ref p) = *pf.borrow() {
                p.toggle_pause();
            }
        });
        app.add_action(&act);
        app.set_accels_for_action("app.pause", &["<Control>p"]);
    }
    {
        let act = gio::SimpleAction::new("control", Some(glib::VariantTy::STRING));
        let dispatcher = dispatcher.clone();
        act.connect_activate(move |_, arg| {
            if let Some(f) = dispatcher.borrow().as_ref() {
                f(&arg.and_then(|v| v.get::<String>()).unwrap_or_default());
            }
        });
        app.add_action(&act);
    }
    for (name, key, cmd) in [
        ("compact", "<Control>m", "compact"),
        ("reload", "F5", "reload"),
        ("log", "<Control>l", "record"),
        ("quick-power", "<Control><Shift>p", "quick"),
        ("show", "", "show"),
        ("profile1", "<Control><Shift>1", "1"),
        ("profile2", "<Control><Shift>2", "2"),
        ("profile3", "<Control><Shift>3", "3"),
        ("profile4", "<Control><Shift>4", "4"),
    ] {
        let act = gio::SimpleAction::new(name, None);
        let cb = dispatcher.clone();
        act.connect_activate(move |_, _| {
            if let Some(f) = cb.borrow().as_ref() {
                f(cmd)
            }
        });
        app.add_action(&act);
        if !key.is_empty() {
            app.set_accels_for_action(&format!("app.{name}"), &[key]);
        }
    }
    {
        let act = gio::SimpleAction::new("quit", None);
        let cb = dispatcher.clone();
        act.connect_activate(move |_, _| {
            if let Some(f) = cb.borrow().as_ref() {
                f("quit")
            }
        });
        app.add_action(&act);
        app.set_accels_for_action("app.quit", &["<Control>q"]);
    }

    for (name, page, accel) in [
        ("dashboard", "dashboard", "<Control>4"),
        ("panel-bench", "bench", "<Control>5"),
        ("modes", "profiles", "<Control>6"),
        ("panel-inspector", "inspector", "<Control>7"),
        ("panel-devices", "devices", "<Control>8"),
        ("panel-preferences", "preferences", "<Control>9"),
        ("panel-bios-regs", "bios_regs", "<Control>b"),
    ] {
        let act = gio::SimpleAction::new(name, None);
        let sh = shell_slot.clone();
        let pg = page.to_string();
        act.connect_activate(move |_, _| {
            if let Some(ref s) = *sh.borrow() {
                s.win.present();
                s.go(&pg);
            }
        });
        app.add_action(&act);
        app.set_accels_for_action(&format!("app.{name}"), &[accel]);
    }

    app.set_accels_for_action("app.dashboard", &["<Control>4", "<Alt>4"]);
    let init_flag = initialized.clone();
    let restart_c = restart_flag.clone();
    let shell_slot_c = shell_slot.clone();
    let state_slot_c = state_slot.clone();
    let tray_slot_c = tray_slot.clone();
    let bench_slot_c = bench_slot.clone();
    let prefs_slot_c = prefs_slot.clone();
    let init_cmd = initial_cmd.clone();

    app.connect_closure(
        "activate",
        true,
        glib::closure_local!(move |app_ref: adw::Application| {
            if *init_flag.borrow() {
                if let Some(ref s) = *shell_slot_c.borrow() {
                    s.win.present();
                }
                return;
            }

            let _ = adw::init();
            let Some(win) = app_ref
                .active_window()
                .and_then(|w| w.downcast::<adw::ApplicationWindow>().ok())
            else {
                return;
            };
            *init_flag.borrow_mut() = true;

            let cfg_path = default_settings_path();
            let mut cfg = load_config(&cfg_path).unwrap_or_default();
            let fresh_profiles = !cfg.contains_key("profiles");
            if fresh_profiles {
                cfg.insert("profiles".into(), Value::Object(default_profiles()));
            }
            if modes_page::normalize_sleep_profiles(&mut cfg) {
                let _ = save_config(&cfg_path, &cfg);
            }
            let cfg_rc = Rc::new(RefCell::new(cfg));

            let bridge = Bridge::with_connection(None, inherited.borrow_mut().take());
            let mut plasma = PlasmaHost::new();
            if plasma.is_supported() {
                plasma.prepare();
            }

            let state = Rc::new(RefCell::new(AppState {
                config: cfg_rc.clone(),
                bridge,
                plasma,
                settings: Map::new(),
                profile_recovery: None,
                verification: profile::Verification::default(),
                startup: Map::new(),
                undo: Map::new(),
                previous: Map::new(),
                service: Map::new(),
                power_owner: Map::new(),
                latest_sample: Map::new(),
                latest_devices: Map::new(),
                latest_report: Map::new(),
                recorder: None,
                recording_completion: None,
                working: false,
                pending: false,
                temporary_fans: false,
                fan_duration: 0,
                fan_sequence: 0,
                panel_message: None,
                recovery: false,
                game_previous: Map::new(),
                bench_running: false,
                gpu_busy: false,
                edited: false,
                quick_editing: false,
                revision: None,
                deadline: None,
                next_sample: Instant::now(),
                next_devices: Instant::now(),
                paused: false,
            }));
            *state_slot_c.borrow_mut() = Some(state.clone());

            // Forward references for edit-bar sync
            let controls_slot: Rc<RefCell<Option<ControlsPages>>> = Rc::new(RefCell::new(None));
            let dell_slot: Rc<RefCell<Option<DellPages>>> = Rc::new(RefCell::new(None));
            let gpu_slot: Rc<RefCell<Option<GpuPage>>> = Rc::new(RefCell::new(None));
            let modes_slot: Rc<RefCell<Option<ModesPages>>> = Rc::new(RefCell::new(None));
            let control_edits = Rc::new(Cell::new(false));

            let sync_now: Rc<dyn Fn()> = {
                let st_s = state.clone();
                let sh_s = shell_slot_c.clone();
                let ct_s = controls_slot.clone();
                let dl_s = dell_slot.clone();
                let gp_s = gpu_slot.clone();
                let edits = control_edits.clone();
                Rc::new(move || {
                    if let Some(ref sh) = *sh_s.borrow() {
                        let has_edits = match (
                            ct_s.borrow().as_ref(),
                            dl_s.borrow().as_ref(),
                            gp_s.borrow().as_ref(),
                        ) {
                            (Some(c), Some(d), Some(g)) => has_control_changes(c, d, g),
                            _ => false,
                        };
                        edits.set(has_edits);
                        sync_shell_status(&st_s, sh, has_edits);
                    }
                })
            };

            // Pages
            let st_bios = state.clone();
            let sh_bios_toast = shell_slot_c.clone();
            let bios_page = BiosRegsPage::new(
                move || {
                    st_bios.borrow().bridge.request_bios_registers();
                },
                move |msg| {
                    if let Some(ref s) = *sh_bios_toast.borrow() {
                        s.toast(msg);
                    }
                },
            );

            let inspector_page = InspectorPage::new();

            let st_dev = state.clone();
            let sh_dev_bios = shell_slot_c.clone();
            let devices_page = DevicesPage::new(
                move || {
                    st_dev.borrow().bridge.refresh_inventory();
                },
                move || {
                    if let Some(ref s) = *sh_dev_bios.borrow() {
                        s.go("bios_regs");
                    }
                },
            );

            let devices_dr = devices_page.clone();
            let sh_dash = shell_slot_c.clone();
            let insp_dash = inspector_page.clone();
            let dash_reset_ref: Rc<RefCell<Option<DashboardPage>>> = Rc::new(RefCell::new(None));
            let dr_c = dash_reset_ref.clone();
            let sh_dr = shell_slot_c.clone();
            let insp_dr = inspector_page.clone();
            let dashboard_page = DashboardPage::new(
                move || {
                    if let Some(ref dp) = *dr_c.borrow() {
                        dp.reset();
                    }
                    insp_dr.reset();
                    devices_dr.reset_peaks();
                    if let Some(ref s) = *sh_dr.borrow() {
                        s.toast(tr(
                            "已重置本次监测的峰值和限制记录。",
                            "Peak readings and limit history cleared.",
                        ));
                    }
                },
                move || {
                    insp_dash.select(2);
                    if let Some(ref s) = *sh_dash.borrow() {
                        s.go("inspector");
                    }
                },
            );
            *dash_reset_ref.borrow_mut() = Some(dashboard_page.clone());

            let sh_bench = shell_slot_c.clone();
            let bench_page = BenchPage::new(move |msg| {
                if let Some(ref s) = *sh_bench.borrow() {
                    s.toast(msg);
                }
            });
            let history_config = cfg_rc.clone();
            let records = cfg_rc
                .borrow()
                .get("records")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            bench_page.bind_history(records, move |records| {
                let mut cfg = history_config.borrow_mut();
                cfg.insert("records".into(), Value::Array(records.to_vec()));
                let _ = save_config(&default_settings_path(), &cfg);
            });
            *bench_slot_c.borrow_mut() = Some(bench_page.clone());

            let push_policy: Rc<dyn Fn()> = {
                let st_p = state.clone();
                let policy = |cfg: &Map<String, Value>| {
                    let saved = cfg
                        .get("profiles")
                        .and_then(Value::as_object)
                        .cloned()
                        .unwrap_or_else(default_profiles);
                    modes_page::compile_switching_policy(cfg, &saved)
                };
                let last = RefCell::new(policy(&cfg_rc.borrow()));
                Rc::new(move || {
                    let st = st_p.borrow();
                    let mut cfg = st.config.borrow_mut();
                    let next = policy(&cfg);
                    if *last.borrow() != next {
                        last.replace(next.clone());
                        cfg.insert("sync_policy".into(), Value::Bool(true));
                    }
                    let _ = save_config(&default_settings_path(), &cfg);
                    if cfg.get("sync_policy") == Some(&Value::Bool(true)) && st.bridge.is_ready() {
                        st.bridge
                            .send_json(json!({"op": "configure", "policy": next}));
                    }
                })
            };

            let pp_pref = push_policy.clone();
            let sh_pref_nt = shell_slot_c.clone();
            let app_restart = app_ref.clone();
            let rf_pref = restart_c.clone();
            let st_pref_rst = state.clone();
            let sh_restart = shell_slot_c.clone();
            let prefs_page = PrefsPage::new(
                cfg_rc.clone(),
                move || pp_pref(),
                move |msg| {
                    if let Some(ref s) = *sh_pref_nt.borrow() {
                        s.toast(msg);
                    }
                },
                move || {
                    let st = st_pref_rst.borrow();
                    if let Some(sh) = sh_restart.borrow().as_ref()
                        && (st.pending
                            || st.working
                            || st.edited
                            || st.gpu_busy
                            || st.quick_editing
                            || st.bench_running
                            || st.recorder.is_some()
                            || st.recording_completion.is_some()
                            || libadwaita::prelude::AdwApplicationWindowExt::visible_dialog(
                                &sh.win,
                            )
                            .is_some())
                    {
                        sh.toast(tr(
                            "请先完成或取消修改、测试和记录，再重新启动。",
                            "Finish pending changes, tests or recording before restarting.",
                        ));
                        return;
                    }
                    let _ = save_config(&default_settings_path(), &st.config.borrow());
                    *rf_pref.borrow_mut() = true;
                    app_restart.quit();
                },
            );
            *prefs_slot_c.borrow_mut() = Some(prefs_page.clone());
            if let Some(action) = win.lookup_action("interface-style") {
                let cfg = cfg_rc.clone();
                let prefs = prefs_page.clone();
                action.connect_local("activate", true, move |args| {
                    let value = args.get(1)?.get::<glib::Variant>().ok()?;
                    let theme = match value.str()? {
                        "force-light" => "light",
                        "force-dark" => "dark",
                        _ => "system",
                    };
                    cfg.borrow_mut().insert("theme".into(), json!(theme));
                    prefs.refresh();
                    let _ = save_config(&default_settings_path(), &cfg.borrow());
                    None
                });
            }

            // Tuning pages
            let sn_ctrl = sync_now.clone();
            let controls_pages = ControlsPages::new(move || sn_ctrl());
            *controls_slot.borrow_mut() = Some(controls_pages.clone());

            let sn_dell = sync_now.clone();
            let st_fov = state.clone();
            let sh_fov = shell_slot_c.clone();
            let st_rgb = state.clone();
            let sh_rgb = shell_slot_c.clone();
            let dell_pages = DellPages::new(
                move || sn_dell(),
                move |patch, seconds| {
                    let mut st = st_fov.borrow_mut();
                    let exp = expected(&st.settings, &patch);
                    if st.bridge.send_json(json!({
                        "op": "fan_override",
                        "patch": patch,
                        "expected": exp,
                        "seconds": seconds,
                    })) {
                        st.working = true;
                    } else if let Some(ref s) = *sh_fov.borrow() {
                        s.toast(tr("请等待硬件服务连接。", "Waiting for hardware service."));
                    }
                },
                move |rgb| {
                    let st_inner = st_rgb.clone();
                    if let Some(ref s) = *sh_rgb.borrow() {
                        s.confirm(
                            tr("首次初始化键盘灯效", "Initialize Keyboard Lighting"),
                            tr(
                                "确认向 AlienFX 控制器发送四区灯效设置？",
                                "Send initial 4-zone lighting configuration to AlienFX controller?",
                            ),
                            tr("确认发送", "Send"),
                            move || {
                                let mut st = st_inner.borrow_mut();
                                st.working = st.bridge.send_json(json!({
                                    "op": "initialize_rgb",
                                    "confirmed": true,
                                    "rgb": rgb,
                                }));
                            },
                        );
                    }
                },
            );
            let st_resend = state.clone();
            dell_pages.set_on_resend_rgb(move |rgb| {
                let mut st = st_resend.borrow_mut();
                if available(&st) {
                    st.working = st
                        .bridge
                        .send_json(json!({"op":"initialize_rgb","confirmed":true,"rgb":rgb}));
                }
            });
            *dell_slot.borrow_mut() = Some(dell_pages.clone());

            let sn_gpu = sync_now.clone();
            let gpu_page = GpuPage::new(move || sn_gpu());
            let gpu_dev = devices_page.clone();
            let gpu_nav = shell_slot_c.clone();
            gpu_page.set_on_device(move |pci| {
                gpu_dev.select_device("graphics", Some(pci));
                if let Some(sh) = gpu_nav.borrow().as_ref() {
                    sh.go("devices")
                }
            });
            *gpu_slot.borrow_mut() = Some(gpu_page.clone());

            let st_fw = state.clone();
            let sh_fw = shell_slot_c.clone();
            let sh_fw_nt = shell_slot_c.clone();
            let sh_fw_bios = shell_slot_c.clone();
            let edits_fw = (controls_pages.clone(), dell_pages.clone(), gpu_page.clone());
            let firmware_page = FirmwarePage::new(
                win.clone(),
                move |patch| {
                    let mut st = st_fw.borrow_mut();
                    if !available(&st) {
                        return;
                    }
                    if has_control_changes(&edits_fw.0, &edits_fw.1, &edits_fw.2) {
                        if let Some(s) = sh_fw.borrow().as_ref() {
                            s.toast(tr(
                                "请先应用已编辑的处理器、风扇或键盘设置。",
                                "Apply your processor, fan or keyboard changes first.",
                            ));
                        }
                        return;
                    }
                    if !patch.keys().all(|k| st.settings.contains_key(k)) {
                        if let Some(s) = sh_fw.borrow().as_ref() {
                            s.toast(tr("请重新读取固件设置。", "Reload the firmware settings."));
                        }
                        return;
                    }
                    let exp = expected(&st.settings, &patch);
                    st.working = st.bridge.send_json(
                        json!({"op":"firmware","confirmed":true,"patch":patch,"expected":exp}),
                    );
                },
                move |msg| {
                    if let Some(ref s) = *sh_fw_nt.borrow() {
                        s.toast(msg);
                    }
                },
                move || {
                    if let Some(ref s) = *sh_fw_bios.borrow() {
                        s.go("bios_regs");
                    }
                },
            );

            let open_fw = devices_page.clone();
            let fw_nav = shell_slot_c.clone();
            let fw_read = state.clone();
            firmware_page.connect_navigation(
                move |section| {
                    open_fw.select(section);
                    if let Some(s) = fw_nav.borrow().as_ref() {
                        s.go("devices")
                    }
                },
                move || {
                    fw_read.borrow().bridge.send_op("read");
                },
            );
            let activate_profile_fn: Rc<dyn Fn(&str)> = {
                let st_ap = state.clone();
                let sh_ap = shell_slot_c.clone();
                Rc::new(move |name| {
                    profile::select(&mut st_ap.borrow_mut(), name, sh_ap.borrow().as_ref());
                })
            };

            let ap_modes = activate_profile_fn.clone();
            let pp_modes = push_policy.clone();
            let sh_modes_nt = shell_slot_c.clone();
            let st_cap = state.clone();
            let win_cap = win.clone();
            let modes_cap_slot = modes_slot.clone();
            let alert_tick = Rc::new(std::cell::Cell::new(false));
            let alert_notify = alert_tick.clone();
            let alert_app = app_ref.clone();
            let alert_config = cfg_rc.clone();
            let modes_pages = ModesPages::new(
                cfg_rc.clone(),
                move |name| ap_modes(name),
                move || pp_modes(),
                move |msg| {
                    if let Some(ref s) = *sh_modes_nt.borrow() {
                        notify(
                            &alert_app,
                            s,
                            &alert_config.borrow(),
                            msg,
                            false,
                            alert_notify.get(),
                        );
                    }
                },
                move || {
                    let st = st_cap.borrow();
                    if can_capture(&st)
                        && let Some(ref mp) = *modes_cap_slot.borrow()
                    {
                        if st.temporary_fans {
                            mp.capture_settings(&win_cap, &committed_settings(&st), true);
                        } else {
                            mp.capture_dialog(&win_cap, &st.settings);
                        }
                    }
                },
            );
            *modes_slot.borrow_mut() = Some(modes_pages.clone());
            modes_pages.set_fresh_profiles(fresh_profiles);
            let gpu_status = state.clone();
            let gpu_modes = modes_pages.clone();
            gpu_page.set_on_profiles(move |fields| {
                let mut st = gpu_status.borrow_mut();
                if st.pending || st.working
                    || !(st.settings.contains_key("lact_profile") || st.settings.contains_key("lact_error"))
                {
                    return;
                }
                st.settings.remove("lact_error");
                st.settings.extend(fields.clone());
                let settings = st.settings.clone();
                drop(st);
                gpu_modes.load(&settings);
            });

            let pages: Vec<(&str, gtk::Widget)> = vec![
                ("dashboard", dashboard_page.root.clone().upcast()),
                ("inspector", inspector_page.root.clone().upcast()),
                ("devices", devices_page.root.clone().upcast()),
                ("bios_regs", bios_page.root.clone().upcast()),
                ("bench", bench_page.root.clone().upcast()),
                ("preferences", prefs_page.root.clone().upcast()),
                ("profiles", modes_pages.profiles_root.clone().upcast()),
                ("rules", modes_pages.rules_root.clone().upcast()),
                ("frequency", controls_pages.frequency_root.clone().upcast()),
                ("power", controls_pages.power_root.clone().upcast()),
                ("voltage", controls_pages.voltage_root.clone().upcast()),
                ("gpu", gpu_page.root.clone().upcast()),
                ("cooling", dell_pages.cooling_root.clone().upcast()),
                ("dell", dell_pages.lighting_root.clone().upcast()),
                ("firmware", firmware_page.root.clone().upcast()),
            ];

            // Shell callbacks
            let st_reconn = state.clone();
            let st_rec = state.clone();
            let sh_rec = shell_slot_c.clone();
            let st_rel = state.clone();
            let st_undo = state.clone();
            let sh_undo = shell_slot_c.clone();
            let st_draft = state.clone();
            let ct_draft = controls_pages.clone();
            let dl_draft = dell_pages.clone();
            let gp_draft = gpu_page.clone();
            let mp_draft = modes_pages.clone();
            let win_draft = win.clone();
            let st_apply = state.clone();
            let sh_apply = shell_slot_c.clone();
            let ct_apply = controls_pages.clone();
            let dl_apply = dell_pages.clone();
            let gp_apply = gpu_page.clone();
            let st_keep = state.clone();
            let st_rev = state.clone();
            let st_rest = state.clone();

            let mp_capture = modes_pages.clone();
            let w_capture = win.clone();
            let st_capture = state.clone();
            let shell_cb = ShellCallbacks {
                on_reconnect: Rc::new(move || {
                    let st = st_reconn.borrow();
                    st.bridge.send_op("take_power");
                    st.bridge.send_op("read");
                }),
                on_record: Rc::new(move || {
                    if let Some(sh) = sh_rec.borrow().as_ref() {
                        record(&st_rec, sh);
                    }
                }),
                on_reload: Rc::new(move || {
                    st_rel.borrow().bridge.send_op("read");
                }),
                on_undo: Rc::new(move || {
                    let mut st = st_undo.borrow_mut();
                    if st.undo.is_empty() {
                        return;
                    }
                    let target = st.undo.clone();
                    if let Ok(changes) = mode_diff(&st.settings, &target)
                        && !changes.is_empty()
                    {
                        let patch = mode_patch(&st.settings, &target, &changes);
                        let exp = expected(&st.settings, &patch);
                        st.working = st.bridge.send_json(json!({
                            "op": "apply",
                            "name": "",
                            "patch": patch,
                            "expected": exp,
                        }));
                    } else if let Some(ref s) = *sh_undo.borrow() {
                        s.toast(tr(
                            "当前已是上一次的参数。",
                            "Already at previous settings.",
                        ));
                    }
                }),
                on_save_draft: Rc::new(move || {
                    mp_draft.save_draft(
                        &win_draft,
                        &st_draft.borrow().settings,
                        &collect_all_changes(&ct_draft, &dl_draft, &gp_draft),
                    );
                }),
                on_apply: Rc::new(move || {
                    let desired = collect_all_changes(&ct_apply, &dl_apply, &gp_apply);
                    if desired.is_empty() {
                        return;
                    }
                    let (patch, exp, summary_lines) = {
                        let st = st_apply.borrow();
                        let patch = mode_patch(&st.settings, &desired, &desired);
                        let exp = expected(&st.settings, &patch);
                        let mut lines: Vec<String> = patch
                            .iter()
                            .map(|(k, v)| {
                                if k == "ratios"
                                    && let Some(summary) = exp.get(k).and_then(|old| ratio_summary(old, v))
                                {
                                    return summary;
                                }
                                let old = exp
                                    .get(k)
                                    .map(|x| x.to_string())
                                    .unwrap_or_else(|| "—".into());
                                format!("{}  {old} → {v}", field_name_zh(k))
                            })
                            .collect();
                        lines.push(
                        tr(
                            "\n请先保存工作。应用后需在 25 秒内确认，否则自动恢复原参数。",
                            "\nSave your work first. Confirm within 25 seconds to keep changes.",
                        )
                        .to_string(),
                    );
                        (patch, exp, lines.join("\n"))
                    };
                    if let Some(ref s) = *sh_apply.borrow() {
                        let st_send = st_apply.clone();
                        s.confirm(
                            tr("应用硬件设置", "Apply hardware settings"),
                            &summary_lines,
                            tr("临时应用", "Try changes"),
                            move || {
                                let mut st = st_send.borrow_mut();
                                st.working = st.bridge.send_json(json!({
                                    "op": "apply",
                                    "name": "",
                                    "patch": patch,
                                    "expected": exp,
                                }));
                            },
                        );
                    }
                }),
                on_keep: Rc::new(move || {
                    let mut st = st_keep.borrow_mut();
                    st.working = st.bridge.send_op("keep");
                }),
                on_revert: Rc::new(move || {
                    let mut st = st_rev.borrow_mut();
                    st.working = st.bridge.send_op("revert");
                }),
                on_select_profile: activate_profile_fn.clone(),
                on_capture_profile: Rc::new(move || {
                    let st = st_capture.borrow();
                    if can_capture(&st) {
                        mp_capture.capture_settings(
                            &w_capture,
                            &committed_settings(&st),
                            st.temporary_fans,
                        );
                    }
                }),
                on_restore_startup: Rc::new(move || {
                    let mut st = st_rest.borrow_mut();
                    if !st.startup.is_empty()
                        && let Ok(changes) = mode_diff(&st.settings, &st.startup)
                        && !changes.is_empty()
                    {
                        let patch = mode_patch(&st.settings, &st.startup, &changes);
                        let exp = expected(&st.settings, &patch);
                        st.working = st.bridge.send_json(json!({
                            "op": "apply",
                            "name": "",
                            "patch": patch,
                            "expected": exp,
                        }));
                    }
                }),
            };

            let Ok(sh) = Shell::new(win.clone(), pages, shell_cb) else {
                app_ref.quit();
                return;
            };

            scroll::install(&win, &sh.stack);
            let idle_sh = sh.clone();
            let screen_idle =
                screen_idle::ScreenIdle::new(move |msg| idle_sh.toast(msg));
            let idle_shutdown = screen_idle.clone();
            app_ref.connect_shutdown(move |_| idle_shutdown.set_active(false));
            prefs_page
                .sidebar_pinned
                .bind_property("active", &sh.pin, "active")
                .bidirectional()
                .sync_create()
                .build();

            // Trigger BIOS registers read when user opens bios_regs page
            {
                let st_p = state.clone();
                sh.set_on_page_changed(move |key| {
                    if key == "bios_regs" {
                        st_p.borrow().bridge.request_bios_registers();
                    }
                });
            }

            let (sender, quick_commands) = std::sync::mpsc::channel();
            let gtk_panel = (!state.borrow().plasma.is_supported()).then(|| {
                Rc::new(quick::QuickPanel::new(&win, move |op, value| {
                    let _ = sender.send(plasma::PlasmaCommand {
                        op: op.to_string(),
                        value: value.to_string(),
                    });
                }))
            });
            let quick_action: Rc<dyn Fn(i32, i32)> = {
                let state = state.clone();
                let gtk_panel = gtk_panel.clone();
                Rc::new(move |x, y| {
                    let mut st = state.borrow_mut();
                    let panel = build_plasma_state(&st);
                    if !st.plasma.is_visible() && !gtk_panel.as_ref().is_some_and(|p| p.is_visible()) {
                        st.verification.panel_opened(Instant::now());
                    }
                    if st.plasma.is_supported() {
                        st.plasma.toggle(x, y, panel)
                    } else if let Some(ref gtk_panel) = gtk_panel {
                        drop(st);
                        gtk_panel.toggle(x, y, &panel);
                    }
                })
            };
            let dispatch: Dispatch = {
                let sh = sh.clone();
                let prefs = prefs_page.clone();
                let dash = dashboard_page.clone();
                let inspector = inspector_page.clone();
                let devices = devices_page.clone();
                let app = app_ref.clone();
                let state = state.clone();
                let cfg = cfg_rc.clone();
                let modes = modes_pages.clone();
                let pp = push_policy.clone();
                let quit_bench = bench_page.clone();
                let quit_fw = firmware_page.clone();
                let quick = quick_action.clone();
                let (cpu, dell, gpu) =
                    (controls_pages.clone(), dell_pages.clone(), gpu_page.clone());
                Rc::new(move |cmd| match cmd {
                    "tray" => {}
                    "g" => {
                        sh.win.present();
                        if has_control_changes(&cpu, &dell, &gpu) {
                            sh.toast(tr(
                                "请先应用当前修改，或重新读取硬件设置。",
                                "Apply your changes or reload the hardware settings first.",
                            ));
                            return;
                        }
                        game(&state, &sh);
                    }
                    "quick" => quick(0, 0),
                    "quit" => {
                        if state.borrow().pending
                            || quit_bench.is_running()
                            || gpu.busy()
                            || gpu.has_edits()
                            || quit_fw.has_edits()
                            || has_control_changes(&cpu, &dell, &gpu)
                        {
                            sh.win.present();
                            let app = app.clone();
                            sh.confirm(tr("退出 CorePilot","Quit CorePilot"),tr("停止正在执行的测试，放弃尚未提交的编辑，并恢复未确认的调校参数。","This stops any tests, discards unsaved edits and restores unconfirmed settings."),tr("退出","Quit"),move ||app.quit());
                        } else {
                            app.quit();
                        }
                    }
                    "record" => sh.rec_btn.emit_clicked(),
                    "reload" => {
                        if sh.current() == "devices" {
                            state.borrow().bridge.refresh_inventory()
                        } else if sh.current() == "bios_regs" {
                            state.borrow().bridge.request_bios_registers();
                        } else {
                            sh.reload_btn.emit_clicked()
                        }
                    }
                    "pause" => prefs.toggle_pause(),
                    "reset" => {
                        dash.reset();
                        inspector.reset();
                        devices.reset_peaks();
                        sh.toast(tr(
                            "已重置本次监测的峰值和限制记录。",
                            "Peak readings and limit history cleared.",
                        ));
                    }
                    "compact" => sh.toggle_summary(),
                    "capture-profile" => {
                        sh.win.present();
                        sh.capture()
                    }
                    "restore" => {
                        if state.borrow().pending {
                            sh.revert_btn.emit_clicked()
                        }
                    }
                    "pause-auto" => {
                        if state.borrow().pending
                            || cfg.borrow().get("monitor") == Some(&Value::Bool(true))
                        {
                            return;
                        }
                        let resume = cfg.borrow().get("auto_paused") == Some(&Value::Bool(true));
                        let (cfg, modes, pp) = (cfg.clone(), modes.clone(), pp.clone());
                        let apply = move || {
                            cfg.borrow_mut()
                                .insert("auto_paused".into(), json!(!resume));
                            pp();
                            modes.refresh("");
                        };
                        if resume {
                            sh.win.present();
                            sh.confirm(
                                tr("恢复自动切换", "Resume automatic switching"),
                                tr(
                                    "条件满足时会立即应用对应方案。",
                                    "Matching rules will apply their profiles immediately.",
                                ),
                                tr("恢复", "Resume"),
                                apply,
                            );
                        } else {
                            apply()
                        }
                    }
                    s if s.starts_with("page:") => {
                        sh.win.present();
                        sh.go(&s[5..]);
                    }
                    s if s.starts_with("profile:") => sh.profile(&s[8..]),
                    s if s.starts_with("name:") => {
                        sh.win.present();
                        let names: HashSet<String> = cfg
                            .borrow()
                            .get("profiles")
                            .and_then(Value::as_object)
                            .map(|o| o.keys().cloned().collect())
                            .unwrap_or_default();
                        let name = &s[5..];
                        let key = if names.contains(name) {
                            name
                        } else {
                            names
                                .iter()
                                .find(|k| profile_name(k, &names) == name)
                                .map(|s| s.as_str())
                                .unwrap_or(name)
                        };
                        sh.profile(key);
                    }
                    "1" | "2" | "3" | "4" => {
                        sh.win.present();
                        let name = cfg
                            .borrow()
                            .get("profiles")
                            .and_then(Value::as_object)
                            .and_then(|p| p.keys().nth((cmd.as_bytes()[0] - b'1') as usize))
                            .cloned();
                        if let Some(name) = name {
                            sh.profile(&name)
                        } else {
                            sh.toast(tr("此位置尚未保存方案。", "No profile saved here."));
                        }
                    }
                    _ => present_window(&sh.win, None),
                })
            };
            dispatcher.replace(Some(dispatch.clone()));
            let escape = gtk::EventControllerKey::new();
            let st_esc = state.clone();
            let sh_esc = sh.clone();
            escape.connect_key_pressed(move |_, key, _, _| {
                if key == gtk::gdk::Key::Escape
                    && st_esc.borrow().pending
                    && libadwaita::prelude::AdwApplicationWindowExt::visible_dialog(&sh_esc.win)
                        .is_none()
                {
                    sh_esc.revert_btn.emit_clicked();
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            });
            win.add_controller(escape);
            // System tray icons
            let sh_tray_act = sh.clone();
            let tray_state = state.clone();
            let main_tray = Tray::new(app_ref.dbus_connection(), false, move |click| {
                let win = &sh_tray_act.win;
                if click.secondary && win.is_active() && can_hide(&tray_state.borrow()) {
                    win.set_visible(false);
                } else {
                    present_window(win, click.startup_id.as_deref());
                }
            });
            *tray_slot_c.borrow_mut() = Some((main_tray.clone(), None));
            let mut startup_command =
                (!init_cmd.is_empty() && init_cmd != "tray" && !init_cmd.starts_with("page:"))
                    .then(|| init_cmd.clone());
            if init_cmd == "tray"
                || (init_cmd.is_empty()
                    && cfg_rc
                        .borrow()
                        .get("start_hidden")
                        .and_then(Value::as_bool)
                        .unwrap_or(false))
            {
                win.set_visible(false);
            } else if let Some(page) = init_cmd.strip_prefix("page:") {
                sh.go(page);
            }

            // Window close -> minimize to tray if configured
            {
                let cfg_cl = cfg_rc.clone();
                let tr_cl = main_tray.clone();
                let close_dispatch = dispatch.clone();
                let closing_state = state.clone();
                win.connect_close_request(move |w| {
                    let to_tray = cfg_cl
                        .borrow()
                        .get("tray")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    if to_tray && tr_cl.available() && can_hide(&closing_state.borrow()) {
                        w.set_visible(false);
                        return glib::Propagation::Stop;
                    }
                    close_dispatch("quit");
                    glib::Propagation::Stop
                });
            }

            *shell_slot_c.borrow_mut() = Some(sh.clone());

            // Main 125ms UI tick loop
            let st_tick = state.clone();
            let sh_tick = sh.clone();
            let dev_t = devices_page.clone();
            let bench_t = bench_page.clone();
            let pref_t = prefs_page.clone();
            let ctrl_t = controls_pages.clone();
            let dell_t = dell_pages.clone();
            let gpu_t = gpu_page.clone();
            let fw_t = firmware_page.clone();
            let modes_t = modes_pages.clone();
            let tray_t = main_tray.clone();
            let control_edits_tick = control_edits.clone();

            #[derive(PartialEq)]
            struct MainMenuKey {
                names: Vec<String>,
                selected: String,
                title: String,
                available: bool,
                can_capture: bool,
                monitor: bool,
                pending: bool,
                auto_paused: bool,
                updates_paused: bool,
                recording: bool,
                compact: bool,
            }
            #[derive(PartialEq)]
            struct PowerMenuKey {
                names: Vec<String>,
                selected: String,
                title: String,
                available: bool,
                restore_status: Option<String>,
                working: bool,
                ac: Option<bool>,
                battery: Option<i64>,
            }
            thread_local! {
                static EVENT_PUMP: RefCell<Option<Rc<dyn Fn()>>> = RefCell::default();
            }
            let pump_events: Rc<dyn Fn()> = {
                let st_tick = state.clone();
                let sh_tick = sh.clone();
                let dash_t = dashboard_page.clone();
                let insp_t = inspector_page.clone();
                let dev_t = devices_page.clone();
                let bios_t = bios_page.clone();
                let pref_t = prefs_page.clone();
                let ctrl_t = controls_pages.clone();
                let dell_t = dell_pages.clone();
                let gpu_t = gpu_page.clone();
                let fw_t = firmware_page.clone();
                let modes_t = modes_pages.clone();
                let tray_t = main_tray.clone();
                let control_edits_tick = control_edits.clone();
                let app_tick = app_ref.clone();
                let alert_tick = alert_tick.clone();
                let push_policy = push_policy.clone();
                Rc::new(move || {
                    let events = st_tick.borrow().bridge.drain_events();
                    for ev in events {
                        match ev {
                            BridgeEvent::Disconnected(reason) => {
                                bios_t.update_settings(&Map::new());
                                let mut st = st_tick.borrow_mut();
                                st.power_owner.clear();
                                st.profile_recovery = None;
                                st.verification = profile::Verification::default();
                                st.revision = None;
                                st.service.clear();
                                st.working = false;
                                st.pending = false;
                                if sh_tick.owner_lbl.text() != reason {
                                    sh_tick.owner_lbl.set_text(&reason);
                                }
                                sh_tick.retry_btn.set_visible(true);
                            }
                        BridgeEvent::Devices { latest, report } => {
                            let mut full_rep = report;
                            {
                                let mut st = st_tick.borrow_mut();
                                st.latest_devices = latest.clone();
                                if let Some(ifr) = st.settings.get("fw_ifr").cloned() {
                                    full_rep.insert("firmware_memory".into(), ifr);
                                }
                                st.latest_report = full_rep.clone();
                            }
                            if !*pref_t.paused.borrow() {
                                dev_t.feed(&full_rep);
                                gpu_t.feed_devices(&latest);
                            }
                        }
                        BridgeEvent::Message(msg) => {
                            let mut requested_profile = None;
                            let op = msg
                                .get("op")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string();
                            {
                                let mut st = st_tick.borrow_mut();
                                let verifying = op == "read" && st.verification.finish_read();
                                if let Some(svc) = msg.get("service").and_then(Value::as_object) {
                                    if st.verification.observe(svc) {
                                        st.service = svc.clone();
                                    } else if matches!(op.as_str(), "sample" | "profile_changed" | "read") {
                                        // The periodic comparison needs an initial settings snapshot.
                                        if verifying {
                                            st.verification.take_selection();
                                        }
                                        if op == "read" && st.revision.is_none() {
                                            st.bridge.send_op("read");
                                        }
                                        continue;
                                    }
                                }
                                if verifying {
                                    requested_profile = st.verification.take_selection();
                                    if !available(&st) || st.quick_editing
                                        || fw_t.has_edits() || gpu_t.has_edits()
                                        || has_control_changes(&ctrl_t, &dell_t, &gpu_t)
                                    {
                                        continue;
                                    }
                                }
                            }
                            if let Some(po) = msg
                                .get("power_owner")
                                .or_else(|| msg.get("service").and_then(|s| s.get("power_owner")))
                                .and_then(Value::as_object)
                            {
                                st_tick.borrow_mut().power_owner = po.clone();
                            }
                            if let Some(pending) = msg.get("pending").and_then(Value::as_bool) {
                                let mut st = st_tick.borrow_mut();
                                st.recovery =
                                    pending && msg.get("recovery_only") == Some(&Value::Bool(true));
                                if st.recovery {
                                    st.pending = true;
                                }
                            }
                            match op.as_str() {
                                "hello" => {
                                    let st = st_tick.borrow();
                                    st.bridge.send_op("watch_profiles");
                                    st.bridge.send_op("take_power");
                                    if st.config.borrow().get("sync_policy")
                                        == Some(&Value::Bool(true))
                                    {
                                        push_policy();
                                    }
                                    st.bridge.send_op("read");
                                    st.bridge.request_bios_registers();
                                }
                                "configure" => {
                                    if let Some(err) = msg.get("error").and_then(Value::as_str) {
                                        sh_tick.toast(err);
                                    } else {
                                        let st = st_tick.borrow();
                                        let mut cfg = st.config.borrow_mut();
                                        cfg.remove("sync_policy");
                                        let _ = save_config(&default_settings_path(), &cfg);
                                    }
                                }
                                "bios_registers" => {
                                    if let Some(regs) =
                                        msg.get("registers").and_then(Value::as_object)
                                    {
                                        bios_t.update(regs);
                                    }
                                }
                                "profile_changed" => {
                                    let active = st_tick
                                        .borrow()
                                        .service
                                        .get("active")
                                        .and_then(Value::as_str)
                                        .unwrap_or("")
                                        .to_string();
                                    modes_t.refresh(&active);
                                    let st = st_tick.borrow();
                                    if !msg.contains_key("error") {
                                        let cfg = st.config.borrow();
                                        let names = cfg
                                            .get("profiles")
                                            .and_then(Value::as_object)
                                            .map(|m| m.keys().cloned().collect())
                                            .unwrap_or_default();
                                        let title = profile_name(&active, &names);
                                        let mut text = if active.is_empty() {
                                            tr("已恢复程序启动前的设置。","Restored the settings from before the app started.").to_owned()
                                        } else if language() == "en" {
                                            format!("Switched automatically to {title}")
                                        } else {
                                            format!("已自动切换至「{title}」")
                                        };
                                        if let Some(reason) = st
                                            .service
                                            .get("reason")
                                            .and_then(Value::as_str)
                                            .filter(|s| {
                                                !s.is_empty() && *s != title && !active.is_empty()
                                            })
                                        {
                                            text.push_str(" · ");
                                            text.push_str(reason);
                                        }
                                        notify(&app_tick, &sh_tick, &cfg, &text, true, false);
                                    }
                                    drop(st);
                                    if !control_edits_tick.get() {
                                        profile::verify(&mut st_tick.borrow_mut(), Instant::now(), false);
                                    }
                                }
                                "read" | "activate_profile" | "apply" | "fan_override" | "keep"
                                | "revert" | "timeout" | "firmware" | "initialize_rgb" => {
                                    let mut refreshed_profile = false;
                                    {
                                        let mut st = st_tick.borrow_mut();
                                        st.working = false;
                                        if let Some(s_obj) =
                                            msg.get("settings").and_then(Value::as_object)
                                        {
                                            st.profile_recovery = profile::Recovery::for_settings(s_obj);
                                            st.settings = s_obj.clone();
                                            if st.startup.is_empty() {
                                                st.startup = snapshot(s_obj);
                                            }
                                            if op == "read" && !st.startup.is_empty() {
                                                st.config
                                                    .borrow_mut()
                                                    .entry("profile_reference")
                                                    .or_insert_with(|| json!(st.startup));
                                            }
                                            let next = msg.get("service")
                                                .and_then(|s| s.get("revision"))
                                                .and_then(Value::as_u64)
                                                .or(st.revision);
                                            if (op == "activate_profile"
                                                || (op == "read"
                                                    && st.revision != next
                                                    && (st.revision.is_some()
                                                        || st.service.get("enabled")
                                                            == Some(&Value::Bool(true)))))
                                                && st.service.get("program_active")
                                                    != Some(&Value::Bool(true))
                                                && let Some(name) =
                                                    st.service.get("active").and_then(Value::as_str)
                                            {
                                                remember(&st, name);
                                            }
                                            refreshed_profile = op == "read" && st.revision.is_some() && st.revision != next;
                                            st.revision = next;
                                        }
                                        if let Some(err) = msg.get("error").and_then(Value::as_str)
                                        {
                                            if msg.get("pending").and_then(Value::as_bool)
                                                != Some(true)
                                            {
                                                st.pending = false;
                                                st.temporary_fans = false;
                                                st.deadline = None;
                                            }
                                            if op == "keep" {
                                                st.bridge.send_op("read");
                                            }
                                            st.panel_message =
                                                Some((Instant::now(), err.to_string()));
                                            sh_tick.toast(err);
                                        } else if matches!(op.as_str(), "apply" | "fan_override") {
                                            st.pending = true;
                                            st.temporary_fans = op == "fan_override";
                                            st.fan_sequence = st.fan_sequence.wrapping_add(1);
                                            if let Some(prev) =
                                                msg.get("previous").and_then(Value::as_object)
                                            {
                                                st.previous = prev.clone();
                                            }
                                            let secs = msg
                                                .get("seconds")
                                                .and_then(Value::as_f64)
                                                .unwrap_or(25.0);
                                            st.fan_duration = secs.round() as u64;
                                            st.deadline = (secs > 0.0).then(|| {
                                                Instant::now() + Duration::from_secs_f64(secs)
                                            });
                                        } else if msg.get("kept").and_then(Value::as_bool)
                                            == Some(true)
                                        {
                                            st.pending = false;
                                            st.temporary_fans = false;
                                            st.deadline = None;
                                            if let Some(prev) =
                                                msg.get("previous").and_then(Value::as_object)
                                            {
                                                st.undo = prev.clone();
                                            } else {
                                                st.undo = st.previous.clone();
                                            }
                                            if op != "activate_profile" {
                                                sh_tick.toast(tr("已保留设置。", "Settings kept."));
                                            }
                                        } else if matches!(op.as_str(), "timeout" | "revert")
                                            || msg.get("restored").and_then(Value::as_bool)
                                                == Some(true)
                                        {
                                            st.pending = false;
                                            st.temporary_fans = false;
                                            st.deadline = None;
                                            sh_tick.toast(tr(
                                                "已恢复调整前的参数。",
                                                "Previous settings restored.",
                                            ));
                                        } else if op == "firmware" {
                                            sh_tick.toast(tr(
                                                "已更新固件设置。",
                                                "Firmware settings updated.",
                                            ));
                                        } else if op == "initialize_rgb" {
                                            sh_tick.toast(tr(
                                                "已初始化键盘灯效。",
                                                "Keyboard lighting initialized.",
                                            ));
                                        }
                                    }
                                    if let Some(s_obj) =
                                        msg.get("settings").and_then(Value::as_object)
                                    {
                                        modes_t.load(s_obj);
                                        if refreshed_profile {
                                            ctrl_t.load_after_profile_change(s_obj);
                                        } else {
                                            ctrl_t.load(s_obj);
                                        }
                                        dell_t.load(s_obj);
                                        gpu_t.load(s_obj);
                                        fw_t.load(s_obj);
                                        bios_t.update_settings(s_obj);
                                        if let Some(request) = requested_profile
                                            && !msg.contains_key("error")
                                        {
                                            profile::resume_selection(&mut st_tick.borrow_mut(), request, &sh_tick);
                                        }
                                        if sh_tick.current() == "bios_regs" && s_obj.contains_key("ratios") {
                                            st_tick.borrow().bridge.request_bios_registers();
                                        }
                                    }
                                    let active = st_tick
                                        .borrow()
                                        .service
                                        .get("active")
                                        .and_then(Value::as_str)
                                        .unwrap_or("")
                                        .to_string();
                                    modes_t.refresh(&active);
                                    let has_edits =
                                        has_control_changes(&ctrl_t, &dell_t, &gpu_t);
                                    control_edits_tick.set(has_edits);
                                    sync_shell_status(&st_tick, &sh_tick, has_edits);
                                }
                                "sample" | "" => {
                                    if let Some(s_obj) =
                                        msg.get("sample").and_then(Value::as_object)
                                    {
                                        if let Some(live) = s_obj.get("turbo_ratios")
                                            && ctrl_t.sync_ratios(live)
                                        {
                                            let mut st = st_tick.borrow_mut();
                                            st.settings.insert("ratios".into(), live.clone());
                                            if sh_tick.current() == "bios_regs" {
                                                st.bridge.request_bios_registers();
                                            }
                                            drop(st);
                                            control_edits_tick.set(has_control_changes(&ctrl_t, &dell_t, &gpu_t));
                                        }
                                        let mut timed = s_obj.clone();
                                        if let Ok(now) = glib::DateTime::now_local() {
                                            for (key, fmt) in
                                                [("time", "%H:%M:%S"), ("timestamp", "%FT%T.%f")]
                                            {
                                                if let Ok(text) = now.format(fmt) {
                                                    timed.insert(
                                                        key.into(),
                                                        Value::String(text.into()),
                                                    );
                                                }
                                            }
                                        }
                                        timed.insert(
                                            "monotonic".into(),
                                            Value::from(glib::monotonic_time() as f64 / 1e6),
                                        );
                                        {
                                            let st = st_tick.borrow();
                                            let gpu = st
                                                .latest_devices
                                                .get("gpus")
                                                .and_then(Value::as_array)
                                                .into_iter()
                                                .flatten()
                                                .filter_map(|g| g.get("temp")?.as_f64())
                                                .reduce(f64::max);
                                            timed.insert("gpu".into(), json!(gpu));
                                        }
                                        alert_tick.set(true);
                                        modes_t.check_alerts(&timed);
                                        alert_tick.set(false);
                                        let s_obj = &timed;
                                        let devs = {
                                            let mut st = st_tick.borrow_mut();
                                            st.latest_sample = s_obj.clone();
                                            let d = st.latest_devices.clone();
                                            if let Some(ref mut rec) = st.recorder
                                                && let Err(e) = rec.write(s_obj, Some(&d))
                                            {
                                                if let Some(rec) = st.recorder.take() {
                                                    st.recording_completion = Some((rec.finish(), true));
                                                }
                                                recording_icon(&sh_tick, false);
                                                sh_tick.toast(&e);
                                            }
                                            d
                                        };
                                        if !*pref_t.paused.borrow() {
                                            {
                                                let st = st_tick.borrow();
                                                dash_t.feed(s_obj, &devs, &st.settings, st.latest_report.get("usage"));
                                            }
                                            insp_t.feed(s_obj, &devs);
                                            dev_t.sample(s_obj);
                                            if dell_t.cooling_root.is_mapped() {
                                                dell_t.update_sensors(s_obj, &devs);
                                            }
                                        }
                                        let st = st_tick.borrow();
                                        let cfg = st.config.borrow();
                                        let icon = cfg
                                            .get("icon")
                                            .and_then(Value::as_str)
                                            .unwrap_or("app");
                                        tray_t.update_sample(
                                            &Value::Object(timed),
                                            icon,
                                            modes_t.alerting(),
                                        );
                                    }
                                }
                                "take_power" => {
                                    if let Some(err) = msg.get("error").and_then(Value::as_str) {
                                        sh_tick.toast(err);
                                    }
                                    let has_edits =
                                        has_control_changes(&ctrl_t, &dell_t, &gpu_t);
                                    control_edits_tick.set(has_edits);
                                    sync_shell_status(&st_tick, &sh_tick, has_edits);
                                }
                                _ => {}
                            }
                        }
                    }
                    }
                })
            };
            EVENT_PUMP.with(|slot| slot.replace(Some(pump_events.clone())));
            state.borrow().bridge.set_wake(|| {
                glib::MainContext::default().invoke(|| {
                    let pump = EVENT_PUMP.with(|slot| slot.borrow().clone());
                    if let Some(pump) = pump {
                        pump();
                    }
                });
            });
            let shutdown_pump = app_ref.clone();
            shutdown_pump.connect_shutdown(|_| {
                EVENT_PUMP.with(|slot| slot.take());
            });
            let tray_pair = tray_slot_c.clone();
            let mut prior_flags = None;
            let mut prior_main_menu: Option<MainMenuKey> = None;
            let mut prior_power_menu: Option<PowerMenuKey> = None;
            let mut next_sync = Instant::now();
            let mut tray_check = Instant::now() + Duration::from_secs(5);
            glib::timeout_add_local(Duration::from_millis(250), move || {
                pump_events();

                // Periodic sampling & Plasma panel sync
                let now = Instant::now();
                {
                    let mut st = st_tick.borrow_mut();
                    if let Some(error) = st.recorder.as_ref().and_then(Recorder::error) {
                        if let Some(rec) = st.recorder.take() {
                            st.recording_completion = Some((rec.finish(), true));
                        }
                        recording_icon(&sh_tick, false);
                        sh_tick.toast(&error);
                    }
                    if let Some((completion, failed)) = st.recording_completion.as_mut()
                        && let Some(result) = completion.poll()
                    {
                        match result {
                            Ok(()) if !*failed => sh_tick.toast(tr("已停止记录。", "Recording stopped.")),
                            Err(error) => sh_tick.toast(&error),
                            _ => {}
                        }
                        st.recording_completion = None;
                    }
                }
                {
                    let mut st = st_tick.borrow_mut();
                    st.bench_running = bench_t.is_running();
                    st.gpu_busy = gpu_t.busy();
                    st.edited = fw_t.has_edits() || gpu_t.has_edits() || control_edits_tick.get();
                    if now >= st.next_sample {
                        let period_ms = st
                            .config
                            .borrow()
                            .get("period")
                            .and_then(Value::as_u64)
                            .unwrap_or(1000);
                        st.next_sample = now + Duration::from_millis(period_ms);
                        let do_devs = now >= st.next_devices;
                        if do_devs {
                            st.next_devices = now + Duration::from_secs(2);
                        }
                        st.bridge.poll(do_devs);
                    }
                    if st.profile_recovery.is_some() {
                        profile::poll(&mut st, &sh_tick, &gpu_t, &modes_t, now);
                    }
                    let mut cmds = st.plasma.drain_commands();
                    cmds.extend(quick_commands.try_iter());
                    for cmd in cmds {
                        match cmd.op.as_str() {
                            "edit" => st.quick_editing = cmd.value == "1",
                            "close" => {
                                st.quick_editing = false;
                                st.plasma.hide()
                            }
                            "settings" => {
                                st.plasma.hide();
                                sh_tick.win.present();
                                sh_tick.go("profiles");
                            }
                            "revert" => {
                                if st.pending {
                                    st.working = st.bridge.send_op("revert");
                                }
                            }
                            "profile" => profile::select(&mut st, &cmd.value, Some(&sh_tick)),
                            "fans" => {
                                if st.working
                                    || st.bench_running
                                    || (st.pending && !st.temporary_fans)
                                    || st.config.borrow().get("monitor") == Some(&Value::Bool(true))
                                    || st.power_owner.get("active") != Some(&Value::Bool(true))
                                {
                                    continue;
                                }
                                if let Ok(raw) =
                                    serde_json::from_str::<Map<String, Value>>(&cmd.value)
                                {
                                    let secs =
                                        raw.get("seconds").and_then(Value::as_u64).unwrap_or(300);
                                    let mut patch = Map::new();
                                    if let Some(v) = raw.get("cpu").and_then(Value::as_i64) {
                                        patch.insert("dell_fan_cpu".into(), Value::from(v));
                                    }
                                    if let Some(v) = raw.get("gpu").and_then(Value::as_i64) {
                                        patch.insert("dell_fan_gpu".into(), Value::from(v));
                                    }
                                    if !patch.is_empty() {
                                        let exp = expected(&st.settings, &patch);
                                        st.working = st.bridge.send_json(json!({
                                            "op": "fan_override",
                                            "patch": patch,
                                            "expected": exp,
                                            "seconds": secs,
                                        }));
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                    if let Some(gtk_panel) = gtk_panel.as_ref().filter(|panel| panel.is_visible()) {
                        gtk_panel.update(&build_plasma_state(&st));
                    }
                    if st.plasma.is_visible() {
                        let p_state = build_plasma_state(&st);
                        st.plasma.push_state(p_state);
                    }
                }

                bench_t.poll();
                if now >= next_sync {
                    next_sync = now + Duration::from_millis(500);
                    st_tick.borrow_mut().paused = *pref_t.paused.borrow();
                    let control_edits = has_control_changes(&ctrl_t, &dell_t, &gpu_t);
                    control_edits_tick.set(control_edits);
                    sync_shell_status(&st_tick, &sh_tick, control_edits);
                    if !st_tick.borrow().settings.is_empty()
                        && let Some(cmd) = startup_command.take()
                    {
                        dispatch(&cmd);
                    }
                    let st = st_tick.borrow();
                    let cfg = st.config.borrow();
                    let flag = |k| cfg.get(k).and_then(Value::as_bool).unwrap_or(false);
                    let monitor = flag("monitor");
                    let blocked = !available(&st);
                    let busy = st.working || st.pending;
                    let tray_ready = tray_t.available();
                    let flags = (
                        blocked,
                        monitor,
                        busy,
                        bench_t.is_running(),
                        tray_ready,
                        st.gpu_busy,
                    );
                    if prior_flags != Some(flags) {
                        prior_flags = Some(flags);
                        for page in [
                            &ctrl_t.frequency_root,
                            &ctrl_t.power_root,
                            &ctrl_t.voltage_root,
                            &dell_t.cooling_root,
                            &dell_t.lighting_root,
                        ] {
                            page.set_sensitive(!blocked);
                        }
                        pref_t.set_busy(busy || bench_t.is_running() || st.gpu_busy);
                        pref_t.set_tray_available(tray_ready);
                        dev_t.set_monitor_only(monitor);
                        fw_t.set_monitor_only(blocked);
                        modes_t.set_monitor_only(blocked);
                        gpu_t.set_monitor_only(
                            busy || st.bench_running
                                || monitor
                                || st.power_owner.get("active") != Some(&Value::Bool(true)),
                        );
                        bench_t.set_monitor_only(busy || st.gpu_busy);
                    }
                    if tray_ready {
                        tray_check = now;
                    }
                    if !tray_ready && now >= tray_check && !sh_tick.win.is_visible() {
                        sh_tick.win.present();
                    }
                    let saved = cfg
                        .get("profiles")
                        .and_then(Value::as_object)
                        .cloned()
                        .unwrap_or_default();
                    let selected = selection(&st, &saved);
                    let managing = st.power_owner.get("active") == Some(&Value::Bool(true))
                        && st.bridge.is_ready()
                        && !monitor
                        && (!st.pending || st.temporary_fans);
                    let idle_profile = idle_profile(&st.service, &saved, selected);
                    screen_idle.set_active(inhibit_sleep(idle_profile, &cfg, managing));
                    let title = sh_tick.mode_lbl.text();
                    modes_t.set_selection(
                        selected,
                        !selected.is_empty() && (!st.pending || st.temporary_fans),
                    );
                    let auto = if flag("auto_paused")
                        || st.service.get("held") == Some(&Value::Bool(true))
                    {
                        tr("自动切换已暂停", "Automatic switching paused")
                    } else if st.service.get("enabled") == Some(&Value::Bool(true)) {
                        tr("自动切换运行中", "Automatic switching on")
                    } else {
                        tr("自动切换已停用", "Automatic switching off")
                    };
                    let mut state = vec![auto];
                    if !selected.is_empty() {
                        state.push(&title);
                    }
                    for k in ["reason", "issue"] {
                        if let Some(s) = st
                            .service
                            .get(k)
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                        {
                            state.push(s);
                        }
                    }
                    modes_t.set_status(&state.join("  ·  "));
                    let names = saved.keys().map(String::as_str).collect::<Vec<_>>();
                    let name_keys = saved.keys().cloned().collect::<Vec<_>>();
                    let profiles = || TrayProfiles {
                        names: &names,
                        selected: (!selected.is_empty()).then_some(selected),
                        title: &title,
                        available: !blocked,
                    };
                    let main_key = MainMenuKey {
                        names: name_keys.clone(),
                        selected: selected.to_owned(),
                        title: title.to_string(),
                        available: !blocked,
                        can_capture: can_capture(&st),
                        monitor,
                        pending: st.pending,
                        auto_paused: flag("auto_paused"),
                        updates_paused: st.paused,
                        recording: st.recorder.is_some(),
                        compact: sh_tick.summary(),
                    };
                    if prior_main_menu.as_ref() != Some(&main_key) {
                        let cb = dispatch.clone();
                        tray_t.set_main_menu(
                            &MainTrayMenu {
                                profiles: profiles(),
                                can_capture: main_key.can_capture,
                                monitor: main_key.monitor,
                                pending: main_key.pending,
                                auto_paused: main_key.auto_paused,
                                updates_paused: main_key.updates_paused,
                                recording: main_key.recording,
                                compact: main_key.compact,
                            },
                            move |cmd| cb(cmd),
                        );
                        prior_main_menu = Some(main_key);
                    }
                    if let Some((_, power)) = tray_pair.borrow_mut().as_mut() {
                        let enabled = cfg
                            .get("power_tray")
                            .and_then(Value::as_bool)
                            .unwrap_or(true);
                        if enabled && power.is_none() {
                            let panel = quick_action.clone();
                            *power = Some(Tray::new(None, true, move |click| panel(click.x, click.y)));
                            prior_power_menu = None;
                        } else if !enabled && let Some(t) = power.take() {
                            t.close();
                            prior_power_menu = None;
                        }
                        if let Some(t) = power {
                            let status = sh_tick.status_lbl.text();
                            let restore_status = (st.pending && (st.temporary_fans || st.recovery))
                                .then(|| status.to_string());
                            let ac = st.latest_sample.get("ac").and_then(Value::as_bool);
                            let battery_f = st.latest_sample.get("battery").and_then(Value::as_f64);
                            let power_key = PowerMenuKey {
                                names: name_keys,
                                selected: selected.to_owned(),
                                title: title.to_string(),
                                available: !blocked,
                                restore_status: restore_status.clone(),
                                working: st.working,
                                ac,
                                battery: battery_f.map(|v| v.round() as i64),
                            };
                            if prior_power_menu.as_ref() != Some(&power_key) {
                                let cb = dispatch.clone();
                                t.set_power_menu(
                                    &PowerTrayMenu {
                                        profiles: profiles(),
                                        restore_status: restore_status.as_deref(),
                                        working: st.working,
                                        ac,
                                        battery: battery_f,
                                    },
                                    move |cmd| cb(cmd),
                                );
                                prior_power_menu = Some(power_key);
                            }
                        }
                    }
                    if !control_edits {
                        let mismatch = needs_profile_check(&st.service, &saved, selected, &st.settings);
                        drop(cfg);
                        drop(st);
                        profile::verify(&mut st_tick.borrow_mut(), now, mismatch);
                    }
                }
                glib::ControlFlow::Continue
            });
        }),
    );

    // Clean shutdown
    let restart_lease = Rc::new(RefCell::new(None));
    let transfer = restart_lease.clone();
    let switching_language = restart_flag.clone();
    let st_shut = state_slot.clone();
    let tr_shut = tray_slot.clone();
    let bn_shut = bench_slot.clone();
    app.connect_shutdown(move |_| {
        if let Some(ref bn) = *bn_shut.borrow() {
            bn.stop();
        }
        if let Some((ref main_t, ref pwr_t)) = *tr_shut.borrow() {
            main_t.close();
            if let Some(pt) = pwr_t {
                pt.close();
            }
        }
        if let Some(ref st_rc) = *st_shut.borrow() {
            let mut st = st_rc.borrow_mut();
            st.plasma.shutdown();
            if *switching_language.borrow() {
                transfer.replace(st.bridge.handover());
            }
            st.bridge.close();
            let _ = save_config(&default_settings_path(), &st.config.borrow());
        }
    });

    let _status = app.run_with_args::<&str>(&["corepilot"]);

    if *restart_flag.borrow()
        && let Some(exe) = env::var_os("COREPILOT_RELAUNCH")
            .map(std::path::PathBuf::from)
            .filter(|path| path.is_absolute() && path.is_file())
            .or_else(|| env::current_exe().ok())
    {
        use std::os::fd::AsRawFd;
        use std::os::unix::process::CommandExt;
        let mut command = std::process::Command::new(exe);
        command
            .env_remove("COREPILOT_LANGUAGE")
            .args(["--page", "preferences"]);
        if let Some(socket) = restart_lease.borrow().as_ref() {
            let fd = socket.as_raw_fd();
            // All worker threads have stopped. Only the next CorePilot process
            // inherits this socket, which it marks close-on-exec on startup.
            if unsafe { libc::fcntl(fd, libc::F_SETFD, 0) } == 0 {
                command.env("COREPILOT_RESTART_FD", fd.to_string());
            }
        }
        let error = command.exec();
        eprintln!("{error}");
    }
}

fn sync_shell_status(state: &Rc<RefCell<AppState>>, shell: &Shell, has_edits: bool) {
    let st = state.borrow();
    let active = st
        .power_owner
        .get("active")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let monitor_only = st
        .config
        .borrow()
        .get("monitor")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let ready = st.bridge.is_ready();
    let available = active
        && ready
        && !monitor_only
        && !st.working
        && !st.pending
        && !st.bench_running
        && !st.gpu_busy;

    let msg = st
        .power_owner
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or(tr("正在连接硬件服务", "Connecting to the hardware service"));
    let config = st.config.borrow();
    let defaults;
    let saved = match config.get("profiles").and_then(Value::as_object) {
        Some(profiles) => profiles,
        None => {
            defaults = default_profiles();
            &defaults
        }
    };
    let cur_prof = selection(&st, saved);
    let title = if !ready || st.settings.is_empty() {
        tr("正在读取方案…", "Reading profiles…").into()
    } else if cur_prof.is_empty() {
        tr("自定义", "Custom").into()
    } else {
        profile_name(cur_prof, &saved.keys().cloned().collect())
    };
    let detail = if !ready {
        tr("硬件服务未连接", "Service disconnected")
    } else if !active {
        tr("电源管理未接管", "System manages power")
    } else if monitor_only {
        tr("仅监测", "Monitor only")
    } else if st.temporary_fans && st.fan_duration == 0 {
        tr("风扇调节不限时", "Fans set until exit")
    } else if st.temporary_fans {
        tr("临时调节风扇", "Temporary fan settings")
    } else if st.pending {
        tr("试用中", "Preview")
    } else if config.get("auto_paused") == Some(&Value::Bool(true)) {
        tr("自动切换已暂停", "Auto switching paused")
    } else if st.service.get("enabled") == Some(&Value::Bool(true)) {
        tr("自动切换", "Automatic switching")
    } else {
        tr("CorePilot 管理电源", "CorePilot manages power")
    };
    if shell.mode_lbl.text() != title {
        shell.mode_lbl.set_text(&title);
    }
    let owner_txt = format!(
        "{detail}{}",
        if st.paused {
            tr("  ·  已暂停显示", "  ·  Updates paused")
        } else {
            ""
        }
    );
    if shell.owner_lbl.text() != owner_txt {
        shell.owner_lbl.set_text(&owner_txt);
    }
    let mode_tip = format!(
        "{title} · {detail}\n{msg}\n{}",
        tr("点击切换性能方案", "Click to switch profiles")
    );
    if shell.mode_btn.tooltip_text().as_deref() != Some(mode_tip.as_str()) {
        shell.mode_btn.set_tooltip_text(Some(&mode_tip));
    }
    shell.retry_btn.set_visible(!active && ready && !st.working);
    if shell.power_icon.has_css_class("status-active") != active {
        if active {
            shell.power_icon.add_css_class("status-active");
        } else {
            shell.power_icon.remove_css_class("status-active");
        }
    }
    // Transaction bar visibility & buttons
    let cur_page = shell.current();
    let is_editable_page = matches!(
        cur_page.as_str(),
        "frequency" | "power" | "voltage" | "cooling" | "dell" | "profiles"
    );
    let reveal_bar = st.pending || (!shell.summary() && (has_edits || is_editable_page));
    if shell.bar.reveals_child() != reveal_bar {
        shell.bar.set_reveal_child(reveal_bar);
    }

    if st.pending {
        let left = st
            .deadline
            .map(|d| d.saturating_duration_since(Instant::now()).as_secs())
            .unwrap_or(0);
        let txt = if st.temporary_fans {
            if st.fan_duration == 0 {
                tr(
                    "风扇临时调节不限时，点击恢复原值",
                    "Fan override active (unlimited)",
                )
                .to_string()
            } else {
                format!(
                    "{} {}:{:02}",
                    tr("风扇临时调节剩余", "Fan override:"),
                    left / 60,
                    left % 60
                )
            }
        } else {
            format!(
                "{} {left} s",
                tr("设置试用中，剩余确认时间", "Confirm within")
            )
        };
        if shell.status_lbl.text() != txt {
            shell.status_lbl.set_text(&txt);
        }
    } else {
        let warnings = ["warnings", "dell_warnings"]
            .into_iter()
            .filter_map(|k| st.settings.get(k)?.as_array())
            .flatten()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(" · ");
        let issue = st
            .service
            .get("issue")
            .and_then(Value::as_str)
            .unwrap_or("");
        let status = if st.working {
            tr("正在读取或核对硬件参数…", "Checking hardware settings…")
        } else if monitor_only {
            tr("仅监测模式", "Monitor only")
        } else if !active {
            st.power_owner
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or(tr("等待电源服务接管", "Waiting for power management"))
        } else if has_edits {
            tr("有未应用的修改", "Unapplied changes")
        } else if !issue.is_empty() {
            issue
        } else if !warnings.is_empty() {
            &warnings
        } else if !cur_prof.is_empty() {
            &title
        } else {
            tr("硬件控制已连接", "Hardware connected")
        };
        if shell.status_lbl.text() != status {
            shell.status_lbl.set_text(status);
        }
    }
    let status_tip = shell.status_lbl.text();
    if shell.status_lbl.tooltip_text().as_deref() != Some(status_tip.as_str()) {
        shell.status_lbl.set_tooltip_text(Some(&status_tip));
    }

    shell.apply_btn.set_visible(!st.pending);
    shell.apply_btn.set_sensitive(available && has_edits);
    shell.store_btn.set_visible(!st.pending && has_edits);
    shell.store_btn.set_sensitive(available && has_edits);
    shell.reload_btn.set_visible(!st.pending);
    shell.reload_btn.set_sensitive(ready && !st.working);
    shell.undo_btn.set_visible(!st.pending);
    shell
        .undo_btn
        .set_sensitive(available && !st.undo.is_empty());
    shell.revert_btn.set_visible(st.pending);
    shell.revert_btn.set_sensitive(!st.working);
    shell
        .keep_btn
        .set_visible(st.pending && !st.temporary_fans && !st.recovery);
    shell
        .keep_btn
        .set_sensitive(!st.working && st.deadline.is_some_and(|time| time > Instant::now()));

    shell.update_profiles(
        saved,
        cur_prof,
        &title,
        available,
        can_capture(&st),
        available && !st.startup.is_empty(),
    );
}

fn present_window(win: &adw::ApplicationWindow, startup_id: Option<&str>) {
    if let Some(id) = startup_id {
        win.set_startup_id(id);
    }
    win.unminimize();
    win.present();
}

fn can_hide(st: &AppState) -> bool {
    (!st.pending || st.temporary_fans) && !st.working && !st.gpu_busy
}

fn committed_settings(st: &AppState) -> Map<String, Value> {
    if st.pending {
        corepilot_protocol::overlay_map(&st.settings, &st.previous)
    } else {
        st.settings.clone()
    }
}
fn available(st: &AppState) -> bool {
    !st.gpu_busy
        && !st.bench_running
        && st.bridge.is_ready()
        && st.power_owner.get("active") == Some(&Value::Bool(true))
        && !st.working
        && !st.pending
        && st.config.borrow().get("monitor") != Some(&Value::Bool(true))
        && !st.settings.is_empty()
}
fn can_capture(st: &AppState) -> bool {
    st.bridge.is_ready()
        && !st.settings.is_empty()
        && !st.working
        && (!st.pending || st.temporary_fans)
}
fn selection<'a>(st: &AppState, saved: &'a Map<String, Value>) -> &'a str {
    if !st.bridge.is_ready() || st.settings.is_empty() {
        return "";
    }
    let committed;
    let current = if st.pending {
        committed = committed_settings(st);
        &committed
    } else {
        &st.settings
    };
    selected_profile(saved, current, &st.service, &st.config.borrow())
}

// A running program owns the idle policy for its applied profile, including
// while the desktop is refreshing individual hardware readings.
fn idle_profile<'a>(
    service: &'a Map<String, Value>,
    saved: &Map<String, Value>,
    selected: &'a str,
) -> &'a str {
    if service.get("program_active") == Some(&Value::Bool(true))
        && service.get("enabled") != Some(&Value::Bool(false))
        && let Some(active) = service.get("active").and_then(Value::as_str)
        && saved.contains_key(active)
    {
        return active;
    }
    selected
}

fn inhibit_sleep(selected: &str, config: &Map<String, Value>, managing: bool) -> bool {
    managing
        && !selected.is_empty()
        && config
            .get("sleep_inhibit_profiles")
            .and_then(Value::as_array)
            .is_some_and(|list| list.iter().any(|name| name == selected))
}

fn profile_matches(settings: &Map<String, Value>, profile: &Map<String, Value>) -> bool {
    !profile.is_empty() && mode_diff(settings, profile).is_ok_and(|diff| diff.is_empty())
}

fn needs_profile_check(
    service: &Map<String, Value>,
    saved: &Map<String, Value>,
    selected: &str,
    current: &Map<String, Value>,
) -> bool {
    let active = service
        .get("active")
        .and_then(Value::as_str)
        .unwrap_or_default();
    !active.is_empty()
        && saved
            .get(active)
            .and_then(Value::as_object)
            .is_some_and(|p| active != selected || profile::needs_timeout(current, p))
        && service
            .get("issue")
            .and_then(Value::as_str)
            .is_none_or(str::is_empty)
}

fn selected_profile<'a>(
    saved: &'a Map<String, Value>,
    current: &Map<String, Value>,
    service: &Map<String, Value>,
    cfg: &Map<String, Value>,
) -> &'a str {
    let active = service.get("active").and_then(Value::as_str).unwrap_or("");
    let program = service.get("program_active") == Some(&Value::Bool(true));
    let confirmed = saved
        .get_key_value(active)
        .filter(|(_, profile)| {
            profile.as_object().is_some_and(|p| {
                // Only the program already applied by the service can retain its
                // name while the keyboard timeout is unavailable. Writes and
                // matching unrelated profiles still require a complete reading.
                if program && profile::needs_timeout(current, p) {
                    let mut readable = p.clone();
                    readable.remove("dell_timeout");
                    profile_matches(current, &readable)
                } else {
                    profile_matches(current, p)
                }
            })
        })
        .filter(|_| {
            service
                .get("issue")
                .and_then(Value::as_str)
                .is_none_or(str::is_empty)
        })
        .map(|(name, _)| name.as_str());
    let remembered = cfg
        .get("selected_profile")
        .and_then(Value::as_str)
        .unwrap_or("");
    if let Some(name) = confirmed
        && (name == remembered || program)
    {
        return name;
    }
    let matches = |name: &str, profile: &Value| {
        let Some(profile) = profile.as_object().filter(|p| profile_matches(current, p)) else {
            return false;
        };
        let reference = if name == remembered {
            cfg.get("selected_context")
        } else {
            None
        }
        .or_else(|| cfg.get("profile_reference"))
        .and_then(Value::as_object);
        reference.is_some_and(|r| matches_context(current, profile, r))
    };
    if let Some((name, profile)) = saved.get_key_value(remembered)
        && matches(name, profile)
    {
        return name;
    }
    if let Some(name) = confirmed {
        return name;
    }
    let mut matching = saved.iter().filter(|(k, v)| matches(k, v));
    match (matching.next(), matching.next()) {
        (Some((name, _)), None) => name,
        _ => "",
    }
}

fn build_plasma_state(st: &AppState) -> Value {
    let saved = st
        .config
        .borrow()
        .get("profiles")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_else(default_profiles);
    let saved_names: HashSet<String> = saved.keys().cloned().collect();
    let defaults = ["性能优先", "日常均衡", "安静节能", "电池续航"];
    let icons: Map<_, _> = saved
        .iter()
        .filter_map(|(key, v)| Some((key.clone(), json!(style::plan_icon(key, v.as_object()?)))))
        .collect();
    let mut labels = Map::new();
    for d in defaults {
        labels.insert(d.into(), Value::String(profile_name(d, &saved_names)));
    }
    let profs: Vec<&str> = defaults
        .iter()
        .copied()
        .filter(|d| saved.contains_key(*d))
        .collect();
    let custom: Vec<String> = saved
        .keys()
        .filter(|k| !defaults.contains(&k.as_str()))
        .cloned()
        .collect();
    let active = selection(st, &saved);
    let title = if active.is_empty() {
        tr("自定义", "Custom").to_string()
    } else {
        profile_name(active, &saved_names)
    };
    let fan = |role: &str| {
        let key = format!("dell_fan_{role}");
        let locked = st
            .settings
            .get("locked")
            .and_then(Value::as_array)
            .is_some_and(|fields| fields.iter().any(|v| v == &key));
        let value = if locked {
            -1
        } else {
            st.settings.get(&key).and_then(Value::as_i64).unwrap_or(-1)
        };
        let rpm = st
            .latest_devices
            .get("fans")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .find_map(|f| {
                if f["name"].as_str()?.to_ascii_lowercase().contains(role) {
                    f["rpm"].as_f64()
                } else {
                    None
                }
            })
            .or_else(|| {
                st.settings
                    .get(&format!("{key}_rpm"))
                    .and_then(Value::as_f64)
            });
        let temp = st
            .latest_sample
            .get(if role == "cpu" { "temp" } else { "gpu" })
            .and_then(Value::as_f64);
        (
            value,
            format!(
                "{} °C  ·  {} RPM",
                style::fmt_opt(temp, 0),
                style::fmt_opt(rpm, 0)
            ),
        )
    };
    let (cpu_fan, cpu_text) = fan("cpu");
    let (gpu_fan, gpu_text) = fan("gpu");
    let mut summary = match st.latest_sample.get("ac").and_then(Value::as_bool) {
        Some(true) => tr("已接通电源", "Plugged in"),
        Some(false) => tr("电池供电", "On battery"),
        _ => "CorePilot",
    }
    .to_owned();
    if let Some(battery) = st.latest_sample.get("battery").and_then(Value::as_f64) {
        summary.push_str(&format!("  ·  {} {battery:.0}%", tr("电量", "Battery")));
    }
    let blocked = if !st.bridge.is_ready() {
        tr("正在连接硬件服务…", "Connecting to the hardware service…")
    } else if st.power_owner.get("active") != Some(&Value::Bool(true)) {
        tr(
            "请先在主窗口接管电源管理。",
            "Enable power management in the main window first.",
        )
    } else if st.config.borrow().get("monitor") == Some(&Value::Bool(true)) {
        tr("仅监测模式已开启", "Monitor only is on")
    } else if st.working || st.settings.is_empty() {
        tr("正在核对设置…", "Checking settings…")
    } else if st.pending && !st.temporary_fans {
        tr(
            "请先处理当前设置。",
            "Finish reviewing your current settings first.",
        )
    } else {
        ""
    };
    let left_secs = st
        .deadline
        .map(|d| d.saturating_duration_since(Instant::now()).as_secs())
        .unwrap_or(0);
    json!({
        "language": language(),
        "profileLabels": labels,
        "profileIcons": icons,
        "summary":summary,
        "title": title,
        "selected": active,
        "profiles": profs,
        "customProfiles": custom,
        "blocked":blocked,
        "temporary": st.temporary_fans,
        "pending": st.pending,
        "seconds": left_secs,
        "unlimited": st.temporary_fans && st.fan_duration == 0,
        "fanDuration": if st.temporary_fans { st.fan_duration } else { 0 },
        "fanSequence": st.fan_sequence,
        "recovery": st.recovery,
        "working": st.working,
        "message": st.panel_message.as_ref().filter(|(t,_)|t.elapsed()<Duration::from_secs(5)).map(|(_,text)|text.as_str()).unwrap_or(""),
        "cpu": cpu_fan,
        "gpu": gpu_fan,
        "cpuText":cpu_text,
        "gpuText":gpu_text,
    })
}

fn notify(
    app: &impl IsA<gio::Application>,
    sh: &Shell,
    cfg: &Map<String, Value>,
    text: &str,
    automatic: bool,
    alerting: bool,
) {
    Tray::notify(
        app,
        &TrayNotification {
            text,
            enabled: cfg.get("notifications") != Some(&Value::Bool(false)),
            automatic,
            alerting,
            window_visible: sh.win.is_visible(),
            closing: false,
        },
        |text| sh.toast(text),
        None,
    );
}

fn recording_icon(sh: &Shell, running: bool) {
    let (icon, tip) = if running {
        sh.rec_btn.add_css_class("error");
        (
            "media-playback-stop-symbolic",
            tr("停止记录 CSV", "Stop recording"),
        )
    } else {
        sh.rec_btn.remove_css_class("error");
        (
            "media-record-symbolic",
            tr("开始记录 CSV", "Record sensor readings"),
        )
    };
    sh.rec_btn.set_icon_name(icon);
    sh.rec_btn.set_tooltip_text(Some(tip));
}

fn record(state: &Rc<RefCell<AppState>>, sh: &Shell) {
    let current = state.borrow_mut().recorder.take();
    if let Some(rec) = current {
        state.borrow_mut().recording_completion = Some((rec.finish(), false));
        recording_icon(sh, false);
        sh.toast(tr("正在保存记录…", "Saving recording…"));
        return;
    }
    if state.borrow().recording_completion.is_some() {
        sh.toast(tr("正在保存记录…", "Saving recording…"));
        return;
    }
    sh.win.present();
    if state.borrow().latest_sample.is_empty() {
        sh.toast(tr("请等待首次采样。", "Waiting for the first reading."));
        return;
    }
    let name = glib::DateTime::now_local()
        .and_then(|t| t.format("CorePilot-%Y%m%d-%H%M%S.csv"))
        .unwrap_or_else(|_| "CorePilot.csv".into());
    let dialog = gtk::FileDialog::builder()
        .title(tr("将监测数据保存为 CSV", "Save readings as a CSV file"))
        .initial_name(name)
        .build();
    let st = state.clone();
    let shell = sh.clone();
    dialog.save(Some(&sh.win), gio::Cancellable::NONE, move |res| {
        let Ok(file) = res else {
            return;
        };
        let Some(path) = file.path() else {
            shell.toast(tr("请选择本地文件。", "Choose a local file."));
            return;
        };
        let mut st = st.borrow_mut();
        if st.recorder.is_some() || st.recording_completion.is_some() {
            return;
        }
        let first = &st.latest_sample;
        let devices = Some(&st.latest_devices);
        match Recorder::new(&path, first, devices) {
            Ok(mut rec) => {
                if let Err(error) = rec.write(first, devices) {
                    st.recording_completion = Some((rec.finish(), true));
                    shell.toast(&error);
                    return;
                }
                st.recorder = Some(rec);
                recording_icon(&shell, true);
                shell.toast(tr("正在记录传感器数据。", "Recording sensor readings."));
            }
            Err(err) => shell.toast(&err),
        }
    });
}

fn game(state: &Rc<RefCell<AppState>>, sh: &Shell) {
    let mut st = state.borrow_mut();
    let Some(current) = st
        .settings
        .get("dell_profile")
        .cloned()
        .filter(Value::is_string)
    else {
        sh.toast(tr(
            "此设备未提供 G 模式。",
            "G mode is unavailable on this device.",
        ));
        return;
    };
    if !available(&st) {
        sh.toast(tr("请检查电源管理状态和仅监测设置，并等待当前操作结束。","Check power management and Monitor only, then wait for the current operation to finish."));
        return;
    }
    let enable = current != "performance";
    let mut desired = Map::new();
    if enable {
        st.game_previous.insert("dell_profile".into(), current);
    }
    desired.insert(
        "dell_profile".into(),
        if enable {
            json!("performance")
        } else {
            st.game_previous
                .get("dell_profile")
                .cloned()
                .unwrap_or_else(|| json!("balanced"))
        },
    );
    for &key in corepilot_protocol::FAN_BOOSTS {
        if let Some(now) = st.settings.get(key).cloned() {
            if enable {
                st.game_previous.insert(key.into(), now);
            }
            desired.insert(
                key.into(),
                if enable {
                    json!(100)
                } else {
                    st.game_previous.get(key).cloned().unwrap_or(json!(0))
                },
            );
        }
    }
    let patch = mode_patch(&st.settings, &desired, &desired);
    let exp = expected(&st.settings, &patch);
    drop(st);
    let state = state.clone();
    let title = if enable {
        tr("开启 G 模式", "Enable G mode")
    } else {
        tr("关闭 G 模式", "Disable G mode")
    };
    let mut lines = patch
        .iter()
        .map(|(k, v)| {
            format!(
                "{}　{} → {}",
                field_name_zh(k),
                exp.get(k).unwrap_or(&Value::Null),
                v
            )
        })
        .collect::<Vec<_>>();
    lines.push(
        tr(
            "\n应用后需在 25 秒内确认，否则会自动恢复。",
            "\nConfirm within 25 seconds to keep the changes.",
        )
        .into(),
    );
    sh.confirm(
        title,
        &lines.join("\n"),
        tr("临时应用", "Try changes"),
        move || {
            let mut st = state.borrow_mut();
            if available(&st) {
                st.working = st
                    .bridge
                    .send_json(json!({"op":"apply","name":"","patch":patch,"expected":exp}));
            }
        },
    );
}

fn remember(st: &AppState, name: &str) {
    let mut cfg = st.config.borrow_mut();
    if cfg
        .get("profiles")
        .and_then(|p| p.get(name))
        .and_then(Value::as_object)
        .is_some_and(|profile| profile_matches(&st.settings, profile))
    {
        cfg.insert("selected_profile".into(), json!(name));
        cfg.insert("selected_context".into(), json!(snapshot(&st.settings)));
        let _ = save_config(&default_settings_path(), &cfg);
    }
}

fn matches_context(
    current: &Map<String, Value>,
    profile: &Map<String, Value>,
    reference: &Map<String, Value>,
) -> bool {
    let desired = corepilot_protocol::coupled(current, profile);
    let mut live = snapshot(current);
    let mut remaining = reference.clone();
    for key in desired
        .keys()
        .map(String::as_str)
        .chain(["gpu_dynamic_boost"])
    {
        if key == "offsets" {
            continue;
        }
        live.remove(key);
        remaining.remove(key);
        if matches!(key, "epp" | "epp_value") {
            for v in ["epp", "epp_value"] {
                live.remove(v);
                remaining.remove(v);
            }
        }
    }
    if let Some(domains) = desired.get("offsets").and_then(Value::as_object) {
        for fields in [&mut live, &mut remaining] {
            if let Some(values) = fields.get_mut("offsets").and_then(Value::as_object_mut) {
                values.retain(|k, _| !domains.contains_key(k));
                if values.is_empty() {
                    fields.remove("offsets");
                }
            }
        }
    }
    live.len() == remaining.len()
        && live.keys().all(|k| remaining.contains_key(k))
        && corepilot_protocol::diff(&live, &remaining).is_ok_and(|v| v.is_empty())
        && corepilot_protocol::diff(&remaining, &live).is_ok_and(|v| v.is_empty())
}

#[cfg(test)]
mod profile_tests {
    use super::*;

    fn object(v: Value) -> Map<String, Value> {
        v.as_object().unwrap().clone()
    }

    #[test]
    fn review_lists_only_changed_turbo_ratios() {
        let old = json!([46, 46, 45, 45, 45, 44, 43, 42]);
        let target = json!([46, 46, 45, 45, 45, 44, 44, 44]);
        let summary = ratio_summary(&old, &target).unwrap();
        assert_eq!(summary.lines().count(), 3);
        assert!(summary.contains("43× → 44×"));
        assert!(summary.contains("42× → 44×"));
        assert!(ratio_summary(&old, &old).is_none());
    }

    #[test]
    fn confirmed_profile_survives_hardware_time_window_rounding() {
        let profiles = object(json!({"游戏模式":{"tau2":90.0}, "日常均衡":{"tau2":32.0}}));
        let settings = object(json!({"tau2":96.0}));
        let config = object(json!({"selected_profile":"日常均衡"}));
        for program_active in [false, true] {
            let service =
                object(json!({"active":"游戏模式","program_active":program_active,"issue":""}));
            assert_eq!(
                selected_profile(&profiles, &settings, &service, &config),
                "游戏模式"
            );
        }
        for service in [
            json!({"active":"已删除的方案"}),
            json!({"active":"游戏模式","issue":"Unavailable"}),
            json!({"active":""}),
        ] {
            assert_eq!(
                selected_profile(&profiles, &settings, &object(service), &config),
                ""
            );
        }
    }

    #[test]
    fn program_profile_is_verified_against_the_current_settings() {
        let saved = object(json!({
            "性能优先":{"lact_profile":"auto","gpu_dynamic_boost":false},
            "游戏模式":{"lact_profile":"name:CorePilot 游戏","gpu_dynamic_boost":true}
        }));
        let cfg = object(json!({"selected_profile":"性能优先"}));
        let mut service = object(json!({"active":"游戏模式","program_active":true,"issue":""}));
        let mut current =
            object(json!({"lact_profile":"name:CorePilot 游戏","gpu_dynamic_boost":false}));
        assert_eq!(selected_profile(&saved, &current, &service, &cfg), "");
        assert!(needs_profile_check(&service, &saved, "", &current));
        current.insert("gpu_dynamic_boost".into(), json!(true));
        assert_eq!(
            selected_profile(&saved, &current, &service, &cfg),
            "游戏模式"
        );
        assert!(!needs_profile_check(&service, &saved, "游戏模式", &current));
        service.insert("issue".into(), json!("Unverified settings"));
        assert!(!needs_profile_check(&service, &saved, "", &current));
        service.insert("issue".into(), json!(""));
        service.insert("active".into(), json!("已删除的方案"));
        assert!(!needs_profile_check(&service, &saved, "", &current));
    }

    #[test]
    fn program_keyboard_timeout_and_desktop_idle_policy_are_independent() {
        let service = object(json!({"active":"游戏模式","program_active":true,"issue":""}));
        let saved =
            object(json!({"游戏模式":{"turbo":true,"dell_timeout":60},"办公":{"turbo":false}}));
        let cfg = object(json!({"sleep_inhibit_profiles":["游戏模式"],"selected_profile":"办公"}));
        for (data, title, refresh) in [
            (json!({"turbo":true}), "游戏模式", true),
            (json!({"turbo":true,"dell_timeout":60}), "游戏模式", false),
            (json!({"turbo":true,"dell_timeout":300}), "", true),
            (json!({"turbo":false}), "", true),
        ] {
            let current = object(data);
            let selected = selected_profile(&saved, &current, &service, &cfg);
            assert_eq!(selected, title);
            assert_eq!(
                needs_profile_check(&service, &saved, selected, &current),
                refresh
            );
            let requested = idle_profile(&service, &saved, selected);
            assert!(inhibit_sleep(requested, &cfg, true));
            assert!(!inhibit_sleep(requested, &cfg, false));
            assert!(!inhibit_sleep(requested, &Map::new(), true));
        }
        let returned = object(json!({"active":"办公","program_active":false}));
        assert!(!inhibit_sleep(
            idle_profile(&returned, &saved, "办公"),
            &cfg,
            true
        ));
        assert_eq!(idle_profile(&service, &Map::new(), ""), "");
        let manual = object(json!({"active":"游戏模式","program_active":false}));
        let missing = object(json!({"turbo":true}));
        assert_eq!(selected_profile(&saved, &missing, &manual, &cfg), "");
        assert!(mode_diff(&missing, saved["游戏模式"].as_object().unwrap()).is_err());
    }

    #[test]
    fn only_identifiable_profiles_control_sleep() {
        let profiles = object(json!({"游戏模式":{"tau2":90.0}, "工作室":{"tau2":96.0}}));
        let settings = object(json!({"tau2":96.0}));
        let mut config = object(json!({"profile_reference":{"tau2":32.0}}));
        assert_eq!(
            selected_profile(&profiles, &settings, &Map::new(), &config),
            ""
        );
        config.insert("selected_profile".into(), json!("工作室"));
        assert_eq!(
            selected_profile(&profiles, &settings, &Map::new(), &config),
            "工作室"
        );
        let service = object(json!({"active":"游戏模式", "program_active":true}));
        assert_eq!(
            selected_profile(&profiles, &settings, &service, &config),
            "游戏模式"
        );
        let changed = object(json!({"tau2":80.0}));
        assert_eq!(selected_profile(&profiles, &changed, &service, &config), "");
    }

    #[test]
    fn idle_inhibition_only_applies_to_the_requested_profile() {
        let config = object(json!({
            "sleep_inhibit_profiles":["游戏模式", "渲染"]
        }));
        assert!(inhibit_sleep("游戏模式", &config, true));
        assert!(inhibit_sleep("渲染", &config, true));
        assert!(!inhibit_sleep("游戏模式", &Map::new(), true));
        assert!(!inhibit_sleep("性能优先", &config, true));
        assert!(!inhibit_sleep("游戏模式", &config, false));
        assert!(!inhibit_sleep("", &config, true));
    }
}
