// SPDX-License-Identifier: GPL-3.0-only
//! KDE StatusNotifierItem and D-Bus menus over GIO.

mod dbus_menu;
mod menus;

use corepilot_client::i18n::tr;
use glib::variant::{ObjectPath, ToVariant};
use gtk4::{cairo, gio, glib, prelude::*};
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

use dbus_menu::{Menu, MenuChange, MenuEntry};
pub use menus::{MainTrayMenu, PowerTrayMenu, TrayNotification, TrayProfiles};

const ITEM_IFACE: &str = "org.kde.StatusNotifierItem";
const ITEM_PATH: &str = "/StatusNotifierItem";
const WATCHER_NAME: &str = "org.kde.StatusNotifierWatcher";
const WATCHER_PATH: &str = "/StatusNotifierWatcher";
const MENU_IFACE: &str = "com.canonical.dbusmenu";
const MENU_PATH: &str = "/Menu";
const PROPERTIES_IFACE: &str = "org.freedesktop.DBus.Properties";
const ICON_APP: &str = "io.corepilot.CorePilot";
const POWER_ID: &str = "io.corepilot.CorePilot.Power";
const POWER_ICON: &str = "speedometer-symbolic";

static INSTANCES: AtomicU64 = AtomicU64::new(1);

const SNI_XML: &str = r#"
<node>
  <interface name="org.kde.StatusNotifierItem">
    <property name="Category" type="s" access="read"/>
    <property name="Id" type="s" access="read"/>
    <property name="Title" type="s" access="read"/>
    <property name="Status" type="s" access="read"/>
    <property name="WindowId" type="i" access="read"/>
    <property name="IconName" type="s" access="read"/>
    <property name="IconPixmap" type="a(iiay)" access="read"/>
    <property name="IconThemePath" type="s" access="read"/>
    <property name="OverlayIconName" type="s" access="read"/>
    <property name="OverlayIconPixmap" type="a(iiay)" access="read"/>
    <property name="AttentionIconName" type="s" access="read"/>
    <property name="AttentionIconPixmap" type="a(iiay)" access="read"/>
    <property name="AttentionMovieName" type="s" access="read"/>
    <property name="ToolTip" type="(sa(iiay)ss)" access="read"/>
    <property name="ItemIsMenu" type="b" access="read"/>
    <property name="Menu" type="o" access="read"/>
    <method name="ContextMenu"><arg type="i"/><arg type="i"/></method>
    <method name="ProvideXdgActivationToken"><arg type="s" direction="in"/></method>
    <method name="Activate"><arg type="i"/><arg type="i"/></method>
    <method name="SecondaryActivate"><arg type="i"/><arg type="i"/></method>
    <method name="Scroll"><arg type="i"/><arg type="s"/></method>
    <signal name="NewTitle"/>
    <signal name="NewIcon"/>
    <signal name="NewOverlayIcon"/>
    <signal name="NewAttentionIcon"/>
    <signal name="NewToolTip"/>
    <signal name="NewStatus"><arg type="s"/></signal>
  </interface>
  <interface name="com.canonical.dbusmenu">
    <property name="Version" type="u" access="read"/>
    <property name="TextDirection" type="s" access="read"/>
    <property name="Status" type="s" access="read"/>
    <property name="IconThemePath" type="as" access="read"/>
    <method name="GetLayout">
      <arg type="i"/><arg type="i"/><arg type="as"/>
      <arg type="u" direction="out"/><arg type="(ia{sv}av)" direction="out"/>
    </method>
    <method name="GetGroupProperties">
      <arg type="ai"/><arg type="as"/><arg type="a(ia{sv})" direction="out"/>
    </method>
    <method name="GetProperty">
      <arg type="i"/><arg type="s"/><arg type="v" direction="out"/>
    </method>
    <method name="Event">
      <arg type="i"/><arg type="s"/><arg type="v"/><arg type="u"/>
    </method>
    <method name="EventGroup">
      <arg type="a(isvu)"/><arg type="ai" direction="out"/>
    </method>
    <method name="AboutToShow">
      <arg type="i"/><arg type="b" direction="out"/>
    </method>
    <method name="AboutToShowGroup">
      <arg type="ai"/><arg type="ai" direction="out"/><arg type="ai" direction="out"/>
    </method>
    <signal name="ItemsPropertiesUpdated"><arg type="a(ia{sv})"/><arg type="a(ias)"/></signal>
    <signal name="ItemActivationRequested"><arg type="i"/><arg type="u"/></signal>
    <signal name="LayoutUpdated"><arg type="u"/><arg type="i"/></signal>
  </interface>
</node>
"#;

