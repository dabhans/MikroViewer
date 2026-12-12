// Client for MikroTik's classic API protocol (port 8728, or 8729 with TLS).
// Protocol: https://help.mikrotik.com/docs/display/ROS/API
//
// Every command is sent as a "sentence" of length-prefixed words, terminated by an empty word.
// All commands get a .tag so several can run concurrently on the same connection.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use md5::{Digest as _, Md5};
use parking_lot::Mutex;
use sha2::Sha256;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::AbortHandle;

pub type ApiRecord = HashMap<String, String>;

#[derive(Debug, Default)]
pub struct CommandResult {
    pub re: Vec<ApiRecord>,
    pub done: ApiRecord,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorKind {
    Trap,
    Fatal,
    Network,
    Timeout,
    Auth,
    Tls,
}

#[derive(Clone, Debug)]
pub struct RosError {
    pub message: String,
    pub kind: ErrorKind,
    pub code: Option<String>,
}

impl RosError {
    pub fn new(message: impl Into<String>, kind: ErrorKind) -> Self {
        RosError { message: message.into(), kind, code: None }
    }
    pub fn is_trap(&self) -> bool {
        self.kind == ErrorKind::Trap
    }
}

impl std::fmt::Display for RosError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for RosError {}

pub type RosResult<T> = Result<T, RosError>;

#[derive(Clone, Debug)]
pub struct ClientOptions {
    pub host: String,
    pub port: u16,
    pub tls: bool,
    pub username: String,
    pub password: String,
    pub connect_timeout: Duration,
    pub command_timeout: Duration,
    /// SHA-256 fingerprint of the router's certificate from an earlier connection (trust on first use).
    pub expected_fingerprint: Option<String>,
}

impl ClientOptions {
    pub fn new(host: &str, port: u16, tls: bool, username: &str, password: &str) -> Self {
        ClientOptions {
            host: host.to_string(),
            port,
            tls,
            username: username.to_string(),
            password: password.to_string(),
            connect_timeout: Duration::from_secs(8),
            command_timeout: Duration::from_secs(20),
            expected_fingerprint: None,
        }
    }
}

// ---------- Wire format ----------

pub fn encode_length(len: usize, out: &mut Vec<u8>) {
    let len = len as u32;
    if len < 0x80 {
        out.push(len as u8);
    } else if len < 0x4000 {
        out.extend_from_slice(&[((len >> 8) | 0x80) as u8, len as u8]);
    } else if len < 0x20_0000 {
        out.extend_from_slice(&[((len >> 16) | 0xc0) as u8, (len >> 8) as u8, len as u8]);
    } else if len < 0x1000_0000 {
        out.extend_from_slice(&[((len >> 24) | 0xe0) as u8, (len >> 16) as u8, (len >> 8) as u8, len as u8]);
    } else {
        out.push(0xf0);
        out.extend_from_slice(&len.to_be_bytes());
    }
}

pub fn encode_sentence<S: AsRef<str>>(words: &[S]) -> Vec<u8> {
    let mut out = Vec::new();
    for w in words {
        let data = w.as_ref().as_bytes();
        encode_length(data.len(), &mut out);
        out.extend_from_slice(data);
    }
    out.push(0);
    out
}

/// RouterOS stores text as raw bytes – usually UTF-8, but older clients write latin1.
fn decode_word(buf: &[u8]) -> String {
    match std::str::from_utf8(buf) {
        Ok(s) => s.to_string(),
        Err(_) => buf.iter().map(|&b| b as char).collect(),
    }
}

/// Incremental parser: fed raw bytes, returns complete sentences.
#[derive(Default)]
pub struct SentenceParser {
    buf: Vec<u8>,
    words: Vec<String>,
}

impl SentenceParser {
    pub fn push(&mut self, chunk: &[u8]) -> RosResult<Vec<Vec<String>>> {
        self.buf.extend_from_slice(chunk);
        let mut out = Vec::new();
        let mut off = 0;
        loop {
            let Some((len, hlen)) = read_length(&self.buf, off)? else { break };
            if self.buf.len() < off + hlen + len {
                break;
            }
            let start = off + hlen;
            off = start + len;
            if len == 0 {
                if !self.words.is_empty() {
                    out.push(std::mem::take(&mut self.words));
                }
            } else {
                self.words.push(decode_word(&self.buf[start..start + len]));
            }
        }
        self.buf.drain(..off);
        Ok(out)
    }
}

fn read_length(buf: &[u8], off: usize) -> RosResult<Option<(usize, usize)>> {
    if off >= buf.len() {
        return Ok(None);
    }
    let b = buf[off] as usize;
    let need = |n: usize| off + n > buf.len();
    if b & 0x80 == 0 {
        return Ok(Some((b, 1)));
    }
    if b & 0xc0 == 0x80 {
        if need(2) {
            return Ok(None);
        }
        return Ok(Some((((b & 0x3f) << 8) | buf[off + 1] as usize, 2)));
    }
    if b & 0xe0 == 0xc0 {
        if need(3) {
            return Ok(None);
        }
        return Ok(Some((((b & 0x1f) << 16) | ((buf[off + 1] as usize) << 8) | buf[off + 2] as usize, 3)));
    }
    if b & 0xf0 == 0xe0 {
        if need(4) {
            return Ok(None);
        }
        let v = ((b & 0x0f) << 24) | ((buf[off + 1] as usize) << 16) | ((buf[off + 2] as usize) << 8) | buf[off + 3] as usize;
        return Ok(Some((v, 4)));
    }
    if b == 0xf0 {
        if need(5) {
            return Ok(None);
        }
        let v = u32::from_be_bytes([buf[off + 1], buf[off + 2], buf[off + 3], buf[off + 4]]) as usize;
        return Ok(Some((v, 5)));
    }
    Err(RosError::new(format!("Invalid response from router (control byte 0x{b:x})"), ErrorKind::Fatal))
}

fn parse_attributes(words: &[String]) -> (ApiRecord, Option<String>) {
    let mut attrs = ApiRecord::new();
    let mut tag = None;
    for w in words {
        if let Some(t) = w.strip_prefix(".tag=") {
            tag = Some(t.to_string());
        } else if let Some(rest) = w.strip_prefix('=') {
            match rest.find('=') {
                Some(eq) => attrs.insert(rest[..eq].to_string(), rest[eq + 1..].to_string()),
                None => attrs.insert(rest.to_string(), String::new()),
            };
        }
    }
    (attrs, tag)
}

// ---------- Client ----------

struct Pending {
    re: Vec<ApiRecord>,
    trap: Option<RosError>,
    done: Option<oneshot::Sender<RosResult<CommandResult>>>,
    /// Streaming commands (e.g. print with follow-only) hand each !re over instead of collecting them.
    stream: Option<mpsc::UnboundedSender<ApiRecord>>,
    cancelled: bool,
}

struct Inner {
    pending: Mutex<HashMap<String, Pending>>,
    tag_seq: AtomicU64,
    closed: AtomicBool,
    write_tx: mpsc::UnboundedSender<Vec<u8>>,
    close_tx: watch::Sender<Option<RosError>>,
    tasks: Mutex<Vec<AbortHandle>>,
}

impl Inner {
    fn finish(self: &Arc<Self>, tag: &str, err: Option<RosError>, done: ApiRecord) {
        let Some(p) = self.pending.lock().remove(tag) else { return };
        // A cancelled stream ends with "interrupted" – that's not an error.
        let error = err.or(if p.cancelled { None } else { p.trap });
        if let Some(tx) = p.done {
            let _ = tx.send(match error {
                Some(e) => Err(e),
                None => Ok(CommandResult { re: p.re, done }),
            });
        }
    }

