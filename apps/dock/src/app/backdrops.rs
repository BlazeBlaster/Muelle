//! Event-driven host recovery, plus three bounded checks after startup.
use super::App;
use anyhow::Result;
use windows::Win32::UI::WindowsAndMessaging::{KillTimer, SetTimer};

pub(super) const STARTUP_TIMER: usize = super::BACKDROP_STARTUP_TIMER;
#[derive(Default)]
pub(super) struct StartupRecovery(u8);
impl StartupRecovery {
    fn next_delay(&mut self) -> Option<u32> {
        let delay = [1_000, 3_000, 8_000].get(usize::from(self.0)).copied()?;
        self.0 += 1;
        Some(delay)
    }
}

impl App {
    /// A wallpaper change does not change scene keys. Refresh the host samples
    /// in place, preserving magnification, drag state and open previews/panels.
    pub(super) fn refresh_backdrops(&mut self) -> Result<()> {
        if let Some(stage) = &self.stage {
            self.gfx
                .refresh_window_backdrops(self.visual, &stage.scene.root)?;
        }
        self.refresh_dock_mirror_backdrops()?;
        if let Some(bar) = &self.menubar {
            bar.refresh_backdrops(&self.gfx)?;
        }
        if let Some(preview) = &self.preview {
            preview.refresh_backdrops(&self.gfx)?;
        }
        if let Some(group) = &self.group_view {
            group.refresh_backdrops(&self.gfx)?;
        }
        if let Some(card) = &self.weather.card {
            card.refresh_backdrops(&self.gfx)?;
        }
        self.refresh_clock_backdrops()?;
        if let Some(popup) = &self.weather.popup {
            popup.refresh_backdrops(&self.gfx)?;
        }
        Ok(())
    }

    pub(super) fn schedule_backdrop_recovery(&mut self) {
        if !muelle_shell::system::is_windows_11() {
            return;
        }
        if let Some(delay) = self.backdrop_startup.next_delay() {
            // SAFETY: One timer owned by this App's live input HWND.
            unsafe {
                SetTimer(Some(self.input), STARTUP_TIMER, delay, None);
            }
        }
    }

    pub(super) fn startup_backdrop_tick(&mut self) -> Result<()> {
        // Kill before drawing, including failure paths. Never leave idle polling.
        unsafe {
            let _ = KillTimer(Some(self.input), STARTUP_TIMER);
        }
        self.schedule_backdrop_recovery();
        self.refresh()?;
        self.refresh_backdrops()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn timers_sharing_the_main_window_have_distinct_ids() {
        use super::super::*;
        let ids = [
            REFRESH_TIMER,
            SYNC_TIMER,
            TASKBAR_TIMER,
            TRIM_TIMER,
            BIN_TIMER,
            HIDE_TIMER,
            LEAVE_TIMER,
            PINS_TIMER,
            SPRING_TIMER,
            UPDATE_TIMER,
            PREVIEW_TIMER,
            MASCOT_TIMER,
            COMPANION_TIMER,
            EDGE_TIMER,
            SWITCHER_TIMER,
            FULLSCREEN_TIMER,
            ASSETS_TIMER,
            DRAG_TIMER,
            WELCOME_TIMER,
            BREAK_TIMER,
            CLOCK_TIMER,
            weather::TIMER,
            STARTUP_TIMER,
        ];
        let unique: std::collections::HashSet<_> = ids.into_iter().collect();
        assert_eq!(
            unique.len(),
            ids.len(),
            "timers on the same HWND replace one another when IDs collide"
        );
    }
    #[test]
    #[ignore = "Hidden owned window timers only; no weather request or desktop settings changes"]
    fn native_startup_and_weather_timers_can_both_deliver_messages() -> Result<()> {
        use std::{
            collections::HashSet,
            time::{Duration, Instant},
        };
        use windows::{
            Win32::{
                Foundation::HWND,
                UI::WindowsAndMessaging::{
                    CreateWindowExW, DestroyWindow, MSG, PM_REMOVE, PeekMessageW, WINDOW_EX_STYLE,
                    WM_TIMER, WS_POPUP,
                },
            },
            core::w,
        };
        let hwnd = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                w!("STATIC"),
                w!("Muelle isolated timer test"),
                WS_POPUP,
                0,
                0,
                0,
                0,
                None,
                None,
                None,
                None,
            )?
        };
        struct Window(HWND);
        impl Drop for Window {
            fn drop(&mut self) {
                unsafe {
                    let _ = DestroyWindow(self.0);
                }
            }
        }
        let _window = Window(hwnd);
        let weather = super::super::weather::TIMER;
        unsafe {
            assert_ne!(SetTimer(Some(hwnd), weather, 10, None), 0);
            assert_ne!(SetTimer(Some(hwnd), STARTUP_TIMER, 10, None), 0);
        }
        let mut received = HashSet::new();
        let deadline = Instant::now() + Duration::from_secs(1);
        while received.len() < 2 && Instant::now() < deadline {
            let mut msg = MSG::default();
            while unsafe { PeekMessageW(&mut msg, Some(hwnd), WM_TIMER, WM_TIMER, PM_REMOVE) }
                .as_bool()
            {
                received.insert(msg.wParam.0);
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        unsafe {
            let _ = KillTimer(Some(hwnd), weather);
            let _ = KillTimer(Some(hwnd), STARTUP_TIMER);
        }
        assert_eq!(received, HashSet::from([weather, STARTUP_TIMER]));
        assert_eq!(
            received.len(),
            2,
            "one timer must not replace or impersonate the other"
        );
        Ok(())
    }
    #[test]
    fn startup_checks_finish_even_when_the_backend_does_not_recover() {
        let mut recovery = StartupRecovery::default();
        assert_eq!(recovery.next_delay(), Some(1_000));
        assert_eq!(recovery.next_delay(), Some(3_000));
        assert_eq!(recovery.next_delay(), Some(8_000));
        for _ in 0..10 {
            assert_eq!(recovery.next_delay(), None);
        }
    }
}
