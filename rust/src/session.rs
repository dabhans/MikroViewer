// One RouterSession per router profile. It keeps the API connection open, polls data in the
// background, reconnects automatically and writes the log: sessions by diffing snapshots of the
// connection table (written when they end), firewall records from the router's log.
//
// What the UI shows is published as a snapshot (`RouterView`) that the UI reads every frame.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use parking_lot::Mutex;
use tokio::runtime::Handle;
use tokio::task::AbortHandle;

use crate::logs::firewall::{describe_match, match_rule, parse_firewall_message, FirewallPacket, MATCH_PROPS};
use crate::logs::routerlog::{parse_log_time, router_log_id, RouterLogLine, RouterLogStore};
use crate::logs::store::LogStore;
use crate::routeros::client::{ApiRecord, ClientOptions, ErrorKind, RosError, RosResult, RouterOSClient};
use crate::routeros::parse::{bool_of, num, opt, parse_duration, parse_health, primary_temperature, split_host_port, strip_prefix};
use crate::types::*;

#[derive(Clone, Debug)]
pub struct SessionCredentials {
    pub host: String,
    pub port: u16,
    pub tls: bool,
    pub username: String,
    pub password: String,
    pub expected_fingerprint: Option<String>,
}

pub trait SessionHost: Send + Sync {
    fn credentials(&self, id: &str) -> Option<SessionCredentials>;
    fn on_fingerprint(&self, id: &str, fingerprint: String);
    /// The router's identity, so a profile without a name can be named after it.
    fn on_identity(&self, id: &str, identity: &str);
    /// Something the UI shows has changed.
    fn changed(&self);
}

const RESOURCE_INTERVAL: u64 = 2000;
const INTERFACE_INTERVAL: u64 = 2000;
const LEASE_INTERVAL: u64 = 10000;
const SLOW_INTERVAL: u64 = 30000;
const HISTORY_LEN: usize = 180; // 6 minutes at 2 s
const IF_HISTORY_LEN: usize = 90; // 3 minutes at 2 s
/// Used when the router can't stream its log.
const LOG_POLL_INTERVAL: u64 = 5000;
/// Above this many entries the connection table is no longer fetched (to spare the router's CPU).
const CONN_ROW_LIMIT: f64 = 20000.0;

const CONN_PROPLIST: &str = ".id,protocol,src-address,dst-address,src-port,dst-port,reply-src-address,reply-dst-address,reply-src-port,reply-dst-port,tcp-state,timeout,orig-bytes,repl-bytes,orig-rate,repl-rate,fasttrack";

fn connection_interval(total: u64) -> u64 {
    if total <= 2000 {
        3000
    } else if total <= 8000 {
        6000
    } else {
        15000
    }
}

fn push_capped<T>(v: &mut Vec<T>, item: T, max: usize) {
    v.push(item);
    if v.len() > max {
        let cut = v.len() - max;
        v.drain(..cut);
    }
}

#[derive(Clone, Debug, PartialEq)]
struct Endpoint {
    ip: String,
    port: Option<u32>,
}

/// RouterOS 7.20+ has separate port fields; older versions write "ip:port" in the address.
fn endpoint(r: &ApiRecord, addr_key: &str, port_key: &str) -> Endpoint {
    let (ip, port) = split_host_port(r.get(addr_key));
    if port.is_none() {
        if let Some(p) = r.get(port_key).filter(|p| !p.is_empty()).and_then(|p| p.parse::<u32>().ok()) {
            return Endpoint { ip, port: Some(p) };
        }
    }
    Endpoint { ip, port }
}

fn format_endpoint(e: &Endpoint) -> String {
    match e.port {
        Some(p) => format!("{}:{p}", e.ip),
        None => e.ip.clone(),
    }
}

fn differs(a: &Endpoint, b: &Endpoint) -> bool {
    !a.ip.is_empty() && (a.ip != b.ip || (a.port.is_some() && b.port.is_some() && a.port != b.port))
}

struct Tracked {
    row: ConnectionRow,
    seen_at: Millis,
    /// Protocol and endpoints – an id reused after a router reboot is a different connection.
    key: String,
    /// It already existed when MikroViewer started watching, so its real start is unknown.
    start_before: bool,
    /// A closed TCP connection stays in the table for a while (time-wait) – it ended when that began.
    closing_at: Option<Millis>,
}

fn end_reason(tr: &Tracked) -> SessionEndReason {
    match tr.row.tcp_state.as_deref() {
        Some("close") => SessionEndReason::Reset,
        Some("fin-wait") | Some("close-wait") | Some("last-ack") | Some("time-wait") => SessionEndReason::Fin,
        _ => SessionEndReason::AgedOut,
    }
}

/// The log record of a connection that has ended. `lost`: it went away while we weren't watching.
fn session_record(tr: &Tracked, lost: bool) -> LogEntry {
    let row = &tr.row;
    let end = tr.closing_at.unwrap_or(tr.seen_at);
    LogEntry {
        t: end,
        kind: LogType::Session,
        action: LogAction::Accept,
        protocol: row.protocol.clone(),
        src: row.src_address.clone(),
        src_port: row.src_port,
        src_name: row.src_name.clone(),
        dst: row.dst_address.clone(),
        dst_port: row.dst_port,
        dst_name: row.dst_name.clone(),
        nat: row.nat.clone(),
        start: Some(row.first_seen),
        start_before: tr.start_before,
        end_reason: Some(if lost { SessionEndReason::Lost } else { end_reason(tr) }),
        duration_sec: Some(((end - row.first_seen) as f64 / 1000.0).max(0.0)),
        approx: lost || tr.start_before,
        tx_bytes: Some(row.tx_bytes),
        rx_bytes: Some(row.rx_bytes),
        ..Default::default()
    }
}

