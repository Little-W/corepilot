// SPDX-License-Identifier: GPL-3.0-only

use corepilot_client::i18n::tr;
use gtk4::{self as gtk, pango, prelude::*};
use libadwaita::{self as adw, prelude::*};
use serde_json::{Map, Value};
use std::{cell::Cell, rc::Rc};

const DOMAINS: [(&str, &str, &str); 4] = [
    ("core", "处理器核心", "CPU cores"),
    ("cache", "高速缓存", "Cache"),
    ("gpu", "集成显卡", "Integrated GPU"),
    ("uncore", "系统代理", "System agent"),
];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum State {
    Available,
    Locked,
    Disabled,
    ReadOnly,
    Partial,
    #[default]
    Unknown,
}

impl State {
    fn label(self) -> &'static str {
        match self {
            Self::Available => tr("可用", "Available"),
            Self::Locked => tr("已锁定", "Locked"),
            Self::Disabled => tr("未启用", "Disabled"),
            Self::ReadOnly => tr("当前不可调", "Not adjustable"),
            Self::Partial => tr("部分可用", "Partly available"),
            Self::Unknown => tr("未知", "Unknown"),
        }
    }

    fn css(self) -> &'static str {
        match self {
            Self::Available => "badge-ok",
            Self::Locked | Self::ReadOnly => "badge-lock",
            Self::Disabled | Self::Partial => "badge-warn",
            Self::Unknown => "badge-info",
        }
    }
}

#[derive(Clone, Copy, Default)]
struct Settings {
    turbo: State,
    ratios: State,
    speed_shift: Option<bool>,
    epp: State,
    offsets: [State; 4],
}

impl Settings {
    fn read(data: &Map<String, Value>) -> Self {
        let locks = data.get("locked").and_then(Value::as_array);
        let locked = |key: &str| locks.is_some_and(|values| includes(values, key));
        let turbo = match data.get("turbo").and_then(Value::as_bool) {
            _ if locked("turbo") => State::Locked,
            Some(true) => State::Available,
            Some(false) => State::Disabled,
            None => State::Unknown,
        };
        let valid_ratios = |name: &str| {
            data.get(name)
                .and_then(Value::as_array)
                .is_some_and(|values| {
                    values.len() == 8
                        && values
                            .iter()
                            .all(|v| v.as_u64().is_some_and(|v| (8..=127).contains(&v)))
                })
        };
        let ratios = if locked("ratios") {
            State::ReadOnly
        } else if locks.is_some() && valid_ratios("ratios") && valid_ratios("ratio_limits") {
            State::Available
        } else {
            State::Unknown
        };
        let controls = [
            (
                "epp",
                data.get("epp")
                    .and_then(Value::as_str)
                    .is_some_and(|name| !name.is_empty()),
            ),
            (
                "epp_value",
                data.get("epp_value")
                    .and_then(Value::as_u64)
                    .is_some_and(|value| value <= 255),
            ),
        ];
        let epp = if controls
            .iter()
            .any(|&(key, available)| available && !locked(key))
        {
            State::Available
        } else if controls.iter().any(|&(key, _)| locked(key)) {
            State::Locked
        } else {
            State::Unknown
        };

        let offsets = DOMAINS.map(|(key, _, _)| {
            if locked("offsets") {
                return State::Locked;
            }
            let mode = data
                .get("voltage_modes")
                .and_then(|modes| modes.get(key))
                .and_then(Value::as_str);
            let offset = data
                .get("offsets")
                .and_then(|offsets| offsets.get(key))
                .and_then(Value::as_f64);
            let domain_locks = data.get("voltage_locked").and_then(Value::as_array);
            match (mode, offset, domain_locks) {
                (Some("override"), _, _) => State::ReadOnly,
                (_, Some(_), Some(locks)) if includes(locks, key) => State::ReadOnly,
                (Some("adaptive"), Some(_), Some(_)) => State::Available,
                _ => State::Unknown,
            }
        });
        Self {
            turbo,
            ratios,
            epp,
            offsets,
            speed_shift: data.get("speed_shift").and_then(Value::as_bool),
        }
    }
}

fn includes(values: &[Value], key: &str) -> bool {
    values.iter().any(|value| value.as_str() == Some(key))
}

