// Turns RouterOS firewall log lines (rules with log=yes) into log records, and works out which
// rule wrote them so the record gets an action (accept/drop/…) and a rule name.
//
// Examples of what RouterOS writes:
//   DROP-IN input: in:ether1 out:(unknown 0), connection-state:new src-mac 00:0c:42:aa:bb:cc, proto TCP (SYN), 198.51.100.12:58122->203.0.113.17:22, len 60
//   forward: in:bridge out:ether1, connection-state:new,snat src-mac 3c:7c:3f:1a:22:01, proto TCP (SYN), 192.168.88.23:51234->1.2.3.4:443, NAT (192.168.88.23:51234->203.0.113.17:40001)->1.2.3.4:443, len 60
//   input: in:ether1 out:(unknown 0), proto ICMP (type 8, code 0), 1.2.3.4->203.0.113.17, len 84

use crate::routeros::client::ApiRecord;
use crate::types::{FirewallRule, LogAction, LogEntry, LogType, NatInfo, NatKind};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct FirewallPacket {
    pub prefix: Option<String>,
    pub chain: String,
    pub in_interface: Option<String>,
    pub out_interface: Option<String>,
    pub conn_state: Option<String>,
    pub src_mac: Option<String>,
    pub protocol: String,
    pub tcp_flags: Option<String>,
    pub icmp: Option<String>,
    pub src: String,
    pub src_port: Option<u32>,
    pub dst: String,
    pub dst_port: Option<u32>,
    pub nat: Option<NatInfo>,
    pub length: Option<u32>,
}

const KNOWN_CHAINS: [&str; 7] = ["prerouting", "postrouting", "forward", "input", "output", "srcnat", "dstnat"];

// The rest of a line is read with plain string searches. Each helper finds what the regex in its
// comment matches; the regex crate is several times slower on these than JavaScript's engine.

/// The text after the first `lit` that is followed by at least `min` (at most `max`) chars `ok`.
fn text_after<'a>(s: &'a str, lit: &str, ok: impl Fn(char) -> bool, min: usize, max: usize) -> Option<&'a str> {
    let mut search = 0;
    while let Some(at) = s[search..].find(lit) {
        let start = search + at + lit.len();
        let len = s[start..].char_indices().take(max).take_while(|(_, c)| ok(*c)).map(|(i, c)| i + c.len_utf8()).last().unwrap_or(0);
        if s[start..start + len].chars().count() >= min {
            return Some(&s[start..start + len]);
        }
        search += at + 1;
    }
    None
}

/// `((?:[0-9]{1,3}\.){3}[0-9]{1,3}|\[[0-9a-fA-F:]+\])(?::([0-9]+))?` at the start: (address, port, rest).
fn address(s: &str) -> Option<(&str, Option<&str>, &str)> {
    let digits = |s: &str, max: usize| s.bytes().take(max).take_while(u8::is_ascii_digit).count();
    let end = if let Some(inner) = s.strip_prefix('[') {
        let n = inner.bytes().take_while(|b| b.is_ascii_hexdigit() || *b == b':').count();
        if n == 0 || inner.as_bytes().get(n) != Some(&b']') {
            return None;
        }
        n + 2
    } else {
        let mut i = 0;
        for part in 0..4 {
            let n = digits(&s[i..], 3);
            if n == 0 {
                return None;
            }
            i += n;
            if part < 3 {
                if s.as_bytes().get(i) != Some(&b'.') {
                    return None;
                }
                i += 1;
            }
        }
        i
    };
    let (addr, rest) = s.split_at(end);
    if let Some(p) = rest.strip_prefix(':') {
        let n = digits(p, usize::MAX);
        if n > 0 {
            return Some((addr, Some(&p[..n]), &p[n..]));
        }
    }
    Some((addr, None, rest))
}

/// `^,\s*ADDR->ADDR`
fn addresses(s: &str) -> Option<[(&str, Option<&str>); 2]> {
    let s = s.strip_prefix(',')?.trim_start();
    let (src, src_port, rest) = address(s)?;
    let (dst, dst_port, _) = address(rest.strip_prefix("->")?)?;
    Some([(src, src_port), (dst, dst_port)])
}

