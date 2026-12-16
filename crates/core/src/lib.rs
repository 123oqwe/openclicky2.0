//! OpenClicky core: all product rules, state machines and algorithms.
//!
//! This crate is deliberately free of GUI, network and platform dependencies so
//! that every rule can be tested offline and deterministically. The outside
//! world enters only through the traits in [`ports`].

pub mod agent;
pub mod annotations;
pub mod clock;
pub mod config;
pub mod deletion;
pub mod deps;
pub mod dictation;
pub mod error;
pub mod geom;
pub mod health;
pub mod hotkey;
pub mod memory;
pub mod metrics;
pub mod ports;
pub mod privacy;
pub mod prompt;
pub mod providers;
pub mod router;
pub mod routines;
pub mod security;
pub mod store;
pub mod suggest;
pub mod text;
pub mod tools;
pub mod ui;
pub mod usage;
pub mod voice;
// TR-14 is not wired: the state machine stays compiled under test only (#47, #436).
#[cfg(test)]
pub mod walkthrough;

pub use error::{Error, Permission, Result};

/// Takes a lock even when an earlier holder panicked and poisoned it.
///
/// A single panic would otherwise turn into a panic in every later caller.
/// The values guarded across this workspace stay usable after one.
pub fn lock_or_recover<T>(m: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

pub fn read_or_recover<T>(m: &std::sync::RwLock<T>) -> std::sync::RwLockReadGuard<'_, T> {
    m.read().unwrap_or_else(|poisoned| poisoned.into_inner())
}

pub fn write_or_recover<T>(m: &std::sync::RwLock<T>) -> std::sync::RwLockWriteGuard<'_, T> {
    m.write().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Event stream emitted by the orchestrator towards the UI shell.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(tag = "kind", content = "data")]
pub enum AppEvent {
    State(voice::State),
    Transcript {
        text: String,
        partial: bool,
    },
    Delta {
        text: String,
    },
    Answer {
        text: String,
    },
    Annotations {
        plan_id: String,
    },
    Subtitle {
        text: String,
    },
    TaskUpdated {
        id: String,
        state: agent::TaskState,
        message: String,
    },
    ApprovalRequest {
        id: String,
        tool: String,
        risk: tools::Risk,
    },
    Usage {
        percent: f64,
    },
    Notice {
        code: String,
        message: String,
    },
    Dictation {
        text: String,
        partial: bool,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex, RwLock};

    #[test]
    fn a_poisoned_lock_still_reads() {
        let values = Arc::new(Mutex::new(vec![1]));
        let poisoner = values.clone();
        let _ = std::thread::spawn(move || {
            let _guard = poisoner.lock().unwrap();
            panic!("poison the lock");
        })
        .join();
        assert!(values.is_poisoned());
        assert_eq!(*lock_or_recover(&values), vec![1]);
    }

    #[test]
    fn a_poisoned_rwlock_still_reads_and_writes() {
        let values = Arc::new(RwLock::new(Vec::<i32>::new()));
        let poisoner = values.clone();
        let _ = std::thread::spawn(move || {
            let mut guard = poisoner.write().unwrap();
            guard.push(1);
            panic!("poison the lock");
        })
        .join();
        assert!(values.is_poisoned());
        assert_eq!(*read_or_recover(&values), vec![1]);
        write_or_recover(&values).push(2);
        assert_eq!(*read_or_recover(&values), vec![1, 2]);
    }
}
