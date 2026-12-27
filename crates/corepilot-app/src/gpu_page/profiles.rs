// SPDX-License-Identifier: GPL-3.0-only
use super::*;

pub(super) struct SystemPolicy {
    pub group: adw::PreferencesGroup,
    lact: adw::ComboRow,
    target: adw::ComboRow,
    boost: adw::SwitchRow,
    loading: Rc<Cell<bool>>,
    keys: RefCell<Vec<String>>,
    settings: RefCell<Map<String, Value>>,
}
impl SystemPolicy {
    pub fn new(cb: impl Fn() + 'static) -> Self {
        let group = adw::PreferencesGroup::builder()
            .title(tr(
                "性能方案中的显卡设置",
                "GPU settings for performance profiles",
            ))
            .build();
        let lact = adw::ComboRow::builder()
            .title(tr("LACT 显卡方案", "LACT GPU profile"))
            .list_factory(&choice_factory(false))
            .build();
        let target = adw::ComboRow::builder()
            .title(tr(
                "NVIDIA 显卡目标温度上限",
                "NVIDIA GPU target temperature",
            ))
            .model(&gtk::StringList::new(&[
                tr("默认（85 °C）", "Default (85 °C)"),
                "87 °C",
            ]))
            .list_factory(&choice_factory(false))
            .build();
        let boost = adw::SwitchRow::builder()
            .title(tr("NVIDIA 动态加速", "NVIDIA Dynamic Boost"))
            .subtitle(tr(
                "按方案动态分配 CPU 与 GPU 之间的共享功率预算。",
                "Dynamically shifts power between the CPU and NVIDIA GPU.",
            ))
            .build();
        group.add(&lact);
        group.add(&target);
        group.add(&boost);
        group.set_visible(false);
        let loading = Rc::new(Cell::new(false));
        let cb = Rc::new(cb);
        for row in [&lact, &target] {
            let (guard, cb) = (loading.clone(), cb.clone());
            row.connect_selected_notify(move |_| {
                if !guard.get() {
                    cb()
                }
            });
        }
        let guard = loading.clone();
        boost.connect_active_notify(move |_| {
            if !guard.get() {
                cb()
            }
        });
        Self {
            group,
            lact,
            target,
            boost,
            loading,
            keys: RefCell::default(),
            settings: RefCell::default(),
        }
    }
    pub fn detach(&self) {
        if let Some(parent) = self.group.parent().and_downcast::<gtk::Box>() {
            parent.remove(&self.group)
        }
    }
    pub fn sync_profiles(&self, state: &Value) -> Option<Map<String, Value>> {
        let current = state.get("current_profile")?;
        if !(current.is_null() || current.is_string()) {
            return None;
        }
        let profile = if state["auto_switch"].as_bool()? {
            "auto".to_owned()
        } else if let Some(name) = current.as_str() {
            format!("name:{name}")
        } else {
            "default".to_owned()
        };
        let names = state["profiles"].as_object()?.keys().collect::<Vec<_>>();
        let patch = Map::from_iter([
            ("lact_current".to_owned(), current.clone()),
            ("lact_profile".to_owned(), json!(profile)),
            ("lact_profiles".to_owned(), json!(names)),
        ]);
        self.update_profiles(&patch).then_some(patch)
    }
    pub fn update_profiles(&self, patch: &Map<String, Value>) -> bool {
        if self.changes().contains_key("lact_profile") {
            return false;
        }
        let mut settings = self.settings.borrow_mut();
        if !(settings.contains_key("lact_profile") || settings.contains_key("lact_error"))
            || patch.iter().all(|(k, v)| settings.get(k) == Some(v))
        {
            return false;
        }
        settings.remove("lact_error");
        settings.extend(patch.clone());
        self.loading.set(true);
        self.load_profiles(&settings);
        self.group.set_visible(true);
        self.loading.set(false);
        true
    }
    fn load_profiles(&self, s: &Map<String, Value>) {
        let mut keys = vec!["auto".to_owned(), "default".to_owned()];
        let mut labels = vec![
            tr("自动切换", "Automatic"),
            tr("默认方案", "Default profile"),
        ];
        for name in s
            .get("lact_profiles")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            keys.push(format!("name:{name}"));
            labels.push(name);
        }
        let profile = s
            .get("lact_profile")
            .and_then(Value::as_str)
            .and_then(|v| keys.iter().position(|k| k == v));
        self.lact.set_model(Some(&gtk::StringList::new(&labels)));
        self.lact.set_selected(profile.unwrap_or_default() as u32);
        self.lact.set_sensitive(profile.is_some());
        *self.keys.borrow_mut() = keys;
    }
    pub fn load(&self, s: &Map<String, Value>) {
        self.loading.set(true);
        self.load_profiles(s);
        let temp = s.get("gpu_temp_target").and_then(Value::as_i64);
        self.target.set_selected((temp == Some(87)) as u32);
        self.target.set_visible(matches!(temp, Some(0 | 85 | 87)));
        let boost = s.get("gpu_dynamic_boost").and_then(Value::as_bool);
        self.boost.set_active(boost.unwrap_or_default());
        self.boost.set_visible(boost.is_some());
        self.group
            .set_visible(self.lact.get_sensitive() || temp.is_some() || boost.is_some());
        *self.settings.borrow_mut() = s.clone();
        self.loading.set(false);
    }
    pub fn changes(&self) -> Map<String, Value> {
        let mut patch = Map::new();
        let s = self.settings.borrow();
        let mut set = |k: &str, v: Value| {
            if let Some(old) = s.get(k)
                && !json_eq(old, &v)
            {
                patch.insert(k.into(), v);
            }
        };
        if self.lact.get_sensitive()
            && let Some(key) = self.keys.borrow().get(self.lact.selected() as usize)
        {
            set("lact_profile", json!(key));
        }
        if self.target.get_visible() {
            set(
                "gpu_temp_target",
                json!(if self.target.selected() == 1 {
                    87
                } else if s.get("gpu_temp_target") == Some(&json!(85)) {
                    85
                } else {
                    0
                }),
            );
        }
        if self.boost.get_visible() {
            set("gpu_dynamic_boost", json!(self.boost.is_active()));
        }
        patch
    }
}

