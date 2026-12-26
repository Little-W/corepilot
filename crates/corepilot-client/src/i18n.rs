// SPDX-License-Identifier: GPL-3.0-only
//! Display languages and C/Pango locale alignment so Chinese Han glyphs render cleanly.

use serde_json::Value;
use std::collections::HashSet;
use std::env;
use std::ffi::CString;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

pub const LANGUAGES: &[(&str, &str)] = &[("zh", "简体中文"), ("en", "English")];

static ENGLISH: AtomicBool = AtomicBool::new(false);

const NON_UI_LOCALE_CATEGORIES: &[&str] = &[
    "LC_NUMERIC",
    "LC_TIME",
    "LC_COLLATE",
    "LC_MONETARY",
    "LC_PAPER",
    "LC_NAME",
    "LC_ADDRESS",
    "LC_TELEPHONE",
    "LC_MEASUREMENT",
    "LC_IDENTIFICATION",
];

pub fn language() -> &'static str {
    if is_english() { "en" } else { "zh" }
}

pub fn is_english() -> bool {
    ENGLISH.load(Ordering::Relaxed)
}

pub fn set_english(en: bool) {
    ENGLISH.store(en, Ordering::Relaxed);
}

pub fn tr<'a>(zh: &'a str, en: &'a str) -> &'a str {
    if is_english() { en } else { zh }
}

pub fn tr_owned(zh: impl Into<String>, en: impl Into<String>) -> String {
    if is_english() { en.into() } else { zh.into() }
}

fn try_setlocale(category: libc::c_int, env_key: &str, candidates: &[&str]) -> Option<String> {
    for &loc in candidates {
        if let Ok(cstr) = CString::new(loc) {
            let ptr = unsafe { libc::setlocale(category, cstr.as_ptr()) };
            if !ptr.is_null() {
                unsafe { env::set_var(env_key, loc) };
                return Some(loc.to_string());
            }
        }
    }
    None
}

/// Align environment and C locale categories with the chosen UI language.
/// Unpacks LC_ALL and pins LC_CTYPE to zh_CN.UTF-8 in Chinese mode so GTK/Pango
/// selects Simplified Chinese Han glyphs instead of falling back to Japanese fonts.
pub fn apply_locale() {
    unsafe {
        env::set_var("LANGUAGE", tr("zh_CN:zh", "en_US:en"));
    }
    if let Ok(lc_all) = env::var("LC_ALL") {
        unsafe { env::remove_var("LC_ALL") };
        if !lc_all.is_empty() {
            for &cat in NON_UI_LOCALE_CATEGORIES {
                if env::var_os(cat).is_none() {
                    unsafe { env::set_var(cat, &lc_all) };
                }
            }
            if env::var_os("LANG").is_none() {
                unsafe { env::set_var("LANG", &lc_all) };
            }
        }
    }
    if is_english() {
        try_setlocale(libc::LC_MESSAGES, "LC_MESSAGES", &["en_US.UTF-8", "en_US.utf8", "C.UTF-8"]);
        return;
    }
    if let Some(chosen) = try_setlocale(libc::LC_CTYPE, "LC_CTYPE", &["zh_CN.UTF-8", "zh_CN.utf8"]) {
        try_setlocale(libc::LC_MESSAGES, "LC_MESSAGES", &[&chosen, "zh_CN.UTF-8", "zh_CN.utf8"]);
        let lang = env::var("LANG").unwrap_or_default();
        if lang.is_empty() || lang.starts_with('C') || lang.starts_with("POSIX") {
            unsafe { env::set_var("LANG", &chosen) };
        }
    } else {
        try_setlocale(libc::LC_MESSAGES, "LC_MESSAGES", &["zh_CN.UTF-8", "zh_CN.utf8", "C.UTF-8"]);
    }
}

pub fn config_dir() -> PathBuf {
    if let Ok(xdg) = env::var("XDG_CONFIG_HOME")
        && !xdg.is_empty()
    {
        return PathBuf::from(xdg).join("corepilot");
    }
    PathBuf::from(env::var("HOME").unwrap_or_else(|_| "/tmp".into()))
        .join(".config")
        .join("corepilot")
}

pub fn configure() {
    let mut choice = env::var("COREPILOT_LANGUAGE").ok();
    if !matches!(choice.as_deref(), Some("zh" | "en")) {
        let settings_path = config_dir().join("settings.json");
        choice = fs::read_to_string(settings_path)
            .ok()
            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
            .and_then(|v| v.get("language").and_then(Value::as_str).map(str::to_string));
    }
    set_english(choice.as_deref() == Some("en"));
    apply_locale();
}

pub fn profile_name(name: &str, saved: &HashSet<String>) -> String {
    if !is_english() {
        return name.to_string();
    }
    let label = match name {
        "性能优先" => "Performance",
        "日常均衡" => "Balanced",
        "安静节能" => "Quiet",
        "电池续航" => "Battery saver",
        other => return other.to_string(),
    };
    if saved.contains(label) {
        format!("{label} (built-in)")
    } else {
        label.to_string()
    }
}
