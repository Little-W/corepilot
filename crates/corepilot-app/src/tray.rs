// SPDX-License-Identifier: GPL-3.0-only
//! Native KDE StatusNotifierItem (SNI) & com.canonical.dbusmenu over GIO D-Bus.

use corepilot_client::i18n::tr;
use gtk4::{cairo, gio, glib};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

const ITEM_IFACE: &str = "org.kde.StatusNotifierItem";
const ITEM_PATH: &str = "/StatusNotifierItem";
const WATCHER_NAME: &str = "org.kde.StatusNotifierWatcher";
const WATCHER_PATH: &str = "/StatusNotifierWatcher";
const MENU_IFACE: &str = "com.canonical.dbusmenu";
const MENU_PATH: &str = "/Menu";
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
    <method name="AboutToShow">
      <arg type="i"/><arg type="b" direction="out"/>
    </method>
    <signal name="LayoutUpdated"><arg type="u"/><arg type="i"/></signal>
  </interface>
</node>
"#;

#[derive(Clone)]
pub struct TrayMenuItem {
    pub id: i32,
    pub label: String,
    pub separator: bool,
    pub enabled: bool,
    pub action: Option<Rc<dyn Fn()>>,
}

struct TrayState {
    power: bool,
    service: String,
    available: bool,
    title: String,
    tooltip_body: String,
    icon_name: String,
    badge_num: Option<i32>,
    badge_alert: bool,
    revision: u32,
    menu_items: Vec<TrayMenuItem>,
    actions: HashMap<i32, Rc<dyn Fn()>>,
}

