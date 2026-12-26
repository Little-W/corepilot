// SPDX-License-Identifier: GPL-3.0-only
//! CorePilot pure-Rust GTK4 + Libadwaita desktop application entrypoint.

mod about;
mod bench_page;
mod bios_regs_page;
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
mod scroll;
mod shell;
mod style;
mod tray;

use bench_page::BenchPage;
use bios_regs_page::BiosRegsPage;
use controls_page::ControlsPages;
use corepilot_client::bridge::{Bridge, BridgeEvent};
use corepilot_client::config::{
    compile_policy, default_profiles, default_settings_path, load_config, save_config,
};
use corepilot_client::i18n::{configure as configure_i18n, language, profile_name, tr};
use corepilot_client::recorder::Recorder;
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
use std::cell::RefCell;
use std::collections::HashSet;
use std::env;
use std::rc::Rc;
use std::time::{Duration, Instant};
use tray::{Tray, TrayMenuItem};

struct AppState {
    config: Rc<RefCell<Map<String, Value>>>,
    bridge: Bridge,
    plasma: PlasmaHost,
    settings: Map<String, Value>,
    startup: Map<String, Value>,
    undo: Map<String, Value>,
    previous: Map<String, Value>,
    service: Map<String, Value>,
    power_owner: Map<String, Value>,
    latest_sample: Map<String, Value>,
    latest_devices: Map<String, Value>,
    latest_report: Map<String, Value>,
    recorder: Option<Recorder>,
    working: bool,
    pending: bool,
    temporary_fans: bool,
    fan_duration: u64,
    deadline: Option<Instant>,
    next_sample: Instant,
    next_devices: Instant,
    bios_loaded: bool,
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

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    select_runtime();
    configure_i18n();
    let initial_cmd = run_cli_args();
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
        let sh = shell_slot.clone();
        act.connect_activate(move |_, arg| {
            let cmd = arg.and_then(|v| v.get::<String>()).unwrap_or_default();
            if let Some(ref s) = *sh.borrow() {
                if let Some(page) = cmd.strip_prefix("page:") {
                    s.win.present();
                    s.go(page);
                } else if cmd != "tray" {
                    s.win.present();
                }
            }
        });
        app.add_action(&act);
    }
    {
        let act = gio::SimpleAction::new("quit", None);
        let app_c = app.clone();
        act.connect_activate(move |_, _| app_c.quit());
        app.add_action(&act);
        app.set_accels_for_action("app.quit", &["<Control>q"]);
    }

    for (name, page, accel) in [
        ("dashboard", "dashboard", "<Control>4"),
        ("panel-bench", "bench", "<Control>5"),
        ("modes", "profiles", "<Control>6"),
        ("panel-inspector", "inspector", "<Control>7"),
        ("panel-devices", "devices", "<Control>8"),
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
        if !cfg.contains_key("profiles") {
            cfg.insert("profiles".into(), Value::Object(default_profiles()));
        }
        let cfg_rc = Rc::new(RefCell::new(cfg));

        let mut plasma = PlasmaHost::new();
        if plasma.is_supported() {
            plasma.prepare();
        }

        let state = Rc::new(RefCell::new(AppState {
            config: cfg_rc.clone(),
            bridge: Bridge::new(None),
            plasma,
            settings: Map::new(),
            startup: Map::new(),
            undo: Map::new(),
            previous: Map::new(),
            service: Map::new(),
            power_owner: Map::new(),
            latest_sample: Map::new(),
            latest_devices: Map::new(),
            latest_report: Map::new(),
            recorder: None,
            working: false,
            pending: false,
            temporary_fans: false,
            fan_duration: 0,
            deadline: None,
            next_sample: Instant::now(),
            next_devices: Instant::now(),
            bios_loaded: false,
        }));
        *state_slot_c.borrow_mut() = Some(state.clone());

        // Forward references for edit-bar sync
        let controls_slot: Rc<RefCell<Option<ControlsPages>>> = Rc::new(RefCell::new(None));
        let dell_slot: Rc<RefCell<Option<DellPages>>> = Rc::new(RefCell::new(None));
        let gpu_slot: Rc<RefCell<Option<GpuPage>>> = Rc::new(RefCell::new(None));
        let modes_slot: Rc<RefCell<Option<ModesPages>>> = Rc::new(RefCell::new(None));

        let sync_now: Rc<dyn Fn()> = {
            let st_s = state.clone();
            let sh_s = shell_slot_c.clone();
            let ct_s = controls_slot.clone();
            let dl_s = dell_slot.clone();
            let gp_s = gpu_slot.clone();
            Rc::new(move || {
                if let Some(ref sh) = *sh_s.borrow() {
                    let has_edits = match (
                        ct_s.borrow().as_ref(),
                        dl_s.borrow().as_ref(),
                        gp_s.borrow().as_ref(),
                    ) {
                        (Some(c), Some(d), Some(g)) => !collect_all_changes(c, d, g).is_empty(),
                        _ => false,
                    };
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
                if let Some(ref s) = *sh_dr.borrow() {
                    s.toast(tr("已重置本次监测的峰值和限制记录。", "Peak readings and limit history cleared."));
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

        let sh_bench = shell_slot_c.clone();
        let bench_page = BenchPage::new(move |msg| {
            if let Some(ref s) = *sh_bench.borrow() {
                s.toast(msg);
            }
        });
        *bench_slot_c.borrow_mut() = Some(bench_page.clone());

        let push_policy: Rc<dyn Fn()> = {
            let st_p = state.clone();
            Rc::new(move || {
                let st = st_p.borrow();
                let cfg = st.config.borrow().clone();
                let _ = save_config(&default_settings_path(), &cfg);
                let saved = cfg
                    .get("profiles")
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_else(default_profiles);
                let policy = compile_policy(&cfg, &saved);
                st.bridge.send_json(json!({"op": "configure", "policy": policy}));
            })
        };

        let pp_pref = push_policy.clone();
        let sh_pref_nt = shell_slot_c.clone();
        let app_restart = app_ref.clone();
        let rf_pref = restart_c.clone();
        let st_pref_rst = state.clone();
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
                let _ = save_config(&default_settings_path(), &st.config.borrow());
                *rf_pref.borrow_mut() = true;
                app_restart.quit();
            },
        );
        *prefs_slot_c.borrow_mut() = Some(prefs_page.clone());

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
                        tr("确认向 AlienFX 控制器发送四区灯效设置？", "Send initial 4-zone lighting configuration to AlienFX controller?"),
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
        *dell_slot.borrow_mut() = Some(dell_pages.clone());

        let sn_gpu = sync_now.clone();
        let gpu_page = GpuPage::new(move || sn_gpu());
        *gpu_slot.borrow_mut() = Some(gpu_page.clone());

        let st_fw = state.clone();
        let sh_fw = shell_slot_c.clone();
        let sh_fw_nt = shell_slot_c.clone();
        let sh_fw_bios = shell_slot_c.clone();
        let firmware_page = FirmwarePage::new(
            win.clone(),
            move |patch| {
                let st_inner = st_fw.clone();
                if let Some(ref s) = *sh_fw.borrow() {
                    let keys: Vec<String> = patch.keys().cloned().collect();
                    s.confirm(
                        tr("写入 Dell BIOS 固件属性", "Write Dell BIOS Firmware Settings"),
                        &format!("{} {}", tr("确认修改以下固件项：", "Confirm modifying:"), keys.join(", ")),
                        tr("确认写入", "Write"),
                        move || {
                            let mut st = st_inner.borrow_mut();
                            let exp = expected(&st.settings, &patch);
                            st.working = st.bridge.send_json(json!({
                                "op": "firmware",
                                "confirmed": true,
                                "patch": patch,
                                "expected": exp,
                            }));
                        },
                    );
                }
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

        let activate_profile_fn: Rc<dyn Fn(&str)> = {
            let st_ap = state.clone();
            let sh_ap = shell_slot_c.clone();
            Rc::new(move |name| {
                let mut st = st_ap.borrow_mut();
                let desired = st
                    .config
                    .borrow()
                    .get("profiles")
                    .and_then(|p| p.get(name))
                    .and_then(Value::as_object)
                    .cloned();
                let Some(d) = desired else { return };
                match mode_diff(&st.settings, &d) {
                    Ok(changes) if !changes.is_empty() => {
                        let patch = mode_patch(&st.settings, &d, &changes);
                        let exp = expected(&st.settings, &patch);
                        st.working = st.bridge.send_json(json!({
                            "op": "activate_profile",
                            "name": name,
                            "patch": patch,
                            "expected": exp,
                        }));
                    }
                    Ok(_) => {
                        if let Some(ref s) = *sh_ap.borrow() {
                            s.toast(tr("当前参数已符合所选方案。", "This profile is already active."));
                        }
                    }
                    Err(e) => {
                        if let Some(ref s) = *sh_ap.borrow() {
                            s.toast(&e);
                        }
                    }
                }
            })
        };

        let ap_modes = activate_profile_fn.clone();
        let pp_modes = push_policy.clone();
        let sh_modes_nt = shell_slot_c.clone();
        let st_cap = state.clone();
        let win_cap = win.clone();
        let modes_cap_slot = modes_slot.clone();
        let modes_pages = ModesPages::new(
            cfg_rc.clone(),
            move |name| ap_modes(name),
            move || pp_modes(),
            move |msg| {
                if let Some(ref s) = *sh_modes_nt.borrow() {
                    s.toast(msg);
                }
            },
            move || {
                let cur = st_cap.borrow().settings.clone();
                if let Some(ref mp) = *modes_cap_slot.borrow() {
                    mp.capture_dialog(&win_cap, &cur);
                }
            },
        );
        *modes_slot.borrow_mut() = Some(modes_pages.clone());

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

        let shell_cb = ShellCallbacks {
            on_reconnect: Rc::new(move || {
                let st = st_reconn.borrow();
                st.bridge.send_op("take_power");
                st.bridge.send_op("read");
            }),
            on_record: Rc::new(move || {
                let mut st = st_rec.borrow_mut();
                if st.recorder.is_some() {
                    st.recorder = None;
                    if let Some(ref s) = *sh_rec.borrow() {
                        s.rec_btn.remove_css_class("destructive-action");
                        s.toast(tr("已停止记录 CSV。", "CSV recording stopped."));
                    }
                } else {
                    let ts = unsafe { libc::time(std::ptr::null_mut()) };
                    let path = env::var("HOME")
                        .map(|h| std::path::PathBuf::from(h).join(format!("corepilot-{ts}.csv")))
                        .unwrap_or_else(|_| std::path::PathBuf::from(format!("/tmp/corepilot-{ts}.csv")));
                    let sample = st.latest_sample.clone();
                    let devs = st.latest_devices.clone();
                    match Recorder::new(&path, &sample, Some(&devs)) {
                        Ok(rec) => {
                            st.recorder = Some(rec);
                            if let Some(ref s) = *sh_rec.borrow() {
                                s.rec_btn.add_css_class("destructive-action");
                                s.toast(&format!("{} {}", tr("开始记录到", "Recording to"), path.display()));
                            }
                        }
                        Err(e) => {
                            if let Some(ref s) = *sh_rec.borrow() {
                                s.toast(&e);
                            }
                        }
                    }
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
                    s.toast(tr("当前已是上一次的参数。", "Already at previous settings."));
                }
            }),
            on_save_draft: Rc::new(move || {
                let mut merged = st_draft.borrow().settings.clone();
                for (k, v) in collect_all_changes(&ct_draft, &dl_draft, &gp_draft) {
                    merged.insert(k, v);
                }
                mp_draft.capture_dialog(&win_draft, &merged);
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
                            let old = exp.get(k).map(|x| x.to_string()).unwrap_or_else(|| "—".into());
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
            on_capture_profile: Rc::new(|| {}),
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

        // System tray icons
        let sh_tray_act = sh.clone();
        let main_tray = Tray::new(app_ref.dbus_connection(), false, move |_, _| {
            if sh_tray_act.win.is_visible() {
                sh_tray_act.win.set_visible(false);
            } else {
                sh_tray_act.win.present();
            }
        });
        let sh_t1 = sh.clone();
        let app_t_q = app_ref.clone();
        main_tray.set_menu(vec![
            TrayMenuItem {
                id: 1,
                label: tr("打开 CorePilot", "Open CorePilot").into(),
                separator: false,
                enabled: true,
                action: Some(Rc::new(move || sh_t1.win.present())),
            },
            TrayMenuItem { id: 2, label: String::new(), separator: true, enabled: true, action: None },
            TrayMenuItem {
                id: 3,
                label: tr("退出", "Quit").into(),
                separator: false,
                enabled: true,
                action: Some(Rc::new(move || app_t_q.quit())),
            },
        ]);

        let st_pt = state.clone();
        let sh_pt = sh.clone();
        let power_tray = if cfg_rc.borrow().get("power_tray").and_then(Value::as_bool).unwrap_or(true) {
            Some(Tray::new(None, true, move |x, y| {
                let mut st = st_pt.borrow_mut();
                if st.plasma.is_supported() {
                    let p_state = build_plasma_state(&st);
                    st.plasma.toggle(x, y, p_state);
                } else {
                    sh_pt.win.present();
                    sh_pt.go("profiles");
                }
            }))
        } else {
            None
        };
        *tray_slot_c.borrow_mut() = Some((main_tray.clone(), power_tray.clone()));

        if init_cmd == "tray"
            || (init_cmd.is_empty() && cfg_rc.borrow().get("start_hidden").and_then(Value::as_bool).unwrap_or(false))
        {
            win.set_visible(false);
        } else if let Some(page) = init_cmd.strip_prefix("page:") {
            sh.go(page);
        }

        // Window close -> minimize to tray if configured
        {
            let cfg_cl = cfg_rc.clone();
            let tr_cl = main_tray.clone();
            let app_cl = app_ref.clone();
            win.connect_close_request(move |w| {
                let to_tray = cfg_cl.borrow().get("tray").and_then(Value::as_bool).unwrap_or(false);
                if to_tray && tr_cl.available() {
                    w.set_visible(false);
                    return glib::Propagation::Stop;
                }
                app_cl.quit();
                glib::Propagation::Stop
            });
        }

        *shell_slot_c.borrow_mut() = Some(sh.clone());

        // Main 125ms UI tick loop
        let st_tick = state.clone();
        let sh_tick = sh.clone();
        let dash_t = dashboard_page.clone();
        let insp_t = inspector_page.clone();
        let dev_t = devices_page.clone();
        let bios_t = bios_page.clone();
        let bench_t = bench_page.clone();
        let pref_t = prefs_page.clone();
        let ctrl_t = controls_pages.clone();
        let dell_t = dell_pages.clone();
        let gpu_t = gpu_page.clone();
        let fw_t = firmware_page.clone();
        let modes_t = modes_pages.clone();
        let tray_t = main_tray.clone();

        glib::timeout_add_local(Duration::from_millis(125), move || {
            let events = st_tick.borrow().bridge.drain_events();
            for ev in events {
                match ev {
                    BridgeEvent::Disconnected(reason) => {
                        bios_t.update_settings(&Map::new());
                        let mut st = st_tick.borrow_mut();
                        st.power_owner.clear();
                        st.working = false;
                        st.pending = false;
                        sh_tick.owner_lbl.set_text(&reason);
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
                        let op = msg.get("op").and_then(Value::as_str).unwrap_or("").to_string();
                        if let Some(svc) = msg.get("service").and_then(Value::as_object) {
                            st_tick.borrow_mut().service = svc.clone();
                        }
                        if let Some(po) = msg
                            .get("power_owner")
                            .or_else(|| msg.get("service").and_then(|s| s.get("power_owner")))
                            .and_then(Value::as_object)
                        {
                            st_tick.borrow_mut().power_owner = po.clone();
                        }
                        match op.as_str() {
                            "hello" => {
                                let st = st_tick.borrow();
                                st.bridge.send_op("watch_profiles");
                                st.bridge.send_op("take_power");
                                st.bridge.send_op("read");
                                st.bridge.request_bios_registers();
                            }
                            "bios_registers" => {
                                if let Some(regs) = msg.get("registers").and_then(Value::as_object) {
                                    st_tick.borrow_mut().bios_loaded = true;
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
                                st_tick.borrow().bridge.send_op("read");
                            }
                            "read" | "activate_profile" | "apply" | "fan_override" | "keep" | "revert" | "timeout" | "firmware" | "initialize_rgb" => {
                                {
                                    let mut st = st_tick.borrow_mut();
                                    st.working = false;
                                    if let Some(s_obj) = msg.get("settings").and_then(Value::as_object) {
                                        st.settings = s_obj.clone();
                                        if st.startup.is_empty() {
                                            st.startup = snapshot(s_obj);
                                        }
                                    }
                                    if let Some(err) = msg.get("error").and_then(Value::as_str) {
                                        if msg.get("pending").and_then(Value::as_bool) != Some(true) {
                                            st.pending = false;
                                            st.temporary_fans = false;
                                            st.deadline = None;
                                        }
                                        sh_tick.toast(err);
                                    } else if matches!(op.as_str(), "apply" | "fan_override") {
                                        st.pending = true;
                                        st.temporary_fans = op == "fan_override";
                                        if let Some(prev) = msg.get("previous").and_then(Value::as_object) {
                                            st.previous = prev.clone();
                                        }
                                        let secs = msg.get("seconds").and_then(Value::as_f64).unwrap_or(25.0);
                                        st.fan_duration = secs.round() as u64;
                                        st.deadline = (secs > 0.0).then(|| Instant::now() + Duration::from_secs_f64(secs));
                                    } else if msg.get("kept").and_then(Value::as_bool) == Some(true) {
                                        st.pending = false;
                                        st.temporary_fans = false;
                                        st.deadline = None;
                                        if let Some(prev) = msg.get("previous").and_then(Value::as_object) {
                                            st.undo = prev.clone();
                                        } else {
                                            st.undo = st.previous.clone();
                                        }
                                        if op != "activate_profile" {
                                            sh_tick.toast(tr("已保留设置。", "Settings kept."));
                                        }
                                    } else if matches!(op.as_str(), "timeout" | "revert")
                                        || msg.get("restored").and_then(Value::as_bool) == Some(true)
                                    {
                                        st.pending = false;
                                        st.temporary_fans = false;
                                        st.deadline = None;
                                        sh_tick.toast(tr("已恢复调整前的参数。", "Previous settings restored."));
                                    } else if op == "firmware" {
                                        sh_tick.toast(tr("已更新固件设置。", "Firmware settings updated."));
                                    } else if op == "initialize_rgb" {
                                        sh_tick.toast(tr("已初始化键盘灯效。", "Keyboard lighting initialized."));
                                    }
                                }
                                if let Some(s_obj) = msg.get("settings").and_then(Value::as_object) {
                                    bios_t.update_settings(s_obj);
                                    ctrl_t.load(s_obj);
                                    dell_t.load(s_obj);
                                    gpu_t.load(s_obj);
                                    fw_t.load(s_obj);
                                }
                                let active = st_tick
                                    .borrow()
                                    .service
                                    .get("active")
                                    .and_then(Value::as_str)
                                    .unwrap_or("")
                                    .to_string();
                                modes_t.refresh(&active);
                                let has_edits = !collect_all_changes(&ctrl_t, &dell_t, &gpu_t).is_empty();
                                sync_shell_status(&st_tick, &sh_tick, has_edits);
                            }
                            "sample" | "" => {
                                if let Some(s_obj) = msg.get("sample").and_then(Value::as_object) {
                                    let devs = {
                                        let mut st = st_tick.borrow_mut();
                                        st.latest_sample = s_obj.clone();
                                        let d = st.latest_devices.clone();
                                        if let Some(ref mut rec) = st.recorder {
                                            let _ = rec.write(s_obj, Some(&d));
                                        }
                                        d
                                    };
                                    if !*pref_t.paused.borrow() {
                                        {
                                            let st = st_tick.borrow();
                                            dash_t.feed(s_obj, &devs, &st.settings, st.latest_report.get("usage"));
                                        }
                                        if sh_tick.current() == "inspector" {
                                            insp_t.feed(s_obj, &devs);
                                        }
                                    }
                                    let temp = s_obj.get("temp").and_then(Value::as_f64);
                                    let watts = s_obj.get("watts").and_then(Value::as_f64);
                                    let tip = format!(
                                        "CPU {} °C · {} W",
                                        temp.map(|t| format!("{t:.0}")).unwrap_or_else(|| "—".into()),
                                        watts.map(|w| format!("{w:.1}")).unwrap_or_else(|| "—".into())
                                    );
                                    let icon_mode = st_tick
                                        .borrow()
                                        .config
                                        .borrow()
                                        .get("icon")
                                        .and_then(Value::as_str)
                                        .unwrap_or("app")
                                        .to_string();
                                    let badge = match icon_mode.as_str() {
                                        "temp" => temp.map(|v| v.round() as i32),
                                        "load" => s_obj.get("load").and_then(Value::as_f64).map(|v| v.round() as i32),
                                        "watts" => watts.map(|v| v.round() as i32),
                                        _ => None,
                                    };
                                    tray_t.update(&tip, badge, temp.is_some_and(|t| t >= 90.0));
                                }
                                let has_edits = !collect_all_changes(&ctrl_t, &dell_t, &gpu_t).is_empty();
                                sync_shell_status(&st_tick, &sh_tick, has_edits);
                            }
                            "take_power" => {
                                if let Some(err) = msg.get("error").and_then(Value::as_str) {
                                    sh_tick.toast(err);
                                }
                                let has_edits = !collect_all_changes(&ctrl_t, &dell_t, &gpu_t).is_empty();
                                sync_shell_status(&st_tick, &sh_tick, has_edits);
                            }
                            _ => {}
                        }
                    }
                }
            }

            // Periodic sampling & Plasma panel sync
            let now = Instant::now();
            {
                let mut st = st_tick.borrow_mut();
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
                let cmds = st.plasma.drain_commands();
                for cmd in cmds {
                    match cmd.op.as_str() {
                        "close" => st.plasma.hide(),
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
                        "profile" => {
                            let desired = st
                                .config
                                .borrow()
                                .get("profiles")
                                .and_then(|p| p.get(&cmd.value))
                                .and_then(Value::as_object)
                                .cloned();
                            if let Some(d) = desired
                                && let Ok(changes) = mode_diff(&st.settings, &d)
                                && !changes.is_empty()
                            {
                                let patch = mode_patch(&st.settings, &d, &changes);
                                let exp = expected(&st.settings, &patch);
                                st.working = st.bridge.send_json(json!({
                                    "op": "activate_profile",
                                    "name": cmd.value,
                                    "patch": patch,
                                    "expected": exp,
                                }));
                            }
                        }
                        "fans" => {
                            if let Ok(raw) = serde_json::from_str::<Map<String, Value>>(&cmd.value) {
                                let secs = raw.get("seconds").and_then(Value::as_u64).unwrap_or(300);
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
                if st.plasma.is_visible() {
                    let p_state = build_plasma_state(&st);
                    st.plasma.push_state(p_state);
                }
            }

            bench_t.poll();
            glib::ControlFlow::Continue
        });
        }),
    );

    // Clean shutdown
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
            st.bridge.close();
            let _ = save_config(&default_settings_path(), &st.config.borrow());
        }
    });

    let _status = app.run_with_args::<&str>(&["corepilot"]);

    if *restart_flag.borrow()
        && let Ok(exe) = env::current_exe()
    {
        unsafe { env::remove_var("COREPILOT_LANGUAGE") };
        use std::os::unix::process::CommandExt;
        let _ = std::process::Command::new(exe).args(["--page", "preferences"]).exec();
    }
}

fn sync_shell_status(state: &Rc<RefCell<AppState>>, shell: &Shell, has_edits: bool) {
    let st = state.borrow();
    let active = st.power_owner.get("active").and_then(Value::as_bool).unwrap_or(false);
    let monitor_only = st.config.borrow().get("monitor").and_then(Value::as_bool).unwrap_or(false);
    let ready = st.bridge.is_ready();
    let available = active && ready && !monitor_only && !st.working && !st.pending;

    let msg = st
        .power_owner
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or(tr("正在连接服务", "Connecting…"));
    shell.owner_lbl.set_text(msg);
    shell.retry_btn.set_visible(!active && ready);
    shell.power_icon.set_icon_name(Some(if active {
        "power-profile-performance-symbolic"
    } else {
        "power-profile-balanced-symbolic"
    }));

    let cur_prof = st.service.get("active").and_then(Value::as_str).unwrap_or("");
    let saved = st
        .config
        .borrow()
        .get("profiles")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_else(default_profiles);
    let saved_names: HashSet<String> = saved.keys().cloned().collect();
    let title = if cur_prof.is_empty() {
        tr("自定义", "Custom").to_string()
    } else {
        profile_name(cur_prof, &saved_names)
    };
    shell.mode_lbl.set_text(&title);

    // Transaction bar visibility & buttons
    let cur_page = shell.current();
    let is_editable_page = matches!(
        cur_page.as_str(),
        "frequency" | "power" | "voltage" | "cooling" | "dell" | "gpu"
    );
    shell.bar.set_reveal_child(st.pending || has_edits || is_editable_page);

    if st.pending {
        let left = st
            .deadline
            .map(|d| d.saturating_duration_since(Instant::now()).as_secs())
            .unwrap_or(0);
        let txt = if st.temporary_fans {
            if st.fan_duration == 0 {
                tr("风扇临时调节不限时，点击恢复原值", "Fan override active (unlimited)").to_string()
            } else {
                format!("{} {}:{:02}", tr("风扇临时调节剩余", "Fan override:"), left / 60, left % 60)
            }
        } else {
            format!("{} {left} s", tr("设置试用中，剩余确认时间", "Confirm within"))
        };
        shell.status_lbl.set_text(&txt);
    } else if has_edits {
        shell.status_lbl.set_text(tr("有尚未应用的修改", "Unsaved edits ready to apply"));
    } else {
        shell.status_lbl.set_text(msg);
    }

    shell.apply_btn.set_visible(!st.pending);
    shell.apply_btn.set_sensitive(available && has_edits);
    shell.store_btn.set_visible(!st.pending);
    shell.store_btn.set_sensitive(available && has_edits);
    shell.reload_btn.set_visible(!st.pending);
    shell.reload_btn.set_sensitive(ready && !st.working);
    shell.undo_btn.set_visible(!st.pending);
    shell.undo_btn.set_sensitive(available && !st.undo.is_empty());
    shell.revert_btn.set_visible(st.pending);
    shell.revert_btn.set_sensitive(!st.working);
    shell.keep_btn.set_visible(st.pending && !st.temporary_fans);
    shell.keep_btn.set_sensitive(!st.working);

    let st_sel = state.clone();
    let sh_sel = shell.clone();
    let sh_mgr = shell.clone();
    let st_rst = state.clone();
    shell.update_profiles(
        &saved,
        cur_prof,
        available,
        Rc::new(move |name| {
            let mut st_r = st_sel.borrow_mut();
            let desired = st_r
                .config
                .borrow()
                .get("profiles")
                .and_then(|p| p.get(name))
                .and_then(Value::as_object)
                .cloned();
            if let Some(d) = desired
                && let Ok(changes) = mode_diff(&st_r.settings, &d)
                && !changes.is_empty()
            {
                let patch = mode_patch(&st_r.settings, &d, &changes);
                let exp = expected(&st_r.settings, &patch);
                st_r.working = st_r.bridge.send_json(json!({
                    "op": "activate_profile",
                    "name": name,
                    "patch": patch,
                    "expected": exp,
                }));
            } else {
                sh_sel.toast(tr("当前参数已符合所选方案。", "This profile is already active."));
            }
        }),
        Rc::new(move || sh_mgr.go("profiles")),
        Rc::new(move || {
            let mut st_r = st_rst.borrow_mut();
            if !st_r.startup.is_empty()
                && let Ok(changes) = mode_diff(&st_r.settings, &st_r.startup)
                && !changes.is_empty()
            {
                let patch = mode_patch(&st_r.settings, &st_r.startup, &changes);
                let exp = expected(&st_r.settings, &patch);
                st_r.working = st_r.bridge.send_json(json!({
                    "op": "apply",
                    "name": "",
                    "patch": patch,
                    "expected": exp,
                }));
            }
        }),
    );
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
    let mut labels = Map::new();
    for d in defaults {
        labels.insert(d.into(), Value::String(profile_name(d, &saved_names)));
    }
    let profs: Vec<&str> = defaults.iter().copied().filter(|d| saved.contains_key(*d)).collect();
    let custom: Vec<String> = saved
        .keys()
        .filter(|k| !defaults.contains(&k.as_str()))
        .cloned()
        .collect();
    let active = st.service.get("active").and_then(Value::as_str).unwrap_or("");
    let title = if active.is_empty() {
        tr("自定义", "Custom").to_string()
    } else {
        profile_name(active, &saved_names)
    };
    let cpu_fan = st.settings.get("dell_fan_cpu").and_then(Value::as_i64).unwrap_or(-1);
    let gpu_fan = st.settings.get("dell_fan_gpu").and_then(Value::as_i64).unwrap_or(-1);
    let cpu_temp = st.latest_sample.get("temp").and_then(Value::as_f64);
    let cpu_rpm = st.settings.get("dell_fan_cpu_rpm").and_then(Value::as_i64);
    let gpu_rpm = st.settings.get("dell_fan_gpu_rpm").and_then(Value::as_i64);
    let left_secs = st
        .deadline
        .map(|d| d.saturating_duration_since(Instant::now()).as_secs())
        .unwrap_or(0);
    json!({
        "language": language(),
        "profileLabels": labels,
        "summary": "",
        "title": title,
        "selected": active,
        "profiles": profs,
        "customProfiles": custom,
        "blocked": if st.power_owner.get("active").and_then(Value::as_bool).unwrap_or(false) { "" } else { tr("请先在主窗口接管电源管理。", "Enable power management first.") },
        "temporary": st.temporary_fans,
        "pending": st.pending,
        "seconds": left_secs,
        "unlimited": st.temporary_fans && st.fan_duration == 0,
        "fanDuration": if st.temporary_fans { st.fan_duration } else { 0 },
        "fanSequence": 0,
        "recovery": false,
        "working": st.working,
        "message": "",
        "cpu": cpu_fan,
        "gpu": gpu_fan,
        "cpuText": format!("{} °C  ·  {} RPM", cpu_temp.map(|v| format!("{v:.0}")).unwrap_or_else(|| "—".into()), cpu_rpm.map(|v| v.to_string()).unwrap_or_else(|| "—".into())),
        "gpuText": format!("— °C  ·  {} RPM", gpu_rpm.map(|v| v.to_string()).unwrap_or_else(|| "—".into())),
    })
}
