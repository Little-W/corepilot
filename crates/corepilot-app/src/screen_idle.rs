// SPDX-License-Identifier: GPL-3.0-only
//! Session idle inhibition for the active performance profile.

use corepilot_client::i18n::tr;
use gtk4::{gio, glib, prelude::*};
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::Duration;

const TIMEOUT_MS: i32 = 3000;
const RETRY_DELAY: Duration = Duration::from_secs(2);
const PORTAL_IDLE: u32 = 8;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Screen,
    Power,
    Portal,
}

impl Kind {
    fn endpoint(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Self::Screen => (
                "org.freedesktop.ScreenSaver",
                "/org/freedesktop/ScreenSaver",
                "org.freedesktop.ScreenSaver",
            ),
            Self::Power => (
                "org.freedesktop.PowerManagement.Inhibit",
                "/org/freedesktop/PowerManagement/Inhibit",
                "org.freedesktop.PowerManagement.Inhibit",
            ),
            Self::Portal => (
                "org.freedesktop.portal.Desktop",
                "/org/freedesktop/portal/desktop",
                "org.freedesktop.portal.Inhibit",
            ),
        }
    }

    fn parameters(self) -> glib::Variant {
        let screen = tr(
            "当前性能方案需要保持屏幕常亮",
            "Keep the screen on for the active profile",
        );
        match self {
            Self::Screen => ("CorePilot", screen).to_variant(),
            Self::Power => (
                "CorePilot",
                tr(
                    "当前性能方案已开启防休眠",
                    "Prevent idle sleep for the active profile",
                ),
            )
                .to_variant(),
            // Use GTK's portal backend asynchronously. IDLE preserves explicit suspend.
            Self::Portal => (
                "",
                PORTAL_IDLE,
                BTreeMap::from([("reason", screen.to_variant())]),
            )
                .to_variant(),
        }
    }

    fn reply_type(self) -> &'static glib::VariantTy {
        glib::VariantTy::new(if self == Self::Portal { "(o)" } else { "(u)" }).unwrap()
    }
}

struct Inhibition {
    owner: String,
    handle: glib::Variant,
}

impl Inhibition {
    fn release(self, bus: &gio::DBusConnection, kind: Kind, close: bool) {
        let (_, path, interface) = kind.endpoint();
        let portal_path = self.handle.child_value(0);
        let (path, interface, method, params) = if kind == Kind::Portal {
            (
                portal_path.str().unwrap(),
                "org.freedesktop.portal.Request",
                "Close",
                None,
            )
        } else {
            (path, interface, "UnInhibit", Some(&self.handle))
        };
        let connection = bus.clone();
        bus.call(
            Some(&self.owner),
            path,
            interface,
            method,
            params,
            Some(glib::VariantTy::UNIT),
            gio::DBusCallFlags::NO_AUTO_START,
            TIMEOUT_MS,
            gio::Cancellable::NONE,
            move |result| {
                if close
                    || result.is_err_and(|error| {
                        !error.matches(gio::DBusError::NameHasNoOwner)
                            && !error.matches(gio::DBusError::ServiceUnknown)
                    })
                {
                    close_connection(&connection);
                }
            },
        );
    }
}

fn close_connection(connection: &gio::DBusConnection) {
    if !connection.is_closed() {
        connection.close(gio::Cancellable::NONE, |_| {});
    }
}

struct Session {
    kind: Kind,
    bus: gio::DBusConnection,
    proxy: gio::DBusProxy,
    watch: Option<glib::SignalHandlerId>,
    closed: Option<glib::SignalHandlerId>,
    owner: Option<String>,
    inhibition: Option<Inhibition>,
}

impl Drop for Session {
    fn drop(&mut self) {
        if let Some(watch) = self.watch.take() {
            self.proxy.disconnect(watch);
        }
        if let Some(closed) = self.closed.take() {
            self.bus.disconnect(closed);
        }
        if let Some(inhibition) = self.inhibition.take() {
            inhibition.release(&self.bus, self.kind, true);
        } else {
            // The service also releases inhibitions when this private sender disappears.
            // This covers requests that have not returned their handle.
            close_connection(&self.bus);
        }
    }
}

