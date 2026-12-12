// Stores the log of one router: recent records in memory, everything in hourly files on disk
// (logs/<router id>/2026-10-26T14.jsonl, one JSON record per line, UTC hours). The file format is
// the same as the Electron version's, so both read each other's logs.
//
// Records are only ever appended: a session is written when it ends, like the traffic log of a
// firewall, and a firewall record when the router logs the packet.

use std::collections::BTreeMap;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::Instant;

use chrono::{TimeZone, Utc};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};

use crate::types::*;

/// Records kept in memory. Queries that reach further back read the files.
const MEMORY_MAX: usize = 200_000;
const HOUR: i64 = 3_600_000;

pub type Predicate = dyn Fn(&LogEntry) -> bool + Send + Sync;

// ---------- File format ----------

// Short keys keep the files about a third smaller. "e" (end) and "u" (update) are only in files from before 0.3.
#[derive(Deserialize, Default)]
struct FileRec {
    i: Option<f64>,
    t: Option<f64>,
    k: Option<String>,
    a: Option<String>,
    p: Option<String>,
    s: Option<String>,
    sp: Option<f64>,
    sn: Option<String>,
    sm: Option<String>,
    d: Option<String>,
    dp: Option<f64>,
    dn: Option<String>,
    st: Option<f64>,
    sb: Option<bool>,
    er: Option<String>,
    e: Option<f64>,
    du: Option<f64>,
    ax: Option<bool>,
    tx: Option<f64>,
    rx: Option<f64>,
    c: Option<String>,
    ii: Option<String>,
    oi: Option<String>,
    r: Option<String>,
    px: Option<String>,
    rn: Option<String>,
    tf: Option<String>,
    cs: Option<String>,
    l: Option<f64>,
    ic: Option<String>,
    m: Option<String>,
    nk: Option<String>,
    na: Option<serde_json::Value>,
    u: Option<f64>,
}

macro_rules! merge {
    ($dst:ident, $src:ident; $($f:ident),*) => { $( if $src.$f.is_some() { $dst.$f = $src.$f; } )* };
}

impl FileRec {
    /// An update line (files from before 0.3) completes the record it names.
    fn merge(&mut self, o: FileRec) {
        merge!(self, o; t, k, a, p, s, sp, sn, sm, d, dp, dn, st, sb, er, e, du, ax, tx, rx, c, ii, oi, r, px, rn, tf, cs, l, ic, m, nk, na);
    }

    fn into_entry(self) -> Option<LogEntry> {
        let kind = LogType::parse(self.k.as_deref()?)?;
        let mut e = LogEntry {
            id: self.i? as i64,
            t: self.t? as i64,
            kind,
            action: self.a.as_deref().and_then(LogAction::parse).unwrap_or(LogAction::Log),
            protocol: self.p.unwrap_or_default(),
            src: self.s.unwrap_or_default(),
            src_port: self.sp.map(|v| v as u32),
            src_name: self.sn,
            src_mac: self.sm,
            dst: self.d.unwrap_or_default(),
            dst_port: self.dp.map(|v| v as u32),
            dst_name: self.dn,
            nat: match (self.nk.as_deref(), self.na) {
                (Some("srcnat"), a) => Some(NatInfo { kind: NatKind::Srcnat, address: json_string(a) }),
                (Some("dstnat"), a) => Some(NatInfo { kind: NatKind::Dstnat, address: json_string(a) }),
                _ => None,
            },
            start: self.st.map(|v| v as i64),
            start_before: self.sb.unwrap_or(false),
            end_reason: self.er.as_deref().and_then(SessionEndReason::parse),
            duration_sec: self.du,
            approx: self.ax.unwrap_or(false),
            tx_bytes: self.tx,
            rx_bytes: self.rx,
            chain: self.c,
            in_interface: self.ii,
            out_interface: self.oi,
            rule: self.r,
            prefix: self.px,
            rule_number: self.rn,
            tcp_flags: self.tf,
            conn_state: self.cs,
            length: self.l.map(|v| v as u32),
            icmp: self.ic,
            message: self.m,
        };
        // Before 0.3 a session was written when it opened (t = start) and completed by an update
        // line when it closed. Those become records of the end, like new ones; sessions that never
        // closed are left out.
        if e.kind == LogType::Session && e.start.is_none() {
            let end = self.e? as i64;
            e.start = Some(e.t);
            e.t = end;
            if e.approx {
                e.start_before = true;
            }
        }
        Some(e)
    }
}

