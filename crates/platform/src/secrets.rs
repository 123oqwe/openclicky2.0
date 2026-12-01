//! Key storage: system keychain where available, process memory otherwise.
//!
//! Linux has no keychain here and always runs degraded, so secrets stay in this
//! process and disappear when it exits. Persisting them needs an explicit
//! `opt_in_file_store`.
//!
//! The opt-in file is AES-256-GCM under a key derived from a random salt in its
//! own header. The salt is not a secret and it travels with the file, so the
//! file is obfuscated, not protected: any process running as this user can read
//! it, and a copied file decrypts on another machine. What the random salt does
//! buy is that two installs never share a key, so a key derived on one install
//! says nothing about another. Nothing here defends against same-user access.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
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

/// The whole durability rule, in one place and with no state to set up. A file
/// store survives by definition. Otherwise survival depends on the keychain
/// having accepted a write, which `degraded` records.
fn durable(file_store: bool, degraded: bool) -> bool {
    file_store || !degraded
}

pub struct PlatformSecrets {
    /// The backend's own words for why the system keychain stopped being used.
    /// Recorded so a refusal can be told apart from a locked keychain or a
    /// missing backend instead of collapsing into "will not persist".
    degraded_reason: Mutex<Option<String>>,
    fallback_path: PathBuf,
    /// Set when the OS keychain is unavailable or failed a read-back.
    degraded: AtomicBool,
    file_store: AtomicBool,
    /// Why the encrypted file could not be read, when it exists but is not a file
    /// this build understands. Separate from `degraded_reason`: a damaged file says
    /// nothing about the keychain, so it must not switch the keychain off.
    file_problem: Mutex<Option<String>>,
    memory: Mutex<HashMap<String, Vec<u8>>>,
}

impl PlatformSecrets {
    pub fn new(data_dir: &Path) -> Self {
        Self::open(data_dir, cfg!(target_os = "linux"))
    }

    fn open(data_dir: &Path, degraded: bool) -> Self {
        std::fs::create_dir_all(data_dir).ok();
        let fallback_path = data_dir.join("secrets.enc");
        // The file's existence is the opt-in. Nothing creates it except an
        // explicit request, and remembering the decision in a second place would
        // let the two disagree.
        let file_store = AtomicBool::new(fallback_path.exists());
        Self {
            fallback_path,
            // Off the keychain the file is only a fallback; degraded means there
            // is no keychain at all, so nothing touches disk until opt-in.
            degraded: AtomicBool::new(degraded),
            degraded_reason: Mutex::new(None),
            file_store,
            file_problem: Mutex::new(None),
            memory: Mutex::new(HashMap::new()),
        }
    }

    // Only the system-key-store branches above call this. Linux has no such
    // branch, and a `#[cfg]` here is honest where an `#[allow(dead_code)]` would
    // hide the next function that really is unused.
    #[cfg(not(target_os = "linux"))]
    fn give_up(&self, why: String) {
        self.degraded.store(true, Ordering::Relaxed);
        if let Ok(mut slot) = self.degraded_reason.lock() {
            slot.get_or_insert(why);
        }
    }

    pub fn degraded_reason(&self) -> Option<String> {
        self.degraded_reason.lock().ok().and_then(|r| r.clone())
    }

    pub fn is_degraded(&self) -> bool {
        self.degraded.load(Ordering::Relaxed)
    }

    /// True when secrets are memory-only and the caller could still opt in to
    /// writing them to disk. The UI is expected to ask before that happens.
    pub fn needs_opt_in(&self) -> bool {
        self.is_degraded() && !self.file_store.load(Ordering::Relaxed)
    }

