// SPDX-License-Identifier: GPL-3.0-only
//! Performance profile selection and synchronization with the hardware services.

use super::*;
use std::thread::{self, JoinHandle};

type Settings = Map<String, Value>;

/// Service status travels with samples, but only a settings reply describes
/// the parameter values for that revision.
#[derive(Default)]
pub(super) struct Verification {
    latest: Option<u64>,
    in_flight: bool,
    selection: Option<(String, Settings)>,
    attempts: usize,
    next: Option<Instant>,
}

impl Verification {
    const DELAYS_MS: [u64; 3] = [500, 500, 2000];

    pub fn observe(&mut self, service: &Settings) -> bool {
        let Some(revision) = service.get("revision").and_then(Value::as_u64) else {
            return true;
        };
        if self.latest.is_some_and(|latest| revision < latest) {
            return false;
        }
        if self.latest != Some(revision) {
            self.latest = Some(revision);
            self.selection = None;
            self.attempts = 0;
            self.next = None;
        }
        true
    }

    pub fn finish_read(&mut self) -> bool {
        std::mem::take(&mut self.in_flight)
    }

    pub fn take_selection(&mut self) -> Option<(String, Settings)> {
        self.selection.take()
    }

    pub fn panel_opened(&mut self, now: Instant) {
        // A later visit can verify a persistent mismatch without polling while idle.
        if self.attempts == Self::DELAYS_MS.len() && !self.in_flight {
            self.attempts -= 1;
            self.next = Some(now);
        }
    }

    fn behind(&self, loaded: Option<u64>) -> bool {
        matches!((self.latest, loaded), (Some(latest), Some(loaded)) if latest > loaded)
    }

    fn due(&mut self, now: Instant, behind: bool, mismatch: bool) -> bool {
        if self.in_flight {
            return false;
        }
        if !behind && !mismatch {
            self.attempts = 0;
            self.next = None;
            return false;
        }
        // Check a new revision immediately. If the first reading differs from
        // the saved profile, allow the firmware and GPU time to settle.
        let Some(&delay) = Self::DELAYS_MS.get(self.attempts) else {
            return false;
        };
        if !(behind && self.attempts == 0)
            && now < *self.next.get_or_insert(now + Duration::from_millis(delay))
        {
            return false;
        }
        self.next = None;
        self.attempts += 1;
        true
    }
}

pub(super) fn verify(st: &mut AppState, now: Instant, mismatch: bool) {
    let behind = st.verification.behind(st.revision);
    if !available(st) || st.edited || st.quick_editing || (!behind && st.profile_recovery.is_some())
    {
        return;
    }
    if st.verification.due(now, behind, mismatch) {
        st.verification.in_flight = st.bridge.send_op("read");
    }
}

pub(super) struct Recovery {
    next: Instant,
    delay: Duration,
    read: Option<JoinHandle<Result<Settings, String>>>,
    selection: Option<(String, Settings)>,
}

impl Recovery {
    pub fn for_settings(settings: &Settings) -> Option<Self> {
        (settings.contains_key("lact_error") && !settings.contains_key("lact_profile")).then(|| {
            Self {
                next: Instant::now() + Duration::from_secs(1),
                delay: Duration::from_secs(2),
                read: None,
                selection: None,
            }
        })
    }

    fn start(&mut self) {
        self.read
            .get_or_insert_with(|| thread::spawn(|| corepilot_hw::controller::lact_values(None)));
    }

    fn poll(&mut self, now: Instant) -> Option<Result<Settings, String>> {
        if self.read.is_none() && now >= self.next {
            self.start();
        }
        if !self.read.as_ref()?.is_finished() {
            return None;
        }
        let result = self
            .read
            .take()?
            .join()
            .unwrap_or_else(|_| Err(String::new()));
        if result.is_err() {
            self.next = now + self.delay;
            self.delay = (self.delay * 2).min(Duration::from_secs(30));
        }
        Some(result)
    }
}

fn saved(st: &AppState, name: &str) -> Option<Settings> {
    st.config
        .borrow()
        .get("profiles")?
        .get(name)?
        .as_object()
        .cloned()
}

pub(super) fn needs_timeout(current: &Settings, desired: &Settings) -> bool {
    desired.contains_key("dell_timeout") && !current.contains_key("dell_timeout")
}

pub(super) fn select(st: &mut AppState, name: &str, shell: Option<&Shell>) {
    st.verification.selection = None;
    if !available(st) {
        return;
    }
    let Some(desired) = saved(st, name) else {
        return;
    };
    if let Some(recovery) = &mut st.profile_recovery {
        recovery.selection = None;
    }
    if needs_timeout(&st.settings, &desired)
        && !st.edited
        && !st.quick_editing
        && (st.verification.in_flight || st.bridge.send_op("read"))
    {
        st.verification.in_flight = true;
        st.verification.selection = Some((name.to_owned(), desired));
        return;
    }
    select_loaded(st, name, desired, shell);
}

pub(super) fn resume_selection(
    st: &mut AppState,
    (name, desired): (String, Settings),
    shell: &Shell,
) {
    if available(st) && saved(st, &name).as_ref() == Some(&desired) {
        select_loaded(st, &name, desired, Some(shell));
    }
}

