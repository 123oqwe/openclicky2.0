//! Key storage: a chain of places a secret can live, asked in order.
//!
//! `store_arms` is the whole policy, as a pure function, so the table below is a
//! fact about that function rather than about the machine the test happens to run
//! on:
//!
//! ```text
//! macOS / Windows    [keychain, file]  the file once it exists or the user opts in
//! Linux, no keychain [file]            the file is the only way to persist
//! neither            []                writes stay in memory and die with the process
//! ```
//!
//! The first arm that answers wins. A keychain that refuses a write or fails a read
//! leaves the chain, so the file arm answers next instead of the secret landing in
//! memory behind a store that claimed to keep it. An empty chain is what
//! `is_degraded` reports.
//!
//! The opt-in file is AES-256-GCM under a key derived from a random salt in its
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
use rand::Rng;
use sha2::{Digest, Sha256};

use openclicky_core::error::{Error, Result};
use openclicky_core::ports::{SecretString, Secrets};

const FILE_MAGIC: &[u8; 8] = b"OC2SEC02";
const SALT_LEN: usize = 16;
const NONCE_LEN: usize = 12;
const HEADER_LEN: usize = 8 + SALT_LEN + NONCE_LEN;
const KEY_LABEL: &[u8] = b"openclicky-secrets-file-v2";

/// One place a secret can live. The store asks these in order, so the list is the
/// policy and nothing else decides it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecretArm {
    Keychain,
    File,
}

/// Whether this build has a system key store to ask at all. Linux compiles no
/// backend, so it has none: the file is the only way to persist there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Keychain {
    System,
    Absent,
}

/// What the encrypted file is allowed to be. Its existence is the opt-in: nothing
/// here creates one, so an install that never asked keeps asking instead of
/// writing a secret to disk on its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileArm {
    /// An earlier run left `secrets.enc` behind, so the decision was made then.
    Present,
    /// The user asked for it in this run and the file is being written now.
    OptedIn,
    /// Neither: no arm touches the disk yet.
    Off,
}

/// The arms a store asks, in order. Pure, so the table in the module doc can be
/// asserted on any machine. #209 changed how Linux decides durability and had no
/// way to check the decision where it differed; this is the shape that can be
/// checked anywhere, and the restart test is the shape that needs a real second
/// process.
pub fn store_arms(keychain: Keychain, file: FileArm) -> Vec<SecretArm> {
    let mut arms = Vec::new();
    if keychain == Keychain::System {
        arms.push(SecretArm::Keychain);
    }
    if matches!(file, FileArm::Present | FileArm::OptedIn) {
        arms.push(SecretArm::File);
    }
    arms
}

