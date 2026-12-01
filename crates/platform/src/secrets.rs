//! Key storage: the system keychain where it answers, an encrypted file as the
//! primary store on Linux, and process memory only when neither can keep a key.
//!
//! Which one applies comes from a single table, `plan`, over the keychain's
//! availability and the OS. No keyring backend is compiled in on Linux, so the
//! encrypted file is the primary store there. `degraded` therefore means memory
//! alone: an install whose secrets survive in a file is not degraded, and saying
//! otherwise taught users to ignore the word. macOS and Windows use the system
//! keychain and drop to memory when it refuses.
//!
//! The file is AES-256-GCM under a key derived from a random salt in its
//! own header. The salt is not a secret and it travels with the file, so the
//! file is obfuscated, not protected: any process running as this user can read
//! it, and a copied file decrypts on another machine. What the random salt does
//! buy is that two installs never share a key, so a key derived on one install
//! says nothing about another. Nothing here defends against same-user access.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use rand::RngCore;
use sha2::{Digest, Sha256};

use openclicky_core::error::{Error, Result};
use openclicky_core::ports::{SecretString, Secrets};

const FILE_MAGIC: &[u8; 8] = b"OC2SEC02";
const SALT_LEN: usize = 16;
const NONCE_LEN: usize = 12;
const HEADER_LEN: usize = 8 + SALT_LEN + NONCE_LEN;
const KEY_LABEL: &[u8] = b"openclicky-secrets-file-v2";

/// Whether the system keychain answered at all.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Availability {
    /// The backend answered; it simply had no entry for the probe key. Only the
    /// non-Linux probe builds it, so a Linux build never constructs it.
    #[cfg_attr(target_os = "linux", allow(dead_code))]
    Usable,
    /// The backend could not be asked, or failed to answer.
    Unusable,
}

/// The OS the decision is made for. A value rather than `cfg!` so the table can be
/// checked on whichever machine runs the tests.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Os {
    Linux,
    Mac,
    Windows,
}

/// Where secrets live. Exactly one of the three at a time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Store {
    Keychain,
    File,
    Memory,
}

impl Store {
    /// The only store without persistence. A Linux install keeping its secrets in
    /// the encrypted file is not degraded, and calling it that taught users to
    /// ignore the warning that does mean something.
    fn is_degraded(self) -> bool {
        matches!(self, Self::Memory)
    }

    fn is_file(self) -> bool {
        matches!(self, Self::File)
    }
}

/// The whole rule, as four cells and no state to set up.
fn plan(keychain: Availability, os: Os) -> Store {
    match (os, keychain) {
        (Os::Linux, Availability::Unusable) => Store::File,
        (_, Availability::Usable) => Store::Keychain,
        (_, Availability::Unusable) => Store::Memory,
    }
}

/// A key nobody has saved, so the answer is about the backend rather than about the
/// user's data. `NoEntry` is the success case: the backend answered. Asked once, in
/// `new`, and the answer is kept in the store that `plan` chose.
#[cfg(not(target_os = "linux"))]
fn keychain_availability() -> (Availability, Option<String>) {
    const PROBE_KEY: &str = "keystore-availability-probe";
    match keyring::Entry::new("openclicky", PROBE_KEY).and_then(|entry| entry.get_password()) {
        Ok(_) | Err(keyring::Error::NoEntry) => (Availability::Usable, None),
        Err(e) => (Availability::Unusable, Some(e.to_string())),
    }
}

/// `keyring` is scoped to the non-Linux targets in crates/platform/Cargo.toml, so
/// there is nothing to ask here and the answer costs no probe. Enabling a Linux
/// backend would delete this function and nothing else.
#[cfg(target_os = "linux")]
fn keychain_availability() -> (Availability, Option<String>) {
    (
        Availability::Unusable,
        Some("the system keychain has no backend on this platform".to_string()),
    )
}

fn os() -> Os {
    if cfg!(target_os = "linux") {
        Os::Linux
    } else if cfg!(windows) {
        Os::Windows
    } else {
        Os::Mac
    }
}

