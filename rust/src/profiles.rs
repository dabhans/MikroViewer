// Stores router profiles locally in the user's app data folder (routers.json, the same layout as
// the Electron version). Passwords are encrypted with Windows DPAPI for the signed-in user and
// stored with a "dpapi:" prefix. The Electron version's passwords (encrypted with Chromium's
// safeStorage) can't be read here: such a router asks for its password again.

use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::settings::write_atomic;
use crate::types::{ProfileInput, RouterProfile};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredRouter {
    pub id: String,
    pub name: String,
    pub host: String,
    pub port: u16,
    pub username: String,
    pub use_tls: bool,
    pub auto_connect: bool,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub tls_fingerprint: Option<String>,
    /// "dpapi:" + base64 of the encrypted password (or the Electron version's safeStorage base64).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub password: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct StoreFile {
    version: u32,
    routers: Vec<StoredRouter>,
}

const DPAPI_PREFIX: &str = "dpapi:";

pub struct ProfileStore {
    file: PathBuf,
    routers: Vec<StoredRouter>,
    /// Used when the OS offers no encryption – the password is then only kept in memory.
    memory_passwords: HashMap<String, String>,
}

impl ProfileStore {
    pub fn new(file: PathBuf) -> Self {
        let routers = match fs::read_to_string(&file) {
            Ok(text) => match serde_json::from_str::<StoreFile>(&text) {
                Ok(f) => f.routers,
                Err(e) => {
                    eprintln!("Could not read router profiles: {e}");
                    Vec::new()
                }
            },
            Err(_) => Vec::new(),
        };
        ProfileStore { file, routers, memory_passwords: HashMap::new() }
    }

    fn persist(&self) {
        let data = StoreFile { version: 1, routers: self.routers.clone() };
        if let Err(e) = write_atomic(&self.file, &serde_json::to_string_pretty(&data).unwrap_or_default()) {
            eprintln!("Could not save router profiles: {e}");
        }
    }

    fn has_password(&self, r: &StoredRouter) -> bool {
        r.password.as_deref().is_some_and(|p| p.starts_with(DPAPI_PREFIX)) || self.memory_passwords.contains_key(&r.id)
    }

    fn to_profile(&self, r: &StoredRouter) -> RouterProfile {
        RouterProfile {
            id: r.id.clone(),
            name: r.name.clone(),
            host: r.host.clone(),
            port: r.port,
            username: r.username.clone(),
            use_tls: r.use_tls,
            auto_connect: r.auto_connect,
            has_password: self.has_password(r),
            tls_fingerprint: r.tls_fingerprint.clone(),
        }
    }

    pub fn list(&self) -> Vec<RouterProfile> {
        self.routers.iter().map(|r| self.to_profile(r)).collect()
    }

    pub fn get(&self, id: &str) -> Option<&StoredRouter> {
        self.routers.iter().find(|r| r.id == id)
    }

    pub fn get_password(&self, id: &str) -> String {
        if let Some(enc) = self.get(id).and_then(|r| r.password.as_deref()).and_then(|p| p.strip_prefix(DPAPI_PREFIX)) {
            if let Some(p) = dpapi::decrypt(enc) {
                return p;
            }
            eprintln!("Could not decrypt the password of router {id}");
        }
        self.memory_passwords.get(id).cloned().unwrap_or_default()
    }

    pub fn save(&mut self, input: &ProfileInput) -> RouterProfile {
        let existing = input.id.as_deref().and_then(|id| self.get(id)).cloned();
        let id = existing.as_ref().map(|e| e.id.clone()).unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let host = input.host.trim().to_string();
        let port = input.port as u16;
        let host_changed = existing.as_ref().is_some_and(|e| e.host != host || e.port != port || e.use_tls != input.use_tls);
        let mut router = StoredRouter {
            id: id.clone(),
            name: input.name.trim().to_string(),
            host,
            port,
            username: input.username.trim().to_string(),
            use_tls: input.use_tls,
            auto_connect: input.auto_connect,
            // New address = new certificate; otherwise keep the known fingerprint.
            tls_fingerprint: if host_changed || input.reset_fingerprint { None } else { existing.as_ref().and_then(|e| e.tls_fingerprint.clone()) },
            password: existing.as_ref().and_then(|e| e.password.clone()),
        };
        if let Some(pw) = &input.password {
            match dpapi::encrypt(pw) {
                Some(enc) => router.password = Some(format!("{DPAPI_PREFIX}{enc}")),
                None => {
                    router.password = None;
                    self.memory_passwords.insert(id.clone(), pw.clone());
                }
            }
        }
        match self.routers.iter().position(|r| r.id == id) {
            Some(i) => self.routers[i] = router.clone(),
            None => self.routers.push(router.clone()),
        }
        self.persist();
        self.to_profile(&router)
    }

