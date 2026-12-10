use core::ffi::c_void;
use std::{
    mem::size_of,
    sync::{
        OnceLock,
        atomic::{AtomicU8, Ordering},
    },
};
pub mod displays;

use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, POINT, RECT},
        Graphics::{
            Dwm::{DWMWA_USE_HOSTBACKDROPBRUSH, DwmSetWindowAttribute},
            Gdi::{
                EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITOR_DEFAULTTONULL,
                MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromPoint,
            },
        },
        System::{
            Com::CoTaskMemFree,
            LibraryLoader::{GetModuleHandleW, GetProcAddress},
            Registry::{
                HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RRF_RT_REG_SZ,
                RegGetValueW,
            },
        },
        UI::{
            HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI},
            Shell::{FOLDERID_Downloads, KF_FLAG_DEFAULT, SHGetKnownFolderPath},
            WindowsAndMessaging::{SPI_GETCLIENTAREAANIMATION, SystemParametersInfoW},
        },
    },
    core::{BOOL, PCWSTR, s, w},
};

const WIN10_HOST_BACKDROP_MIN_BUILD: u32 = 18362;
const WCA_ACCENT_POLICY: u32 = 19;
const ACCENT_ENABLE_HOSTBACKDROP: i32 = 5;

const WIN10_BACKDROP_UNKNOWN: u8 = 0;
const WIN10_BACKDROP_SUPPORTED: u8 = 1;
const WIN10_BACKDROP_FAILED: u8 = 2;

static WIN10_BACKDROP_STATE: AtomicU8 = AtomicU8::new(WIN10_BACKDROP_UNKNOWN);

fn next_win10_state(current: u8, ok: bool) -> u8 {
    if ok {
        WIN10_BACKDROP_SUPPORTED
    } else if current == WIN10_BACKDROP_UNKNOWN {
        WIN10_BACKDROP_FAILED
    } else {
        current
    }
}

#[repr(C)]
struct AccentPolicy {
    state: i32,
    flags: u32,
    gradient_color: u32,
    animation_id: i32,
}

#[repr(C)]
struct WindowCompositionAttribData {
    attrib: u32,
    data: *mut c_void,
    size: usize,
}

type SetWindowCompositionAttributeFn =
    unsafe extern "system" fn(HWND, *mut WindowCompositionAttribData) -> BOOL;

fn set_window_composition_attribute_fn() -> Option<SetWindowCompositionAttributeFn> {
    static FN: OnceLock<Option<SetWindowCompositionAttributeFn>> = OnceLock::new();
    *FN.get_or_init(|| {
        // SAFETY: `user32.dll` is always loaded in GUI processes; `GetProcAddress`
        // resolves `SetWindowCompositionAttribute` by exact ASCII export name and
        // its signature matches `SetWindowCompositionAttributeFn`.
        unsafe {
            let module = GetModuleHandleW(w!("user32.dll")).ok()?;
            let proc_addr = GetProcAddress(module, s!("SetWindowCompositionAttribute"))?;
            Some(core::mem::transmute::<
                unsafe extern "system" fn() -> isize,
                SetWindowCompositionAttributeFn,
            >(proc_addr))
        }
    })
}

/// Returns `true` if Windows uses the light theme for the taskbar and shell.
///
/// Assumes the dark theme on read failure (the Windows 11 shell default).
#[must_use]
pub fn uses_light_theme() -> bool {
    personalize(w!("SystemUsesLightTheme")).is_some_and(|value| value != 0)
}

/// Returns `true` while Windows draws see-through surfaces: "Transparency
/// effects" is on, energy saver is off (it turns them off), and the host OS
/// supports `CreateHostBackdropBrush`. Otherwise the system backdrop brush
/// stops blurring and shows up black, so glass has to be drawn solid.
#[must_use]
pub fn transparency_enabled() -> bool {
    if !host_backdrop_supported() {
        return false;
    }
    // Missing means never changed, and the default is on.
    !energy_saver_on() && personalize(w!("EnableTransparency")) != Some(0)
}

fn host_backdrop_supported_for(build: Option<u32>, has_wca: bool, win10_failed: bool) -> bool {
    match build {
        None | Some(22000..) => true,
        Some(b) => b >= WIN10_HOST_BACKDROP_MIN_BUILD && has_wca && !win10_failed,
    }
}

