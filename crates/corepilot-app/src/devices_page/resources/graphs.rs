// SPDX-License-Identifier: GPL-3.0-only

use crate::canvas::CachedCanvas;
use crate::devices_page::specs::{SharedGpuReadings, size};
use corepilot_client::i18n::tr;
use gtk4 as gtk;
use gtk4::{cairo, gdk, glib, prelude::*};
use serde_json::Value;
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;
use std::time::{Duration, Instant};

const HISTORY_SPAN: Duration = Duration::from_secs(60);
const MAX_SAMPLES: usize = 512;
const MAX_SAMPLE_GAP: Duration = Duration::from_secs(10);

#[derive(Default)]
pub(super) struct History {
    samples: VecDeque<(Instant, SharedGpuReadings)>,
    bottom_choice: Option<u32>,
}

impl History {
    pub fn push(&mut self, at: Instant, readings: SharedGpuReadings) {
        self.samples.push_back((at, readings));
        while self.samples.len() > MAX_SAMPLES
            || self
                .samples
                .front()
                .is_some_and(|(time, _)| at.duration_since(*time) > HISTORY_SPAN)
        {
            self.samples.pop_front();
        }
    }

    pub fn latest(&self) -> SharedGpuReadings {
        self.samples
            .back()
            .map(|(_, sample)| *sample)
            .unwrap_or_default()
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Clocks,
    Memory,
}

impl Kind {
    fn from_label(label: &gtk::Label) -> Option<Self> {
        let caption = label.label();
        [
            ("Clock speed over ", Self::Clocks),
            ("Memory usage over ", Self::Memory),
            ("Dedicated and shared memory usage over ", Self::Memory),
        ]
        .into_iter()
        .find_map(|(text, kind)| {
            (caption.trim() == text.trim() || caption.trim() == glib::dgettext(None, text).trim())
                .then_some(kind)
        })
    }

    fn title(self) -> &'static str {
        match self {
            Self::Clocks => tr("最近 60 秒的核心频率", "Core frequency over 60 seconds"),
            Self::Memory => tr(
                "最近 60 秒的共享显存用量（估算）",
                "Estimated shared GPU memory over 60 seconds",
            ),
        }
    }

    fn scale(self, history: &History) -> f64 {
        let peak = history.samples.iter().fold(0.0_f64, |peak, (_, sample)| {
            let observed = match self {
                Self::Clocks => sample
                    .actual
                    .into_iter()
                    .chain(sample.requested)
                    .chain(sample.maximum)
                    .reduce(f64::max),
                Self::Memory => sample.used,
            };
            peak.max(observed.unwrap_or(0.0))
        });
        let step = match self {
            Self::Clocks => 100.0,
            Self::Memory => 16.0,
        };
        (peak / step).ceil().max(1.0) * step
    }

    fn scale_label(self, scale: f64) -> String {
        match self {
            Self::Clocks => format!("{scale:.0} MHz"),
            Self::Memory => size(&Value::from(scale * 1_048_576.0)),
        }
    }
}

type Trace = fn(&SharedGpuReadings) -> Option<f64>;

pub(super) struct GpuGraph {
    page: gtk::Widget,
    color_handler: Option<glib::SignalHandlerId>,
    map_handler: Option<glib::SignalHandlerId>,
    native_caption: gtk::Label,
    handler: Option<glib::SignalHandlerId>,
    container: gtk::Box,
    plot: gtk::Box,
    drawing: CachedCanvas,
    axis: gtk::Label,
    kind: Rc<Cell<Option<Kind>>>,
    selector: Option<(gtk::Box, gtk::DropDown)>,
    visibility_handler: Option<glib::SignalHandlerId>,
    shown_from_hidden: Rc<Cell<bool>>,
    native: gtk::Widget,
    native_was_visible: bool,
    header: gtk::Widget,
    header_was_visible: bool,
}

