// Runs the backend against the simulated router (scripts/mock-router.mjs, needs Node).

use std::net::TcpStream;
use std::path::PathBuf;
use std::process::{Child, Command};
use std::time::{Duration, Instant};

use mikroviewer::backend::Backend;
use mikroviewer::routeros::client::{ClientOptions, ErrorKind, RouterOSClient};
use mikroviewer::types::*;

struct Mock(Child);

impl Drop for Mock {
    fn drop(&mut self) {
        let _ = self.0.kill();
    }
}

fn mock(port: u16, extra: &[&str]) -> Mock {
    let script = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../scripts/mock-router.mjs");
    let child = Command::new("node").arg(script).args(["--port", &port.to_string()]).args(extra).spawn().expect("node");
    let started = Instant::now();
    while TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(started.elapsed() < Duration::from_secs(10), "mock router did not start");
        std::thread::sleep(Duration::from_millis(50));
    }
    Mock(child)
}

fn wait_for(what: &str, secs: u64, mut f: impl FnMut() -> bool) {
    let started = Instant::now();
    while !f() {
        assert!(started.elapsed() < Duration::from_secs(secs), "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn temp_dir(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("mv-test-{name}-{}", uuid::Uuid::new_v4()))
}

fn profile(port: u16, password: &str) -> ProfileInput {
    ProfileInput { name: String::new(), host: "127.0.0.1".into(), port: port as u32, username: "admin".into(), password: Some(password.into()), auto_connect: false, ..Default::default() }
}

#[test]
fn client_logs_in_and_reports_wrong_password() {
    let _m = mock(18828, &[]);
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let c = RouterOSClient::connect(ClientOptions::new("127.0.0.1", 18828, false, "admin", "admin")).await.unwrap();
        let ident = c.print_all("/system/identity").await.unwrap();
        assert_eq!(ident[0]["name"], "home-gw");
        // Several commands at once on one connection.
        let (a, b) = tokio::join!(c.print_all("/interface"), c.print_all("/ip/dhcp-server/lease"));
        assert!(!a.unwrap().is_empty() && !b.unwrap().is_empty());
        let err = c.print_all("/no/such/path").await.unwrap_err();
        assert_eq!(err.kind, ErrorKind::Trap);
        c.close();

        let err = RouterOSClient::connect(ClientOptions::new("127.0.0.1", 18828, false, "admin", "wrong")).await.err().unwrap();
        assert_eq!(err.kind, ErrorKind::Auth);
        let err = RouterOSClient::connect(ClientOptions::new("127.0.0.1", 18899, false, "admin", "admin")).await.err().unwrap();
        assert!(err.message.contains("Connection refused"), "{}", err.message);
    });
}

