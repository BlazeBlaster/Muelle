//! Optional output-level history. No PCM capture, microphone, files or network.
//! COM queries stay on one worker; an inactive worker blocks without a timer.
use std::{
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    thread,
    time::{Duration, Instant},
};
use windows::Win32::{
    Foundation::{HWND, LPARAM, WPARAM},
    Media::Audio::{
        Endpoints::IAudioMeterInformation, IMMDeviceEnumerator, MMDeviceEnumerator, eConsole,
        eRender,
    },
    System::Com::{
        CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
    },
    UI::WindowsAndMessaging::PostMessageW,
};

const PERIOD: Duration = Duration::from_millis(50);
#[derive(Clone, Copy, Default)]
struct Control {
    active: bool,
    stop: bool,
    revision: u64,
}
#[derive(Default)]
struct Shared {
    control: Mutex<Control>,
    wake: Condvar,
    levels: AtomicU32,
    pending: AtomicBool,
}
impl Shared {
    fn change(&self, update: impl FnOnce(&mut Control)) {
        if let Ok(mut control) = self.control.lock() {
            update(&mut control);
            control.revision = control.revision.wrapping_add(1);
            self.levels.store(0, Ordering::Release);
            self.wake.notify_one();
        }
    }
}

pub struct Watch {
    shared: Arc<Shared>,
}
impl Watch {
    /// Created only for the opt-in visualizer. Inactive: no endpoint or wakeups.
    pub fn new(window: isize, message: u32) -> Option<Self> {
        let shared = Arc::new(Shared::default());
        let worker = shared.clone();
        thread::Builder::new()
            .name("music-levels".into())
            .spawn(move || {
                // The interface and its native apartment never leave this worker.
                if unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_err() {
                    return;
                }
                run(
                    &worker,
                    native_source,
                    || unsafe {
                        if PostMessageW(Some(HWND(window as *mut _)), message, WPARAM(0), LPARAM(0))
                            .is_err()
                        {
                            worker.pending.store(false, Ordering::Release);
                        }
                    },
                    PERIOD,
                );
                unsafe {
                    CoUninitialize();
                }
            })
            .ok()?;
        Some(Self { shared })
    }

    pub fn set_active(&self, active: bool) -> bool {
        let Ok(mut control) = self.shared.control.lock() else {
            return false;
        };
        if control.active == active {
            return false;
        }
        control.active = active;
        control.revision = control.revision.wrapping_add(1);
        self.shared.levels.store(0, Ordering::Release);
        self.shared.wake.notify_one();
        true
    }

    /// Called on the existing default-output-device notification, not per frame.
    pub fn rebind(&self) {
        self.shared.change(|_| {});
    }

    pub fn levels(&self) -> [u8; 4] {
        self.shared.pending.store(false, Ordering::Release);
        self.shared.levels.load(Ordering::Acquire).to_le_bytes()
    }
}
impl Drop for Watch {
    fn drop(&mut self) {
        self.shared.change(|control| {
            control.active = false;
            control.stop = true;
        });
    }
}

fn native_source() -> Option<impl FnMut() -> Option<f32>> {
    // Render endpoint only. Windows supplies a scalar peak, not audio samples.
    let meter = unsafe {
        let devices: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
        devices
            .GetDefaultAudioEndpoint(eRender, eConsole)
            .ok()?
            .Activate::<IAudioMeterInformation>(CLSCTX_ALL, None)
            .ok()?
    };
    Some(move || unsafe { meter.GetPeakValue().ok() })
}

fn level(peak: f32) -> u8 {
    if !peak.is_finite() || peak < 0.001 {
        return 0;
    }
    // A small non-linear range is legible at 12px; silence is never animated.
    (peak.clamp(0.0, 1.0).sqrt() * 32.0).round() as u8
}

fn run<R: FnMut() -> Option<f32>>(
    shared: &Shared,
    mut open: impl FnMut() -> Option<R>,
    notify: impl Fn(),
    period: Duration,
) {
    let mut source = None;
    let mut revision = u64::MAX;
    let mut history = [0u8; 4];
    let mut retry = Duration::from_secs(1);
    let mut next = Instant::now();
    loop {
        let Ok(control) = shared.control.lock() else {
            return;
        };
        if control.stop {
            return;
        }
        if revision != control.revision {
            source = None;
            history = [0; 4];
            revision = control.revision;
            retry = Duration::from_secs(1);
            next = Instant::now();
        }
        if !control.active {
            source = None;
            // No timed wakeups or held endpoint while paused/hidden/muted.
            match shared.wake.wait(control) {
                Ok(_) => continue,
                Err(_) => return,
            }
        }
        if let Some(wait) = next.checked_duration_since(Instant::now()) {
            match shared.wake.wait_timeout(control, wait) {
                Ok(_) => continue,
                Err(_) => return,
            }
        }
        drop(control);
        if source.is_none() {
            source = open();
        }
        let peak = source.as_mut().and_then(|read| read());
        let failed = peak.is_none();
        if failed {
            source = None;
            history = [0; 4];
            next = Instant::now() + retry;
            retry = (retry * 2).min(Duration::from_secs(30));
        } else {
            history.rotate_left(1);
            history[3] = level(peak.unwrap_or(0.0));
            retry = Duration::from_secs(1);
            // Never catch up missed frames or flood the UI after a slow query.
            next = Instant::now() + period;
        }
        let Ok(control) = shared.control.lock() else {
            return;
        };
        if control.stop {
            return;
        }
        if !control.active || control.revision != revision {
            continue;
        }
        let packed = u32::from_le_bytes(history);
        if shared.levels.swap(packed, Ordering::AcqRel) != packed
            && !shared.pending.swap(true, Ordering::AcqRel)
        {
            notify();
        }
    }
}

#[cfg(test)]
mod tests;
