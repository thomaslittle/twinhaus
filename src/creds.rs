//! Secrets (service tokens, client secrets) in Windows Credential Manager,
//! never in `config.json` or the home document. Each is a generic credential
//! named `Twinhaus/<key>`, visible and removable in Control Panel.
//!
//! Harness runs (the e2e suite, staged screenshots) and unit tests use an
//! in-memory store instead, so they never read or write the user's real
//! credentials.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

const PREFIX: &str = "Twinhaus/";

fn memory() -> Option<&'static Mutex<HashMap<String, String>>> {
    static M: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
    let isolated = crate::app::manual_fixture()
        || cfg!(test)
        || crate::e2e::running()
        || std::env::var_os("TWINHAUS_SHOW").is_some_and(|value| !value.is_empty());
    isolated.then(|| M.get_or_init(|| Mutex::new(HashMap::new())))
}

/// Stores a secret (replacing any earlier one).
pub fn put(key: &str, secret: &str) -> anyhow::Result<()> {
    if let Some(m) = memory() {
        m.lock().unwrap_or_else(|e| e.into_inner()).insert(key.to_string(), secret.to_string());
        return Ok(());
    }
    os::put(&format!("{PREFIX}{key}"), secret)
}

/// Reads a secret, if stored.
pub fn get(key: &str) -> Option<String> {
    if let Some(m) = memory() {
        return m.lock().unwrap_or_else(|e| e.into_inner()).get(key).cloned();
    }
    os::get(&format!("{PREFIX}{key}"))
}

/// Forgets a secret (no error if it wasn't there).
pub fn delete(key: &str) {
    if let Some(m) = memory() {
        m.lock().unwrap_or_else(|e| e.into_inner()).remove(key);
        return;
    }
    os::delete(&format!("{PREFIX}{key}"));
}

#[cfg(target_os = "windows")]
mod os {
    use windows::core::{HSTRING, PWSTR};
    use windows::Win32::Security::Credentials::*;

    pub fn put(target: &str, secret: &str) -> anyhow::Result<()> {
        let mut name: Vec<u16> = target.encode_utf16().chain([0]).collect();
        let mut user: Vec<u16> = "Twinhaus".encode_utf16().chain([0]).collect();
        let mut blob = secret.as_bytes().to_vec();
        let cred = CREDENTIALW {
            Type: CRED_TYPE_GENERIC,
            TargetName: PWSTR(name.as_mut_ptr()),
            CredentialBlobSize: blob.len() as u32,
            CredentialBlob: blob.as_mut_ptr(),
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            UserName: PWSTR(user.as_mut_ptr()),
            ..Default::default()
        };
        // SAFETY: The credential points to owned buffers that live through the call.
        unsafe { CredWriteW(&cred, 0) }.map_err(|e| anyhow::anyhow!("Credential Manager: {e}"))
    }

    pub fn get(target: &str) -> Option<String> {
        let mut out: *mut CREDENTIALW = std::ptr::null_mut();
        // SAFETY: CredReadW returns a system-owned credential that is released with CredFree.
        unsafe {
            CredReadW(&HSTRING::from(target), CRED_TYPE_GENERIC, None, &mut out).ok()?;
            let c = &*out;
            let bytes = std::slice::from_raw_parts(c.CredentialBlob, c.CredentialBlobSize as usize).to_vec();
            CredFree(out as _);
            String::from_utf8(bytes).ok()
        }
    }

    pub fn delete(target: &str) {
        // SAFETY: The target string remains valid throughout the call.
        let _ = unsafe { CredDeleteW(&HSTRING::from(target), CRED_TYPE_GENERIC, None) };
    }
}

#[cfg(not(target_os = "windows"))]
mod os {
    pub fn put(_: &str, _: &str) -> anyhow::Result<()> {
        anyhow::bail!("Credential Manager is only available on Windows")
    }
    pub fn get(_: &str) -> Option<String> {
        None
    }
    pub fn delete(_: &str) {}
}

#[cfg(test)]
mod tests {
    #[test]
    fn tests_use_memory_not_the_real_store() {
        super::put("test/token", "s3cret").unwrap();
        assert_eq!(super::get("test/token").as_deref(), Some("s3cret"));
        super::delete("test/token");
        assert_eq!(super::get("test/token"), None);
    }
}
