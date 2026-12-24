//! The quota monitor, one for the menu bar and the Dock's card, and the
//! short-lived worker process that queries the providers.

use reqwest::blocking::Client;
use std::{
    cell::Cell,
    env,
    io::Read,
    os::windows::{io::AsRawHandle, process::CommandExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant, SystemTime},
};
use windows::Win32::{
    Foundation::{HANDLE, HWND, LPARAM, WAIT_TIMEOUT, WPARAM},
    System::Threading::WaitForSingleObject,
    UI::WindowsAndMessaging::PostMessageW,
};

use super::{
    Provider, ProviderUsage, Snapshot, State,
    claude::fetch_claude,
    clients::{ActiveClients, active_clients},
    codex::fetch_codex,
    gemini::fetch_gemini,
    opencode::fetch_opencode,
    unavailable_snapshot,
    zai::fetch_zai,
};

const REFRESH_INTERVAL: Duration = Duration::from_secs(5 * 60);
/// Antigravity is queried through the official `agy usage --json` CLI at a
/// lower cadence so background refreshes stay conservative while manual
/// refreshes still run immediately.
pub(super) const ANTIGRAVITY_REFRESH_INTERVAL: Duration = Duration::from_secs(15 * 60);
/// How long a scan of the running clients stands. The menu bar refreshes on
/// most window events (several times per minimize), and a scan walks every
/// process: 8-23 ms each, which held the Dock's genie (issue #120).
const CLIENTS_FRESH: Duration = Duration::from_secs(3);
/// Upper bound for one `--usage-worker` run. Providers are queried one after
/// another with a 6 s timeout per request, so a healthy run finishes well
/// inside this. A worker that outlives it is killed, so a hung child can never
/// keep `running` set and stop every later refresh.
const WORKER_DEADLINE_MS: u32 = 60_000;
/// Where the last readings wait for the next start: percentages and reset
/// times only. Tests never touch the user's copy.
fn cache_path() -> Option<PathBuf> {
    if cfg!(test) {
        return None;
    }
    Some(PathBuf::from(env::var_os("LOCALAPPDATA")?).join("Muelle\\usage.json"))
}

/// A reading whose main window has already reset says nothing any more.
fn outdated(usage: &ProviderUsage) -> bool {
    usage
        .windows
        .first()
        .and_then(|window| window.resets_at)
        .is_some_and(|resets| SystemTime::from(resets) <= SystemTime::now())
}

pub(super) fn load_cache(path: &Path) -> Snapshot {
    let mut snapshot: Snapshot = std::fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    for usage in &mut snapshot.providers {
        if outdated(usage) {
            *usage = ProviderUsage::default();
        }
    }
    snapshot
}