#[derive(Clone)]
#[cfg(test)]
pub struct TrayMenuItem {
    pub id: i32,
    pub label: String,
    pub separator: bool,
    pub enabled: bool,
    pub action: Option<Rc<dyn Fn()>>,
}

#[derive(Default)]
struct Host {
    registered: bool,
    present: bool,
    reported: Option<bool>,
    request: Option<gio::Cancellable>,
    subscription: Option<gio::SignalSubscription>,
}

struct TrayInner {
    power: bool,
    bus: Option<gio::DBusConnection>,
    closed: Cell<bool>,
    icon_state: Cell<(Option<i32>, bool)>,
    properties: RefCell<BTreeMap<String, glib::Variant>>,
    menu: RefCell<Menu>,
    activation: RefCell<Option<(String, String, std::time::Instant)>>,
    host: RefCell<Host>,
    registrations: RefCell<Vec<gio::RegistrationId>>,
    owner: RefCell<Option<gio::OwnerId>>,
    unwatch: RefCell<Option<Box<dyn FnOnce()>>>,
}

#[derive(Clone)]
pub struct Tray(Rc<TrayInner>);

pub struct TrayClick {
    pub x: i32,
    pub y: i32,
    pub secondary: bool,
    pub startup_id: Option<String>,
}

fn render_badge_pixmap(number: Option<i32>, alert: bool) -> glib::Variant {
    let ty = glib::VariantTy::new("(iiay)").unwrap();
    let Some(num) = number else {
        return glib::Variant::array_from_iter_with_type(ty, std::iter::empty::<glib::Variant>());
    };
    let size = 64i32;
    let Ok(mut surface) = cairo::ImageSurface::create(cairo::Format::ARgb32, size, size) else {
        return glib::Variant::array_from_iter_with_type(ty, std::iter::empty::<glib::Variant>());
    };
    if let Ok(cr) = cairo::Context::new(&surface) {
        cr.arc(32.0, 32.0, 31.0, 0.0, std::f64::consts::TAU);
        if alert {
            cr.set_source_rgb(0.78, 0.13, 0.15);
        } else {
            cr.set_source_rgb(0.12, 0.29, 0.51);
        }
        let _ = cr.fill();
        cr.select_font_face("Sans", cairo::FontSlant::Normal, cairo::FontWeight::Bold);
        let text = num.to_string();
        cr.set_font_size(48.0);
        if let Ok(ext) = cr.text_extents(&text) {
            let scale = (53.0 / ext.width().max(1.0)).min(1.0);
            cr.set_font_size(48.0 * scale);
        }
        if let Ok(ext) = cr.text_extents(&text) {
            cr.move_to(
                (size as f64 - ext.width()) / 2.0 - ext.x_bearing(),
                (size as f64 - ext.height()) / 2.0 - ext.y_bearing(),
            );
            cr.set_source_rgb(1.0, 1.0, 1.0);
            let _ = cr.show_text(&text);
        }
    }
    surface.flush();
    let Ok(data) = surface.data() else {
        return glib::Variant::array_from_iter_with_type(ty, std::iter::empty::<glib::Variant>());
    };
    let mut net = Vec::with_capacity(data.len());
    for chunk in data.chunks_exact(4) {
        if cfg!(target_endian = "little") {
            net.extend_from_slice(&[chunk[3], chunk[2], chunk[1], chunk[0]]);
        } else {
            net.extend_from_slice(chunk);
        }
    }
    let bytes_var = glib::Variant::array_from_fixed_array(&net);
    let tuple = glib::Variant::tuple_from_iter([
        glib::Variant::from(size),
        glib::Variant::from(size),
        bytes_var,
    ]);
    glib::Variant::array_from_iter_with_type(ty, [tuple])
}

fn session_connection() -> Result<gio::DBusConnection, glib::Error> {
    let address =
        gio::dbus_address_get_for_bus_sync(gio::BusType::Session, gio::Cancellable::NONE)?;
    gio::DBusConnection::for_address_sync(
        &address,
        gio::DBusConnectionFlags::AUTHENTICATION_CLIENT
            | gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION,
        None,
        gio::Cancellable::NONE,
    )
}

