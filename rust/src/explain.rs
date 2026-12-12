// Plain-language descriptions of log records and of the router's own log, for people who don't
// read RouterOS log lines.

use std::collections::HashMap;
use std::sync::LazyLock;

use regex::{Captures, Regex};

use crate::devices::is_private_ip;
use crate::format::{format_bytes, format_duration};
use crate::services::service_name;
use crate::types::{LeaseRow, LogAction, LogEntry, LogType, NatKind, SessionEndReason};

fn is_router(name: Option<&str>) -> bool {
    name.is_some_and(|n| n == "Router" || n.ends_with("(router)"))
}

/// "Office-PC (192.168.88.23)", "142.250.74.46 on the internet", "the router"
fn endpoint(ip: &str, name: Option<&str>) -> String {
    if is_router(name) {
        return "the router".into();
    }
    if let Some(n) = name {
        return format!("{n} ({ip})");
    }
    if is_private_ip(ip) { format!("{ip} on your network") } else { format!("{ip} on the internet") }
}

/// "HTTPS (TCP port 443)", "TCP port 8443", or nothing for ICMP.
fn service_text(e: &LogEntry) -> Option<String> {
    let port = e.dst_port?;
    let p = format!("{} port {port}", e.protocol.to_uppercase());
    Some(match service_name(&e.protocol, Some(port)) {
        Some(name) => format!("{name} ({p})"),
        None => p,
    })
}

fn is_ping(e: &LogEntry) -> bool {
    e.protocol == "icmp" && e.icmp.as_deref().is_none_or(|i| i.starts_with("type 8"))
}

static PORT_SUFFIX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r":[0-9]+$").unwrap());

fn without_port(address: &str) -> String {
    PORT_SUFFIX.replace(address, "").to_string()
}

fn verb(a: LogAction) -> &'static str {
    match a {
        LogAction::Drop => "blocked",
        LogAction::Reject => "refused",
        LogAction::Accept => "allowed",
        LogAction::Log => "logged",
        LogAction::Nat => "translated",
    }
}

fn has(s: &Option<String>, needle: &str) -> bool {
    s.as_deref().is_some_and(|x| x.contains(needle))
}

/// What a firewall record means, in a few sentences.
fn explain_firewall(e: &LogEntry) -> String {
    if e.src.is_empty() {
        return "MikroViewer couldn’t read the addresses in this firewall line – the router’s log line is shown below.".into();
    }
    let packet = if is_ping(e) {
        "a ping".to_string()
    } else if has(&e.conn_state, "invalid") {
        "a packet that doesn’t belong to any open connection".to_string()
    } else if has(&e.conn_state, "new") || e.tcp_flags.as_deref() == Some("SYN") {
        "a new connection".to_string()
    } else if e.protocol == "icmp" {
        format!("an ICMP message{}", e.icmp.as_ref().map(|i| format!(" ({i})")).unwrap_or_default())
    } else {
        "a packet".to_string()
    };
    let input = e.chain.as_deref() == Some("input");
    let dst = if input { "the router".to_string() } else { endpoint(&e.dst, e.dst_name.as_deref()) };
    let target = match service_text(e) {
        Some(s) => format!("{s} {} {dst}", if input { "on" } else { "at" }),
        None => dst,
    };
    let mut out = vec![format!("The router {} {packet} from {} to {target}.", verb(e.action), endpoint(&e.src, e.src_name.as_deref()))];
    match &e.nat {
        Some(n) if n.kind == NatKind::Dstnat => out.push(format!("It came in through a port forward to {}.", n.address)),
        Some(n) => out.push(format!("The internet saw the router’s address, {} (NAT).", without_port(&n.address))),
        None => {}
    }
    if has(&e.conn_state, "invalid") {
        out.push("Usually a leftover from a connection that was already closed.".into());
    }
    if e.action == LogAction::Reject {
        out.push("The sender was told it was refused.".into());
    }
    if e.action.blocked() && !is_private_ip(&e.src) {
        out.push("Scans like this from the internet are common and harmless when blocked.".into());
    }
    out.join(" ")
}

/// How the session ended, continuing "It lasted 2m".
fn ending(e: &LogEntry) -> String {
    match e.end_reason {
        Some(SessionEndReason::Fin) => "was closed normally".into(),
        Some(SessionEndReason::Reset) => "was cut off with a reset (TCP RST)".into(),
        Some(SessionEndReason::AgedOut) => {
            if e.protocol == "tcp" {
                "timed out without being closed".into()
            } else {
                format!("timed out, as {} connections do", e.protocol.to_uppercase())
            }
        }
        Some(SessionEndReason::Lost) => "ended while MikroViewer was disconnected".into(),
        None => String::new(),
    }
}

