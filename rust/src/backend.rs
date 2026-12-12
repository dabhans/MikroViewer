// The part of the app that isn't UI (the Electron version's main process): router profiles,
// settings, one session per router, the log stores, pruning and update checks. The UI calls these
// methods directly; slow work runs on the tokio runtime or a worker thread and hands its result
// back through a `Pending`.

use std::collections::HashMap;
use std::io::Write as _;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Weak};
use std::time::Duration;

use parking_lot::Mutex;

use crate::logs::query::{compile_query, Pred};
use crate::logs::routerlog::RouterLogStore;
use crate::logs::store::{log_storage_bytes, prune_all, LogStore};
use crate::profiles::ProfileStore;
use crate::services::service_name;
use crate::session::{test_connection, RouterSession, RouterView, SessionCredentials, SessionHost};
use crate::settings::SettingsStore;
use crate::types::*;

const MAX_RESULTS: usize = 20000;
const PRUNE_INTERVAL: Duration = Duration::from_secs(600);
const FLUSH_INTERVAL: Duration = Duration::from_secs(1);
const MB: u64 = 1024 * 1024;

/// A result that arrives later; the UI looks at it every frame.
pub struct Pending<T>(Arc<Mutex<Option<T>>>);

impl<T> Clone for Pending<T> {
    fn clone(&self) -> Self {
        Pending(self.0.clone())
    }
}

impl<T> Pending<T> {
    fn new() -> Self {
        Pending(Arc::new(Mutex::new(None)))
    }
    fn set(&self, v: T) {
        *self.0.lock() = Some(v);
    }
    /// Takes the result once it is there.
    pub fn take(&self) -> Option<T> {
        self.0.lock().take()
    }
}

type Repaint = Box<dyn Fn() + Send + Sync>;

pub struct Inner {
    pub data_dir: PathBuf,
    pub logs_root: PathBuf,
    profiles: Mutex<ProfileStore>,
    settings: Mutex<SettingsStore>,
    sessions: Mutex<HashMap<String, Arc<RouterSession>>>,
    log_stores: Mutex<HashMap<String, Arc<LogStore>>>,
    system_logs: Mutex<HashMap<String, Arc<RouterLogStore>>>,
    repaint: Mutex<Option<Repaint>>,
    /// Goes up whenever the profile list changes.
    profiles_version: AtomicU64,
    update: Mutex<UpdateStatus>,
    restart: AtomicBool,
}

struct Host(Weak<Inner>);

impl SessionHost for Host {
    fn credentials(&self, id: &str) -> Option<SessionCredentials> {
        let inner = self.0.upgrade()?;
        let p = inner.profiles.lock();
        let r = p.get(id)?;
        Some(SessionCredentials {
            host: r.host.clone(),
            port: r.port,
            tls: r.use_tls,
            username: r.username.clone(),
            password: p.get_password(id),
            expected_fingerprint: r.tls_fingerprint.clone(),
        })
    }
    fn on_fingerprint(&self, id: &str, fingerprint: String) {
        if let Some(inner) = self.0.upgrade() {
            inner.profiles.lock().set_fingerprint(id, Some(fingerprint));
            inner.profiles_changed();
        }
    }
    fn on_identity(&self, id: &str, identity: &str) {
        if let Some(inner) = self.0.upgrade() {
            if inner.profiles.lock().name_if_empty(id, identity) {
                inner.profiles_changed();
            }
        }
    }
    fn changed(&self) {
        if let Some(inner) = self.0.upgrade() {
            inner.repaint();
        }
    }
}

impl Inner {
    fn repaint(&self) {
        if let Some(r) = self.repaint.lock().as_ref() {
            r();
        }
    }
    fn profiles_changed(&self) {
        self.profiles_version.fetch_add(1, Ordering::SeqCst);
        self.repaint();
    }
}

pub struct Backend {
    pub rt: tokio::runtime::Runtime,
    pub inner: Arc<Inner>,
}

fn validate(input: &ProfileInput) -> Result<ProfileInput, String> {
    let host = input.host.trim().to_string();
    if host.is_empty() {
        return Err("Enter the router address".into());
    }
    if host.chars().any(char::is_whitespace) {
        return Err("The address cannot contain spaces".into());
    }
    if input.port < 1 || input.port > 65535 {
        return Err("Port must be a number between 1 and 65535".into());
    }
    if input.username.trim().is_empty() {
        return Err("Enter a username".into());
    }
    Ok(ProfileInput { host, ..input.clone() })
}