impl Tray {
    pub fn new(
        app_bus: Option<gio::DBusConnection>,
        power: bool,
        on_activate: impl Fn(TrayClick) + 'static,
    ) -> Self {
        let title = if power {
            tr("CorePilot 电源管理", "CorePilot Power")
        } else {
            "CorePilot"
        };
        let icon = if power { POWER_ICON } else { ICON_APP };
        let bus = if power {
            // Both items use the standard paths, with different D-Bus senders.
            session_connection().ok()
        } else {
            app_bus
        };
        let tray = Self(Rc::new(TrayInner {
            power,
            bus,
            closed: Cell::new(false),
            activation: RefCell::new(None),
            icon_state: Cell::new((None, false)),
            properties: RefCell::new(BTreeMap::from([
                (
                    "Category".into(),
                    if power {
                        "Hardware"
                    } else {
                        "ApplicationStatus"
                    }
                    .to_variant(),
                ),
                (
                    "Id".into(),
                    if power { POWER_ID } else { ICON_APP }.to_variant(),
                ),
                ("Title".into(), title.to_variant()),
                ("WindowId".into(), 0i32.to_variant()),
                ("IconThemePath".into(), "".to_variant()),
                ("OverlayIconName".into(), "".to_variant()),
                ("OverlayIconPixmap".into(), render_badge_pixmap(None, false)),
                ("AttentionMovieName".into(), "".to_variant()),
                ("ItemIsMenu".into(), false.to_variant()),
                (
                    "Menu".into(),
                    ObjectPath::try_from(MENU_PATH).unwrap().to_variant(),
                ),
                ("IconName".into(), icon.to_variant()),
                ("IconPixmap".into(), render_badge_pixmap(None, false)),
                ("AttentionIconName".into(), icon.to_variant()),
                (
                    "AttentionIconPixmap".into(),
                    render_badge_pixmap(None, false),
                ),
                ("Status".into(), "Active".to_variant()),
            ])),
            menu: RefCell::new(Menu::new()),
            host: RefCell::new(Host::default()),
            registrations: RefCell::new(Vec::new()),
            owner: RefCell::new(None),
            unwatch: RefCell::new(None),
        }));
        tray.update(title, None, false);
        if let Some(bus) = tray.0.bus.as_ref().filter(|bus| !bus.is_closed()) {
            if let Err(error) = tray.register(bus, on_activate) {
                log::warn!("Could not register tray item: {error}");
                tray.close();
            }
        }
        tray
    }

    fn register(
        &self,
        bus: &gio::DBusConnection,
        on_activate: impl Fn(TrayClick) + 'static,
    ) -> Result<(), glib::Error> {
        let info = gio::DBusNodeInfo::for_xml(SNI_XML)?;
        let item = info.lookup_interface(ITEM_IFACE).unwrap();
        let menu = info.lookup_interface(MENU_IFACE).unwrap();
        let inner = Rc::downgrade(&self.0);
        let properties = inner.clone();
        let registration = bus
            .register_object(ITEM_PATH, &item)
            .method_call(move |_, sender, _, _, method, params, invocation| {
                invocation.return_value(None);
                let Some(tray) = inner.upgrade().filter(|t| !t.closed.get()) else {
                    return;
                };
                let sender = sender.unwrap_or_default();
                if method == "ProvideXdgActivationToken" {
                    let (id,) = params.get::<(String,)>().unwrap();
                    tray.activation.replace((!id.is_empty()).then(|| {
                        (sender.to_owned(), id, std::time::Instant::now())
                    }));
                } else if matches!(method, "Activate" | "SecondaryActivate") {
                    let (x, y) = params.get::<(i32, i32)>().unwrap();
                    let startup_id = tray.activation.take().and_then(|(from, id, time)| {
                        (sender == from && time.elapsed().as_secs() < 5).then_some(id)
                    });
                    on_activate(TrayClick {
                        x,
                        y,
                        secondary: method == "SecondaryActivate",
                        startup_id,
                    });
                }
            })
            .property(move |_, _, _, _, property| {
                properties
                    .upgrade()
                    .and_then(|tray| tray.properties.borrow().get(property).cloned())
                    .unwrap_or_else(|| "".to_variant())
            })
            .build()?;
        self.0.registrations.borrow_mut().push(registration);

        let inner = Rc::downgrade(&self.0);
        let registration = bus
            .register_object(MENU_PATH, &menu)
            .method_call(move |_, _, _, _, method, params, invocation| {
                let Some(tray) = inner.upgrade().filter(|tray| !tray.closed.get()) else {
                    dbus_menu::return_error(invocation, method);
                    return;
                };
                let result = tray.menu.borrow().call(method, &params);
                match result {
                    Ok((reply, callbacks)) => {
                        invocation.return_value(reply.as_ref());
                        if !callbacks.is_empty() {
                            tray.activation.take();
                        }
                        for action in callbacks {
                            if tray.closed.get() {
                                break;
                            }
                            action();
                        }
                    }
                    Err(error) => dbus_menu::return_error(invocation, &error),
                }
            })
            .property(|_, _, _, _, prop| match prop {
                "Version" => 3u32.to_variant(),
                "TextDirection" => "ltr".to_variant(),
                "Status" => "normal".to_variant(),
                "IconThemePath" => Vec::<String>::new().to_variant(),
                _ => unreachable!("D-Bus validates the property against the interface"),
            })
            .build()?;
        self.0.registrations.borrow_mut().push(registration);

        let service = format!(
            "{ITEM_IFACE}-{}-{}",
            std::process::id(),
            INSTANCES.fetch_add(1, Ordering::Relaxed)
        );
        let acquired = Rc::downgrade(&self.0);
        let lost = acquired.clone();
        let owner = gio::bus_own_name_on_connection(
            bus,
            &service,
            gio::BusNameOwnerFlags::DO_NOT_QUEUE,
            move |connection, service| {
                if let Some(tray) = acquired.upgrade().filter(|tray| !tray.closed.get()) {
                    tray.watch(&connection, service);
                }
            },
            move |_, _| {
                if let Some(tray) = lost.upgrade() {
                    tray.close();
                }
            },
        );
        *self.0.owner.borrow_mut() = Some(owner);
        Ok(())
    }