fn json_string(v: Option<serde_json::Value>) -> String {
    match v {
        Some(serde_json::Value::String(s)) => s,
        Some(serde_json::Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    }
}

#[derive(Serialize)]
struct OutRec<'a> {
    i: i64,
    t: i64,
    k: &'a str,
    a: &'a str,
    p: &'a str,
    s: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    sp: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    sn: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    sm: Option<&'a str>,
    d: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    dp: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    dn: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    nk: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    na: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    st: Option<i64>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    sb: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    er: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    du: Option<f64>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    ax: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    tx: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    rx: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    c: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ii: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    oi: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    r: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    px: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    rn: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tf: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cs: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    l: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ic: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    m: Option<&'a str>,
}

pub fn encode(e: &LogEntry) -> String {
    let rec = OutRec {
        i: e.id,
        t: e.t,
        k: e.kind.as_str(),
        a: e.action.as_str(),
        p: &e.protocol,
        s: &e.src,
        sp: e.src_port,
        sn: e.src_name.as_deref(),
        sm: e.src_mac.as_deref(),
        d: &e.dst,
        dp: e.dst_port,
        dn: e.dst_name.as_deref(),
        nk: e.nat.as_ref().map(|n| n.kind.as_str()),
        na: e.nat.as_ref().map(|n| n.address.as_str()),
        st: e.start,
        sb: e.start_before,
        er: e.end_reason.map(|r| r.as_str()),
        du: e.duration_sec,
        ax: e.approx,
        tx: e.tx_bytes,
        rx: e.rx_bytes,
        c: e.chain.as_deref(),
        ii: e.in_interface.as_deref(),
        oi: e.out_interface.as_deref(),
        r: e.rule.as_deref(),
        px: e.prefix.as_deref(),
        rn: e.rule_number.as_deref(),
        tf: e.tcp_flags.as_deref(),
        cs: e.conn_state.as_deref(),
        l: e.length,
        ic: e.icmp.as_deref(),
        m: e.message.as_deref(),
    };
    let mut s = serde_json::to_string(&rec).unwrap_or_default();
    s.push('\n');
    s
}

fn hour_key(t: Millis) -> String {
    Utc.timestamp_millis_opt(t).single().map(|d| d.format("%Y-%m-%dT%H").to_string()).unwrap_or_default()
}

/// "2026-10-26T14.jsonl" → the hour's start (ms).
fn hour_file_start(name: &str) -> Option<Millis> {
    let key = name.strip_suffix(".jsonl")?;
    if key.len() != 13 || key.as_bytes()[10] != b'T' {
        return None;
    }
    let dt = chrono::NaiveDateTime::parse_from_str(&format!("{key}:00:00"), "%Y-%m-%dT%H:%M:%S").ok()?;
    Some(dt.and_utc().timestamp_millis())
}

/// Reads a log file. Unreadable lines (a half-written last line) are skipped.
pub fn read_file(path: &Path) -> Vec<LogEntry> {
    let Ok(text) = fs::read_to_string(path) else { return Vec::new() };
    let mut by_id: Vec<FileRec> = Vec::new();
    let mut index: Option<std::collections::HashMap<i64, usize>> = None;
    for line in text.split('\n') {
        if line.is_empty() {
            continue;
        }
        let Ok(o) = serde_json::from_str::<FileRec>(line) else { continue };
        if let Some(u) = o.u {
            // An update line (files from before 0.3).
            let idx = index.get_or_insert_with(|| by_id.iter().enumerate().filter_map(|(n, r)| r.i.map(|i| (i as i64, n))).collect());
            if let Some(&n) = idx.get(&(u as i64)) {
                by_id[n].merge(o);
            }
        } else if let Some(i) = o.i {
            if let Some(idx) = index.as_mut() {
                idx.insert(i as i64, by_id.len());
            }
            by_id.push(o);
        }
    }
    by_id.into_iter().filter_map(FileRec::into_entry).collect()
}

// ---------- Histogram ----------

const BUCKETS: [i64; 11] = [10_000, 30_000, 60_000, 300_000, 600_000, 1_800_000, HOUR, 3 * HOUR, 6 * HOUR, 12 * HOUR, 24 * HOUR];

fn tz_offset_ms(t: Millis) -> i64 {
    use chrono::Offset;
    crate::format::local(t).offset().fix().local_minus_utc() as i64 * 1000
}

