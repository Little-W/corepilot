// SPDX-License-Identifier: GPL-3.0-only

use super::{MENU_IFACE, menus::icon_for_label};
use corepilot_client::i18n::tr;
use gtk4::{
    gio,
    glib::{self, variant::ToVariant},
};
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;

type Properties = BTreeMap<String, glib::Variant>;
type Action = Rc<dyn Fn()>;
type Layout = (i32, Properties, Vec<glib::Variant>);
type Event = (i32, String, glib::Variant, u32);

pub(super) struct MenuEntry {
    pub(super) id: Option<i32>,
    pub(super) label: String,
    pub(super) separator: bool,
    pub(super) enabled: bool,
    pub(super) checked: Option<bool>,
    pub(super) action: Option<Action>,
    pub(super) children: Option<Vec<Self>>,
}

impl MenuEntry {
    pub(super) fn label(label: impl Into<String>, enabled: bool) -> Self {
        Self {
            id: None,
            label: label.into(),
            separator: false,
            enabled,
            checked: None,
            action: None,
            children: None,
        }
    }

    pub(super) fn separator() -> Self {
        Self {
            separator: true,
            ..Self::label("", false)
        }
    }

    pub(super) fn submenu(label: &str, enabled: bool, children: Vec<Self>) -> Self {
        Self {
            children: Some(children),
            ..Self::label(label, enabled)
        }
    }

    pub(super) fn checked(mut self, checked: bool) -> Self {
        self.checked = Some(checked);
        self
    }
}

#[derive(Eq, Hash, PartialEq)]
struct ItemKey {
    parent: i32,
    index: usize,
    label: Option<String>,
    submenu: bool,
    separator: bool,
}

#[derive(PartialEq)]
struct Node {
    properties: Properties,
    children: Vec<i32>,
}

pub(super) struct Menu {
    revision: u32,
    next_id: i32,
    ids: HashMap<ItemKey, i32>,
    nodes: BTreeMap<i32, Node>,
    actions: HashMap<i32, Action>,
}

pub(super) enum MenuChange {
    Layout(glib::Variant),
    Properties(glib::Variant),
}

impl Menu {
    pub(super) fn new() -> Self {
        Self {
            revision: 1,
            next_id: 1,
            ids: HashMap::new(),
            nodes: BTreeMap::from([(0, Self::root(Vec::new()))]),
            actions: HashMap::new(),
        }
    }

    fn root(children: Vec<i32>) -> Node {
        Node {
            properties: BTreeMap::from([("children-display".into(), "submenu".to_variant())]),
            children,
        }
    }

    pub(super) fn replace(&mut self, entries: Vec<MenuEntry>) -> Option<MenuChange> {
        let mut next = Self::new();
        next.revision = self.revision;
        next.next_id = self.next_id;
        let children = next.build(0, entries, true, &self.ids);
        next.nodes.insert(0, Self::root(children));
        let previous = std::mem::replace(self, next);
        if self.nodes == previous.nodes {
            return None;
        }

        let same_layout = self.nodes.len() == previous.nodes.len()
            && self.nodes.iter().all(|(id, node)| {
                previous
                    .nodes
                    .get(id)
                    .is_some_and(|old| node.children == old.children)
            });
        if !same_layout {
            self.revision = self.revision.wrapping_add(1);
            return Some(MenuChange::Layout((self.revision, 0i32).to_variant()));
        }

        let mut updated: Vec<(i32, Properties)> = Vec::new();
        let mut removed: Vec<(i32, Vec<String>)> = Vec::new();
        for (&id, node) in &self.nodes {
            let old = &previous.nodes[&id].properties;
            let changes: Properties = node
                .properties
                .iter()
                .filter(|(key, value)| old.get(*key) != Some(*value))
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect();
            if !changes.is_empty() {
                updated.push((id, changes));
            }
            let missing: Vec<_> = old
                .keys()
                .filter(|key| !node.properties.contains_key(*key))
                .cloned()
                .collect();
            if !missing.is_empty() {
                removed.push((id, missing));
            }
        }
        Some(MenuChange::Properties((updated, removed).to_variant()))
    }

