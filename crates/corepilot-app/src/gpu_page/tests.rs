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
        p.build(json!({"devices":[],"id":null,"profiles":{}}), None);
        assert!(p.pages.borrow().is_none());
        assert!(!p.gpu.get_sensitive());
        win.destroy();
    });
}