#[derive(Clone)]
pub struct Tray {
    bus: Option<gio::DBusConnection>,
    state: Rc<RefCell<TrayState>>,
    reg_ids: Rc<RefCell<Vec<gio::RegistrationId>>>,
    owner_id: Rc<RefCell<Option<gio::OwnerId>>>,
    unwatch_cb: Rc<RefCell<Option<Box<dyn FnOnce()>>>>,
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
        cr.set_font_size(46.0);
        if let Ok(ext) = cr.text_extents(&text) {
            let scale = (53.0 / ext.width().max(1.0)).min(1.0);
            cr.set_font_size(46.0 * scale);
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
    let bytes_var = glib::Variant::from_bytes::<Vec<u8>>(&glib::Bytes::from_owned(net));
    let tuple = glib::Variant::tuple_from_iter([
        glib::Variant::from(size),
        glib::Variant::from(size),
        bytes_var,
    ]);
    glib::Variant::array_from_iter_with_type(ty, [tuple])
}

fn build_menu_layout(items: &[TrayMenuItem]) -> glib::Variant {
    let empty_props: HashMap<String, glib::Variant> = HashMap::new();
    let children: Vec<glib::Variant> = items
        .iter()
        .map(|it| {
            let mut props: HashMap<String, glib::Variant> = HashMap::new();
            if it.separator {
                props.insert("type".into(), glib::Variant::from("separator"));
            } else {
                props.insert("label".into(), glib::Variant::from(it.label.as_str()));
                props.insert("enabled".into(), glib::Variant::from(it.enabled));
                props.insert("visible".into(), glib::Variant::from(true));
            }
            let sub = glib::Variant::array_from_iter_with_type(
                glib::VariantTy::VARIANT,
                std::iter::empty::<glib::Variant>(),
            );
            let node = glib::Variant::tuple_from_iter([
                glib::Variant::from(it.id),
                glib::Variant::from(props),
                sub,
            ]);
            glib::Variant::from(&node)
        })
        .collect();
    let child_arr = glib::Variant::array_from_iter_with_type(glib::VariantTy::VARIANT, children);
    glib::Variant::tuple_from_iter([
        glib::Variant::from(0i32),
        glib::Variant::from(empty_props),
        child_arr,
    ])
}

impl Tray {
    pub fn new(
        app_bus: Option<gio::DBusConnection>,
        power: bool,
        on_activate: impl Fn(i32, i32) + 'static,
    ) -> Self {
        let service = format!(
            "{ITEM_IFACE}-{}-{}",
            std::process::id(),
            INSTANCES.fetch_add(1, Ordering::Relaxed)
        );
        let title = if power {
            tr("CorePilot 电源管理", "CorePilot Power").to_string()
        } else {
            "CorePilot".to_string()
        };
        let state = Rc::new(RefCell::new(TrayState {
            power,
            service: service.clone(),
            available: false,
            title: title.clone(),
            tooltip_body: String::new(),
            icon_name: if power { POWER_ICON.into() } else { ICON_APP.into() },
            badge_num: None,
            badge_alert: false,
            revision: 1,
            menu_items: Vec::new(),
            actions: HashMap::new(),
        }));

        let bus = if power {
            gio::dbus_address_get_for_bus_sync(gio::BusType::Session, gio::Cancellable::NONE)
                .ok()
                .and_then(|addr| {
                    gio::DBusConnection::for_address_sync(
                        &addr,
                        gio::DBusConnectionFlags::AUTHENTICATION_CLIENT
                            | gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION,
                        None,
                        gio::Cancellable::NONE,
                    )
                    .ok()
                })
        } else {
            app_bus
        };

        let reg_ids = Rc::new(RefCell::new(Vec::new()));
        let owner_id = Rc::new(RefCell::new(None));
        let unwatch_cb: Rc<RefCell<Option<Box<dyn FnOnce()>>>> = Rc::new(RefCell::new(None));

        if let Some(ref conn) = bus
            && !conn.is_closed()
            && let Ok(node_info) = gio::DBusNodeInfo::for_xml(SNI_XML)
        {
            let on_act = Rc::new(on_activate);

            // Register StatusNotifierItem
            if let Some(iface) = node_info.lookup_interface(ITEM_IFACE) {
                let st_call = state.clone();
                let act_cb = on_act.clone();
                let st_prop = state.clone();
                let reg = conn
                    .register_object(ITEM_PATH, &iface)
                    .method_call(move |_conn, _sender, _path, _iface, method, params, inv| {
                        match method {
                            "Activate" | "SecondaryActivate" => {
                                let x = params.child_value(0).get::<i32>().unwrap_or(0);
                                let y = params.child_value(1).get::<i32>().unwrap_or(0);
                                act_cb(x, y);
                            }
                            _ => {}
                        }
                        let _ = &st_call;
                        inv.return_value(None);
                    })
                    .property(move |_conn, _sender, _path, _iface, prop| {
                        let st = st_prop.borrow();
                        let empty_pix = render_badge_pixmap(None, false);
                        match prop {
                            "Category" => glib::Variant::from(if st.power { "Hardware" } else { "ApplicationStatus" }),
                            "Id" => glib::Variant::from(if st.power { POWER_ID } else { ICON_APP }),
                            "Title" => glib::Variant::from(st.title.as_str()),
                            "Status" => glib::Variant::from("Active"),
                            "WindowId" => glib::Variant::from(0i32),
                            "IconName" => glib::Variant::from(if st.badge_num.is_some() { "" } else { st.icon_name.as_str() }),
                            "IconPixmap" => render_badge_pixmap(st.badge_num, st.badge_alert),
                            "IconThemePath" | "OverlayIconName" | "AttentionIconName" | "AttentionMovieName" => {
                                glib::Variant::from("")
                            }
                            "OverlayIconPixmap" | "AttentionIconPixmap" => empty_pix,
                            "ToolTip" => glib::Variant::tuple_from_iter([
                                glib::Variant::from(st.icon_name.as_str()),
                                empty_pix,
                                glib::Variant::from(st.title.as_str()),
                                glib::Variant::from(st.tooltip_body.as_str()),
                            ]),
                            "ItemIsMenu" => glib::Variant::from(false),
                            "Menu" => glib::Variant::parse(Some(glib::VariantTy::OBJECT_PATH), &format!("'{MENU_PATH}'")).unwrap(),
                            _ => glib::Variant::from(""),
                        }
                    })
                    .build();
                if let Ok(id) = reg {
                    reg_ids.borrow_mut().push(id);
                }
            }

            // Register dbusmenu
            if let Some(iface) = node_info.lookup_interface(MENU_IFACE) {
                let st_call = state.clone();
                let reg = conn
                    .register_object(MENU_PATH, &iface)
                    .method_call(move |_conn, _sender, _path, _iface, method, params, inv| {
                        match method {
                            "GetLayout" => {
                                let st = st_call.borrow();
                                let layout = build_menu_layout(&st.menu_items);
                                let ret = glib::Variant::tuple_from_iter([
                                    glib::Variant::from(st.revision),
                                    layout,
                                ]);
                                inv.return_value(Some(&ret));
                            }
                            "GetGroupProperties" => {
                                let empty = glib::Variant::array_from_iter_with_type(
                                    glib::VariantTy::new("(ia{sv})").unwrap(),
                                    std::iter::empty::<glib::Variant>(),
                                );
                                inv.return_value(Some(&glib::Variant::tuple_from_iter([empty])));
                            }
                            "GetProperty" => {
                                inv.return_value(Some(&glib::Variant::tuple_from_iter([
                                    glib::Variant::from(&glib::Variant::from("")),
                                ])));
                            }
                            "AboutToShow" => {
                                inv.return_value(Some(&glib::Variant::tuple_from_iter([
                                    glib::Variant::from(false),
                                ])));
                            }
                            "Event" => {
                                let id = params.child_value(0).get::<i32>().unwrap_or(0);
                                let ev = params.child_value(1).get::<String>().unwrap_or_default();
                                if ev == "clicked" {
                                    let cb = st_call.borrow().actions.get(&id).cloned();
                                    if let Some(f) = cb {
                                        f();
                                    }
                                }
                                inv.return_value(None);
                            }
                            _ => inv.return_value(None),
                        }
                    })
                    .property(|_conn, _sender, _path, _iface, prop| match prop {
                        "Version" => glib::Variant::from(3u32),
                        "TextDirection" => glib::Variant::from("ltr"),
                        "Status" => glib::Variant::from("normal"),
                        "IconThemePath" => glib::Variant::from(Vec::<String>::new()),
                        _ => glib::Variant::from(""),
                    })
                    .build();
                if let Ok(id) = reg {
                    reg_ids.borrow_mut().push(id);
                }
            }

            let st_own = state.clone();
            let w_slot = unwatch_cb.clone();
            let oid = gio::bus_own_name_on_connection(
                conn,
                &service,
                gio::BusNameOwnerFlags::DO_NOT_QUEUE,
                move |c, name| {
                    let st_w = st_own.clone();
                    let svc_name = name.to_string();
                    let st_v = st_own.clone();
                    let wid = gio::bus_watch_name_on_connection(
                        &c,
                        WATCHER_NAME,
                        gio::BusNameWatcherFlags::NONE,
                        move |conn_w, _n, _owner| {
                            let st_reg = st_w.clone();
                            conn_w.call(
                                Some(WATCHER_NAME),
                                WATCHER_PATH,
                                WATCHER_NAME,
                                "RegisterStatusNotifierItem",
                                Some(&glib::Variant::tuple_from_iter([glib::Variant::from(svc_name.as_str())])),
                                None,
                                gio::DBusCallFlags::NONE,
                                2000,
                                gio::Cancellable::NONE,
                                move |res| {
                                    st_reg.borrow_mut().available = res.is_ok();
                                },
                            );
                        },
                        move |_conn_w, _n| {
                            st_v.borrow_mut().available = false;
                        },
                    );
                    *w_slot.borrow_mut() = Some(Box::new(move || gio::bus_unwatch_name(wid)));
                },
                |_c, _n| {},
            );
            *owner_id.borrow_mut() = Some(oid);
        }

        Self { bus, state, reg_ids, owner_id, unwatch_cb }
    }