/// Returns `true` when this Windows version can feed the desktop background into
/// `CreateHostBackdropBrush` (natively via DWM on Windows 11, or via
/// `SetWindowCompositionAttribute` on Windows 10 1903+).
#[must_use]
pub fn host_backdrop_supported() -> bool {
    host_backdrop_supported_for(
        windows_build_cached(),
        set_window_composition_attribute_fn().is_some(),
        WIN10_BACKDROP_STATE.load(Ordering::Relaxed) == WIN10_BACKDROP_FAILED,
    )
}

/// Enables host backdrop sampling on a top-level composition `HWND`.
///
/// Windows 11 uses `DWMWA_USE_HOSTBACKDROPBRUSH`. Windows 10 (1903+) falls back
/// to `SetWindowCompositionAttribute(WCA_ACCENT_POLICY, ACCENT_ENABLE_HOSTBACKDROP)`
/// so `CreateHostBackdropBrush` samples and blurs the desktop instead of
/// rendering black. On Windows 10, call this once when creating the window
/// (before attaching `DesktopWindowTarget`), not repeatedly on live
/// composition surfaces; an initial failure marks Win10 host backdrop
/// unsupported so the caller falls back cleanly to solid materials.
pub fn enable_host_backdrop(hwnd: isize) -> bool {
    if hwnd == 0 {
        return false;
    }
    let hwnd = HWND(hwnd as *mut _);
    if is_windows_11() {
        let enable = BOOL::from(true);
        // SAFETY: The caller owns this live HWND and `enable` outlives the call.
        return unsafe {
            DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_HOSTBACKDROPBRUSH,
                (&raw const enable).cast(),
                size_of::<BOOL>() as u32,
            )
        }
        .is_ok();
    }
    if !host_backdrop_supported() {
        return false;
    }
    let Some(func) = set_window_composition_attribute_fn() else {
        return false;
    };
    let mut accent = AccentPolicy {
        state: ACCENT_ENABLE_HOSTBACKDROP,
        flags: 0,
        gradient_color: 0,
        animation_id: 0,
    };
    let mut data = WindowCompositionAttribData {
        attrib: WCA_ACCENT_POLICY,
        data: (&raw mut accent).cast(),
        size: size_of::<AccentPolicy>(),
    };
    // SAFETY: `hwnd` is a live window owned by the caller and `data` points to
    // `accent` for the duration of the synchronous call.
    let ok = unsafe { func(hwnd, &raw mut data) }.as_bool();
    let mut current = WIN10_BACKDROP_STATE.load(Ordering::Relaxed);
    loop {
        let next = next_win10_state(current, ok);
        if next == current {
            break;
        }
        match WIN10_BACKDROP_STATE.compare_exchange_weak(
            current,
            next,
            Ordering::Relaxed,
            Ordering::Relaxed,
        ) {
            Ok(_) => break,
            Err(actual) => current = actual,
        }
    }
    ok
}

/// `true` while energy saver (battery saver on Windows 10) is on.
#[must_use]
pub fn energy_saver_on() -> bool {
    if let Some(on) = crate::power::notified_saver_state() {
        return on;
    }
    use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
    const SAVER_ON: u8 = 1;
    let mut status = SYSTEM_POWER_STATUS::default();
    // SAFETY: `status` is a valid structure the call fills in.
    unsafe { GetSystemPowerStatus(&mut status) }.is_ok() && status.SystemStatusFlag & SAVER_ON != 0
}

/// The input language of the window in front as two capital letters
/// ("ES", "EN"), or `None` with a single language installed: the Windows
/// taskbar only shows its language indicator when there is a choice.
/// Korean, Japanese and Chinese add the IME input mode ("KO:한", "JA:あ",
/// "JA:A"), even as the only language: their IME has a choice of its own,
/// and the same letters type differently in each mode.
#[must_use]
pub fn input_language() -> Option<String> {
    use windows::Win32::{
        Globalization::LCIDToLocaleName, UI::Input::KeyboardAndMouse::GetKeyboardLayoutList,
    };
    // Each thread has its own layout: the one that matters is in front.
    let context = crate::keyboard::Context::current()?;
    let glyph = context
        .ime_mode()
        .and_then(|mode| crate::keyboard::ime_glyph(context.layout, mode));
    // SAFETY: Read-only queries; `name` is a valid buffer for the locale name.
    unsafe {
        if glyph.is_none() && GetKeyboardLayoutList(None) < 2 {
            return None;
        }
        let language = (context.layout as usize & 0xFFFF) as u32;
        let mut name = [0u16; 85];
        let len = usize::try_from(LCIDToLocaleName(language, Some(&mut name), 0)).ok()?;
        let tag = String::from_utf16_lossy(name.get(..len.checked_sub(1)?)?);
        let code = tag.split('-').next()?.to_uppercase();
        match glyph {
            Some(glyph) if code.is_empty() => Some(glyph.to_owned()),
            Some(glyph) => Some(format!("{code}:{glyph}")),
            None => (!code.is_empty()).then_some(code),
        }
    }
}

