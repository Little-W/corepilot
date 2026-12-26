// SPDX-License-Identifier: GPL-3.0-only

use super::*;
use std::time::{Duration, Instant};

type Properties = BTreeMap<String, glib::Variant>;
type Layout = (i32, Properties, Vec<glib::Variant>);

fn wait_for(mut predicate: impl FnMut() -> bool) {
    let context = glib::MainContext::ref_thread_default();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !predicate() {
        assert!(Instant::now() < deadline, "D-Bus request timed out");
        if !context.iteration(false) {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

fn call(
    bus: &gio::DBusConnection,
    destination: &str,
    path: &str,
    interface: &str,
    method: &str,
    params: glib::Variant,
) -> Result<glib::Variant, glib::Error> {
    let result = Rc::new(RefCell::new(None));
    let reply = result.clone();
    bus.call(
        Some(destination),
        path,
        interface,
        method,
        Some(&params),
        None,
        gio::DBusCallFlags::NONE,
        2000,
        gio::Cancellable::NONE,
        move |value| *reply.borrow_mut() = Some(value),
    );
    wait_for(|| result.borrow().is_some());
    result.take().unwrap()
}

fn click(id: i32) -> (i32, &'static str, glib::Variant, u32) {
    (id, "clicked", 0i32.to_variant(), 0)
}

fn node(value: &glib::Variant) -> Layout {
    value.get().unwrap()
}

#[test]
fn badge_uses_sni_argb_bytes() {
    let pixmap = render_badge_pixmap(Some(92), true);
    assert_eq!(pixmap.type_().as_str(), "a(iiay)");
    let images = pixmap.get::<Vec<(i32, i32, Vec<u8>)>>().unwrap();
    let [(width, height, pixels)] = images.as_slice() else {
        panic!("expected one badge");
    };
    assert_eq!((*width, *height, pixels.len()), (64, 64, 64 * 64 * 4));
    assert_eq!(&pixels[..4], &[0, 0, 0, 0]);
    assert!(pixels.chunks_exact(4).any(|p| p == [255, 255, 255, 255]));
    assert!(pixels.chunks_exact(4).any(|p| p[0] == 255 && p[1] > p[3]));
}

#[test]
fn visible_panels_receive_their_toasts() {
    let app = gio::Application::new(
        Some("io.corepilot.TrayTest"),
        gio::ApplicationFlags::empty(),
    );
    let received = RefCell::new(Vec::new());
    let mut state = TrayNotification {
        text: "notice",
        enabled: false,
        automatic: false,
        alerting: false,
        window_visible: true,
        closing: false,
    };
    let main = |_: &str| received.borrow_mut().push("main");
    let quick = |_: &str| received.borrow_mut().push("quick");
    Tray::notify(&app, &state, main, Some(&quick));
    state.alerting = true;
    Tray::notify(&app, &state, main, Some(&quick));
    state.automatic = true;
    Tray::notify(&app, &state, main, Some(&quick));
    state.automatic = false;
    state.closing = true;
    Tray::notify(&app, &state, main, None);
    assert_eq!(*received.borrow(), ["quick", "main"]);
}

#[test]
#[ignore = "Run in a private dbus-run-session"]
fn session_menus_items_and_host() {
    assert_eq!(
        std::env::var("COREPILOT_TEST_PRIVATE_BUS").as_deref(),
        Ok("1")
    );
    glib::MainContext::new()
        .with_thread_default(|| {
            let watcher = session_connection().unwrap();
            let app = session_connection().unwrap();
            let host = Rc::new(Cell::new(false));
            let items = Rc::new(RefCell::new(BTreeMap::<String, String>::new()));
            let watcher_info = gio::DBusNodeInfo::for_xml(
                r#"
            <node><interface name="org.kde.StatusNotifierWatcher">
            <property name="IsStatusNotifierHostRegistered" type="b" access="read"/>
            <method name="RegisterStatusNotifierItem"><arg type="s"/></method>
            <signal name="StatusNotifierHostRegistered"/>
            <signal name="StatusNotifierHostUnregistered"/>
            </interface></node>"#,
            )
            .unwrap();
            let registration = watcher
                .register_object(
                    WATCHER_PATH,
                    &watcher_info.lookup_interface(WATCHER_NAME).unwrap(),
                )
                .method_call({
                    let items = items.clone();
                    move |_, sender, _, _, _, params, invocation| {
                        let (service,) = params.get::<(String,)>().unwrap();
                        items.borrow_mut().insert(sender.unwrap().into(), service);
                        invocation.return_value(None);
                    }
                })
                .property({
                    let host = host.clone();
                    move |_, _, _, _, _| host.get().to_variant()
                })
                .build()
                .unwrap();
            let own_watcher = || {
                gio::bus_own_name_on_connection(
                    &watcher,
                    WATCHER_NAME,
                    gio::BusNameOwnerFlags::NONE,
                    |_, _| {},
                    |_, _| {},
                )
            };
            let owner = own_watcher();
            let coordinates = Rc::new(Cell::new(None));
            let activations = Rc::new(RefCell::new(Vec::new()));
            let main = Tray::new(Some(app.clone()), false, {
                let activations = activations.clone();
                move |click| activations.borrow_mut().push((click.secondary, click.startup_id))
            });
            let power = Tray::new(None, true, {
                let coordinates = coordinates.clone();
                move |click| coordinates.set(Some((click.x, click.y)))
            });
            wait_for(|| main.0.host.borrow().registered && power.0.host.borrow().registered);
            assert!(!main.available() && !power.available());
            host.set(true);
            watcher
                .emit_signal(
                    None,
                    WATCHER_PATH,
                    WATCHER_NAME,
                    "StatusNotifierHostRegistered",
                    None,
                )
                .unwrap();
            wait_for(|| main.available() && power.available());
            let app_sender = app.unique_name().unwrap();
            let power_sender = power.0.bus.as_ref().unwrap().unique_name().unwrap();
            let ordinary = items.borrow()[app_sender.as_str()].clone();
            let energy = items.borrow()[power_sender.as_str()].clone();
            assert_ne!(ordinary, energy);

            let menu_call = |service: &str, method, params| {
                call(&watcher, service, MENU_PATH, MENU_IFACE, method, params)
            };
            let layout = |service: &str| {
                menu_call(
                    service,
                    "GetLayout",
                    (0i32, -1i32, Vec::<String>::new()).to_variant(),
                )
                .unwrap()
                .get::<(u32, Layout)>()
                .unwrap()
            };
            let get_items = |service: &str| {
                call(
                    &watcher,
                    service,
                    ITEM_PATH,
                    PROPERTIES_IFACE,
                    "GetAll",
                    (ITEM_IFACE,).to_variant(),
                )
                .unwrap()
                .get::<(Properties,)>()
                .unwrap()
                .0
            };

            let events = Rc::new(RefCell::new(Vec::<String>::new()));
            let dispatch = |events: &Rc<RefCell<Vec<String>>>| {
                let events = events.clone();
                move |action: &str| events.borrow_mut().push(action.into())
            };

            let names = ["日常均衡", "extra_profile"];
            let mut main_state = MainTrayMenu {
                profiles: TrayProfiles {
                    names: &names,
                    selected: None,
                    title: "Current",
                    available: true,
                },
                updates_paused: true,
                compact: true,
                ..MainTrayMenu::default()
            };
            let mut power_state = PowerTrayMenu {
                profiles: TrayProfiles {
                    names: &names,
                    selected: Some("extra_profile"),
                    title: "Extra",
                    available: true,
                },
                restore_status: Some("Override"),
                working: true,
                ac: Some(false),
                battery: Some(85.5),
            };
            main.set_main_menu(&main_state, dispatch(&events));
            power.set_power_menu(&power_state, dispatch(&events));
            let (main_revision, (_, _, main_rows)) = layout(&ordinary);
            let (power_revision, (_, _, power_rows)) = layout(&energy);
            assert_eq!(main_rows.len(), 14);
            assert_eq!(power_rows.len(), 8);
            assert_eq!(node(&main_rows[0]).1["icon-name"].str(), Some(ICON_APP));
            assert_eq!(node(&main_rows[6]).1["type"].str(), Some("separator"));
            for index in [7, 9] {
                assert_eq!(
                    node(&main_rows[index]).1["toggle-state"].get::<i32>(),
                    Some(1)
                );
            }
            let (profiles_id, _, profiles) = node(&main_rows[2]);
            assert_eq!(profiles.len(), 5);
            assert_eq!(node(&profiles[0]).1["toggle-state"].get::<i32>(), Some(1));
            assert_eq!(node(&profiles[4]).1["enabled"].get::<bool>(), Some(false));
            let (extra_id, extra, _) = node(&profiles[2]);
            assert_eq!(extra["label"].str(), Some("extra__profile"));
            let (restore_id, restore, _) = node(&power_rows[2]);
            assert_eq!(restore["enabled"].get::<bool>(), Some(false));
            let custom = node(&power_rows[3]).2;
            assert_eq!(custom.len(), 1);
            assert_eq!(node(&custom[0]).1["toggle-state"].get::<i32>(), Some(1));

            let shallow = menu_call(
                &ordinary,
                "GetLayout",
                (profiles_id, 0i32, vec!["label"]).to_variant(),
            )
            .unwrap()
            .get::<(u32, Layout)>()
            .unwrap()
            .1;
            assert_eq!(shallow.1.len(), 1);
            assert!(shallow.2.is_empty());
            let queried = menu_call(
                &ordinary,
                "GetGroupProperties",
                (vec![extra_id], vec!["toggle-state"]).to_variant(),
            )
            .unwrap()
            .get::<(Vec<(i32, Properties)>,)>()
            .unwrap()
            .0;
            assert_eq!(queried[0].1["toggle-state"].get::<i32>(), Some(0));
            let query = menu_call(&ordinary, "GetProperty", (extra_id, "label").to_variant())
                .unwrap()
                .get::<(glib::Variant,)>()
                .unwrap()
                .0;
            assert_eq!(query.str(), Some("extra__profile"));
            assert_eq!(
                menu_call(
                    &ordinary,
                    "AboutToShowGroup",
                    (vec![profiles_id, -1],).to_variant()
                )
                .unwrap()
                .get::<(Vec<i32>, Vec<i32>)>(),
                Some((vec![], vec![-1])),
            );
            assert!(menu_call(&ordinary, "Event", click(-1).to_variant()).is_err());
            let errors = menu_call(
                &energy,
                "EventGroup",
                (vec![click(restore_id), click(-1)],).to_variant(),
            );
            assert_eq!(errors.unwrap().get::<(Vec<i32>,)>(), Some((vec![-1],)));
            assert!(events.borrow().is_empty());

            let signals = Rc::new(RefCell::new(Vec::<(String, String)>::new()));
            let _subscription = watcher.subscribe_to_signal(
                None,
                None,
                None,
                None,
                None,
                gio::DBusSignalFlags::NONE,
                {
                    let signals = signals.clone();
                    move |signal| {
                        signals
                            .borrow_mut()
                            .push((signal.sender_name.into(), signal.signal_name.into()))
                    }
                },
            );
            main_state.auto_paused = true;
            let new_events = Rc::new(RefCell::new(Vec::new()));
            main.set_main_menu(&main_state, dispatch(&new_events));
            power_state.restore_status = Some("Override 00:30");
            power.set_power_menu(&power_state, dispatch(&events));
            wait_for(|| {
                signals
                    .borrow()
                    .iter()
                    .filter(|(_, name)| name == "ItemsPropertiesUpdated")
                    .count()
                    >= 2
            });
            assert_eq!(layout(&ordinary).0, main_revision);
            let (revision, (_, _, rows)) = layout(&energy);
            assert_eq!(revision, power_revision);
            assert_eq!(node(&power_rows[1]).0, node(&rows[1]).0);
            assert_eq!(node(&rows[1]).1["label"].str(), Some("Override 00:30"));
            menu_call(&ordinary, "Event", click(extra_id).to_variant()).unwrap();
            wait_for(|| !new_events.borrow().is_empty());
            assert_eq!(*new_events.borrow(), ["profile:extra_profile"]);
            assert!(events.borrow().is_empty());

            call(
                &watcher,
                &energy,
                ITEM_PATH,
                ITEM_IFACE,
                "Activate",
                (-250, 350).to_variant(),
            )
            .unwrap();
            wait_for(|| coordinates.get().is_some());
            assert_eq!(coordinates.get(), Some((-250, 350)));
            call(
                &watcher,
                &ordinary,
                ITEM_PATH,
                ITEM_IFACE,
                "ProvideXdgActivationToken",
                ("plasma-test",).to_variant(),
            )
            .unwrap();
            for method in ["Activate", "Activate", "SecondaryActivate"] {
                call(&watcher, &ordinary, ITEM_PATH, ITEM_IFACE, method, (3, 4).to_variant())
                    .unwrap();
            }
            assert_eq!(
                *activations.borrow(),
                [(false, Some("plasma-test".into())), (false, None), (true, None)]
            );
            let power_properties = get_items(&energy);
            assert_eq!(power_properties["IconName"].str(), Some(POWER_ICON));
            assert_eq!(power_properties["IconPixmap"].n_children(), 0);
            main.update("CPU & GPU", Some(92), true);
            let ordinary_properties = get_items(&ordinary);
            assert_eq!(ordinary_properties["Status"].str(), Some("NeedsAttention"));
            assert_eq!(
                ordinary_properties["AttentionIconPixmap"],
                ordinary_properties["IconPixmap"]
            );
            assert_eq!(
                ordinary_properties["ToolTip"].child_value(3).str(),
                Some("CPU &amp; GPU")
            );
            assert_eq!(get_items(&energy), power_properties);
            main.update_sample(
                &serde_json::json!({"temp": 70, "load": 35, "watts": 19.5, "gpu": 48.5}),
                "gpu",
                false,
            );
            let sample_properties = get_items(&ordinary);
            assert_eq!(
                sample_properties["IconPixmap"],
                render_badge_pixmap(Some(48), false)
            );
            assert_eq!(
                sample_properties["ToolTip"].child_value(3).str(),
                Some("CorePilot   CPU  70 °C   ·   35%   ·   19.5 W")
            );

            host.set(false);
            watcher
                .emit_signal(
                    None,
                    WATCHER_PATH,
                    WATCHER_NAME,
                    "StatusNotifierHostUnregistered",
                    None,
                )
                .unwrap();
            wait_for(|| !main.available() && !power.available());
            gio::bus_unown_name(owner);
            wait_for(|| !main.0.host.borrow().registered && !power.0.host.borrow().registered);
            host.set(true);
            let owner = own_watcher();
            wait_for(|| main.available() && power.available());
            power.close();
            power.close();
            wait_for(|| power.0.bus.as_ref().unwrap().is_closed());
            assert!(!power.available());
            assert!(main.available());
            assert!(menu_call(&energy, "AboutToShow", (0i32,).to_variant()).is_err());
            main.set_menu(vec![TrayMenuItem {
                id: 125,
                label: tr("退出", "Quit").into(),
                separator: false,
                enabled: true,
                action: Some(Rc::new({
                    let events = events.clone();
                    move || events.borrow_mut().push("legacy".into())
                })),
            }]);
            assert_eq!(node(&layout(&ordinary).1.2[0]).0, 125);
            menu_call(&ordinary, "Event", click(125).to_variant()).unwrap();
            wait_for(|| !events.borrow().is_empty());
            assert_eq!(*events.borrow(), ["legacy"]);
            main.close();
            assert!(!app.is_closed());
            gio::bus_unown_name(owner);
            watcher.unregister_object(registration).unwrap();
        })
        .unwrap();
}

#[test]
#[ignore = "Run in a private dbus-run-session with GNOTIFICATION_BACKEND=gtk"]
fn desktop_notifications_use_the_original_actions() {
    assert_eq!(
        std::env::var("COREPILOT_TEST_PRIVATE_BUS").as_deref(),
        Ok("1")
    );
    assert_eq!(std::env::var("GNOTIFICATION_BACKEND").as_deref(), Ok("gtk"));
    glib::MainContext::new()
        .with_thread_default(|| {
            let bus = session_connection().unwrap();
            let name = "org.gtk.Notifications";
            let path = "/org/gtk/Notifications";
            let info = gio::DBusNodeInfo::for_xml(
                r#"
            <node><interface name="org.gtk.Notifications">
            <method name="AddNotification">
                <arg type="s"/><arg type="s"/><arg type="a{sv}"/>
            </method>
            </interface></node>"#,
            )
            .unwrap();
            let notes = Rc::new(RefCell::new(Vec::new()));
            let registration = bus
                .register_object(path, &info.lookup_interface(name).unwrap())
                .method_call({
                    let notes = notes.clone();
                    move |_, _, _, _, _, params, invocation| {
                        notes
                            .borrow_mut()
                            .push(params.get::<(String, String, Properties)>().unwrap());
                        invocation.return_value(None);
                    }
                })
                .build()
                .unwrap();
            let ready = Rc::new(Cell::new(false));
            let owner = gio::bus_own_name_on_connection(
                &bus,
                name,
                gio::BusNameOwnerFlags::NONE,
                {
                    let ready = ready.clone();
                    move |_, _| ready.set(true)
                },
                |_, _| {},
            );
            wait_for(|| ready.get());
            let app_id = "io.corepilot.TrayNotificationTest";
            let app = gio::Application::new(Some(app_id), gio::ApplicationFlags::empty());
            app.register(gio::Cancellable::NONE).unwrap();
            let mut state = TrayNotification {
                text: "Settings updated",
                enabled: true,
                window_visible: false,
                automatic: false,
                alerting: false,
                closing: false,
            };
            Tray::notify(&app, &state, |_| {}, None);
            state.automatic = true;
            state.text = "Profile applied";
            Tray::notify(&app, &state, |_| {}, None);
            state.text = "Next profile";
            Tray::notify(&app, &state, |_| {}, None);
            wait_for(|| notes.borrow().len() == 3);
            let messages = notes.borrow();
            assert!(messages.iter().all(|(app, _, _)| app == app_id));
            assert_eq!(messages[0].2["default-action"].str(), Some("app.show"));
            assert_eq!(messages[0].2["body"].str(), Some("Settings updated"));
            for (_, id, note) in &messages[1..] {
                assert_eq!(id, "profile-switch");
                assert_eq!(note["default-action"].str(), Some("app.modes"));
                assert_eq!(note["title"].str(), Some("CorePilot"));
            }
            assert_eq!(messages[2].2["body"].str(), Some("Next profile"));
            gio::bus_unown_name(owner);
            bus.unregister_object(registration).unwrap();
        })
        .unwrap();
}
