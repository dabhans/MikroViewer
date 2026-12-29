// Updates from GitHub Releases. The installed app downloads the new installer, checks it against
// the checksum in the release's latest.yml and runs it; the portable exe can't replace itself, so
// it only gets a link to the release page.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha512};

use crate::types::UpdateStatus;

pub const VERSION: &str = env!("MV_VERSION");
/// Must match `publish` in electron-builder.yml.
pub const RELEASE_REPO: &str = "dabhans/MikroViewer";
const MAX_INSTALLER: u64 = 500 * 1024 * 1024;

fn parse(v: &str) -> [u64; 3] {
    let core = v.trim_start_matches('v').split('-').next().unwrap_or("");
    let mut out = [0; 3];
    for (i, p) in core.split('.').take(3).enumerate() {
        out[i] = p.parse().unwrap_or(0);
    }
    out
}

pub fn newer(a: &str, b: &str) -> bool {
    parse(a) > parse(b)
}

/// A local feed for testing: MIKROVIEWER_UPDATE_URL=http://127.0.0.1:8090/
fn test_feed() -> Option<String> {
    std::env::var("MIKROVIEWER_UPDATE_URL").ok().filter(|u| !u.is_empty()).map(|u| if u.ends_with('/') { u } else { u + "/" })
}

/// True when the program was installed: the installer puts its uninstaller next to the exe.
pub fn installed() -> bool {
    std::env::current_exe().is_ok_and(|exe| exe.file_name().is_some_and(|n| exe.with_file_name(format!("Uninstall {}", n.to_string_lossy())).exists()))
}

pub fn release_page(version: &str) -> String {
    format!("https://github.com/{RELEASE_REPO}/releases/tag/v{version}")
}

fn friendly(e: ureq::Error) -> String {
    match e {
        ureq::Error::StatusCode(404) => "No release has been published yet.".into(),
        ureq::Error::StatusCode(code) => format!("GitHub answered {code}"),
        _ => "Could not reach GitHub. Check the internet connection.".into(),
    }
}

/// An HTTPS request. ureq uses the process' crypto provider: ring, as the router connections do.
#[allow(deprecated)] // Only means ring has no post-quantum key exchange.
fn get(url: &str) -> Result<ureq::http::Response<ureq::Body>, String> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    ureq::get(url).header("User-Agent", "MikroViewer").call().map_err(friendly)
}

fn get_text(url: &str) -> Result<String, String> {
    let mut res = get(url)?;
    res.body_mut().read_to_string().map_err(|e| format!("Unexpected answer from GitHub: {e}"))
}

fn latest_version() -> Result<String, String> {
    if let Some(feed) = test_feed() {
        return Ok(Installer::parse(&get_text(&format!("{feed}latest.yml"))?)?.version);
    }
    let text = get_text(&format!("https://api.github.com/repos/{RELEASE_REPO}/releases/latest"))?;
    let body: serde_json::Value = serde_json::from_str(&text).map_err(|e| format!("Unexpected answer from GitHub: {e}"))?;
    Ok(body.get("tag_name").and_then(|v| v.as_str()).unwrap_or("").trim_start_matches('v').to_string())
}

/// Asks GitHub for the latest release (blocking – run it off the UI thread).
pub fn check() -> UpdateStatus {
    match latest_version() {
        Ok(version) if newer(&version, VERSION) => UpdateStatus::Available { version },
        Ok(_) => UpdateStatus::None,
        Err(error) => UpdateStatus::Error { version: None, error },
    }
}

/// What latest.yml (written by electron-builder) says about the installer.
#[derive(Debug, PartialEq)]
struct Installer {
    version: String,
    file: String,
    /// Base64, as in latest.yml.
    sha512: String,
}

