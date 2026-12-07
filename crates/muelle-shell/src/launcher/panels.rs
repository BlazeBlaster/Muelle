//! Click-scoped placement of native panels. Uses the Dock's existing WinEvents;
//! no hooks, timers, background threads or desktop-wide window mover are added.
use std::{
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use windows::Win32::{
    Foundation::{HWND, LPARAM, RECT},
    UI::{
        HiDpi::{
            DPI_AWARENESS_CONTEXT, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
            SetThreadDpiAwarenessContext,
        },
        WindowsAndMessaging::{
            EnumWindows, GetForegroundWindow, GetWindowRect, IsWindowVisible, SWP_ASYNCWINDOWPOS,
            SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, SetWindowPos,
        },
    },
};
use windows::core::BOOL;

/// Captured from the actual bar, in signed physical desktop coordinates.
#[derive(Clone, Copy)]
pub struct Origin {
    pub hwnd: isize,
    pub x: i32,
    pub y: i32,
}
impl Origin {
    pub(super) fn window(self) -> HWND {
        HWND(self.hwnd as *mut _)
    }
}

pub(super) struct PhysicalCoordinates(DPI_AWARENESS_CONTEXT);
impl PhysicalCoordinates {
    pub(super) fn new() -> Self {
        // SAFETY: Only the calling thread is changed, restored by Drop.
        Self(unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) })
    }
}
impl Drop for PhysicalCoordinates {
    fn drop(&mut self) {
        if !self.0.0.is_null() {
            unsafe {
                SetThreadDpiAwarenessContext(self.0);
            }
        }
    }
}

struct Opening {
    origin: Origin,
    until: Instant,
    existing: Vec<isize>,
    target: Option<isize>,
}
impl Opening {
    fn accepts(&self, id: isize, now: Instant) -> bool {
        now < self.until
            && !self.existing.contains(&id)
            && self.target.is_none_or(|target| target == id)
    }
}
static OPENING: Mutex<Option<Opening>> = Mutex::new(None);
static ACTIVE: AtomicBool = AtomicBool::new(false);

pub(super) fn cancel() {
    ACTIVE.store(false, Ordering::Release);
    if let Ok(mut opening) = OPENING.lock() {
        *opening = None;
    }
}

fn panel_class(window: HWND) -> bool {
    matches!(
        crate::tracker::class_name(window).as_str(),
        "ControlCenterWindow" | "Windows.UI.Core.CoreWindow"
    )
}

pub(super) fn arm(origin: Origin) {
    let mut existing = Vec::<isize>::new();
    unsafe extern "system" fn collect(window: HWND, data: LPARAM) -> BOOL {
        if unsafe { IsWindowVisible(window) }.as_bool()
            && panel_class(window)
            && !crate::tracker::is_cloaked(window)
        {
            // SAFETY: EnumWindows is synchronous and the vector stays alive.
            unsafe { &mut *(data.0 as *mut Vec<isize>) }.push(window.0 as isize);
        }
        BOOL(1)
    }
    unsafe {
        let _ = EnumWindows(Some(collect), LPARAM((&raw mut existing) as isize));
    }
    if let Ok(mut opening) = OPENING.lock() {
        *opening = Some(Opening {
            origin,
            until: Instant::now() + Duration::from_millis(1200),
            existing,
            target: None,
        });
        ACTIVE.store(true, Ordering::Release);
    }
}

/// Only a newly shown, foreground, verified shell panel can be repositioned.
/// Expired requests are discarded on the next existing event, even if no panel
/// appeared. An already visible window is never moved to another display.
pub fn follow_panel(window: HWND) {
    if !ACTIVE.load(Ordering::Acquire) {
        return;
    }
    let origin = {
        let Ok(mut pending) = OPENING.try_lock() else {
            return;
        };
        let Some(opening) = pending.as_mut() else {
            return;
        };
        if Instant::now() >= opening.until {
            *pending = None;
            ACTIVE.store(false, Ordering::Release);
            return;
        }
        let id = window.0 as isize;
        if !opening.accepts(id, Instant::now())
            || unsafe { GetForegroundWindow() } != window
            || !panel_class(window)
            || super::flyouts::foreground_panel() != Some(window)
        {
            return;
        }
        opening.target = Some(id);
        opening.origin
    }; // Release the lock before SetWindowPos can send window messages.
    if let Err(error) = place(window, origin) {
        cancel(); // A denied/native placement must not generate an event/log loop.
        crate::log::line(&format!("panel de Windows: no se pudo colocar: {error}"));
    }
}