fn windows_build_cached() -> Option<u32> {
    static BUILD: OnceLock<Option<u32>> = OnceLock::new();
    *BUILD.get_or_init(windows_build)
}

/// `true` on Windows 11 (build 22000 or later), `false` on Windows 10.
/// Read once: the version does not change while the dock runs.
#[must_use]
pub fn is_windows_11() -> bool {
    static WINDOWS_11: OnceLock<bool> = OnceLock::new();
    *WINDOWS_11.get_or_init(|| windows_build_cached().is_none_or(|build| build >= 22000))
}

/// The Windows build number, e.g. 26100. Windows reports "10.0" for both
/// Windows 10 and 11; only the build tells them apart.
fn windows_build() -> Option<u32> {
    let mut buffer = [0u16; 16];
    let mut size = size_of_val(&buffer) as u32;
    // SAFETY: `buffer` and `size` describe a valid buffer for the string.
    unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            w!("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion"),
            w!("CurrentBuildNumber"),
            RRF_RT_REG_SZ,
            None,
            Some(buffer.as_mut_ptr().cast()),
            Some(&mut size),
        )
    }
    .ok()
    .ok()?;
    let len = buffer
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(buffer.len());
    String::from_utf16_lossy(&buffer[..len]).parse().ok()
}

/// A DWORD from the user's personalization settings.
/// The accent color chosen in Settings → Personalization → Colors, as
/// red, green and blue.
#[must_use]
pub fn accent_color() -> Option<[u8; 3]> {
    let mut value = 0u32;
    let mut size = size_of::<u32>() as u32;
    // SAFETY: `value` and `size` describe a valid 4-byte buffer.
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!(r"Software\Microsoft\Windows\DWM"),
            w!("AccentColor"),
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut value).cast()),
            Some(&mut size),
        )
    }
    .ok()
    .ok()?;
    // Stored as 0xAABBGGRR.
    let [r, g, b, _] = value.to_le_bytes();
    Some([r, g, b])
}

fn personalize(name: PCWSTR) -> Option<u32> {
    let mut value = 0u32;
    let mut size = size_of::<u32>() as u32;
    // SAFETY: `value` and `size` describe a valid 4-byte buffer.
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            name,
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut value).cast()),
            Some(&mut size),
        )
    }
    .is_ok()
    .then_some(value)
}

/// Monitor bounds, work area, and scale in physical pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Monitor {
    /// Full-screen bounds.
    pub screen: RECT,
    pub work_left: i32,
    pub work_top: i32,
    pub work_right: i32,
    pub work_bottom: i32,
    /// 1.0 = 96 DPI (100%).
    pub scale: f32,
}

/// Primary monitor. `None` only if Windows cannot describe it.
#[must_use]
pub fn primary_monitor() -> Option<Monitor> {
    // SAFETY: The origin is on the primary monitor in virtual screen coordinates.
    monitor_info(unsafe { MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY) })
}

/// The monitor containing a screen point, with no fallback for gaps or disconnected displays.
#[must_use]
pub fn monitor_at(point: POINT) -> Option<Monitor> {
    // SAFETY: Read-only monitor lookup.
    monitor_info(unsafe { MonitorFromPoint(point, MONITOR_DEFAULTTONULL) })
}