fn select_loaded(st: &mut AppState, name: &str, desired: Settings, shell: Option<&Shell>) {
    if needs_timeout(&st.settings, &desired) {
        if let Some(shell) = shell {
            shell.toast(tr(
                "暂时无法读取键盘背光超时，未更改方案。",
                "Cannot read the keyboard backlight timeout. The profile was left unchanged.",
            ));
        }
        return;
    }
    if let Some(recovery) = &mut st.profile_recovery {
        if desired.contains_key("lact_profile") && !st.settings.contains_key("lact_profile") {
            // A completed background read may predate the user's selection.
            if recovery.read.as_ref().is_some_and(JoinHandle::is_finished) {
                recovery.read = None;
            }
            recovery.selection = Some((name.to_owned(), desired));
            recovery.start();
            return;
        }
    }
    apply(st, name, &desired, shell);
}

fn apply(st: &mut AppState, name: &str, desired: &Settings, shell: Option<&Shell>) {
    match mode_diff(&st.settings, desired) {
        Ok(changes) if !changes.is_empty() => {
            let patch = mode_patch(&st.settings, desired, &changes);
            let exp = expected(&st.settings, &patch);
            st.working = st.bridge.send_json(json!({
                "op": "activate_profile", "name": name, "patch": patch, "expected": exp,
            }));
        }
        Ok(_) => {
            if st.service.get("program_active") != Some(&Value::Bool(true)) {
                remember(st, name);
            }
            if let Some(s) = shell {
                s.toast(tr(
                    "当前参数已符合所选方案。",
                    "This profile is already active.",
                ));
            }
        }
        Err(e) => {
            if let Some(s) = shell {
                s.toast(&e);
            }
        }
    }
}

pub(super) fn poll(
    st: &mut AppState,
    shell: &Shell,
    gpu: &GpuPage,
    modes: &ModesPages,
    now: Instant,
) {
    let can_select = available(st);
    let Some(recovery) = st.profile_recovery.as_mut() else {
        return;
    };
    if !can_select {
        recovery.selection = None;
    }
    // The visible GPU page may already have received a newer profile list.
    if !st.settings.contains_key("lact_profile") {
        if st.working || st.pending || st.gpu_busy || !st.bridge.is_ready() {
            recovery.read = None;
            return;
        }
        let Some(result) = recovery.poll(now) else {
            return;
        };
        let Ok(fields) = result else {
            // A later background retry must never replay an unsuccessful selection.
            if recovery.selection.take().is_some() {
                shell.toast(tr(
                    "显卡服务暂时不可用，请稍后再试。",
                    "GPU service unavailable. Try again shortly.",
                ));
            }
            return;
        };
        gpu.recover_profiles(&fields);
        st.settings.remove("lact_error");
        st.settings.extend(fields);
        modes.load(&st.settings);
    }
    let selection = recovery.selection.take();
    st.profile_recovery = None;
    if let Some((name, desired)) = selection
        && saved(st, &name).as_ref() == Some(&desired)
        && available(st)
    {
        apply(st, &name, &desired, Some(shell));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn service_revision_recovers_missed_notifications_and_rejects_late_results() {
        let mut check = Verification::default();
        let status = |revision| json!({"revision":revision,"active":"游戏模式"});
        let now = Instant::now();
        assert!(check.observe(status(2).as_object().unwrap()));
        assert!(check.behind(Some(1)));
        assert!(check.due(now, true, false));
        check.in_flight = true;
        assert!(check.observe(status(3).as_object().unwrap()));
        assert!(!check.due(now, true, false));
        assert!(check.finish_read());
        assert!(!check.observe(status(2).as_object().unwrap()));
        assert!(check.behind(Some(2)));
        assert!(check.due(now, true, false));
        assert!(!check.behind(Some(3)));
        assert!(!check.due(now, false, false));
    }

    #[test]
    fn stable_custom_settings_stop_verification() {
        let mut check = Verification::default();
        let mut now = Instant::now();
        for delay in [500, 500, 2000] {
            assert!(!check.due(now, false, true));
            now += Duration::from_millis(delay);
            assert!(check.due(now, false, true));
        }
        now += Duration::from_secs(60);
        assert!(!check.due(now, false, true));
        check.panel_opened(now);
        assert!(check.due(now, false, true));
        assert!(!check.due(now, false, true));
        assert!(!check.due(now, false, false));
        assert_eq!(check.attempts, 0);
    }

    #[test]
    fn retries_only_after_a_gpu_read_error() {
        assert!(Recovery::for_settings(&Settings::new()).is_none());
        let mut settings = Settings::from_iter([("lact_profile".into(), json!("auto"))]);
        assert!(Recovery::for_settings(&settings).is_none());
        settings.insert("lact_error".into(), json!("offline"));
        assert!(Recovery::for_settings(&settings).is_none());
        settings.remove("lact_profile");
        let mut recovery = Recovery::for_settings(&settings).unwrap();
        for seconds in [2, 4, 8, 16, 30, 30] {
            let now = recovery.next;
            assert!(recovery.poll(now - Duration::from_millis(1)).is_none());
            assert!(recovery.read.is_none());
            recovery.read = Some(thread::spawn(|| Err("offline".into())));
            while !recovery.read.as_ref().unwrap().is_finished() {
                thread::yield_now();
            }
            assert!(recovery.poll(now).unwrap().is_err());
            assert_eq!(recovery.next, now + Duration::from_secs(seconds));
        }
    }
}
