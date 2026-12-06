//! Read-only registry access for Unity PlayerPrefs (`HKCU\Software\<Company>\<Product>`).

use serde::Serialize;
use std::os::windows::ffi::OsStrExt;
use windows_sys::Win32::Foundation::ERROR_SUCCESS;
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_READ, RegCloseKey, RegOpenKeyExW, RegQueryInfoKeyW,
};

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RegistryInfo {
    pub key: String,
    pub exists: bool,
    pub values: u32,
}

fn bad(s: &str) -> bool {
    s.is_empty() || s.contains('\\') || s.chars().any(char::is_control)
}

/// `KEY_READ` only; company/product with `\` or control characters give `exists: false`.
pub fn unity_player_prefs(company: &str, product: &str) -> RegistryInfo {
    let key = format!("HKCU\\Software\\{company}\\{product}");
    let none = RegistryInfo {
        key: key.clone(),
        exists: false,
        values: 0,
    };
    if bad(company) || bad(product) {
        return none;
    }
    let sub = format!("Software\\{company}\\{product}");
    let wide: Vec<u16> = std::ffi::OsStr::new(&sub)
        .encode_wide()
        .chain(Some(0))
        .collect();
    let mut h: HKEY = std::ptr::null_mut();
    // SAFETY: `wide` is nul-terminated; `h` is a valid out-pointer; the handle is closed below.
    let rc = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, wide.as_ptr(), 0, KEY_READ, &mut h) };
    if rc != ERROR_SUCCESS {
        return none;
    }
    let mut values: u32 = 0;
    // SAFETY: valid open key; unused out-params are null, which the API allows.
    let rc = unsafe {
        RegQueryInfoKeyW(
            h,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut values,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    // SAFETY: `h` was opened above and not yet closed.
    unsafe { RegCloseKey(h) };
    RegistryInfo {
        key,
        exists: true,
        values: if rc == ERROR_SUCCESS { values } else { 0 },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn player_prefs_rejects_bad_names() {
        let r = unity_player_prefs("a\\b", "c");
        assert!(!r.exists);
        assert_eq!(r.key, "HKCU\\Software\\a\\b\\c");
        assert!(!unity_player_prefs("x", "y\nz").exists);
        assert!(!unity_player_prefs("", "y").exists);
    }
}