/// srcnat `NAT \(([^)]*?)->([^)]*?)\)->` and dstnat `NAT [^,(]*?->\(([^)]*?)->([^)]*?)\)`: the new address.
fn nat(s: &str, dst: bool) -> Option<&str> {
    let mut search = 0;
    while let Some(at) = s[search..].find("NAT ") {
        let from = search + at + 4;
        search = search + at + 1;
        let t = &s[from..];
        let inner = if dst {
            let Some(j) = t.find("->(") else { continue };
            if t.find([',', '(']) != Some(j + 2) {
                continue;
            }
            &t[j + 3..]
        } else {
            match t.strip_prefix('(') {
                Some(i) => i,
                None => continue,
            }
        };
        let close = inner.find(')');
        let Some(arrow) = inner.find("->").filter(|a| close.is_some_and(|c| *a < c)) else { continue };
        let close = close.unwrap();
        if !dst && !inner[close + 1..].starts_with("->") {
            continue;
        }
        return Some(&inner[arrow + 2..close]);
    }
    None
}

fn protocol_number(p: &str) -> Option<&'static str> {
    Some(match p {
        "1" => "icmp",
        "6" => "tcp",
        "17" => "udp",
        "47" => "gre",
        "50" => "ipsec-esp",
        "51" => "ipsec-ah",
        "58" => "icmpv6",
        "112" => "vrrp",
        _ => return None,
    })
}

fn iface(v: &str) -> Option<String> {
    let s = v.trim();
    if s == "(unknown 0)" || s == "(none)" { None } else { Some(s.to_string()) }
}

fn strip_brackets(ip: &str) -> String {
    if ip.starts_with('[') { ip[1..ip.len() - 1].to_string() } else { ip.to_string() }
}

/// Splits "PREFIX chain: in:X out:Y, rest" into its parts (what the regex
/// `^(.*?)([^\s:]+): in:(.+?) out:(.+?), (.*)$` matches, without its slow lazy groups).
fn split_head(m: &str) -> Option<[&str; 5]> {
    let mut search = 0;
    let (start, i) = loop {
        let i = search + m[search..].find(": in:")?;
        let before = &m[..i];
        let start = before.rfind(|c: char| c.is_whitespace() || c == ':').map(|j| j + before[j..].chars().next().unwrap().len_utf8()).unwrap_or(0);
        if start < i {
            break (start, i);
        }
        search = i + 1;
    };
    let after = &m[i + 5..];
    let o = 1 + after.get(1..)?.find(" out:")?;
    let after_out = &after[o + 5..];
    let c = 1 + after_out.get(1..)?.find(", ")?;
    Some([&m[..start], &m[start..i], &after[..o], &after_out[..c], &after_out[c + 2..]])
}

/// Finds "proto NAME" or "proto NAME (EXTRA)": (name, extra, end of the match).
fn find_proto(rest: &str) -> Option<(&str, Option<&str>, usize)> {
    let mut search = 0;
    loop {
        let at = search + rest[search..].find("proto ")?;
        let name_start = at + 6;
        let name_len = rest[name_start..].find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-')).unwrap_or(rest.len() - name_start);
        if name_len == 0 {
            search = at + 1;
            continue;
        }
        let name_end = name_start + name_len;
        if let Some(inner) = rest[name_end..].strip_prefix(" (") {
            if let Some(close) = inner.find(')') {
                return Some((&rest[name_start..name_end], Some(&inner[..close]), name_end + 2 + close + 1));
            }
        }
        return Some((&rest[name_start..name_end], None, name_end));
    }
}

