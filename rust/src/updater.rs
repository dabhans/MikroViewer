// Update check against GitHub Releases. The native version has no installer yet, so a newer
// release is offered as a link to its release page.

use crate::types::UpdateStatus;

pub const RELEASE_REPO: &str = "dabhans/MikroViewer";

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

/// Asks GitHub for the latest release (blocking – run it off the UI thread).
pub fn check(current: &str) -> UpdateStatus {
    let url = format!("https://api.github.com/repos/{RELEASE_REPO}/releases/latest");
    let res = ureq::get(&url).header("Accept", "application/vnd.github+json").header("User-Agent", "MikroViewer").call();
    match res {
        Ok(mut r) => {
            let body: serde_json::Value = match r.body_mut().read_to_string().map_err(|e| e.to_string()).and_then(|t| serde_json::from_str(&t).map_err(|e| e.to_string())) {
                Ok(v) => v,
                Err(e) => return UpdateStatus::Error(format!("Unexpected answer from GitHub: {e}")),
            };
            let version = body.get("tag_name").and_then(|v| v.as_str()).unwrap_or("").trim_start_matches('v').to_string();
            let page = body.get("html_url").and_then(|v| v.as_str()).map(str::to_string).unwrap_or_else(|| format!("https://github.com/{RELEASE_REPO}/releases/latest"));
            if !version.is_empty() && newer(&version, current) { UpdateStatus::Available { version, url: page } } else { UpdateStatus::None }
        }
        Err(ureq::Error::StatusCode(404)) => UpdateStatus::Error("No release has been published yet.".into()),
        Err(ureq::Error::StatusCode(code)) => UpdateStatus::Error(format!("GitHub answered {code}")),
        Err(_) => UpdateStatus::Error("Could not reach GitHub. Check the internet connection.".into()),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn versions() {
        assert!(super::newer("0.6.0", "0.5.0"));
        assert!(super::newer("v1.0.0", "0.9.9"));
        assert!(!super::newer("0.5.0", "0.5.0"));
        assert!(!super::newer("0.4.9-beta", "0.5.0"));
    }
}