    fn fail_all(self: &Arc<Self>, err: &RosError) {
        let tags: Vec<String> = self.pending.lock().keys().cloned().collect();
        for t in tags {
            self.finish(&t, Some(err.clone()), ApiRecord::new());
        }
    }

    fn on_close(self: &Arc<Self>, err: RosError) {
        let was_closed = self.closed.swap(true, Ordering::SeqCst);
        self.fail_all(&err);
        if !was_closed {
            let _ = self.close_tx.send(Some(err));
        }
        for t in self.tasks.lock().drain(..) {
            t.abort();
        }
    }

    fn on_sentence(self: &Arc<Self>, words: Vec<String>) {
        let Some(kind) = words.first().cloned() else { return };
        let (attrs, tag) = parse_attributes(&words[1..]);
        if kind == "!fatal" {
            let reason = words[1..].iter().find(|w| !w.starts_with(".tag=")).cloned().unwrap_or_else(|| "unknown reason".into());
            let err = RosError::new(format!("Router closed the connection: {reason}"), ErrorKind::Fatal);
            if let Some(t) = &tag {
                self.finish(t, Some(err.clone()), ApiRecord::new());
            }
            self.on_close(err);
            return;
        }
        // An untagged reply (shouldn't happen) can only be attributed when exactly one command is running.
        let key = match tag {
            Some(t) => t,
            None => {
                let p = self.pending.lock();
                if p.len() != 1 {
                    return;
                }
                p.keys().next().cloned().unwrap()
            }
        };
        match kind.as_str() {
            "!re" => {
                let mut p = self.pending.lock();
                if let Some(p) = p.get_mut(&key) {
                    match &p.stream {
                        Some(tx) => {
                            let _ = tx.send(attrs);
                        }
                        None => p.re.push(attrs),
                    }
                }
            }
            "!trap" => {
                let msg = attrs.get("message").cloned().filter(|m| !m.is_empty()).unwrap_or_else(|| "Unknown error from router".into());
                let mut e = RosError::new(msg, ErrorKind::Trap);
                e.code = attrs.get("category").cloned();
                if let Some(p) = self.pending.lock().get_mut(&key) {
                    p.trap = Some(e);
                } else {
                    return;
                }
                // !trap is normally followed by !done – but don't wait forever.
                let me = self.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(1500)).await;
                    me.finish(&key, None, ApiRecord::new());
                });
            }
            "!done" => self.finish(&key, None, attrs),
            _ => {}
        }
    }
}

