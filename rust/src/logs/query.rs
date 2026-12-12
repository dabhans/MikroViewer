// Query language for the log view, modelled on firewall log consoles:
//
//   src:192.168.88.23   dst:*.google.com   port:443   action:drop   type:firewall
//   src:192.168.88.0/24 AND NOT service:dns
//   (port:80 OR port:443) bytes:>10M
//
// Terms next to each other must all match (AND). OR, NOT, "-term" and parentheses work as usual.
// "field:a,b" matches either value. A term without a field searches every field.

use std::sync::{Arc, LazyLock};

use regex::Regex;

use crate::services::service_name;
use crate::types::{LogAction, LogEntry, LogType, NatKind};

type P = Box<dyn Fn(&LogEntry) -> bool + Send + Sync>;
pub type Pred = Arc<dyn Fn(&LogEntry) -> bool + Send + Sync>;

pub struct Compiled {
    pub predicate: Pred,
    pub empty: bool,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Op {
    Eq,
    Gt,
    Ge,
    Lt,
    Le,
}

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Lp,
    Rp,
    And,
    Or,
    Not,
    Term(String),
}

fn tokenize(q: &str) -> Result<Vec<Token>, String> {
    let chars: Vec<char> = q.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        if ch.is_whitespace() {
            i += 1;
        } else if ch == '(' || ch == ')' {
            out.push(if ch == '(' { Token::Lp } else { Token::Rp });
            i += 1;
        } else {
            let mut text = String::new();
            let mut quoted = false;
            while i < chars.len() {
                let c = chars[i];
                if c == '"' {
                    quoted = !quoted;
                } else if !quoted && (c.is_whitespace() || c == '(' || c == ')') {
                    break;
                }
                text.push(c);
                i += 1;
            }
            if quoted {
                return Err("Missing closing quote".into());
            }
            let word = text.to_uppercase();
            out.push(if word == "AND" || text == "&&" {
                Token::And
            } else if word == "OR" || text == "||" {
                Token::Or
            } else if word == "NOT" {
                Token::Not
            } else {
                Token::Term(text)
            });
        }
    }
    Ok(out)
}

struct Parser {
    tokens: Vec<Token>,
    pos: usize,
}

impl Parser {
    fn parse(&mut self) -> Result<P, String> {
        let p = self.expr()?;
        if self.pos < self.tokens.len() {
            return Err(if self.tokens[self.pos] == Token::Rp { "Unmatched )".into() } else { "Unexpected text".into() });
        }
        Ok(p)
    }

    fn expr(&mut self) -> Result<P, String> {
        let mut left = self.and()?;
        while self.tokens.get(self.pos) == Some(&Token::Or) {
            self.pos += 1;
            let r = self.and()?;
            let l = left;
            left = Box::new(move |e| l(e) || r(e));
        }
        Ok(left)
    }

    fn and(&mut self) -> Result<P, String> {
        let mut left = self.unary()?;
        loop {
            match self.tokens.get(self.pos) {
                None | Some(Token::Or) | Some(Token::Rp) => return Ok(left),
                Some(Token::And) => self.pos += 1,
                _ => {}
            }
            let r = self.unary()?;
            let l = left;
            left = Box::new(move |e| l(e) && r(e));
        }
    }

    fn unary(&mut self) -> Result<P, String> {
        let Some(t) = self.tokens.get(self.pos).cloned() else { return Err("The query ends too early".into()) };
        self.pos += 1;
        match t {
            Token::Not => {
                let p = self.unary()?;
                Ok(Box::new(move |e| !p(e)))
            }
            Token::Lp => {
                let p = self.expr()?;
                if self.tokens.get(self.pos) != Some(&Token::Rp) {
                    return Err("Missing )".into());
                }
                self.pos += 1;
                Ok(p)
            }
            Token::Term(text) => compile_term(&text),
            Token::Rp => Err("Unexpected )".into()),
            Token::And => Err("Unexpected AND".into()),
            Token::Or => Err("Unexpected OR".into()),
        }
    }
}

// ---------- Value matchers ----------