pub struct PlatformSecrets {
    /// The backend's own words for why the system keychain is not being used.
    /// Recorded so a refusal can be told apart from a locked keychain or a
    /// missing backend instead of collapsing into "will not persist".
    degraded_reason: Mutex<Option<String>>,
    fallback_path: PathBuf,
    /// Chosen once, at construction, from `plan`. Demoted to memory only when a
    /// keychain write fails.
    chosen: Mutex<Store>,
    /// Why the encrypted file could not be read, when it exists but is not a file
    /// this build understands. Separate from `degraded_reason`: a damaged file says
    /// nothing about the keychain, so it must not switch the keychain off.
    file_problem: Mutex<Option<String>>,
    memory: Mutex<HashMap<String, Vec<u8>>>,
}

impl PlatformSecrets {
    pub fn new(data_dir: &Path) -> Self {
        let (availability, why) = keychain_availability();
        let secrets = Self::open(data_dir, plan(availability, os()));
        if let Some(why) = why {
            secrets.note_keychain_problem(why);
        }
        secrets
    }

    fn open(data_dir: &Path, store: Store) -> Self {
        std::fs::create_dir_all(data_dir).ok();
        Self {
            fallback_path: data_dir.join("secrets.enc"),
            chosen: Mutex::new(store),
            degraded_reason: Mutex::new(None),
            file_problem: Mutex::new(None),
            memory: Mutex::new(HashMap::new()),
        }
    }

    /// Kept apart from `give_up`: a probe that found no backend is not a failed
    /// write, and the store it produces may well be the durable one.
    fn note_keychain_problem(&self, why: String) {
        if let Ok(mut slot) = self.degraded_reason.lock() {
            slot.get_or_insert(why);
        }
    }

    // Only the system-key-store branches call this. Linux has no such
    // branch, and a `#[cfg]` here is honest where an `#[allow(dead_code)]` would
    // hide the next function that really is unused.
    #[cfg(not(target_os = "linux"))]
    fn give_up(&self, why: String) {
        self.set_store(Store::Memory);
        if let Ok(mut slot) = self.degraded_reason.lock() {
            slot.get_or_insert(why);
        }
    }

    pub fn degraded_reason(&self) -> Option<String> {
        self.degraded_reason.lock().ok().and_then(|r| r.clone())
    }