#[derive(Default)]
struct Channel {
    wanted: Cell<bool>,
    attempt: Cell<u64>,
    request: Cell<u64>,
    unavailable: Cell<bool>,
    notified: Cell<bool>,
    session: RefCell<Option<Session>>,
}

#[derive(Clone)]
pub struct ScreenIdle(Rc<State>);

struct State {
    channels: [Channel; 3],
    notify: Box<dyn Fn(&str)>,
}

impl ScreenIdle {
    pub fn new(notify: impl Fn(&str) + 'static) -> Self {
        Self(Rc::new(State {
            channels: Default::default(),
            notify: Box::new(notify),
        }))
    }

    pub fn set_active(&self, active: bool) {
        self.0.set_wanted(Kind::Screen, active);
        self.0.set_wanted(Kind::Power, active);
        self.0.update_fallback();
    }
}

impl State {
    fn channel(&self, kind: Kind) -> &Channel {
        &self.channels[kind as usize]
    }

    fn set_wanted(self: &Rc<Self>, kind: Kind, wanted: bool) {
        let channel = self.channel(kind);
        if channel.wanted.replace(wanted) == wanted {
            return;
        }
        channel.attempt.set(channel.attempt.get().wrapping_add(1));
        channel.unavailable.set(false);
        channel.notified.set(false);
        if wanted {
            self.connect(kind);
        } else {
            drop(channel.session.take());
        }
    }

    fn is_current(&self, kind: Kind, attempt: u64) -> bool {
        let channel = self.channel(kind);
        channel.wanted.get() && channel.attempt.get() == attempt
    }

    fn connect(self: &Rc<Self>, kind: Kind) {
        let attempt = self.channel(kind).attempt.get();
        let weak = Rc::downgrade(self);
        glib::MainContext::ref_thread_default().spawn_local(async move {
            let result = open_session(kind).await;
            let Some(state) = weak
                .upgrade()
                .filter(|state| state.is_current(kind, attempt))
            else {
                if let Ok(session) = result {
                    drop(session);
                }
                return;
            };
            match result {
                Ok(session) => state.watch(kind, attempt, session),
                Err(_) => state.reconnect(kind),
            }
        });
    }

    fn watch(self: &Rc<Self>, kind: Kind, attempt: u64, mut session: Session) {
        let weak = Rc::downgrade(self);
        session.watch = Some(session.proxy.connect_notify_local(
            Some("g-name-owner"),
            move |_, _| {
                if let Some(state) = weak
                    .upgrade()
                    .filter(|state| state.is_current(kind, attempt))
                {
                    state.owner_changed(kind, attempt);
                }
            },
        ));
        let weak = Rc::downgrade(self);
        session.closed = Some(session.bus.connect_local("closed", false, move |_| {
            if let Some(state) = weak
                .upgrade()
                .filter(|state| state.is_current(kind, attempt))
            {
                state.reconnect(kind);
            }
            None
        }));
        self.channel(kind).session.replace(Some(session));
        self.owner_changed(kind, attempt);
    }

