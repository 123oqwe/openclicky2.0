//! Two-file memory (SRC-PRD N1–N5): a preference file that is never truncated,
//! and a project file that is compacted oldest-first.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use chrono::{DateTime, Utc};

use crate::error::{Error, Reason, Result};
use crate::lock_or_recover;

pub const PROFILE_MAX_CHARS: usize = 1200;
pub const PROJECTS_MAX_CHARS: usize = 2000;
pub(crate) const MAX_LINE_CHARS: usize = 200;

pub struct Memory {
    root: PathBuf,
    profile: Mutex<Vec<String>>,
    projects: Mutex<Vec<String>>,
    clock: Box<dyn Fn() -> DateTime<Utc> + Send + Sync>,
}

impl Memory {
    pub fn load(root: &Path) -> Result<Self> {
        std::fs::create_dir_all(root).map_err(|e| Error::Io(e.to_string()))?;
        let profile = read_lines(&root.join("profile.md"));
        let projects = read_lines(&root.join("projects.md"));
        Ok(Self {
            root: root.to_path_buf(),
            profile: Mutex::new(profile),
            projects: Mutex::new(projects),
            clock: Box::new(Utc::now),
        })
    }

    pub fn with_clock(mut self, f: Box<dyn Fn() -> DateTime<Utc> + Send + Sync>) -> Self {
        self.clock = f;
        self
    }

    pub fn add_preference(&self, line: &str) -> Result<()> {
        let line = check_line(line)?;
        if line.is_empty() {
            return Ok(());
        }
        {
            let mut p = lock_or_recover(&self.profile);
            if p.iter().any(|l| l == line) {
                return Ok(());
            }
            p.push(line.to_string());
        }
        match self.persist_profile() {
            Ok(()) => Ok(()),
            Err(e) => {
                // The line is in the buffer and not on disk. Keeping it makes the next
                // attempt look like a duplicate and report success while nothing is
                // stored, so the buffer must go back to what the file says.
                let mut p = lock_or_recover(&self.profile);
                p.retain(|l| l != line);
                Err(e)
            }
        }
    }

    pub fn add_project_fact(&self, line: &str) -> Result<()> {
        let line = check_line(line)?;
        if line.is_empty() {
            return Ok(());
        }
        {
            let mut p = lock_or_recover(&self.projects);
            if p.iter().any(|l| l == line) {
                return Ok(());
            }
            p.push(format!("- {} {}", (self.clock)().format("%Y-%m-%d"), line));
        }
        self.compact_projects()?;
        self.persist_projects()
    }

    pub fn forget(&self, needle: &str) -> Result<usize> {
        let needle = needle.trim().to_lowercase();
        // An empty needle matches every line, so a blank argument would erase
        // everything the user asked to keep.
        if needle.is_empty() {
            return Err(Error::BadRequest(Reason::new(
                "要忘掉什么？给一个关键词。",
                "What should be forgotten? Give me a keyword.",
            )));
        }
        let mut removed = 0;
        {
            let mut p = lock_or_recover(&self.profile);
            let before = p.len();
            p.retain(|l| !l.to_lowercase().contains(&needle));
            removed += before - p.len();
        }
        {
            let mut p = lock_or_recover(&self.projects);
            let before = p.len();
            p.retain(|l| !l.to_lowercase().contains(&needle));
            removed += before - p.len();
        }
        if removed > 0 {
            self.persist_profile()?;
            self.persist_projects()?;
        }
        Ok(removed)
    }

    /// Keep every visible preference in full, even over budget (SRC-PRD N4).
    pub fn profile_text(&self) -> String {
        visible_text(&lock_or_recover(&self.profile))
    }

    pub fn projects_text(&self) -> String {
        visible_text(&lock_or_recover(&self.projects))
    }

    pub fn profile_over_budget(&self) -> bool {
        self.profile_text().chars().count() > PROFILE_MAX_CHARS
    }

    /// Fold the oldest entries into a single `[compacted]` summary line.
    /// Terminates in one pass: keep the newest tail that fits the budget.
    pub fn compact_projects(&self) -> Result<()> {
        let mut p = lock_or_recover(&self.projects);
        let summary_budget = 64;
        let lengths: Vec<usize> = p.iter().map(|l| l.chars().count() + 1).collect();
        let total: usize = lengths.iter().sum();
        if total <= PROJECTS_MAX_CHARS {
            return Ok(());
        }
        let budget = PROJECTS_MAX_CHARS.saturating_sub(summary_budget);
        let mut kept = 0usize;
        let mut used = 0usize;
        for len in lengths.iter().rev() {
            if used + len > budget || kept + 1 >= p.len() {
                break;
            }
            used += len;
            kept += 1;
        }
        let dropped = p.len().saturating_sub(kept);
        if dropped == 0 {
            return Ok(());
        }
        let summary = format!("[compacted] 更早的项目记录 {dropped} 条");
        p.drain(0..dropped);
        p.insert(0, summary);
        Ok(())
    }

    /// Empty the buffer in memory and on disk.
    ///
    /// The directory is recreated if it is gone, because the caller that needs this
    /// most is the one that just deleted it: a wipe removes the memory directory and
    /// the shell keeps the same `Memory`. Without this, the next `remember` updated
    /// the buffer and then failed to persist, so the card showed a line the prompt
    /// could never load again (#42).
    pub fn clear(&self) -> Result<()> {
        lock_or_recover(&self.profile).clear();
        lock_or_recover(&self.projects).clear();
        std::fs::create_dir_all(&self.root).map_err(|e| Error::Io(e.to_string()))?;
        self.persist_profile()?;
        self.persist_projects()
    }

