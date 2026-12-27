// SPDX-License-Identifier: GPL-3.0-only
//! NVIDIA voltage-frequency editor. LACT © 2023 Ilya Zlobintsev, MIT, see gpu/LICENSE.LACT.
use super::*;
use crate::canvas::CachedCanvas;
use monitor::{color, dot, line, text};
use std::ops::Range;

#[derive(Clone)]
struct Point {
    index: u64,
    voltage: f64,
    base_voltage: f64,
    base: i64,
    initial: i64,
    offset: i64,
}
type Draft = Vec<(i64, i64)>;
type Bounds = (f64, f64, f64, f64);

struct Model {
    points: Vec<Point>,
    initial: Draft,
    draft: Draft,
    min: i64,
    max: i64,
    supported: bool,
    range: Range<usize>,
    selection: Option<(f64, f64)>,
    undo: Vec<Draft>,
    redo: Vec<Draft>,
    locked: Option<(f64, f64)>,
}
impl Model {
    fn new(clocks: &Value) -> Option<Self> {
        let points: Vec<Point> = clocks["gpu_vf_curve"]
            .as_array()?
            .iter()
            .map(|v| {
                let voltage = v["voltage"].as_f64()?;
                let base = v["base_freq"].as_i64()?;
                let initial = v["freq"].as_i64()?;
                Some(Point {
                    index: v["index"].as_u64()?,
                    voltage,
                    base_voltage: v["base_voltage"].as_f64().unwrap_or(voltage),
                    base,
                    initial,
                    offset: v["freq_offset"].as_i64().unwrap_or(initial - base),
                })
            })
            .collect::<Option<_>>()?;
        if points.is_empty() {
            return None;
        }
        let n = points.len();
        let initial: Draft = points.iter().map(|p| (p.initial, p.offset)).collect();
        let o = &clocks["gpu_offsets"]["0"];
        let min = o["min"].as_i64();
        let max = o["max"].as_i64();
        let supported = min.is_some_and(|v| v <= 0)
            && max.is_some_and(|v| v >= 0)
            && points
                .iter()
                .map(|p| p.index)
                .collect::<std::collections::HashSet<_>>()
                .len()
                == n;
        Some(Self {
            points,
            draft: initial.clone(),
            initial,
            min: min.unwrap_or_default(),
            max: max.unwrap_or_default(),
            supported,
            range: 0..n,
            selection: None,
            undo: vec![],
            redo: vec![],
            locked: as_pair(&clocks["gpu_locked_clocks"]),
        })
    }
    fn bounds(&self) -> Bounds {
        let mut x = f64::MAX;
        let mut y = f64::MAX;
        let mut xx = 0f64;
        let mut yy = 0f64;
        for i in self.range.clone() {
            let p = &self.points[i];
            x = x.min(p.voltage.min(p.base_voltage));
            xx = xx.max(p.voltage.max(p.base_voltage));
            y = y.min(p.base.min(self.draft[i].0) as f64);
            yy = yy.max(p.base.max(self.draft[i].0) as f64);
        }
        y = y
            .min((self.points[0].base + self.min) as f64)
            .max(y - 100.)
            .max(0.);
        yy = yy
            .max((self.points.last().unwrap().base + self.max) as f64)
            .min(yy + 300.);
        (x, xx.max(x + 1.), y, yy.max(y + 1.))
    }
    fn in_selection(&self, i: usize) -> bool {
        self.selection
            .is_some_and(|(a, b)| (a.min(b)..=a.max(b)).contains(&self.points[i].voltage))
    }
    fn record(&mut self, before: Draft) {
        if before != self.draft {
            if self.undo.len() >= 60 {
                self.undo.remove(0);
            }
            self.undo.push(before);
            self.redo.clear();
        }
    }
    fn step(&mut self, forward: bool) {
        let (from, to) = if forward {
            (&mut self.redo, &mut self.undo)
        } else {
            (&mut self.undo, &mut self.redo)
        };
        if let Some(state) = from.pop() {
            to.push(std::mem::replace(&mut self.draft, state))
        }
    }
    fn set_offset(&mut self, i: usize, offset: i64) {
        let p = &self.points[i];
        let offset = offset.clamp(1 - p.base, self.max.max(1 - p.base));
        self.draft[i] = if offset == p.offset {
            self.initial[i]
        } else {
            (p.base + offset, offset)
        };
    }
    fn set_clock(&mut self, i: usize, f: i64) {
        let p = &self.points[i];
        if self.draft[i].0 != f {
            self.set_offset(i, if f == p.initial { p.offset } else { f - p.base })
        }
    }
    fn config(&self, original: &Value) -> Value {
        let mut c = if original.is_object() {
            original.clone()
        } else {
            json!({})
        };
        let existing = c.as_object().is_some_and(|o| !o.is_empty());
        for (i, p) in self.points.iter().enumerate() {
            if existing && self.initial[i] == self.draft[i] {
                continue;
            }
            c[p.index.to_string()] =
                json!({"voltage":p.voltage as i64,"clockspeed_offset":self.draft[i].1});
        }
        c
    }
}
struct Drag {
    before: Draft,
    origin: Draft,
    selection: Option<(f64, f64)>,
    x: f64,
    hit: Option<usize>,
    bounds: Bounds,
    shift: Option<bool>,
    start: i64,
    last: i64,
}
struct Canvas {
    bounds: Bounds,
    width: f64,
    height: f64,
}
impl Canvas {
    fn xy(&self, v: f64, f: f64) -> (f64, f64) {
        let (l, r, b, t) = self.bounds;
        (
            56. + self.width * (v - l) / (r - l),
            26. + self.height * (t - f) / (t - b),
        )
    }
    fn voltage(&self, x: f64) -> f64 {
        let (l, r, _, _) = self.bounds;
        (l + (x - 56.) * (r - l) / self.width).clamp(l, r)
    }
}