/// The app's data folder: MIKROVIEWER_USER_DATA, or %APPDATA%\MikroViewer, the folder the Electron
/// version used. The files have the same format, so routers, settings and logs carry over.
pub fn default_data_dir() -> PathBuf {
    if let Ok(d) = std::env::var("MIKROVIEWER_USER_DATA") {
        if !d.is_empty() {
            return std::path::absolute(PathBuf::from(d.clone())).unwrap_or_else(|_| PathBuf::from(d));
        }
    }
    let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    base.join("MikroViewer")
}

impl Backend {
    pub fn new(data_dir: PathBuf) -> Backend {
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().thread_name("mv-net").build().expect("tokio runtime");
        let inner = Arc::new(Inner {
            logs_root: data_dir.join("logs"),
            profiles: Mutex::new(ProfileStore::new(data_dir.join("routers.json"))),
            settings: Mutex::new(SettingsStore::new(data_dir.join("settings.json"))),
            data_dir,
            sessions: Mutex::new(HashMap::new()),
            log_stores: Mutex::new(HashMap::new()),
            system_logs: Mutex::new(HashMap::new()),
            repaint: Mutex::new(None),
            profiles_version: AtomicU64::new(0),
            update: Mutex::new(UpdateStatus::Idle),
            restart: AtomicBool::new(false),
        });
        let b = Backend { rt, inner };

        // Writes the waiting log lines to disk once a second, and prunes every 10 minutes.
        let weak = Arc::downgrade(&b.inner);
        std::thread::Builder::new()
            .name("mv-logs".into())
            .spawn(move || {
                let mut since_prune = PRUNE_INTERVAL;
                loop {
                    let Some(inner) = weak.upgrade() else { return };
                    flush_all(&inner);
                    if since_prune >= PRUNE_INTERVAL {
                        prune(&inner);
                        since_prune = Duration::ZERO;
                    }
                    drop(inner);
                    std::thread::sleep(FLUSH_INTERVAL);
                    since_prune += FLUSH_INTERVAL;
                }
            })
            .expect("log thread");
        b
    }

    pub fn set_repaint(&self, f: impl Fn() + Send + Sync + 'static) {
        *self.inner.repaint.lock() = Some(Box::new(f));
    }

    /// Connects the routers marked "Connect at startup".
    pub fn start(&self) {
        let ids: Vec<String> = self.inner.profiles.lock().list().into_iter().filter(|p| p.auto_connect).map(|p| p.id).collect();
        for id in ids {
            self.session(&id).connect(true);
        }
    }

    fn log_for(&self, id: &str) -> Arc<LogStore> {
        self.inner.log_stores.lock().entry(id.to_string()).or_insert_with(|| Arc::new(LogStore::new(self.inner.logs_root.join(id)))).clone()
    }

    /// The router's own log (System Log), next to its other logs.
    fn system_log_for(&self, id: &str) -> Arc<RouterLogStore> {
        self.inner
            .system_logs
            .lock()
            .entry(id.to_string())
            .or_insert_with(|| Arc::new(RouterLogStore::new(Some(self.inner.logs_root.join(id).join("system")))))
            .clone()
    }

    fn session(&self, id: &str) -> Arc<RouterSession> {
        if let Some(s) = self.inner.sessions.lock().get(id) {
            return s.clone();
        }
        let s = RouterSession::new(id.to_string(), Arc::new(Host(Arc::downgrade(&self.inner))), self.log_for(id), self.system_log_for(id), self.rt.handle().clone());
        self.inner.sessions.lock().entry(id.to_string()).or_insert(s).clone()
    }

    // ---------- Profiles ----------

    pub fn profiles_version(&self) -> u64 {
        self.inner.profiles_version.load(Ordering::SeqCst)
    }

    pub fn list_profiles(&self) -> Vec<RouterProfile> {
        self.inner.profiles.lock().list()
    }

    pub fn save_profile(&self, raw: &ProfileInput) -> Result<RouterProfile, String> {
        let input = validate(raw)?;
        let profile = self.inner.profiles.lock().save(&input);
        self.inner.profiles_changed();
        // If the router is connected, reconnect with the new settings.
        if let Some(s) = self.inner.sessions.lock().get(&profile.id).cloned() {
            let st = s.status().state;
            if st != SessionState::Disconnected && st != SessionState::Error {
                s.disconnect();
                s.connect(false);
            }
        }
        Ok(profile)
    }

