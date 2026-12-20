//! Windows DPAPI-backed credential vault (`secrets.json`).
//! Plaintext API keys are encrypted via `CryptProtectData` (current-user scope)
//! before touching disk and are never written to `config.json` or logs.

use crate::models::{Result, SnaplexError};
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[cfg(windows)]
pub fn protect_bytes(plaintext: &[u8]) -> Result<Vec<u8>> {
    use core::ffi::c_void;
    use windows::Win32::Foundation::{LocalFree, HLOCAL};
    use windows::Win32::Security::Cryptography::{
        CryptProtectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };

    if plaintext.is_empty() {
        return Ok(Vec::new());
    }

    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: u32::try_from(plaintext.len())
            .map_err(|_| SnaplexError::Storage("secret too large for DPAPI".into()))?,
        pbData: plaintext.as_ptr() as *mut u8,
    };
    let mut out_blob = CRYPT_INTEGER_BLOB::default();

    unsafe {
        CryptProtectData(
            &in_blob,
            None,
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
        .map_err(|e| SnaplexError::Storage(format!("CryptProtectData failed: {e}")))?;

        let slice = std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize);
        let encrypted = slice.to_vec();
        let _ = LocalFree(Some(HLOCAL(out_blob.pbData as *mut c_void)));
        Ok(encrypted)
    }
}

#[cfg(windows)]
pub fn unprotect_bytes(ciphertext: &[u8]) -> Result<Vec<u8>> {
    use core::ffi::c_void;
    use windows::Win32::Foundation::{LocalFree, HLOCAL};
    use windows::Win32::Security::Cryptography::{
        CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };

    if ciphertext.is_empty() {
        return Ok(Vec::new());
    }

    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: u32::try_from(ciphertext.len())
            .map_err(|_| SnaplexError::Storage("ciphertext too large for DPAPI".into()))?,
        pbData: ciphertext.as_ptr() as *mut u8,
    };
    let mut out_blob = CRYPT_INTEGER_BLOB::default();

    unsafe {
        CryptUnprotectData(
            &in_blob,
            None,
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
        .map_err(|e| SnaplexError::Storage(format!("CryptUnprotectData failed: {e}")))?;

        let slice = std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize);
        let decrypted = slice.to_vec();
        let _ = LocalFree(Some(HLOCAL(out_blob.pbData as *mut c_void)));
        Ok(decrypted)
    }
}

#[cfg(not(windows))]
pub fn protect_bytes(_plaintext: &[u8]) -> Result<Vec<u8>> {
    Err(SnaplexError::Storage(
        "DPAPI encryption is only available on Windows".into(),
    ))
}

#[cfg(not(windows))]
pub fn unprotect_bytes(_ciphertext: &[u8]) -> Result<Vec<u8>> {
    Err(SnaplexError::Storage(
        "DPAPI decryption is only available on Windows".into(),
    ))
}

/// Encrypted credential store persisted as `key_ref -> base64(DPAPI ciphertext)` in JSON.
pub struct SecretVault {
    path: PathBuf,
    entries: BTreeMap<String, String>,
}

impl SecretVault {
    /// Load an existing vault from `path`, or create an empty in-memory vault if missing.
    pub fn open(path: impl Into<PathBuf>) -> Result<Self> {
        let path = path.into();
        let entries = if path.exists() {
            let raw = std::fs::read_to_string(&path)?;
            if raw.trim().is_empty() {
                BTreeMap::new()
            } else {
                serde_json::from_str::<BTreeMap<String, String>>(&raw).map_err(|e| {
                    SnaplexError::Storage(format!("parse secret vault {}: {e}", path.display()))
                })?
            }
        } else {
            BTreeMap::new()
        };
        Ok(Self { path, entries })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn set_secret(&mut self, key_ref: &str, plaintext: &str) -> Result<()> {
        let trimmed = plaintext.trim();
        if trimmed.is_empty() {
            return self.delete_secret(key_ref);
        }
        let cipher = protect_bytes(trimmed.as_bytes())?;
        let encoded = BASE64.encode(cipher);
        let prev = self.entries.insert(key_ref.to_string(), encoded);
        if let Err(e) = self.flush() {
            match prev {
                Some(old) => {
                    self.entries.insert(key_ref.to_string(), old);
                }
                None => {
                    self.entries.remove(key_ref);
                }
            }
            return Err(e);
        }
        Ok(())
    }

    pub fn get_secret(&self, key_ref: &str) -> Result<Option<String>> {
        let Some(encoded) = self.entries.get(key_ref) else {
            return Ok(None);
        };
        let cipher = BASE64.decode(encoded).map_err(|e| {
            SnaplexError::Storage(format!("decode secret ciphertext for {key_ref}: {e}"))
        })?;
        let plain = unprotect_bytes(&cipher)?;
        let text = String::from_utf8(plain).map_err(|e| {
            SnaplexError::Storage(format!("secret for {key_ref} is not valid UTF-8: {e}"))
        })?;
        Ok(Some(text))
    }

    pub fn delete_secret(&mut self, key_ref: &str) -> Result<()> {
        if let Some(prev) = self.entries.remove(key_ref) {
            if let Err(e) = self.flush() {
                self.entries.insert(key_ref.to_string(), prev);
                return Err(e);
            }
        }
        Ok(())
    }

    pub fn has_secret(&self, key_ref: &str) -> bool {
        self.entries.contains_key(key_ref)
    }

    pub fn list_key_refs(&self) -> Vec<String> {
        self.entries.keys().cloned().collect()
    }

    fn flush(&self) -> Result<()> {
        let payload = serde_json::to_string_pretty(&self.entries)
            .map_err(|e| SnaplexError::Storage(format!("serialize secret vault: {e}")))?;
        crate::storage::atomic_write_file(&self.path, payload.as_bytes())
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn dpapi_roundtrip_and_vault_persistence() {
        let secret = "sk-snaplex-dpapi-test-9876543210-中文密钥";
        let encrypted = protect_bytes(secret.as_bytes()).expect("protect_bytes");
        assert_ne!(encrypted, secret.as_bytes());
        let decrypted = unprotect_bytes(&encrypted).expect("unprotect_bytes");
        assert_eq!(String::from_utf8(decrypted).unwrap(), secret);

        let dir = std::env::temp_dir().join(format!("snaplex_vault_test_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let vault_path = dir.join("secrets.json");

        {
            let mut vault = SecretVault::open(&vault_path).expect("open new vault");
            vault.set_secret("deepseek", secret).expect("set_secret");
            assert!(vault.has_secret("deepseek"));
            assert_eq!(vault.list_key_refs(), vec!["deepseek".to_string()]);
        }

        // Plaintext secret must never appear on disk in secrets.json
        let disk_raw = std::fs::read_to_string(&vault_path).unwrap();
        assert!(!disk_raw.contains("sk-snaplex-dpapi-test"));

        {
            let mut vault = SecretVault::open(&vault_path).expect("reopen vault");
            assert_eq!(
                vault.get_secret("deepseek").unwrap().as_deref(),
                Some(secret)
            );
            vault.delete_secret("deepseek").unwrap();
            assert!(!vault.has_secret("deepseek"));
            assert_eq!(vault.get_secret("deepseek").unwrap(), None);
        }

        let _ = std::fs::remove_dir_all(&dir);
    }
}