/// Buckets of an hour or more start on local hours/days.
fn align_down(t: Millis, step: i64) -> Millis {
    let offset = if step >= HOUR { tz_offset_ms(t) } else { 0 };
    (t + offset).div_euclid(step) * step - offset
}

pub struct Histogram {
    pub from: Millis,
    pub bucket_ms: i64,
    pub counts: Vec<u32>,
    pub blocked: Vec<u32>,
}

impl Histogram {
    pub fn new(from: Millis, to: Millis) -> Self {
        let bucket_ms = BUCKETS.iter().copied().find(|b| (to - from) as f64 / *b as f64 <= 60.0).unwrap_or(7 * 24 * HOUR);
        let from = align_down(from, bucket_ms);
        let n = (((to - from) as f64 / bucket_ms as f64).ceil() as usize).max(1);
        Histogram { from, bucket_ms, counts: vec![0; n], blocked: vec![0; n] }
    }

    pub fn add(&mut self, e: &LogEntry) {
        let i = (e.t - self.from).div_euclid(self.bucket_ms);
        if i < 0 || i as usize >= self.counts.len() {
            return;
        }
        self.counts[i as usize] += 1;
        if e.action.blocked() {
            self.blocked[i as usize] += 1;
        }
    }

    pub fn finish(self) -> LogHistogram {
        LogHistogram { from: self.from, bucket_ms: self.bucket_ms, counts: self.counts, blocked: self.blocked }
    }
}

// ---------- Store ----------

struct Inner {
    recent: Vec<LogEntry>,
    /// Everything from this time on is in `recent`.
    memory_from: Millis,
    last_id: i64,
    /// Lines waiting to be written, per hour file.
    pending: BTreeMap<String, String>,
}

pub struct LogStore {
    pub dir: PathBuf,
    inner: Mutex<Inner>,
    /// Serialises writes to the files (flushes from the timer and from queries).
    writing: Mutex<()>,
}

impl LogStore {
    pub fn new(dir: PathBuf) -> Self {
        LogStore {
            dir,
            inner: Mutex::new(Inner { recent: Vec::new(), memory_from: now_ms(), last_id: 0, pending: BTreeMap::new() }),
            writing: Mutex::new(()),
        }
    }

    pub fn add(&self, mut e: LogEntry) -> i64 {
        let mut g = self.inner.lock();
        // Unique across restarts: microseconds since 1970, made strictly increasing.
        g.last_id = (now_ms() * 1000).max(g.last_id + 1);
        e.id = g.last_id;
        let line = encode(&e);
        g.pending.entry(hour_key(e.t)).or_default().push_str(&line);
        g.recent.push(e);
        if g.recent.len() > MEMORY_MAX + MEMORY_MAX / 10 {
            let cut = g.recent[g.recent.len() - MEMORY_MAX].t;
            g.recent.retain(|e| e.t >= cut);
            g.memory_from = g.memory_from.max(cut);
        }
        g.last_id
    }

    /// Records added after the one with id `after` (for live updates), oldest first.
    pub fn added_since(&self, after: i64) -> Vec<LogEntry> {
        let g = self.inner.lock();
        let i = g.recent.partition_point(|e| e.id <= after);
        g.recent[i..].to_vec()
    }

    pub fn last_id(&self) -> i64 {
        self.inner.lock().last_id
    }

    /// Writes the waiting lines to the hour files.
    pub fn flush(&self) {
        let _w = self.writing.lock();
        let pending = std::mem::take(&mut self.inner.lock().pending);
        if pending.is_empty() {
            return;
        }
        if let Err(err) = self.write(pending) {
            eprintln!("Could not write the log: {err}");
        }
    }

    fn write(&self, pending: BTreeMap<String, String>) -> std::io::Result<()> {
        fs::create_dir_all(&self.dir)?;
        for (hour, lines) in pending {
            let mut f = fs::OpenOptions::new().create(true).append(true).open(self.dir.join(format!("{hour}.jsonl")))?;
            f.write_all(lines.as_bytes())?;
        }
        Ok(())
    }

    // ---------- Reading ----------

    fn files(&self) -> Vec<(PathBuf, Millis)> {
        let Ok(rd) = fs::read_dir(&self.dir) else { return Vec::new() };
        let mut out: Vec<(PathBuf, Millis)> = rd
            .flatten()
            .filter_map(|d| {
                let name = d.file_name().to_string_lossy().to_string();
                hour_file_start(&name).map(|s| (d.path(), s))
            })
            .collect();
        out.sort_by_key(|f| f.1);
        out
    }