#[derive(Clone, Copy, Default)]
struct Registers {
    oc_lock: Option<bool>,
    hwp_enabled: Option<bool>,
}

impl Registers {
    fn read(summary: Option<&Map<String, Value>>) -> Self {
        let flag = |key: &str| {
            summary
                .and_then(|values| values.get(key))
                .and_then(Value::as_bool)
        };
        Self {
            oc_lock: flag("oc_lock"),
            hwp_enabled: flag("hwp_enabled"),
        }
    }
}

fn effective_states(settings: Settings, registers: Registers) -> ([State; 4], [State; 4]) {
    let oc_locked = registers.oc_lock == Some(true);
    let ratios = if oc_locked {
        State::Locked
    } else {
        settings.ratios
    };
    let epp = match settings.speed_shift.or(registers.hwp_enabled) {
        Some(false) => State::Disabled,
        Some(true) => settings.epp,
        None => State::Unknown,
    };
    let offsets = if oc_locked {
        [State::Locked; 4]
    } else {
        settings.offsets
    };
    let voltage = if offsets.iter().all(|&state| state == offsets[0]) {
        offsets[0]
    } else if offsets.contains(&State::Available) {
        State::Partial
    } else if offsets.contains(&State::Unknown) {
        State::Unknown
    } else {
        State::ReadOnly
    };
    ([settings.turbo, ratios, epp, voltage], offsets)
}

const VOLTAGE_ZH: &str = "若 BIOS 提供 OverClocking Feature，请按厂商说明启用。电压域须采用自适应模式（Adaptive）。Overclocking Lock（OC Lock）生效时，系统无法调整电压偏移。";
const VOLTAGE_EN: &str = "If the BIOS exposes OverClocking Feature, follow the vendor’s instructions to enable it. Voltage domains must use Adaptive mode. Overclocking Lock (OC Lock) blocks runtime voltage offsets.";

#[derive(Clone)]
pub(super) struct TuningGuide {
    settings: Rc<Cell<Settings>>,
    registers: Rc<Cell<Registers>>,
    badges: [gtk::Label; 4],
    voltage: adw::ActionRow,
}

impl TuningGuide {
    pub(super) fn new(body: &gtk::Box) -> Self {
        let group = adw::PreferencesGroup::new();
        let expander = adw::ExpanderRow::builder()
            .title(tr(
                "电压与频率调校条件",
                "Voltage and frequency tuning requirements",
            ))
            .subtitle(tr(
                "根据本机寄存器和系统调校接口显示可用状态",
                "Availability based on hardware registers and system controls",
            ))
            .use_markup(false)
            .expanded(true)
            .build();

        let rows = [
            (
                tr("Intel 睿频", "Intel Turbo Boost"),
                tr(
                    "在 BIOS 中启用 Intel Turbo Boost（Turbo Mode），并在 Linux 中允许睿频。若 BIOS 将睿频选项与 Intel SpeedStep 联动，请保留 SpeedStep 启用。",
                    "Enable Intel Turbo Boost (Turbo Mode) in BIOS and allow turbo in Linux. Keep Intel SpeedStep enabled if the BIOS links it to the Turbo Mode option.",
                ),
            ),
            (
                tr("睿频倍率上限", "Turbo ratio limits"),
                tr(
                    "启用睿频后，处理器和固件还须允许调整 Turbo Ratio Limit。可在“处理器频率”页查看不同活跃核心数量下的倍率上限。",
                    "Enable Turbo Boost. The processor and firmware must also allow changes to Turbo Ratio Limit. See Processor speed for limits by active core count.",
                ),
            ),
            (
                tr("Speed Shift 与能效偏好（EPP）", "Speed Shift and energy preference (EPP)"),
                tr(
                    "启用 Intel Speed Shift Technology（HWP）。EPP 还需要 Linux 的 Intel P-state 驱动提供接口。Intel SpeedStep 单独控制传统的动态调频。",
                    "Enable Intel Speed Shift Technology (HWP). EPP also requires support from the Linux Intel P-state driver. Intel SpeedStep governs legacy frequency scaling.",
                ),
            ),
            (tr("电压偏移", "Voltage offsets"), tr(VOLTAGE_ZH, VOLTAGE_EN)),
        ].map(|(title, subtitle)| {
            let row = adw::ActionRow::builder().title(title).subtitle(subtitle).use_markup(false).build();
            let badge = gtk::Label::builder()
                .valign(gtk::Align::Center)
                .css_classes(["caption"])
                .build();
            row.add_suffix(&badge);
            expander.add_row(&row);
            (row, badge)
        });
        let note = gtk::Label::builder()
            .label(tr(
                "部分 IFR 选项可能不会出现在 BIOS 菜单中。CFG Lock 控制处理器封装的 C 状态配置。",
                "Some IFR options may be hidden in the BIOS menu. CFG Lock controls package C-state configuration.",
            ))
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(pango::WrapMode::WordChar)
            .css_classes(["caption", "dim-label"])
            .margin_top(5)
            .build();
        group.add(&expander);
        group.add(&note);
        body.append(&group);

        let guide = Self {
            settings: Rc::default(),
            registers: Rc::default(),
            voltage: rows[3].0.clone(),
            badges: rows.map(|(_, badge)| badge),
        };
        guide.refresh();
        guide
    }