    pub fn delete_profile(&self, id: &str) {
        if let Some(s) = self.inner.sessions.lock().remove(id) {
            s.disconnect();
        }
        self.inner.profiles.lock().delete(id);
        self.inner.profiles_changed();
    }

    pub fn test_profile(&self, raw: &ProfileInput) -> Pending<TestResult> {
        let out = Pending::new();
        let input = match validate(raw) {
            Ok(i) => i,
            Err(e) => {
                out.set(TestResult { ok: false, error: Some(e), ..Default::default() });
                return out;
            }
        };
        let creds = {
            let p = self.inner.profiles.lock();
            let existing = input.id.as_deref().and_then(|id| p.get(id));
            let same_host = existing.is_some_and(|e| e.host == input.host && e.port as u32 == input.port && e.use_tls == input.use_tls);
            SessionCredentials {
                host: input.host.clone(),
                port: input.port as u16,
                tls: input.use_tls,
                username: input.username.clone(),
                password: input.password.clone().unwrap_or_else(|| existing.map(|e| p.get_password(&e.id)).unwrap_or_default()),
                expected_fingerprint: if same_host && !input.reset_fingerprint { existing.and_then(|e| e.tls_fingerprint.clone()) } else { None },
            }
        };
        let o = out.clone();
        let inner = self.inner.clone();
        self.rt.spawn(async move {
            o.set(test_connection(creds).await);
            inner.repaint();
        });
        out
    }

    // ---------- Sessions ----------

    pub fn view(&self, id: &str) -> RouterView {
        match self.inner.sessions.lock().get(id) {
            Some(s) => s.view(),
            None => RouterView::default(),
        }
    }

    pub fn connect(&self, id: &str) {
        if self.inner.profiles.lock().get(id).is_some() {
            self.session(id).connect(false);
        }
    }

    pub fn disconnect(&self, id: &str) {
        if let Some(s) = self.inner.sessions.lock().get(id).cloned() {
            s.disconnect();
        }
    }

    /// The router's log lines after `after_seq`, oldest first (works offline too).
    pub fn router_log(&self, id: &str, after_seq: u64) -> Vec<RouterLogEntry> {
        if self.inner.profiles.lock().get(id).is_none() {
            return Vec::new();
        }
        self.session(id).router_log(after_seq)
    }

    pub fn firewall_status(&self, id: &str) -> Pending<FirewallLogStatus> {
        let out = Pending::new();
        let session = self.inner.sessions.lock().get(id).cloned();
        match session {
            None => out.set(FirewallLogStatus::default()),
            Some(s) => {
                let o = out.clone();
                let inner = self.inner.clone();
                self.rt.spawn(async move {
                    o.set(s.firewall_status().await);
                    inner.repaint();
                });
            }
        }
        out
    }

    // ---------- Logs ----------

    /// Records added to a router's log after `after` (an id), for live updates.
    pub fn log_added_since(&self, id: &str, after: i64) -> Vec<LogEntry> {
        self.log_for(id).added_since(after)
    }

    pub fn log_last_id(&self, id: &str) -> i64 {
        self.log_for(id).last_id()
    }

    pub fn query_logs(&self, id: &str, query: &str, from: Millis, to: Millis, limit: usize) -> Pending<LogQueryResult> {
        let out = Pending::new();
        let compiled = match compile_query(query) {
            Ok(c) => c,
            Err(error) => {
                out.set(LogQueryResult {
                    histogram: LogHistogram { from, bucket_ms: 60000, ..Default::default() },
                    from,
                    to,
                    error: Some(error),
                    ..Default::default()
                });
                return out;
            }
        };
        let store = self.log_for(id);
        let limit = limit.clamp(1, MAX_RESULTS);
        let o = out.clone();
        let inner = self.inner.clone();
        std::thread::spawn(move || {
            o.set(store.query(&*compiled.predicate, from, to, limit));
            inner.repaint();
        });
        out
    }