/// A line of the router's log, as the System Log keeps it.
fn log_line(r: &ApiRecord, t: Millis) -> RouterLogLine {
    RouterLogLine {
        t,
        topics: r.get("topics").map(|s| s.split(',').filter(|x| !x.is_empty()).map(str::to_string).collect()).unwrap_or_default(),
        message: r.get("message").cloned().unwrap_or_default(),
        rid: router_log_id(r.get(".id")),
    }
}

#[derive(Clone, Debug, Default)]
pub struct ConnectionsData {
    pub rows: Vec<ConnectionRow>,
    pub total: u64,
    pub throttled: bool,
}

#[derive(Clone, Debug, Default)]
pub struct LeasesData {
    pub rows: Vec<LeaseRow>,
    pub error: Option<String>,
}

/// What the UI shows for one router. Cheap to clone (the big parts are shared).
#[derive(Clone, Default)]
pub struct RouterView {
    pub status: SessionStatus,
    pub summary: RouterSummary,
    pub overview: Option<Arc<OverviewData>>,
    pub connections: Option<Arc<ConnectionsData>>,
    pub leases: Option<Arc<LeasesData>>,
    pub interfaces: Option<Arc<Vec<InterfaceRow>>>,
}

#[derive(Clone, Copy)]
struct Feed {
    kind: FeedKind,
    since: Millis,
    lines: u64,
    unparsed: u64,
    last_at: Option<Millis>,
}

#[derive(Default)]
struct State {
    client: Option<Arc<RouterOSClient>>,
    wanted: bool,
    generation: u64,
    retry_delay: u64,
    tasks: Vec<AbortHandle>,
    retry: Option<AbortHandle>,

    system: Option<SystemInfo>,
    history: Vec<ResourceSample>,
    health: Vec<HealthSensor>,
    no_health: bool,

    connections: Vec<ConnectionRow>,
    conn_total: u64,
    conn_throttled: bool,
    /// Kept across reconnects so a connection that is still open isn't logged twice.
    tracked: HashMap<String, Tracked>,
    /// The next snapshot only records what exists (after connecting) – it opens no sessions.
    conn_baseline: bool,
    no_count_only: bool,
    no_conn_proplist: bool,

    rules: Vec<FirewallRule>,
    no_log_stream: bool,
    last_log_id: i64,
    /// New lines of the router's log wait here while the lines it already had are read.
    log_backlog: Option<Vec<RouterLogLine>>,
    /// What the firewall log has delivered since connecting – shown under Firewall Logging.
    fw_feed: Option<Feed>,

    leases: Vec<LeaseRow>,
    lease_error: Option<String>,
    lease_by_ip: HashMap<String, LeaseRow>,

    interfaces: Vec<InterfaceRow>,
    if_prev: HashMap<String, (f64, f64, Millis)>,
    if_history: HashMap<String, Vec<TrafficPoint>>,
    wan_names: Vec<String>,

    dns_by_ip: HashMap<String, String>,
    router_ips: HashSet<String>,
}

impl State {
    fn name_for_ip(&self, ip: &str, use_dns: bool) -> Option<String> {
        if ip.is_empty() {
            return None;
        }
        if self.router_ips.contains(ip) {
            return Some(match self.system.as_ref().filter(|s| !s.identity.is_empty()) {
                Some(s) => format!("{} (router)", s.identity),
                None => "Router".into(),
            });
        }
        if let Some(l) = self.lease_by_ip.get(ip) {
            return l.comment.clone().or_else(|| l.host_name.clone());
        }
        if use_dns { self.dns_by_ip.get(ip).cloned() } else { None }
    }

    /// A firewall log line as a record: the packet, the rule that logged it and the names of both ends.
    fn firewall_record(&self, packet: &FirewallPacket, message: &str) -> LogEntry {
        let m = match_rule(&self.rules, &packet.chain, packet.prefix.as_deref());
        let mut e = packet.to_entry();
        e.action = m.action;
        e.rule = m.rule;
        e.rule_number = m.rule_number;
        e.src_name = self.name_for_ip(&packet.src, false);
        e.dst_name = self.name_for_ip(&packet.dst, true);
        e.message = Some(message.to_string());
        e
    }

    fn wan_interface(&self) -> Option<String> {
        let mut candidates: Vec<&InterfaceRow> = if !self.wan_names.is_empty() {
            self.interfaces.iter().filter(|i| self.wan_names.contains(&i.name)).collect()
        } else {
            self.interfaces.iter().filter(|i| i.running && !["bridge", "vlan", "loopback"].contains(&i.kind.as_str())).collect()
        };
        candidates.sort_by(|a, b| b.running.cmp(&a.running).then(b.rx_bytes.total_cmp(&a.rx_bytes)));
        candidates.first().map(|i| i.name.clone())
    }
}

#[derive(Clone, Copy)]
enum Poller {
    Leases,
    Slow,
    Interfaces,
    Resource,
    Connections,
    RouterLog,
}

pub struct RouterSession {
    pub id: String,
    host: Arc<dyn SessionHost>,
    log: Arc<LogStore>,
    system_log: Arc<RouterLogStore>,
    rt: Handle,
    st: Mutex<State>,
    view: Mutex<RouterView>,
}

impl RouterSession {
    pub fn new(id: String, host: Arc<dyn SessionHost>, log: Arc<LogStore>, system_log: Arc<RouterLogStore>, rt: Handle) -> Arc<Self> {
        Arc::new(RouterSession {
            id,
            host,
            log,
            system_log,
            rt,
            st: Mutex::new(State { retry_delay: 2000, last_log_id: -1, conn_baseline: true, ..Default::default() }),
            view: Mutex::new(RouterView::default()),
        })
    }

    pub fn view(&self) -> RouterView {
        self.view.lock().clone()
    }

    pub fn status(&self) -> SessionStatus {
        self.view.lock().status.clone()
    }