    pub(super) fn update_settings(&self, data: &Map<String, Value>) {
        self.settings.set(Settings::read(data));
        if data.is_empty() {
            self.registers.set(Registers::default());
        }
        self.refresh();
    }

    pub(super) fn update_registers(&self, summary: Option<&Map<String, Value>>) {
        self.registers.set(Registers::read(summary));
        self.refresh();
    }

    fn refresh(&self) {
        let (states, offsets) = effective_states(self.settings.get(), self.registers.get());
        for (badge, state) in self.badges.iter().zip(states) {
            badge.set_label(state.label());
            badge.set_css_classes(&["caption", state.css()]);
        }
        let domains = DOMAINS
            .iter()
            .zip(offsets)
            .map(|(&(_, zh, en), state)| format!("{} {}", tr(zh, en), state.label()))
            .collect::<Vec<_>>()
            .join(" · ");
        self.voltage
            .set_subtitle(&format!("{}\n{domains}", tr(VOLTAGE_ZH, VOLTAGE_EN)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn tuning_detects_capabilities_independently() {
        let value = json!({
            "turbo": true, "speed_shift": true, "epp": "performance", "epp_value": 0,
            "ratios": [46,46,46,46,46,46,46,46],
            "ratio_limits": [50,50,49,49,49,48,47,46],
            "offsets": {"core": -75.1953125, "cache": 0.0, "gpu": 0.0, "uncore": 0.0},
            "voltage_modes": {"core": "adaptive", "cache": "adaptive", "gpu": "adaptive", "uncore": "adaptive"},
            "locked": ["mmio_tau2"], "voltage_locked": []
        });
        let settings = Settings::read(value.as_object().unwrap());
        let flags = json!({"cfg_lock": true, "oc_lock": false, "hwp_enabled": true});
        let regs = Registers::read(flags.as_object());
        assert_eq!(
            effective_states(settings, regs),
            ([State::Available; 4], [State::Available; 4])
        );
        let locked = Registers {
            oc_lock: Some(true),
            ..regs
        };
        assert_eq!(
            effective_states(settings, locked),
            (
                [
                    State::Available,
                    State::Locked,
                    State::Available,
                    State::Locked
                ],
                [State::Locked; 4]
            )
        );
    }

    #[test]
    fn tuning_distinguishes_unread_domains_and_disabled_features() {
        let data = json!({
            "turbo": false, "speed_shift": false, "epp": "performance", "locked": ["ratios"],
            "offsets": {"core": -10.0, "cache": 0.0, "gpu": 0.0},
            "voltage_modes": {"core": "adaptive", "cache": "override", "gpu": "adaptive"},
            "voltage_locked": ["gpu", "uncore"]
        });
        let (states, offsets) = effective_states(
            Settings::read(data.as_object().unwrap()),
            Registers::default(),
        );
        assert_eq!(
            states,
            [
                State::Disabled,
                State::ReadOnly,
                State::Disabled,
                State::Partial
            ]
        );
        assert_eq!(
            offsets,
            [
                State::Available,
                State::ReadOnly,
                State::ReadOnly,
                State::Unknown
            ]
        );
        assert_eq!(
            effective_states(Settings::default(), Registers::default()),
            ([State::Unknown; 4], [State::Unknown; 4])
        );
    }
}