    fn owner_changed(self: &Rc<Self>, kind: Kind, attempt: u64) {
        let channel = self.channel(kind);
        let (bus, owner) = {
            let mut slot = channel.session.borrow_mut();
            let session = slot.as_mut().unwrap();
            let owner = session.proxy.g_name_owner().map(|owner| owner.to_string());
            if owner.is_some() && session.owner == owner {
                return;
            }
            if let Some(inhibition) = session.inhibition.take() {
                inhibition.release(&session.bus, kind, false);
            }
            session.owner.clone_from(&owner);
            (session.bus.clone(), owner)
        };
        let request = channel.request.get().wrapping_add(1);
        channel.request.set(request);
        let Some(owner) = owner else {
            self.set_unavailable(kind, true);
            return;
        };
        let (_, path, interface) = kind.endpoint();
        let weak = Rc::downgrade(self);
        let connection = bus.clone();
        let original_owner = owner.clone();
        bus.call(
            Some(&owner),
            path,
            interface,
            "Inhibit",
            Some(&kind.parameters()),
            Some(kind.reply_type()),
            gio::DBusCallFlags::NO_AUTO_START,
            TIMEOUT_MS,
            gio::Cancellable::NONE,
            move |reply| {
                let current = weak.upgrade().filter(|state| {
                    state.is_current(kind, attempt) && state.channel(kind).request.get() == request
                });
                match reply {
                    Ok(handle) => {
                        let inhibition = Inhibition {
                            owner: original_owner,
                            handle,
                        };
                        if let Some(state) = current {
                            if let Some(session) = state.channel(kind).session.borrow_mut().as_mut()
                            {
                                session.inhibition = Some(inhibition);
                            }
                            state.set_unavailable(kind, false);
                        } else if !connection.is_closed() {
                            inhibition.release(&connection, kind, false);
                        }
                    }
                    Err(error) => {
                        let uncertain = error.matches(gio::IOErrorEnum::TimedOut)
                            || error.matches(gio::DBusError::NoReply);
                        if let Some(state) = current {
                            if uncertain {
                                state.reconnect(kind);
                            } else {
                                state.set_unavailable(kind, true);
                            }
                        } else if uncertain && !connection.is_closed() {
                            close_connection(&connection);
                        }
                    }
                }
            },
        );
    }

    fn reconnect(self: &Rc<Self>, kind: Kind) {
        let channel = self.channel(kind);
        let attempt = channel.attempt.get().wrapping_add(1);
        channel.attempt.set(attempt);
        drop(channel.session.take());
        self.set_unavailable(kind, true);
        let weak = Rc::downgrade(self);
        glib::MainContext::ref_thread_default().spawn_local(async move {
            glib::timeout_future(RETRY_DELAY).await;
            if let Some(state) = weak
                .upgrade()
                .filter(|state| state.is_current(kind, attempt))
            {
                state.connect(kind);
            }
        });
    }

    fn set_unavailable(self: &Rc<Self>, kind: Kind, unavailable: bool) {
        let channel = self.channel(kind);
        channel.unavailable.set(unavailable);
        if kind == Kind::Screen {
            self.update_fallback();
        } else if unavailable && !channel.notified.replace(true) {
            (self.notify)(if kind == Kind::Power {
                tr(
                    "桌面无法阻止空闲睡眠。",
                    "The desktop could not prevent idle sleep.",
                )
            } else {
                tr(
                    "桌面无法保持屏幕常亮。",
                    "The desktop could not keep the screen on.",
                )
            });
        } else if !unavailable {
            channel.notified.set(false);
        }
    }

    fn update_fallback(self: &Rc<Self>) {
        let screen = self.channel(Kind::Screen);
        self.set_wanted(
            Kind::Portal,
            screen.wanted.get() && screen.unavailable.get(),
        );
    }
}

async fn open_session(kind: Kind) -> Result<Session, glib::Error> {
    let address = gio::spawn_blocking(|| {
        gio::dbus_address_get_for_bus_sync(gio::BusType::Session, gio::Cancellable::NONE)
    })
    .await
    .expect("session address lookup")?;
    let bus = gio::DBusConnection::for_address_future(
        &address,
        gio::DBusConnectionFlags::AUTHENTICATION_CLIENT
            | gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION,
        None,
    )
    .await?;
    bus.set_exit_on_close(false);
    let (name, path, interface) = kind.endpoint();
    let result = gio::DBusProxy::new_future(
        &bus,
        gio::DBusProxyFlags::DO_NOT_LOAD_PROPERTIES
            | gio::DBusProxyFlags::DO_NOT_CONNECT_SIGNALS
            | gio::DBusProxyFlags::DO_NOT_AUTO_START,
        None,
        Some(name),
        path,
        interface,
    )
    .await;
    match result {
        Ok(proxy) => Ok(Session {
            kind,
            bus,
            proxy,
            watch: None,
            closed: None,
            owner: None,
            inhibition: None,
        }),
        Err(error) => {
            close_connection(&bus);
            Err(error)
        }
    }
}

#[cfg(test)]
#[path = "screen_idle_tests.rs"]
mod tests;