trait Io: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Io for T {}

pub struct RouterOSClient {
    inner: Arc<Inner>,
    command_timeout: Duration,
    close_rx: watch::Receiver<Option<RosError>>,
    /// Certificate fingerprint when connected over TLS.
    pub fingerprint: Option<String>,
}

/// A running streaming command: records arrive on `records`, `done` resolves when it ends.
pub struct Stream {
    pub records: mpsc::UnboundedReceiver<ApiRecord>,
    pub done: oneshot::Receiver<RosResult<CommandResult>>,
    pub tag: String,
}

impl RouterOSClient {
    pub async fn connect(opts: ClientOptions) -> RosResult<RouterOSClient> {
        let (io, fingerprint) = match tokio::time::timeout(opts.connect_timeout, open(&opts)).await {
            Ok(r) => r?,
            Err(_) => return Err(RosError::new(format!("No response from {}:{}", opts.host, opts.port), ErrorKind::Timeout)),
        };
        let client = RouterOSClient::start(io, fingerprint, opts.command_timeout);
        if let Err(e) = client.login(&opts.username, &opts.password).await {
            client.close();
            return Err(e);
        }
        Ok(client)
    }

    fn start(io: Box<dyn Io>, fingerprint: Option<String>, command_timeout: Duration) -> RouterOSClient {
        let (write_tx, mut write_rx) = mpsc::unbounded_channel::<Vec<u8>>();
        let (close_tx, close_rx) = watch::channel(None);
        let inner = Arc::new(Inner {
            pending: Mutex::new(HashMap::new()),
            tag_seq: AtomicU64::new(0),
            closed: AtomicBool::new(false),
            write_tx,
            close_tx,
            tasks: Mutex::new(Vec::new()),
        });
        let (mut rd, mut wr) = tokio::io::split(io);

        let me = inner.clone();
        let reader = tokio::spawn(async move {
            let mut parser = SentenceParser::default();
            let mut buf = vec![0u8; 64 * 1024];
            loop {
                match rd.read(&mut buf).await {
                    Ok(0) => {
                        me.on_close(RosError::new("Connection lost", ErrorKind::Network));
                        return;
                    }
                    Ok(n) => match parser.push(&buf[..n]) {
                        Ok(sentences) => {
                            for s in sentences {
                                me.on_sentence(s);
                            }
                        }
                        Err(e) => {
                            me.on_close(e);
                            return;
                        }
                    },
                    Err(e) => {
                        me.on_close(RosError::new(format!("Connection lost: {e}"), ErrorKind::Network));
                        return;
                    }
                }
            }
        });
        let me = inner.clone();
        let writer = tokio::spawn(async move {
            while let Some(buf) = write_rx.recv().await {
                if let Err(e) = wr.write_all(&buf).await {
                    me.on_close(RosError::new(format!("Connection lost: {e}"), ErrorKind::Network));
                    return;
                }
                let quit = buf == encode_sentence(&["/quit"]);
                if quit {
                    let _ = wr.shutdown().await;
                    return;
                }
            }
        });
        inner.tasks.lock().extend([reader.abort_handle(), writer.abort_handle()]);
        RouterOSClient { inner, command_timeout, close_rx, fingerprint }
    }