fn unquote(v: &str) -> String {
    v.replace('"', "")
}

/// Splits "a,b" into values, keeping commas inside quotes.
fn split_list(v: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    for c in v.chars() {
        if c == '"' {
            quoted = !quoted;
        } else if c == ',' && !quoted {
            out.push(std::mem::take(&mut cur));
            continue;
        }
        cur.push(c);
    }
    out.push(cur);
    out.into_iter().map(|s| unquote(&s)).filter(|s| !s.is_empty()).collect()
}

fn wildcard(v: &str) -> Regex {
    let mut esc = String::from("(?i)^");
    for c in v.chars() {
        match c {
            '*' => esc.push_str(".*"),
            '?' => esc.push('.'),
            c => esc.push_str(&regex::escape(&c.to_string())),
        }
    }
    esc.push('$');
    Regex::new(&esc).unwrap_or_else(|_| Regex::new("^$").unwrap())
}

type TextTest = Arc<dyn Fn(Option<&str>) -> bool + Send + Sync>;

/// Substring match, or a wildcard pattern when the value contains * or ?.
fn text_test(value: &str, exact: bool) -> TextTest {
    if value.contains('*') || value.contains('?') {
        let re = wildcard(value);
        return Arc::new(move |s| s.is_some_and(|s| re.is_match(s)));
    }
    let v = value.to_lowercase();
    if exact {
        Arc::new(move |s| s.is_some_and(|s| s.to_lowercase() == v))
    } else {
        Arc::new(move |s| s.is_some_and(|s| contains_ci(s, &v)))
    }
}

/// Case-insensitive substring test; `needle` is lowercase. Avoids allocating for ASCII text.
fn contains_ci(hay: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    if hay.is_ascii() && needle.is_ascii() {
        let (h, n) = (hay.as_bytes(), needle.as_bytes());
        if n.len() > h.len() {
            return false;
        }
        return h.windows(n.len()).any(|w| w.iter().zip(n).all(|(a, b)| a.to_ascii_lowercase() == *b));
    }
    hay.to_lowercase().contains(needle)
}

static IPV4: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^([0-9]{1,3})\.([0-9]{1,3})\.([0-9]{1,3})\.([0-9]{1,3})$").unwrap());

fn ip_to_int(ip: &str) -> Option<u32> {
    let m = IPV4.captures(ip)?;
    let mut n: u32 = 0;
    for i in 1..=4 {
        let p: u32 = m[i].parse().ok()?;
        if p > 255 {
            return None;
        }
        n = (n << 8) | p;
    }
    Some(n)
}

type AddrTest = Arc<dyn Fn(&str, Option<&str>) -> bool + Send + Sync>;

static CIDR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^([0-9.]+)/([0-9]{1,2})$").unwrap());

/// IP fields: exact IP, CIDR subnet, wildcard, or part of the IP or host name.
fn addr_test(value: &str) -> Result<AddrTest, String> {
    if let Some(c) = CIDR.captures(value) {
        let base = ip_to_int(&c[1]);
        let bits: u32 = c[2].parse().unwrap_or(99);
        let Some(base) = base.filter(|_| bits <= 32) else { return Err(format!("Invalid subnet \"{value}\"")) };
        let mask = if bits == 0 { 0 } else { u32::MAX << (32 - bits) };
        return Ok(Arc::new(move |ip, _| ip_to_int(ip).is_some_and(|n| n & mask == base & mask)));
    }
    if IPV4.is_match(value) {
        let v = value.to_string();
        return Ok(Arc::new(move |ip, _| ip == v));
    }
    let t = text_test(value, false);
    Ok(Arc::new(move |ip, name| t(Some(ip)) || t(name)))
}

static AMOUNT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^([0-9]+(?:\.[0-9]+)?)\s*([a-z]*)$").unwrap());
static RANGE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^([0-9][^-]*)-([0-9].*)$").unwrap());