    /// Asks where to save, then writes the matching records as CSV. Ok(None): cancelled.
    pub fn export_logs(&self, id: &str, query: &str, from: Millis, to: Millis) -> Pending<Result<Option<PathBuf>, String>> {
        let out = Pending::new();
        let compiled = match compile_query(query) {
            Ok(c) => c,
            Err(e) => {
                out.set(Err(e));
                return out;
            }
        };
        let store = self.log_for(id);
        let base: String = self
            .inner
            .sessions
            .lock()
            .get(id)
            .and_then(|s| s.identity())
            .or_else(|| self.inner.profiles.lock().get(id).map(|p| p.name.clone()).filter(|n| !n.is_empty()))
            .unwrap_or_else(|| "router".into())
            .chars()
            .map(|c| if c.is_alphanumeric() || c == '.' || c == '-' || c == '_' { c } else { '_' })
            .collect();
        let stamp = chrono::Utc::now().format("%Y-%m-%d-%H-%M").to_string();
        let o = out.clone();
        let inner = self.inner.clone();
        std::thread::spawn(move || {
            let mut dialog = rfd::FileDialog::new().set_title("Export logs").set_file_name(format!("log-{base}-{stamp}.csv")).add_filter("CSV", &["csv"]);
            if let Some(docs) = std::env::var_os("USERPROFILE").map(|p| PathBuf::from(p).join("Documents")) {
                dialog = dialog.set_directory(docs);
            }
            let res = match dialog.save_file() {
                None => Ok(None),
                Some(path) => write_csv(&path, &store, &compiled.predicate, from, to).map(|_| Some(path)).map_err(|e| e.to_string()),
            };
            o.set(res);
            inner.repaint();
        });
        out
    }

    pub fn log_storage(&self) -> Pending<u64> {
        let out = Pending::new();
        let o = out.clone();
        let root = self.inner.logs_root.clone();
        let inner = self.inner.clone();
        std::thread::spawn(move || {
            o.set(log_storage_bytes(&root));
            inner.repaint();
        });
        out
    }

    pub fn delete_logs(&self) {
        for s in self.inner.log_stores.lock().values() {
            s.clear();
        }
        for s in self.inner.system_logs.lock().values() {
            s.clear();
        }
        let _ = std::fs::remove_dir_all(&self.inner.logs_root);
    }

    pub fn open_log_folder(&self) {
        let _ = std::fs::create_dir_all(&self.inner.logs_root);
        open_path(&self.inner.logs_root.to_string_lossy());
    }

    // ---------- Settings, updates ----------

    pub fn settings(&self) -> Settings {
        self.inner.settings.lock().get()
    }

    /// Saves the settings; when a log limit changed the old logs are pruned before this returns.
    pub fn set_settings(&self, s: Settings) -> Settings {
        let before = self.settings();
        let next = self.inner.settings.lock().set(s);
        if next.log_retention_days != before.log_retention_days || next.log_max_mb != before.log_max_mb {
            prune(&self.inner);
        }
        next
    }

    pub fn update_status(&self) -> UpdateStatus {
        self.inner.update.lock().clone()
    }

    pub fn check_for_updates(&self) {
        self.check_for_updates_after(Duration::ZERO);
    }

    pub fn check_for_updates_after(&self, delay: Duration) {
        let inner = self.inner.clone();
        std::thread::spawn(move || {
            std::thread::sleep(delay);
            {
                let mut status = inner.update.lock();
                if matches!(*status, UpdateStatus::Checking | UpdateStatus::Downloading { .. } | UpdateStatus::Ready { .. }) {
                    return;
                }
                *status = UpdateStatus::Checking;
            }
            inner.repaint();
            let s = crate::updater::check();
            *inner.update.lock() = s;
            inner.repaint();
        });
    }

    /// Downloads the version that was found (also after a failed download).
    pub fn download_update(&self) {
        let version = {
            let mut status = self.inner.update.lock();
            let version = match &*status {
                UpdateStatus::Available { version } | UpdateStatus::Error { version: Some(version), .. } => version.clone(),
                _ => return,
            };
            *status = UpdateStatus::Downloading { version: version.clone(), done: 0.0 };
            version
        };
        let inner = self.inner.clone();
        std::thread::spawn(move || {
            let res = crate::updater::download(&version, |done| {
                *inner.update.lock() = UpdateStatus::Downloading { version: version.clone(), done };
                inner.repaint();
            });
            *inner.update.lock() = match res {
                Ok(installer) => UpdateStatus::Ready { version, installer },
                Err(error) => UpdateStatus::Error { version: Some(version), error },
            };
            inner.repaint();
        });
    }

    /// Installs a downloaded update. Called after the window has closed and the logs are written.
    pub fn install_update(&self, restart: bool) {
        if let UpdateStatus::Ready { installer, .. } = self.update_status() {
            if let Err(e) = crate::updater::run_installer(&installer, restart) {
                eprintln!("Could not start the installer: {e}");
            }
        }
    }

    /// Set by "Restart and install": the new version starts after the update.
    pub fn request_restart(&self) {
        self.inner.restart.store(true, Ordering::SeqCst);
    }

