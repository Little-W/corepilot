// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use draft::{Entry, Patch, Snapshot};
use serde_json::json;

fn sample() -> Settings {
    json!({
        "fw_info":{"product":"Dell G15 5511","bios":"1.29.0","vendor":"Dell Inc.","date":"04/11/2024"},
        "fw_ifr":{"status":"matched","values":{"profile":1,"ref":0,"rate":0,"ratio":24,"gear":1,"sagv":0,"tcl":22,"trcd_rp":22,"tras":52,"nmode":2,"trefi":0},"points":[],"xmp":false},
        "fw_memory":[{"type":"DDR4","slot":"DIMM A","rated_mt":3200,"mt":2933},{"type":"DDR4","slot":"DIMM B","rated_mt":3200,"mt":2933}],
        "fw_pending_reboot":false,
        "fw_charge_mode":"Adaptive","fw_charge_start":50,"fw_charge_stop":90,
        "fw_options":{"fw_charge_mode":["Adaptive","Custom"],"fw_charge_start":[50,85,90],"fw_charge_stop":[90,95]}
    }).as_object().unwrap().clone()
}

#[test]
fn memory_options_and_reference() {
    let snapshot = Snapshot::from_data(&sample()).unwrap();
    let diff = snapshot.rate_difference().unwrap();
    assert!(diff.contains("2933 MT/s") && diff.contains("3200 MT/s") && diff.contains("Gear 2"));
    for (key, n) in [
        ("rate", 2933),
        ("ratio", 25),
        ("tcl", 32),
        ("trefi", 65536),
        ("profile", 2),
        ("voltage", 1200),
        ("ref", 65537),
    ] {
        assert!(snapshot.validate(&Patch::from([(key.into(), n)])).is_err());
    }
    let changes = Patch::from([
        ("rate".into(), 3200),
        ("gear".into(), 2),
        ("trefi".into(), 65535),
    ]);
    assert_eq!(snapshot.validate(&changes).unwrap(), changes);
    let manifest = corepilot_hw::memory_rom::manifest();
    let rendered =
        corepilot_client::ru_guide::render(&snapshot.data, &changes, manifest.as_object().unwrap())
            .unwrap();
    let text = guide::complete(&snapshot, &changes, rendered);
    assert!(text.find("22-22-22-52").unwrap() < text.find("## ").unwrap());
    for token in [
        "0x139",
        "Ctrl+PgDn",
        "Gear 1 → Gear 2",
        "0x0C80",
        "`80` | `0C`",
        "22-22-22-52",
        "Gear 2",
        "65535",
    ] {
        assert!(text.contains(token), "{token}");
    }
    let mut settings = sample();
    settings["fw_ifr"]["values"]["ratio"] = json!(70000);
    assert!(Snapshot::from_data(&settings).is_none());
}

#[test]
fn draft_checks_bios_and_modules() {
    let mut data = sample();
    let s = Snapshot::from_data(&data).unwrap();
    let root = gtk::glib::mkdtemp(std::env::temp_dir().join("corepilot-draft-XXXXXX")).unwrap();
    let file = root.join("draft.json");
    let changes = Patch::from([("gear".into(), 2)]);
    s.save(&file, &changes).unwrap();
    assert_eq!(s.read(&file).unwrap(), changes);
    for m in data["fw_memory"].as_array_mut().unwrap() {
        m["mt"] = json!(3200);
    }
    let reboot = Snapshot::from_data(&data).unwrap();
    assert_eq!(reboot.read(&file).unwrap(), changes);
    assert!(reboot.rate_difference().is_none());
    data["fw_info"]["bios"] = json!("1.30.0");
    assert!(Snapshot::from_data(&data).unwrap().read(&file).is_err());
    std::fs::write(&file, vec![b' '; 16385]).unwrap();
    assert!(s.read(&file).is_err());
    s.save(&file, &Patch::new()).unwrap();
    assert!(!file.exists());
    std::fs::remove_dir(root).unwrap();
}

#[test]
#[ignore = "Run on an isolated GTK display with a temporary XDG_CONFIG_HOME"]
fn firmware_dialogs() {
    adw::init().unwrap();
    let app = adw::Application::builder()
        .application_id("io.corepilot.TestFirmware")
        .build();
    app.register(gtk::gio::Cancellable::NONE).unwrap();
    let win = adw::ApplicationWindow::builder()
        .application(&app)
        .default_width(610)
        .default_height(760)
        .build();
    let writes = Rc::new(RefCell::new(Vec::new()));
    let w = writes.clone();
    let opened = Rc::new(Cell::new(false));
    let open = opened.clone();
    let fw = FirmwarePage::new(
        win.clone(),
        move |patch| w.borrow_mut().push(patch),
        |_| {},
        move || open.set(true),
    );
    fw.connect_navigation(|_| {}, || {});
    win.set_content(Some(&fw.root));
    let data = sample();
    fw.load(&data);
    win.present();
    let page = &fw.page;
    page.board.activate_action("firmware.open", None).unwrap();
    assert!(opened.get());
    assert!(page.memory.group.get_visible());
    assert!(!page.timing.get_visible());
    let field = |k: &str| page.fields.iter().find(|f| f.key == k).unwrap().row.clone();
    assert!(!field("fw_charge_start").get_sensitive());
    field("fw_charge_mode").set_selected(1);
    field("fw_charge_start").set_selected(2);
    assert!(!page.apply.get_sensitive());
    assert!(page.warning.reveals_child());
    field("fw_charge_stop").set_selected(1);
    assert!(page.apply.get_sensitive());
    page.apply.emit_clicked();
    assert!(page.dialog.borrow().is_some());
    fw.set_monitor_only(true);
    assert!(page.dialog.borrow().is_none());
    assert!(page.changes().unwrap().is_empty());
    fw.set_monitor_only(false);
    page.reset.emit_clicked();
    assert!(page.changes().unwrap().is_empty());
    assert!(writes.borrow().is_empty());
    field("fw_charge_mode").set_selected(1);
    page.apply.emit_clicked();
    let review = page.dialog.borrow().clone().unwrap();
    field("fw_charge_stop").set_selected(1);
    review.emit_by_name::<()>("response", &[&"apply"]);
    review.force_close();
    assert!(page.dialog.borrow().is_none());
    assert!(writes.borrow().is_empty());
    page.apply.emit_clicked();
    let approved = page.dialog.borrow().clone().unwrap();
    approved.emit_by_name::<()>("response", &[&"apply"]);
    approved.force_close();
    assert_eq!(writes.take(), [page.changes().unwrap()]);
    page.memory.edit.emit_clicked();
    let e = page.memory.editor.borrow().clone().unwrap();
    let Entry::Combo(profile) = &e.fields["profile"] else {
        panic!()
    };
    let Entry::Combo(clock) = &e.fields["ref"] else {
        panic!()
    };
    let Entry::Combo(rate) = &e.fields["rate"] else {
        panic!()
    };
    let Entry::Spin(tcl) = &e.fields["tcl"] else {
        panic!()
    };
    profile.set_selected(0);
    assert!(!tcl.get_visible());
    profile.set_selected(1);
    assert!(tcl.get_visible());
    rate.set_selected(15);
    assert!(!e.save.get_sensitive());
    clock.set_selected(1);
    assert_eq!(rate.selected(), 0);
    assert!(e.save.get_sensitive());
    fw.set_monitor_only(true);
    assert!(page.memory.editor.borrow().is_none());
    assert!(writes.borrow().is_empty());
    win.destroy();
}