fn size_unit(u: &str) -> Option<f64> {
    Some(match u {
        "" | "b" => 1.0,
        "k" | "kb" => 1024.0,
        "m" | "mb" => 1024.0 * 1024.0,
        "g" | "gb" => 1024.0 * 1024.0 * 1024.0,
        _ => return None,
    })
}

fn time_unit(u: &str) -> Option<f64> {
    Some(match u {
        "" | "s" => 1.0,
        "m" | "min" => 60.0,
        "h" => 3600.0,
        "d" => 86400.0,
        _ => return None,
    })
}

fn plain_unit(u: &str) -> Option<f64> {
    if u.is_empty() { Some(1.0) } else { None }
}

fn parse_amount(v: &str, units: fn(&str) -> Option<f64>, field: &str) -> Result<f64, String> {
    let bad = || format!("\"{v}\" is not a valid value for {field}");
    let m = AMOUNT.captures(v.trim()).ok_or_else(bad)?;
    let mult = units(&m[2].to_lowercase()).ok_or_else(bad)?;
    Ok(m[1].parse::<f64>().map_err(|_| bad())? * mult)
}

type NumTest = Arc<dyn Fn(Option<f64>) -> bool + Send + Sync>;

fn num_test(op: Op, value: &str, field: &str, units: fn(&str) -> Option<f64>) -> Result<NumTest, String> {
    if op == Op::Eq {
        if let Some(r) = RANGE.captures(value) {
            let lo = parse_amount(&r[1], units, field)?;
            let hi = parse_amount(&r[2], units, field)?;
            return Ok(Arc::new(move |n| n.is_some_and(|n| n >= lo && n <= hi)));
        }
    }
    let x = parse_amount(value, units, field)?;
    Ok(match op {
        Op::Eq => Arc::new(move |n| n == Some(x)),
        Op::Gt => Arc::new(move |n| n.is_some_and(|n| n > x)),
        Op::Ge => Arc::new(move |n| n.is_some_and(|n| n >= x)),
        Op::Lt => Arc::new(move |n| n.is_some_and(|n| n < x)),
        Op::Le => Arc::new(move |n| n.is_some_and(|n| n <= x)),
    })
}

fn protocol_number(v: &str) -> Option<&'static str> {
    Some(match v {
        "1" => "icmp",
        "6" => "tcp",
        "17" => "udp",
        "47" => "gre",
        "50" => "ipsec-esp",
        "51" => "ipsec-ah",
        "58" => "icmpv6",
        _ => return None,
    })
}

fn action_values(v: &str) -> Result<Vec<LogAction>, String> {
    let v = v.to_lowercase();
    let a = match v.as_str() {
        "accept" | "allow" | "allowed" | "permit" | "accepted" => vec![LogAction::Accept],
        "drop" | "dropped" => vec![LogAction::Drop],
        "reject" | "rejected" => vec![LogAction::Reject],
        "nat" => vec![LogAction::Nat],
        "log" | "logged" => vec![LogAction::Log],
        // Some aliases map to several values.
        "block" | "blocked" | "deny" | "denied" => vec![LogAction::Drop, LogAction::Reject],
        _ => return Err(format!("Unknown action \"{v}\". Use accept, drop, reject, nat, log")),
    };
    Ok(a)
}

fn type_value(v: &str) -> Result<LogType, String> {
    match v.to_lowercase().as_str() {
        "session" | "sessions" | "connection" | "connections" | "conn" => Ok(LogType::Session),
        "firewall" | "fw" | "rule" => Ok(LogType::Firewall),
        _ => Err(format!("Unknown type \"{v}\". Use session, firewall")),
    }
}

// ---------- Fields ----------

pub struct FieldDef {
    pub names: &'static [&'static str],
    pub example: &'static str,
    pub description: &'static str,
    /// Numeric fields accept > >= < <= and ranges.
    pub numeric: bool,
}

