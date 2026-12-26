// SPDX-License-Identifier: GPL-3.0-only

use super::*;
use std::time::Instant;

fn in_private_session(name: &str, test: impl FnOnce()) {
    if std::env::var("COREPILOT_SCREEN_IDLE_TEST").as_deref() != Ok(name) {
        let status = std::process::Command::new("dbus-run-session")
            .arg("--")
            .arg(std::env::current_exe().unwrap())
            .args(["--exact", &format!("screen_idle::tests::{name}")])
            .env("COREPILOT_SCREEN_IDLE_TEST", name)
            .status()
            .unwrap();
        assert!(status.success(), "{name} failed in a private D-Bus session");
        return;
    }
    glib::MainContext::new().with_thread_default(test).unwrap();
}

#[track_caller]
fn wait_for(mut completed: impl FnMut() -> bool) {
    let context = glib::MainContext::ref_thread_default();
    let deadline = Instant::now() + Duration::from_secs(8);
    while !completed() {
        assert!(Instant::now() < deadline, "D-Bus operation timed out");
        if !context.iteration(false) {
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}

fn held(idle: &ScreenIdle, kind: Kind) -> bool {
    idle.0
        .channel(kind)
        .session
        .borrow()
        .as_ref()
        .is_some_and(|s| s.inhibition.is_some())
}

fn private_connection() -> gio::DBusConnection {
    let address = std::env::var("DBUS_SESSION_BUS_ADDRESS").unwrap();
    gio::DBusConnection::for_address_sync(
        &address,
        gio::DBusConnectionFlags::AUTHENTICATION_CLIENT
            | gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION,
        None,
        gio::Cancellable::NONE,
    )
    .unwrap()
}

struct Server {
    bus: gio::DBusConnection,
    owner: Option<gio::OwnerId>,
    registration: Option<gio::RegistrationId>,
    requested: Rc<Cell<u32>>,
    released: Rc<Cell<u32>>,
    deferred: Rc<RefCell<Option<(gio::DBusMethodInvocation, u32, String)>>>,
}

impl Server {
    fn start(kind: Kind, defer: bool) -> Self {
        let bus = private_connection();
        let (name, path, interface) = kind.endpoint();
        let xml = format!(
            r#"<node><interface name="{interface}">
          <method name="Inhibit"><arg type="s"/><arg type="s"/><arg type="u" direction="out"/></method>
          <method name="UnInhibit"><arg type="u"/></method>
        </interface></node>"#
        );
        let info = gio::DBusNodeInfo::for_xml(&xml).unwrap();
        let requested = Rc::new(Cell::new(0));
        let released = Rc::new(Cell::new(0));
        let deferred = Rc::new(RefCell::new(None));
        let registrations = Rc::new(RefCell::new(BTreeMap::new()));
        let registration = bus
            .register_object(path, &info.lookup_interface(interface).unwrap())
            .method_call({
                let (requested, released, deferred) =
                    (requested.clone(), released.clone(), deferred.clone());
                move |_, sender, _, _, method, params, invocation| {
                    let sender = sender.unwrap();
                    match method {
                        "Inhibit" => {
                            assert_eq!(params.child_value(0).str(), Some("CorePilot"));
                            let cookie = requested.get() + 1;
                            requested.set(cookie);
                            registrations.borrow_mut().insert(cookie, sender.to_owned());
                            if defer && cookie == 1 {
                                deferred.replace(Some((invocation, cookie, sender.to_owned())));
                            } else {
                                invocation.return_value(Some(&(cookie,).to_variant()));
                            }
                        }
                        "UnInhibit" => {
                            let (cookie,) = params.get::<(u32,)>().unwrap();
                            assert_eq!(
                                registrations.borrow_mut().remove(&cookie).as_deref(),
                                Some(sender)
                            );
                            released.set(released.get() + 1);
                            invocation.return_value(None);
                        }
                        _ => unreachable!(),
                    }
                }
            })
            .build()
            .unwrap();
        let owner = gio::bus_own_name_on_connection(
            &bus,
            name,
            gio::BusNameOwnerFlags::DO_NOT_QUEUE,
            |_, _| {},
            |_, _| {},
        );
        Self {
            bus,
            owner: Some(owner),
            registration: Some(registration),
            requested,
            released,
            deferred,
        }
    }

    fn unpublish(&mut self) {
        if let Some(owner) = self.owner.take() {
            gio::bus_unown_name(owner);
        }
    }

    fn sender_exists(&self, name: &str) -> bool {
        self.bus
            .call_sync(
                Some("org.freedesktop.DBus"),
                "/org/freedesktop/DBus",
                "org.freedesktop.DBus",
                "NameHasOwner",
                Some(&(name,).to_variant()),
                None,
                gio::DBusCallFlags::NONE,
                200,
                gio::Cancellable::NONE,
            )
            .unwrap()
            .get::<(bool,)>()
            .unwrap()
            .0
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.unpublish();
        self.bus
            .unregister_object(self.registration.take().unwrap())
            .unwrap();
    }
}

#[test]
fn profile_modes_and_shutdown() {
    in_private_session("profile_modes_and_shutdown", || {
        let screen = Server::start(Kind::Screen, false);
        let power = Server::start(Kind::Power, false);
        let idle = ScreenIdle::new(|_| {});
        idle.set_active(true);
        wait_for(|| held(&idle, Kind::Screen) && held(&idle, Kind::Power));
        idle.set_active(true);
        assert_eq!((screen.requested.get(), power.requested.get()), (1, 1));
        idle.set_active(false);
        wait_for(|| screen.released.get() == 1 && power.released.get() == 1);
        idle.set_active(true);
        wait_for(|| held(&idle, Kind::Screen) && held(&idle, Kind::Power));
        drop(idle);
        wait_for(|| screen.released.get() == 2 && power.released.get() == 2);
    });
}

#[test]
fn service_restart_and_late_response() {
    in_private_session("service_restart_and_late_response", || {
        let screen = Server::start(Kind::Screen, false);
        let mut old_power = Server::start(Kind::Power, true);
        let idle = ScreenIdle::new(|_| {});
        idle.set_active(true);
        wait_for(|| old_power.deferred.borrow().is_some() && held(&idle, Kind::Screen));

        old_power.unpublish();
        let power = Server::start(Kind::Power, false);
        wait_for(|| power.requested.get() == 1);
        let (invocation, cookie, _) = old_power.deferred.take().unwrap();
        invocation.return_value(Some(&(cookie,).to_variant()));
        wait_for(|| old_power.released.get() == 1);

        let client = idle
            .0
            .channel(Kind::Power)
            .session
            .borrow()
            .as_ref()
            .unwrap()
            .bus
            .clone();
        client.close(gio::Cancellable::NONE, |_| {});
        wait_for(|| power.requested.get() == 2 && held(&idle, Kind::Power));
        drop(idle);
        wait_for(|| power.released.get() == 1 && screen.released.get() == 1);
    });
}

#[test]
fn leaving_profile_closes_client_with_pending_request() {
    in_private_session("leaving_profile_closes_client_with_pending_request", || {
        let screen = Server::start(Kind::Screen, false);
        let power = Server::start(Kind::Power, true);
        let idle = ScreenIdle::new(|_| {});
        idle.set_active(true);
        wait_for(|| power.deferred.borrow().is_some() && held(&idle, Kind::Screen));
        let (invocation, cookie, sender) = power.deferred.take().unwrap();
        idle.set_active(false);
        wait_for(|| !power.sender_exists(&sender) && screen.released.get() == 1);
        invocation.return_value(Some(&(cookie,).to_variant()));
        assert_eq!(power.requested.get(), 1);
    });
}

#[test]
fn portal_fallback_is_idle_only_and_releases_on_screen_recovery() {
    in_private_session(
        "portal_fallback_is_idle_only_and_releases_on_screen_recovery",
        || {
            let bus = private_connection();
            let (name, path, interface) = Kind::Portal.endpoint();
            let request_path = "/org/freedesktop/portal/desktop/request/test";
            let info = gio::DBusNodeInfo::for_xml(r#"<node>
          <interface name="org.freedesktop.portal.Inhibit">
            <method name="Inhibit"><arg type="s"/><arg type="u"/><arg type="a{sv}"/><arg type="o" direction="out"/></method>
          </interface>
          <interface name="org.freedesktop.portal.Request"><method name="Close"/></interface>
        </node>"#).unwrap();
            let requested = Rc::new(Cell::new(false));
            let released = Rc::new(Cell::new(false));
            let inhibit = bus
                .register_object(path, &info.lookup_interface(interface).unwrap())
                .method_call({
                    let requested = requested.clone();
                    move |_, _, _, _, _, params, invocation| {
                        assert_eq!(params.child_value(1).get::<u32>(), Some(PORTAL_IDLE));
                        requested.set(true);
                        let handle = glib::variant::ObjectPath::try_from(request_path).unwrap();
                        invocation.return_value(Some(&(handle,).to_variant()));
                    }
                })
                .build()
                .unwrap();
            let close = bus
                .register_object(
                    request_path,
                    &info
                        .lookup_interface("org.freedesktop.portal.Request")
                        .unwrap(),
                )
                .method_call({
                    let released = released.clone();
                    move |_, _, _, _, _, _, invocation| {
                        released.set(true);
                        invocation.return_value(None);
                    }
                })
                .build()
                .unwrap();
            let owner = gio::bus_own_name_on_connection(
                &bus,
                name,
                gio::BusNameOwnerFlags::NONE,
                |_, _| {},
                |_, _| {},
            );
            let idle = ScreenIdle::new(|_| {});
            idle.set_active(true);
            wait_for(|| requested.get() && held(&idle, Kind::Portal));
            let screen = Server::start(Kind::Screen, false);
            wait_for(|| held(&idle, Kind::Screen) && released.get());
            idle.set_active(false);
            wait_for(|| screen.released.get() == 1);
            gio::bus_unown_name(owner);
            bus.unregister_object(close).unwrap();
            bus.unregister_object(inhibit).unwrap();
        },
    );
}
