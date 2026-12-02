//! `lib/backend/configCrypto.ts`: the encrypted connection file.
//!
//! `{format: "dbx-encrypted", version: 1, salt, iv, data}` with base64 fields. The key is
//! PBKDF2-HMAC-SHA256 (100 000 rounds) over the passphrase's UTF-8 bytes and the salt, 256 bits;
//! the cipher is AES-256-GCM with a 12-byte IV and the 16-byte tag appended to `data`.
//!
//! Key derivation is CPU heavy: callers run it on `services::runtime()`, never on the UI thread.
//! The passphrase is only borrowed here; nothing keeps or logs it.

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine as _;
use serde_json::{json, Value};
use sha2::Sha256;

use super::TransferError;

/// `PBKDF2_ITERATIONS`.
pub const PBKDF2_ITERATIONS: u32 = 100_000;
/// The AES-GCM IV length `encryptConfig` draws.
pub const IV_LEN: usize = 12;

/// `isEncryptedConfig`.
pub fn is_encrypted_config(value: &Value) -> bool {
    let Some(object) = value.as_object() else { return false };
    object.get("format").and_then(Value::as_str) == Some("dbx-encrypted")
        && object.get("version").and_then(Value::as_u64) == Some(1)
        && ["salt", "iv", "data"].iter().all(|key| object.get(*key).is_some_and(Value::is_string))
}

fn derive_key(passphrase: &str, salt: &[u8]) -> [u8; 32] {
    let mut key = [0u8; 32];
    pbkdf2::pbkdf2_hmac::<Sha256>(passphrase.as_bytes(), salt, PBKDF2_ITERATIONS, &mut key);
    key
}

fn field(payload: &Value, name: &str) -> Result<Vec<u8>, TransferError> {
    let text = payload.get(name).and_then(Value::as_str).ok_or(TransferError::WrongPassphrase)?;
    BASE64.decode(text).map_err(|_| TransferError::WrongPassphrase)
}

/// `decryptConfig`: the plaintext JSON text. Every failure to open the payload (bad base64, a
/// wrong IV length, a failed tag check) is `WrongPassphrase`, which the dialog words as "Wrong
/// passphrase or corrupted file".
pub fn decrypt_config(payload: &Value, passphrase: &str) -> Result<String, TransferError> {
    let salt = field(payload, "salt")?;
    let iv = field(payload, "iv")?;
    let ciphertext = field(payload, "data")?;
    if iv.len() != IV_LEN {
        return Err(TransferError::WrongPassphrase);
    }
    let mut key = derive_key(passphrase, &salt);
    let cipher = Aes256Gcm::new_from_slice(&key).map_err(|_| TransferError::WrongPassphrase);
    key.fill(0);
    let plaintext =
        cipher?.decrypt(Nonce::from_slice(&iv), ciphertext.as_slice()).map_err(|_| TransferError::WrongPassphrase)?;
    Ok(String::from_utf8_lossy(&plaintext).into_owned())
}

/// `encryptConfig` with the salt and IV given, so a test can compare bytes with Vue's output (the
/// generator injects a fixed salt and IV). The export slice (P2.8 Task 10) draws them at random.
pub fn encrypt_config_with(
    json_text: &str,
    passphrase: &str,
    salt: &[u8],
    iv: &[u8; IV_LEN],
) -> Result<Value, TransferError> {
    let mut key = derive_key(passphrase, salt);
    let cipher = Aes256Gcm::new_from_slice(&key).map_err(|_| TransferError::WrongPassphrase);
    key.fill(0);
    let data =
        cipher?.encrypt(Nonce::from_slice(iv), json_text.as_bytes()).map_err(|_| TransferError::WrongPassphrase)?;
    Ok(json!({
        "format": "dbx-encrypted",
        "version": 1,
        "salt": BASE64.encode(salt),
        "iv": BASE64.encode(iv),
        "data": BASE64.encode(data),
    }))
}

/// `SALT_LEN` of `configCrypto.ts`.
pub const SALT_LEN: usize = 16;

/// `encryptConfig`: a fresh random salt and IV from the operating system, then
/// [`encrypt_config_with`]. Heavy (PBKDF2): run it on `services::runtime()`. The passphrase is only
/// borrowed.
pub fn encrypt_config(json_text: &str, passphrase: &str) -> Result<Value, TransferError> {
    use aes_gcm::aead::rand_core::RngCore;
    let mut salt = [0u8; SALT_LEN];
    let mut iv = [0u8; IV_LEN];
    aes_gcm::aead::OsRng.fill_bytes(&mut salt);
    aes_gcm::aead::OsRng.fill_bytes(&mut iv);
    encrypt_config_with(json_text, passphrase, &salt, &iv)
}
