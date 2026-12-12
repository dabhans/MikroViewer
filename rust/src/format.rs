// Number and time formatting. Numbers follow the operating system's locale (decimal and
// thousands separators), times are local 24-hour, as in the Electron version.

use std::sync::OnceLock;

use chrono::{Local, TimeZone};

use crate::types::{Millis, SensorValue};

struct Separators {
    decimal: String,
    thousands: String,
}

fn separators() -> &'static Separators {
    static SEP: OnceLock<Separators> = OnceLock::new();
    SEP.get_or_init(|| os_separators().unwrap_or(Separators { decimal: ".".into(), thousands: ",".into() }))
}

#[cfg(windows)]
fn os_separators() -> Option<Separators> {
    use windows_sys::Win32::Globalization::{GetLocaleInfoEx, LOCALE_SDECIMAL, LOCALE_STHOUSAND};
    let read = |what: u32| -> Option<String> {
        let mut buf = [0u16; 8];
        // A null locale name is the user's default locale.
        let n = unsafe { GetLocaleInfoEx(std::ptr::null(), what, buf.as_mut_ptr(), buf.len() as i32) };
        if n <= 1 {
            return None;
        }
        Some(String::from_utf16_lossy(&buf[..(n - 1) as usize]))
    };
    let thousands = read(LOCALE_STHOUSAND)?;
    // Intl uses a normal space for the narrow no-break space some locales have.
    Some(Separators { decimal: read(LOCALE_SDECIMAL)?, thousands: thousands.replace('\u{a0}', "\u{a0}") })
}

#[cfg(not(windows))]
fn os_separators() -> Option<Separators> {
    None
}

fn group(int: u64) -> String {
    let s = int.to_string();
    let sep = &separators().thousands;
    let mut out = String::with_capacity(s.len() + s.len() / 3 * sep.len());
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push_str(sep);
        }
        out.push(c);
    }
    out
}

/// At most `decimals` fraction digits, trailing zeros dropped (Intl's maximumFractionDigits).
fn format_fixed(n: f64, decimals: usize) -> String {
    let neg = n < 0.0;
    let s = format!("{:.*}", decimals, n.abs());
    let (int, frac) = match s.split_once('.') {
        Some((i, f)) => (i.to_string(), f.trim_end_matches('0').to_string()),
        None => (s, String::new()),
    };
    let mut out = String::new();
    if neg && (int != "0" || !frac.is_empty()) {
        out.push('-');
    }
    out.push_str(&group(int.parse::<u64>().unwrap_or(0)));
    if !frac.is_empty() {
        out.push_str(&separators().decimal);
        out.push_str(&frac);
    }
    out
}

pub fn format_number(n: f64) -> String {
    format_fixed(n, 0)
}

pub fn format_count(n: usize) -> String {
    group(n as u64)
}

pub fn format_bytes(bytes: f64) -> String {
    if !(bytes > 0.0) || !bytes.is_finite() {
        return "0 B".into();
    }
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = bytes;
    let mut i = 0;
    while v >= 1024.0 && i < UNITS.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    format!("{} {}", format_fixed(v, if i == 0 || v >= 100.0 { 0 } else { 1 }), UNITS[i])
}

pub fn format_bps(bps: f64) -> String {
    if !(bps >= 1.0) || !bps.is_finite() {
        return "0 bps".into();
    }
    const UNITS: [&str; 4] = ["bps", "kbps", "Mbps", "Gbps"];
    let mut v = bps;
    let mut i = 0;
    while v >= 1000.0 && i < UNITS.len() - 1 {
        v /= 1000.0;
        i += 1;
    }
    format!("{} {}", format_fixed(v, if i == 0 || v >= 100.0 { 0 } else { 1 }), UNITS[i])
}

/// Short duration: "3d 4h 12m", "4h 12m", "12m 5s", "5s".
pub fn format_duration(sec: Option<f64>) -> String {
    let Some(sec) = sec.filter(|s| s.is_finite()) else { return String::new() };
    let s = sec.max(0.0).floor() as u64;
    let (d, h, m, r) = (s / 86400, (s % 86400) / 3600, (s % 3600) / 60, s % 60);
    if d > 0 {
        format!("{d}d {h}h {m}m")
    } else if h > 0 {
        format!("{h}h {m}m")
    } else if m > 0 {
        format!("{m}m {r}s")
    } else {
        format!("{r}s")
    }
}

pub fn local(t: Millis) -> chrono::DateTime<Local> {
    Local.timestamp_millis_opt(t).single().unwrap_or_else(Local::now)
}

/// 24-hour HH:MM:SS, like log views in network equipment.
pub fn format_time(t: Millis) -> String {
    local(t).format("%H:%M:%S").to_string()
}

/// YYYY-MM-DD HH:MM:SS
pub fn format_date_time(t: Millis) -> String {
    local(t).format("%Y-%m-%d %H:%M:%S").to_string()
}

pub fn is_today(t: Millis) -> bool {
    local(t).date_naive() == Local::now().date_naive()
}

/// HH:MM:SS today, otherwise MM-DD HH:MM:SS.
pub fn format_log_time(t: Millis) -> String {
    if is_today(t) { format_time(t) } else { format_date_time(t)[5..].to_string() }
}

pub fn format_sensor(value: &SensorValue, unit: &str) -> String {
    match value {
        SensorValue::Text(s) => s.clone(),
        SensorValue::Num(v) => {
            let s = if unit == "RPM" { format_fixed(*v, 0) } else { format_fixed(*v, 1) };
            if unit.is_empty() { s } else { format!("{s} {unit}") }
        }
    }
}

/// Sorts IPv4 addresses numerically so 10.0.0.9 comes before 10.0.0.10.
pub fn ip_sort_key(ip: &str) -> String {
    let parts: Vec<&str> = ip.split('.').collect();
    if parts.len() != 4 {
        return ip.to_string();
    }
    parts.iter().map(|p| format!("{p:0>3}")).collect::<Vec<_>>().join(".")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations() {
        assert_eq!(format_duration(Some(5.0)), "5s");
        assert_eq!(format_duration(Some(725.0)), "12m 5s");
        assert_eq!(format_duration(Some(3.0 * 86400.0 + 4.0 * 3600.0 + 720.0)), "3d 4h 12m");
    }

    #[test]
    fn sizes() {
        assert_eq!(format_bytes(0.0), "0 B");
        assert_eq!(format_bytes(512.0), "512 B");
        assert!(format_bytes(1536.0).starts_with("1") && format_bytes(1536.0).ends_with("5 KB"));
        assert_eq!(format_bps(0.5), "0 bps");
        assert_eq!(format_bps(250_000_000.0), "250 Mbps");
    }
}