    pub fn available(&self) -> bool {
        let host = self.0.host.borrow();
        !self.0.closed.get()
            && self.0.bus.as_ref().is_some_and(|bus| !bus.is_closed())
            && host.registered
            && host.present
    }

    pub fn update(&self, tooltip: &str, badge_num: Option<i32>, alert: bool) {
        if self.0.closed.get() {
            return;
        }
        let icon = if self.0.power { POWER_ICON } else { ICON_APP };
        let badge_num = if self.0.power { None } else { badge_num };
        let mut changed = BTreeMap::new();
        let mut signals = Vec::new();
        {
            let mut props = self.0.properties.borrow_mut();
            let icon_state = (badge_num, alert && !self.0.power);
            if self.0.icon_state.replace(icon_state) != icon_state {
                let icon_name = if badge_num.is_some() { "" } else { icon }.to_variant();
                let pixmap = render_badge_pixmap(badge_num, alert);
                changed.insert("IconName", icon_name.clone());
                changed.insert("IconPixmap", pixmap.clone());
                changed.insert("AttentionIconName", icon_name);
                changed.insert("AttentionIconPixmap", pixmap);
                signals.extend([("NewIcon", None), ("NewAttentionIcon", None)]);
            }
            let status = if alert { "NeedsAttention" } else { "Active" };
            if props["Status"].str() != Some(status) {
                changed.insert("Status", status.to_variant());
                signals.push(("NewStatus", Some((status,).to_variant())));
            }
            let tooltip = glib::Variant::tuple_from_iter([
                icon.to_variant(),
                render_badge_pixmap(None, false),
                props["Title"].clone(),
                glib::markup_escape_text(tooltip).as_str().to_variant(),
            ]);
            if props.get("ToolTip") != Some(&tooltip) {
                changed.insert("ToolTip", tooltip);
                signals.push(("NewToolTip", None));
            }
            props.extend(
                changed
                    .iter()
                    .map(|(key, value)| ((*key).to_owned(), value.clone())),
            );
        }
        if !changed.is_empty() {
            self.0.emit(
                ITEM_PATH,
                PROPERTIES_IFACE,
                "PropertiesChanged",
                Some(&(ITEM_IFACE, changed, Vec::<String>::new()).to_variant()),
            );
            for (signal, value) in signals {
                self.0.emit(ITEM_PATH, ITEM_IFACE, signal, value.as_ref());
            }
        }
    }

    #[cfg(test)]
    pub fn set_menu(&self, items: Vec<TrayMenuItem>) {
        self.publish_menu(
            items
                .into_iter()
                .map(|item| MenuEntry {
                    id: Some(item.id),
                    separator: item.separator,
                    action: item.action,
                    ..MenuEntry::label(item.label, item.enabled)
                })
                .collect(),
        );
    }

    fn publish_menu(&self, entries: Vec<MenuEntry>) {
        if self.0.closed.get() {
            return;
        }
        let change = self.0.menu.borrow_mut().replace(entries);
        match change {
            Some(MenuChange::Layout(params)) => {
                self.0
                    .emit(MENU_PATH, MENU_IFACE, "LayoutUpdated", Some(&params))
            }
            Some(MenuChange::Properties(params)) => self.0.emit(
                MENU_PATH,
                MENU_IFACE,
                "ItemsPropertiesUpdated",
                Some(&params),
            ),
            None => {}
        }
    }

    pub fn close(&self) {
        self.0.close();
    }
}

