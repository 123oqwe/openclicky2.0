//! Workspace sandbox. Every path is resolved and verified before use (SEC-5).

use std::path::{Component, Path, PathBuf};

use crate::error::{Error, Reason, Result};

/// Resolve `rel` inside `root`, rejecting absolute paths, `..` escapes and
/// symlinks that point outside the workspace.
pub fn resolve_in_workspace(root: &Path, rel: &str) -> Result<PathBuf> {
    let rel = rel.trim();
    if rel.is_empty() {
        return Ok(root.to_path_buf());
    }
    let candidate = Path::new(rel);
    if candidate.is_absolute() {
        return Err(Error::PolicyDenied(Reason::new(
            "不允许绝对路径",
            "absolute paths are not allowed",
        )));
    }
    for comp in candidate.components() {
        match comp {
            Component::ParentDir => {
                return Err(Error::PolicyDenied(Reason::new(
                    "不允许 .. 跳出工作区",
                    ".. cannot leave the workspace",
                )))
            }
            Component::Prefix(_) | Component::RootDir => {
                return Err(Error::PolicyDenied(Reason::new(
                    "不允许绝对路径",
                    "absolute paths are not allowed",
                )))
            }
            _ => {}
        }
    }
    let joined = root.join(candidate);
    let root_canonical = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());

    // Existing path: verify the canonical form stays inside the root.
    if joined.exists() {
        let canonical = std::fs::canonicalize(&joined).map_err(|e| Error::Io(e.to_string()))?;
        if !canonical.starts_with(&root_canonical) {
            return Err(Error::PolicyDenied(Reason::new(
                "路径指向工作区之外",
                "the path points outside the workspace",
            )));
        }
        return Ok(canonical);
    }

    // New path: verify the closest existing ancestor.
    let mut ancestor = joined.clone();
    while !ancestor.exists() {
        if !ancestor.pop() {
            break;
        }
    }
    let ancestor_canonical = std::fs::canonicalize(&ancestor).unwrap_or_else(|_| ancestor.clone());
    if !ancestor_canonical.starts_with(&root_canonical) {
        return Err(Error::PolicyDenied(Reason::new(
            "路径指向工作区之外",
            "the path points outside the workspace",
        )));
    }
    Ok(joined)
}

/// Does this path leave the workspace? Checked before asking for approval.
///
/// This has to answer exactly what `resolve_in_workspace` enforces, or the
/// policy allows a path the writer then refuses. A symlink inside the workspace
/// pointing outside is the case that used to split them: the string has no `..`
/// and is not absolute, but the writer follows the link.
pub fn escapes_workspace(root: &Path, rel: &str) -> bool {
    let rel = rel.trim();
    if rel.is_empty() {
        return false;
    }
    let candidate = Path::new(rel);
    if candidate.is_absolute() {
        return true;
    }
    if candidate
        .components()
        .any(|c| matches!(c, Component::ParentDir))
    {
        return true;
    }
    canonical_escape(root, &root.join(candidate))
}

fn canonical_escape(root: &Path, joined: &Path) -> bool {
    let root_canonical = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let existing = match joined.exists() {
        true => Some(joined.to_path_buf()),
        false => {
            let mut ancestor = joined.to_path_buf();
            while !ancestor.exists() {
                if !ancestor.pop() {
                    return false;
                }
            }
            Some(ancestor)
        }
    };
    match existing.and_then(|p| std::fs::canonicalize(p).ok()) {
        Some(canonical) => !canonical.starts_with(&root_canonical),
        None => true,
    }
}

pub fn read_text(root: &Path, rel: &str, max: usize) -> Result<String> {
    let path = resolve_in_workspace(root, rel)?;
    let bytes = std::fs::read(&path).map_err(|e| Error::Io(e.to_string()))?;
    let slice = &bytes[..bytes.len().min(max)];
    Ok(String::from_utf8_lossy(slice).to_string())
}

/// Atomic write: temp file in the same directory then rename.
pub fn write_text(root: &Path, rel: &str, content: &str, append: bool) -> Result<PathBuf> {
    // No protected list here: a caller with no list is a caller with no app paths
    // to protect, which is every test that only cares about the workspace rule.
    write_text_with(root, rel, content, append, false, &[])
}