    async fn login(&self, username: &str, password: &str) -> RosResult<()> {
        let res = async {
            let r = self.command(&["/login", &format!("=name={username}"), &format!("=password={password}")]).await?;
            if let Some(ret) = r.done.get("ret") {
                // RouterOS before 6.43 answers with an MD5 challenge.
                let challenge = hex_decode(ret);
                let mut h = Md5::new();
                h.update([0u8]);
                h.update(password.as_bytes());
                h.update(&challenge);
                let md5 = hex_encode(&h.finalize(), "");
                self.command(&["/login", &format!("=name={username}"), &format!("=response=00{md5}")]).await?;
            }
            Ok(())
        }
        .await;
        res.map_err(|e: RosError| {
            if e.kind == ErrorKind::Trap || e.kind == ErrorKind::Fatal {
                let msg = e.message.to_lowercase();
                if msg.contains("invalid user") || msg.contains("cannot log in") || msg.contains("password") {
                    return RosError::new("Login failed: wrong username or password, or the user lacks the \"api\" policy.", ErrorKind::Auth);
                }
            }
            e
        })
    }

    pub fn is_closed(&self) -> bool {
        self.inner.closed.load(Ordering::SeqCst)
    }

    /// Resolves with the reason when the connection closes.
    pub async fn closed(&self) -> RosError {
        let mut rx = self.close_rx.clone();
        loop {
            if let Some(e) = rx.borrow().clone() {
                return e;
            }
            if rx.changed().await.is_err() {
                return RosError::new("Connection lost", ErrorKind::Network);
            }
        }
    }

    fn next_tag(&self) -> String {
        (self.inner.tag_seq.fetch_add(1, Ordering::SeqCst) + 1).to_string()
    }

    fn write<S: AsRef<str>>(&self, words: &[S], tag: &str) {
        let mut all: Vec<&str> = words.iter().map(|w| w.as_ref()).collect();
        let t = format!(".tag={tag}");
        all.push(&t);
        let _ = self.inner.write_tx.send(encode_sentence(&all));
    }

    /// Runs a command and returns all !re replies plus the attributes of !done.
    pub async fn command<S: AsRef<str>>(&self, words: &[S]) -> RosResult<CommandResult> {
        self.command_timeout(words, self.command_timeout).await
    }