/// What a session record means, in a few sentences.
fn explain_session(e: &LogEntry) -> String {
    let src = if is_router(e.src_name.as_deref()) { "The router".to_string() } else { endpoint(&e.src, e.src_name.as_deref()) };
    let mut out = Vec::new();
    let name = service_name(&e.protocol, e.dst_port);
    if let Some(n) = e.nat.as_ref().filter(|n| n.kind == NatKind::Dstnat) {
        out.push(format!("{src} connected through a port forward to {}{}.", n.address, name.map(|s| format!(" ({s})")).unwrap_or_default()));
    } else if name == Some("DNS") {
        let server =
            if is_router(e.dst_name.as_deref()) { "the router’s DNS server".to_string() } else { format!("the DNS server {}", endpoint(&e.dst, e.dst_name.as_deref())) };
        out.push(format!("{src} looked up a domain name with {server}."));
    } else if is_ping(e) {
        out.push(format!("{src} pinged {}.", endpoint(&e.dst, e.dst_name.as_deref())));
    } else {
        out.push(format!("{src} connected to {}{}.", endpoint(&e.dst, e.dst_name.as_deref()), service_text(e).map(|s| format!(" using {s}")).unwrap_or_default()));
    }
    let end = ending(e);
    match e.duration_sec {
        Some(d) if !(e.approx && d < 1.0) => {
            let bytes = if e.tx_bytes.is_some() || e.rx_bytes.is_some() {
                format!(" ({} sent, {} received)", format_bytes(e.tx_bytes.unwrap_or(0.0)), format_bytes(e.rx_bytes.unwrap_or(0.0)))
            } else {
                String::new()
            };
            let and = if end.is_empty() { String::new() } else { format!(" and {end}") };
            out.push(format!("It lasted {}{}{bytes}{and}.", if e.approx { "at least " } else { "" }, format_duration(Some(d))));
        }
        _ if !end.is_empty() => out.push(format!("It {end}.")),
        _ => {}
    }
    if e.start_before {
        out.push("It was already open when MikroViewer started watching.".into());
    }
    if let Some(n) = e.nat.as_ref().filter(|n| n.kind == NatKind::Srcnat) {
        out.push(format!("The internet saw the router’s address, {} (NAT).", without_port(&n.address)));
    }
    out.join(" ")
}

/// A log record from Logs, explained for someone who doesn't know firewall terms.
pub fn explain_record(e: &LogEntry) -> String {
    if e.kind == LogType::Session { explain_session(e) } else { explain_firewall(e) }
}

// ---------- The router's own log (System Log) ----------

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum LogLevel {
    Error,
    Warning,
    Info,
    Debug,
}

impl LogLevel {
    pub fn label(self) -> &'static str {
        match self {
            LogLevel::Error => "Error",
            LogLevel::Warning => "Warning",
            LogLevel::Info => "Info",
            LogLevel::Debug => "Debug",
        }
    }
}

#[derive(Clone, Debug)]
pub struct ReadableLogEntry {
    pub level: LogLevel,
    pub category: String,
    pub text: String,
}

const LEVEL_TOPICS: [&str; 7] = ["critical", "error", "warning", "info", "debug", "packet", "raw"];

fn category_of(topic: &str) -> Option<&'static str> {
    Some(match topic {
        "account" => "Login",
        "system" => "System",
        "dhcp" => "DHCP",
        "interface" => "Interface",
        "wireless" | "wifi" | "wifiwave2" | "caps" => "Wi-Fi",
        "firewall" => "Firewall",
        "dns" => "DNS",
        "ntp" => "Time",
        "script" => "Script",
        "ppp" | "pppoe" => "PPP",
        "l2tp" | "sstp" | "ovpn" | "pptp" | "ipsec" | "wireguard" => "VPN",
        "certificate" => "Certificate",
        "health" => "Health",
        "route" | "ospf" | "bgp" => "Routing",
        "bridge" | "stp" => "Bridge",
        "lte" => "LTE",
        "ups" => "UPS",
        "e-mail" => "E-mail",
        "hotspot" => "Hotspot",
        "web-proxy" => "Proxy",
        "container" => "Container",
        "backup" => "Backup",
        _ => return None,
    })
}

fn method(via: &str) -> String {
    match via.to_lowercase().as_str() {
        "winbox" => "Winbox",
        "ssh" => "SSH",
        "telnet" => "Telnet",
        "web" | "www" | "www-ssl" => "WebFig",
        "api" | "api-ssl" => "the API",
        "ftp" => "FTP",
        "local" => "the console",
        "mac-telnet" => "MAC-Telnet",
        "mac-winbox" => "Winbox (MAC)",
        _ => return via.to_string(),
    }
    .to_string()
}