/// The display containing most of a window. Windows uses its restore rectangle
/// when minimized, rather than the off-screen minimized coordinates. No DPI query.
#[must_use]
pub fn window_screen(window: isize) -> Option<RECT> {
    use windows::Win32::{
        Foundation::HWND,
        Graphics::Gdi::{MONITOR_DEFAULTTONEAREST, MonitorFromWindow},
    };
    if window == 0
        || !unsafe {
            windows::Win32::UI::WindowsAndMessaging::IsWindow(Some(HWND(window as *mut _)))
        }
        .as_bool()
    {
        return None;
    }
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: Read-only lookup; Windows fills this initialized structure.
    unsafe {
        let monitor = MonitorFromWindow(HWND(window as *mut _), MONITOR_DEFAULTTONEAREST);
        GetMonitorInfoW(monitor, &mut info)
            .as_bool()
            .then_some(info.rcMonitor)
    }
}

/// Physical bounds of the connected displays, including negative coordinates.
#[must_use]
pub fn monitor_rects() -> Vec<RECT> {
    unsafe extern "system" fn append(_: HMONITOR, _: HDC, rect: *mut RECT, data: LPARAM) -> BOOL {
        // SAFETY: EnumDisplayMonitors runs synchronously and supplies the
        // current monitor bounds. The caller owns the vector for that call.
        unsafe {
            (&mut *(data.0 as *mut Vec<RECT>)).push(*rect);
        }
        BOOL(1)
    }
    let mut screens = Vec::new();
    // SAFETY: The callback's vector lives through the synchronous enumeration.
    if unsafe {
        !EnumDisplayMonitors(
            None,
            None,
            Some(append),
            LPARAM((&raw mut screens) as isize),
        )
        .as_bool()
    } {
        screens.clear();
    }
    screens
}

fn monitor_info(handle: HMONITOR) -> Option<Monitor> {
    // SAFETY: Read-only queries using correctly sized structures.
    unsafe {
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(handle, &mut info).as_bool() {
            return None;
        }
        let (mut dpi_x, mut dpi_y) = (96u32, 96u32);
        // Fall back to 96 DPI.
        let _ = GetDpiForMonitor(handle, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y);
        Some(Monitor {
            screen: info.rcMonitor,
            work_left: info.rcWork.left,
            work_top: info.rcWork.top,
            work_right: info.rcWork.right,
            work_bottom: info.rcWork.bottom,
            scale: dpi_x as f32 / 96.0,
        })
    }
}

/// Path to the user's Downloads folder, which may be on another drive.
#[must_use]
pub fn downloads_folder() -> Option<String> {
    // SAFETY: The returned string is copied and freed with the allocator that created it.
    unsafe {
        let raw = SHGetKnownFolderPath(&FOLDERID_Downloads, KF_FLAG_DEFAULT, None).ok()?;
        let path = raw.to_string().ok();
        CoTaskMemFree(Some(raw.as_ptr().cast()));
        path
    }
}

/// The languages Muelle's text comes in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiLanguage {
    Spanish,
    English,
    French,
    Chinese,
    Hindi,
    Arabic,
    Bengali,
    Portuguese,
    Russian,
    Korean,
}

/// The Windows display language, or English when Muelle has no text in it.
#[must_use]
pub fn ui_language() -> UiLanguage {
    // SAFETY: Read-only query.
    let language = unsafe { windows::Win32::Globalization::GetUserDefaultUILanguage() };
    ui_language_from_id(language)
}

fn ui_language_from_id(language: u16) -> UiLanguage {
    // PRIMARYLANGID: regional variants share the low ten bits.
    match language & 0x3FF {
        0x0A => UiLanguage::Spanish,
        0x0C => UiLanguage::French,
        0x04 => UiLanguage::Chinese,
        0x39 => UiLanguage::Hindi,
        0x01 => UiLanguage::Arabic,
        0x45 => UiLanguage::Bengali,
        0x16 => UiLanguage::Portuguese,
        0x19 => UiLanguage::Russian,
        0x12 => UiLanguage::Korean,
        _ => UiLanguage::English,
    }
}

/// `false` if the user turned off "Animation effects" in Windows settings.
#[must_use]
pub fn animations_enabled() -> bool {
    let mut enabled = BOOL::from(true);
    // SAFETY: `enabled` is a valid BOOL the call writes to.
    unsafe {
        let _ = SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some((&raw mut enabled).cast()),
            Default::default(),
        );
    }
    enabled.as_bool()
}