    pub async fn command_timeout<S: AsRef<str>>(&self, words: &[S], timeout: Duration) -> RosResult<CommandResult> {
        if self.is_closed() {
            return Err(RosError::new("Connection to the router is closed", ErrorKind::Network));
        }
        let tag = self.next_tag();
        let (tx, rx) = oneshot::channel();
        self.inner.pending.lock().insert(tag.clone(), Pending { re: Vec::new(), trap: None, done: Some(tx), stream: None, cancelled: false });
        self.write(words, &tag);
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(r)) => r,
            Ok(Err(_)) => Err(RosError::new("Connection closed", ErrorKind::Network)),
            Err(_) => {
                self.inner.pending.lock().remove(&tag);
                self.cancel_tag(&tag);
                let first = words.first().map(|w| w.as_ref().to_string()).unwrap_or_default();
                Err(RosError::new(format!("Router did not answer {first} within {} s", timeout.as_secs()), ErrorKind::Timeout))
            }
        }
    }

    /// Runs a command that keeps sending replies (such as /log/print =follow-only=) until cancelled.
    pub fn stream<S: AsRef<str>>(&self, words: &[S]) -> Stream {
        let tag = self.next_tag();
        let (tx, done) = oneshot::channel();
        let (rtx, records) = mpsc::unbounded_channel();
        if self.is_closed() {
            let _ = tx.send(Err(RosError::new("Connection to the router is closed", ErrorKind::Network)));
        } else {
            self.inner.pending.lock().insert(tag.clone(), Pending { re: Vec::new(), trap: None, done: Some(tx), stream: Some(rtx), cancelled: false });
            self.write(words, &tag);
        }
        Stream { records, done, tag }
    }

    pub fn cancel_stream(&self, tag: &str) {
        let mut p = self.inner.pending.lock();
        match p.get_mut(tag) {
            Some(s) if !s.cancelled => s.cancelled = true,
            _ => return,
        }
        drop(p);
        self.cancel_tag(tag);
    }

    /// /cancel gets a tag of its own so its reply can't be mistaken for another command's.
    fn cancel_tag(&self, tag: &str) {
        if self.is_closed() {
            return;
        }
        let t = self.next_tag();
        let (tx, _rx) = oneshot::channel();
        self.inner.pending.lock().insert(t.clone(), Pending { re: Vec::new(), trap: None, done: Some(tx), stream: None, cancelled: false });
        self.write(&["/cancel".to_string(), format!("=tag={tag}")], &t);
        let inner = self.inner.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(5)).await;
            inner.pending.lock().remove(&t);
        });
    }

    /// `print` with arguments like (".proplist", "a,b") → =.proplist=a,b, and query words.
    pub async fn print(&self, path: &str, args: &[(&str, &str)], queries: &[&str]) -> RosResult<Vec<ApiRecord>> {
        let mut words = vec![format!("{path}/print")];
        words.extend(args.iter().map(|(k, v)| format!("={k}={v}")));
        words.extend(queries.iter().map(|q| q.to_string()));
        Ok(self.command(&words).await?.re)
    }

    pub async fn print_all(&self, path: &str) -> RosResult<Vec<ApiRecord>> {
        self.print(path, &[], &[]).await
    }

    pub fn close(&self) {
        if self.inner.closed.swap(true, Ordering::SeqCst) {
            return;
        }
        let _ = self.inner.write_tx.send(encode_sentence(&["/quit"]));
        let err = RosError::new("Connection closed", ErrorKind::Network);
        self.inner.fail_all(&err);
        // The writer sends /quit and stops; the reader stops when the router closes the socket.
        let tasks: Vec<AbortHandle> = self.inner.tasks.lock().drain(..).collect();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(500)).await;
            for t in tasks {
                t.abort();
            }
        });
    }
}

impl Drop for RouterOSClient {
    fn drop(&mut self) {
        if !self.is_closed() && tokio::runtime::Handle::try_current().is_ok() {
            self.close();
        }
    }
}

// ---------- Opening the socket ----------

async fn open(opts: &ClientOptions) -> RosResult<(Box<dyn Io>, Option<String>)> {
    let host = opts.host.as_str();
    let addrs: Vec<std::net::SocketAddr> = match tokio::net::lookup_host((host, opts.port)).await {
        Ok(a) => a.collect(),
        Err(_) => return Err(RosError::new(format!("Could not resolve \"{host}\""), ErrorKind::Network)),
    };
    let mut last_err = None;
    let mut tcp = None;
    for a in addrs {
        match TcpStream::connect(a).await {
            Ok(s) => {
                tcp = Some(s);
                break;
            }
            Err(e) => last_err = Some(e),
        }
    }
    let tcp = match tcp {
        Some(t) => t,
        None => {
            let e = last_err.unwrap_or_else(|| std::io::Error::other("no address"));
            return Err(network_error(&e, host, opts.port, opts.tls));
        }
    };
    let _ = tcp.set_nodelay(true);
    set_keepalive(&tcp);
    if !opts.tls {
        return Ok((Box::new(tcp), None));
    }

    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = rustls::ClientConfig::builder_with_provider(provider.clone())
        .with_protocol_versions(&[&rustls::version::TLS13, &rustls::version::TLS12])
        .map_err(|e| RosError::new(format!("TLS error: {e}"), ErrorKind::Tls))?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(Tofu(provider)))
        .with_no_client_auth();
    let connector = tokio_rustls::TlsConnector::from(Arc::new(config));
    let name = match host.parse::<std::net::IpAddr>() {
        Ok(ip) => rustls::pki_types::ServerName::IpAddress(ip.into()),
        Err(_) => rustls::pki_types::ServerName::try_from(host.to_string())
            .map_err(|_| RosError::new(format!("Could not resolve \"{host}\""), ErrorKind::Network))?,
    };
    let stream = connector.connect(name, tcp).await.map_err(|e| {
        if e.kind() == std::io::ErrorKind::ConnectionReset || e.kind() == std::io::ErrorKind::UnexpectedEof {
            RosError::new("The router closed the TLS connection. Does the api-ssl service have a certificate?", ErrorKind::Network)
        } else {
            RosError::new(format!("TLS error: {e}. Does the api-ssl service have a certificate?"), ErrorKind::Tls)
        }
    })?;
    let fp = stream.get_ref().1.peer_certificates().and_then(|c| c.first()).map(|c| fingerprint(c.as_ref()));
    if let (Some(expected), Some(fp)) = (&opts.expected_fingerprint, &fp) {
        if expected != fp {
            return Err(RosError::new(
                "The router's certificate has changed since the last connection. If you replaced it, edit the router and reset the saved certificate.",
                ErrorKind::Tls,
            ));
        }
    }
    Ok((Box::new(stream), fp))
}