    /// Gives an unnamed profile the router's identity as its name. Returns true if it changed.
    pub fn name_if_empty(&mut self, id: &str, name: &str) -> bool {
        let Some(r) = self.routers.iter_mut().find(|r| r.id == id) else { return false };
        if !r.name.is_empty() || name.is_empty() {
            return false;
        }
        r.name = name.to_string();
        self.persist();
        true
    }

    pub fn set_fingerprint(&mut self, id: &str, fingerprint: Option<String>) {
        if let Some(r) = self.routers.iter_mut().find(|r| r.id == id) {
            r.tls_fingerprint = fingerprint;
            self.persist();
        }
    }

    pub fn delete(&mut self, id: &str) {
        self.routers.retain(|r| r.id != id);
        self.memory_passwords.remove(id);
        self.persist();
    }
}

mod b64 {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

    pub fn encode(data: &[u8]) -> String {
        let mut out = String::new();
        for chunk in data.chunks(3) {
            let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
            let n = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
            for i in 0..4 {
                if i <= chunk.len() {
                    out.push(ALPHABET[((n >> (18 - 6 * i)) & 63) as usize] as char);
                } else {
                    out.push('=');
                }
            }
        }
        out
    }

    pub fn decode(s: &str) -> Option<Vec<u8>> {
        let mut out = Vec::new();
        let mut buf = 0u32;
        let mut bits = 0;
        for c in s.bytes().filter(|c| *c != b'=') {
            let v = ALPHABET.iter().position(|a| *a == c)? as u32;
            buf = (buf << 6) | v;
            bits += 6;
            if bits >= 8 {
                bits -= 8;
                out.push((buf >> bits) as u8);
            }
        }
        Some(out)
    }
}

#[cfg(windows)]
mod dpapi {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData};

    fn blob(data: &[u8]) -> CRYPT_INTEGER_BLOB {
        CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_ptr() as *mut u8 }
    }

    unsafe fn take(out: CRYPT_INTEGER_BLOB) -> Vec<u8> {
        let v = unsafe { std::slice::from_raw_parts(out.pbData, out.cbData as usize) }.to_vec();
        unsafe { LocalFree(out.pbData as _) };
        v
    }

    pub fn encrypt(text: &str) -> Option<String> {
        let input = blob(text.as_bytes());
        let mut out = CRYPT_INTEGER_BLOB { cbData: 0, pbData: std::ptr::null_mut() };
        let ok = unsafe { CryptProtectData(&input, std::ptr::null(), std::ptr::null(), std::ptr::null(), std::ptr::null(), CRYPTPROTECT_UI_FORBIDDEN, &mut out) };
        if ok == 0 {
            return None;
        }
        Some(super::b64::encode(&unsafe { take(out) }))
    }

    pub fn decrypt(b64: &str) -> Option<String> {
        let data = super::b64::decode(b64)?;
        let input = blob(&data);
        let mut out = CRYPT_INTEGER_BLOB { cbData: 0, pbData: std::ptr::null_mut() };
        let ok = unsafe {
            CryptUnprotectData(&input, std::ptr::null_mut(), std::ptr::null(), std::ptr::null(), std::ptr::null(), CRYPTPROTECT_UI_FORBIDDEN, &mut out)
        };
        if ok == 0 {
            return None;
        }
        String::from_utf8(unsafe { take(out) }).ok()
    }
}

#[cfg(not(windows))]
mod dpapi {
    pub fn encrypt(_text: &str) -> Option<String> {
        None
    }
    pub fn decrypt(_b64: &str) -> Option<String> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_round_trip() {
        for s in ["", "a", "ab", "abc", "abcd", "hello world!"] {
            assert_eq!(b64::decode(&b64::encode(s.as_bytes())).unwrap(), s.as_bytes());
        }
        assert_eq!(b64::encode(b"Man"), "TWFu");
    }

    #[test]
    #[cfg(windows)]
    fn stores_encrypted_password() {
        let file = std::env::temp_dir().join(format!("mv-routers-{}.json", uuid::Uuid::new_v4()));
        let mut s = ProfileStore::new(file.clone());
        let p = s.save(&ProfileInput { name: "".into(), host: " 10.0.0.1 ".into(), port: 8728, username: "admin".into(), password: Some("sécret".into()), ..Default::default() });
        assert!(p.has_password);
        let text = fs::read_to_string(&file).unwrap();
        assert!(!text.contains("sécret") && text.contains("dpapi:"));
        let s2 = ProfileStore::new(file.clone());
        assert_eq!(s2.get_password(&p.id), "sécret");
        assert_eq!(s2.list()[0].host, "10.0.0.1");
        let _ = fs::remove_file(file);
    }
}