fn log_level(topics: &[String]) -> LogLevel {
    let has = |t: &str| topics.iter().any(|x| x == t);
    if has("critical") || has("error") {
        LogLevel::Error
    } else if has("warning") {
        LogLevel::Warning
    } else if has("debug") {
        LogLevel::Debug
    } else {
        LogLevel::Info
    }
}

fn cap(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

fn log_category(topics: &[String]) -> String {
    if topics.iter().any(|t| t == "account") {
        return "Login".into();
    }
    match topics.iter().find(|x| !LEVEL_TOPICS.contains(&x.as_str())) {
        None => "System".into(),
        Some(t) => category_of(t).map(str::to_string).unwrap_or_else(|| cap(t)),
    }
}

/// Names for the devices in the router's log, from the DHCP leases.
pub struct Names {
    by_mac: HashMap<String, String>,
    by_ip: HashMap<String, String>,
}

impl Names {
    fn from(leases: &[LeaseRow]) -> Self {
        let name = |l: &LeaseRow| l.comment.clone().or_else(|| l.host_name.clone());
        Names {
            by_mac: leases.iter().filter_map(|l| name(l).map(|n| (l.mac.to_uppercase(), n))).collect(),
            by_ip: leases.iter().filter_map(|l| name(l).map(|n| (l.address.clone(), n))).collect(),
        }
    }
    fn device(&self, mac: &str, host_name: Option<&str>) -> String {
        self.by_mac.get(&mac.to_uppercase()).cloned().or_else(|| host_name.map(str::to_string)).unwrap_or_else(|| mac.to_uppercase())
    }
    fn host(&self, ip: &str) -> String {
        match self.by_ip.get(ip) {
            Some(n) => format!("{n} ({ip})"),
            None => ip.to_string(),
        }
    }
}

static WHO_AT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)([^\s:()/]+)@([0-9a-f.:]+?)(?:/|$|\s)").unwrap());
static WHO_VIA: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\((winbox|ssh|telnet|web|www|www-ssl|api|api-ssl|ftp|local)\)").unwrap());
static WHO_VIA2: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^(winbox|ssh|telnet|api|ftp)(?-u:\b)").unwrap());

/// "admin via Winbox from Office-PC (192.168.88.23)" from e.g. "winbox-3.41/tcp-msg(winbox):admin@192.168.88.23/action:52".
fn changed_by(who: &str, n: &Names) -> String {
    let at = WHO_AT.captures(who);
    let via = WHO_VIA.captures(who).or_else(|| WHO_VIA2.captures(who)).map(|c| c[1].to_string());
    let user = match &at {
        Some(a) => a[1].to_string(),
        None => who.split(|c: char| c.is_whitespace() || c == '(' || c == '/').next().unwrap_or("").to_string(),
    };
    let mut parts = vec![user];
    if let Some(v) = via {
        parts.push(format!("via {}", method(&v)));
    }
    if let Some(a) = &at {
        parts.push(format!("from {}", n.host(&a[2])));
    }
    parts.retain(|p| !p.is_empty());
    parts.join(" ")
}

static SPEED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^([0-9.]+)([KMG])$").unwrap());

/// "1G" → "1 Gbps"
fn speed(s: &str) -> String {
    SPEED.replace(s, |c: &Captures| format!("{} {}bps", &c[1], c[2].to_uppercase())).to_string()
}

const IP: &str = r"((?:\d{1,3}\.){3}\d{1,3})";
const MAC: &str = r"([0-9a-fA-F]{2}(?::[0-9a-fA-F]{2}){5})";

type Say = fn(&Captures, &Names) -> String;