pub const FIELDS: &[FieldDef] = &[
    FieldDef { names: &["src", "source"], example: "src:192.168.88.0/24", description: "Source IP, subnet or name", numeric: false },
    FieldDef { names: &["dst", "destination"], example: "dst:*.netflix.com", description: "Destination IP, subnet or name", numeric: false },
    FieldDef { names: &["ip", "host"], example: "ip:8.8.8.8", description: "Source or destination", numeric: false },
    FieldDef { names: &["port", "dport", "dstport"], example: "port:443", description: "Destination port (also 1-1024, >1024)", numeric: true },
    FieldDef { names: &["sport", "srcport"], example: "sport:5353", description: "Source port", numeric: true },
    FieldDef { names: &["proto", "protocol"], example: "proto:udp", description: "tcp, udp, icmp …", numeric: false },
    FieldDef { names: &["service", "svc"], example: "service:https", description: "Service name, or tcp/8443", numeric: false },
    FieldDef { names: &["action"], example: "action:drop", description: "accept, drop, reject, nat, log (block = drop or reject)", numeric: false },
    FieldDef { names: &["type"], example: "type:firewall", description: "session or firewall", numeric: false },
    FieldDef { names: &["rule", "prefix"], example: "rule:\"drop all\"", description: "Rule comment, log prefix or number", numeric: false },
    FieldDef { names: &["chain"], example: "chain:input", description: "Firewall chain", numeric: false },
    FieldDef { names: &["in", "inif"], example: "in:ether1", description: "Incoming interface", numeric: false },
    FieldDef { names: &["out", "outif"], example: "out:bridge", description: "Outgoing interface", numeric: false },
    FieldDef { names: &["iface", "interface"], example: "iface:wifi1", description: "Incoming or outgoing interface", numeric: false },
    FieldDef { names: &["mac"], example: "mac:3C:7C:*", description: "Source MAC address", numeric: false },
    FieldDef { names: &["nat"], example: "nat:dstnat", description: "srcnat, dstnat, yes, no or the NAT address", numeric: false },
    FieldDef { names: &["name"], example: "name:iphone", description: "Source or destination name", numeric: false },
    FieldDef { names: &["bytes"], example: "bytes:>10M", description: "Total bytes of a session (K, M, G)", numeric: true },
    FieldDef { names: &["duration"], example: "duration:>5m", description: "Session duration (s, m, h, d)", numeric: true },
    FieldDef { names: &["state"], example: "state:new", description: "Connection state of a firewall record", numeric: false },
    FieldDef { names: &["message", "msg"], example: "msg:\"len 60\"", description: "Raw firewall log message", numeric: false },
];

fn svc(e: &LogEntry) -> Option<&'static str> {
    service_name(&e.protocol, e.dst_port)
}

fn port_f(p: Option<u32>) -> Option<f64> {
    p.map(|p| p as f64)
}

fn nat_ip(addr: &str) -> &str {
    addr.split(':').next().unwrap_or("")
}

static SERVICE_PP: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^([a-z]+)/([0-9]+)$").unwrap());