/// Enables or disables the DWM transitions (minimize, maximize, close
/// animations) of one window. It works across processes.
pub fn set_window_transitions(hwnd: isize, enabled: bool) {
    let disabled = BOOL::from(!enabled);
    // SAFETY: The value outlives the call; a window that has closed makes it fail harmlessly.
    unsafe {
        let _ = windows::Win32::Graphics::Dwm::DwmSetWindowAttribute(
            windows::Win32::Foundation::HWND(hwnd as *mut _),
            windows::Win32::Graphics::Dwm::DWMWA_TRANSITIONS_FORCEDISABLED,
            (&raw const disabled).cast(),
            size_of::<BOOL>() as u32,
        );
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Battery {
    /// 0..=100.
    pub percent: u8,
    pub charging: bool,
    pub saver: bool,
}

/// Battery state, or `None` on a computer without a battery.
#[must_use]
pub fn battery() -> Option<Battery> {
    use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
    const NO_BATTERY: u8 = 128;
    const UNKNOWN: u8 = 255;
    let mut status = SYSTEM_POWER_STATUS::default();
    // SAFETY: `status` is a valid structure the call fills in.
    unsafe { GetSystemPowerStatus(&mut status) }.ok()?;
    let saver = energy_saver_on();
    (status.BatteryFlag & NO_BATTERY == 0
        && status.BatteryFlag != UNKNOWN
        && status.BatteryLifePercent <= 100)
        .then_some(Battery {
            percent: status.BatteryLifePercent,
            charging: status.ACLineStatus == 1,
            saver,
        })
}

/// Current date and time in the regional format of the user, e.g. "vie 13 nov  19:42".
#[must_use]
pub fn clock_text() -> String {
    let (date, time) = now_text(w!("ddd d MMM"));
    format!("{date}  {time}")
}

/// What the Dock's clock shows, in the user's regional format.
pub struct ClockLines {
    /// The time without seconds or the AM/PM marker, e.g. "10:45".
    pub time: String,
    /// "p. m.", "PM"; empty where the clock runs to 24 hours.
    pub marker: String,
    /// The date as the picture lays it out, starting with a capital.
    pub date: String,
}

/// The time and the date as `picture` lays it out (see `GetDateFormatEx`).
#[must_use]
pub fn clock_lines(picture: windows::core::PCWSTR) -> ClockLines {
    use windows::Win32::Globalization::{GetTimeFormatEx, TIME_NOSECONDS, TIME_NOTIMEMARKER};
    let (date, full) = now_text(picture);
    let mut bare = [0u16; 32];
    // SAFETY: The buffer lives for the call, which returns the length written
    // including the terminator (0 on failure).
    let len = unsafe {
        GetTimeFormatEx(
            None,
            TIME_NOSECONDS | TIME_NOTIMEMARKER,
            None,
            None,
            Some(&mut bare),
        )
    };
    let time = String::from_utf16_lossy(&bare[..(len - 1).max(0) as usize])
        .trim()
        .to_owned();
    let marker = if time.is_empty() {
        String::new()
    } else {
        full.replacen(&time, "", 1).trim().to_owned()
    };
    let mut letters = date.chars();
    let date = letters.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(letters).collect()
    });
    ClockLines {
        time: if time.is_empty() { full } else { time },
        marker,
        date,
    }
}

/// The full date, as in "martes, 8 de diciembre de 2026".
#[must_use]
pub fn long_date() -> String {
    use windows::Win32::Globalization::{DATE_LONGDATE, GetDateFormatEx};
    let mut date = [0u16; 96];
    // SAFETY: The buffer lives for the call, which returns the length written
    // including the terminator (0 on failure).
    let len = unsafe { GetDateFormatEx(None, DATE_LONGDATE, None, None, Some(&mut date), None) };
    String::from_utf16_lossy(&date[..(len - 1).max(0) as usize])
}

/// Current time without seconds in the user's regional format, e.g. "19:42" or "7:42 PM".
#[must_use]
pub fn clock_time() -> String {
    use windows::Win32::Globalization::{GetTimeFormatEx, TIME_NOSECONDS};
    let mut time = [0u16; 32];
    // SAFETY: The buffer lives for the call, which returns the length written
    // including the terminator (0 on failure).
    let len = unsafe { GetTimeFormatEx(None, TIME_NOSECONDS, None, None, Some(&mut time)) };
    String::from_utf16_lossy(&time[..(len - 1).max(0) as usize])
}