fn place(window: HWND, origin: Origin) -> windows::core::Result<()> {
    let _dpi = PhysicalCoordinates::new();
    let Some(monitor) = crate::system::monitor_at(windows::Win32::Foundation::POINT {
        x: origin.x,
        y: origin.y.saturating_sub(1),
    }) else {
        return Ok(());
    };
    let mut rect = RECT::default();
    unsafe {
        GetWindowRect(window, &mut rect)?;
    }
    let area = RECT {
        left: monitor.work_left,
        top: monitor.work_top,
        right: monitor.work_right,
        bottom: monitor.work_bottom,
    };
    let at = position(
        area,
        (rect.right - rect.left, rect.bottom - rect.top),
        (origin.x, origin.y),
        (6.0 * monitor.scale).round() as i32,
    );
    if (rect.left, rect.top) != at {
        // Never activate, resize, reparent or change the panel's z-order/style.
        unsafe {
            SetWindowPos(
                window,
                None,
                at.0,
                at.1,
                0,
                0,
                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS,
            )
        }?;
    }
    Ok(())
}

/// Signed physical coordinates, including displays left/above the primary.
pub(super) fn position(
    area: RECT,
    size: (i32, i32),
    anchor: (i32, i32),
    margin: i32,
) -> (i32, i32) {
    let left = area.left.saturating_add(margin);
    let top = area.top.saturating_add(margin);
    let right = area
        .right
        .saturating_sub(margin)
        .saturating_sub(size.0)
        .max(left);
    let bottom = area
        .bottom
        .saturating_sub(margin)
        .saturating_sub(size.1)
        .max(top);
    (
        anchor.0.saturating_sub(size.0 / 2).clamp(left, right),
        anchor.1.clamp(top, bottom),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "Own hidden window only; never opens or moves an actual shell panel"]
    fn native_placement_preserves_window_size_visibility_and_foreground()
    -> windows::core::Result<()> {
        use windows::{
            Win32::UI::WindowsAndMessaging::{
                CreateWindowExW, DestroyWindow, WINDOW_EX_STYLE, WS_POPUP,
            },
            core::w,
        };
        let _dpi = PhysicalCoordinates::new();
        let Some(monitor) = crate::system::primary_monitor() else {
            return Ok(());
        };
        let before = unsafe { GetForegroundWindow() };
        let window = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                w!("STATIC"),
                w!("Muelle isolated panel placement"),
                WS_POPUP,
                0,
                0,
                200,
                100,
                None,
                None,
                None,
                None,
            )?
        };
        struct Owned(HWND);
        impl Drop for Owned {
            fn drop(&mut self) {
                unsafe {
                    let _ = DestroyWindow(self.0);
                }
            }
        }
        let _owned = Owned(window);
        let origin = Origin {
            hwnd: 0,
            x: monitor.work_right - 10,
            y: monitor.work_top + 35,
        };
        place(window, origin)?;
        let mut rect = RECT::default();
        unsafe {
            GetWindowRect(window, &mut rect)?;
        }
        assert_eq!((rect.right - rect.left, rect.bottom - rect.top), (200, 100));
        assert_eq!(unsafe { GetForegroundWindow() }, before);
        assert!(!unsafe { IsWindowVisible(window) }.as_bool());
        assert!(rect.left >= monitor.work_left && rect.right <= monitor.work_right);
        assert!(rect.top >= monitor.work_top && rect.bottom <= monitor.work_bottom);
        Ok(())
    }
    #[test]
    fn only_new_panels_in_the_click_window_can_be_claimed() {
        let now = Instant::now();
        let mut opening = Opening {
            origin: Origin {
                hwnd: 1,
                x: -900,
                y: -165,
            },
            until: now + Duration::from_millis(1200),
            existing: vec![10],
            target: None,
        };
        assert!(
            !opening.accepts(10, now),
            "an existing window keeps its position"
        );
        assert!(opening.accepts(20, now));
        opening.target = Some(20);
        assert!(opening.accepts(20, now));
        assert!(
            !opening.accepts(30, now),
            "another panel cannot steal the origin"
        );
        assert!(
            !opening.accepts(20, opening.until),
            "no continuous repositioning"
        );
    }
    #[test]
    fn panels_fit_portrait_negative_coordinates_and_oversized_windows() {
        let portrait = RECT {
            left: -1080,
            top: -200,
            right: 0,
            bottom: 1720,
        };
        assert_eq!(
            position(portrait, (400, 700), (-900, -165), 6),
            (-1074, -165)
        );
        assert_eq!(position(portrait, (400, 700), (-10, 1600), 6), (-406, 1014));
        assert_eq!(
            position(portrait, (2000, 2000), (-900, -165), 6),
            (-1074, -194)
        );
    }
}