/// The test for one value of a field.
fn field_test(field: &str, op: Op, v: &str) -> Result<P, String> {
    Ok(match field {
        "src" => {
            let t = addr_test(v)?;
            let mac = text_test(v, false);
            let has_colon = v.contains(':');
            Box::new(move |e| t(&e.src, e.src_name.as_deref()) || (has_colon && mac(e.src_mac.as_deref())))
        }
        "dst" => {
            let t = addr_test(v)?;
            Box::new(move |e| t(&e.dst, e.dst_name.as_deref()))
        }
        "ip" => {
            let t = addr_test(v)?;
            Box::new(move |e| t(&e.src, e.src_name.as_deref()) || t(&e.dst, e.dst_name.as_deref()))
        }
        "port" => {
            let t = num_test(op, v, "port", plain_unit)?;
            Box::new(move |e| t(port_f(e.dst_port)))
        }
        "sport" => {
            let t = num_test(op, v, "sport", plain_unit)?;
            Box::new(move |e| t(port_f(e.src_port)))
        }
        "proto" => {
            let p = protocol_number(v).map(str::to_string).unwrap_or_else(|| v.to_lowercase());
            Box::new(move |e| e.protocol == p)
        }
        "service" => {
            if let Some(pp) = SERVICE_PP.captures(v) {
                let proto = pp[1].to_lowercase();
                let port: u32 = pp[2].parse().unwrap_or(0);
                return Ok(Box::new(move |e| e.protocol == proto && e.dst_port == Some(port)));
            }
            if v.chars().all(|c| c.is_ascii_digit()) && !v.is_empty() {
                let port: u32 = v.parse().unwrap_or(0);
                return Ok(Box::new(move |e| e.dst_port == Some(port)));
            }
            let t = text_test(v, true);
            Box::new(move |e| t(svc(e)))
        }
        "action" => {
            let set = action_values(v)?;
            Box::new(move |e| set.contains(&e.action))
        }
        "type" => {
            let t = type_value(v)?;
            Box::new(move |e| e.kind == t)
        }
        "rule" => {
            let t = text_test(v, false);
            Box::new(move |e| t(e.rule.as_deref()) || t(e.prefix.as_deref()) || t(e.rule_number.as_deref()))
        }
        "chain" => {
            let t = text_test(v, true);
            Box::new(move |e| t(e.chain.as_deref()))
        }
        "in" => {
            let t = text_test(v, true);
            Box::new(move |e| t(e.in_interface.as_deref()))
        }
        "out" => {
            let t = text_test(v, true);
            Box::new(move |e| t(e.out_interface.as_deref()))
        }
        "iface" => {
            let t = text_test(v, true);
            Box::new(move |e| t(e.in_interface.as_deref()) || t(e.out_interface.as_deref()))
        }
        "mac" => {
            let t = text_test(v, false);
            Box::new(move |e| t(e.src_mac.as_deref()))
        }
        "nat" => {
            let lower = v.to_lowercase();
            match lower.as_str() {
                "srcnat" => Box::new(|e: &LogEntry| e.nat.as_ref().is_some_and(|n| n.kind == NatKind::Srcnat)),
                "dstnat" => Box::new(|e: &LogEntry| e.nat.as_ref().is_some_and(|n| n.kind == NatKind::Dstnat)),
                "yes" | "true" => Box::new(|e: &LogEntry| e.nat.is_some()),
                "no" | "false" => Box::new(|e: &LogEntry| e.nat.is_none()),
                _ => {
                    let t = addr_test(v)?;
                    let exact = v.to_string();
                    Box::new(move |e| e.nat.as_ref().is_some_and(|n| t(nat_ip(&n.address), None) || n.address == exact))
                }
            }
        }
        "name" => {
            let t = text_test(v, false);
            Box::new(move |e| t(e.src_name.as_deref()) || t(e.dst_name.as_deref()))
        }
        "bytes" => {
            let t = num_test(op, v, "bytes", size_unit)?;
            Box::new(move |e| {
                t(if e.tx_bytes.is_none() && e.rx_bytes.is_none() { None } else { Some(e.tx_bytes.unwrap_or(0.0) + e.rx_bytes.unwrap_or(0.0)) })
            })
        }
        "duration" => {
            let t = num_test(op, v, "duration", time_unit)?;
            Box::new(move |e| t(e.duration_sec))
        }
        "state" => {
            let t = text_test(v, false);
            Box::new(move |e| t(e.conn_state.as_deref()))
        }
        _ => {
            let t = text_test(v, false);
            Box::new(move |e| t(e.message.as_deref()))
        }
    })
}

fn field_by_name(name: &str) -> Option<&'static FieldDef> {
    FIELDS.iter().find(|f| f.names.contains(&name))
}

static IP_PORT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^([0-9.]+):([0-9]+)$").unwrap());
static SUBNET: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[0-9.]+/[0-9]+$").unwrap());