#[test]
fn backend_monitors_a_router() {
    let _m = mock(18829, &[]);
    let dir = temp_dir("backend");
    let b = Backend::new(dir.clone());
    let p = b.save_profile(&profile(18829, "admin")).unwrap();
    assert!(p.has_password);
    b.connect(&p.id);
    wait_for("connected", 10, || b.view(&p.id).status.state == SessionState::Connected);
    // The profile gets the router's name.
    wait_for("name", 5, || b.list_profiles()[0].name == "home-gw");
    wait_for("data", 15, || {
        let v = b.view(&p.id);
        v.overview.as_ref().is_some_and(|o| o.history.len() >= 2)
            && v.connections.as_ref().is_some_and(|c| !c.rows.is_empty())
            && v.leases.as_ref().is_some_and(|l| !l.rows.is_empty())
            && v.interfaces.as_ref().is_some_and(|i| i.iter().any(|i| i.rx_bps > 0.0))
    });
    let v = b.view(&p.id);
    let o = v.overview.unwrap();
    assert_eq!(o.system.as_ref().unwrap().identity, "home-gw");
    assert!(o.wan.is_some(), "WAN interface found");
    let conns = v.connections.unwrap();
    assert!(conns.rows.iter().any(|r| r.src_name.as_deref() == Some("Office-PC")), "names from the leases");
    assert!(conns.rows.iter().any(|r| r.nat.as_ref().is_some_and(|n| n.kind == NatKind::Srcnat)));
    assert!(v.summary.cpu_load.is_some());

    // Firewall records and ended sessions arrive in the log.
    wait_for("firewall records", 20, || b.log_added_since(&p.id, 0).iter().any(|e| e.kind == LogType::Firewall && e.action == LogAction::Drop));
    wait_for("sessions", 30, || b.log_added_since(&p.id, 0).iter().any(|e| e.kind == LogType::Session));
    let fw = b.log_added_since(&p.id, 0).into_iter().find(|e| e.kind == LogType::Firewall && !e.src.is_empty()).unwrap();
    assert!(fw.rule.is_some() || fw.prefix.is_some());

    // System Log keeps the router's lines, firewall lines read like records.
    let lines = b.router_log(&p.id, 0);
    assert!(lines.len() > 5);
    assert!(lines.iter().any(|l| l.firewall.is_some()));
    let last = lines.last().unwrap().id;
    wait_for("new log lines", 15, || !b.router_log(&p.id, last).is_empty());
    assert!(b.router_log(&p.id, last).iter().all(|l| l.id > last));

    // Queries read the stored records.
    let r = b.query_logs(&p.id, "type:firewall action:drop", 0, now_ms() + 1000, 100);
    let mut res = None;
    wait_for("query", 10, || {
        res = r.take();
        res.is_some()
    });
    let res = res.unwrap();
    assert!(res.total > 0 && res.error.is_none());
    assert!(res.entries.iter().all(|e| e.kind == LogType::Firewall));
    let bad = b.query_logs(&p.id, "foo:bar", 0, now_ms(), 10).take().unwrap();
    assert_eq!(bad.error.as_deref(), Some("Unknown field \"foo\""));

    // Firewall Logging: rules and the feed.
    let fs = b.firewall_status(&p.id);
    let mut st = None;
    wait_for("firewall status", 10, || {
        st = fs.take();
        st.is_some()
    });
    let st = st.unwrap();
    assert!(st.connected && st.feed == Some(FeedKind::Stream) && st.lines > 0 && !st.rules.is_empty());

    b.disconnect(&p.id);
    assert_eq!(b.view(&p.id).status.state, SessionState::Disconnected);
    assert!(b.view(&p.id).connections.is_none());
    b.shutdown();
    // The logs are on disk, in the Electron version's layout.
    let router_dir = dir.join("logs").join(&p.id);
    assert!(std::fs::read_dir(&router_dir).unwrap().flatten().any(|f| f.file_name().to_string_lossy().ends_with(".jsonl")));
    assert!(router_dir.join("system").is_dir());
    drop(b);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn older_routers_work() {
    // 7.19 (ports in the addresses) and a router that can't stream its log.
    let _a = mock(18830, &["--ros719"]);
    let _c = mock(18831, &["--no-follow", "--ros6"]);
    let dir = temp_dir("old");
    let b = Backend::new(dir.clone());
    let a = b.save_profile(&profile(18830, "admin")).unwrap();
    let c = b.save_profile(&profile(18831, "admin")).unwrap();
    b.connect(&a.id);
    b.connect(&c.id);
    for id in [&a.id, &c.id] {
        wait_for("connections", 15, || b.view(id).connections.as_ref().is_some_and(|c| c.rows.iter().any(|r| r.dst_port.is_some())));
    }
    let o = b.view(&c.id);
    wait_for("health", 10, || b.view(&c.id).overview.as_ref().is_some_and(|o| !o.health.is_empty()));
    assert!(o.overview.unwrap().system.as_ref().unwrap().version.starts_with("6."));
    let fs = b.firewall_status(&c.id);
    let mut st = None;
    wait_for("status", 10, || {
        st = fs.take();
        st.is_some()
    });
    assert_eq!(st.unwrap().feed, Some(FeedKind::Poll));
    wait_for("polled firewall lines", 25, || b.log_added_since(&c.id, 0).iter().any(|e| e.kind == LogType::Firewall));
    b.shutdown();
    drop(b);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn wrong_password_is_an_error_not_a_retry() {
    let _m = mock(18832, &[]);
    let dir = temp_dir("auth");
    let b = Backend::new(dir.clone());
    let p = b.save_profile(&profile(18832, "nope")).unwrap();
    b.connect(&p.id);
    wait_for("error", 10, || b.view(&p.id).status.state == SessionState::Error);
    assert!(b.view(&p.id).status.error.unwrap().starts_with("Login failed"));
    let t = b.test_profile(&ProfileInput { id: Some(p.id.clone()), password: Some("admin".into()), ..profile(18832, "admin") });
    let mut r = None;
    wait_for("test", 10, || {
        r = t.take();
        r.is_some()
    });
    let r = r.unwrap();
    assert!(r.ok && r.identity.as_deref() == Some("home-gw"), "{:?}", r.error);
    drop(b);
    let _ = std::fs::remove_dir_all(dir);
}
