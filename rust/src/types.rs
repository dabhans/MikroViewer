// Data types shared by the router sessions, the log stores and the UI.

use serde::{Deserialize, Serialize};

/// Milliseconds since 1970 (like JavaScript's Date.now()).
pub type Millis = i64;

pub fn now_ms() -> Millis {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[derive(Clone, Debug, PartialEq)]
pub struct RouterProfile {
    pub id: String,
    pub name: String,
    pub host: String,
    pub port: u16,
    pub username: String,
    pub use_tls: bool,
    pub auto_connect: bool,
    pub has_password: bool,
    pub tls_fingerprint: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct ProfileInput {
    pub id: Option<String>,
    pub name: String,
    pub host: String,
    pub port: u32,
    pub username: String,
    /// None = keep the stored password.
    pub password: Option<String>,
    pub use_tls: bool,
    pub auto_connect: bool,
    /// Forget the stored TLS certificate (after the router got a new one).
    pub reset_fingerprint: bool,
}

#[derive(Clone, Debug, Default)]
pub struct TestResult {
    pub ok: bool,
    pub identity: Option<String>,
    pub version: Option<String>,
    pub board: Option<String>,
    pub error: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionState {
    Disconnected,
    Connecting,
    Connected,
    Reconnecting,
    Error,
}

impl SessionState {
    pub fn label(self) -> &'static str {
        match self {
            SessionState::Connected => "Connected",
            SessionState::Connecting => "Connecting…",
            SessionState::Reconnecting => "Reconnecting…",
            SessionState::Disconnected => "Disconnected",
            SessionState::Error => "Error",
        }
    }
}

#[derive(Clone, Debug)]
pub struct SessionStatus {
    pub state: SessionState,
    pub error: Option<String>,
    pub connected_at: Option<Millis>,
    pub next_retry_at: Option<Millis>,
}

impl Default for SessionStatus {
    fn default() -> Self {
        SessionStatus { state: SessionState::Disconnected, error: None, connected_at: None, next_retry_at: None }
    }
}

#[derive(Clone, Debug, Default)]
pub struct SystemInfo {
    pub identity: String,
    pub board_name: String,
    pub model: Option<String>,
    pub serial_number: Option<String>,
    pub firmware: Option<String>,
    pub version: String,
    pub architecture: String,
    pub cpu: String,
    pub cpu_count: f64,
    pub cpu_frequency_mhz: f64,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct ResourceSample {
    pub t: Millis,
    pub cpu_load: f64,
    pub mem_used: f64,
    pub mem_total: f64,
    pub disk_used: f64,
    pub disk_total: f64,
    pub uptime_sec: f64,
    pub temperature: Option<f64>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum SensorValue {
    Num(f64),
    Text(String),
}

#[derive(Clone, Debug)]
pub struct HealthSensor {
    pub name: String,
    pub label: String,
    pub value: SensorValue,
    pub unit: String,
}

/// Lightweight summary for every connected router (used in the device list).
#[derive(Clone, Debug, Default)]
pub struct RouterSummary {
    pub identity: Option<String>,
    pub cpu_load: Option<f64>,
    pub mem_percent: Option<f64>,
    pub temperature: Option<f64>,
    pub connections: Option<u64>,
}

/// Traffic in bits per second. rx = into the interface, tx = out of it.
#[derive(Clone, Copy, Debug, Default)]
pub struct TrafficPoint {
    pub t: Millis,
    pub rx: f64,
    pub tx: f64,
}

#[derive(Clone, Debug, Default)]
pub struct InterfaceRow {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub running: bool,
    pub disabled: bool,
    pub comment: Option<String>,
    pub mac: Option<String>,
    pub rx_bps: f64,
    pub tx_bps: f64,
    pub rx_bytes: f64,
    pub tx_bytes: f64,
    pub is_wan: bool,
    pub history: Vec<TrafficPoint>,
}

#[derive(Clone, Debug, Default)]
pub struct OverviewCounts {
    pub connections: u64,
    pub leases_bound: usize,
    pub leases_total: usize,
    pub interfaces_up: usize,
    pub interfaces_total: usize,
}

#[derive(Clone, Debug, Default)]
pub struct OverviewData {
    pub system: Option<SystemInfo>,
    pub history: Vec<ResourceSample>,
    pub health: Vec<HealthSensor>,
    pub wan: Option<(String, Vec<TrafficPoint>)>,
    pub counts: OverviewCounts,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NatKind {
    Srcnat,
    Dstnat,
}

impl NatKind {
    pub fn as_str(self) -> &'static str {
        match self {
            NatKind::Srcnat => "srcnat",
            NatKind::Dstnat => "dstnat",
        }
    }
}

/// srcnat: the public address used outbound. dstnat: the internal target (port forward).
#[derive(Clone, Debug, PartialEq)]
pub struct NatInfo {
    pub kind: NatKind,
    pub address: String,
}

#[derive(Clone, Debug, Default)]
pub struct ConnectionRow {
    pub id: String,
    pub protocol: String,
    pub src_address: String,
    pub src_port: Option<u32>,
    pub dst_address: String,
    pub dst_port: Option<u32>,
    pub src_name: Option<String>,
    pub dst_name: Option<String>,
    pub nat: Option<NatInfo>,
    pub tcp_state: Option<String>,
    pub timeout_sec: f64,
    /// Bytes sent from the source to the destination.
    pub tx_bytes: f64,
    /// Bytes sent from the destination back to the source.
    pub rx_bytes: f64,
    pub tx_bps: f64,
    pub rx_bps: f64,
    pub fasttrack: bool,
    pub first_seen: Millis,
}

// ---------- Logs ----------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum LogType {
    #[default]
    Session,
    Firewall,
}

impl LogType {
    pub fn as_str(self) -> &'static str {
        match self {
            LogType::Session => "session",
            LogType::Firewall => "firewall",
        }
    }
    pub fn parse(s: &str) -> Option<LogType> {
        match s {
            "session" => Some(LogType::Session),
            "firewall" => Some(LogType::Firewall),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum LogAction {
    #[default]
    Accept,
    Drop,
    Reject,
    Nat,
    Log,
}

impl LogAction {
    pub fn as_str(self) -> &'static str {
        match self {
            LogAction::Accept => "accept",
            LogAction::Drop => "drop",
            LogAction::Reject => "reject",
            LogAction::Nat => "nat",
            LogAction::Log => "log",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            LogAction::Accept => "Accept",
            LogAction::Drop => "Drop",
            LogAction::Reject => "Reject",
            LogAction::Nat => "NAT",
            LogAction::Log => "Log",
        }
    }
    pub fn parse(s: &str) -> Option<LogAction> {
        Some(match s {
            "accept" => LogAction::Accept,
            "drop" => LogAction::Drop,
            "reject" => LogAction::Reject,
            "nat" => LogAction::Nat,
            "log" => LogAction::Log,
            _ => return None,
        })
    }
    pub fn blocked(self) -> bool {
        matches!(self, LogAction::Drop | LogAction::Reject)
    }
}

/// How a session ended. Lost: it closed while MikroViewer wasn't connected, some time after `t`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionEndReason {
    Fin,
    Reset,
    AgedOut,
    Lost,
}

impl SessionEndReason {
    pub fn as_str(self) -> &'static str {
        match self {
            SessionEndReason::Fin => "fin",
            SessionEndReason::Reset => "reset",
            SessionEndReason::AgedOut => "aged-out",
            SessionEndReason::Lost => "lost",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "fin" => SessionEndReason::Fin,
            "reset" => SessionEndReason::Reset,
            "aged-out" => SessionEndReason::AgedOut,
            "lost" => SessionEndReason::Lost,
            _ => return None,
        })
    }
    pub fn label(self) -> &'static str {
        match self {
            SessionEndReason::Fin => "Closed (TCP FIN)",
            SessionEndReason::Reset => "Reset (TCP RST)",
            SessionEndReason::AgedOut => "Timed out",
            SessionEndReason::Lost => "Unknown – MikroViewer was disconnected",
        }
    }
}