    fn build(
        &mut self,
        parent: i32,
        entries: Vec<MenuEntry>,
        parent_enabled: bool,
        previous_ids: &HashMap<ItemKey, i32>,
    ) -> Vec<i32> {
        entries
            .into_iter()
            .enumerate()
            .map(|(index, item)| {
                let submenu = item.children.is_some();
                let id = if let Some(id) = item.id {
                    if let Some(next) = id.checked_add(1) {
                        self.next_id = self.next_id.max(next);
                    }
                    id
                } else {
                    let key = ItemKey {
                        parent,
                        index,
                        label: (item.enabled || submenu).then(|| item.label.clone()),
                        submenu,
                        separator: item.separator,
                    };
                    let id = previous_ids.get(&key).copied().unwrap_or_else(|| {
                        let id = self.next_id;
                        self.next_id = if id == i32::MAX { 1 } else { id + 1 };
                        id
                    });
                    self.ids.insert(key, id);
                    id
                };
                let enabled = parent_enabled && item.enabled;
                let mut properties = Properties::new();
                if item.separator {
                    properties.insert("type".into(), "separator".to_variant());
                } else {
                    properties.insert("label".into(), item.label.replace('_', "__").to_variant());
                    properties.insert("enabled".into(), enabled.to_variant());
                    properties.insert("visible".into(), true.to_variant());
                    if let Some(checked) = item.checked {
                        properties.insert("toggle-type".into(), "checkmark".to_variant());
                        properties.insert("toggle-state".into(), i32::from(checked).to_variant());
                    } else if let Some(icon) = icon_for_label(&item.label) {
                        properties.insert("icon-name".into(), icon.to_variant());
                    }
                }
                let children = if let Some(children) = item.children {
                    properties.insert("children-display".into(), "submenu".to_variant());
                    self.build(id, children, enabled, previous_ids)
                } else {
                    if enabled
                        && !item.separator
                        && let Some(action) = item.action
                    {
                        self.actions.insert(id, action);
                    }
                    Vec::new()
                };
                self.nodes.insert(
                    id,
                    Node {
                        properties,
                        children,
                    },
                );
                id
            })
            .collect()
    }

    fn attributes(&self, id: i32, keys: &[String]) -> Option<Properties> {
        let node = self.nodes.get(&id)?;
        Some(
            node.properties
                .iter()
                .filter(|(key, _)| keys.is_empty() || keys.contains(key))
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect(),
        )
    }

    fn layout(&self, id: i32, depth: i32, keys: &[String]) -> Option<Layout> {
        let props = self.attributes(id, keys)?;
        let children = if depth == 0 {
            Vec::new()
        } else {
            let next_depth = if depth < 0 { depth } else { depth - 1 };
            self.nodes[&id]
                .children
                .iter()
                .filter_map(|child| self.layout(*child, next_depth, keys))
                .map(|child| child.to_variant())
                .collect()
        };
        Some((id, props, children))
    }

    pub(super) fn call(
        &self,
        method: &str,
        params: &glib::Variant,
    ) -> Result<(Option<glib::Variant>, Vec<Action>), String> {
        let mut callbacks = Vec::new();
        let reply = match method {
            "GetLayout" => {
                let (id, depth, keys) = params.get::<(i32, i32, Vec<String>)>().unwrap();
                let layout = self
                    .layout(id, depth, &keys)
                    .ok_or_else(|| id.to_string())?;
                (self.revision, layout).to_variant()
            }
            "GetGroupProperties" => {
                let (ids, keys) = params.get::<(Vec<i32>, Vec<String>)>().unwrap();
                let ids = if ids.is_empty() {
                    self.nodes.keys().copied().collect()
                } else {
                    ids
                };
                let items: Vec<_> = ids
                    .into_iter()
                    .filter_map(|id| self.attributes(id, &keys).map(|props| (id, props)))
                    .collect();
                (items,).to_variant()
            }
            "GetProperty" => {
                let (id, key) = params.get::<(i32, String)>().unwrap();
                let prop = self
                    .nodes
                    .get(&id)
                    .and_then(|node| node.properties.get(&key))
                    .ok_or_else(|| format!("{id}, {key}"))?;
                (prop,).to_variant()
            }
            "AboutToShow" => {
                let (id,) = params.get::<(i32,)>().unwrap();
                if !self.nodes.contains_key(&id) {
                    return Err(id.to_string());
                }
                (false,).to_variant()
            }
            "AboutToShowGroup" => {
                let (ids,) = params.get::<(Vec<i32>,)>().unwrap();
                let invalid: Vec<_> = ids
                    .into_iter()
                    .filter(|id| !self.nodes.contains_key(id))
                    .collect();
                (Vec::<i32>::new(), invalid).to_variant()
            }
            "Event" | "EventGroup" => {
                let events = if method == "Event" {
                    vec![params.get::<Event>().unwrap()]
                } else {
                    params.get::<(Vec<Event>,)>().unwrap().0
                };
                let mut invalid = Vec::new();
                for (id, event, _, _) in events {
                    if !self.nodes.contains_key(&id) {
                        invalid.push(id);
                    } else if event == "clicked"
                        && let Some(action) = self.actions.get(&id)
                    {
                        callbacks.push(action.clone());
                    }
                }
                if method == "EventGroup" {
                    (invalid,).to_variant()
                } else if let Some(id) = invalid.first() {
                    return Err(id.to_string());
                } else {
                    return Ok((None, callbacks));
                }
            }
            _ => unreachable!("D-Bus validates the method against the interface"),
        };
        Ok((Some(reply), callbacks))
    }
}

pub(super) fn return_error(invocation: gio::DBusMethodInvocation, error: &str) {
    invocation.return_dbus_error(
        &format!("{MENU_IFACE}.Error.InvalidMenuItem"),
        &format!(
            "{} {error}",
            tr("菜单项目或属性不存在。", "Menu item or property not found.")
        ),
    );
}