    pub fn identity(&self) -> Option<String> {
        self.st.lock().system.as_ref().map(|s| s.identity.clone()).filter(|s| !s.is_empty())
    }

    // ---------- Connection ----------

    pub fn connect(self: &Arc<Self>, retry_on_fail: bool) {
        {
            let mut st = self.st.lock();
            st.wanted = true;
            if let Some(r) = st.retry.take() {
                r.abort();
            }
            if st.client.as_ref().is_some_and(|c| !c.is_closed()) {
                return;
            }
        }
        let me = self.clone();
        self.rt.spawn(async move { me.open(retry_on_fail).await });
    }

    pub fn disconnect(&self) {
        let client = {
            let mut st = self.st.lock();
            st.wanted = false;
            st.generation += 1;
            if let Some(r) = st.retry.take() {
                r.abort();
            }
            for t in st.tasks.drain(..) {
                t.abort();
            }
            st.fw_feed = None;
            st.client.take()
        };
        if let Some(c) = client {
            let _g = self.rt.enter();
            c.close();
        }
        self.set_status(SessionStatus::default());
        // Clear the shown data when the connection is closed for good, so no stale numbers are shown.
        self.clear_view();
    }

    fn clear_view(&self) {
        let mut v = self.view.lock();
        v.overview = None;
        v.connections = None;
        v.leases = None;
        v.interfaces = None;
    }

    async fn open(self: Arc<Self>, retry_on_fail: bool) {
        let epoch = {
            let mut st = self.st.lock();
            st.generation += 1;
            st.generation
        };
        let current = self.status();
        if current.state == SessionState::Reconnecting {
            self.set_status(SessionStatus { next_retry_at: None, ..current });
        } else {
            self.set_status(SessionStatus { state: SessionState::Connecting, ..Default::default() });
        }
        let Some(creds) = self.host.credentials(&self.id) else {
            self.set_status(SessionStatus { state: SessionState::Error, error: Some("The router profile no longer exists".into()), ..Default::default() });
            return;
        };
        let mut opts = ClientOptions::new(&creds.host, creds.port, creds.tls, &creds.username, &creds.password);
        opts.expected_fingerprint = creds.expected_fingerprint.clone();
        let result = async {
            let client = Arc::new(RouterOSClient::connect(opts).await?);
            {
                let st = self.st.lock();
                if epoch != st.generation || !st.wanted {
                    client.close();
                    return Ok(None);
                }
            }
            if let (Some(fp), None) = (&client.fingerprint, &creds.expected_fingerprint) {
                self.host.on_fingerprint(&self.id, fp.clone());
            }
            {
                let mut st = self.st.lock();
                st.client = Some(client.clone());
                st.retry_delay = 2000;
                st.conn_baseline = true;
                st.if_prev.clear();
            }
            // Notice when the connection drops.
            let me = self.clone();
            let c2 = client.clone();
            let watcher = self.rt.spawn(async move {
                let err = c2.closed().await;
                me.on_lost(epoch, err);
            });
            self.st.lock().tasks.push(watcher.abort_handle());
            match self.load_system(&client).await {
                Ok(()) => {
                    if let Some(identity) = self.identity() {
                        self.host.on_identity(&self.id, &identity);
                    }
                }
                Err(e) if client.is_closed() => return Err(e),
                Err(_) => {}
            }
            Ok::<_, RosError>(Some(client))
        }
        .await;
        if epoch != self.st.lock().generation {
            return;
        }
        match result {
            Ok(None) => {}
            Ok(Some(_)) => {
                self.set_status(SessionStatus { state: SessionState::Connected, connected_at: Some(now_ms()), ..Default::default() });
                self.start_loops(epoch);
            }
            Err(e) => {
                let wanted = {
                    let mut st = self.st.lock();
                    st.client = None;
                    st.wanted
                };
                let transient = matches!(e.kind, ErrorKind::Network | ErrorKind::Timeout | ErrorKind::Fatal);
                if retry_on_fail && transient && wanted {
                    self.schedule_retry(e.message);
                } else {
                    self.st.lock().wanted = false;
                    self.set_status(SessionStatus { state: SessionState::Error, error: Some(e.message), ..Default::default() });
                }
            }
        }
    }

    fn on_lost(self: &Arc<Self>, epoch: u64, err: RosError) {
        let wanted = {
            let mut st = self.st.lock();
            if epoch != st.generation {
                return;
            }
            for t in st.tasks.drain(..) {
                t.abort();
            }
            st.client = None;
            st.fw_feed = None;
            st.wanted
        };
        if wanted {
            self.schedule_retry(err.message);
        } else {
            self.set_status(SessionStatus::default());
            self.clear_view();
        }
    }

    fn schedule_retry(self: &Arc<Self>, message: String) {
        let delay = {
            let mut st = self.st.lock();
            let d = st.retry_delay;
            st.retry_delay = (st.retry_delay * 2).min(30000);
            d
        };
        self.set_status(SessionStatus {
            state: SessionState::Reconnecting,
            error: Some(message),
            next_retry_at: Some(now_ms() + delay as i64),
            connected_at: None,
        });
        let me = self.clone();
        let h = self.rt.spawn(async move {
            tokio::time::sleep(Duration::from_millis(delay)).await;
            me.open(true).await;
        });
        let mut st = self.st.lock();
        if let Some(old) = st.retry.replace(h.abort_handle()) {
            old.abort();
        }
    }

    fn set_status(&self, status: SessionStatus) {
        self.view.lock().status = status;
        self.host.changed();
    }

    // ---------- Polling ----------

    fn start_loops(self: &Arc<Self>, epoch: u64) {
        for p in [Poller::Leases, Poller::Slow, Poller::Interfaces, Poller::Resource, Poller::Connections] {
            self.spawn_loop(epoch, p);
        }
        let client = self.st.lock().client.clone();
        if let Some(c) = client {
            let me = self.clone();
            let h = self.rt.spawn(async move { me.read_log_backlog(c, epoch).await });
            self.st.lock().tasks.push(h.abort_handle());
        }
        self.start_firewall_log(epoch);
    }