pub fn parse_firewall_message(message: &str) -> Option<FirewallPacket> {
    let head = split_head(message)?;
    let mut prefix = head[0].trim().to_string();
    let mut chain = head[1].to_string();
    // Older RouterOS versions glue the prefix to the chain name ("DROPinput").
    if prefix.is_empty() {
        if let Some(glued) = KNOWN_CHAINS.iter().find(|c| chain.len() > c.len() && chain.ends_with(*c)) {
            prefix = chain[..chain.len() - glued.len()].to_string();
            chain = glued.to_string();
        }
    }
    let rest = head[4];
    let (proto_name, proto_extra, proto_end) = find_proto(rest)?;
    let proto_name = proto_name.to_lowercase();
    let protocol = protocol_number(&proto_name).map(str::to_string).unwrap_or(proto_name);
    let after = &rest[proto_end..];
    let [(src, src_port), (dst, dst_port)] = addresses(after)?;

    let mut packet = FirewallPacket {
        prefix: if prefix.is_empty() { None } else { Some(prefix) },
        chain,
        in_interface: iface(head[2]),
        out_interface: iface(head[3]),
        conn_state: text_after(rest, "connection-state:", |c| c.is_ascii_alphanumeric() || c == '_' || c == ',' || c == '-', 1, usize::MAX).map(str::to_string),
        src_mac: text_after(rest, "src-mac ", |c| c.is_ascii_hexdigit() || c == ':', 17, 17).map(str::to_uppercase),
        src: strip_brackets(src),
        src_port: src_port.and_then(|p| p.parse().ok()),
        dst: strip_brackets(dst),
        dst_port: dst_port.and_then(|p| p.parse().ok()),
        length: text_after(rest, "len ", |c| c.is_ascii_digit(), 1, usize::MAX).and_then(|n| n.parse().ok()),
        protocol,
        ..Default::default()
    };
    if let Some(extra) = proto_extra.filter(|s| !s.is_empty()).map(str::to_string) {
        if packet.protocol == "tcp" {
            packet.tcp_flags = Some(extra);
        } else if packet.protocol == "icmp" || packet.protocol == "icmpv6" {
            packet.icmp = Some(extra);
        }
    }
    // srcnat: "NAT (orig-src->new-src)->dst"   dstnat: "NAT src->(orig-dst->new-dst)"
    if let Some(a) = nat(rest, true) {
        packet.nat = Some(NatInfo { kind: NatKind::Dstnat, address: a.to_string() });
    } else if let Some(a) = nat(rest, false) {
        packet.nat = Some(NatInfo { kind: NatKind::Srcnat, address: a.to_string() });
    }
    Some(packet)
}

impl FirewallPacket {
    /// The packet as a firewall log record (without the action and rule).
    pub fn to_entry(&self) -> LogEntry {
        LogEntry {
            kind: LogType::Firewall,
            prefix: self.prefix.clone(),
            chain: Some(self.chain.clone()),
            in_interface: self.in_interface.clone(),
            out_interface: self.out_interface.clone(),
            conn_state: self.conn_state.clone(),
            src_mac: self.src_mac.clone(),
            protocol: self.protocol.clone(),
            tcp_flags: self.tcp_flags.clone(),
            icmp: self.icmp.clone(),
            src: self.src.clone(),
            src_port: self.src_port,
            dst: self.dst.clone(),
            dst_port: self.dst_port,
            nat: self.nat.clone(),
            length: self.length,
            ..Default::default()
        }
    }
}

// ---------- Rules ----------

/// The properties `describe_match` reads, for the API's .proplist.
pub const MATCH_PROPS: [&str; 13] = [
    "protocol",
    "src-address",
    "src-address-list",
    "src-port",
    "dst-address",
    "dst-address-list",
    "dst-port",
    "in-interface",
    "in-interface-list",
    "out-interface",
    "out-interface-list",
    "connection-state",
    "connection-nat-state",
];

fn match_label(k: &str) -> &'static str {
    match k {
        "protocol" => "proto",
        "src-address" => "src",
        "src-address-list" => "src list",
        "src-port" => "src port",
        "dst-address" => "dst",
        "dst-address-list" => "dst list",
        "dst-port" => "dst port",
        "in-interface" => "in",
        "in-interface-list" => "in list",
        "out-interface" => "out",
        "out-interface-list" => "out list",
        "connection-state" => "state",
        _ => "nat state",
    }
}

/// "proto tcp, dst port 22, in list !LAN" – or "all traffic" for a rule without matchers.
pub fn describe_match(r: &ApiRecord) -> String {
    let parts: Vec<String> = MATCH_PROPS
        .iter()
        .filter_map(|k| r.get(*k).filter(|v| !v.is_empty()).map(|v| format!("{} {v}", match_label(k))))
        .collect();
    if parts.is_empty() { "all traffic".into() } else { parts.join(", ") }
}

#[derive(Clone, Debug, PartialEq)]
pub struct RuleMatch {
    pub action: LogAction,
    pub rule: Option<String>,
    pub rule_number: Option<String>,
}

fn map_action(action: &str) -> LogAction {
    match action {
        "accept" | "fasttrack-connection" => LogAction::Accept,
        "drop" | "tarpit" => LogAction::Drop,
        "reject" => LogAction::Reject,
        "dst-nat" | "src-nat" | "masquerade" | "netmap" | "redirect" | "same" | "endpoint-independent-nat" => LogAction::Nat,
        _ => LogAction::Log,
    }
}

/// When the rules are unknown (not loaded yet, or no access), the prefix often says it all.
fn guess_from_prefix(prefix: Option<&str>) -> LogAction {
    let p = prefix.unwrap_or("").to_lowercase();
    if p.contains("reject") {
        LogAction::Reject
    } else if ["drop", "block", "deny", "denied"].iter().any(|w| p.contains(w)) {
        LogAction::Drop
    } else if ["accept", "allow", "permit"].iter().any(|w| p.contains(w)) {
        LogAction::Accept
    } else {
        LogAction::Log
    }
}