impl Installer {
    fn parse(yml: &str) -> Result<Installer, String> {
        // Only the top-level values; the same ones are repeated, indented, under `files`.
        let value = |key: &str| {
            yml.lines()
                .find_map(|l| l.strip_prefix(key)?.strip_prefix(':'))
                .map(|v| v.trim().trim_matches(['\'', '"']).to_string())
                .filter(|v| !v.is_empty())
                .ok_or_else(|| format!("The release information has no {key}"))
        };
        let file = value("path")?;
        if !file.ends_with(".exe") || !file.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_')) {
            return Err("The release information has an invalid file name".into());
        }
        Ok(Installer { version: value("version")?, file, sha512: value("sha512")? })
    }
}

/// Downloads the installer of this version and returns its path once its checksum is verified
/// (blocking – run it off the UI thread).
pub fn download(version: &str, mut progress: impl FnMut(f32)) -> Result<PathBuf, String> {
    let base = test_feed().unwrap_or_else(|| format!("https://github.com/{RELEASE_REPO}/releases/download/v{version}/"));
    let info = Installer::parse(&get_text(&format!("{base}latest.yml"))?)?;
    if info.version != version {
        return Err("A newer version was just published. Check for updates again.".into());
    }
    let dir = std::env::temp_dir().join("MikroViewer-update");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).map_err(|e| format!("Could not save the update: {e}"))?;
    let path = dir.join(&info.file);
    if let Err(e) = fetch(&format!("{base}{}", info.file), &path, &info.sha512, &mut progress) {
        let _ = std::fs::remove_dir_all(&dir);
        return Err(e);
    }
    Ok(path)
}

fn fetch(url: &str, path: &Path, sha512: &str, progress: &mut impl FnMut(f32)) -> Result<(), String> {
    let mut res = get(url)?;
    let total = res.body().content_length().unwrap_or(0);
    let mut body = res.body_mut().as_reader().take(MAX_INSTALLER);
    let mut file = std::fs::File::create(path).map_err(|e| format!("Could not save the update: {e}"))?;
    let mut hash = Sha512::new();
    let mut buf = vec![0u8; 64 * 1024];
    let mut done = 0u64;
    loop {
        let n = body.read(&mut buf).map_err(|_| "The download was interrupted.".to_string())?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
        file.write_all(&buf[..n]).map_err(|e| format!("Could not save the update: {e}"))?;
        done += n as u64;
        if total > 0 {
            progress(done as f32 / total as f32);
        }
    }
    if crate::profiles::b64::encode(&hash.finalize()) != sha512 {
        return Err("The downloaded update is damaged. Try again.".into());
    }
    Ok(())
}

/// Starts the downloaded installer. It waits for this program to close, installs without asking
/// into the same folder and, with `restart`, starts the new version.
pub fn run_installer(path: &Path, restart: bool) -> std::io::Result<()> {
    let mut cmd = std::process::Command::new(path);
    cmd.args(["--updated", "/S"]);
    if restart {
        cmd.arg("--force-run");
    }
    cmd.spawn().map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        assert!(newer("0.6.0", "0.5.0"));
        assert!(newer("v1.0.0", "0.9.9"));
        assert!(!newer("0.5.0", "0.5.0"));
        assert!(!newer("0.4.9-beta", "0.5.0"));
    }

    const YML: &str = "version: 0.6.0\nfiles:\n  - url: MikroViewer-Setup-0.6.0.exe\n    sha512: inner==\n    size: 5\npath: MikroViewer-Setup-0.6.0.exe\nsha512: abc+/==\nreleaseDate: '2026-12-12T10:00:00.000Z'\n";

    #[test]
    fn reads_latest_yml() {
        let i = Installer::parse(YML).unwrap();
        assert_eq!(i, Installer { version: "0.6.0".into(), file: "MikroViewer-Setup-0.6.0.exe".into(), sha512: "abc+/==".into() });
    }

    #[test]
    fn refuses_other_paths() {
        for bad in ["..\\\\evil.exe", "../evil.exe", "C:/evil.exe", "setup.bat"] {
            assert!(Installer::parse(&YML.replace("path: MikroViewer-Setup-0.6.0.exe", &format!("path: {bad}"))).is_err(), "{bad}");
        }
    }
}