    pub fn restart_requested(&self) -> bool {
        self.inner.restart.load(Ordering::SeqCst)
    }

    /// Stops the sessions and writes what is left of the logs.
    pub fn shutdown(&self) {
        let sessions: Vec<Arc<RouterSession>> = self.inner.sessions.lock().values().cloned().collect();
        for s in sessions {
            s.disconnect();
        }
        flush_all(&self.inner);
    }
}

fn flush_all(inner: &Inner) {
    let stores: Vec<Arc<LogStore>> = inner.log_stores.lock().values().cloned().collect();
    for s in stores {
        s.flush();
    }
    let sys: Vec<Arc<RouterLogStore>> = inner.system_logs.lock().values().cloned().collect();
    for s in sys {
        s.flush();
    }
}

/// Deletes logs older than the retention period, then the oldest until they fit in the size limit.
fn prune(inner: &Inner) {
    let s = inner.settings.lock().get();
    prune_all(&inner.logs_root, s.log_retention_days, s.log_max_mb as u64 * MB);
}

pub fn open_path(path: &str) {
    let _ = std::process::Command::new("explorer").arg(path).spawn();
}

/// Opens a GitHub page in the default browser (the app only links to its own releases).
pub fn open_url(url: &str) {
    if url.starts_with("https://github.com/") {
        let _ = std::process::Command::new("rundll32").args(["url.dll,FileProtocolHandler", url]).spawn();
    }
}

fn csv_line(values: &[String]) -> String {
    let mut s = values
        .iter()
        .map(|v| if v.contains([',', '"', '\n', '\r']) { format!("\"{}\"", v.replace('"', "\"\"")) } else { v.clone() })
        .collect::<Vec<_>>()
        .join(",");
    s.push_str("\r\n");
    s
}

const CSV_HEADER: [&str; 22] = [
    "Time",
    "Start",
    "Type",
    "Action",
    "Protocol",
    "Source",
    "Source name",
    "Source MAC",
    "Destination",
    "Destination name",
    "Destination port",
    "Service",
    "NAT",
    "Chain",
    "In interface",
    "Out interface",
    "Rule",
    "Duration (s)",
    "End reason",
    "Sent (bytes)",
    "Received (bytes)",
    "Message",
];

fn csv_row(e: &LogEntry) -> Vec<String> {
    let o = |v: &Option<String>| v.clone().unwrap_or_default();
    let n = |v: Option<f64>| v.map(|x| format!("{x}")).unwrap_or_default();
    vec![
        crate::format::format_date_time(e.t),
        e.start.map(crate::format::format_date_time).unwrap_or_default(),
        e.kind.as_str().into(),
        e.action.as_str().into(),
        e.protocol.clone(),
        e.src.clone(),
        o(&e.src_name),
        o(&e.src_mac),
        e.dst.clone(),
        o(&e.dst_name),
        e.dst_port.map(|p| p.to_string()).unwrap_or_default(),
        service_name(&e.protocol, e.dst_port).unwrap_or("").into(),
        e.nat.as_ref().map(|n| format!("{} {}", n.kind.as_str(), n.address)).unwrap_or_default(),
        o(&e.chain),
        o(&e.in_interface),
        o(&e.out_interface),
        e.rule.clone().or_else(|| e.rule_number.clone()).unwrap_or_default(),
        e.duration_sec.map(|d| d.round().to_string()).unwrap_or_default(),
        e.end_reason.map(|r| r.as_str().to_string()).unwrap_or_default(),
        n(e.tx_bytes),
        n(e.rx_bytes),
        o(&e.message),
    ]
}

fn write_csv(path: &std::path::Path, store: &LogStore, pred: &Pred, from: Millis, to: Millis) -> std::io::Result<()> {
    let mut f = std::io::BufWriter::new(std::fs::File::create(path)?);
    let header: Vec<String> = CSV_HEADER.iter().map(|s| s.to_string()).collect();
    f.write_all("\u{feff}".as_bytes())?;
    f.write_all(csv_line(&header).as_bytes())?;
    let mut err = None;
    store.for_each(&**pred, from, to, &mut |batch| {
        for e in batch {
            if err.is_none() {
                if let Err(x) = f.write_all(csv_line(&csv_row(&e)).as_bytes()) {
                    err = Some(x);
                }
            }
        }
    });
    if let Some(e) = err {
        return Err(e);
    }
    f.flush()
}