    /// Calls `each` with the matching records in [from, to], one batch at a time, newest batch first
    /// (or oldest first). Records within a batch are sorted the same way.
    fn scan(&self, pred: &Predicate, from: Millis, to: Millis, desc: bool, each: &mut dyn FnMut(Vec<LogEntry>)) {
        let keep = |e: &LogEntry| e.t >= from && e.t <= to && pred(e);
        let sort = |v: &mut Vec<LogEntry>| {
            if desc {
                v.sort_by(|a, b| b.t.cmp(&a.t).then(b.id.cmp(&a.id)));
            } else {
                v.sort_by(|a, b| a.t.cmp(&b.t).then(a.id.cmp(&b.id)));
            }
        };
        {
            let g = self.inner.lock();
            if from >= g.memory_from {
                let mut v: Vec<LogEntry> = g.recent.iter().filter(|e| keep(e)).cloned().collect();
                drop(g);
                sort(&mut v);
                each(v);
                return;
            }
        }
        self.flush();
        let mut files: Vec<(PathBuf, Millis)> = self.files().into_iter().filter(|f| f.1 <= to && f.1 + HOUR > from).collect();
        if desc {
            files.reverse();
        }
        // The files are read and filtered in parallel, a few at a time, and handed on in order.
        let workers = std::thread::available_parallelism().map_or(1, |n| n.get()).clamp(1, 8);
        for wave in files.chunks(workers * 2) {
            let next = std::sync::atomic::AtomicUsize::new(0);
            let mut results: Vec<Option<Vec<LogEntry>>> = (0..wave.len()).map(|_| None).collect();
            let slots: Vec<Mutex<Option<Vec<LogEntry>>>> = (0..wave.len()).map(|_| Mutex::new(None)).collect();
            std::thread::scope(|scope| {
                for _ in 0..workers.min(wave.len()) {
                    scope.spawn(|| loop {
                        let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        let Some((path, _)) = wave.get(i) else { break };
                        let mut batch: Vec<LogEntry> = read_file(path).into_iter().filter(|e| keep(e)).collect();
                        sort(&mut batch);
                        *slots[i].lock() = Some(batch);
                    });
                }
            });
            for (r, slot) in results.iter_mut().zip(slots) {
                *r = slot.into_inner();
            }
            for batch in results.into_iter().flatten() {
                each(batch);
            }
        }
    }

    /// The time of the oldest record – used for "All".
    pub fn earliest(&self) -> Option<Millis> {
        if let Some(f) = self.files().first() {
            return Some(f.1);
        }
        let g = self.inner.lock();
        g.recent.iter().take(1000).map(|e| e.t).min()
    }

    pub fn query(&self, pred: &Predicate, from: Millis, to: Millis, limit: usize) -> LogQueryResult {
        let started = Instant::now();
        let from = if from <= 0 { self.earliest().unwrap_or(to - HOUR) } else { from };
        let mut hist = Histogram::new(from, to);
        let mut entries: Vec<LogEntry> = Vec::new();
        let mut total = 0;
        self.scan(pred, from, to, true, &mut |batch| {
            total += batch.len();
            for e in batch {
                hist.add(&e);
                if entries.len() < limit {
                    entries.push(e);
                }
            }
        });
        LogQueryResult { entries, total, histogram: hist.finish(), from, to, took_ms: started.elapsed().as_secs_f64() * 1000.0, error: None }
    }

    /// All matching records, oldest first, for export.
    pub fn for_each(&self, pred: &Predicate, from: Millis, to: Millis, each: &mut dyn FnMut(Vec<LogEntry>)) {
        let from = if from <= 0 { self.earliest().unwrap_or(0) } else { from };
        self.scan(pred, from, to, false, each);
    }

    pub fn clear(&self) {
        let _w = self.writing.lock();
        let mut g = self.inner.lock();
        g.pending.clear();
        g.recent.clear();
        g.memory_from = now_ms();
        drop(g);
        let _ = fs::remove_dir_all(&self.dir);
    }

    /// The hour files with the time each covers – for pruning.
    pub fn file_spans(dir: &Path) -> Vec<(PathBuf, Millis, Millis)> {
        LogStore::new(dir.to_path_buf()).files().into_iter().map(|(p, s)| (p, s, s + HOUR)).collect()
    }
}

