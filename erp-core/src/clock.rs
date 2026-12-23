//! The PC's own clock, available in SQL as `now_local()`.
//!
//! SQLite's 'localtime' is missing from the copy that ships with Windows, where
//! dates would silently be UTC: yesterday, for anything entered early in the day in India.

use std::sync::{Arc, Mutex};

use rusqlite::functions::FunctionFlags;
use rusqlite::Connection;

#[repr(C)]
#[derive(Default)]
struct SystemTime {
    year: u16,
    month: u16,
    _weekday: u16,
    day: u16,
    hour: u16,
    minute: u16,
    second: u16,
    _ms: u16,
}

#[link(name = "kernel32")]
extern "system" {
    fn GetLocalTime(t: *mut SystemTime);
}

/// `YYYY-MM-DD HH:MM:SS` in the PC's time zone.
fn now_local() -> String {
    let mut t = SystemTime::default();
    // SAFETY: the struct has the layout of SYSTEMTIME and outlives the call.
    unsafe { GetLocalTime(&mut t) };
    format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02}", t.year, t.month, t.day, t.hour, t.minute, t.second)
}

/// Also registers `app_user()`, the signed-in user that the edit log records.
pub(crate) fn register(conn: &Connection, user: Arc<Mutex<String>>) -> rusqlite::Result<()> {
    let flags = FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_INNOCUOUS;
    conn.create_scalar_function("app_user", 0, flags, move |_| Ok(user.lock().unwrap_or_else(|e| e.into_inner()).clone()))?;
    conn.create_scalar_function("now_local", 0, flags, |_| Ok(now_local()))
}