    fn interval(&self, p: Poller) -> u64 {
        match p {
            Poller::Leases => LEASE_INTERVAL,
            Poller::Slow => SLOW_INTERVAL,
            Poller::Interfaces => INTERFACE_INTERVAL,
            Poller::Resource => RESOURCE_INTERVAL,
            Poller::RouterLog => LOG_POLL_INTERVAL,
            Poller::Connections => {
                let st = self.st.lock();
                if st.conn_throttled { 10000 } else { connection_interval(st.conn_total) }
            }
        }
    }

    fn spawn_loop(self: &Arc<Self>, epoch: u64, p: Poller) {
        let me = self.clone();
        let h = self.rt.spawn(async move {
            loop {
                let c = {
                    let st = me.st.lock();
                    if epoch != st.generation {
                        return;
                    }
                    match &st.client {
                        Some(c) if !c.is_closed() => c.clone(),
                        _ => return,
                    }
                };
                let res = match p {
                    Poller::Leases => me.poll_leases(&c).await,
                    Poller::Slow => me.poll_slow(&c).await,
                    Poller::Interfaces => me.poll_interfaces(&c).await,
                    Poller::Resource => me.poll_resource(&c).await,
                    Poller::Connections => me.poll_connections(&c).await,
                    Poller::RouterLog => me.poll_router_log(&c).await,
                };
                if let Err(e) = res {
                    if c.is_closed() {
                        return;
                    }
                    eprintln!("[{}] {}", me.id, e.message);
                }
                if epoch != me.st.lock().generation {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(me.interval(p))).await;
            }
        });
        self.st.lock().tasks.push(h.abort_handle());
    }

    /// The lines already in the router's log: those written while MikroViewer wasn't watching.
    async fn read_log_backlog(self: Arc<Self>, c: Arc<RouterOSClient>, epoch: u64) {
        self.st.lock().log_backlog = Some(Vec::new());
        match c.print_all("/log").await {
            Ok(recs) => {
                if epoch == self.st.lock().generation {
                    let now = now_ms();
                    let lines = recs
                        .iter()
                        .filter(|r| !r.contains_key(".dead"))
                        .map(|r| log_line(r, parse_log_time(r.get("time").map(String::as_str).unwrap_or(""), now)))
                        .collect();
                    self.system_log.add_backlog(lines);
                }
            }
            Err(e) => {
                if !c.is_closed() {
                    eprintln!("[{}] {}", self.id, e.message);
                }
            }
        }
        let waiting = {
            let mut st = self.st.lock();
            if epoch != st.generation {
                return;
            }
            st.log_backlog.take().unwrap_or_default()
        };
        for l in waiting {
            self.system_log.add(l);
        }
    }

    /// New lines in the router's log arrive as a stream; older routers that can't stream are polled.
    fn start_firewall_log(self: &Arc<Self>, epoch: u64) {
        let (c, poll) = {
            let mut st = self.st.lock();
            let Some(c) = st.client.clone() else { return };
            let counts = st.fw_feed.unwrap_or(Feed { kind: FeedKind::Stream, since: 0, lines: 0, unparsed: 0, last_at: None });
            let poll = st.no_log_stream;
            if poll {
                st.last_log_id = -1;
            }
            st.fw_feed = Some(Feed { kind: if poll { FeedKind::Poll } else { FeedKind::Stream }, since: now_ms(), ..counts });
            (c, poll)
        };
        if poll {
            self.spawn_loop(epoch, Poller::RouterLog);
            return;
        }
        let me = self.clone();
        let h = self.rt.spawn(async move {
            let mut s = c.stream(&["/log/print", "=follow-only="]);
            while let Some(r) = s.records.recv().await {
                me.on_router_log(&r);
            }
            let res = s.done.await;
            // A router that doesn't know follow-only either refuses it or prints once and stops.
            let fall_back = match res {
                Ok(Ok(_)) => true,
                Ok(Err(e)) => e.is_trap(),
                Err(_) => false,
            };
            if fall_back && epoch == me.st.lock().generation && !c.is_closed() {
                me.st.lock().no_log_stream = true;
                me.start_firewall_log(epoch);
            }
        });
        self.st.lock().tasks.push(h.abort_handle());
    }

    async fn poll_router_log(&self, c: &RouterOSClient) -> RosResult<()> {
        let recs = c.print_all("/log").await?;
        let id_of = |r: &ApiRecord| router_log_id(r.get(".id")).map(|v| v as i64).unwrap_or(0);
        let max = recs.iter().map(id_of).max().unwrap_or(-1).max(-1);
        let last = self.st.lock().last_log_id;
        // The first poll only marks where we are. Ids start over when the router reboots.
        if last >= 0 && max >= last {
            for r in recs.iter().filter(|r| id_of(r) > last) {
                self.on_router_log(r);
            }
        }
        self.st.lock().last_log_id = max;
        Ok(())
    }

    fn on_router_log(&self, r: &ApiRecord) {
        if r.contains_key(".dead") {
            return;
        }
        let t = now_ms();
        let line = log_line(r, t);
        let is_fw = line.topics.iter().any(|x| x == "firewall");
        let message = line.message.clone();
        let record = {
            let mut st = self.st.lock();
            let line = match &mut st.log_backlog {
                Some(b) => {
                    b.push(line);
                    None
                }
                None => Some(line),
            };
            if let Some(l) = line {
                drop(st);
                self.system_log.add(l);
                st = self.st.lock();
            }
            if !is_fw {
                return;
            }
            let packet = parse_firewall_message(&message);
            if let Some(f) = &mut st.fw_feed {
                f.lines += 1;
                f.last_at = Some(t);
                if packet.is_none() {
                    f.unparsed += 1;
                }
            }
            match packet {
                None => LogEntry { t, kind: LogType::Firewall, action: LogAction::Log, message: Some(message.clone()), ..Default::default() },
                Some(p) => {
                    let mut e = st.firewall_record(&p, &message);
                    e.t = t;
                    e
                }
            }
        };
        self.log.add(record);
    }