/// `allow_outside` is only ever true after an explicit user approval; the write
/// is still confined to paths whose parent directory exists.
/// The same resolution `canonical_escape` uses: walk up to the deepest part that
/// exists, canonicalise that, and put the rest back. Two lexical answers to "what is
/// this path" in one file is how `the_policy_and_the_writer_agree_about_what_is_outside`
/// gets a hole, so the protected check goes through links exactly like the workspace
/// check does.
fn resolve_through_links(path: &Path) -> std::path::PathBuf {
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    let mut probe = path.to_path_buf();
    while !probe.exists() {
        match probe.file_name() {
            Some(name) => {
                tail.push(name.to_os_string());
                if !probe.pop() {
                    return path.to_path_buf();
                }
            }
            None => return path.to_path_buf(),
        }
    }
    let mut resolved = std::fs::canonicalize(&probe).unwrap_or(probe);
    for part in tail.into_iter().rev() {
        resolved.push(part);
    }
    resolved
}

/// Paths the application keeps its own state in. A tool may never write these,
/// approved or not: `config.toml` decides which endpoint receives screenshots and
/// the key, `app.db` holds the conversation, `memory/` holds what the user asked to
/// be remembered, and `secrets.enc` is the key itself. One approved write here is a
/// permanent redirect of everything the app sends.
pub fn protected_hit(path: &Path, protected: &[std::path::PathBuf]) -> Option<std::path::PathBuf> {
    let candidate = resolve_through_links(&normalise(path).ok()?);
    protected
        .iter()
        .filter_map(|entry| normalise(entry).ok())
        .find(|entry| {
            let entry = resolve_through_links(entry);
            // A database is more than its own filename: `app.db-wal`, `app.db-shm`
            // and `app.db.bak` are the same thing mid-write, and an exact match
            // misses all three. Only at the top level, so protecting a directory of
            // data does not swallow the workspace underneath it.
            if let (Some(parent), Some(name)) = (entry.parent(), entry.file_name()) {
                if candidate.parent() == Some(parent) {
                    if let Some(candidate_name) = candidate.file_name() {
                        // Any name that starts with the protected one, at the same
                        // level: `app.db-wal` and `app.db-shm` while the database is
                        // open, `app.db.bak` from a migration. A hyphen-only rule
                        // missed the backup, which sits in the real data directory.
                        let whole = name.to_string_lossy().to_string();
                        if candidate_name.to_string_lossy().starts_with(&whole) {
                            return true;
                        }
                    }
                }
            }
            candidate == entry || candidate.starts_with(&entry)
        })
}

fn refuse_if_protected(path: &Path, protected: &[std::path::PathBuf]) -> Result<()> {
    match protected_hit(path, protected) {
        Some(hit) => Err(Error::PolicyDenied(Reason::arg(
            "这是应用的配置或数据文件，工具不能改：{}（不受「允许越界写」影响）",
            "this is the app's own config or data file and a tool cannot change it: {} (not covered by the write-outside allowance)",
            hit.display(),
        ))),
        None => Ok(()),
    }
}

pub fn write_text_with(
    root: &Path,
    rel: &str,
    content: &str,
    append: bool,
    allow_outside: bool,
    protected: &[std::path::PathBuf],
) -> Result<PathBuf> {
    let path = if allow_outside && escapes_workspace(root, rel) {
        let candidate = Path::new(rel);
        let abs = if candidate.is_absolute() {
            candidate.to_path_buf()
        } else {
            root.join(candidate)
        };
        let normalised = normalise(&abs)?;
        let parent = normalised.parent().ok_or_else(|| {
            Error::PolicyDenied(Reason::new(
                "路径没有父目录",
                "the path has no parent directory",
            ))
        })?;
        if !parent.exists() {
            return Err(Error::PolicyDenied(Reason::new(
                "批准的目标目录不存在",
                "the approved target directory does not exist",
            )));
        }
        normalised
    } else {
        resolve_in_workspace(root, rel)?
    };
    refuse_if_protected(&path, protected)?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| Error::Io(e.to_string()))?;
    }
    if append {
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .map_err(|e| Error::Io(e.to_string()))?;
        f.write_all(content.as_bytes())
            .map_err(|e| Error::Io(e.to_string()))?;
        return Ok(path);
    }
    let tmp = path.with_extension(format!(
        "{}.tmp",
        path.extension()
            .map(|e| e.to_string_lossy().to_string())
            .unwrap_or_default()
    ));
    std::fs::write(&tmp, content).map_err(|e| Error::Io(e.to_string()))?;
    std::fs::rename(&tmp, &path).map_err(|e| Error::Io(e.to_string()))?;
    Ok(path)
}