pub(super) fn save_cache(path: &Path, snapshot: &Snapshot) {
    let mut kept = snapshot.clone();
    for usage in &mut kept.providers {
        // A Desktop observation is tied to the running app: never stored.
        if usage.windows.is_empty() || usage.local_account.is_some() {
            *usage = ProviderUsage::default();
        }
    }
    if let Ok(text) = serde_json::to_vec(&kept) {
        let _ = std::fs::write(path, text);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct RefreshPlan {
    pub(super) run_worker: bool,
    pub(super) query_antigravity: bool,
}

pub(super) fn plan_refresh(
    active: ActiveClients,
    last_active: ActiveClients,
    last_started_elapsed: Option<Duration>,
    last_antigravity_elapsed: Option<Duration>,
    force: bool,
) -> RefreshPlan {
    let antigravity_changed = active.antigravity != last_active.antigravity
        || (active.antigravity && !last_active.providers.has(Provider::Gemini));
    let antigravity_due = active.antigravity
        && (force
            || antigravity_changed
            || last_antigravity_elapsed
                .is_none_or(|elapsed| elapsed >= ANTIGRAVITY_REFRESH_INTERVAL));
    let other_providers = active.providers.count() > usize::from(active.antigravity);
    let other_due = other_providers
        && (force
            || active != last_active
            || last_started_elapsed.is_none_or(|elapsed| elapsed >= REFRESH_INTERVAL));
    RefreshPlan {
        run_worker: force || antigravity_due || other_due,
        query_antigravity: antigravity_due,
    }
}

pub struct Monitor {
    pub(super) current: Arc<Mutex<Snapshot>>,
    pub(super) running: Arc<AtomicBool>,
    pub(super) alive: Arc<AtomicBool>,
    pub(super) last_started: Cell<Option<Instant>>,
    pub(super) last_antigravity_started: Cell<Option<Instant>>,
    pub(super) last_active: Cell<ActiveClients>,
    /// The last scan of the running clients, and when it was made.
    pub(super) clients: Arc<Mutex<(ActiveClients, Option<Instant>)>>,
    pub(super) scanning: Arc<AtomicBool>,
    pub(super) hwnd: isize,
    pub(super) changed_message: u32,
}

impl Monitor {
    pub fn new(hwnd: isize, changed_message: u32) -> Self {
        Self {
            current: Arc::new(Mutex::new(
                cache_path().map_or_else(Snapshot::default, |path| load_cache(&path)),
            )),
            running: Arc::new(AtomicBool::new(false)),
            alive: Arc::new(AtomicBool::new(true)),
            last_started: Cell::new(None),
            last_antigravity_started: Cell::new(None),
            last_active: Cell::new(ActiveClients::default()),
            clients: Arc::new(Mutex::new((ActiveClients::default(), None))),
            scanning: Arc::new(AtomicBool::new(false)),
            hwnd,
            changed_message,
        }
    }

    pub fn snapshot(&self) -> Snapshot {
        let mut snapshot = self
            .current
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        snapshot.providers[Provider::Claude as usize].expire_local(SystemTime::now());
        snapshot.clone()
    }

    pub fn is_refreshing(&self) -> bool {
        self.running.load(Ordering::Acquire)
    }

    /// The providers whose client is running, from the last scan (see `active`).
    pub fn active_providers(&self) -> super::ActiveProviders {
        self.active().providers
    }

    /// The AI clients running, from the last scan. A stale scan is redone on
    /// a worker, never on the caller's (UI) thread; when the answer changes,
    /// the Dock gets `changed_message` and refreshes with it.
    pub(super) fn active(&self) -> ActiveClients {
        let (active, scanned) = *self
            .clients
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let stale = scanned.is_none_or(|at| at.elapsed() >= CLIENTS_FRESH);
        if stale && !self.scanning.swap(true, Ordering::AcqRel) {
            let clients = Arc::clone(&self.clients);
            let scanning = Arc::clone(&self.scanning);
            let alive = Arc::clone(&self.alive);
            let (hwnd, message) = (self.hwnd, self.changed_message);
            let spawned = thread::Builder::new()
                .name("muelle-clients".into())
                .spawn(move || {
                    let fresh = active_clients();
                    let changed = {
                        let mut stored = clients
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        let changed = stored.0 != fresh;
                        *stored = (fresh, Some(Instant::now()));
                        changed
                    };
                    scanning.store(false, Ordering::Release);
                    if changed && alive.load(Ordering::Acquire) {
                        // SAFETY: The window is the live Dock's; posting is asynchronous.
                        unsafe {
                            let _ = PostMessageW(
                                Some(HWND(hwnd as *mut _)),
                                message,
                                WPARAM(0),
                                LPARAM(0),
                            );
                        }
                    }
                });
            if spawned.is_err() {
                self.scanning.store(false, Ordering::Release);
            }
        }
        active
    }

    pub fn mark_inactive(&self) {
        self.last_active.set(ActiveClients::default());
    }

    pub(super) fn record_active(&self, active: ActiveClients) {
        let last = self.last_active.replace(active);
        if !active.claude_desktop || !last.claude_desktop {
            let mut stored = self
                .current
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let claude = &mut stored.providers[Provider::Claude as usize];
            if claude.local_account.is_some() {
                *claude = ProviderUsage::default();
            }
        }
        if active.providers.has(Provider::Gemini)
            && (!last.providers.has(Provider::Gemini) || active.antigravity != last.antigravity)
        {
            // A stale quota from Gemini CLI cannot stand in for Antigravity
            // (or vice versa) while the newly active client is unavailable.
            self.current
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .providers[Provider::Gemini as usize] = ProviderUsage::default();
        }
    }

    pub fn refresh(&self, force: bool) {
        if self.running.swap(true, Ordering::AcqRel) {
            return;
        }
        let active = self.active();
        if !active.providers.any() {
            self.running.store(false, Ordering::Release);
            self.mark_inactive();
            return;
        }
        let plan = plan_refresh(
            active,
            self.last_active.get(),
            self.last_started.get().map(|then| then.elapsed()),
            self.last_antigravity_started
                .get()
                .map(|then| then.elapsed()),
            force,
        );
        if !plan.run_worker {
            if active != self.last_active.get() {
                self.record_active(active);
            }
            self.running.store(false, Ordering::Release);
            return;
        }
        let skip_antigravity = active.antigravity && !plan.query_antigravity;
        let now = Instant::now();
        self.last_started.set(Some(now));
        if plan.query_antigravity {
            self.last_antigravity_started.set(Some(now));
        }
        self.record_active(active);
        let current = Arc::clone(&self.current);
        let running = Arc::clone(&self.running);
        let alive = Arc::clone(&self.alive);
        let hwnd = self.hwnd;
        let message = self.changed_message;
        thread::spawn(move || {
            let fetched = fetch_in_child(skip_antigravity);
            {
                let mut stored = current
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                for (index, (previous, fetched)) in stored
                    .providers
                    .iter_mut()
                    .zip(fetched.providers)
                    .enumerate()
                {
                    if skip_antigravity && index == Provider::Gemini as usize {
                        continue;
                    }
                    merge(previous, fetched);
                }
                if let Some(path) = cache_path() {
                    save_cache(&path, &stored);
                }
            }
            running.store(false, Ordering::Release);
            if alive.load(Ordering::Acquire) {
                // SAFETY: The window is the live Dock's; posting is asynchronous.
                unsafe {
                    let _ = PostMessageW(Some(HWND(hwnd as *mut _)), message, WPARAM(0), LPARAM(0));
                }
            }
        });
    }
}

pub fn worker_main(skip_antigravity: bool) -> anyhow::Result<()> {
    serde_json::to_writer(std::io::stdout().lock(), &fetch_all(skip_antigravity))?;
    // This one-shot process exits before the Dock's normal log drain runs.
    muelle_shell::log::flush();
    Ok(())
}

pub(super) fn fetch_in_child(skip_antigravity: bool) -> Snapshot {
    let Ok(executable) = env::current_exe() else {
        return unavailable_snapshot();
    };
    let mut command = Command::new(executable);
    command.arg("--usage-worker");
    if skip_antigravity {
        command.arg("--skip-antigravity");
    }
    let Ok(mut child) = command
        .creation_flags(0x0800_0000)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    else {
        return unavailable_snapshot();
    };
    // Drain stdout on its own thread so a large snapshot can't fill the pipe
    // and block the worker while this thread waits for it to exit.
    let reader = child.stdout.take().map(|mut stdout| {
        thread::spawn(move || {
            let mut bytes = Vec::new();
            let _ = stdout.read_to_end(&mut bytes);
            bytes
        })
    });
    // SAFETY: `child` owns this process handle throughout the bounded wait.
    let timed_out = unsafe {
        WaitForSingleObject(HANDLE(child.as_raw_handle()), WORKER_DEADLINE_MS) == WAIT_TIMEOUT
    };
    if timed_out {
        muelle_shell::log::line("uso de IA: el proceso auxiliar no terminó en 60 s; se detuvo");
        // Killing closes the pipe, which also ends the reader thread.
        let _ = child.kill();
    }
    let status = child.wait();
    let stdout = reader
        .and_then(|reader| reader.join().ok())
        .unwrap_or_default();
    if timed_out || !status.is_ok_and(|status| status.success()) {
        return unavailable_snapshot();
    }
    serde_json::from_slice(&stdout).unwrap_or_else(|_| unavailable_snapshot())
}

impl Drop for Monitor {
    fn drop(&mut self) {
        self.alive.store(false, Ordering::Release);
    }
}

pub(super) fn merge(previous: &mut ProviderUsage, fetched: ProviderUsage) {
    // A logout (`SignIn`) does clear it.
    if fetched.state == State::Unavailable
        && previous.local_account.is_none()
        && !previous.windows.is_empty()
        && !outdated(previous)
    {
        previous.state = State::Unavailable;
    } else {
        *previous = fetched;
    }
}

pub(super) fn fetch_all(skip_antigravity: bool) -> Snapshot {
    let Ok(client) = Client::builder().timeout(Duration::from_secs(6)).build() else {
        return unavailable_snapshot();
    };
    let active = active_clients();
    Snapshot {
        providers: std::array::from_fn(|index| {
            let provider = Provider::ALL[index];
            if !active.providers.has(provider) {
                return ProviderUsage::default();
            }
            match provider {
                Provider::Claude => fetch_claude(&client, active.claude_desktop),
                Provider::Codex => fetch_codex(&client),
                Provider::OpenCode => fetch_opencode(&client),
                Provider::Gemini if active.antigravity && skip_antigravity => {
                    ProviderUsage::default()
                }
                Provider::Gemini => fetch_gemini(&client, active.antigravity),
                Provider::Zai => fetch_zai(&client),
            }
        }),
    }
}

#[cfg(test)]
mod cache_tests {
    use super::*;
    use crate::usage::Window;

    fn reading(resets_in: i64) -> ProviderUsage {
        ProviderUsage {
            state: State::Ready,
            windows: vec![Window {
                label: None,
                minutes: 300,
                used_percent: 42,
                resets_at: Some(chrono::Utc::now() + chrono::Duration::minutes(resets_in)),
            }],
            fetched_at: Some(SystemTime::now()),
            local_account: None,
        }
    }

    #[test]
    fn the_last_reading_survives_a_restart_until_it_resets() {
        let path = env::temp_dir().join(format!("muelle-usage-{}.json", std::process::id()));
        let mut snapshot = Snapshot::default();
        snapshot.providers[0] = reading(60);
        snapshot.providers[1] = reading(-1);
        save_cache(&path, &snapshot);
        let loaded = load_cache(&path);
        assert_eq!(loaded.providers[0].compact_text(), "42%");
        assert_eq!(loaded.providers[1].compact_text(), "—");
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn a_rejected_query_keeps_the_percentage() {
        let mut previous = reading(60);
        merge(
            &mut previous,
            ProviderUsage {
                state: State::Unavailable,
                ..ProviderUsage::default()
            },
        );
        assert_eq!(previous.compact_text(), "42%");
    }
}