/// Known RouterOS log messages and how to say them. The optional third entry overrides the category.
static RULES: LazyLock<Vec<(Regex, Say, Option<&'static str>)>> = LazyLock::new(|| {
    let opt = |c: &Captures, i: usize| c.get(i).map(|m| m.as_str().to_string());
    let _ = opt;
    vec![
        (
            Regex::new(&format!(r"(?i)^(\S+) assigned {IP} (?:for|to) {MAC}(?: (.+))?$")).unwrap(),
            (|m: &Captures, n: &Names| format!("{} got the address {} (DHCP server {})", n.device(&m[3], m.get(4).map(|x| x.as_str())), &m[2], &m[1])) as Say,
            None,
        ),
        (
            Regex::new(&format!(r"(?i)^(\S+) deassigned {IP} (?:for|from) {MAC}(?: (.+))?$")).unwrap(),
            |m, n| format!("{} no longer has the address {} (DHCP server {})", n.device(&m[3], m.get(4).map(|x| x.as_str())), &m[2], &m[1]),
            None,
        ),
        (Regex::new(&format!(r"^dhcp-client on (\S+) got IP address {IP}")).unwrap(), |m, _| format!("{} got the address {} by DHCP", &m[1], &m[2]), None),
        (Regex::new(&format!(r"^dhcp-client on (\S+) lost IP address {IP}")).unwrap(), |m, _| format!("{} lost the address {}", &m[1], &m[2]), None),
        (
            Regex::new(&format!(r"^user (\S+) logged (in|out)(?: from {IP})? via (\S+)$")).unwrap(),
            |m, n| format!("{} logged {} via {}{}", &m[1], &m[2], method(&m[4]), m.get(3).map(|ip| format!(" from {}", n.host(ip.as_str()))).unwrap_or_default()),
            Some("Login"),
        ),
        (
            Regex::new(&format!(r"^login failure for user (\S+)(?: from {IP})? via (\S+)$")).unwrap(),
            |m, n| format!("Failed login as {} via {}{}", &m[1], method(&m[3]), m.get(2).map(|ip| format!(" from {}", n.host(ip.as_str()))).unwrap_or_default()),
            Some("Login"),
        ),
        (
            Regex::new(r"^(.+?) (added|changed|removed|moved) by (.+?)(?: \(/.*\))?$").unwrap(),
            |m, n| format!("{} {} by {}", cap(&m[1]), &m[2], changed_by(&m[3], n)),
            Some("Settings"),
        ),
        (
            Regex::new(r"(?i)^(\S+) link up(?: \(speed ([0-9.]+[KMG]), (full|half) duplex\))?").unwrap(),
            |m, _| match m.get(2) {
                Some(s) => format!("{} is connected ({}, {} duplex)", &m[1], speed(s.as_str()), &m[3]),
                None => format!("{} is connected", &m[1]),
            },
            None,
        ),
        (Regex::new(r"^(\S+) link down").unwrap(), |m, _| format!("{} is disconnected", &m[1]), None),
        (
            Regex::new(&format!(r"(?i)^{MAC}@(\S+?):? (connected|disconnected|roamed)[,:]?\s*(.*)$")).unwrap(),
            |m, n| {
                static SIGNAL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"signal strength (-?[0-9]+)").unwrap());
                static SIGNAL_PART: LazyLock<Regex> = LazyLock::new(|| Regex::new(r",?\s*signal strength -?[0-9]+").unwrap());
                let rest = &m[4];
                let signal = SIGNAL.captures(rest).map(|c| c[1].to_string());
                let reason = SIGNAL_PART.replace(rest, "").trim().to_string();
                let state = m[3].to_lowercase();
                let mut extra: Vec<String> = Vec::new();
                if state == "disconnected" && !reason.is_empty() {
                    extra.push(reason);
                }
                if let Some(s) = signal {
                    extra.push(format!("signal {s} dBm"));
                }
                let verb = match state.as_str() {
                    "connected" => "joined",
                    "disconnected" => "left",
                    _ => "roamed to",
                };
                let extra = if extra.is_empty() { String::new() } else { format!(" ({})", extra.join(", ")) };
                format!("{} {verb} {}{extra}", n.device(&m[1], None), &m[2])
            },
            None,
        ),
        (Regex::new(r"^router rebooted$").unwrap(), |_, _| "The router restarted".into(), None),
        (
            Regex::new(r"^router was rebooted without proper shutdown").unwrap(),
            |_, _| "The router restarted without shutting down properly (power cut or crash)".into(),
            None,
        ),
        (Regex::new(r"^(\S+): (connected|disconnected)$").unwrap(), |m, _| format!("{} {}", &m[1], &m[2]), None),
    ]
});

/// "Blocked SSH (TCP port 22) from 198.51.100.12 to the router – defconf: drop all not coming from LAN"
fn firewall_line(f: &LogEntry) -> String {
    let what = if is_ping(f) { "ping".to_string() } else { service_text(f).unwrap_or_else(|| f.protocol.to_uppercase()) };
    let end = |ip: &str, name: Option<&str>| if is_router(name) { "the router".to_string() } else { name.unwrap_or(ip).to_string() };
    let dst = if f.chain.as_deref() == Some("input") { "the router".to_string() } else { end(&f.dst, f.dst_name.as_deref()) };
    let rule = f.rule.as_ref().map(|r| format!(" – {r}")).unwrap_or_default();
    format!("{} {what} from {} to {dst}{rule}", cap(verb(f.action)), end(&f.src, f.src_name.as_deref()))
}