impl GpuGraph {
    pub fn new(
        container: gtk::Widget,
        native_caption: gtk::Widget,
        native: gtk::Widget,
        page: &gtk::Widget,
        selector_parent: Option<gtk::Box>,
        history: Rc<RefCell<History>>,
    ) -> Option<Self> {
        let container = container.downcast::<gtk::Box>().ok()?;
        let native_caption = native_caption.downcast::<gtk::Label>().ok()?;
        let header = native_caption.parent()?;
        if [native.parent(), header.parent()]
            .iter()
            .any(|parent| parent.as_ref() != Some(container.upcast_ref()))
        {
            return None;
        }

        let plot = gtk::Box::new(gtk::Orientation::Vertical, 0);
        plot.set_vexpand(true);
        let caption = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let title = gtk::Label::builder()
            .xalign(0.0)
            .hexpand(true)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .css_classes(["caption"])
            .build();
        let axis = gtk::Label::builder().css_classes(["caption"]).build();
        axis.set_tooltip_text(Some(tr("图表纵轴上限", "Chart scale maximum")));
        let legend = gtk::Label::builder()
            .label(tr(
                "实线：实际 · 虚线：请求",
                "Solid: Actual · Dashed: Requested",
            ))
            .css_classes(["caption", "dim-label"])
            .build();
        caption.append(&title);
        caption.append(&legend);
        caption.append(&axis);
        plot.append(&caption);
        let drawing = CachedCanvas::new();
        drawing.set_content_height(native.height_request().max(35));
        drawing.set_content_width(native.width_request().max(50));
        drawing.set_hexpand(true);
        drawing.set_vexpand(true);
        drawing.add_css_class("corepilot-gpu-history");
        plot.append(&drawing);
        container.insert_child_after(&plot, Some(&native));

        let native_was_visible = native.get_visible();
        let header_was_visible = header.get_visible();
        let kind = Rc::new(Cell::new(None));
        let has_base_color = page.find_property("base-color").is_some();
        let initial_color = if has_base_color {
            page.property::<gdk::RGBA>("base-color")
        } else {
            gdk::RGBA::new(0.54, 0.36, 0.8, 1.0)
        };
        let color = Rc::new(Cell::new(initial_color));
        let color_handler = has_base_color.then(|| {
            let color = color.clone();
            let drawing = drawing.downgrade();
            page.connect_notify_local(Some("base-color"), move |page, _| {
                color.set(page.property::<gdk::RGBA>("base-color"));
                if let Some(drawing) = drawing.upgrade() {
                    drawing.invalidate();
                }
            })
        });
        drawing.set_draw_func({
            let kind = kind.clone();
            let color = color.clone();
            let history = history.clone();
            move |_, cr, width, height| {
                let Some(kind) = kind.get() else { return };
                draw(
                    cr,
                    f64::from(width),
                    f64::from(height),
                    color.get(),
                    kind,
                    &history.borrow(),
                );
            }
        });
        let map_handler = drawing.connect_map({
            let kind = kind.clone();
            let axis = axis.downgrade();
            let history = Rc::downgrade(&history);
            move |drawing| {
                if let (Some(kind), Some(axis), Some(history)) =
                    (kind.get(), axis.upgrade(), history.upgrade())
                {
                    let text = kind.scale_label(kind.scale(&history.borrow()));
                    if axis.text() != text {
                        axis.set_text(&text);
                    }
                    drawing.invalidate();
                }
            }
        });

        let update = {
            let kind = kind.clone();
            let native = native.clone();
            let header = header.clone();
            let plot = plot.clone();
            let drawing = drawing.clone();
            let axis = axis.clone();
            let history = history.clone();
            move |selected: Option<Kind>| {
                kind.set(selected);
                native.set_visible(native_was_visible && selected.is_none());
                header.set_visible(header_was_visible && selected.is_none());
                plot.set_visible(selected.is_some());
                if let Some(selected) = selected {
                    title.set_text(selected.title());
                    legend.set_visible(selected == Kind::Clocks);
                    if drawing.is_mapped() {
                        let text = selected.scale_label(selected.scale(&history.borrow()));
                        if axis.text() != text {
                            axis.set_text(&text);
                        }
                        drawing.invalidate();
                    }
                }
            }
        };
        let shown_from_hidden = Rc::new(Cell::new(false));
        let selector = selector_parent.map(|parent| {
            let combo = gtk::DropDown::from_strings(&[
                tr("资源图表", "Resource graphs"),
                tr("时钟历史", "Clock history"),
                tr("共享显存历史", "Shared memory history"),
            ]);
            combo.set_tooltip_text(Some(tr(
                "切换核显下方图表",
                "Select the integrated GPU bottom graph",
            )));
            combo.set_selected(
                history
                    .borrow()
                    .bottom_choice
                    .unwrap_or_else(|| if container.get_visible() { 0 } else { 2 }),
            );
            parent.append(&combo);
            (parent, combo)
        });
        let select = {
            let native_caption = native_caption.clone();
            let container = container.clone();
            let shown_from_hidden = shown_from_hidden.clone();
            let update = update.clone();
            let history = history.clone();
            move |index| {
                history.borrow_mut().bottom_choice = Some(index);
                let choice = match index {
                    1 => Some(Kind::Clocks),
                    2 => Some(Kind::Memory),
                    _ => None,
                };
                if choice.is_some() && !container.get_visible() {
                    shown_from_hidden.set(true);
                    container.set_visible(true);
                } else if choice.is_none() && shown_from_hidden.replace(false) {
                    container.set_visible(false);
                }
                update(choice.or_else(|| Kind::from_label(&native_caption)));
            }
        };
        if let Some((_, combo)) = &selector {
            select(combo.selected());
            combo.connect_selected_notify(move |combo| select(combo.selected()));
        } else {
            update(Kind::from_label(&native_caption));
        }
        let visibility_handler = selector.as_ref().map(|(_, combo)| {
            let combo = combo.downgrade();
            container.connect_visible_notify(move |container| {
                if !container.get_visible()
                    && let Some(combo) = combo.upgrade()
                {
                    combo.set_selected(0);
                }
            })
        });
        let combo = selector.as_ref().map(|(_, combo)| combo.downgrade());
        let handler = native_caption.connect_label_notify({
            let shown_from_hidden = shown_from_hidden.clone();
            move |caption| {
                shown_from_hidden.set(false);
                if let Some(combo) = combo.as_ref().and_then(|combo| combo.upgrade()) {
                    combo.set_selected(0);
                }
                update(Kind::from_label(caption));
            }
        });
        Some(Self {
            page: page.clone(),
            color_handler,
            map_handler: Some(map_handler),
            native_caption,
            handler: Some(handler),
            container,
            plot,
            drawing,
            axis,
            kind,
            selector,
            visibility_handler,
            shown_from_hidden,
            native,
            native_was_visible,
            header,
            header_was_visible,
        })
    }