/// One log record. Sessions come from the connection table and are written when the connection
/// closes; firewall records come from rules with logging enabled.
#[derive(Clone, Debug, Default)]
pub struct LogEntry {
    pub id: i64,
    /// When the session ended, or when the packet was logged (ms).
    pub t: Millis,
    pub kind: LogType,
    pub action: LogAction,
    pub protocol: String,
    pub src: String,
    pub src_port: Option<u32>,
    pub src_name: Option<String>,
    pub src_mac: Option<String>,
    pub dst: String,
    pub dst_port: Option<u32>,
    pub dst_name: Option<String>,
    pub nat: Option<NatInfo>,

    // Sessions
    pub start: Option<Millis>,
    /// The connection already existed when MikroViewer started watching.
    pub start_before: bool,
    pub end_reason: Option<SessionEndReason>,
    pub duration_sec: Option<f64>,
    /// The duration is a minimum (the start or the end wasn't seen).
    pub approx: bool,
    pub tx_bytes: Option<f64>,
    pub rx_bytes: Option<f64>,

    // Firewall
    pub chain: Option<String>,
    pub in_interface: Option<String>,
    pub out_interface: Option<String>,
    /// Rule comment, or its log prefix.
    pub rule: Option<String>,
    pub prefix: Option<String>,
    /// e.g. "filter #5"
    pub rule_number: Option<String>,
    pub tcp_flags: Option<String>,
    pub conn_state: Option<String>,
    pub length: Option<u32>,
    pub icmp: Option<String>,
    pub message: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct LogHistogram {
    pub from: Millis,
    pub bucket_ms: i64,
    pub counts: Vec<u32>,
    /// Dropped or rejected per bucket (part of counts).
    pub blocked: Vec<u32>,
}

#[derive(Clone, Debug, Default)]
pub struct LogQueryResult {
    /// Newest first, at most `limit`.
    pub entries: Vec<LogEntry>,
    pub total: usize,
    pub histogram: LogHistogram,
    pub from: Millis,
    pub to: Millis,
    pub took_ms: f64,
    pub error: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RuleTable {
    Filter,
    Raw,
    Nat,
    Mangle,
}

impl RuleTable {
    pub const ALL: [RuleTable; 4] = [RuleTable::Filter, RuleTable::Raw, RuleTable::Nat, RuleTable::Mangle];
    pub fn as_str(self) -> &'static str {
        match self {
            RuleTable::Filter => "filter",
            RuleTable::Raw => "raw",
            RuleTable::Nat => "nat",
            RuleTable::Mangle => "mangle",
        }
    }
}

/// A firewall rule, as read from the router.
#[derive(Clone, Debug)]
pub struct FirewallRule {
    pub table: RuleTable,
    /// RouterOS internal id, e.g. "*1A".
    pub id: String,
    /// Position in the table, as RouterOS numbers them.
    pub index: usize,
    pub chain: String,
    pub action: String,
    pub prefix: String,
    pub comment: Option<String>,
    /// What the rule matches, for rules without a comment.
    pub matches: String,
    pub log: bool,
    pub disabled: bool,
    pub dynamic: bool,
    pub packets: Option<f64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FeedKind {
    Stream,
    Poll,
}

#[derive(Clone, Debug, Default)]
pub struct FirewallLogStatus {
    pub connected: bool,
    pub feed: Option<FeedKind>,
    pub since: Option<Millis>,
    pub lines: u64,
    pub unparsed: u64,
    pub last_at: Option<Millis>,
    /// Filter and raw rules.
    pub rules: Vec<FirewallRule>,
}

#[derive(Clone, Debug)]
pub struct RouterLogEntry {
    /// Increases with every line MikroViewer keeps.
    pub id: u64,
    /// When the router wrote it (ms).
    pub t: Millis,
    pub topics: Vec<String>,
    pub message: String,
    /// A firewall line, read like the firewall records in Logs.
    pub firewall: Option<LogEntry>,
}

#[derive(Clone, Debug, Default)]
pub struct LeaseRow {
    pub id: String,
    pub address: String,
    pub mac: String,
    pub host_name: Option<String>,
    pub comment: Option<String>,
    pub server: Option<String>,
    pub status: String,
    pub dynamic: bool,
    pub disabled: bool,
    pub blocked: bool,
    pub expires_after_sec: Option<f64>,
    pub last_seen_sec: Option<f64>,
    pub client_id: Option<String>,
}

// ---------- Settings and updates ----------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Theme {
    #[default]
    Light,
    Dark,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    pub theme: Theme,
    pub log_retention_days: u32,
    /// The most the log files may take up, in MB (0: no limit).
    #[serde(rename = "logMaxMB")]
    pub log_max_mb: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { theme: Theme::Light, log_retention_days: 7, log_max_mb: 1024 }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum UpdateStatus {
    Idle,
    Checking,
    None,
    Available { version: String },
    /// `done` is 0 to 1.
    Downloading { version: String, done: f32 },
    /// Downloaded and verified; installed on restart, or when the program closes.
    Ready { version: String, installer: std::path::PathBuf },
    /// With a version, its download failed and can be tried again.
    Error { version: Option<String>, error: String },
}
