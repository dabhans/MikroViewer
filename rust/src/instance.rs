// Only one MikroViewer may use a data folder at a time; two would both write the same logs.

#[cfg(windows)]
pub use windows::claim;

#[cfg(not(windows))]
pub fn claim(_data_dir: &std::path::Path) -> bool {
    true
}

#[cfg(windows)]
mod windows {
    use std::path::Path;

    use sha2::{Digest, Sha256};
    use windows_sys::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError};
    use windows_sys::Win32::System::Threading::CreateMutexW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{FindWindowW, IsIconic, SetForegroundWindow, ShowWindow, SW_RESTORE};

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain([0]).collect()
    }

    /// False when the folder is already in use; the running window is then brought to the front.
    /// The claim lasts until the program ends.
    pub fn claim(data_dir: &Path) -> bool {
        let key = data_dir.to_string_lossy().to_lowercase();
        let hash: String = Sha256::digest(key.as_bytes()).iter().take(12).map(|b| format!("{b:02x}")).collect();
        let name = wide(&format!("Local\\MikroViewer-{hash}"));
        unsafe {
            let handle = CreateMutexW(std::ptr::null(), 0, name.as_ptr());
            if handle.is_null() || GetLastError() != ERROR_ALREADY_EXISTS {
                return true;
            }
            let window = FindWindowW(std::ptr::null(), wide("MikroViewer").as_ptr());
            if !window.is_null() {
                if IsIconic(window) != 0 {
                    ShowWindow(window, SW_RESTORE);
                }
                SetForegroundWindow(window);
            }
        }
        false
    }

    #[cfg(test)]
    mod tests {
        #[test]
        fn second_claim_fails() {
            let dir = std::env::temp_dir().join(format!("mv-instance-{}", uuid::Uuid::new_v4()));
            assert!(super::claim(&dir));
            assert!(!super::claim(&dir));
            assert!(super::claim(&dir.join("other")));
        }
    }
}
