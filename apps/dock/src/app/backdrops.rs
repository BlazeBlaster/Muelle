//! Event-driven host recovery, plus three bounded checks after startup.
use super::App;
use anyhow::Result;
use windows::Win32::UI::WindowsAndMessaging::{KillTimer, SetTimer};

pub(super) const STARTUP_TIMER: usize = 21;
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