/// Reads entries of the router's log; device names come from the router's DHCP leases.
pub struct RouterLogReader {
    names: Names,
}

impl RouterLogReader {
    pub fn new(leases: &[LeaseRow]) -> Self {
        RouterLogReader { names: Names::from(leases) }
    }

    pub fn read(&self, topics: &[String], message: &str, firewall: Option<&LogEntry>) -> ReadableLogEntry {
        let level = log_level(topics);
        if let Some(f) = firewall {
            return ReadableLogEntry { level, category: "Firewall".into(), text: firewall_line(f) };
        }
        for (re, say, category) in RULES.iter() {
            if let Some(m) = re.captures(message) {
                return ReadableLogEntry {
                    level,
                    category: category.map(str::to_string).unwrap_or_else(|| log_category(topics)),
                    text: say(&m, &self.names),
                };
            }
        }
        ReadableLogEntry { level, category: log_category(topics), text: message.to_string() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::NatInfo;

    #[test]
    fn firewall_text() {
        let e = LogEntry {
            kind: LogType::Firewall,
            action: LogAction::Drop,
            protocol: "tcp".into(),
            src: "198.51.100.12".into(),
            dst: "203.0.113.17".into(),
            dst_port: Some(22),
            chain: Some("input".into()),
            conn_state: Some("new".into()),
            ..Default::default()
        };
        assert_eq!(
            explain_record(&e),
            "The router blocked a new connection from 198.51.100.12 on the internet to SSH (TCP port 22) on the router. Scans like this from the internet are common and harmless when blocked."
        );
    }

    #[test]
    fn session_text() {
        let e = LogEntry {
            kind: LogType::Session,
            protocol: "tcp".into(),
            src: "192.168.88.23".into(),
            src_name: Some("Office-PC".into()),
            dst: "142.250.74.46".into(),
            dst_name: Some("www.youtube.com".into()),
            dst_port: Some(443),
            duration_sec: Some(114.0),
            tx_bytes: Some(10.0 * 1024.0),
            rx_bytes: Some(324.0 * 1024.0),
            end_reason: Some(SessionEndReason::Fin),
            nat: Some(NatInfo { kind: NatKind::Srcnat, address: "203.0.113.17:40001".into() }),
            ..Default::default()
        };
        assert_eq!(
            explain_record(&e),
            "Office-PC (192.168.88.23) connected to www.youtube.com (142.250.74.46) using HTTPS (TCP port 443). It lasted 1m 54s (10 KB sent, 324 KB received) and was closed normally. The internet saw the router’s address, 203.0.113.17 (NAT)."
        );
    }

    #[test]
    fn system_log_lines() {
        let leases = vec![LeaseRow { mac: "3C:7C:3F:1A:22:01".into(), address: "192.168.88.23".into(), host_name: Some("Office-PC".into()), ..Default::default() }];
        let r = RouterLogReader::new(&leases);
        let t = |topics: &[&str], msg: &str| {
            let topics: Vec<String> = topics.iter().map(|s| s.to_string()).collect();
            r.read(&topics, msg, None)
        };
        let a = t(&["dhcp", "info"], "defconf assigned 192.168.88.23 for 3C:7C:3F:1A:22:01 Office-PC");
        assert_eq!(a.text, "Office-PC got the address 192.168.88.23 (DHCP server defconf)");
        assert_eq!(a.category, "DHCP");
        let l = t(&["system", "info", "account"], "user admin logged in from 192.168.88.23 via winbox");
        assert_eq!((l.text.as_str(), l.category.as_str()), ("admin logged in via Winbox from Office-PC (192.168.88.23)", "Login"));
        let s = t(&["system", "info"], "filter rule changed by winbox-3.41/tcp-msg(winbox):admin@192.168.88.23/action:118 (/ip firewall filter set *5 log=yes)");
        assert_eq!(s.text, "Filter rule changed by admin via Winbox from Office-PC (192.168.88.23)");
        assert_eq!(t(&["interface", "info"], "ether1 link up (speed 1G, full duplex)").text, "ether1 is connected (1 Gbps, full duplex)");
        assert_eq!(t(&["critical"], "router rebooted").level, LogLevel::Error);
        let w = t(&["wireless", "info"], "3C:7C:3F:1A:22:01@wlan1: disconnected, extensive data loss, signal strength -71");
        assert_eq!(w.text, "Office-PC left wlan1 (extensive data loss, signal -71 dBm)");
        assert_eq!(w.category, "Wi-Fi");
    }
}