/// Total size of all log files (all routers).
pub fn log_storage_bytes(root: &Path) -> u64 {
    fn walk(dir: &Path) -> u64 {
        let Ok(rd) = fs::read_dir(dir) else { return 0 };
        rd.flatten()
            .map(|d| match d.file_type() {
                Ok(t) if t.is_dir() => walk(&d.path()),
                _ => d.metadata().map(|m| m.len()).unwrap_or(0),
            })
            .sum()
    }
    walk(root)
}

/// Deletes the log files (all routers, Logs and System Log) older than the retention period, then
/// the oldest ones until all of them fit in `max_bytes` (0: no limit). Files still being written are
/// kept, so the newest hour of each router always stays.
pub fn prune_all(root: &Path, retention_days: u32, max_bytes: u64) {
    let Ok(rd) = fs::read_dir(root) else { return };
    let now = now_ms();
    let oldest = now - retention_days as i64 * 24 * HOUR;
    let mut kept: Vec<(PathBuf, Millis, Millis, u64)> = Vec::new();
    for d in rd.flatten() {
        let dir = d.path();
        if !dir.is_dir() {
            continue;
        }
        let mut files = LogStore::file_spans(&dir);
        files.extend(super::routerlog::system_log_files(&dir.join("system")));
        for (file, start, end) in files {
            if end < oldest {
                let _ = fs::remove_file(&file);
            } else {
                let size = fs::metadata(&file).map(|m| m.len()).unwrap_or(0);
                kept.push((file, start, end, size));
            }
        }
    }
    if max_bytes == 0 {
        return;
    }
    let mut total: u64 = kept.iter().map(|f| f.3).sum();
    kept.sort_by_key(|f| f.1);
    for (file, _, end, size) in kept {
        if total <= max_bytes {
            break;
        }
        if end > now {
            continue;
        }
        let _ = fs::remove_file(&file);
        total -= size;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(t: Millis, src: &str) -> LogEntry {
        LogEntry { t, kind: LogType::Session, protocol: "tcp".into(), src: src.into(), dst: "1.1.1.1".into(), dst_port: Some(443), start: Some(t - 5000), duration_sec: Some(5.0), tx_bytes: Some(10.0), rx_bytes: Some(20.0), ..Default::default() }
    }

    #[test]
    fn round_trips_through_files() {
        let dir = std::env::temp_dir().join(format!("mv-store-{}", uuid::Uuid::new_v4()));
        let store = LogStore::new(dir.clone());
        let now = now_ms();
        let mut fw = session(now - 1000, "198.51.100.12");
        fw.kind = LogType::Firewall;
        fw.action = LogAction::Drop;
        fw.nat = Some(NatInfo { kind: NatKind::Dstnat, address: "192.168.88.10:443".into() });
        fw.message = Some("line \"quoted\"".into());
        store.add(session(now - 2000, "192.168.88.23"));
        store.add(fw);
        store.flush();
        let files = store.files();
        assert_eq!(files.len(), 1);
        let back = read_file(&files[0].0);
        assert_eq!(back.len(), 2);
        assert_eq!(back[1].action, LogAction::Drop);
        assert_eq!(back[1].nat.as_ref().unwrap().address, "192.168.88.10:443");
        assert_eq!(back[1].message.as_deref(), Some("line \"quoted\""));
        let all: Box<Predicate> = Box::new(|_| true);
        let r = store.query(&*all, 0, now_ms(), 10);
        assert_eq!(r.total, 2);
        assert_eq!(r.entries[0].src, "198.51.100.12");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn reads_legacy_update_lines() {
        let dir = std::env::temp_dir().join(format!("mv-legacy-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let p = dir.join("2026-01-01T10.jsonl");
        fs::write(&p, "{\"i\":1,\"t\":1000,\"k\":\"session\",\"a\":\"accept\",\"p\":\"tcp\",\"s\":\"a\",\"d\":\"b\"}\n{\"u\":1,\"e\":5000,\"du\":4}\n{\"i\":2,\"t\":2000,\"k\":\"session\",\"a\":\"accept\",\"p\":\"tcp\",\"s\":\"a\",\"d\":\"b\"}\n{\"i\":3,").unwrap();
        let back = read_file(&p);
        assert_eq!(back.len(), 1);
        assert_eq!((back[0].start, back[0].t), (Some(1000), 5000));
        let _ = fs::remove_dir_all(dir);
    }
}