    fn persist_profile(&self) -> Result<()> {
        let body = lock_or_recover(&self.profile).join("\n");
        std::fs::write(self.root.join("profile.md"), body).map_err(|e| Error::Io(e.to_string()))
    }

    fn persist_projects(&self) -> Result<()> {
        let body = lock_or_recover(&self.projects).join("\n");
        std::fs::write(self.root.join("projects.md"), body).map_err(|e| Error::Io(e.to_string()))
    }
}

impl std::fmt::Debug for Memory {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Memory")
            .field("root", &self.root)
            .finish_non_exhaustive()
    }
}

pub(crate) fn check_line(text: &str) -> Result<&str> {
    let line = text.trim();
    if line.chars().count() > MAX_LINE_CHARS {
        return Err(Error::BadRequest(Reason::arg(
            "一句话最多 {} 个字符，把要点压缩一下",
            "one line holds at most {} characters; compress it",
            MAX_LINE_CHARS,
        )));
    }
    if would_redact(line) {
        return Err(Error::BadRequest(Reason::new(
            "这一行里有看起来像密钥的东西，不写进记忆",
            "this line contains something that looks like a credential, so it is not written to memory",
        )));
    }
    if line.chars().any(char::is_control) {
        return Err(Error::BadRequest(Reason::new(
            "记忆是一句话，不能带控制字符",
            "a remembered line must be one sentence without control characters",
        )));
    }
    Ok(line)
}

fn would_redact(line: &str) -> bool {
    crate::security::redact(line) != line
}

// Keep hidden lines in the raw buffers so forget can still remove them.
fn visible_text(lines: &[String]) -> String {
    lines
        .iter()
        .map(String::as_str)
        .filter(|line| !would_redact(line))
        .collect::<Vec<_>>()
        .join("\n")
}

fn read_lines(path: &Path) -> Vec<String> {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .map(|l| l.trim().to_string())
        .filter(|l| !l.is_empty())
        .collect()
}

/// The shell deletes the memory directory as part of a wipe and keeps this
/// object. Emptying it has to leave a store that still works.
#[test]
fn clearing_recreates_a_deleted_directory() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("memory");
    let m = Memory::load(&root).unwrap();
    m.add_preference("说话短一点").unwrap();
    std::fs::remove_dir_all(&root).unwrap();

    m.clear().unwrap();
    assert_eq!(m.profile_text(), "");
    m.add_preference("再来一次").unwrap();
    assert_eq!(
        Memory::load(&root).unwrap().profile_text(),
        "再来一次",
        "a remember after a wipe has to reach the disk"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mem() -> (tempfile::TempDir, Memory) {
        let dir = tempfile::tempdir().unwrap();
        let m = Memory::load(dir.path()).unwrap();
        (dir, m)
    }

    #[test]
    fn both_memory_writers_reject_unsafe_lines_before_persisting() {
        let (dir, m) = mem();
        let too_long = "长".repeat(MAX_LINE_CHARS + 1);
        for line in ["token=fixture-marker", "first\nsecond", &too_long] {
            assert!(m.add_preference(line).is_err());
            assert!(m.add_project_fact(line).is_err());
        }
        assert!(!dir.path().join("profile.md").exists());
        assert!(!dir.path().join("projects.md").exists());
    }

    #[test]
    fn preferences_are_deduplicated_and_persisted() {
        let (dir, m) = mem();
        m.add_preference("说话短一点").unwrap();
        m.add_preference("说话短一点").unwrap();
        assert_eq!(m.profile_text(), "说话短一点");
        let reloaded = Memory::load(dir.path()).unwrap();
        assert_eq!(reloaded.profile_text(), "说话短一点");
    }

    #[test]
    fn profile_is_never_truncated() {
        let (_d, m) = mem();
        for i in 0..80 {
            m.add_preference(&format!("偏好 {i} {}", "很长的内容".repeat(4)))
                .unwrap();
        }
        assert!(m.profile_over_budget());
        let text = m.profile_text();
        assert!(text.contains("偏好 79"));
        assert!(text.chars().count() > PROFILE_MAX_CHARS);
    }

    #[test]
    fn projects_are_compacted() {
        let (_d, m) = mem();
        for i in 0..200 {
            m.add_project_fact(&format!("事实 {i} {}", "细节".repeat(10)))
                .unwrap();
        }
        let text = m.projects_text();
        assert!(text.chars().count() <= PROJECTS_MAX_CHARS + 200);
        assert!(text.contains("[compacted]"));
        assert!(text.contains("事实 199"));
    }

    #[test]
    fn forget_removes_matching_lines_everywhere() {
        let (_d, m) = mem();
        m.add_preference("喜欢用表格").unwrap();
        m.add_preference("在做一个播客").unwrap();
        m.add_project_fact("播客第三期在剪").unwrap();
        let n = m.forget("播客").unwrap();
        assert_eq!(n, 2);
        assert!(!m.profile_text().contains("播客"));
        assert!(!m.projects_text().contains("播客"));
    }

    #[test]
    fn a_blank_needle_refuses_instead_of_erasing_everything() {
        let (_d, m) = mem();
        m.add_preference("喜欢用表格").unwrap();
        m.add_project_fact("播客第三期在剪").unwrap();

        assert!(m.forget("").is_err());
        assert!(m.forget("   ").is_err());
        assert!(m.profile_text().contains("喜欢用表格"));
        assert!(m.projects_text().contains("播客第三期在剪"));
    }
}