    /// Which store this process actually ended up with.
    pub fn store(&self) -> Store {
        *self.chosen.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn set_store(&self, store: Store) {
        *self.chosen.lock().unwrap_or_else(|e| e.into_inner()) = store;
    }

    /// True when there is no persistent store at all.
    pub fn is_degraded(&self) -> bool {
        self.store().is_degraded()
    }

    /// Start persisting to `secrets.enc`, carrying over anything already held in
    /// memory so an opt-in does not lose a key the user just typed. Only memory has
    /// anywhere to opt in to: a keychain that keeps the key already persists it, and
    /// switching away from it would strand every key it already holds.
    pub fn opt_in_file_store(&self) -> Result<()> {
        if !self.store().is_degraded() {
            return Ok(());
        }
        let pending = self.memory_snapshot();
        // Write even when nothing is pending: the first write is what leaves the
        // store behind, so opting in before typing a key must still touch disk.
        let mut items = self.read_store();
        for (key, value) in &pending {
            items.retain(|(k, _)| k != key);
            items.push((key.clone(), value.clone()));
        }
        self.write_store(&items)?;
        self.memory().clear();
        self.set_store(Store::File);
        Ok(())
    }

    fn memory(&self) -> MutexGuard<'_, HashMap<String, Vec<u8>>> {
        self.memory.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn memory_snapshot(&self) -> Vec<(String, Vec<u8>)> {
        self.memory()
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect()
    }

    fn note_file_problem(&self, why: &str) {
        if let Ok(mut slot) = self.file_problem.lock() {
            slot.get_or_insert_with(|| why.to_string());
        }
    }

    /// Why the encrypted file reads as empty, if it does. `None` when there is no
    /// file or it decodes. A caller showing this turns "no key saved" into "there
    /// was a file and it could not be opened".
    pub fn file_problem(&self) -> Option<String> {
        self.file_problem.lock().ok().and_then(|r| r.clone())
    }

    fn read_store(&self) -> Vec<(String, Vec<u8>)> {
        let Ok(raw) = std::fs::read(&self.fallback_path) else {
            return Vec::new();
        };
        // Anything that is not this format (a file from an older release, a
        // truncated write, someone else's file) reads as empty.
        if raw.len() <= HEADER_LEN || &raw[..FILE_MAGIC.len()] != FILE_MAGIC {
            self.note_file_problem("the file is not in this build's format");
            return Vec::new();
        }
        let salt = &raw[FILE_MAGIC.len()..FILE_MAGIC.len() + SALT_LEN];
        let nonce = &raw[FILE_MAGIC.len() + SALT_LEN..HEADER_LEN];
        let ciphertext = &raw[HEADER_LEN..];
        let Ok(cipher) = Aes256Gcm::new_from_slice(&file_key(salt)) else {
            self.note_file_problem("the file's key could not be derived");
            return Vec::new();
        };
        let Ok(plain) = cipher.decrypt(Nonce::from_slice(nonce), ciphertext) else {
            self.note_file_problem(
                "the file did not decrypt, so it is damaged or from another machine",
            );
            return Vec::new();
        };
        let Ok(json) = serde_json::from_slice::<Vec<(String, String)>>(&plain) else {
            return Vec::new();
        };
        json.into_iter()
            .filter_map(|(k, v)| base64_decode(&v).map(|b| (k, b)))
            .collect()
    }

    fn write_store(&self, items: &[(String, Vec<u8>)]) -> Result<()> {
        let json: Vec<(String, String)> = items
            .iter()
            .map(|(k, v)| (k.clone(), base64_encode(v)))
            .collect();
        let body = serde_json::to_vec(&json).map_err(|e| Error::Internal(e.to_string()))?;

        let mut salt = [0u8; SALT_LEN];
        rand::thread_rng().fill_bytes(&mut salt);
        let mut nonce_bytes = [0u8; NONCE_LEN];
        rand::thread_rng().fill_bytes(&mut nonce_bytes);

        let cipher = Aes256Gcm::new_from_slice(&file_key(&salt))
            .map_err(|e| Error::Internal(e.to_string()))?;
        let ciphertext = cipher
            .encrypt(Nonce::from_slice(&nonce_bytes), body.as_slice())
            .map_err(|_| Error::Internal("encrypt failed".into()))?;

        let mut blob = Vec::with_capacity(HEADER_LEN + ciphertext.len());
        blob.extend_from_slice(FILE_MAGIC);
        blob.extend_from_slice(&salt);
        blob.extend_from_slice(&nonce_bytes);
        blob.extend_from_slice(&ciphertext);

        let tmp = self.fallback_path.with_extension("enc.tmp");
        write_private(&tmp, &blob)?;
        std::fs::rename(&tmp, &self.fallback_path).map_err(|e| Error::Io(e.to_string()))
    }

    fn file_set(&self, key: &str, value: &str) -> Result<()> {
        let mut items = self.read_store();
        items.retain(|(k, _)| k != key);
        items.push((key.to_string(), value.as_bytes().to_vec()));
        self.write_store(&items)
    }

    fn file_get(&self, key: &str) -> Result<Option<String>> {
        Ok(self
            .read_store()
            .into_iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| String::from_utf8_lossy(&v).to_string()))
    }

    fn file_delete(&self, key: &str) -> Result<()> {
        let mut items = self.read_store();
        items.retain(|(k, _)| k != key);
        self.write_store(&items)
    }
}

/// Derives the file key from the header salt. Deterministic on purpose: there is
/// no other secret on a machine this code can trust, so the honesty lives in the
/// module comment, not in a fake machine binding.
fn file_key(salt: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(KEY_LABEL);
    hasher.update(salt);
    let out = hasher.finalize();
    let mut key = [0u8; 32];
    key.copy_from_slice(&out);
    key
}

#[cfg(not(target_os = "linux"))]
mod keychain {
    use openclicky_core::error::{Error, Result};

    pub fn get(key: &str) -> Result<Option<String>> {
        let entry =
            keyring::Entry::new("openclicky", key).map_err(|e| Error::Internal(e.to_string()))?;
        match entry.get_password() {
            Ok(v) => Ok(Some(v)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(Error::Internal(e.to_string())),
        }
    }

    pub fn set(key: &str, value: &str) -> Result<()> {
        let entry =
            keyring::Entry::new("openclicky", key).map_err(|e| Error::Internal(e.to_string()))?;
        entry
            .set_password(value)
            .map_err(|e| Error::Internal(e.to_string()))
    }

    pub fn delete(key: &str) -> Result<()> {
        let entry =
            keyring::Entry::new("openclicky", key).map_err(|e| Error::Internal(e.to_string()))?;
        match entry.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(Error::Internal(e.to_string())),
        }
    }
}