pub fn match_rule(rules: &[FirewallRule], chain: &str, prefix: Option<&str>) -> RuleMatch {
    let want = prefix.unwrap_or("").trim();
    // Rules with action=log always log; other rules only with log=yes.
    let candidates: Vec<&FirewallRule> =
        rules.iter().filter(|r| (r.log || r.action == "log") && !r.disabled && r.chain == chain && r.prefix.trim() == want).collect();
    if candidates.is_empty() {
        return RuleMatch { action: guess_from_prefix(prefix), rule: prefix.map(str::to_string), rule_number: None };
    }
    let first = map_action(&candidates[0].action);
    let action = if candidates.iter().all(|r| map_action(&r.action) == first) { first } else { LogAction::Log };
    if candidates.len() == 1 {
        let r = candidates[0];
        let rule = r.comment.clone().or_else(|| if r.prefix.is_empty() { None } else { Some(r.prefix.clone()) });
        return RuleMatch { action, rule, rule_number: Some(format!("{} #{}", r.table.as_str(), r.index)) };
    }
    RuleMatch { action, rule: prefix.map(str::to_string), rule_number: None }
}

#[cfg(test)]
mod tests {
    use super::*;
    use regex::Regex;

    #[test]
    fn head_splitting_matches_the_regex() {
        let re = Regex::new(r"^(.*?)([^\s:]+): in:(.+?) out:(.+?), (.*)$").unwrap();
        let pre = Regex::new(r"proto ([0-9A-Za-z_-]+)(?: \(([^)]*)\))?").unwrap();
        let lines = [
            "DROP-IN input: in:ether1 out:(unknown 0), connection-state:new src-mac 00:0c:42:aa:bb:cc, proto TCP (SYN), 1.2.3.4:5->6.7.8.9:22, len 60",
            "forward: in:bridge out:ether1, connection-state:new,snat proto UDP, 1.2.3.4:5->6.7.8.9:53, len 60",
            "DROPinput: in:ether1 out:(unknown 0), proto ICMP (type 8, code 0), 1.2.3.4->6.7.8.9, len 84",
            "my prefix: forward: in:a out:b, proto 6, 1.2.3.4:5->6.7.8.9:80",
            ": in:x forward: in:a b out:c d, e, proto tcp (ACK, 1.2.3.4:5->6.7.8.9:80",
            "x: in: out:y, proto gre, 1.2.3.4->5.6.7.8",
            "x: in:a out:, z, proto , proto ipsec-esp (), 1.2.3.4->5.6.7.8",
            "no head here, proto tcp",
            "x:: in:a out:b, ",
        ];
        const ADDR: &str = r"((?:[0-9]{1,3}\.){3}[0-9]{1,3}|\[[0-9a-fA-F:]+\])(?::([0-9]+))?";
        let addrs = Regex::new(&format!(r"^,\s*{ADDR}->{ADDR}")).unwrap();
        let conn = Regex::new(r"connection-state:([0-9A-Za-z_,-]+)").unwrap();
        let mac = Regex::new(r"src-mac ([0-9a-fA-F:]{17})").unwrap();
        let len = Regex::new(r"len ([0-9]+)").unwrap();
        let snat = Regex::new(r"NAT \(([^)]*?)->([^)]*?)\)->").unwrap();
        let dnat = Regex::new(r"NAT [^,(]*?->\(([^)]*?)->([^)]*?)\)").unwrap();
        let rests = [
            ", 1.2.3.4:5->6.7.8.9:22, len 60",
            ",  [2001:db8::1]:443->[fe80::2], len 1",
            ", 1.2.3.4->6.7.8.9",
            ", 1.2.3.4567->6.7.8.9",
            ", 1.2.3.4:->6.7.8.9",
            ", 1.2.3.4->6.7.8.9999:x",
            ",1.2.3->6.7.8.9",
            ", []->1.2.3.4",
            "connection-state:new,snat src-mac 00:0c:42:aa:bb:cc, len 60",
            "connection-state: src-mac 00:0c:42:aa:bb, src-mac 00:0C:42:AA:BB:CC:DD len x len 7",
            "NAT (192.168.88.23:51234->203.0.113.17:40001)->1.2.3.4:443, len 60",
            "NAT 1.2.3.4:5->(203.0.113.17:22->192.168.88.10:22), len 60",
            "NAT 1.2.3.4:5->(a->b, NAT (x->y)z) NAT (p->q->r)->s",
            "NAT a,b->(c->d) NAT e->(f)->(g->h)",
            "NAT (a)->b NAT (c->d)",
        ];
        for r in rests.iter().chain(lines.iter()) {
            let want = addrs.captures(r).map(|c| [(c[1].to_string(), c.get(2).map(|m| m.as_str().to_string())), (c[3].to_string(), c.get(4).map(|m| m.as_str().to_string()))]);
            let got = addresses(r).map(|a| a.map(|(x, p)| (x.to_string(), p.map(str::to_string))));
            assert_eq!(got, want, "{r}");
            assert_eq!(text_after(r, "connection-state:", |c| c.is_ascii_alphanumeric() || c == '_' || c == ',' || c == '-', 1, usize::MAX), conn.captures(r).map(|c| c.get(1).unwrap().as_str()), "{r}");
            assert_eq!(text_after(r, "src-mac ", |c| c.is_ascii_hexdigit() || c == ':', 17, 17), mac.captures(r).map(|c| c.get(1).unwrap().as_str()), "{r}");
            assert_eq!(text_after(r, "len ", |c| c.is_ascii_digit(), 1, usize::MAX), len.captures(r).map(|c| c.get(1).unwrap().as_str()), "{r}");
            assert_eq!(nat(r, false), snat.captures(r).map(|c| c.get(2).unwrap().as_str()), "{r}");
            assert_eq!(nat(r, true), dnat.captures(r).map(|c| c.get(2).unwrap().as_str()), "{r}");
        }
        for l in lines {
            let want = re.captures(l).map(|c| [1, 2, 3, 4, 5].map(|i| c.get(i).unwrap().as_str().to_string()));
            let got = split_head(l).map(|h| h.map(str::to_string));
            assert_eq!(got, want, "{l}");
            let want = pre.captures(l).map(|c| (c[1].to_string(), c.get(2).map(|m| m.as_str().to_string()), c.get(0).unwrap().end()));
            let got = find_proto(l).map(|(n, e, end)| (n.to_string(), e.map(str::to_string), end));
            assert_eq!(got, want, "{l}");
        }
    }

