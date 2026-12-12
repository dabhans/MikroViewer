// Converts RouterOS text values into numbers and structures.

use std::sync::LazyLock;

use regex::Regex;

use super::client::ApiRecord;
use crate::types::{HealthSensor, SensorValue};

/// Like JavaScript's Number(): the whole string must be a number.
pub fn parse_number(v: &str) -> Option<f64> {
    let s = v.trim();
    if s.is_empty() {
        return Some(0.0);
    }
    s.parse::<f64>().ok().filter(|n| n.is_finite())
}

pub fn num(v: Option<&String>, fallback: f64) -> f64 {
    match v {
        None => fallback,
        Some(s) if s.is_empty() => fallback,
        Some(s) => s.trim().parse::<f64>().ok().filter(|n| n.is_finite()).unwrap_or(fallback),
    }
}

pub fn get<'a>(r: &'a ApiRecord, key: &str) -> Option<&'a String> {
    r.get(key)
}

/// The value, or None when it is missing or empty (JavaScript's `r.x || undefined`).
pub fn opt(r: &ApiRecord, key: &str) -> Option<String> {
    r.get(key).filter(|s| !s.is_empty()).cloned()
}

pub fn bool_of(v: Option<&String>) -> bool {
    matches!(v.map(String::as_str), Some("true") | Some("yes"))
}

static CLOCK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"([0-9]+):([0-9]{1,2}):([0-9]{1,2})(?:\.[0-9]+)?$").unwrap());
static UNITS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"([0-9]+(?:\.[0-9]+)?)(ms|us|ns|w|d|h|m|s)").unwrap());

/// "1w2d3h4m5s", "3m10s250ms", "1d02:03:04" and "00:00:10" → seconds.
pub fn parse_duration(s: Option<&String>) -> f64 {
    let Some(s) = s else { return 0.0 };
    let mut rest = s.trim();
    let mut total = 0.0;
    if let Some(c) = CLOCK.captures(rest) {
        let n = |i: usize| c[i].parse::<f64>().unwrap_or(0.0);
        total += n(1) * 3600.0 + n(2) * 60.0 + n(3);
        rest = &rest[..c.get(0).unwrap().start()];
    }
    for m in UNITS.captures_iter(rest) {
        let v: f64 = m[1].parse().unwrap_or(0.0);
        let unit = match &m[2] {
            "w" => 604800.0,
            "d" => 86400.0,
            "h" => 3600.0,
            "m" => 60.0,
            "s" => 1.0,
            "ms" => 0.001,
            "us" => 1e-6,
            _ => 1e-9,
        };
        total += v * unit;
    }
    total
}

/// "192.168.88.10:51234" → (ip, port). IPv4 without a port (e.g. ICMP) is returned without port.
pub fn split_host_port(s: Option<&String>) -> (String, Option<u32>) {
    let Some(s) = s else { return (String::new(), None) };
    if let Some(i) = s.rfind(':') {
        if i > 0 && s.find(':') == Some(i) {
            return match s[i + 1..].parse::<u32>() {
                Ok(port) => (s[..i].to_string(), Some(port)),
                Err(_) => (s.clone(), None),
            };
        }
    }
    (s.clone(), None)
}

/// Strips the prefix length from an address such as "192.168.88.1/24".
pub fn strip_prefix(addr: Option<&String>) -> String {
    match addr {
        None => String::new(),
        Some(a) => a.split('/').next().unwrap_or("").to_string(),
    }
}

fn sensor_label(name: &str) -> String {
    let fixed = match name {
        "cpu-temperature" => "CPU temperature",
        "temperature" => "Temperature",
        "board-temperature1" => "Board temperature",
        "board-temperature2" => "Board temperature 2",
        "switch-temperature" => "Switch temperature",
        "sfp-temperature" => "SFP temperature",
        "phy-temperature" => "PHY temperature",
        "voltage" => "Voltage",
        "current" => "Current",
        "power-consumption" => "Power consumption",
        "psu1-voltage" => "PSU 1 voltage",
        "psu2-voltage" => "PSU 2 voltage",
        "psu1-current" => "PSU 1 current",
        "psu2-current" => "PSU 2 current",
        "psu1-state" => "PSU 1",
        "psu2-state" => "PSU 2",
        "fan-state" => "Fan",
        _ => "",
    };
    if !fixed.is_empty() {
        return fixed.to_string();
    }
    if let Some(n) = name.strip_prefix("fan").and_then(|r| r.strip_suffix("-speed")) {
        if !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()) {
            return format!("Fan {n}");
        }
    }
    let s = name.replace('-', " ");
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => s,
    }
}

