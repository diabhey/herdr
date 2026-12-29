//! Moving old sessions to the Trash. Nothing is deleted outright, so a
//! mistake is one drag back out of the Trash.

use super::{Provider, Session};
use std::path::{Path, PathBuf};

/// Everything on disk that belongs to a session.
pub fn files_of(session: &Session) -> Vec<PathBuf> {
    let path = &session.path;
    match session.provider {
        // `<id>.jsonl`, plus `<id>/` with subagents and stored tool output.
        Provider::Claude => {
            let mut files = vec![path.clone()];
            let dir = path.with_extension("");
            if dir.is_dir() {
                files.push(dir);
            }
            files
        }
        Provider::Codex => vec![path.clone()],
        // `agent-transcripts/<id>/<id>.jsonl`: the folder holds subagents too.
        Provider::Cursor => match path.parent() {
            Some(parent) if parent.file_name() == path.file_stem() => vec![parent.to_owned()],
            _ => vec![path.clone()],
        },
    }
}

/// Where trashed files go: the desktop's Trash, or a folder beside argus's state.
pub fn trash_dir() -> Option<PathBuf> {
    let home = dirs::home_dir()?;
    if cfg!(target_os = "macos") {
        Some(home.join(".Trash"))
    } else {
        Some(
            dirs::data_dir()
                .unwrap_or(home.join(".local/share"))
                .join("Trash/files"),
        )
    }
}

/// Move a session's files into `trash`. Refuses anything outside the
/// providers' own transcript folders, so a bad path can't take other files.
pub fn trash(session: &Session, home: &Path, trash: &Path) -> std::io::Result<()> {
    let mut allowed: Vec<PathBuf> = super::claude_roots(home)
        .into_iter()
        .map(|(_, root)| root.join("projects"))
        .collect();
    allowed.push(home.join(".codex/sessions"));
    allowed.push(home.join(".cursor/projects"));
    std::fs::create_dir_all(trash)?;
    for file in files_of(session) {
        if !allowed
            .iter()
            .any(|root| file.starts_with(root) && file != *root)
        {
            return Err(std::io::Error::other(format!(
                "{} is outside the transcript folders",
                file.display()
            )));
        }
        let name = file
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let mut target = trash.join(format!("argus-{}-{name}", session.provider.label()));
        let mut n = 2;
        while target.exists() {
            target = trash.join(format!("argus-{}-{name}-{n}", session.provider.label()));
            n += 1;
        }
        if let Err(err) = std::fs::rename(&file, &target) {
            // Another volume: copy, then remove the original.
            if err.kind() != std::io::ErrorKind::CrossesDevices {
                return Err(err);
            }
            copy_tree(&file, &target)?;
            if file.is_dir() {
                std::fs::remove_dir_all(&file)?;
            } else {
                std::fs::remove_file(&file)?;
            }
        }
    }
    Ok(())
}

fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    if from.is_dir() {
        std::fs::create_dir_all(to)?;
        for entry in std::fs::read_dir(from)? {
            let entry = entry?;
            copy_tree(&entry.path(), &to.join(entry.file_name()))?;
        }
        Ok(())
    } else {
        std::fs::copy(from, to).map(|_| ())
    }
}

/// `1.2 MB`, `340 KB`.
pub fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1000.0 && unit < UNITS.len() - 1 {
        value /= 1000.0;
        unit += 1;
    }
    if unit == 0 || value >= 100.0 {
        format!("{value:.0} {}", UNITS[unit])
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(provider: Provider, path: PathBuf) -> Session {
        Session {
            provider,
            id: "id".into(),
            path,
            cwd: None,
            title: None,
            last_prompt: None,
            last_reply: None,
            modified: 0,
            project: String::new(),
            size: 0,
            profile: String::new(),
            at_work: None,
            evidence: Default::default(),
        }
    }

    #[test]
    fn trash_moves_every_file_of_a_session_and_nothing_else() {
        let home = std::env::temp_dir().join(format!("argus-trash-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let project = home.join(".claude/projects/-w");
        std::fs::create_dir_all(project.join("id/subagents")).expect("mkdir");
        std::fs::write(project.join("id.jsonl"), "{}\n").expect("write");
        std::fs::write(project.join("id/subagents/a.jsonl"), "{}\n").expect("write");
        std::fs::write(project.join("other.jsonl"), "{}\n").expect("write");
        let cursor = home.join(".cursor/projects/p/agent-transcripts/cid");
        std::fs::create_dir_all(&cursor).expect("mkdir");
        std::fs::write(cursor.join("cid.jsonl"), "{}\n").expect("write");
        let bin = home.join("Trash");

        trash(
            &session(Provider::Claude, project.join("id.jsonl")),
            &home,
            &bin,
        )
        .expect("trash");
        assert!(!project.join("id.jsonl").exists());
        assert!(!project.join("id").exists());
        assert!(project.join("other.jsonl").exists());
        assert!(bin.join("argus-claude-id.jsonl").exists());
        assert!(bin.join("argus-claude-id/subagents/a.jsonl").exists());

        trash(
            &session(Provider::Cursor, cursor.join("cid.jsonl")),
            &home,
            &bin,
        )
        .expect("trash");
        assert!(!cursor.exists());
        assert!(bin.join("argus-cursor-cid/cid.jsonl").exists());

        let work = home.join(".claude-work/projects/-w");
        std::fs::create_dir_all(&work).expect("mkdir");
        std::fs::write(work.join("wid.jsonl"), "{}\n").expect("write");
        trash(
            &session(Provider::Claude, work.join("wid.jsonl")),
            &home,
            &bin,
        )
        .expect("trash");
        assert!(!work.join("wid.jsonl").exists());
        assert!(bin.join("argus-claude-wid.jsonl").exists());

        let stray = session(Provider::Codex, home.join("notes.jsonl"));
        std::fs::write(&stray.path, "keep").expect("write");
        assert!(trash(&stray, &home, &bin).is_err());
        assert!(stray.path.exists());
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn sizes_read_like_a_file_manager() {
        assert_eq!(format_size(512), "512 B");
        assert_eq!(format_size(1_234_000), "1.2 MB");
        assert_eq!(format_size(340_000), "340 KB");
    }
}
