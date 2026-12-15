use crate::singleton::Singleton;
use openclicky_core::error::{Error, Reason};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct Paths {
    pub config_dir: PathBuf,
    pub data_dir: PathBuf,
}

impl Paths {
    pub fn resolve(override_root: Option<&Path>) -> Self {
        if let Some(root) = override_root {
            return Self {
                config_dir: root.join("config"),
                data_dir: root.join("data"),
            };
        }
        let config_dir = dirs::config_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("openclicky");
        let data_dir = dirs::data_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("openclicky");
        Self {
            config_dir,
            data_dir,
        }
    }

    pub fn ensure(&self) -> std::io::Result<()> {
        let mut dirs = vec![
            self.config_dir.clone(),
            self.data_dir.clone(),
            self.data_dir.join("logs"),
            self.data_dir.join("workspace"),
            self.data_dir.join("memory"),
        ];
        dirs.push(self.config_dir.clone());
        for dir in dirs {
            std::fs::create_dir_all(&dir)?;
            harden(&dir)?;
        }
        Ok(())
    }

    pub fn config_file(&self) -> PathBuf {
        self.config_dir.join("config.toml")
    }
    pub fn db_file(&self) -> PathBuf {
        self.data_dir.join("app.db")
    }
    pub fn memory_dir(&self) -> PathBuf {
        self.data_dir.join("memory")
    }
    pub fn workspace_dir(&self) -> PathBuf {
        self.data_dir.join("workspace")
    }
    pub fn lock_provider(&self) -> openclicky_core::Result<Singleton> {
        match Singleton::acquire(&self.data_dir.join("provider.lock")) {
            Err(Error::State(_)) => Err(Error::BadRequest(Reason::new(
                "另一个操作正在修改服务商设置或密钥，请稍后再试。",
                "Another operation is changing the provider settings or key. Try again shortly.",
            ))),
            other => other,
        }
    }

    pub fn lock_file(&self) -> PathBuf {
        self.data_dir.join("openclicky.lock")
    }
}

/// Only this user may read what the app keeps.
///
/// `create_dir_all` respects the umask, which is 022 nearly everywhere, so the data
/// directory arrived as 0755: the transcript log and the chat database were readable by
/// every other account on the machine. The contents are the user's screen, their voice
/// and their conversations, so every directory this app owns is 0700.
#[cfg(unix)]
fn harden(dir: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mut perms = std::fs::metadata(dir)?.permissions();
    if perms.mode() & 0o077 != 0 {
        perms.set_mode(0o700);
        std::fs::set_permissions(dir, perms)?;
    }
    Ok(())
}

#[cfg(not(unix))]
fn harden(_dir: &Path) -> std::io::Result<()> {
    Ok(())
}

// Unix only, module and all: the assertion is about mode bits, and on Windows the
// `use super::*` below would be an unused import that clippy rejects.
#[cfg(all(test, unix))]
mod privacy_tests {
    use super::*;

    #[test]
    fn the_data_directory_is_readable_only_by_this_user() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let paths = Paths::resolve(Some(root.path()));
        paths.ensure().unwrap();
        for dir in [
            paths.config_dir.clone(),
            paths.data_dir.clone(),
            paths.data_dir.join("logs"),
            paths.data_dir.join("workspace"),
            paths.data_dir.join("memory"),
        ] {
            let mode = std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
            assert_eq!(
                mode,
                0o700,
                "{} is {:o}: anyone on this machine can read the transcripts",
                dir.display(),
                mode
            );
        }
    }
}