fn valid_rule(v: &Value, depth: usize) -> bool {
    if depth > 12 {
        return false;
    }
    let f = &v["filter"];
    match v["type"].as_str() {
        Some("and" | "or") => f.as_array().is_some_and(|items| {
            !items.is_empty() && items.iter().all(|r| valid_rule(r, depth + 1))
        }),
        Some("gamemode") if f.is_null() => true,
        Some("gamemode" | "process") => {
            f["name"].as_str().is_some_and(|s| !s.trim().is_empty())
                && f.get("args").is_none_or(Value::is_string)
        }
        _ => false,
    }
}

struct Editor {
    panel: std::rc::Weak<Panel>,
    state: Value,
    names: gtk::DropDown,
    keys: Vec<String>,
    remove: gtk::Button,
    up: gtk::Button,
    down: gtk::Button,
    group: adw::PreferencesGroup,
    kind: gtk::DropDown,
    process: adw::EntryRow,
    args: adw::EntryRow,
    scroll: gtk::ScrolledWindow,
    buffer: gtk::TextBuffer,
    example: gtk::Label,
    hooks: gtk::Label,
}
impl Editor {
    fn current(&self) -> Option<&str> {
        self.names
            .selected()
            .checked_sub(1)
            .and_then(|i| self.keys.get(i as usize))
            .map(String::as_str)
    }
    fn choose(&self) {
        let name = self.current();
        self.group.set_visible(name.is_some());
        self.remove.set_sensitive(name.is_some());
        let i = self.names.selected() as usize;
        self.up.set_sensitive(i > 1);
        self.down.set_sensitive(i > 0 && i < self.keys.len());
        let Some(name) = name else { return };
        let rule = &self.state["profiles"][name];
        self.process
            .set_text(rule["filter"]["name"].as_str().unwrap_or_default());
        self.args
            .set_text(rule["filter"]["args"].as_str().unwrap_or_default());
        self.buffer.set_text(&if rule.is_null() {
            String::new()
        } else {
            serde_json::to_string_pretty(rule).unwrap_or_default()
        });
        self.kind.set_selected(match rule["type"].as_str() {
            None => 0,
            Some("process") => 1,
            Some("gamemode") => 2,
            _ => 3,
        });
        self.hooks.set_visible(
            self.state["profile_hooks"][name]
                .as_object()
                .is_some_and(|o| !o.is_empty()),
        );
        self.show_rule();
    }
    fn show_rule(&self) {
        let k = self.kind.selected();
        self.process.set_visible(matches!(k, 1 | 2));
        self.args.set_visible(matches!(k, 1 | 2));
        self.scroll.set_visible(k == 3);
        self.example.set_visible(k == 3);
        self.process.set_title(if k == 2 {
            tr("进程名称（可选）", "Process name (optional)")
        } else {
            tr("进程名称", "Process name")
        });
    }
    fn run(&self, op: &'static str, args: Value, selection: Option<String>) {
        let Some(p) = self.panel.upgrade() else {
            return;
        };
        let state = self.state.clone();
        let start = move |p: &Rc<Panel>| {
            if p.busy.get()
                || p.pending.borrow().is_some()
                || p.blocked.load(Ordering::Acquire)
                || !p.loaded.get()
            {
                return;
            }
            let (id, args, state, blocked, sel) = (
                p.id(),
                args.clone(),
                state.clone(),
                p.blocked.clone(),
                selection.clone(),
            );
            p.modifying.set(true);
            p.run(
                false,
                move || {
                    client::change(op, args, &state, &blocked)?;
                    client::snapshot(id)
                },
                move |p, s| p.build(s, sel.as_deref()),
            );
        };
        if p.pages.borrow().as_ref().is_some_and(Pages::dirty) {
            p.confirm(
                tr("重新读取设置", "Reload settings"),
                tr(
                    "继续将放弃尚未应用的调校设置。",
                    "Reloading will discard unapplied changes.",
                ),
                false,
                None,
                start,
            );
        } else {
            start(&p)
        }
    }
    fn action(self: &Rc<Self>, key: &str) {
        let Some(p) = self.panel.upgrade() else {
            return;
        };
        let name = self.current().map(str::to_owned);
        let display = name.as_deref().unwrap_or(tr("默认方案", "Default profile"));
        let editor = self.clone();
        match key {
            "activate" | "auto" => {
                let auto = key == "auto";
                let heading = if auto {
                    tr("自动切换显卡方案", "Switch GPU profiles automatically")
                } else {
                    tr("切换显卡方案", "Switch GPU profile")
                };
                let body = if auto {
                    tr(
                        "允许显卡服务根据已保存的条件自动切换方案？",
                        "Allow the GPU service to switch profiles using the saved rules?",
                    )
                    .into()
                } else {
                    format!(
                        "{}{}{}",
                        tr("应用", "Apply all GPU settings from “"),
                        display,
                        tr(
                            "中的所有显卡设置并关闭自动切换？",
                            "” and turn off automatic switching?"
                        ),
                    )
                };
                let selected = if auto { None } else { name };
                p.confirm(heading, &body, false, None, move |_| {
                    editor.run(
                        "set_profile",
                        json!({"name":selected,"auto_switch":auto}),
                        None,
                    )
                });
            }
            "new" | "copy" => {
                let entry = gtk::Entry::builder()
                    .placeholder_text(tr("新方案名称", "New profile name"))
                    .activates_default(true)
                    .build();
                let (title, base) = if key == "new" {
                    (tr("新建显卡方案", "New GPU profile"), json!("empty"))
                } else {
                    let source = name
                        .map(|n| json!({"profile":n}))
                        .unwrap_or(json!("default"));
                    (tr("复制所选方案", "Duplicate GPU profile"), source)
                };
                p.confirm(
                    title,
                    tr("请输入新方案名称。", "Enter a name for the new profile."),
                    false,
                    Some(entry.clone()),
                    move |p| {
                        let name = entry.text().trim().to_owned();
                        if name.is_empty()
                            || name.chars().any(char::is_control)
                            || editor.keys.contains(&name)
                        {
                            p.message(tr(
                                "请输入有效且未使用的显卡方案名称。",
                                "Enter a valid and unused GPU profile name.",
                            ));
                            return;
                        }
                        editor.run(
                            "create_profile",
                            json!({"name":name,"base":base}),
                            Some(name),
                        )
                    },
                )
            }
            "remove" if name.is_some() => {
                let question = format!(
                    "{}{}{}",
                    tr("删除方案 ", "Delete “"),
                    display,
                    tr(
                        " 及其切换条件？若该方案正在使用，显卡服务会切换到默认方案。",
                        "” and its switching rule? If this profile is active, the GPU service will switch to the default profile.",
                    )
                );
                p.confirm(
                    tr("删除显卡方案", "Delete GPU profile"),
                    &question,
                    true,
                    None,
                    move |_| editor.run("delete_profile", json!({"name":name}), None),
                )
            }
            "up" | "down" if name.is_some() => {
                let i = self.names.selected() as i64 - if key == "up" { 2 } else { 0 };
                if (0..self.keys.len() as i64).contains(&i) {
                    self.run("move_profile", json!({"name":name,"new_position":i}), name)
                }
            }
            "save" if name.is_some() => {
                let k = self.kind.selected();
                let rule = match k {
                    0 => Value::Null,
                    3 => {
                        let text = self.buffer.text(
                            &self.buffer.start_iter(),
                            &self.buffer.end_iter(),
                            false,
                        );
                        serde_json::from_str(&text).unwrap_or_default()
                    }
                    _ => {
                        let process = self.process.text().trim().to_string();
                        let args = self.args.text();
                        let mut filter = if process.is_empty() && args.is_empty() {
                            Value::Null
                        } else {
                            json!({"name":process})
                        };
                        if !args.is_empty() {
                            filter["args"] = json!(args.as_str())
                        }
                        json!({"type":if k==1{"process"}else{"gamemode"},"filter":filter})
                    }
                };
                if k != 0 && !valid_rule(&rule, 0) {
                    p.message(tr(
                        "条件需指定进程名、GameMode 或非空的组合条件。",
                        "Specify a process name, GameMode or a group of one or more conditions.",
                    ));
                    return;
                }
                self.run("set_profile_rule", json!({"name":name,"rule":rule}), name);
            }
            _ => (),
        }
    }
}