    pub fn available(&self) -> bool {
        self.state.borrow().available
    }

    pub fn update(&self, tooltip: &str, badge_num: Option<i32>, alert: bool) {
        let mut icon_changed = false;
        let mut tip_changed = false;
        {
            let mut st = self.state.borrow_mut();
            if st.badge_num != badge_num || st.badge_alert != alert {
                st.badge_num = badge_num;
                st.badge_alert = alert;
                icon_changed = true;
            }
            if st.tooltip_body != tooltip {
                st.tooltip_body = tooltip.to_string();
                tip_changed = true;
            }
        }
        if let Some(ref conn) = self.bus
            && !conn.is_closed()
        {
            if icon_changed {
                let _ = conn.emit_signal(None, ITEM_PATH, ITEM_IFACE, "NewIcon", None);
            }
            if tip_changed {
                let _ = conn.emit_signal(None, ITEM_PATH, ITEM_IFACE, "NewToolTip", None);
            }
        }
    }

    pub fn set_menu(&self, items: Vec<TrayMenuItem>) {
        let rev = {
            let mut st = self.state.borrow_mut();
            st.actions.clear();
            for it in &items {
                if let Some(ref act) = it.action {
                    st.actions.insert(it.id, act.clone());
                }
            }
            st.menu_items = items;
            st.revision = st.revision.wrapping_add(1);
            st.revision
        };
        if let Some(ref conn) = self.bus
            && !conn.is_closed()
        {
            let _ = conn.emit_signal(
                None,
                MENU_PATH,
                MENU_IFACE,
                "LayoutUpdated",
                Some(&glib::Variant::tuple_from_iter([
                    glib::Variant::from(rev),
                    glib::Variant::from(0i32),
                ])),
            );
        }
    }

    pub fn close(&self) {
        if let Some(unwatch) = self.unwatch_cb.borrow_mut().take() {
            unwatch();
        }
        if let Some(oid) = self.owner_id.borrow_mut().take() {
            gio::bus_unown_name(oid);
        }
        if let Some(ref conn) = self.bus {
            for rid in self.reg_ids.borrow_mut().drain(..) {
                let _ = conn.unregister_object(rid);
            }
        }
        self.state.borrow_mut().available = false;
    }
}