    async fn load_system(&self, c: &RouterOSClient) -> RosResult<()> {
        let (ident, res, rb) = tokio::join!(c.print_all("/system/identity"), c.print_all("/system/resource"), c.print_all("/system/routerboard"));
        let (ident, res) = (ident?, res?);
        let rb = rb.unwrap_or_default();
        let empty = ApiRecord::new();
        let r = res.first().unwrap_or(&empty);
        let b = rb.first().unwrap_or(&empty);
        let s = |k: &str| r.get(k).cloned().unwrap_or_default();
        self.st.lock().system = Some(SystemInfo {
            identity: ident.first().and_then(|i| i.get("name").cloned()).unwrap_or_default(),
            board_name: s("board-name"),
            model: b.get("model").cloned(),
            serial_number: b.get("serial-number").cloned(),
            firmware: b.get("current-firmware").cloned(),
            version: s("version"),
            architecture: s("architecture-name"),
            cpu: s("cpu"),
            cpu_count: num(r.get("cpu-count"), 1.0),
            cpu_frequency_mhz: num(r.get("cpu-frequency"), 0.0),
        });
        Ok(())
    }

    async fn poll_resource(&self, c: &RouterOSClient) -> RosResult<()> {
        let no_health = self.st.lock().no_health;
        let (res, health) = tokio::join!(c.print_all("/system/resource"), async {
            if no_health {
                return Vec::new();
            }
            match c.print_all("/system/health").await {
                Ok(v) => v,
                Err(e) => {
                    if e.is_trap() {
                        self.st.lock().no_health = true;
                    }
                    Vec::new()
                }
            }
        });
        let res = res?;
        let empty = ApiRecord::new();
        let r = res.first().unwrap_or(&empty);
        let health = parse_health(&health);
        let mem_total = num(r.get("total-memory"), 0.0);
        let disk_total = num(r.get("total-hdd-space"), 0.0);
        let sample = ResourceSample {
            t: now_ms(),
            cpu_load: num(r.get("cpu-load"), 0.0),
            mem_total,
            mem_used: mem_total - num(r.get("free-memory"), 0.0),
            disk_total,
            disk_used: disk_total - num(r.get("free-hdd-space"), 0.0),
            uptime_sec: parse_duration(r.get("uptime")),
            temperature: primary_temperature(&health),
        };
        {
            let mut st = self.st.lock();
            st.health = health;
            if let (Some(sys), Some(v)) = (st.system.as_mut(), r.get("version").filter(|v| !v.is_empty())) {
                sys.version = v.clone();
            }
            push_capped(&mut st.history, sample, HISTORY_LEN);
        }
        self.publish_summary();
        self.publish_overview();
        Ok(())
    }

    async fn poll_interfaces(&self, c: &RouterOSClient) -> RosResult<()> {
        let recs = c.print_all("/interface").await?;
        let now = now_ms();
        let mut st = self.st.lock();
        let mut seen = HashSet::new();
        let mut rows = Vec::with_capacity(recs.len());
        for r in &recs {
            let name = r.get("name").or(r.get(".id")).cloned().unwrap_or_default();
            seen.insert(name.clone());
            let rx_bytes = num(r.get("rx-byte"), 0.0);
            let tx_bytes = num(r.get("tx-byte"), 0.0);
            let (mut rx_bps, mut tx_bps) = (0.0, 0.0);
            if let Some(&(prx, ptx, pt)) = st.if_prev.get(&name) {
                if now > pt {
                    let dt = (now - pt) as f64 / 1000.0;
                    rx_bps = ((rx_bytes - prx) * 8.0 / dt).max(0.0);
                    tx_bps = ((tx_bytes - ptx) * 8.0 / dt).max(0.0);
                    let hist = st.if_history.entry(name.clone()).or_default();
                    push_capped(hist, TrafficPoint { t: now, rx: rx_bps, tx: tx_bps }, IF_HISTORY_LEN);
                }
            }
            st.if_prev.insert(name.clone(), (rx_bytes, tx_bytes, now));
            rows.push(InterfaceRow {
                id: r.get(".id").cloned().unwrap_or_else(|| name.clone()),
                kind: r.get("type").cloned().unwrap_or_default(),
                running: bool_of(r.get("running")),
                disabled: bool_of(r.get("disabled")),
                comment: opt(r, "comment"),
                mac: opt(r, "mac-address"),
                rx_bps,
                tx_bps,
                rx_bytes,
                tx_bytes,
                is_wan: false,
                history: st.if_history.get(&name).cloned().unwrap_or_default(),
                name,
            });
        }
        st.if_history.retain(|k, _| seen.contains(k));
        st.interfaces = rows;
        let wan = st.wan_interface();
        let names = st.wan_names.clone();
        for i in &mut st.interfaces {
            i.is_wan = names.contains(&i.name) || Some(&i.name) == wan.as_ref();
        }
        let rows = Arc::new(st.interfaces.clone());
        drop(st);
        self.view.lock().interfaces = Some(rows);
        self.host.changed();
        Ok(())
    }

