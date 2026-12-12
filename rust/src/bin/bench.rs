// Helpers for tests and performance measurements.
//
//   mv-bench setup <data-dir> <port>[:tls] ...   creates router profiles for the mock routers (admin/admin)
//   mv-bench gen <dir> <records> <lines>         writes test log files (7 days) and firewall lines (lines.txt)
//   mv-bench run <dir>                           times the backend on them; the TypeScript version runs the same
//   mv-bench headless <data-dir> <seconds>       runs only the backend (no window), to measure its CPU and memory

use std::path::{Path, PathBuf};
use std::time::Instant;

use mikroviewer::explain::explain_record;
use mikroviewer::logs::firewall::parse_firewall_message;
use mikroviewer::logs::query::compile_query;
use mikroviewer::logs::store::LogStore;
use mikroviewer::profiles::ProfileStore;
use mikroviewer::types::*;

fn setup(args: &[String]) {
    let dir = PathBuf::from(&args[0]);
    std::fs::create_dir_all(&dir).unwrap();
    let mut store = ProfileStore::new(dir.join("routers.json"));
    for (i, spec) in args[1..].iter().enumerate() {
        let (port, tls) = match spec.strip_suffix(":tls") {
            Some(p) => (p, true),
            None => (spec.as_str(), false),
        };
        let p = store.save(&ProfileInput {
            name: if i == 0 { String::new() } else { format!("Router {}", i + 1) },
            host: "127.0.0.1".into(),
            port: port.parse().unwrap(),
            username: "admin".into(),
            password: Some("admin".into()),
            use_tls: tls,
            auto_connect: true,
            ..Default::default()
        });
        println!("{} {}", p.id, spec);
    }
}

/// Small deterministic random numbers, so both versions get the same data.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
    fn pick<'a, T>(&mut self, v: &'a [T]) -> &'a T {
        &v[self.below(v.len() as u64) as usize]
    }
}

const DEVICES: [(&str, &str); 8] = [
    ("192.168.88.23", "Office-PC"),
    ("192.168.88.65", "MacBook-Air"),
    ("192.168.88.31", "iPhone"),
    ("192.168.88.52", "LG-webOS-TV"),
    ("192.168.88.80", "PS5"),
    ("192.168.88.10", "NAS (Synology)"),
    ("192.168.88.99", "Ring-Doorbell"),
    ("192.168.88.104", "Windows-Laptop"),
];
const SITES: [(&str, &str); 6] = [
    ("142.250.179.4", "www.google.com"),
    ("151.101.3.5", "edition.cnn.com"),
    ("54.155.178.5", "www.netflix.com"),
    ("17.57.146.53", "api.push.apple.com"),
    ("8.8.8.8", "dns.google"),
    ("104.18.32.7", "www.reddit.com"),
];

fn firewall_line(r: &mut Rng) -> String {
    let ext = format!("{}.{}.{}.{}", 80 + r.below(120), r.below(255), r.below(255), 1 + r.below(254));
    let port = *r.pick(&[22u32, 23, 80, 443, 445, 3389, 5060, 8080, 8291]);
    let sport = 1024 + r.below(60000);
    match r.below(4) {
        0 => format!("DROP-IN input: in:ether1 out:(unknown 0), connection-state:new src-mac 00:0c:42:7e:11:90, proto TCP (SYN), {ext}:{sport}->203.0.113.17:{port}, len 60"),
        1 => format!("DROP-IN input: in:ether1 out:(unknown 0), connection-state:new src-mac 00:0c:42:7e:11:90, proto UDP, {ext}:{sport}->203.0.113.17:{port}, len 76"),
        2 => {
            let d = r.pick(&DEVICES).0;
            format!("DROP-FWD forward: in:ether1 out:bridge, connection-state:new src-mac 00:0c:42:7e:11:90, proto TCP (SYN), {ext}:{sport}->{d}:{port}, NAT {ext}:{sport}->(203.0.113.17:{port}->{d}:{port}), len 52")
        }
        _ => format!("DROP-IN input: in:ether1 out:(unknown 0), connection-state:new src-mac 00:0c:42:7e:11:90, proto ICMP (type 8, code 0), {ext}->203.0.113.17, len 84"),
    }
}