    pub fn refresh(&self, history: &History) {
        if !self.drawing.is_mapped() {
            return;
        }
        if let Some(kind) = self.kind.get() {
            let text = kind.scale_label(kind.scale(history));
            if self.axis.text() != text {
                self.axis.set_text(&text);
            }
            self.drawing.invalidate();
        }
    }
}

impl Drop for GpuGraph {
    fn drop(&mut self) {
        if let Some(handler) = self.color_handler.take() {
            self.page.disconnect(handler);
        }
        if let Some(handler) = self.map_handler.take() {
            self.drawing.disconnect(handler);
        }
        if let Some(handler) = self.handler.take() {
            self.native_caption.disconnect(handler);
        }
        if let Some(handler) = self.visibility_handler.take() {
            self.container.disconnect(handler);
        }
        if let Some((parent, combo)) = self.selector.take() {
            parent.remove(&combo);
        }
        self.container.remove(&self.plot);
        if self.shown_from_hidden.get() {
            self.container.set_visible(false);
        }
        self.native.set_visible(self.native_was_visible);
        self.header.set_visible(self.header_was_visible);
    }
}

fn draw(
    cr: &cairo::Context,
    width: f64,
    height: f64,
    color: gdk::RGBA,
    kind: Kind,
    history: &History,
) {
    if width <= 4.0 || height <= 4.0 {
        return;
    }
    let rgb = (
        f64::from(color.red()),
        f64::from(color.green()),
        f64::from(color.blue()),
    );
    let (width, height) = (width - 4.0, height - 4.0);
    cr.translate(2.0, 2.0);
    cr.set_source_rgba(rgb.0, rgb.1, rgb.2, 0.08);
    cr.rectangle(0.0, 0.0, width, height);
    let _ = cr.fill();
    cr.set_source_rgba(rgb.0, rgb.1, rgb.2, 0.3);
    cr.set_line_width(1.0);
    for mark in 0..=6 {
        let x = width * f64::from(mark) / 6.0;
        cr.move_to(x, 0.0);
        cr.line_to(x, height);
    }
    for mark in 0..=4 {
        let y = height * f64::from(mark) / 4.0;
        cr.move_to(0.0, y);
        cr.line_to(width, y);
    }
    let _ = cr.stroke();

    let Some(&(end, _)) = history.samples.back() else {
        return;
    };
    let scale = kind.scale(history);
    let traces: &[(Trace, bool)] = match kind {
        Kind::Clocks => &[
            (|sample| sample.actual, false),
            (|sample| sample.requested, true),
        ],
        Kind::Memory => &[(|sample| sample.used, false)],
    };
    cr.set_line_width(1.6);
    for &(read, dashed) in traces {
        cr.set_dash(if dashed { &[4.0, 2.5] } else { &[] }, 0.0);
        cr.set_source_rgba(rgb.0, rgb.1, rgb.2, if dashed { 0.7 } else { 1.0 });
        let mut pending: Option<(f64, f64)> = None;
        let mut drawing = false;
        let mut last = None;
        for &(at, sample) in &history.samples {
            let value = read(&sample);
            if value.is_none() || last.is_some_and(|time| at.duration_since(time) > MAX_SAMPLE_GAP)
            {
                if drawing {
                    let _ = cr.stroke();
                    drawing = false;
                } else if let Some((x, y)) = pending.take() {
                    cr.arc(x, y, 1.4, 0.0, std::f64::consts::TAU);
                    let _ = cr.fill();
                }
                pending = None;
            }
            let Some(value) = value else {
                last = None;
                continue;
            };
            let elapsed = end.duration_since(at).as_secs_f64() / HISTORY_SPAN.as_secs_f64();
            let x = width * (1.0 - elapsed);
            let y = height * (1.0 - (value / scale).clamp(0.0, 1.0));
            if drawing {
                cr.line_to(x, y);
            } else if let Some((px, py)) = pending.take() {
                cr.move_to(px, py);
                cr.line_to(x, y);
                drawing = true;
            } else {
                pending = Some((x, y));
            }
            last = Some(at);
        }
        if drawing {
            let _ = cr.stroke();
        } else if let Some((x, y)) = pending {
            cr.arc(x, y, 1.4, 0.0, std::f64::consts::TAU);
            let _ = cr.fill();
        }
    }
}