    async fn poll_connections(&self, c: &RouterOSClient) -> RosResult<()> {
        let path = "/ip/firewall/connection";
        let mut total: Option<f64> = None;
        if !self.st.lock().no_count_only {
            match c.command(&[format!("{path}/print"), "=count-only=".into()]).await {
                Ok(r) => total = Some(num(r.done.get("ret"), 0.0)),
                Err(e) if e.is_trap() => self.st.lock().no_count_only = true,
                Err(e) => return Err(e),
            }
        }
        if let Some(t) = total.filter(|t| *t > CONN_ROW_LIMIT) {
            {
                let mut st = self.st.lock();
                if !st.conn_throttled {
                    st.conn_throttled = true;
                    st.conn_baseline = true;
                }
                st.conn_total = t as u64;
                st.connections.clear();
            }
            self.publish_connections();
            return Ok(());
        }

        let recs = self.print_connections(c, path).await?;
        let now = now_ms();
        let mut ended = Vec::new();
        {
            let mut st = self.st.lock();
            st.conn_throttled = false;
            let baseline = st.conn_baseline;
            let mut rows = Vec::with_capacity(recs.len());
            let mut current: HashMap<String, Tracked> = HashMap::with_capacity(recs.len());
            let mut previous = std::mem::take(&mut st.tracked);
            for r in &recs {
                let Some(id) = r.get(".id") else { continue };
                let src = endpoint(r, "src-address", "src-port");
                let dst = endpoint(r, "dst-address", "dst-port");
                let key = format!("{}|{}|{}", r.get("protocol").map(String::as_str).unwrap_or(""), format_endpoint(&src), format_endpoint(&dst));
                let mut prev = previous.remove(id);
                if prev.as_ref().is_some_and(|p| p.key != key) {
                    ended.push(session_record(prev.as_ref().unwrap(), true));
                    prev = None;
                }
                let row = to_connection_row(&st, r, &src, &dst, now, prev.as_ref());
                let closing = matches!(row.tcp_state.as_deref(), Some("time-wait") | Some("close"));
                rows.push(row.clone());
                current.insert(
                    id.clone(),
                    Tracked {
                        row,
                        seen_at: now,
                        key,
                        // Right after connecting, everything in the table was already open.
                        start_before: prev.as_ref().map(|p| p.start_before).unwrap_or(baseline),
                        closing_at: prev.as_ref().and_then(|p| p.closing_at).or(if closing { Some(now) } else { None }),
                    },
                );
            }
            // Gone since the last snapshot: they have ended. Right after (re)connecting we don't know when.
            for (_, prev) in previous {
                ended.push(session_record(&prev, baseline));
            }
            st.tracked = current;
            st.conn_baseline = false;
            st.conn_total = total.map(|t| t as u64).unwrap_or(rows.len() as u64);
            st.connections = rows;
        }
        for e in ended {
            self.log.add(e);
        }
        self.publish_connections();
        Ok(())
    }

    async fn print_connections(&self, c: &RouterOSClient, path: &str) -> RosResult<Vec<ApiRecord>> {
        if self.st.lock().no_conn_proplist {
            return c.print_all(path).await;
        }
        match c.print(path, &[(".proplist", CONN_PROPLIST)], &[]).await {
            Ok(v) => Ok(v),
            Err(e) if e.is_trap() => {
                self.st.lock().no_conn_proplist = true;
                c.print_all(path).await
            }
            Err(e) => Err(e),
        }
    }

    async fn poll_leases(&self, c: &RouterOSClient) -> RosResult<()> {
        let (recs, error) = match c.print_all("/ip/dhcp-server/lease").await {
            Ok(r) => (r, None),
            Err(e) if e.is_trap() => (Vec::new(), Some(e.message)),
            Err(e) => return Err(e),
        };
        let mut by_ip: HashMap<String, LeaseRow> = HashMap::new();
        let rows: Vec<LeaseRow> = recs
            .iter()
            .map(|r| {
                let row = LeaseRow {
                    id: r.get(".id").cloned().unwrap_or_default(),
                    address: opt(r, "active-address").or_else(|| opt(r, "address")).unwrap_or_default(),
                    mac: opt(r, "active-mac-address").or_else(|| opt(r, "mac-address")).unwrap_or_default(),
                    host_name: opt(r, "host-name"),
                    comment: opt(r, "comment"),
                    server: opt(r, "server").or_else(|| opt(r, "active-server")),
                    status: opt(r, "status").unwrap_or_else(|| if bool_of(r.get("disabled")) { "disabled".into() } else { "waiting".into() }),
                    dynamic: bool_of(r.get("dynamic")),
                    disabled: bool_of(r.get("disabled")),
                    blocked: bool_of(r.get("blocked")),
                    expires_after_sec: opt(r, "expires-after").map(|v| parse_duration(Some(&v))),
                    last_seen_sec: opt(r, "last-seen").filter(|v| v != "never").map(|v| parse_duration(Some(&v))),
                    client_id: opt(r, "client-id"),
                };
                if !row.address.is_empty() && (!by_ip.contains_key(&row.address) || row.status == "bound") {
                    by_ip.insert(row.address.clone(), row.clone());
                }
                row
            })
            .collect();
        {
            let mut st = self.st.lock();
            st.lease_by_ip = by_ip;
            st.lease_error = error.clone();
            st.leases = rows.clone();
        }
        self.view.lock().leases = Some(Arc::new(LeasesData { rows, error }));
        self.host.changed();
        Ok(())
    }