fn unit_for(name: &str, kind: Option<&String>) -> String {
    if let Some(t) = kind.filter(|t| !t.is_empty()) {
        return if t == "C" { "°C".into() } else { t.clone() };
    }
    let u = if name.contains("temperature") {
        "°C"
    } else if name.contains("voltage") {
        "V"
    } else if name.contains("current") {
        "A"
    } else if name.contains("power") {
        "W"
    } else if name.contains("speed") {
        "RPM"
    } else {
        ""
    };
    u.to_string()
}

const IGNORED_V6_KEYS: [&str; 7] = [".id", "state-after-reboot", "use-fan", "active-fan", "fan-mode", "fan-switch", "fan-on-threshold"];

fn sensor_value(v: &str) -> SensorValue {
    match parse_number(v) {
        Some(n) => SensorValue::Num(n),
        None => SensorValue::Text(v.to_string()),
    }
}

/// RouterOS 7 returns one record per sensor (name/value/type).
/// RouterOS 6 returns a single record with every sensor as an attribute.
pub fn parse_health(records: &[ApiRecord]) -> Vec<HealthSensor> {
    let mut out = Vec::new();
    if let Some(first) = records.first() {
        if first.contains_key("name") && first.contains_key("value") {
            for r in records {
                let name = r.get("name").cloned().unwrap_or_default();
                out.push(HealthSensor {
                    label: sensor_label(&name),
                    value: sensor_value(r.get("value").map(String::as_str).unwrap_or("")),
                    unit: unit_for(&name, r.get("type")),
                    name,
                });
            }
            return out;
        }
    }
    for r in records {
        let mut keys: Vec<&String> = r.keys().collect();
        keys.sort();
        for key in keys {
            if IGNORED_V6_KEYS.contains(&key.as_str()) {
                continue;
            }
            out.push(HealthSensor { name: key.clone(), label: sensor_label(key), value: sensor_value(&r[key]), unit: unit_for(key, None) });
        }
    }
    out
}

/// Picks the most relevant temperature for the dashboard.
pub fn primary_temperature(sensors: &[HealthSensor]) -> Option<f64> {
    let temps: Vec<(&str, f64)> = sensors
        .iter()
        .filter_map(|s| match s.value {
            SensorValue::Num(v) if s.name.contains("temperature") => Some((s.name.as_str(), v)),
            _ => None,
        })
        .collect();
    temps
        .iter()
        .find(|t| t.0 == "cpu-temperature")
        .or_else(|| temps.iter().find(|t| t.0 == "temperature"))
        .or(temps.first())
        .map(|t| t.1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations() {
        let d = |s: &str| parse_duration(Some(&s.to_string()));
        assert_eq!(d("1w2d3h4m5s"), 604800.0 + 2.0 * 86400.0 + 3.0 * 3600.0 + 245.0);
        assert!((d("3m10s250ms") - 190.25).abs() < 1e-9);
        assert_eq!(d("1d02:03:04"), 86400.0 + 7384.0);
        assert_eq!(d("00:00:10"), 10.0);
    }

    #[test]
    fn host_port() {
        assert_eq!(split_host_port(Some(&"192.168.88.10:51234".into())), ("192.168.88.10".into(), Some(51234)));
        assert_eq!(split_host_port(Some(&"1.2.3.4".into())), ("1.2.3.4".into(), None));
        assert_eq!(split_host_port(Some(&"fe80::1".into())), ("fe80::1".into(), None));
    }
}
