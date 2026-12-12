// The router's own log (System Log), kept by MikroViewer. The router only remembers its last
// 1,000 lines by default, and a firewall rule that logs can fill those in minutes. Every line
// MikroViewer sees is kept here: in memory for the System Log view, and on disk in one file per
// day (logs/<router id>/system/2026-10-29.jsonl) so the history survives a restart.
//
// Firewall lines are already stored as records in Logs, so only the newest of them are kept, in
// memory – a busy rule can't push the other messages out.

use std::collections::BTreeMap;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use chrono::{Datelike, Local, NaiveDate, TimeZone, Utc};
use parking_lot::Mutex;
use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::types::Millis;

pub const OTHER_MAX: usize = 20_000;
pub const FIREWALL_MAX: usize = 2_000;
const DAY: i64 = 24 * 3_600_000;

/// A line from the router's log.
#[derive(Clone, Debug, PartialEq)]
pub struct RouterLogLine {
    /// When it was written (ms).
    pub t: Millis,
    pub topics: Vec<String>,
    pub message: String,
    /// The router's own number for the line (.id) – it starts over when the router reboots.
    pub rid: Option<u64>,
}

#[derive(Clone, Debug)]
pub struct StoredLine {
    pub line: RouterLogLine,
    /// Order in which MikroViewer kept the lines; the System Log view asks for what is newer.
    pub seq: u64,
}

pub fn is_firewall(topics: &[String]) -> bool {
    topics.iter().any(|t| t == "firewall")
}

fn day_key(t: Millis) -> String {
    Utc.timestamp_millis_opt(t).single().map(|d| d.format("%Y-%m-%d").to_string()).unwrap_or_default()
}

/// "*1A2F" → 6703
pub fn router_log_id(id: Option<&String>) -> Option<u64> {
    u64::from_str_radix(id?.trim_start_matches('*'), 16).ok()
}

static CLOCK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^([0-9]{1,2}):([0-9]{2}):([0-9]{2})$").unwrap());
static ISO: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^([0-9]{4})-([0-9]{2})-([0-9]{2}) ([0-9]{1,2}):([0-9]{2}):([0-9]{2})$").unwrap());
static OLD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^([a-z]{3})/([0-9]{2})(?:/([0-9]{4}))? ([0-9]{1,2}):([0-9]{2}):([0-9]{2})$").unwrap());
const MONTHS: [&str; 12] = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];

fn local_ms(y: i32, mo: u32, d: u32, h: u32, mi: u32, s: u32) -> Option<Millis> {
    let date = NaiveDate::from_ymd_opt(y, mo, d)?;
    let dt = date.and_hms_opt(h, mi, s)?;
    Local.from_local_datetime(&dt).earliest().map(|d| d.timestamp_millis())
}

/// The time of a line already in the router's log, from the router's "time" field: "21:42:08" today,
/// "2026-10-28 21:42:08", "oct/28 21:42:08" or "oct/28/2026 21:42:08" earlier. Unknown formats count as now.
pub fn parse_log_time(time: &str, now: Millis) -> Millis {
    let n = |s: &str| s.parse::<u32>().unwrap_or(0);
    let today = crate::format::local(now);
    if let Some(m) = CLOCK.captures(time) {
        if let Some(t) = local_ms(today.year(), today.month(), today.day(), n(&m[1]), n(&m[2]), n(&m[3])) {
            // A time later than now belongs to yesterday (the clocks differ a little, or it's just after midnight).
            return if t > now + 3_600_000 { t - DAY } else { t };
        }
    }
    if let Some(m) = ISO.captures(time) {
        if let Some(t) = local_ms(m[1].parse().unwrap_or(1970), n(&m[2]), n(&m[3]), n(&m[4]), n(&m[5]), n(&m[6])) {
            return t;
        }
    }
    if let Some(m) = OLD.captures(time) {
        if let Some(month) = MONTHS.iter().position(|x| *x == m[1].to_lowercase()) {
            let explicit = m.get(3).map(|y| y.as_str().parse::<i32>().unwrap_or(1970));
            let year = explicit.unwrap_or(today.year());
            let at = |y: i32| local_ms(y, month as u32 + 1, n(&m[2]), n(&m[4]), n(&m[5]), n(&m[6]));
            if let Some(t) = at(year) {
                // Without a year it's this year's date, unless that is still to come.
                if explicit.is_none() && t > now + DAY {
                    return at(year - 1).unwrap_or(t);
                }
                return t;
            }
        }
    }
    now
}

#[derive(Serialize, Deserialize)]
struct FileLine {
    t: f64,
    #[serde(default)]
    tp: String,
    m: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    r: Option<f64>,
}

struct Inner {
    other: Vec<StoredLine>,
    firewall: Vec<StoredLine>,
    seq: u64,
    /// The newest line kept: where the router's log is picked up after (re)connecting.
    last: Option<RouterLogLine>,
    /// The router's number of the newest line, since its last reboot (None: not known).
    last_rid: Option<u64>,
    pending: BTreeMap<String, String>,
}

pub struct RouterLogStore {
    dir: Option<PathBuf>,
    inner: Mutex<Inner>,
    writing: Mutex<()>,
}