    /// Slow lookups: DNS cache (domain names), the router's own IPs, identity, WAN interface and firewall rules.
    async fn poll_slow(&self, c: &RouterOSClient) -> RosResult<()> {
        let (dns, addrs, ident, members, _) = tokio::join!(
            async {
                match c.print_all("/ip/dns/cache/all").await {
                    Ok(v) => v,
                    Err(_) => c.print_all("/ip/dns/cache").await.unwrap_or_default(),
                }
            },
            async { c.print_all("/ip/address").await.unwrap_or_default() },
            async { c.print_all("/system/identity").await.unwrap_or_default() },
            async { c.print_all("/interface/list/member").await.unwrap_or_default() },
            self.load_rules(c)
        );

        // DNS: A records give ip → name. CNAME chains are followed backwards so we show
        // "www.youtube.com" rather than e.g. "youtube-ui.l.google.com".
        let mut alias_of: HashMap<String, String> = HashMap::new();
        let mut by_ip: HashMap<String, String> = HashMap::new();
        for r in &dns {
            let kind = r.get("type").map(|t| t.to_uppercase()).unwrap_or_else(|| "A".into());
            let (Some(name), Some(data)) = (opt(r, "name"), opt(r, "data").or_else(|| opt(r, "address"))) else { continue };
            if kind == "CNAME" {
                alias_of.insert(data.trim_end_matches('.').to_string(), name);
            } else if (kind == "A" || kind == "AAAA") && !by_ip.contains_key(&data) {
                by_ip.insert(data, name);
            }
        }
        for name in by_ip.values_mut() {
            for _ in 0..6 {
                match alias_of.get(name.as_str()) {
                    Some(a) => *name = a.clone(),
                    None => break,
                }
            }
        }
        let identity = ident.first().and_then(|i| opt(i, "name"));
        let mut wan: Vec<String> = members
            .iter()
            .filter(|m| m.get("list").is_some_and(|l| l.to_uppercase() == "WAN") && !bool_of(m.get("disabled")))
            .filter_map(|m| opt(m, "interface"))
            .collect();
        if wan.is_empty() {
            let routes = c.print("/ip/route", &[], &["?dst-address=0.0.0.0/0"]).await.unwrap_or_default();
            let active = routes.iter().find(|r| bool_of(r.get("active"))).or(routes.first());
            if let Some(a) = active {
                // RouterOS 7: immediate-gw="1.2.3.4%ether1". RouterOS 6: gateway-status="1.2.3.4 reachable via ether1".
                let via = a
                    .get("immediate-gw")
                    .or(a.get("immediate-gateway"))
                    .and_then(|g| g.split('%').nth(1).map(str::to_string))
                    .or_else(|| a.get("gateway-status").and_then(|g| g.split_whitespace().skip_while(|w| *w != "via").nth(1).map(str::to_string)))
                    .or_else(|| {
                        let gw = a.get("gateway")?;
                        self.st.lock().interfaces.iter().any(|i| &i.name == gw).then(|| gw.clone())
                    });
                if let Some(v) = via {
                    wan = vec![v];
                }
            }
        }
        let identity_changed = {
            let mut st = self.st.lock();
            st.dns_by_ip = by_ip;
            st.router_ips = addrs.iter().map(|a| strip_prefix(a.get("address"))).filter(|a| !a.is_empty()).collect();
            st.wan_names = wan.into_iter().filter(|w| !w.is_empty()).collect();
            match (identity, st.system.as_mut()) {
                (Some(id), Some(sys)) if id != sys.identity => {
                    sys.identity = id;
                    true
                }
                _ => false,
            }
        };
        if identity_changed {
            self.publish_summary();
        }
        Ok(())
    }

    /// The firewall rules tell which action and rule a logged packet belongs to.
    async fn load_rules(&self, c: &RouterOSClient) {
        let mut props = vec![".id", "chain", "action", "log", "log-prefix", "comment", "disabled", "dynamic", "packets"];
        props.extend(MATCH_PROPS);
        let proplist = props.join(",");
        let paths: Vec<String> = RuleTable::ALL.iter().map(|t| format!("/ip/firewall/{}", t.as_str())).collect();
        let args = [(".proplist", proplist.as_str())];
        let (a, b, cc, d) = tokio::join!(
            c.print(&paths[0], &args, &[]),
            c.print(&paths[1], &args, &[]),
            c.print(&paths[2], &args, &[]),
            c.print(&paths[3], &args, &[])
        );
        let tables = [a.ok(), b.ok(), cc.ok(), d.ok()];
        if tables.iter().all(Option::is_none) {
            return;
        }
        let mut rules = Vec::new();
        for (ti, recs) in tables.into_iter().enumerate() {
            for (index, r) in recs.unwrap_or_default().iter().enumerate() {
                rules.push(FirewallRule {
                    table: RuleTable::ALL[ti],
                    id: r.get(".id").cloned().unwrap_or_default(),
                    index,
                    chain: r.get("chain").cloned().unwrap_or_default(),
                    action: r.get("action").cloned().unwrap_or_default(),
                    prefix: r.get("log-prefix").cloned().unwrap_or_default(),
                    comment: opt(r, "comment"),
                    matches: describe_match(r),
                    log: bool_of(r.get("log")),
                    disabled: bool_of(r.get("disabled")),
                    dynamic: bool_of(r.get("dynamic")),
                    packets: r.get("packets").map(|p| num(Some(p), 0.0)),
                });
            }
        }
        self.st.lock().rules = rules;
    }

    /// For Firewall Logging: is the log arriving, and which filter and raw rules log.
    pub async fn firewall_status(self: Arc<Self>) -> FirewallLogStatus {
        let c = self.st.lock().client.clone();
        let connected = c.as_ref().is_some_and(|c| !c.is_closed()) && self.status().state == SessionState::Connected;
        if connected {
            self.load_rules(c.as_ref().unwrap()).await;
        }
        let st = self.st.lock();
        let feed = st.fw_feed;
        FirewallLogStatus {
            connected,
            feed: feed.map(|f| f.kind),
            since: feed.map(|f| f.since),
            lines: feed.map(|f| f.lines).unwrap_or(0),
            unparsed: feed.map(|f| f.unparsed).unwrap_or(0),
            last_at: feed.and_then(|f| f.last_at),
            rules: st
                .rules
                .iter()
                .filter(|r| r.table == RuleTable::Filter || r.table == RuleTable::Raw)
                .map(|r| FirewallRule { log: r.log || r.action == "log", ..r.clone() })
                .collect(),
        }
    }

    // ---------- Snapshots for the UI ----------

