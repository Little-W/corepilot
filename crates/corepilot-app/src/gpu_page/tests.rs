// SPDX-License-Identifier: GPL-3.0-only
use super::*;

fn sample() -> Value {
    json!({
        "id":"A-0000:01:00.0",
        "devices":[{"id":"A-0000:01:00.0","name":"GPU"}],
        "info":{"flags":["ConfigurableFanControl","AutoFanThreshold"]},
        "stats":{
            "fan":{"speed_current":2500,"pwm_current":128},
            "temps":{"GPU":{"current":55.0}},
            "power":{"cap_current":85.0,"cap_default":85.0,"cap_min":30.0,"cap_max":120.0}
        },
        "profiles":{"current_profile":"Work","auto_switch":false,"profiles":{"Work":null}},
        "config":{"fan_control_enabled":false,"nvidia_gpu_vf_curve":{"4":{"voltage":650,"clockspeed_offset":7}}},
        "clocks":{"table":{"type":"nvidia","value":{
            "gpu_offsets":{"0":{"min":-100,"max":200,"current":0}},
            "gpu_vf_curve":[
                {"index":0,"voltage":600,"base_freq":960,"freq":960},
                {"index":4,"voltage":650,"base_freq":1020,"freq":1020,"freq_offset":7},
                {"index":8,"voltage":700,"base_freq":1200,"freq":1200}
            ]
        }}}
    })
}

#[test]
fn shared_readings_follow_selected_lact_pci() {
    let gpus = [
        json!({"pci":"0000:01:00.0","shared_memory":false,"mhz":1700}),
        json!({"pci":"0001:00:02.0","shared_memory":"true","mhz":1200}),
        json!({"pci":"0000:00:02.0","shared_memory":true,"mhz":0,"memory_used":28.5}),
    ];
    let integrated = json!("8086:9a60-1028:0a65-0000:00:02.0");
    let discrete = json!("10de:2520-1028:0a65-0000:01:00.0");
    let other_domain = json!("8086:9a60-1028:0a65-0001:00:02.0");
    let unlisted = json!("8086:9a60-1028:0a65-0000:00:03.0");

    let readings = shared_gpu_readings(&gpus, &integrated).unwrap();
    assert_eq!(readings.display(), ["0 MHz", "—", "28.5 MiB"]);
    assert!(shared_gpu_readings(&gpus, &discrete).is_none());
    assert!(shared_gpu_readings(&gpus, &other_domain).is_none());
    assert!(shared_gpu_readings(&gpus, &unlisted).is_none());
    assert_eq!(shared_gpu_readings(&gpus, &integrated), Some(readings));
}

#[test]
#[ignore = "requires a GTK display"]
fn gpu_tabs_profiles_and_monitor_only_mode() {
    gtk::test_synced(|| {
        adw::init().unwrap();
        let gpu = GpuPage::new(|| panic!("loading settings must preserve the draft"));
        let updates = Rc::new(RefCell::new(Map::new()));
        let changed = updates.clone();
        gpu.set_on_profiles(move |patch| changed.borrow_mut().extend(patch.clone()));
        gpu.set_monitor_only(false);
        gpu.load(
            json!({"lact_profile":"auto","lact_profiles":[],"gpu_temp_target":0})
                .as_object()
                .unwrap(),
        );
        let p = &gpu.panel;
        p.polling.set(true);
        p.build(sample(), None);
        assert_eq!(updates.borrow()["lact_profile"], "name:Work");
        assert_eq!(updates.borrow()["lact_profiles"], json!(["Work"]));
        assert_eq!(p.pci().as_deref(), Some("0000:01:00.0"));
        assert!(gpu.changes().is_empty());
        assert!(!p.pages.borrow().as_ref().unwrap().dirty());

        let win = adw::Window::builder()
            .content(&gpu.root)
            .default_width(760)
            .default_height(640)
            .build();
        win.present();
        for i in 0..4 {
            p.menu.set_active(i);
            assert_eq!(
                p.stack.visible_child_name().as_deref(),
                Some(i.to_string().as_str())
            );
        }
        p.menu.set_active(1);
        let editor = p
            .pages
            .borrow()
            .as_ref()
            .unwrap()
            .tuning
            .curve
            .clone()
            .unwrap();
        editor.present();
        editor.close();
        p.confirm("Confirm", "Apply", false, None, |_| {
            panic!("unexpected write")
        });
        gpu.set_monitor_only(true);
        assert_eq!(p.menu.active(), 0);
        assert!(!p.menu.toggle(1).unwrap().is_enabled());
        assert!(!p.menu.toggle(2).unwrap().is_enabled());
        assert!(!p.menu.toggle(3).unwrap().is_enabled());
        assert!(gpu.changes().is_empty());

        let mut discrete = sample();
        let integrated_id = "8086:9a60-1028:0a65-0000:00:02.0";
        discrete["devices"].as_array_mut().unwrap().push(json!({
            "id":integrated_id, "name":"Integrated GPU"
        }));
        discrete["stats"]["clockspeed"] = json!({"gpu_clockspeed":1750,"vram_clockspeed":6000});
        discrete["stats"]["vram"] = json!({"used":536870912,"total":4294967296_u64});
        let mut integrated = discrete.clone();
        integrated["id"] = json!(integrated_id);
        integrated["stats"]["clockspeed"] = json!({"gpu_clockspeed":0,"vram_clockspeed":0});
        integrated["stats"]["vram"] = json!({"used":0,"total":0});
        gpu.feed_devices(
            json!({"gpus":[
                {"pci":"0000:00:02.0","shared_memory":true,"requested_mhz":350,"memory_used":28.5},
                {"pci":"0000:01:00.0","mhz":1600}
            ]})
            .as_object()
            .unwrap(),
        );
        let readings = || {
            p.pages
                .borrow()
                .as_ref()
                .unwrap()
                .monitor
                .clock_memory_labels()
        };

        p.build(integrated, None);
        assert_eq!(p.gpu.selected(), 1);
        assert_eq!(
            readings(),
            [
                (tr("实际核心频率", "Actual core clock").into(), "—".into()),
                (
                    tr("请求核心频率", "Requested core clock").into(),
                    "350 MHz".into()
                ),
                (
                    tr("共享显存用量（估算）", "Shared memory usage (estimated)").into(),
                    "28.5 MiB".into()
                ),
            ]
        );

        p.build(discrete, None);
        assert_eq!(p.gpu.selected(), 0);
        assert_eq!(
            readings().map(|(_, value)| value),
            ["1750 MHz", "6000 MHz", "512 / 4096 MiB"]
        );

        p.build(json!({"devices":[],"id":null,"profiles":{}}), None);
        assert!(p.pages.borrow().is_none());
        assert!(!p.gpu.get_sensitive());
        win.destroy();
    });
}