/// Delete = move into `.trash/` so a destructive action stays reversible.
/// Collapse `..` without touching the filesystem (lexical normalisation).
fn normalise(path: &Path) -> Result<PathBuf> {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::ParentDir => {
                if !out.pop() {
                    return Err(Error::PolicyDenied(Reason::new(
                        "路径跳出了根目录",
                        "the path escapes the root",
                    )));
                }
            }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    Ok(out)
}

pub fn trash(root: &Path, rel: &str, protected: &[std::path::PathBuf]) -> Result<PathBuf> {
    let path = resolve_in_workspace(root, rel)?;
    // It resolves inside the workspace, so this cannot fire today. It is here so a
    // later change that lets delete reach outside cannot silently reach these.
    refuse_if_protected(&path, protected)?;
    if !path.exists() {
        return Err(Error::BadRequest(Reason::arg(
            "文件不存在：{}",
            "no such file: {}",
            rel,
        )));
    }
    let trash_dir = root.join(".trash");
    std::fs::create_dir_all(&trash_dir).map_err(|e| Error::Io(e.to_string()))?;
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "file".into());
    let stamp = chrono::Utc::now().format("%Y%m%d%H%M%S%3f").to_string();
    let dest = trash_dir.join(format!("{stamp}-{name}"));
    std::fs::rename(&path, &dest).map_err(|e| Error::Io(e.to_string()))?;
    Ok(dest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_parent_escape() {
        let dir = tempfile::tempdir().unwrap();
        assert!(resolve_in_workspace(dir.path(), "../../etc/passwd").is_err());
    }

    #[test]
    fn rejects_absolute() {
        let dir = tempfile::tempdir().unwrap();
        assert!(resolve_in_workspace(dir.path(), "/etc/passwd").is_err());
    }

    /// The reason travels with the error, so it has to read in the reader's
    /// language. A Chinese literal inside `PolicyDenied` reached the English UI
    /// as "This needs your approval: 不允许绝对路径".
    #[test]
    fn the_refusal_reads_in_the_readers_language() {
        let dir = tempfile::tempdir().unwrap();
        let err = resolve_in_workspace(dir.path(), "/etc/passwd").unwrap_err();
        let english = err.user_message_in(crate::error::Lang::En);
        assert!(
            !english
                .chars()
                .any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)),
            "English text still carries Chinese: {english}"
        );
        let chinese = err.user_message_in(crate::error::Lang::Zh);
        assert!(
            chinese
                .chars()
                .any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)),
            "Chinese text lost its Chinese: {chinese}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlink_escape() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(outside.path(), &link).unwrap();
        assert!(resolve_in_workspace(dir.path(), "link/secret.txt").is_err());
    }

    #[test]
    fn the_policy_and_the_writer_agree_about_what_is_outside() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("sub")).unwrap();
        // A link has to outlive the loop: a dangling one resolves through its
        // parent and the two predicates would agree for the wrong reason.
        #[cfg(unix)]
        let outside = tempfile::tempdir().unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(outside.path(), dir.path().join("link")).unwrap();

        #[cfg(unix)]
        const EXTRA: &[&str] = &["link/secret.txt"];
        #[cfg(not(unix))]
        const EXTRA: &[&str] = &[];

        let cases: Vec<&str> = ["a.txt", "sub/b.txt", "sub/new/c.txt", "../x", "/abs/x", ""]
            .into_iter()
            .chain(EXTRA.iter().copied())
            .collect();

        for rel in cases {
            let resolved = resolve_in_workspace(dir.path(), rel);
            assert_eq!(
                escapes_workspace(dir.path(), rel),
                resolved.is_err(),
                "the policy and the writer disagree about {rel:?}"
            );
        }
    }

    #[test]
    fn writes_and_reads_inside_workspace() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path()).unwrap();
        write_text(dir.path(), "out/a.txt", "hello", false).unwrap();
        assert_eq!(read_text(dir.path(), "out/a.txt", 1000).unwrap(), "hello");
    }

    #[test]
    fn trash_keeps_the_file_recoverable() {
        let dir = tempfile::tempdir().unwrap();
        write_text(dir.path(), "x.txt", "data", false).unwrap();
        let trashed = trash(dir.path(), "x.txt", &[]).unwrap();
        assert!(!dir.path().join("x.txt").exists());
        assert!(trashed.exists());
    }
}