impl RouterLogStore {
    /// `dir` None: kept in memory only. The lines from earlier runs are read right away.
    pub fn new(dir: Option<PathBuf>) -> Self {
        let s = RouterLogStore {
            dir,
            inner: Mutex::new(Inner { other: Vec::new(), firewall: Vec::new(), seq: 0, last: None, last_rid: None, pending: BTreeMap::new() }),
            writing: Mutex::new(()),
        };
        s.load();
        s
    }

    /// The lines that were in the router's log when MikroViewer connected. Those it already has are
    /// skipped: by the router's line numbers when the newest kept line is still there, otherwise
    /// (the router rebooted, or its log moved on) by time.
    pub fn add_backlog(&self, lines: Vec<RouterLogLine>) {
        let mut g = self.inner.lock();
        let last = g.last.clone();
        let rids: Vec<u64> = lines.iter().filter_map(|l| l.rid).collect();
        let fresh: Vec<RouterLogLine> = match &last {
            None => lines,
            Some(last) => {
                let anchored = last.rid.is_some() && lines.iter().any(|l| l.rid == last.rid && l.message == last.message);
                if anchored {
                    let r = last.rid.unwrap();
                    lines.into_iter().filter(|l| l.rid.is_some_and(|x| x > r)).collect()
                } else {
                    lines.into_iter().filter(|l| l.t > last.t).collect()
                }
            }
        };
        for l in fresh {
            self.keep(&mut g, l);
        }
        g.last_rid = rids.into_iter().max();
    }

    /// A line the router has just written.
    pub fn add(&self, line: RouterLogLine) {
        let mut g = self.inner.lock();
        if let (Some(rid), Some(last)) = (line.rid, g.last_rid) {
            if rid <= last {
                return;
            }
        }
        if line.rid.is_some() {
            g.last_rid = line.rid;
        }
        self.keep(&mut g, line);
    }

    fn keep(&self, g: &mut Inner, line: RouterLogLine) {
        g.seq += 1;
        g.last = Some(line.clone());
        let fw = is_firewall(&line.topics);
        if !fw {
            if self.dir.is_some() {
                let rec = FileLine { t: line.t as f64, tp: line.topics.join(","), m: line.message.clone(), r: line.rid.map(|r| r as f64) };
                let mut s = serde_json::to_string(&rec).unwrap_or_default();
                s.push('\n');
                g.pending.entry(day_key(line.t)).or_default().push_str(&s);
            }
        }
        let l = StoredLine { line, seq: g.seq };
        if fw {
            g.firewall.push(l);
            if g.firewall.len() > FIREWALL_MAX + FIREWALL_MAX / 10 {
                let cut = g.firewall.len() - FIREWALL_MAX;
                g.firewall.drain(..cut);
            }
        } else {
            g.other.push(l);
            if g.other.len() > OTHER_MAX + OTHER_MAX / 10 {
                let cut = g.other.len() - OTHER_MAX;
                g.other.drain(..cut);
            }
        }
    }

    /// The kept lines newer than `after_seq`, oldest first.
    pub fn since(&self, after_seq: u64) -> Vec<StoredLine> {
        let g = self.inner.lock();
        let pick = |ls: &Vec<StoredLine>| -> Vec<StoredLine> {
            let i = ls.partition_point(|l| l.seq <= after_seq);
            ls[i..].to_vec()
        };
        let mut out = pick(&g.other);
        out.extend(pick(&g.firewall));
        out.sort_by_key(|l| l.seq);
        out
    }

    // ---------- Files ----------

    fn load(&self) {
        let Some(dir) = &self.dir else { return };
        let Ok(rd) = fs::read_dir(dir) else { return };
        let mut names: Vec<String> = rd.flatten().map(|d| d.file_name().to_string_lossy().to_string()).filter(|n| day_file_start(n).is_some()).collect();
        names.sort();
        // Newest days first, until there are enough lines.
        let mut days: Vec<Vec<RouterLogLine>> = Vec::new();
        let mut count = 0;
        for name in names.iter().rev() {
            if count >= OTHER_MAX {
                break;
            }
            let lines = read_day_file(&dir.join(name));
            count += lines.len();
            days.insert(0, lines);
        }
        let mut loaded: Vec<RouterLogLine> = days.into_iter().flatten().collect();
        loaded.sort_by_key(|l| l.t);
        let keep = loaded.split_off(loaded.len().saturating_sub(OTHER_MAX));
        let mut g = self.inner.lock();
        for l in keep {
            g.seq += 1;
            let seq = g.seq;
            g.last = Some(l.clone());
            g.other.push(StoredLine { line: l, seq });
        }
    }

    pub fn flush(&self) {
        let Some(dir) = &self.dir else { return };
        let _w = self.writing.lock();
        let pending = std::mem::take(&mut self.inner.lock().pending);
        if pending.is_empty() {
            return;
        }
        let res = (|| -> std::io::Result<()> {
            fs::create_dir_all(dir)?;
            for (day, lines) in pending {
                let mut f = fs::OpenOptions::new().create(true).append(true).open(dir.join(format!("{day}.jsonl")))?;
                f.write_all(lines.as_bytes())?;
            }
            Ok(())
        })();
        if let Err(err) = res {
            eprintln!("Could not write the system log: {err}");
        }
    }