fn free_text(v: &str) -> Result<P, String> {
    if let Some(m) = IP_PORT.captures(v) {
        let ip = m[1].to_string();
        let port: u32 = m[2].parse().unwrap_or(0);
        return Ok(Box::new(move |e| (e.src == ip && e.src_port == Some(port)) || (e.dst == ip && e.dst_port == Some(port))));
    }
    if IPV4.is_match(v) || SUBNET.is_match(v) {
        let t = addr_test(v)?;
        return Ok(Box::new(move |e| t(&e.src, None) || t(&e.dst, None) || e.nat.as_ref().is_some_and(|n| t(nat_ip(&n.address), None))));
    }
    let t = text_test(v, false);
    let port: Option<u32> = if !v.is_empty() && v.chars().all(|c| c.is_ascii_digit()) { v.parse().ok() } else { None };
    Ok(Box::new(move |e| {
        (port.is_some() && (e.dst_port == port || e.src_port == port))
            || t(Some(&e.src))
            || t(Some(&e.dst))
            || t(e.src_name.as_deref())
            || t(e.dst_name.as_deref())
            || t(e.src_mac.as_deref())
            || t(svc(e))
            || t(Some(&e.protocol))
            || t(Some(e.action.as_str()))
            || t(e.rule.as_deref())
            || t(e.prefix.as_deref())
            || t(e.chain.as_deref())
            || t(e.in_interface.as_deref())
            || t(e.out_interface.as_deref())
            || t(e.nat.as_ref().map(|n| n.address.as_str()))
            || t(e.message.as_deref())
    }))
}

static ADDRESS_LIKE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^[0-9a-f]*(:[0-9a-f]*){2,}$").unwrap());
static FIELD_TERM: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?is)^([a-z][0-9A-Za-z_-]*)(!=|>=|<=|:|=|>|<)(.*)$").unwrap());
static INNER_OP: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)^(!=|>=|<=|>|<)(.*)$").unwrap());

fn compile_term(raw: &str) -> Result<P, String> {
    let mut text = raw.to_string();
    let mut negate = false;
    if text.chars().count() > 1 && (text.starts_with('-') || text.starts_with('!')) {
        negate = true;
        text = text[1..].to_string();
    }
    // An IPv6 address or MAC address is a value, not "field:value".
    let m = if ADDRESS_LIKE.is_match(&text) { None } else { FIELD_TERM.captures(&text) };
    let field = m.as_ref().and_then(|m| field_by_name(&m[1].to_lowercase()));
    let pred: P = match (&m, field) {
        (Some(m), Some(field)) => {
            let mut op = m[2].to_string();
            let mut value = m[3].to_string();
            // "port:>1024" is the same as "port>1024".
            if op == ":" || op == "=" {
                if let Some(inner) = INNER_OP.captures(&value) {
                    op = inner[1].to_string();
                    value = inner[2].to_string();
                }
            }
            if op == ":" {
                op = "=".into();
            }
            if op != "=" && op != "!=" && !field.numeric {
                return Err(format!("{} can't be compared with {op}", &m[1]));
            }
            if unquote(&value).is_empty() {
                return Err(format!("Missing value after \"{}{}\"", &m[1], &m[2]));
            }
            let values = if op == "=" || op == "!=" { split_list(&value) } else { vec![unquote(&value)] };
            let o = match op.as_str() {
                ">" => Op::Gt,
                ">=" => Op::Ge,
                "<" => Op::Lt,
                "<=" => Op::Le,
                _ => Op::Eq,
            };
            let key = field.names[0];
            let mut tests: Vec<P> = Vec::new();
            for v in &values {
                tests.push(field_test(key, o, v)?);
            }
            let any: P = if tests.len() == 1 { tests.pop().unwrap() } else { Box::new(move |e| tests.iter().any(|t| t(e))) };
            if op == "!=" { Box::new(move |e| !any(e)) } else { any }
        }
        (Some(m), None) if &m[2] == ":" => return Err(format!("Unknown field \"{}\"", &m[1])),
        _ => free_text(&unquote(&text))?,
    };
    Ok(if negate { Box::new(move |e| !pred(e)) } else { pred })
}

pub fn compile_query(query: &str) -> Result<Compiled, String> {
    let tokens = tokenize(query)?;
    if tokens.is_empty() {
        return Ok(Compiled { predicate: Arc::new(|_| true), empty: true });
    }
    let p = Parser { tokens, pos: 0 }.parse()?;
    Ok(Compiled { predicate: Arc::from(p), empty: false })
}