pub(super) fn build(p: &Rc<Panel>, state: &Value, selection: Option<&str>) -> gtk::Box {
    let root = vbox(SECTION_GAP);
    let manage = group(&root, tr("方案管理", "Manage profiles"));
    manage.set_description(Some(tr(
        "手动切换后将关闭自动切换。自动模式按顺序匹配方案，未匹配时使用默认方案。",
        "Manual selection turns off automatic switching. Automatic mode uses the first matching profile or the default if none match.",
    )));
    let keys: Vec<String> = state["profiles"]
        .as_object()
        .into_iter()
        .flat_map(|m| m.keys().cloned())
        .collect();
    let names = choice(
        &std::iter::once(tr("默认方案", "Default profile"))
            .chain(keys.iter().map(String::as_str))
            .collect::<Vec<_>>(),
    );
    names.set_hexpand(true);
    if let Some(name) = selection.or(state["current_profile"].as_str())
        && let Some(i) = keys.iter().position(|n| n == name)
    {
        names.set_selected(i as u32 + 1)
    }
    let controls = vbox(10);
    let upper = hbox(8);
    let lower = hbox(8);
    let activate = button(tr("切换方案", "Switch profile"), "suggested-action");
    let auto = button(tr("启用自动切换", "Enable auto-switching"), "");
    upper.append(&names);
    upper.append(&activate);
    upper.append(&auto);
    controls.append(&upper);
    let new = button(tr("新建空白方案", "New profile"), "");
    let copy = button(tr("复制所选方案", "Duplicate"), "");
    let up = button(tr("上移", "Move up"), "");
    let down = button(tr("下移", "Move down"), "");
    let remove = button(tr("删除", "Delete"), "destructive-action");
    lower.append(&new);
    lower.append(&copy);
    lower.append(&spacer());
    lower.append(&up);
    lower.append(&down);
    lower.append(&remove);
    controls.append(&lower);
    manage.add(&controls);
    let group = group(&root, tr("自动切换条件", "Automatic switching rules"));
    let kind = choice(&[
        tr("不自动匹配", "No automatic match"),
        tr("运行指定进程", "Process running"),
        "GameMode",
        tr("组合条件（JSON）", "Combined conditions (JSON)"),
    ]);
    field(&group, tr("匹配方式", "Match by"), "", None, &kind);
    let process = adw::EntryRow::builder()
        .title(tr("进程名称", "Process name"))
        .build();
    let args = adw::EntryRow::builder()
        .title(tr("进程参数（可选）", "Process arguments (optional)"))
        .build();
    group.add(&process);
    group.add(&args);
    let view = gtk::TextView::builder()
        .monospace(true)
        .wrap_mode(gtk::WrapMode::WordChar)
        .left_margin(12)
        .right_margin(12)
        .top_margin(8)
        .bottom_margin(8)
        .build();
    let buffer = view.buffer();
    let scroll = gtk::ScrolledWindow::builder()
        .min_content_height(160)
        .margin_top(10)
        .child(&view)
        .css_classes(["card"])
        .build();
    group.add(&scroll);
    let example = label(
        &format!(
            "{}  {}",
            tr("示例", "Example"),
            r#"{"type":"and","filter":[{"type":"gamemode"},{"type":"process","filter":{"name":"game"}}]}"#
        ),
        &["caption", "dim-label"],
    );
    example.set_margin_top(8);
    let hooks = label(
        tr(
            "此显卡方案设有切换脚本。修改条件将保留原脚本，可能需要系统授权。",
            "Switching profiles runs a script. Editing the rule keeps the script and may require authorization.",
        ),
        &["warning"],
    );
    group.add(&example);
    group.add(&hooks);
    let save = button(tr("保存条件", "Save rule"), "suggested-action");
    let row = hbox(8);
    row.set_margin_top(12);
    row.append(&spacer());
    row.append(&save);
    group.add(&row);
    let editor = Rc::new(Editor {
        panel: Rc::downgrade(p),
        state: state.clone(),
        names,
        keys,
        remove,
        up,
        down,
        group,
        kind,
        process,
        args,
        scroll,
        buffer,
        example,
        hooks,
    });
    let weak = Rc::downgrade(&editor);
    editor.names.connect_selected_notify(move |_| {
        if let Some(e) = weak.upgrade() {
            e.choose()
        }
    });
    let weak = Rc::downgrade(&editor);
    editor.kind.connect_selected_notify(move |_| {
        if let Some(e) = weak.upgrade() {
            e.show_rule()
        }
    });
    for (b, action) in [
        (&activate, "activate"),
        (&auto, "auto"),
        (&new, "new"),
        (&copy, "copy"),
        (&editor.up, "up"),
        (&editor.down, "down"),
        (&editor.remove, "remove"),
        (&save, "save"),
    ] {
        let weak = Rc::downgrade(&editor);
        b.connect_clicked(move |_| {
            if let Some(e) = weak.upgrade() {
                e.action(action)
            }
        });
    }
    editor.choose();
    root.connect_map(move |_| editor.show_rule());
    root
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "requires a GTK display"]
    fn recovering_profiles_preserves_pending_edits() {
        gtk::test_synced(|| {
            adw::init().unwrap();
            let policy = SystemPolicy::new(|| {});
            let profiles = json!({
                "current_profile":"Work","auto_switch":false,"profiles":{"Work":null}
            });
            assert!(policy.sync_profiles(&profiles).is_none());
            policy.load(json!({"lact_error":"offline"}).as_object().unwrap());
            assert!(!policy.group.get_visible());
            let patch = policy.sync_profiles(&profiles).unwrap();
            assert_eq!(patch["lact_profile"], "name:Work");
            assert!(policy.group.get_visible());
            assert!(policy.lact.get_sensitive());
            assert!(!policy.settings.borrow().contains_key("lact_error"));
            assert!(policy.changes().is_empty());

            let settings = json!({
                "lact_error":"offline", "gpu_temp_target":0, "gpu_dynamic_boost":false
            });
            policy.load(settings.as_object().unwrap());
            policy.target.set_selected(1);
            policy.boost.set_active(true);
            let edits = policy.changes();
            assert_eq!(edits.len(), 2);
            assert!(policy.update_profiles(&patch));
            assert_eq!(policy.changes(), edits);
            policy.lact.set_selected(0);
            assert_eq!(policy.changes()["lact_profile"], "auto");
            let other = json!({"current_profile":null,"auto_switch":false,"profiles":{}});
            assert!(policy.sync_profiles(&other).is_none());
            assert_eq!(policy.changes()["lact_profile"], "auto");
        });
    }

    #[test]
    fn validate_rules() {
        assert!(valid_rule(
            &json!({"type":"and","filter":[{"type":"gamemode"},{"type":"process","filter":{"name":"game"}}]}),
            0
        ));
        assert!(!valid_rule(&json!({"type":"or","filter":[]}), 0));
        assert!(!valid_rule(
            &json!({"type":"process","filter":{"name":" "}}),
            0
        ));
        assert!(!valid_rule(&json!({"type":"gamemode"}), 13));
    }
}