    /// Forgets everything (the files are deleted together with the rest of the router's logs).
    pub fn clear(&self) {
        let _w = self.writing.lock();
        let mut g = self.inner.lock();
        g.pending.clear();
        g.other.clear();
        g.firewall.clear();
        g.last = None;
        g.last_rid = None;
    }
}

fn read_day_file(path: &Path) -> Vec<RouterLogLine> {
    let Ok(text) = fs::read_to_string(path) else { return Vec::new() };
    text.split('\n')
        .filter(|l| !l.is_empty())
        .filter_map(|l| serde_json::from_str::<FileLine>(l).ok())
        .map(|o| RouterLogLine {
            t: o.t as i64,
            topics: o.tp.split(',').filter(|s| !s.is_empty()).map(str::to_string).collect(),
            message: o.m,
            rid: o.r.map(|r| r as u64),
        })
        .collect()
}

fn day_file_start(name: &str) -> Option<Millis> {
    let key = name.strip_suffix(".jsonl")?;
    let d = NaiveDate::parse_from_str(key, "%Y-%m-%d").ok()?;
    if key.len() != 10 {
        return None;
    }
    Some(d.and_hms_opt(0, 0, 0)?.and_utc().timestamp_millis())
}

/// The system log files of one router, with the time each covers – for pruning.
pub fn system_log_files(dir: &Path) -> Vec<(PathBuf, Millis, Millis)> {
    let Ok(rd) = fs::read_dir(dir) else { return Vec::new() };
    rd.flatten()
        .filter_map(|d| {
            let name = d.file_name().to_string_lossy().to_string();
            day_file_start(&name).map(|s| (d.path(), s, s + DAY))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(t: Millis, msg: &str, rid: u64, fw: bool) -> RouterLogLine {
        RouterLogLine { t, topics: if fw { vec!["firewall".into(), "info".into()] } else { vec!["dhcp".into(), "info".into()] }, message: msg.into(), rid: Some(rid) }
    }

    #[test]
    fn time_formats() {
        let now = local_ms(2026, 10, 29, 12, 0, 0).unwrap();
        assert_eq!(parse_log_time("11:00:00", now), local_ms(2026, 10, 29, 11, 0, 0).unwrap());
        assert_eq!(parse_log_time("23:00:00", now), local_ms(2026, 10, 28, 23, 0, 0).unwrap());
        assert_eq!(parse_log_time("2026-10-28 21:42:08", now), local_ms(2026, 10, 28, 21, 42, 8).unwrap());
        assert_eq!(parse_log_time("oct/28 21:42:08", now), local_ms(2026, 10, 28, 21, 42, 8).unwrap());
        assert_eq!(parse_log_time("dec/28 21:42:08", now), local_ms(2025, 12, 28, 21, 42, 8).unwrap());
        assert_eq!(parse_log_time("oct/28/2024 21:42:08", now), local_ms(2024, 10, 28, 21, 42, 8).unwrap());
        assert_eq!(parse_log_time("garbage", now), now);
    }

    #[test]
    fn dedupes_and_caps_firewall() {
        let s = RouterLogStore::new(None);
        s.add_backlog(vec![line(1, "a", 1, false), line(2, "b", 2, false)]);
        s.add(line(3, "b", 2, false));
        s.add(line(4, "c", 3, false));
        assert_eq!(s.since(0).len(), 3);
        // Reconnect: the backlog repeats what we have.
        s.add_backlog(vec![line(2, "b", 2, false), line(4, "c", 3, false), line(5, "d", 4, false)]);
        let all = s.since(0);
        assert_eq!(all.iter().map(|l| l.line.message.as_str()).collect::<Vec<_>>(), vec!["a", "b", "c", "d"]);
        for i in 0..3000 {
            s.add(line(10 + i, "fw", 10 + i as u64, true));
        }
        let fw = s.since(0).iter().filter(|l| is_firewall(&l.line.topics)).count();
        assert!(fw <= FIREWALL_MAX + FIREWALL_MAX / 10);
        assert_eq!(s.since(0).iter().filter(|l| !is_firewall(&l.line.topics)).count(), 4);
        let last = s.since(0).last().unwrap().seq;
        assert!(s.since(last).is_empty());
    }

    #[test]
    fn persists_across_restart() {
        let dir = std::env::temp_dir().join(format!("mv-syslog-{}", uuid::Uuid::new_v4()));
        let now = crate::types::now_ms();
        {
            let s = RouterLogStore::new(Some(dir.clone()));
            s.add_backlog(vec![line(now - 2000, "kept", 7, false), line(now - 1000, "fw only in memory", 8, true)]);
            s.flush();
        }
        let s = RouterLogStore::new(Some(dir.clone()));
        let all = s.since(0);
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].line.message, "kept");
        assert_eq!(system_log_files(&dir).len(), 1);
        let _ = fs::remove_dir_all(dir);
    }
}