impl TrayInner {
    fn emit(&self, path: &str, interface: &str, signal: &str, params: Option<&glib::Variant>) {
        if let Some(bus) = self.bus.as_ref().filter(|bus| !bus.is_closed())
            && !self.registrations.borrow().is_empty()
        {
            let _ = bus.emit_signal(None, path, interface, signal, params);
        }
    }

    fn unbind_host(&self) {
        let previous = self.host.replace(Host::default());
        if let Some(request) = previous.request {
            request.cancel();
        }
    }

    fn watch(self: &Rc<Self>, bus: &gio::DBusConnection, service: &str) {
        let service = service.to_owned();
        let appeared = Rc::downgrade(self);
        let vanished = appeared.clone();
        let watcher = gio::bus_watch_name_on_connection(
            bus,
            WATCHER_NAME,
            gio::BusNameWatcherFlags::NONE,
            move |connection, _, owner| {
                if let Some(tray) = appeared.upgrade().filter(|tray| !tray.closed.get()) {
                    tray.bind_host(&connection, owner, &service);
                }
            },
            move |_, _| {
                if let Some(tray) = vanished.upgrade() {
                    tray.unbind_host();
                }
            },
        );
        *self.unwatch.borrow_mut() = Some(Box::new(move || gio::bus_unwatch_name(watcher)));
    }

    fn bind_host(self: &Rc<Self>, bus: &gio::DBusConnection, owner: &str, service: &str) {
        self.unbind_host();
        let request = gio::Cancellable::new();
        let signal_request = request.clone();
        let tray = Rc::downgrade(self);
        let subscription = bus.subscribe_to_signal(
            Some(owner),
            Some(WATCHER_NAME),
            None,
            Some(WATCHER_PATH),
            None,
            gio::DBusSignalFlags::NONE,
            move |signal| {
                if let Some(tray) = tray.upgrade().filter(|_| !signal_request.is_cancelled()) {
                    let present = match signal.signal_name {
                        "StatusNotifierHostRegistered" => true,
                        "StatusNotifierHostUnregistered" => false,
                        _ => return,
                    };
                    let mut host = tray.host.borrow_mut();
                    host.present = present;
                    host.reported = Some(present);
                }
            },
        );
        {
            let mut host = self.host.borrow_mut();
            host.subscription = Some(subscription);
            host.request = Some(request.clone());
        }
        let tray = Rc::downgrade(self);
        let connection = bus.clone();
        let watcher = owner.to_owned();
        let registration = request.clone();
        bus.call(
            Some(owner),
            WATCHER_PATH,
            WATCHER_NAME,
            "RegisterStatusNotifierItem",
            Some(&(service,).to_variant()),
            Some(glib::VariantTy::UNIT),
            gio::DBusCallFlags::NONE,
            5000,
            Some(&request),
            move |result| {
                let Some(tray) = tray
                    .upgrade()
                    .filter(|_| result.is_ok() && !registration.is_cancelled())
                else {
                    return;
                };
                tray.host.borrow_mut().registered = true;
                let tray = Rc::downgrade(&tray);
                let query = registration.clone();
                connection.call(
                    Some(&watcher),
                    WATCHER_PATH,
                    PROPERTIES_IFACE,
                    "Get",
                    Some(&(WATCHER_NAME, "IsStatusNotifierHostRegistered").to_variant()),
                    Some(glib::VariantTy::new("(v)").unwrap()),
                    gio::DBusCallFlags::NONE,
                    3000,
                    Some(&registration),
                    move |result| {
                        if let Some(tray) = tray.upgrade().filter(|_| !query.is_cancelled()) {
                            let present = match result {
                                Ok(value) => value
                                    .get::<(glib::Variant,)>()
                                    .and_then(|(value,)| value.get::<bool>())
                                    .unwrap_or(false),
                                Err(error) => error.matches(gio::DBusError::UnknownProperty),
                            };
                            let mut host = tray.host.borrow_mut();
                            host.present = host.reported.unwrap_or(present);
                        }
                    },
                );
            },
        );
    }

    fn close(&self) {
        if self.closed.replace(true) {
            return;
        }
        self.unbind_host();
        if let Some(unwatch) = self.unwatch.take() {
            unwatch();
        }
        if let Some(owner) = self.owner.take() {
            gio::bus_unown_name(owner);
        }
        if let Some(bus) = &self.bus {
            for registration in self.registrations.take() {
                let _ = bus.unregister_object(registration);
            }
            if self.power && !bus.is_closed() {
                bus.close(gio::Cancellable::NONE, |_| {});
            }
        }
        self.menu.replace(Menu::new());
    }
}

impl Drop for TrayInner {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(test)]
mod tests;