fn generate(args: &[String]) {
    let dir = PathBuf::from(&args[0]);
    let n: usize = args[1].parse().unwrap();
    let lines: usize = args[2].parse().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut r = Rng(0x9e37_79b9_7f4a_7c15);
    let text: Vec<String> = (0..lines).map(|_| firewall_line(&mut r)).collect();
    std::fs::write(dir.join("lines.txt"), text.join("\n")).unwrap();

    let store = LogStore::new(dir.join("router"));
    let end = now_ms() - 60_000;
    let start = end - 7 * 24 * 3_600_000;
    for i in 0..n {
        let t = start + (i as i64 * (end - start)) / n as i64;
        let e = if r.below(10) < 4 {
            let line = firewall_line(&mut r);
            let p = parse_firewall_message(&line).unwrap();
            let mut e = p.to_entry();
            e.t = t;
            e.action = LogAction::Drop;
            e.rule = Some("defconf: drop all not coming from LAN".into());
            e.rule_number = Some("filter #4".into());
            e.message = Some(line);
            e
        } else {
            let (src, src_name) = *r.pick(&DEVICES);
            let (dst, dst_name) = *r.pick(&SITES);
            let (proto, port) = *r.pick(&[("tcp", 443u32), ("udp", 443), ("udp", 53), ("tcp", 80), ("udp", 123), ("tcp", 5223)]);
            let dur = (r.below(3600) + 1) as f64;
            LogEntry {
                t,
                kind: LogType::Session,
                action: LogAction::Accept,
                protocol: proto.into(),
                src: src.into(),
                src_port: Some(1024 + r.below(60000) as u32),
                src_name: Some(src_name.into()),
                dst: dst.into(),
                dst_port: Some(port),
                dst_name: Some(dst_name.into()),
                nat: Some(NatInfo { kind: NatKind::Srcnat, address: "203.0.113.17".into() }),
                start: Some(t - dur as i64 * 1000),
                end_reason: Some(if proto == "tcp" { SessionEndReason::Fin } else { SessionEndReason::AgedOut }),
                duration_sec: Some(dur),
                tx_bytes: Some(r.below(5_000_000) as f64),
                rx_bytes: Some(r.below(50_000_000) as f64),
                ..Default::default()
            }
        };
        store.add(e);
        if i % 50_000 == 0 {
            store.flush();
        }
    }
    store.flush();
    let size: u64 = std::fs::read_dir(dir.join("router")).unwrap().flatten().map(|f| f.metadata().unwrap().len()).sum();
    println!("{n} records, {:.1} MB, {lines} firewall lines", size as f64 / 1e6);
}

pub const QUERIES: [&str; 4] = ["", "action:drop,reject", "src:192.168.88.0/24 service:https bytes:>1M", "NOT type:session port:22,23,3389"];

fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(|a, b| a.total_cmp(b));
    v[v.len() / 2]
}

fn time<T>(reps: usize, mut f: impl FnMut() -> T) -> (f64, T) {
    let mut times = Vec::new();
    let mut last = None;
    for _ in 0..reps {
        let t = Instant::now();
        last = Some(f());
        times.push(t.elapsed().as_secs_f64() * 1000.0);
    }
    (median(times), last.unwrap())
}

fn run(dir: &Path) {
    let to = now_ms();
    let mut out = Vec::new();
    for q in QUERIES {
        let pred = compile_query(q).unwrap().predicate;
        let (ms, total) = time(5, || LogStore::new(dir.join("router")).query(&*pred, 0, to, 10_000).total);
        out.push(format!("{{\"bench\":\"query\",\"query\":{:?},\"ms\":{ms:.1},\"total\":{total}}}", q));
    }
    let (ms, all) = time(3, || {
        let mut all: Vec<LogEntry> = Vec::new();
        LogStore::new(dir.join("router")).for_each(&|_| true, 0, to, &mut |b| all.extend(b));
        all
    });
    if std::env::args().nth(3).as_deref() == Some("dump") {
        for e in all.iter().take(20_000) {
            println!("{}", explain_record(e));
        }
        return;
    }
    out.push(format!("{{\"bench\":\"load-all\",\"ms\":{ms:.1},\"total\":{}}}", all.len()));
    for q in QUERIES {
        let (ms, n) = time(5, || {
            let pred = compile_query(q).unwrap().predicate;
            all.iter().filter(|e| pred(e)).count()
        });
        out.push(format!("{{\"bench\":\"filter-in-memory\",\"query\":{:?},\"ms\":{ms:.1},\"total\":{n}}}", q));
    }
    let text = std::fs::read_to_string(dir.join("lines.txt")).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    let (ms, n) = time(5, || lines.iter().filter(|l| parse_firewall_message(l).is_some()).count());
    out.push(format!("{{\"bench\":\"parse-firewall\",\"ms\":{ms:.1},\"total\":{n}}}"));
    let sample = &all[..all.len().min(100_000)];
    let (ms, n) = time(5, || sample.iter().map(|e| explain_record(e).chars().count()).sum::<usize>());
    out.push(format!("{{\"bench\":\"explain\",\"ms\":{ms:.1},\"total\":{n}}}"));
    for l in out {
        println!("{l}");
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("setup") => setup(&args[1..]),
        Some("gen") => generate(&args[1..]),
        Some("run") => run(Path::new(&args[1])),
        Some("headless") => {
            let b = mikroviewer::backend::Backend::new(PathBuf::from(&args[1]));
            b.start();
            std::thread::sleep(std::time::Duration::from_secs(args[2].parse().unwrap()));
            b.shutdown();
        }
        _ => eprintln!("usage: mv-bench setup|gen|run …"),
    }
}