impl Secrets for PlatformSecrets {
    fn get(&self, key: &str) -> Result<Option<SecretString>> {
        #[cfg(not(target_os = "linux"))]
        if self.store() == Store::Keychain {
            match keychain::get(key) {
                Ok(Some(v)) => return Ok(Some(SecretString::from(v))),
                Ok(None) => {}
                // A store that cannot be read is not a store that answered
                // "no key". Claiming durability after a failed read would
                // report a key as saved that the next process cannot find.
                Err(e) => self.give_up(e.to_string()),
            }
        }
        if let Some(bytes) = self.memory().get(key) {
            return Ok(Some(SecretString::from(
                String::from_utf8_lossy(bytes).to_string(),
            )));
        }
        if self.store().is_file() {
            return Ok(self.file_get(key)?.map(SecretString::from));
        }
        Ok(None)
    }

    fn set(&self, key: &str, value: &SecretString) -> Result<()> {
        #[cfg(not(target_os = "linux"))]
        if self.store() == Store::Keychain {
            // A successful write that cannot be read back is not a success.
            let wrote = keychain::set(key, value.expose());
            let read_back = keychain::get(key);
            if wrote.is_ok() && matches!(&read_back, Ok(Some(v)) if v == value.expose()) {
                return Ok(());
            }
            // The keychain did not take it: remember why, then keep the secret in
            // memory. Which of the two halves failed matters, because a refused
            // write is a permission problem and a failed read-back is an ACL one.
            let why = match (&wrote, &read_back) {
                (Err(e), _) => format!("write refused: {e}"),
                (Ok(()), Err(e)) => format!("written but unreadable: {e}"),
                (Ok(()), Ok(None)) =>
                    "written, then not found when read back: the keychain accepted it and did not keep it"
                        .to_string(),
                _ => "written, then read back a different value".to_string(),
            };
            self.give_up(why);
        }
        if self.store().is_file() {
            return self.file_set(key, value.expose());
        }
        self.memory()
            .insert(key.to_string(), value.expose().as_bytes().to_vec());
        Ok(())
    }

    fn is_durable(&self) -> bool {
        !self.store().is_degraded()
    }

    fn degraded_reason(&self) -> Option<String> {
        PlatformSecrets::degraded_reason(self)
    }

    fn allow_file_store(&self) -> Result<()> {
        self.opt_in_file_store()
    }

    fn delete(&self, key: &str) -> Result<()> {
        #[cfg(not(target_os = "linux"))]
        if self.store() == Store::Keychain {
            let _ = keychain::delete(key);
        }
        self.memory().remove(key);
        if self.store().is_file() {
            return self.file_delete(key);
        }
        Ok(())
    }
}

fn write_private(path: &Path, body: &[u8]) -> Result<()> {
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(path)
            .map_err(|e| Error::Io(e.to_string()))?;
        file.write_all(body).map_err(|e| Error::Io(e.to_string()))?;
        // The create mode is ANDed with the umask, so restate it.
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
            .map_err(|e| Error::Io(e.to_string()))?;
    }
    #[cfg(not(unix))]
    std::fs::write(path, body).map_err(|e| Error::Io(e.to_string()))?;
    Ok(())
}

