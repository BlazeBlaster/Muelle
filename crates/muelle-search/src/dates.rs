//! The second line of a file or folder result: when it changed, and where it is.

use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
use windows::Win32::Globalization::{
    DATE_SHORTDATE, GetDateFormatEx, GetTimeFormatEx, TIME_NOSECONDS,
};
use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
use windows::core::PCWSTR;

use crate::strings::Strings;

/// Such as `Today, 9:32 · Documents`. `None` if the file cannot be read.
pub fn describe(path: &str, strings: &Strings) -> Option<String> {
    let path = Path::new(path);
    let changed = std::fs::metadata(path).ok()?.modified().ok()?;
    let folder = path.parent()?;
    let folder = folder
        .file_name()
        .map_or_else(|| folder.to_string_lossy(), |name| name.to_string_lossy());
    let when = local(changed)?;
    let day = |t: &SYSTEMTIME| (t.wYear, t.wMonth, t.wDay);
    let now = SystemTime::now();
    let on = |time| local(time).is_some_and(|other| day(&other) == day(&when));
    let date = if on(now) {
        format!("{}, {}", strings.today, clock(&when)?)
    } else if on(now - Duration::from_secs(24 * 60 * 60)) {
        format!("{}, {}", strings.yesterday, clock(&when)?)
    } else {
        short_date(&when)?
    };
    Some(format!("{date}  \u{00B7}  {folder}"))
}

fn local(time: SystemTime) -> Option<SYSTEMTIME> {
    // A FILETIME counts tenths of microseconds from 1601.
    const UNIX_START: u64 = 116_444_736_000_000_000;
    let since = time.duration_since(UNIX_EPOCH).ok()?;
    let ticks = UNIX_START + u64::try_from(since.as_nanos() / 100).ok()?;
    let file = FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    let (mut utc, mut local) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    // SAFETY: Both calls only read their input and fill the output.
    unsafe {
        FileTimeToSystemTime(&file, &mut utc).ok()?;
        SystemTimeToTzSpecificLocalTime(None, &utc, &mut local).ok()?;
    }
    Some(local)
}

/// The time as the user's regional settings write it.
fn clock(time: &SYSTEMTIME) -> Option<String> {
    let mut text = [0u16; 64];
    // SAFETY: A null locale and format mean the user's own.
    let length = unsafe {
        GetTimeFormatEx(
            PCWSTR::null(),
            TIME_NOSECONDS,
            Some(time),
            PCWSTR::null(),
            Some(&mut text),
        )
    };
    written(&text, length)
}

fn short_date(time: &SYSTEMTIME) -> Option<String> {
    let mut text = [0u16; 64];
    // SAFETY: As above.
    let length = unsafe {
        GetDateFormatEx(
            PCWSTR::null(),
            DATE_SHORTDATE,
            Some(time),
            PCWSTR::null(),
            Some(&mut text),
            PCWSTR::null(),
        )
    };
    written(&text, length)
}

/// `length` includes the terminating zero, and is zero on failure.
fn written(text: &[u16], length: i32) -> Option<String> {
    let length = usize::try_from(length).ok()?.checked_sub(1)?;
    Some(String::from_utf16_lossy(text.get(..length)?))
}