/// The keychain account name for one data directory.
///
/// Keychain accounts are global to the user: `provider/default` means the same
/// entry to every process and every profile. A test pointed at `/tmp` therefore
/// wrote the entry the real profile reads — which is how a test can overwrite
/// somebody's key.
///
/// FNV-1a rather than `DefaultHasher`: this string has to be identical across
/// builds and machines, because a key saved under one name must be found by the
/// next process, and `DefaultHasher` makes no such promise.
fn scope_for(data_dir: &Path) -> String {
    let canonical = data_dir
        .canonicalize()
        .unwrap_or_else(|_| data_dir.to_path_buf());
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in canonical.as_os_str().to_string_lossy().as_bytes() {
        hash ^= *byte as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("@{hash:016x}")
}

pub struct PlatformSecrets {
    /// The first keychain failure this store recorded, in the backend's own words.
    /// A failed legacy lookup can leave the scoped account usable.
    degraded_reason: Mutex<Option<String>>,
    fallback_path: PathBuf,
    /// Keychain account names are global; a test pointed at a temporary directory
    /// was writing the entry the real profile reads. Scoping the name by the data
    /// directory keeps two profiles apart, which is the difference between a test
    /// and an accident.
    scope: String,
    /// The places a secret can live, in the order they are asked. Mutable because a
    /// keychain that refuses a write leaves it. Empty means nothing can persist, so
    /// writes stay in memory.
    arms: Mutex<Vec<SecretArm>>,
    /// A file problem can affect just one entry. It never disables the keychain.
    file_problem: Mutex<Option<String>>,
    memory: Mutex<HashMap<String, Vec<u8>>>,
}

impl PlatformSecrets {
    pub fn new(data_dir: &Path) -> Self {
        let keychain = if cfg!(target_os = "linux") {
            Keychain::Absent
        } else {
            Keychain::System
        };
        Self::open(data_dir, keychain)
    }

    /// Take a pre-scoping key under the new name, leaving the old one in place.
    ///
    /// Migration that deleted the original would turn one bug in `scope_for` into
    /// a lost key — and to the person who has to re-paste it, a lost key and a
    /// stolen one look the same.
    fn adopt_unscoped(&self, key: &str, read: Result<Option<String>>) -> Option<String> {
        let legacy = match read {
            Ok(value) => value?,
            Err(e) => {
                self.note_keychain_problem(e.to_string());
                return None;
            }
        };
        let _ = keychain::set(&self.kc_key(key), &legacy);
        Some(legacy)
    }

    /// The name this profile's secret lives under.
    fn kc_key(&self, key: &str) -> String {
        format!("{key}{}", self.scope)
    }

    fn open(data_dir: &Path, keychain: Keychain) -> Self {
        std::fs::create_dir_all(data_dir).ok();
        let fallback_path = data_dir.join("secrets.enc");
        // The file's existence is the opt-in. Nothing creates it except an
        // explicit request, and remembering the decision in a second place would
        // let the two disagree.
        let (file, file_problem) = match fallback_path.try_exists() {
            Ok(true) => (FileArm::Present, None),
            Ok(false) => (FileArm::Off, None),
            Err(_) => (
                FileArm::Off,
                Some("could not check for the encrypted file".into()),
            ),
        };
        Self {
            arms: Mutex::new(store_arms(keychain, file)),
            fallback_path,
            scope: scope_for(data_dir),
            degraded_reason: Mutex::new(None),
            file_problem: Mutex::new(file_problem),
            memory: Mutex::new(HashMap::new()),
        }
    }

    /// Take the keychain out of the chain, and keep the first reason it gave: a
    /// later failure must not overwrite the one that told the user what to fix.
    fn drop_keychain(&self, why: String) {
        self.arms
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|arm| *arm != SecretArm::Keychain);
        self.note_keychain_problem(why);
    }

    fn note_keychain_problem(&self, why: String) {
        if let Ok(mut slot) = self.degraded_reason.lock() {
            slot.get_or_insert(why);
        }
    }

    pub fn degraded_reason(&self) -> Option<String> {
        self.degraded_reason.lock().ok().and_then(|r| r.clone())
    }

    /// The arms this store asks, in order, so a diagnostic can name the one that
    /// answers instead of guessing from whatever happens to be on disk.
    pub fn arms(&self) -> Vec<SecretArm> {
        self.arms.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// The chain is empty: nothing asked can keep a secret, so writes stay in this
    /// process and die with it.
    pub fn is_degraded(&self) -> bool {
        self.arms().is_empty()
    }

    /// True when nothing can persist, so the caller could still opt in to writing
    /// secrets to disk. The UI is expected to ask before that happens.
    pub fn needs_opt_in(&self) -> bool {
        self.is_degraded()
    }

    /// Start persisting to `secrets.enc`, carrying over anything already held in
    /// memory so an opt-in does not lose a key the user just typed.
    pub fn opt_in_file_store(&self) -> Result<()> {
        if self.arms().contains(&SecretArm::File) {
            return Ok(());
        }
        let pending = self.memory_snapshot();
        // Write even when nothing is pending: the file's existence is what
        // remembers the opt-in, so opting in before typing a key must still
        // leave a marker behind.
        let mut items = self.read_for_update()?;
        for (key, value) in &pending {
            items.retain(|(k, _)| k != key);
            items.push((key.clone(), value.clone()));
        }
        self.write_store(&items)?;
        self.memory().clear();
        // Re-derived, not pushed: the pure function stays the only place that
        // decides what the chain is. Opting in adds a fallback and leaves a working
        // keychain where it was.
        let keychain = if self.arms().contains(&SecretArm::Keychain) {
            Keychain::System
        } else {
            Keychain::Absent
        };
        *self.arms.lock().unwrap_or_else(|e| e.into_inner()) =
            store_arms(keychain, FileArm::OptedIn);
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

    /// The first problem locating or reading the encrypted file. A missing file
    /// is normal. Invalid base64 in one entry leaves the others readable.
    pub fn file_problem(&self) -> Option<String> {
        self.file_problem.lock().ok().and_then(|r| r.clone())
    }

    fn read_store(&self) -> Vec<(String, Vec<u8>)> {
        let raw = match std::fs::read(&self.fallback_path) {
            Ok(raw) => raw,
            Err(err) => {
                if err.kind() != std::io::ErrorKind::NotFound {
                    self.note_file_problem("the file could not be read");
                }
                return Vec::new();
            }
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
        // `Nonce::from_slice` is deprecated in aes-gcm 0.11: the array type moved and
        // a slice has to be converted, because a nonce of the wrong length is an
        // error rather than something to truncate.
        let Ok(nonce) = Nonce::try_from(nonce) else {
            self.note_file_problem("the file's nonce is not 12 bytes, so it is damaged");
            return Vec::new();
        };
        let Ok(plain) = cipher.decrypt(&nonce, ciphertext) else {
            self.note_file_problem(
                "the file did not decrypt, so it is damaged or from another machine",
            );
            return Vec::new();
        };
        self.decode_entries(&plain)
    }

    fn decode_entries(&self, plain: &[u8]) -> Vec<(String, Vec<u8>)> {
        let Ok(json) = serde_json::from_slice::<Vec<(String, String)>>(plain) else {
            self.note_file_problem("the file's entry list could not be decoded");
            return Vec::new();
        };
        json.into_iter()
            .filter_map(|(key, value)| match base64_decode(&value) {
                Some(bytes) => Some((key, bytes)),
                None => {
                    self.note_file_problem("a file entry contains invalid base64");
                    None
                }
            })
            .collect()
    }

    // Reads can salvage individual entries. Rewriting that partial list would
    // permanently discard everything the reader could not decode.
    fn read_for_update(&self) -> Result<Vec<(String, Vec<u8>)>> {
        let items = self.read_store();
        if let Some(why) = self.file_problem() {
            return Err(Error::Store(format!(
                "Cannot update the encrypted file ({why}). Back it up before repair and restart the app."
            )));
        }
        Ok(items)
    }

    fn write_store(&self, items: &[(String, Vec<u8>)]) -> Result<()> {
        let json: Vec<(String, String)> = items
            .iter()
            .map(|(k, v)| (k.clone(), base64_encode(v)))
            .collect();
        let body = serde_json::to_vec(&json).map_err(|e| Error::Internal(e.to_string()))?;

        let mut salt = [0u8; SALT_LEN];
        rand::rng().fill_bytes(&mut salt);
        let mut nonce_bytes = [0u8; NONCE_LEN];
        rand::rng().fill_bytes(&mut nonce_bytes);

        let cipher = Aes256Gcm::new_from_slice(&file_key(&salt))
            .map_err(|e| Error::Internal(e.to_string()))?;
        let Ok(nonce) = Nonce::try_from(&nonce_bytes[..]) else {
            return Err(Error::Internal("the nonce is not 12 bytes".into()));
        };
        let ciphertext = cipher
            .encrypt(&nonce, body.as_slice())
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
        let mut items = self.read_for_update()?;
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
        let mut items = self.read_for_update()?;
        let before = items.len();
        items.retain(|(k, _)| k != key);
        if items.len() == before {
            return Ok(());
        }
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

/// Linux compiles no key store backend, so this arm never enters the chain. The
/// stub exists so the chain is written once, with no `cfg` inside `get` and `set`:
/// a shape that reads the same on every platform is a shape that can be reviewed
/// on any of them. Reached anyway, it answers like the empty store it is.
#[cfg(target_os = "linux")]
mod keychain {
    use openclicky_core::error::{Error, Result};

    pub fn get(_key: &str) -> Result<Option<String>> {
        Ok(None)
    }

    pub fn set(_key: &str, _value: &str) -> Result<()> {
        Err(Error::Internal("this build has no system key store".into()))
    }

    pub fn delete(_key: &str) -> Result<()> {
        Ok(())
    }
}

impl Secrets for PlatformSecrets {
    fn get(&self, key: &str) -> Result<Option<SecretString>> {
        for arm in self.arms() {
            let hit = match arm {
                SecretArm::Keychain => match keychain::get(&self.kc_key(key)) {
                    // A key saved before the names were scoped lives under the
                    // bare name. Copied, not moved: if anything about the scoped
                    // name turns out wrong, the original is still there.
                    Ok(None) => self.adopt_unscoped(key, keychain::get(key)),
                    Ok(found) => found,
                    // A store that cannot be read is not a store that answered "no
                    // key". Keeping the arm would report a key as saved that the
                    // next process cannot find, so it leaves the chain and the arm
                    // after it answers instead.
                    Err(e) => {
                        self.drop_keychain(e.to_string());
                        None
                    }
                },
                SecretArm::File => self.file_get(key)?,
            };
            if let Some(value) = hit {
                return Ok(Some(SecretString::from(value)));
            }
        }
        Ok(self
            .memory()
            .get(key)
            .map(|bytes| SecretString::from(String::from_utf8_lossy(bytes).to_string())))
    }

    fn set(&self, key: &str, value: &SecretString) -> Result<()> {
        // Walked from a snapshot: `drop_keychain` edits the chain, and a keychain
        // that just refused the write must hand the secret to the file rather than
        // end the walk.
        for arm in self.arms() {
            match arm {
                SecretArm::Keychain => {
                    let name = self.kc_key(key);
                    let wrote = keychain::set(&name, value.expose());
                    // The same name, or the read-back is asking a different entry
                    // whether the write landed.
                    let read_back = keychain::get(&name);
                    // A successful write that cannot be read back is not a success.
                    if wrote.is_ok() && matches!(&read_back, Ok(Some(v)) if v == value.expose()) {
                        // A newer key makes the pre-scope entry stale; left in place it
                        // wins the next read through adopt_unscoped (#447).
                        let _ = keychain::delete(key);
                        return Ok(());
                    }
                    // Which of the two halves failed matters, because a refused
                    // write is a permission problem and a failed read-back is an
                    // ACL one.
                    let why = match (&wrote, &read_back) {
                        (Err(e), _) => format!("write refused: {e}"),
                        (Ok(()), Err(e)) => format!("written but unreadable: {e}"),
                        (Ok(()), Ok(None)) => {
                            "written, then not found when read back: the keychain accepted it and did not keep it".to_string()
                        }
                        _ => "written, then read back a different value".to_string(),
                    };
                    self.drop_keychain(why);
                }
                SecretArm::File => {
                    let done = self.file_set(key, value.expose());
                    if done.is_ok() {
                        let _ = keychain::delete(key);
                    }
                    return done;
                }
            }
        }
        self.memory()
            .insert(key.to_string(), value.expose().as_bytes().to_vec());
        Ok(())
    }

    fn is_durable(&self) -> bool {
        // Every arm in the chain outlives this process. An empty chain is memory,
        // and memory dies with the process.
        !self.arms().is_empty()
    }

    fn degraded_reason(&self) -> Option<String> {
        self.degraded_reason()
    }

    fn allow_file_store(&self) -> Result<()> {
        self.opt_in_file_store()
    }

    fn delete(&self, key: &str) -> Result<()> {
        self.memory().remove(key);
        for arm in self.arms() {
            match arm {
                // Best effort: a key that was never in the keychain is not an error.
                SecretArm::Keychain => {
                    // Both names: the scoped one this build writes, and the bare one
                    // a build before #329 wrote. An explicit delete is the person
                    // asking to be rid of the secret, so it clears both.
                    let _ = keychain::delete(&self.kc_key(key));
                    let _ = keychain::delete(key);
                }
                SecretArm::File => return self.file_delete(key),
            }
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
    // Match the writer's encoding so a stray '=' or trailing symbol cannot
    // disappear during decoding and leave a partial credential.
    (base64_encode(&out) == s).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn memory_only() -> (tempfile::TempDir, PlatformSecrets) {
        let dir = tempfile::tempdir().unwrap();
        let store = PlatformSecrets::open(dir.path(), Keychain::Absent);
        (dir, store)
    }

    #[test]
    fn a_failed_legacy_read_reports_a_problem_and_keeps_the_scoped_keychain() {
        let dir = tempfile::tempdir().unwrap();
        let store = PlatformSecrets::open(dir.path(), Keychain::System);
        let key = "legacy-test";

        assert_eq!(store.adopt_unscoped(key, Ok(None)), None);
        assert_eq!(store.degraded_reason(), None);

        let denied = Error::Internal("legacy read denied".into());
        assert_eq!(store.adopt_unscoped(key, Err(denied)), None);
        assert_eq!(store.arms(), [SecretArm::Keychain]);
        assert!(
            store.degraded_reason().is_some(),
            "a failed legacy lookup must not look like first use"
        );
    }

    #[test]
    fn a_refusal_keeps_the_backends_own_words() {
        let (_dir, store) = memory_only();
        assert_eq!(store.degraded_reason(), None, "nothing has failed yet");
        store.drop_keychain("write refused: errSecMissingEntitlement".to_string());
        assert!(!store.is_durable());
        assert_eq!(
            store.degraded_reason().as_deref(),
            Some("write refused: errSecMissingEntitlement"),
            "the user has to be able to tell a refused ACL from a locked keychain"
        );
        // The first reason wins: a later failure must not overwrite the useful one.
        store.drop_keychain("written but unreadable: something else".to_string());
        assert!(store
            .degraded_reason()
            .unwrap()
            .contains("errSecMissingEntitlement"));
    }

    fn disk_store() -> (tempfile::TempDir, PlatformSecrets) {
        // `Keychain::Absent` means "no system key store". A test must never reach
        // the login keychain: `set` would write into the developer's own, and macOS
        // asks for a password for every rebuilt test binary.
        let dir = tempfile::tempdir().unwrap();
        let store = PlatformSecrets::open(dir.path(), Keychain::Absent);
        store.opt_in_file_store().unwrap();
        (dir, store)
    }

    #[test]
    fn an_opted_in_store_is_still_opted_in_after_a_restart() {
        let (dir, store) = disk_store();
        store
            .set("provider/default", &SecretString::from("sk-test"))
            .unwrap();
        let restarted = PlatformSecrets::open(dir.path(), Keychain::Absent);
        assert!(
            restarted.is_durable(),
            "the file is the opt-in, so a new instance inherits the decision"
        );
        assert_eq!(
            restarted.get("provider/default").unwrap().unwrap().expose(),
            "sk-test"
        );
    }

    /// The table in the module doc, asserted here because it is the whole policy
    /// and every machine can check it. #209 aimed at this and could run only one
    /// column of it.
    #[test]
    fn the_chain_is_the_keychain_then_the_file() {
        use FileArm::{Off, OptedIn, Present};

        assert_eq!(
            store_arms(Keychain::System, Off),
            vec![SecretArm::Keychain],
            "a working keychain needs no file, and an unasked file is never written"
        );
        assert_eq!(
            store_arms(Keychain::System, Present),
            vec![SecretArm::Keychain, SecretArm::File],
            "the file answers when the keychain misses, so it is asked second"
        );
        assert_eq!(
            store_arms(Keychain::System, OptedIn),
            store_arms(Keychain::System, Present)
        );

        assert_eq!(
            store_arms(Keychain::Absent, Off),
            Vec::new(),
            "nothing can persist, so writes stay in memory and the store says so"
        );
        assert_eq!(
            store_arms(Keychain::Absent, Present),
            vec![SecretArm::File],
            "Linux has no keychain, so the file is the only way to persist"
        );
        assert_eq!(
            store_arms(Keychain::Absent, OptedIn),
            store_arms(Keychain::Absent, Present)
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

        let reopened = PlatformSecrets::open(dir.path(), Keychain::Absent);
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
    fn a_store_that_cannot_be_read_is_distinct_from_a_fresh_install() {
        let dir = tempfile::tempdir().unwrap();
        let fresh = PlatformSecrets::open(dir.path(), Keychain::Absent);
        assert!(fresh.get("k").unwrap().is_none());
        assert!(fresh.file_problem().is_none());

        std::fs::create_dir(dir.path().join("secrets.enc")).unwrap();
        let unreadable = PlatformSecrets::open(dir.path(), Keychain::Absent);
        assert!(unreadable.get("k").unwrap().is_none());
        assert!(unreadable.file_problem().is_some());
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_store_lookup_reports_a_problem_without_opting_in() {
        let dir = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink("secrets.enc", dir.path().join("secrets.enc")).unwrap();
        let store = PlatformSecrets::open(dir.path(), Keychain::Absent);
        assert!(store.get("k").unwrap().is_none());
        assert!(!store.arms().contains(&SecretArm::File));
        assert!(store.file_problem().is_some());
    }

    #[test]
    fn malformed_store_json_reports_a_problem() {
        let (_dir, store) = memory_only();
        assert!(store.decode_entries(b"[").is_empty());
        assert!(store.file_problem().is_some());
    }

    #[test]
    fn invalid_base64_reports_a_problem_and_keeps_readable_entries() {
        let (_dir, store) = memory_only();
        let entries = store.decode_entries(br#"[["bad","!"],["ok","AQ=="]]"#);
        assert_eq!(entries.len(), 1);
        assert!(entries[0].0 == "ok" && entries[0].1 == [1]);
        assert!(store.file_problem().is_some());
    }

    #[test]
    fn noncanonical_base64_does_not_yield_partial_entries() {
        let (_dir, store) = memory_only();
        let plain = br#"[["a","AAAAA"],["b","A=Q="],["c","AQ"],["d","AR=="]]"#;
        let entries = store.decode_entries(plain);
        assert!(entries.is_empty());
        assert!(store.file_problem().is_some());
    }

    #[test]
    fn deleting_a_missing_entry_does_not_replace_the_fallback_file() {
        let (dir, store) = disk_store();
        let path = dir.path().join("secrets.enc");
        let before = std::fs::read(&path).unwrap();
        store.delete("absent").unwrap();
        assert!(std::fs::read(path).unwrap() == before);
    }

    #[test]
    fn deleting_after_a_failed_read_keeps_the_original_file() {
        let (dir, store) = disk_store();
        let path = dir.path().join("secrets.enc");
        std::fs::write(&path, b"unknown format").unwrap();
        let result = store.delete("absent");
        assert_eq!(std::fs::read(path).unwrap(), b"unknown format");
        assert!(result.is_err());
    }

    #[test]
    fn saving_after_a_failed_read_keeps_the_original_file() {
        let (dir, store) = disk_store();
        let path = dir.path().join("secrets.enc");
        std::fs::write(&path, b"unknown format").unwrap();
        let result = store.set("entry", &"value".into());
        assert_eq!(std::fs::read(path).unwrap(), b"unknown format");
        assert!(result.is_err());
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
        // `Keychain::Absent` forces the no-keychain chain: what `new` builds on
        // Linux, and what a locked or refused keychain leaves behind everywhere else.
        let Some(dir) = std::env::var_os(RESTART_DIR_ENV) else {
            let dir = tempfile::tempdir().unwrap();
            let writer = PlatformSecrets::open(dir.path(), Keychain::Absent);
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
        let reader = PlatformSecrets::open(&path, Keychain::Absent);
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

#[cfg(test)]
mod scope_tests {
    use super::scope_for;
    use std::path::Path;

    #[test]
    fn two_data_directories_get_two_keychain_names() {
        // This is the whole point: a test pointed at a temporary directory must not
        // name the entry the real profile reads.
        let a = scope_for(Path::new("/tmp/openclicky-a"));
        let b = scope_for(Path::new("/tmp/openclicky-b"));
        assert_ne!(a, b, "different profiles, different entries: {a} {b}");
    }

    #[test]
    fn one_directory_gets_the_same_name_every_time() {
        // A key saved by one process has to be found by the next one, so the name
        // cannot depend on the run.
        let a = scope_for(Path::new("/tmp/openclicky-a"));
        let again = scope_for(Path::new("/tmp/openclicky-a"));
        assert_eq!(a, again);
        assert!(a.starts_with('@'), "the suffix is appended to the key name");
    }
}