    #[test]
    fn parses_input_drop() {
        let p = parse_firewall_message(
            "DROP-IN input: in:ether1 out:(unknown 0), connection-state:new src-mac 00:0c:42:aa:bb:cc, proto TCP (SYN), 198.51.100.12:58122->203.0.113.17:22, len 60",
        )
        .unwrap();
        assert_eq!(p.prefix.as_deref(), Some("DROP-IN"));
        assert_eq!(p.chain, "input");
        assert_eq!(p.in_interface.as_deref(), Some("ether1"));
        assert_eq!(p.out_interface, None);
        assert_eq!(p.protocol, "tcp");
        assert_eq!(p.tcp_flags.as_deref(), Some("SYN"));
        assert_eq!(p.src, "198.51.100.12");
        assert_eq!(p.src_port, Some(58122));
        assert_eq!(p.dst_port, Some(22));
        assert_eq!(p.src_mac.as_deref(), Some("00:0C:42:AA:BB:CC"));
        assert_eq!(p.length, Some(60));
    }

    #[test]
    fn parses_nat_and_icmp() {
        let p = parse_firewall_message(
            "forward: in:bridge out:ether1, connection-state:new,snat src-mac 3c:7c:3f:1a:22:01, proto TCP (SYN), 192.168.88.23:51234->1.2.3.4:443, NAT (192.168.88.23:51234->203.0.113.17:40001)->1.2.3.4:443, len 60",
        )
        .unwrap();
        assert_eq!(p.nat, Some(NatInfo { kind: NatKind::Srcnat, address: "203.0.113.17:40001".into() }));
        let i = parse_firewall_message("input: in:ether1 out:(unknown 0), proto ICMP (type 8, code 0), 1.2.3.4->203.0.113.17, len 84").unwrap();
        assert_eq!(i.protocol, "icmp");
        assert_eq!(i.icmp.as_deref(), Some("type 8, code 0"));
        assert_eq!(i.src_port, None);
        let g = parse_firewall_message("DROPinput: in:ether1 out:(unknown 0), proto UDP, 1.2.3.4:5->5.6.7.8:9, len 10").unwrap();
        assert_eq!((g.prefix.as_deref(), g.chain.as_str()), (Some("DROP"), "input"));
        assert!(parse_firewall_message("user admin logged in").is_none());
    }
}
