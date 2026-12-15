use std::fs::File;
use std::path::Path;

use fs2::FileExt;

use openclicky_core::error::{Error, Result};

pub struct Singleton {
    _file: File,
}

impl Singleton {
    pub fn acquire(lock_path: &Path) -> Result<Self> {
        Self::lock(lock_path, FileExt::try_lock_exclusive)
    }

    pub(crate) fn acquire_shared(lock_path: &Path) -> Result<Self> {
        Self::lock(lock_path, FileExt::try_lock_shared)
    }

    fn lock(lock_path: &Path, try_lock: fn(&File) -> std::io::Result<()>) -> Result<Self> {
        if let Some(dir) = lock_path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| Error::Io(e.to_string()))?;
        }
        let file = std::fs::OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(lock_path)
            .map_err(|e| Error::Io(e.to_string()))?;
        try_lock(&file).map_err(lock_error)?;
        Ok(Self { _file: file })
    }
}

fn lock_error(error: std::io::Error) -> Error {
    if error.raw_os_error() == fs2::lock_contended_error().raw_os_error() {
        Error::State("已经有一个 OpenClicky 在运行".into())
    } else {
        Error::Io(error.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_lock_contention_means_another_instance_is_running() {
        let unsupported = std::io::Error::from(std::io::ErrorKind::Unsupported);
        let message = unsupported.to_string();
        assert_eq!(lock_error(unsupported), Error::Io(message));
        assert!(matches!(
            lock_error(fs2::lock_contended_error()),
            Error::State(_)
        ));
    }

    #[test]
    fn second_instance_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("openclicky.lock");
        let first = Singleton::acquire(&path).unwrap();
        assert!(
            Singleton::acquire(&path).is_err(),
            "second acquire must fail"
        );
        drop(first);
        // "Released on drop" is the contract; "released by the time the next line runs"
        // is not. `flock` is released when the descriptor closes, and Linux has been
        // observed to make a re-acquire fail for a moment after that. Poll briefly
        // rather than assert immediacy: a lock that is never released still fails here,
        // which is the property this test is for.
        let mut waited = 0;
        loop {
            if Singleton::acquire(&path).is_ok() {
                break;
            }
            assert!(
                waited < 1000,
                "the lock was still held a second after the handle was dropped"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
            waited += 10;
        }
    }
}