/// A query term for "filter by this value", e.g. src:192.168.88.23 or rule:"Allow NAS".
pub fn filter_term(field: &str, value: &str) -> String {
    if value.chars().any(|c| c.is_whitespace() || "(),\"".contains(c)) {
        format!("{field}:\"{}\"", value.replace('"', ""))
    } else {
        format!("{field}:{value}")
    }
}

static HAS_OR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)(?-u:\b)OR(?-u:\b)|\|\|").unwrap());

/// Adds a term to a query with AND, wrapping the existing query when it contains OR.
pub fn add_term(query: &str, term: &str, exclude: bool) -> String {
    let q = query.trim();
    let t = if exclude { format!("NOT {term}") } else { term.to_string() };
    if q.is_empty() {
        return t;
    }
    if HAS_OR.is_match(q) { format!("({q}) {t}") } else { format!("{q} {t}") }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::NatInfo;

    fn rec() -> LogEntry {
        LogEntry {
            kind: LogType::Firewall,
            action: LogAction::Drop,
            protocol: "tcp".into(),
            src: "198.51.100.12".into(),
            src_port: Some(58122),
            dst: "203.0.113.17".into(),
            dst_port: Some(22),
            chain: Some("input".into()),
            rule: Some("drop all not coming from LAN".into()),
            ..Default::default()
        }
    }

    fn m(q: &str, e: &LogEntry) -> bool {
        (compile_query(q).unwrap().predicate)(e)
    }

    #[test]
    fn fields_and_logic() {
        let e = rec();
        assert!(m("", &e));
        assert!(m("action:drop", &e));
        assert!(m("action:blocked", &e));
        assert!(m("src:198.51.100.0/24 port:22", &e));
        assert!(!m("src:198.51.100.0/24 AND NOT port:22", &e));
        assert!(m("(port:80 OR port:22) proto:6", &e));
        assert!(m("service:ssh", &e));
        assert!(m("service:tcp/22", &e));
        assert!(m("port:1-1024", &e));
        assert!(m("port>21 port<=22", &e));
        assert!(m("port:>20", &e));
        assert!(m("rule:\"coming from\"", &e));
        assert!(m("chain:input", &e));
        assert!(m("-type:session", &e));
        assert!(m("198.51.100.12:58122", &e));
        assert!(m("ssh", &e));
        assert!(m("dst:203.0.113.*", &e));
        assert!(!m("nat:yes", &e));
        let mut s = e.clone();
        s.kind = LogType::Session;
        s.tx_bytes = Some(11.0 * 1024.0 * 1024.0);
        s.duration_sec = Some(400.0);
        s.nat = Some(NatInfo { kind: NatKind::Srcnat, address: "203.0.113.17:40001".into() });
        assert!(m("bytes:>10M duration:>5m nat:srcnat type:conn", &s));
        assert!(m("nat:203.0.113.17", &s));
        assert!(m("port:22,443", &s));
        assert!(m("port!=443", &s));
    }

    #[test]
    fn errors() {
        assert_eq!(compile_query("foo:bar").err().unwrap(), "Unknown field \"foo\"");
        assert_eq!(compile_query("(port:1").err().unwrap(), "Missing )");
        assert_eq!(compile_query("port:1)").err().unwrap(), "Unmatched )");
        assert_eq!(compile_query("\"abc").err().unwrap(), "Missing closing quote");
        assert_eq!(compile_query("src>1").err().unwrap(), "src can't be compared with >");
        assert!(compile_query("bytes:>10Q").is_err());
        assert!(compile_query("src:1.2.3.4/40").is_err());
        assert!(compile_query("action:maybe").is_err());
        assert!(compile_query("fe80::1").is_ok());
    }

    #[test]
    fn terms() {
        assert_eq!(filter_term("rule", "Allow NAS"), "rule:\"Allow NAS\"");
        assert_eq!(add_term("a OR b", "src:1", true), "(a OR b) NOT src:1");
        assert_eq!(add_term("", "src:1", false), "src:1");
    }
}