pub(super) struct Editor {
    pub root: gtk::Box,
    pub toggle: adw::SwitchRow,
    panel: std::rc::Weak<Panel>,
    body: gtk::Box,
    model: RefCell<Model>,
    area: CachedCanvas,
    legend: gtk::Label,
    live: gtk::Label,
    hint: gtk::Label,
    readings: Cell<(Option<f64>, Option<f64>)>,
    start: gtk::Scale,
    end: gtk::Scale,
    pick: gtk::DropDown,
    y: gtk::SpinButton,
    offset: gtk::SpinButton,
    buttons: gtk::Box,
    undo: gtk::Button,
    redo: gtk::Button,
    selection: gtk::Label,
    revert: gtk::Button,
    defaults: gtk::Button,
    actions: gtk::MenuButton,
    context: RefCell<Option<gtk::Popover>>,
    flatten_selection: gtk::Button,
    flatten: gtk::Button,
    current: Cell<usize>,
    hover: Cell<Option<usize>>,
    drag: RefCell<Option<Drag>>,
    sync: Cell<bool>,
    allowed: Cell<bool>,
    window: RefCell<Option<(adw::Window, gtk::Button)>>,
}
impl Editor {
    pub fn new(panel: &Rc<Panel>, clocks: &Value) -> Option<Rc<Self>> {
        let model = Model::new(clocks)?;
        let toggle=adw::SwitchRow::builder()
            .title(tr("启用曲线编辑", "Enable curve editing"))
            .subtitle(tr(
                "逐点调节频率，停用核心性能状态偏移。",
                "Adjust each point individually. This disables core clock offsets by performance state.",
            ))
            .build();
        let root = vbox(0);
        let body = vbox(10);
        root.append(&body);
        let head = hbox(8);
        let legend = label("", &["heading"]);
        let live = label("", &["numeric", "caption"]);
        live.set_xalign(1.);
        head.append(&legend);
        head.append(&live);
        body.append(&head);
        let area = CachedCanvas::new();
        area.set_content_height(252);
        area.set_hexpand(true);
        area.set_vexpand(true);
        area.set_focusable(true);
        area.add_css_class("card");
        let description = tr(
            "电压频率曲线，横轴为毫伏，纵轴为兆赫",
            "Voltage–frequency curve, voltage in mV on the horizontal axis and frequency in MHz on the vertical axis",
        );
        area.update_property(&[gtk::accessible::Property::Label(description)]);
        body.append(&area);
        let hint = label("", &["dim-label", "caption"]);
        body.append(&hint);
        let scale = |v| {
            let s = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0., 100., 1.);
            s.set_digits(0);
            s.set_draw_value(true);
            s.set_value_pos(gtk::PositionType::Right);
            s.set_hexpand(true);
            s.set_value(v);
            s.set_round_digits(0);
            s.set_tooltip_text(Some(tr(
                "按点数百分比调整可见电压范围",
                "Adjust the visible voltage range by percentage of points",
            )));
            s
        };
        let start = scale(30.);
        let end = scale(100.);
        let full = button(tr("全部", "Show all"), "");
        let range = hbox(8);
        range.append(&make_label(tr("可见范围（%）", "Visible range (%)"), &[]));
        range.append(&start);
        range.append(&make_label(tr("至", "to"), &[]));
        range.append(&end);
        range.append(&full);
        body.append(&range);
        let names: Vec<_> = model
            .points
            .iter()
            .map(|p| format!("#{}   {} mV", p.index, p.voltage))
            .collect();
        let pick = choice(&names.iter().map(String::as_str).collect::<Vec<_>>());
        pick.set_hexpand(true);
        let y = spin(1., 9999., 1., 0);
        let offset = spin(-9999., 9999., 0., 0);
        for s in [&y, &offset] {
            s.set_width_chars(5);
            s.set_max_width_chars(6);
        }
        y.set_tooltip_text(Some(tr(
            "选中点的目标频率，单位 MHz",
            "Target frequency of the selected point in MHz",
        )));
        offset.set_tooltip_text(Some(tr(
            "驱动设置的频率偏移，单位 MHz",
            "Driver clock offset in MHz",
        )));
        let numeric = hbox(8);
        numeric.append(&pick);
        numeric.append(&make_label(tr("频率", "Frequency"), &[]));
        numeric.append(&y);
        numeric.append(&make_label(tr("偏移", "Offset"), &[]));
        numeric.append(&offset);
        numeric.append(&make_label("MHz", &[]));
        body.append(&numeric);
        let buttons = hbox(7);
        body.append(&buttons);
        let undo = gtk::Button::builder()
            .icon_name("edit-undo-symbolic")
            .tooltip_text(tr("撤销", "Undo"))
            .build();
        let redo = gtk::Button::builder()
            .icon_name("edit-redo-symbolic")
            .tooltip_text(tr("重做", "Redo"))
            .build();
        let (menu, flatten_selection, flatten) = Self::options();
        let actions = gtk::MenuButton::builder()
            .label(tr("拉平曲线", "Flatten"))
            .popover(&menu)
            .build();
        let selection = label("", &["caption", "dim-label"]);
        let revert = button(tr("还原编辑", "Revert edits"), "");
        let defaults = button(tr("默认曲线", "Default curve"), "");
        defaults.set_tooltip_text(Some(tr(
            "将所有曲线点的频率偏移设为零",
            "Set the clock offset to zero at every point",
        )));
        buttons.append(&undo);
        buttons.append(&redo);
        buttons.append(&actions);
        buttons.append(&selection);
        buttons.append(&revert);
        buttons.append(&defaults);
        let e = Rc::new(Self {
            root,
            toggle,
            panel: Rc::downgrade(panel),
            body,
            model: RefCell::new(model),
            area,
            legend,
            live,
            hint,
            readings: Cell::new((None, None)),
            start,
            end,
            pick,
            y,
            offset,
            buttons,
            undo,
            redo,
            selection,
            revert,
            defaults,
            actions,
            context: RefCell::default(),
            flatten_selection,
            flatten,
            current: Cell::new(0),
            hover: Cell::new(None),
            drag: RefCell::default(),
            sync: Cell::new(false),
            allowed: Cell::new(true),
            window: RefCell::default(),
        });
        let weak = Rc::downgrade(&e);
        full.connect_clicked(move |_| {
            if let Some(e) = weak.upgrade() {
                e.start.set_value(0.);
                e.end.set_value(100.);
            }
        });
        e.connect();
        e.range();
        Some(e)
    }
    fn options() -> (gtk::Popover, gtk::Button, gtk::Button) {
        let options = vbox(3);
        let flatten_selection = button(tr("拉平选区", "Flatten selection"), "flat");
        let flatten = button(
            tr(
                "向右拉平至可见范围末端",
                "Flatten to the right edge of the view",
            ),
            "flat",
        );
        for b in [&flatten_selection, &flatten] {
            b.set_child(Some(&crate::style::menu_item(
                &b.label().unwrap(),
                None,
                None,
            )));
            options.append(b)
        }
        let menu = gtk::Popover::builder()
            .child(&options)
            .css_classes(["choice-menu"])
            .has_arrow(false)
            .build();
        (menu, flatten_selection, flatten)
    }
    fn close_context(&self) {
        let menu = self.context.borrow_mut().take();
        if let Some(menu) = menu {
            menu.popdown();
        }
    }
    fn open_context(self: &Rc<Self>, x: f64, y: f64) {
        if !self.editing() {
            return;
        }
        let Some(i) = self.hit(x, y) else {
            return;
        };
        self.close_context();
        self.current.set(i);
        self.hover.set(Some(i));
        self.refresh();
        let (menu, selected, right) = Self::options();
        selected.set_visible(self.flatten_selection.get_visible());
        for (button, op) in [(&selected, "selected"), (&right, "right")] {
            let weak = Rc::downgrade(self);
            button.connect_clicked(move |_| {
                if let Some(editor) = weak.upgrade() {
                    editor.action(op)
                }
            });
        }
        menu.set_parent(&self.area);
        menu.set_pointing_to(Some(&gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
        let weak = Rc::downgrade(self);
        menu.connect_closed(move |m| {
            if let Some(editor) = weak.upgrade() {
                let mut active = editor.context.borrow_mut();
                if active.as_ref() == Some(m) {
                    active.take();
                    editor.hover.set(None);
                    editor.area.invalidate();
                }
            }
            m.unparent();
        });
        *self.context.borrow_mut() = Some(menu.clone());
        menu.popup();
    }
    pub fn supported(&self) -> bool {
        self.model.borrow().supported
    }
    pub fn config(&self, original: &Value) -> Value {
        self.model.borrow().config(original)
    }
    pub fn changed(&self) -> bool {
        let m = self.model.borrow();
        m.draft != m.initial
    }
    pub fn access(&self, allowed: bool) {
        if self.allowed.replace(allowed) != allowed {
            self.update_access()
        }
    }
    fn update_access(&self) {
        if !self.editing() {
            self.finish_drag(true);
            self.model.borrow_mut().selection = None;
            self.close_context();
        }
        self.refresh()
    }
    fn editing(&self) -> bool {
        self.allowed.get() && self.toggle.is_active() && self.supported()
    }
    pub fn feed(&self, s: &Value) {
        let v = s["voltage"]["gpu"].as_f64();
        let f = s["clockspeed"]["gpu_clockspeed"].as_f64();
        let changed = self.readings.replace((v, f)) != (v, f);
        let mut items = vec![];
        if let Some(v) = v {
            items.push(format!("{v} mV"))
        }
        if let Some(f) = f {
            items.push(format!("{f} MHz"))
        }
        if let Some(i) = s["active_power_states"]["core"]["Index"].as_u64() {
            items.push(format!("P{i}"))
        }
        self.live.set_label(&if items.is_empty() {
            tr("暂无实时读数", "No live readings").to_string()
        } else {
            format!("{}  {}", tr("实时", "Live"), items.join("  ·  "))
        });
        if changed {
            self.area.invalidate();
        }
    }
    fn range(&self) {
        self.finish_drag(true);
        self.hover.set(None);
        let n = self.model.borrow().points.len();
        let a = (n as f64 * self.start.value() / 100.) as usize;
        let b = (n as f64 * self.end.value() / 100.) as usize;
        let first = a.min(b).min(n.saturating_sub(2));
        let stop = a.max(b).max(first + 2).min(n);
        let mut m = self.model.borrow_mut();
        m.range = first..stop;
        m.selection = None;
        if !m.range.contains(&self.current.get()) {
            self.current.set(first)
        }
        drop(m);
        self.refresh();
    }
    fn refresh(&self) {
        let editing = self.editing();
        let m = self.model.borrow();
        let i = self.current.get();
        self.sync.set(true);
        self.pick.set_selected(i as u32);
        if m.supported {
            let base = m.points[i].base as f64;
            self.y.set_range(1., (base + m.max as f64).max(1.));
            self.offset
                .set_range(1. - base, (m.max as f64).max(1. - base));
        }
        self.y.set_value(m.draft[i].0 as f64);
        self.offset.set_value(m.draft[i].1 as f64);
        self.sync.set(false);
        self.y.set_sensitive(editing);
        self.offset.set_sensitive(editing);
        self.buttons.set_visible(editing);
        self.undo.set_sensitive(!m.undo.is_empty());
        self.redo.set_sensitive(!m.redo.is_empty());
        self.revert.set_sensitive(m.draft != m.initial);
        let modified = m
            .points
            .iter()
            .zip(&m.draft)
            .any(|(p, (f, o))| p.base != *f || *o != 0);
        self.defaults.set_sensitive(modified);
        let count = m.range.clone().filter(|i| m.in_selection(*i)).count();
        self.flatten_selection.set_visible(count > 0);
        self.selection.set_label(&if count > 0 {
            format!("{}{count}{}", tr("已选 ", "Selected  "), tr(" 点", ""))
        } else {
            String::new()
        });
        self.legend.set_label(&format!(
            "{}   {} / {}",
            tr("电压频率曲线", "Voltage–frequency curve"),
            m.range.len(),
            m.points.len()
        ));
        let mut hint = if editing {
            tr(
                "在空白处拖选区间，拖动点调整频率。Shift 拖动整段可见曲线，右键可拉平。",
                "Drag across empty space to select a range. Drag a point to change its frequency. Shift-drag to move the visible curve. Right-click to flatten it.",
            )
        } else if m.supported && self.allowed.get() {
            tr(
                "只读预览。请在频率与功率页面启用曲线编辑。",
                "Read-only preview. Enable curve editing in Clocks and power.",
            )
        } else {
            tr("只读预览", "Read-only preview")
        }
        .to_owned();
        if modified {
            hint.push_str(tr(
                "  虚线为基础曲线。",
                "  The dashed line shows the base curve.",
            ))
        }
        if let Some((lo, hi)) = m.locked {
            hint.push_str(&format!(
                "  {} {lo} {} {hi} MHz.",
                tr("核心频率限制", "Core clock limited to"),
                tr("至", "to")
            ))
        }
        self.hint.set_label(&hint);
        self.area.invalidate();
        if let Some((_, b)) = self.window.borrow().as_ref() {
            b.set_visible(editing);
            b.set_sensitive(
                editing
                    && self
                        .panel
                        .upgrade()
                        .is_some_and(|p| p.pages.borrow().as_ref().is_some_and(Pages::dirty)),
            );
        }
    }
    fn action(&self, op: &str) {
        if !self.editing() {
            return;
        }
        self.close_context();
        self.actions.popdown();
        let mut m = self.model.borrow_mut();
        let before = m.draft.clone();
        let i = self.current.get();
        match op {
            "undo" | "redo" => m.step(op == "redo"),
            "revert" => m.draft = m.initial.clone(),
            "default" => m.draft = m.points.iter().map(|p| (p.base, 0)).collect(),
            "right" | "selected" => {
                let y = m.draft[i].0;
                for n in m.range.clone() {
                    if if op == "right" {
                        n > i
                    } else {
                        m.in_selection(n)
                    } {
                        m.set_clock(n, y)
                    }
                }
            }
            "freq" => m.set_clock(i, self.y.value_as_int() as i64),
            "offset" => m.set_offset(i, self.offset.value_as_int() as i64),
            _ => return,
        }
        if !matches!(op, "undo" | "redo") {
            m.record(before)
        }
        drop(m);
        self.refresh();
    }
    fn connect(self: &Rc<Self>) {
        for (b, op) in [
            (&self.undo, "undo"),
            (&self.redo, "redo"),
            (&self.revert, "revert"),
            (&self.defaults, "default"),
            (&self.flatten, "right"),
            (&self.flatten_selection, "selected"),
        ] {
            let weak = Rc::downgrade(self);
            b.connect_clicked(move |_| {
                if let Some(e) = weak.upgrade() {
                    e.action(op)
                }
            });
        }
        for s in [&self.start, &self.end] {
            let weak = Rc::downgrade(self);
            s.connect_value_changed(move |_| {
                if let Some(e) = weak.upgrade() {
                    e.range()
                }
            });
        }
        for (s, k) in [(&self.y, "freq"), (&self.offset, "offset")] {
            let weak = Rc::downgrade(self);
            s.connect_value_changed(move |_| {
                if let Some(e) = weak.upgrade()
                    && !e.sync.get()
                {
                    e.action(k)
                }
            });
        }
        let weak = Rc::downgrade(self);
        self.toggle.connect_active_notify(move |_| {
            if let Some(e) = weak.upgrade() {
                e.update_access()
            }
        });
        let weak = Rc::downgrade(self);
        self.pick.connect_selected_notify(move |d| {
            if let Some(e) = weak.upgrade()
                && !e.sync.get()
            {
                let i = d.selected() as usize;
                if i >= e.model.borrow().points.len() {
                    return;
                }
                if !e.model.borrow().range.contains(&i) {
                    e.start.set_value(0.);
                    e.end.set_value(100.)
                }
                e.current.set(i);
                e.refresh();
            }
        });
        let weak = Rc::downgrade(self);
        self.area.set_draw_func(move |_, c, _, _| {
            if let Some(e) = weak.upgrade() {
                e.draw(c)
            }
        });
        let motion = gtk::EventControllerMotion::new();
        let weak = Rc::downgrade(self);
        motion.connect_motion(move |_, x, y| {
            if let Some(e) = weak.upgrade()
                && e.drag.borrow().is_none()
                && e.context.borrow().is_none()
            {
                let hit = e.hit(x, y);
                let hover_changed = e.hover.replace(hit) != hit;
                let cursor = if !e.editing() {
                    "default"
                } else if hit.is_some() {
                    "ns-resize"
                } else {
                    "crosshair"
                };
                if hover_changed
                    || e.area
                        .cursor()
                        .and_then(|c| c.name())
                        .as_deref()
                        != Some(cursor)
                {
                    e.area.set_cursor_from_name(Some(cursor));
                }
                if hover_changed {
                    e.area.invalidate();
                }
            }
        });
        let weak = Rc::downgrade(self);
        motion.connect_leave(move |_| {
            if let Some(e) = weak.upgrade()
                && e.drag.borrow().is_none()
                && e.context.borrow().is_none()
                && e.hover.take().is_some()
            {
                e.area.invalidate();
            }
        });
        self.area.add_controller(motion);
        let drag = gtk::GestureDrag::builder().button(1).build();
        let weak = Rc::downgrade(self);
        drag.connect_drag_begin(move |g, x, y| {
            if let Some(e) = weak.upgrade() {
                e.close_context();
                let hit = e.hit(x, y);
                if let Some(i) = hit {
                    e.current.set(i)
                }
                if e.editing() {
                    e.area.grab_focus();
                    e.hover.set(hit);
                    e.area.set_cursor_from_name(Some(if hit.is_some() {
                        "move"
                    } else {
                        "col-resize"
                    }));
                    let mut m = e.model.borrow_mut();
                    let bounds = m.bounds();
                    *e.drag.borrow_mut() = Some(Drag {
                        before: m.draft.clone(),
                        origin: m.draft.clone(),
                        selection: m.selection,
                        x,
                        hit,
                        bounds,
                        shift: None,
                        start: 0,
                        last: 0,
                    });
                    if let Some(i) = hit {
                        if !m.in_selection(i) {
                            m.selection = None
                        }
                    } else {
                        let voltage = e.canvas().voltage(x);
                        m.selection = Some((voltage, voltage));
                    }
                    g.set_state(gtk::EventSequenceState::Claimed);
                }
                e.refresh();
            }
        });
        let weak = Rc::downgrade(self);
        drag.connect_drag_update(move |g, dx, dy| {
            if let Some(e) = weak.upgrade() {
                e.drag(
                    dx,
                    dy,
                    g.current_event_state()
                        .contains(gdk::ModifierType::SHIFT_MASK),
                )
            }
        });
        let weak = Rc::downgrade(self);
        drag.connect_drag_end(move |_, _, _| {
            if let Some(e) = weak.upgrade() {
                e.finish_drag(false)
            }
        });
        let weak = Rc::downgrade(self);
        drag.connect_cancel(move |_, _| {
            if let Some(e) = weak.upgrade() {
                e.finish_drag(true)
            }
        });
        self.area.add_controller(drag);
        let right = gtk::GestureClick::builder().button(3).build();
        let weak = Rc::downgrade(self);
        right.connect_pressed(move |_, _, x, y| {
            if let Some(e) = weak.upgrade() {
                e.open_context(x, y);
            }
        });
        self.area.add_controller(right);
        let keys = gtk::EventControllerKey::new();
        let weak = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, k, _, mods| {
            let Some(e) = weak.upgrade() else {
                return glib::Propagation::Proceed;
            };
            match k {
                gdk::Key::Escape
                    if e.drag.borrow().is_some() || e.model.borrow().selection.is_some() =>
                {
                    e.finish_drag(true);
                    e.model.borrow_mut().selection = None;
                    e.refresh()
                }
                gdk::Key::z | gdk::Key::Z
                    if e.editing() && mods.contains(gdk::ModifierType::CONTROL_MASK) =>
                {
                    e.action(if mods.contains(gdk::ModifierType::SHIFT_MASK) {
                        "redo"
                    } else {
                        "undo"
                    })
                }
                gdk::Key::Left | gdk::Key::Right if e.area.has_focus() => {
                    let r = e.model.borrow().range.clone();
                    let i = e
                        .current
                        .get()
                        .saturating_add_signed(if k == gdk::Key::Left { -1 } else { 1 })
                        .clamp(r.start, r.end - 1);
                    e.current.set(i);
                    e.refresh();
                }
                gdk::Key::Up | gdk::Key::Down if e.area.has_focus() && e.editing() => {
                    e.y.set_value(e.y.value() + if k == gdk::Key::Up { 1. } else { -1. })
                }
                _ => return glib::Propagation::Proceed,
            }
            glib::Propagation::Stop
        });
        self.body.add_controller(keys);
    }
    fn canvas(&self) -> Canvas {
        let bounds = self
            .drag
            .borrow()
            .as_ref()
            .map(|d| d.bounds)
            .unwrap_or_else(|| self.model.borrow().bounds());
        Canvas {
            bounds,
            width: (self.area.width() - 78).max(1) as f64,
            height: (self.area.height() - 60).max(1) as f64,
        }
    }
    fn hit(&self, x: f64, y: f64) -> Option<usize> {
        let c = self.canvas();
        let m = self.model.borrow();
        m.range
            .clone()
            .filter_map(|i| {
                let (a, b) = c.xy(m.points[i].voltage, m.draft[i].0 as f64);
                let (dx, dy) = ((a - x).abs(), (b - y).abs());
                (dx <= 6f64.max(c.width * 0.01) && dy <= 8f64.max(c.height * 0.03))
                    .then_some((dx, dy, i))
            })
            .min_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal))
            .map(|v| v.2)
    }
    fn drag(&self, dx: f64, dy: f64, shift: bool) {
        if !self.editing() {
            return;
        }
        let c = self.canvas();
        {
            let mut drag = self.drag.borrow_mut();
            let Some(d) = drag.as_mut() else { return };
            let mut m = self.model.borrow_mut();
            if let Some(i) = d.hit {
                let delta = (-dy * (d.bounds.3 - d.bounds.2) / c.height).round() as i64;
                if d.shift.is_some_and(|s| s != shift) {
                    d.origin = m.draft.clone();
                    d.start = d.last
                }
                d.shift = Some(shift);
                d.last = delta;
                let diff = (d.origin[i].0 + delta - d.start)
                    .clamp(1, (m.points[i].base + m.max).max(1))
                    - d.origin[i].0;
                m.draft.clone_from(&d.origin);
                for j in m.range.clone() {
                    if shift || j == i || m.in_selection(j) {
                        m.set_clock(j, d.origin[j].0 + diff)
                    }
                }
            } else {
                m.selection = Some((c.voltage(d.x), c.voltage(d.x + dx)));
            }
        }
        self.refresh();
    }
    fn finish_drag(&self, cancel: bool) {
        let Some(d) = self.drag.borrow_mut().take() else {
            return;
        };
        let mut m = self.model.borrow_mut();
        if cancel {
            m.draft = d.before;
            m.selection = d.selection
        } else if d.hit.is_some() {
            m.record(d.before)
        } else if m.selection.is_some_and(|(a, b)| a == b)
            || !m.range.clone().any(|i| m.in_selection(i))
        {
            m.selection = None
        }
        drop(m);
        self.hover.set(None);
        self.area.set_cursor_from_name(Some("default"));
        self.refresh();
    }
    fn draw(&self, c: &cairo::Context) {
        let a = self.canvas();
        let m = self.model.borrow();
        let (l, r, b, t) = a.bounds;
        let (x1, y1) = (56. + a.width, 26. + a.height);
        let ink = self.area.color();
        let accent = adw::StyleManager::default().accent_color_rgba();
        c.set_font_size(11.);
        c.set_line_width(1.);
        color(c, ink, 0.76);
        text(c, 46., 17., "MHz", 1.);
        text(c, x1, y1 + 20., "mV", 1.);
        for (horizontal, size, min, max) in [(true, a.width, l, r), (false, a.height, b, t)] {
            let interval = (max - min) / (size / if horizontal { 70. } else { 50. }).max(2.);
            let base = 10f64.powf(interval.max(1.).log10().floor());
            let step = [1., 2., 2.5, 5., 10.]
                .into_iter()
                .map(|k| k * base)
                .find(|s| *s >= interval)
                .unwrap_or(10. * base);
            for i in (min / step).ceil() as i64..=(max / step).floor() as i64 {
                let v = i as f64 * step;
                let (x, y) = a.xy(v, v);
                color(c, ink, 0.10);
                if horizontal {
                    line(c, x, 26., x, y1)
                } else {
                    line(c, 56., y, x1, y)
                }
                color(c, ink, 0.76);
                if horizontal && x < x1 - 34. {
                    text(c, x, y1 + 20., &v.to_string(), 0.5)
                }
                if !horizontal {
                    text(c, 46., y + 4., &v.to_string(), 1.)
                }
            }
        }
        color(c, ink, 0.22);
        line(c, 56., 26., 56., y1);
        line(c, 56., y1, x1, y1);
        if let Some((v, w)) = m.selection {
            color(c, accent, 0.135);
            let x = a.xy(v, 0.).0;
            c.rectangle(x, 26., a.xy(w, 0.).0 - x, a.height);
            let _ = c.fill();
        }
        if let Some((min, max)) = m.locked {
            for (f, r, g, bx) in [(min, 0.82, 0.51, 0.09), (max, 0.84, 0.27, 0.23)] {
                if (b..=t).contains(&f) {
                    let y = a.xy(l, f).1;
                    c.set_source_rgba(r, g, bx, 0.9);
                    line(c, 56., y, x1, y);
                    text(c, x1 - 5., y - 5., &f.to_string(), 1.)
                }
            }
        }
        for base in [true, false] {
            if base
                && !m
                    .range
                    .clone()
                    .any(|i| m.draft[i].1 != 0 || m.draft[i].0 != m.points[i].base)
            {
                continue;
            }
            if base {
                color(c, ink, 0.45);
                c.set_dash(&[5., 4.], 0.);
                c.set_line_width(1.5)
            } else {
                color(c, accent, 1.);
                c.set_line_width(2.)
            }
            for i in m.range.clone() {
                let p = &m.points[i];
                let (x, y) = if base {
                    a.xy(p.base_voltage, p.base as f64)
                } else {
                    a.xy(p.voltage, m.draft[i].0 as f64)
                };
                c.line_to(x, y)
            }
            let _ = c.stroke();
            c.set_dash(&[], 0.);
        }
        let (v, f) = self.readings.get();
        c.set_line_width(1.);
        color(c, ink, 0.55);
        c.set_dash(&[5., 4.], 0.);
        let x = v.filter(|v| (l..=r).contains(v)).map(|v| a.xy(v, b).0);
        let y = f.filter(|f| (b..=t).contains(f)).map(|f| a.xy(l, f).1);
        if let Some(x) = x {
            line(c, x, 26., x, y1)
        }
        if let Some(y) = y {
            line(c, 56., y, x1, y)
        }
        c.set_dash(&[], 0.);
        if let (Some(x), Some(y)) = (x, y) {
            color(c, ink, 1.);
            dot(c, x, y, 4.)
        }
        let radius = (a.width / m.range.len() as f64 * 0.32).clamp(2., 3.7);
        for i in m.range.clone() {
            let p = &m.points[i];
            let (x, y) = a.xy(p.voltage, m.draft[i].0 as f64);
            let active = v == Some(p.voltage);
            color(c, if active { ink } else { accent }, 1.);
            dot(
                c,
                x,
                y,
                if active || m.in_selection(i) {
                    radius + 1.5
                } else {
                    radius
                },
            );
        }
        let hover = self
            .drag
            .borrow()
            .as_ref()
            .and_then(|d| d.hit)
            .or(self.hover.get());
        for i in [Some(self.current.get()), hover]
            .into_iter()
            .flatten()
            .filter(|i| m.range.contains(i))
        {
            let p = &m.points[i];
            let (x, y) = a.xy(p.voltage, m.draft[i].0 as f64);
            color(c, accent, 0.2);
            dot(c, x, y, 11.);
            color(c, accent, 1.);
            dot(c, x, y, 5.);
            if Some(i) == hover {
                let s = format!(
                    "{} mV    {} MHz   ({:+})",
                    p.voltage, m.draft[i].0, m.draft[i].1
                );
                c.set_font_size(12.);
                let width = c.text_extents(&s).unwrap().width() + 22.;
                let px = (x - width / 2.).min(a.width + 75. - width).max(3.);
                let py = if y < 59. { y + 15. } else { y - 42. };
                color(c, ink, 0.95);
                for (cx, cy, start) in [
                    (px + width - 8., py + 8., -0.5),
                    (px + width - 8., py + 20., 0.),
                    (px + 8., py + 20., 0.5),
                    (px + 8., py + 8., 1.),
                ] {
                    c.arc(
                        cx,
                        cy,
                        8.,
                        start * std::f64::consts::PI,
                        (start + 0.5) * std::f64::consts::PI,
                    );
                }
                let _ = c.fill();
                let shade = if ink.red() + ink.green() + ink.blue() > 1.5 {
                    0.12
                } else {
                    1.
                };
                c.set_source_rgb(shade, shade, shade);
                text(c, px + 10., py + 18., &s, 0.);
            }
        }
    }

    pub fn present(self: &Rc<Self>) {
        if let Some((w, _)) = self.window.borrow().as_ref() {
            w.present();
            return;
        }
        let Some(win) = self.root.root().and_downcast::<gtk::Window>() else {
            return;
        };
        self.finish_drag(true);
        self.root.remove(&self.body);
        let editor = adw::Window::builder()
            .transient_for(&win)
            .modal(true)
            .destroy_with_parent(true)
            .default_width(1100)
            .default_height(700)
            .title(tr("电压频率曲线编辑器", "Voltage–frequency curve editor"))
            .build();
        let view = adw::ToolbarView::new();
        let header = adw::HeaderBar::new();
        let try_btn = button(tr("试用设置", "Try settings"), "suggested-action");
        header.pack_end(&try_btn);
        view.add_top_bar(&header);
        let content = vbox(10);
        content.set_margin_top(12);
        content.set_margin_start(18);
        content.set_margin_end(18);
        content.set_margin_bottom(18);
        let warning = label(
            tr(
                "此功能依赖 NVIDIA 未公开的驱动接口。试用前请保存工作。",
                "This feature uses an undocumented NVIDIA driver interface. Save your work before trying the settings.",
            ),
            &["caption", "warning"],
        );
        warning.set_halign(gtk::Align::Center);
        content.append(&warning);
        content.append(&self.body);
        let sc = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .child(&content)
            .build();
        view.set_content(Some(&sc));
        editor.set_content(Some(&view));
        let weak = Rc::downgrade(self);
        editor.connect_close_request(move |_| {
            if let Some(e) = weak.upgrade() {
                e.close()
            }
            glib::Propagation::Stop
        });
        let weak = Rc::downgrade(self);
        try_btn.connect_clicked(move |_| {
            if let Some(e) = weak.upgrade()
                && e.editing()
                && let Some(p) = e.panel.upgrade()
            {
                e.close();
                p.try_settings()
            }
        });
        *self.window.borrow_mut() = Some((editor.clone(), try_btn));
        self.refresh();
        editor.present();
    }
    pub fn close(&self) {
        self.close_context();
        let Some((w, _)) = self.window.borrow_mut().take() else {
            return;
        };
        self.finish_drag(true);
        if let Some(p) = self.body.parent().and_downcast::<gtk::Box>() {
            p.remove(&self.body)
        }
        self.root.append(&self.body);
        w.destroy();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preserve_driver_rounding_and_partial_configuration() {
        let mut m = Model::new(
            &json!({"gpu_offsets":{"0":{"min":-100,"max":100}},"gpu_vf_curve":[
                {"index":9,"base_freq":1780,"freq":1800,"freq_offset":27,"voltage":850},
                {"index":11,"base_freq":1790,"freq":1800,"freq_offset":17,"voltage":865}
            ]}),
        )
        .unwrap();
        let before = m.draft.clone();
        m.set_clock(0, 2000);
        m.record(before);
        assert_eq!(m.draft[0], (1880, 100));
        m.step(false);
        assert_eq!(m.draft[0], (1800, 27));
        m.step(true);
        m.set_clock(0, 1800);
        assert_eq!(m.draft[0].1, 27);
        let original = json!({"9":{"clockspeed_offset":27,"voltage":850}});
        assert_eq!(m.config(&original), original);
        m.set_clock(1, 1920);
        assert_eq!(m.config(&original)["11"]["clockspeed_offset"], 100);
    }
}