    /// Start persisting to `secrets.enc`, carrying over anything already held in
    /// memory so an opt-in does not lose a key the user just typed.
    pub fn opt_in_file_store(&self) -> Result<()> {
        if self.file_store.load(Ordering::Relaxed) {
            return Ok(());
        }
        let pending = self.memory_snapshot();
        // Write even when nothing is pending: the file's existence is what
        // remembers the opt-in, so opting in before typing a key must still
        // leave a marker behind.
        let mut items = self.read_store();
        for (key, value) in &pending {
            items.retain(|(k, _)| k != key);
            items.push((key.clone(), value.clone()));
        }
        self.write_store(&items)?;
        self.memory().clear();
        self.file_store.store(true, Ordering::Relaxed);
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
        if !self.is_degraded() {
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
        if self.file_store.load(Ordering::Relaxed) {
            return Ok(self.file_get(key)?.map(SecretString::from));
        }
        Ok(None)
    }

    fn set(&self, key: &str, value: &SecretString) -> Result<()> {
        #[cfg(not(target_os = "linux"))]
        if !self.is_degraded() {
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
        if self.file_store.load(Ordering::Relaxed) {
            return self.file_set(key, value.expose());
        }
        self.memory()
            .insert(key.to_string(), value.expose().as_bytes().to_vec());
        Ok(())
    }

    fn is_durable(&self) -> bool {
        durable(self.file_store.load(Ordering::Relaxed), self.is_degraded())
    }

    fn degraded_reason(&self) -> Option<String> {
        PlatformSecrets::degraded_reason(self)
    }

    fn allow_file_store(&self) -> Result<()> {
        self.opt_in_file_store()
    }

    fn delete(&self, key: &str) -> Result<()> {
        #[cfg(not(target_os = "linux"))]
        if !self.is_degraded() {
            let _ = keychain::delete(key);
        }
        self.memory().remove(key);
        if self.file_store.load(Ordering::Relaxed) {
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
        let store = PlatformSecrets::open(dir.path(), true);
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
        // `true` means "no system key store". A test must never reach the login
        // keychain: `set` would write into the developer's own, and macOS asks for a
        // password for every rebuilt test binary.
        let dir = tempfile::tempdir().unwrap();
        let store = PlatformSecrets::open(dir.path(), true);
        store.opt_in_file_store().unwrap();
        (dir, store)
    }

    #[test]
    fn an_opted_in_store_is_still_opted_in_after_a_restart() {
        let (dir, store) = disk_store();
        store
            .set("provider/default", &SecretString::from("sk-test"))
            .unwrap();
        let restarted = PlatformSecrets::open(dir.path(), true);
        assert!(
            restarted.is_durable(),
            "the file is the opt-in, so a new instance inherits the decision"
        );
        assert_eq!(
            restarted.get("provider/default").unwrap().unwrap().expose(),
            "sk-test"
        );
    }

    #[test]
    fn durability_is_decided_by_the_file_store_and_the_keychain() {
        assert!(
            durable(true, true),
            "a file store survives without a keychain"
        );
        assert!(durable(true, false));
        assert!(
            durable(false, false),
            "an accepted keychain write survives this process"
        );
        assert!(
            !durable(false, true),
            "memory dies with the process, so nothing was stored"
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
        assert!(store.needs_opt_in());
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
        assert!(!store.needs_opt_in());

        let path = dir.path().join("secrets.enc");
        assert!(path.exists(), "opt-in must create the store file");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "store file must be owner-only");
        }

        let reopened = PlatformSecrets::open(dir.path(), true);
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

    /// The reader here is a second process, not a second instance. An instance in
    /// this process shares the map that just answered, so nothing else in this file
    /// can see a key fail to reach the disk. `#209` changed how Linux decides
    /// durability with no way to run the decision; this is the missing half.
    const RESTART_DIR_ENV: &str = "OPENCLICKY_RESTART_DATA_DIR";
    const RESTART_TEST: &str = "a_key_written_by_one_process_is_read_by_the_next";
    const RESTART_KEY: &str = "provider/default";
    const RESTART_VALUE: &str = "a-value-only-the-file-can-hand-back";

    #[test]
    fn a_key_written_by_one_process_is_read_by_the_next() {
        // `true` forces the no-keychain state: what `new` builds on Linux, and what
        // a locked or refused keychain leaves behind everywhere else.
        let Some(dir) = std::env::var_os(RESTART_DIR_ENV) else {
            let dir = tempfile::tempdir().unwrap();
            let writer = PlatformSecrets::open(dir.path(), true);
            writer.opt_in_file_store().unwrap();
            writer
                .set(RESTART_KEY, &SecretString::from(RESTART_VALUE))
                .unwrap();
            assert!(writer.is_durable(), "an opted-in file store is durable");

            // The filter, not `--exact`: the child re-enters this test with the env
            // var set, so it takes the read branch and never spawns again.
            let child = std::process::Command::new(std::env::current_exe().unwrap())
                .arg(RESTART_TEST)
                .env(RESTART_DIR_ENV, dir.path())
                .output()
                .unwrap();
            assert!(
                child.status.success(),
                "the process that read the store exited {:?}: {}{}",
                child.status,
                String::from_utf8_lossy(&child.stdout),
                String::from_utf8_lossy(&child.stderr)
            );
            return;
        };

        let path = PathBuf::from(dir);
        let reader = PlatformSecrets::open(&path, true);
        assert!(
            !reader.needs_opt_in(),
            "the file is the opt-in, and a new process has to read its existence as one"
        );
        let read = reader
            .get(RESTART_KEY)
            .unwrap()
            .map(|s| s.expose().to_owned());
        assert_eq!(
            read.as_deref(),
            Some(RESTART_VALUE),
            "the second process found no key, so the first one's write never reached the file"
        );
    }
}