fn base64_encode(bytes: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
        out.push(T[((n >> 18) & 63) as usize] as char);
        out.push(T[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            T[((n >> 6) & 63) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            T[(n & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

fn base64_decode(s: &str) -> Option<Vec<u8>> {
    let mut vals: Vec<u8> = Vec::new();
    for c in s.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => continue,
            _ => return None,
        };
        vals.push(v);
    }
    let mut out: Vec<u8> = Vec::new();
    for chunk in vals.chunks(4) {
        if chunk.len() < 2 {
            break;
        }
        out.push((chunk[0] << 2) | (chunk[1] >> 4));
        if chunk.len() > 2 {
            out.push((chunk[1] << 4) | (chunk[2] >> 2));
        }
        if chunk.len() > 3 {
            out.push((chunk[2] << 6) | chunk[3]);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn memory_only() -> (tempfile::TempDir, PlatformSecrets) {
        let dir = tempfile::tempdir().unwrap();
        let store = PlatformSecrets::open(dir.path(), Store::Memory);
        (dir, store)
    }

    // Same reason as `give_up` itself: the refusal it describes only exists where
    // there is a system key store to refuse.
    #[cfg(not(target_os = "linux"))]
    #[test]
    fn a_refusal_keeps_the_backends_own_words() {
        let (_dir, store) = memory_only();
        assert_eq!(store.degraded_reason(), None, "nothing has failed yet");
        store.give_up("write refused: errSecMissingEntitlement".to_string());
        assert!(!store.is_durable());
        assert_eq!(
            store.degraded_reason().as_deref(),
            Some("write refused: errSecMissingEntitlement"),
            "the user has to be able to tell a refused ACL from a locked keychain"
        );
        // The first reason wins: a later failure must not overwrite the useful one.
        store.give_up("written but unreadable: something else".to_string());
        assert!(store
            .degraded_reason()
            .unwrap()
            .contains("errSecMissingEntitlement"));
    }

    fn disk_store() -> (tempfile::TempDir, PlatformSecrets) {
        // `Store::Memory` means "no system key store". A test must never reach the
        // login keychain: `set` would write into the developer's own, and macOS asks
        // for a password for every rebuilt test binary.
        let dir = tempfile::tempdir().unwrap();
        let store = PlatformSecrets::open(dir.path(), Store::Memory);
        store.opt_in_file_store().unwrap();
        (dir, store)
    }

    #[test]
    fn an_opted_in_store_is_still_opted_in_after_a_restart() {
        let (dir, store) = disk_store();
        store
            .set("provider/default", &SecretString::from("sk-test"))
            .unwrap();
        let restarted = PlatformSecrets::open(dir.path(), Store::File);
        assert!(
            restarted.is_durable(),
            "a reopened store reads what the first instance wrote"
        );
        assert_eq!(
            restarted.get("provider/default").unwrap().unwrap().expose(),
            "sk-test"
        );
    }

    #[test]
    fn the_plan_names_a_store_for_every_cell() {
        assert_eq!(plan(Availability::Usable, Os::Linux), Store::Keychain);
        assert_eq!(plan(Availability::Unusable, Os::Linux), Store::File);
        assert!(
            !Store::File.is_degraded(),
            "the encrypted file is a durable store, so a Linux install that uses it is not degraded"
        );
        assert_eq!(plan(Availability::Usable, Os::Mac), Store::Keychain);
        assert_eq!(plan(Availability::Unusable, Os::Mac), Store::Memory);
        assert!(
            Store::Memory.is_degraded(),
            "memory dies with the process, so that is the only degraded cell"
        );
        assert_eq!(plan(Availability::Unusable, Os::Windows), Store::Memory);
    }

    #[test]
    fn a_file_store_writes_on_the_first_set_and_a_reopen_reads_it() {
        let dir = tempfile::tempdir().unwrap();
        let store = PlatformSecrets::open(dir.path(), plan(Availability::Unusable, Os::Linux));
        assert!(
            !store.is_degraded(),
            "the encrypted file is the durable store on Linux, not a degraded fallback"
        );
        store.set("provider/default", &"sk-test".into()).unwrap();
        assert!(
            dir.path().join("secrets.enc").exists(),
            "the first write creates the store file, with no opt-in step"
        );
        let reopened = PlatformSecrets::open(dir.path(), plan(Availability::Unusable, Os::Linux));
        assert_eq!(
            reopened.get("provider/default").unwrap().unwrap().expose(),
            "sk-test"
        );
    }

    #[test]
    fn opting_in_from_a_working_keychain_changes_nothing() {
        // Built with the private constructor, so no keychain call happens. A keychain
        // that persists already keeps the key, and moving the read path to a file it
        // never wrote would lose every key already in the keychain.
        let dir = tempfile::tempdir().unwrap();
        let store = PlatformSecrets::open(dir.path(), Store::Keychain);
        store.opt_in_file_store().unwrap();
        assert!(!dir.path().join("secrets.enc").exists());
        assert_eq!(
            store.store(),
            Store::Keychain,
            "a keychain that keeps the key is already durable"
        );
    }

    #[test]
    fn a_store_that_cannot_persist_does_not_call_itself_durable() {
        let (_dir, store) = memory_only();
        assert!(!store.is_durable(), "memory dies with the process");
        let (_dir, on_disk) = disk_store();
        assert!(on_disk.is_durable());
    }

    #[test]
    fn a_degraded_store_keeps_secrets_in_memory_and_writes_no_file() {
        let (dir, store) = memory_only();
        assert!(store.is_degraded());
        store.set("provider/api_key", &"sk-test".into()).unwrap();
        assert_eq!(
            store.get("provider/api_key").unwrap().unwrap().expose(),
            "sk-test"
        );
        assert!(!dir.path().join("secrets.enc").exists());
        store.delete("provider/api_key").unwrap();
        assert!(store.get("provider/api_key").unwrap().is_none());
    }

    #[test]
    fn opt_in_moves_memory_secrets_to_a_private_file() {
        let (dir, store) = memory_only();
        store.set("a", &"one".into()).unwrap();
        store.set("b", &"two".into()).unwrap();
        store.opt_in_file_store().unwrap();
        assert!(!store.is_degraded());

        let path = dir.path().join("secrets.enc");
        assert!(path.exists(), "opt-in must create the store file");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "store file must be owner-only");
        }

        let reopened = PlatformSecrets::open(dir.path(), Store::Memory);
        reopened.opt_in_file_store().unwrap();
        assert_eq!(reopened.get("a").unwrap().unwrap().expose(), "one");
        assert_eq!(reopened.get("b").unwrap().unwrap().expose(), "two");
    }

    #[test]
    fn an_opt_in_store_deletes_from_both_places() {
        let (_dir, store) = memory_only();
        store.set("k", &"value".into()).unwrap();
        store.opt_in_file_store().unwrap();
        store.delete("k").unwrap();
        assert!(store.get("k").unwrap().is_none());
    }

    #[test]
    fn two_installs_never_share_a_file_key() {
        let (dir_a, a) = disk_store();
        let (dir_b, b) = disk_store();
        a.set("k", &"same-value".into()).unwrap();
        b.set("k", &"same-value".into()).unwrap();

        let raw_a = std::fs::read(dir_a.path().join("secrets.enc")).unwrap();
        let raw_b = std::fs::read(dir_b.path().join("secrets.enc")).unwrap();
        let salt_a = &raw_a[FILE_MAGIC.len()..FILE_MAGIC.len() + SALT_LEN];
        let salt_b = &raw_b[FILE_MAGIC.len()..FILE_MAGIC.len() + SALT_LEN];
        assert_ne!(salt_a, salt_b, "each install needs its own random salt");
        assert_ne!(raw_a, raw_b, "same plaintext must not produce same file");
    }

    #[test]
    fn a_damaged_file_says_why_it_reads_as_empty() {
        let (dir, store) = disk_store();
        store.set("k", &"value".into()).unwrap();
        let path = dir.path().join("secrets.enc");
        let mut raw = std::fs::read(&path).unwrap();
        let last = raw.len() - 1;
        raw[last] ^= 0xff;
        std::fs::write(&path, &raw).unwrap();

        assert!(store.get("k").unwrap().is_none(), "it still reads as empty");
        let why = store
            .file_problem()
            .expect("a damaged file must be able to say so");
        assert!(why.contains("did not decrypt"), "got: {why}");

        // A healthy store says nothing, so the notice means something.
        let (_dir2, clean) = disk_store();
        clean.set("k", &"value".into()).unwrap();
        clean.get("k").unwrap();
        assert!(
            clean.file_problem().is_none(),
            "a readable file is not a problem"
        );
    }

    #[test]
    fn a_corrupt_or_foreign_file_reads_as_empty_instead_of_panicking() {
        let (dir, store) = disk_store();
        store.set("k", &"value".into()).unwrap();
        assert_eq!(store.get("k").unwrap().unwrap().expose(), "value");

        let path = dir.path().join("secrets.enc");
        let mut raw = std::fs::read(&path).unwrap();
        let last = raw.len() - 1;
        raw[last] ^= 0xff;
        std::fs::write(&path, &raw).unwrap();
        assert!(store.get("k").unwrap().is_none());

        std::fs::write(&path, b"not our format").unwrap();
        assert!(store.get("k").unwrap().is_none());
    }
}