    fn publish_summary(&self) {
        let summary = {
            let st = self.st.lock();
            let last = st.history.last();
            RouterSummary {
                identity: st.system.as_ref().map(|s| s.identity.clone()).filter(|s| !s.is_empty()),
                cpu_load: last.map(|l| l.cpu_load),
                mem_percent: last.filter(|l| l.mem_total > 0.0).map(|l| l.mem_used / l.mem_total * 100.0),
                temperature: last.and_then(|l| l.temperature),
                connections: Some(st.conn_total),
            }
        };
        self.view.lock().summary = summary;
        self.host.changed();
    }

    fn publish_overview(&self) {
        let data = {
            let st = self.st.lock();
            let wan = st.wan_interface();
            OverviewData {
                system: st.system.clone(),
                history: st.history.clone(),
                health: st.health.clone(),
                wan: wan.map(|w| {
                    let h = st.if_history.get(&w).cloned().unwrap_or_default();
                    (w, h)
                }),
                counts: OverviewCounts {
                    connections: st.conn_total,
                    leases_bound: st.leases.iter().filter(|l| l.status == "bound").count(),
                    leases_total: st.leases.len(),
                    interfaces_up: st.interfaces.iter().filter(|i| i.running && !i.disabled).count(),
                    interfaces_total: st.interfaces.len(),
                },
            }
        };
        self.view.lock().overview = Some(Arc::new(data));
        self.host.changed();
    }

    fn publish_connections(&self) {
        let data = {
            let st = self.st.lock();
            ConnectionsData { rows: st.connections.clone(), total: st.conn_total, throttled: st.conn_throttled }
        };
        self.view.lock().connections = Some(Arc::new(data));
        self.host.changed();
    }

    // ---------- Requests from the UI ----------

    /// The router's log as MikroViewer has kept it – the lines after `after_seq`, oldest first. Works offline too.
    pub fn router_log(&self, after_seq: u64) -> Vec<RouterLogEntry> {
        let lines = self.system_log.since(after_seq);
        let st = self.st.lock();
        lines
            .into_iter()
            .map(|l| {
                let firewall = if l.line.topics.iter().any(|t| t == "firewall") {
                    parse_firewall_message(&l.line.message).map(|p| st.firewall_record(&p, &l.line.message))
                } else {
                    None
                };
                RouterLogEntry { id: l.seq, t: l.line.t, topics: l.line.topics, message: l.line.message, firewall }
            })
            .collect()
    }
}

fn to_connection_row(st: &State, r: &ApiRecord, src: &Endpoint, dst: &Endpoint, now: Millis, prev: Option<&Tracked>) -> ConnectionRow {
    let reply_src = endpoint(r, "reply-src-address", "reply-src-port");
    let reply_dst = endpoint(r, "reply-dst-address", "reply-dst-port");
    let nat = if differs(&reply_src, dst) {
        Some(NatInfo { kind: NatKind::Dstnat, address: format_endpoint(&reply_src) })
    } else if differs(&reply_dst, src) {
        Some(NatInfo { kind: NatKind::Srcnat, address: format_endpoint(&reply_dst) })
    } else {
        None
    };
    let tx_bytes = num(r.get("orig-bytes"), 0.0);
    let rx_bytes = num(r.get("repl-bytes"), 0.0);
    // After a long gap (reconnect) the router's own rate is closer to the truth than an average.
    let (tx_bps, rx_bps) = match prev {
        Some(p) if now > p.seen_at && now - p.seen_at < 30000 && (r.contains_key("orig-bytes") || r.contains_key("repl-bytes")) => {
            let dt = (now - p.seen_at) as f64 / 1000.0;
            (((tx_bytes - p.row.tx_bytes) * 8.0 / dt).max(0.0), ((rx_bytes - p.row.rx_bytes) * 8.0 / dt).max(0.0))
        }
        _ => (num(r.get("orig-rate"), 0.0), num(r.get("repl-rate"), 0.0)),
    };
    ConnectionRow {
        id: r.get(".id").cloned().unwrap_or_default(),
        protocol: r.get("protocol").cloned().unwrap_or_default(),
        src_address: src.ip.clone(),
        src_port: src.port,
        dst_address: dst.ip.clone(),
        dst_port: dst.port,
        src_name: st.name_for_ip(&src.ip, false),
        dst_name: st.name_for_ip(&dst.ip, true),
        nat,
        tcp_state: opt(r, "tcp-state"),
        timeout_sec: parse_duration(r.get("timeout")),
        tx_bytes,
        rx_bytes,
        tx_bps,
        rx_bps,
        fasttrack: bool_of(r.get("fasttrack")),
        first_seen: prev.map(|p| p.row.first_seen).unwrap_or(now),
    }
}

/// One-off connection for "Test connection" in the router dialog.
pub async fn test_connection(creds: SessionCredentials) -> TestResult {
    let mut opts = ClientOptions::new(&creds.host, creds.port, creds.tls, &creds.username, &creds.password);
    opts.connect_timeout = Duration::from_secs(6);
    opts.command_timeout = Duration::from_secs(8);
    opts.expected_fingerprint = creds.expected_fingerprint;
    let client = match RouterOSClient::connect(opts).await {
        Ok(c) => c,
        Err(e) => return TestResult { ok: false, error: Some(e.message), ..Default::default() },
    };
    let (ident, res) = tokio::join!(client.print_all("/system/identity"), client.print_all("/system/resource"));
    client.close();
    match (ident, res) {
        (Ok(i), Ok(r)) => TestResult {
            ok: true,
            identity: i.first().and_then(|x| x.get("name").cloned()),
            version: r.first().and_then(|x| x.get("version").cloned()),
            board: r.first().and_then(|x| x.get("board-name").cloned()),
            error: None,
        },
        (Err(e), _) | (_, Err(e)) => TestResult { ok: false, error: Some(e.message), ..Default::default() },
    }
}