/// Notices a router that went away without closing the connection (as the Electron version: 15 s).
fn set_keepalive(tcp: &TcpStream) {
    let ka = socket2::TcpKeepalive::new().with_time(Duration::from_secs(15));
    let _ = socket2::SockRef::from(tcp).set_tcp_keepalive(&ka);
}

/// "AB:CD:…" – SHA-256 of the certificate, as Node's fingerprint256.
pub fn fingerprint(der: &[u8]) -> String {
    hex_encode(&Sha256::digest(der), ":").to_uppercase()
}

fn hex_encode(bytes: &[u8], sep: &str) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(sep)
}

fn hex_decode(s: &str) -> Vec<u8> {
    (0..s.len() / 2).filter_map(|i| u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).ok()).collect()
}

/// RouterOS almost always uses self-signed certificates. Instead of CA validation the certificate
/// fingerprint is remembered on first connect and rejected if it changes (checked after the handshake).
/// The handshake signatures are still verified, so the router must own the certificate's key.
#[derive(Debug)]
struct Tofu(Arc<rustls::crypto::CryptoProvider>);

impl rustls::client::danger::ServerCertVerifier for Tofu {
    fn verify_server_cert(
        &self,
        _end_entity: &rustls::pki_types::CertificateDer<'_>,
        _intermediates: &[rustls::pki_types::CertificateDer<'_>],
        _server_name: &rustls::pki_types::ServerName<'_>,
        _ocsp_response: &[u8],
        _now: rustls::pki_types::UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.0.signature_verification_algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.0.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

fn network_error(err: &std::io::Error, host: &str, port: u16, tls: bool) -> RosError {
    use std::io::ErrorKind as K;
    let (msg, kind) = match err.kind() {
        K::ConnectionRefused => (
            format!("Connection refused on port {port}. Is the {} service enabled (IP → Services)?", if tls { "api-ssl" } else { "api" }),
            ErrorKind::Network,
        ),
        K::HostUnreachable | K::NetworkUnreachable => (format!("No route to {host}"), ErrorKind::Network),
        K::TimedOut => (format!("No response from {host}:{port}"), ErrorKind::Timeout),
        K::ConnectionReset => (
            if tls {
                "The router closed the TLS connection. Does the api-ssl service have a certificate?".to_string()
            } else {
                "The router closed the connection. Check that your IP is allowed for the api service.".to_string()
            },
            ErrorKind::Network,
        ),
        _ => (format!("Network error: {err}"), ErrorKind::Network),
    };
    RosError::new(msg, kind)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lengths_round_trip() {
        for len in [0usize, 1, 0x7f, 0x80, 0x3fff, 0x4000, 0x1f_ffff, 0x20_0000, 0x0fff_ffff, 0x1000_0000] {
            let mut out = Vec::new();
            encode_length(len, &mut out);
            out.resize(out.len() + 8, 0);
            let (l, _) = read_length(&out, 0).unwrap().unwrap();
            assert_eq!(l, len);
        }
    }

    #[test]
    fn parses_split_sentences() {
        let bytes = encode_sentence(&["!re", "=name=ether1", ".tag=3"]);
        let mut p = SentenceParser::default();
        let mut got = Vec::new();
        for b in bytes.chunks(3) {
            got.extend(p.push(b).unwrap());
        }
        assert_eq!(got, vec![vec!["!re".to_string(), "=name=ether1".into(), ".tag=3".into()]]);
        let (attrs, tag) = parse_attributes(&got[0][1..]);
        assert_eq!(attrs.get("name").unwrap(), "ether1");
        assert_eq!(tag.as_deref(), Some("3"));
    }

    #[test]
    fn latin1_fallback() {
        assert_eq!(decode_word(&[0x66, 0xe6, 0x72]), "fær");
    }
}