/// The user's Windows regional format locale name (e.g. "zh-CN", "en-US", "es-ES").
#[must_use]
pub fn user_locale() -> Option<String> {
    use windows::Win32::{
        Globalization::GetUserDefaultLocaleName, System::SystemServices::LOCALE_NAME_MAX_LENGTH,
    };
    let mut name = [0u16; LOCALE_NAME_MAX_LENGTH as usize];
    // SAFETY: The buffer has capacity LOCALE_NAME_MAX_LENGTH, as required by the API.
    let len = unsafe { GetUserDefaultLocaleName(&mut name) };
    if len <= 1 {
        return None;
    }
    Some(String::from_utf16_lossy(&name[..(len - 1) as usize]))
}

/// The date as `picture` lays it out and the time without seconds, now.
fn now_text(picture: windows::core::PCWSTR) -> (String, String) {
    use windows::Win32::Globalization::{GetDateFormatEx, GetTimeFormatEx, TIME_NOSECONDS};
    let mut date = [0u16; 64];
    let mut time = [0u16; 32];
    // SAFETY: The buffers live for the calls, which return the length written
    // including the terminator (0 on failure).
    let (date_len, time_len) = unsafe {
        (
            GetDateFormatEx(
                None,
                Default::default(),
                None,
                picture,
                Some(&mut date),
                None,
            ),
            GetTimeFormatEx(None, TIME_NOSECONDS, None, None, Some(&mut time)),
        )
    };
    let text =
        |buffer: &[u16], len: i32| String::from_utf16_lossy(&buffer[..(len - 1).max(0) as usize]);
    (text(&date, date_len), text(&time, time_len))
}

#[cfg(test)]
mod language_tests {
    use super::{UiLanguage, ui_language_from_id};

    #[test]
    fn windows_display_languages_include_regional_variants() {
        for (id, expected) in [
            (0x0409, UiLanguage::English),
            (0x080A, UiLanguage::Spanish),
            (0x0C0C, UiLanguage::French),
            (0x0804, UiLanguage::Chinese),
            (0x1004, UiLanguage::Chinese),
            (0x0439, UiLanguage::Hindi),
            (0x0401, UiLanguage::Arabic),
            (0x0C01, UiLanguage::Arabic),
            (0x0445, UiLanguage::Bengali),
            (0x0845, UiLanguage::Bengali),
            (0x0416, UiLanguage::Portuguese),
            (0x0816, UiLanguage::Portuguese),
            (0x0419, UiLanguage::Russian),
            (0x0819, UiLanguage::Russian),
            (0x0412, UiLanguage::Korean),
            (0x0407, UiLanguage::English),
        ] {
            assert_eq!(ui_language_from_id(id), expected, "LANGID {id:04x}");
        }
    }
}

#[cfg(test)]
mod backdrop_tests {
    use super::{
        WIN10_BACKDROP_FAILED, WIN10_BACKDROP_SUPPORTED, WIN10_BACKDROP_UNKNOWN,
        enable_host_backdrop, host_backdrop_supported_for, next_win10_state,
    };

    #[test]
    fn windows_11_and_unknown_builds_always_support_host_backdrop() {
        for build in [None, Some(22000), Some(22621), Some(26100)] {
            assert!(host_backdrop_supported_for(build, false, true));
        }
    }

    #[test]
    fn windows_10_requires_build_1903_wca_export_and_no_prior_failure() {
        assert!(host_backdrop_supported_for(Some(18362), true, false));
        assert!(host_backdrop_supported_for(Some(19045), true, false));
        assert!(!host_backdrop_supported_for(Some(19045), false, false));
        assert!(!host_backdrop_supported_for(Some(19045), true, true));
        assert!(!host_backdrop_supported_for(Some(17763), true, false));
    }

    #[test]
    fn transient_failure_after_success_does_not_permanently_disable_win10_glass() {
        assert_eq!(
            next_win10_state(WIN10_BACKDROP_UNKNOWN, false),
            WIN10_BACKDROP_FAILED
        );
        assert_eq!(
            next_win10_state(WIN10_BACKDROP_UNKNOWN, true),
            WIN10_BACKDROP_SUPPORTED
        );
        assert_eq!(
            next_win10_state(WIN10_BACKDROP_SUPPORTED, false),
            WIN10_BACKDROP_SUPPORTED
        );
    }

    #[test]
    fn null_hwnd_is_rejected_without_marking_failure() {
        assert!(!enable_host_backdrop(0));
    }
}
