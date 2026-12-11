//! Where argus keeps its files. Inside herdr the plugin directories come from
//! the environment. From a shell (`argus load`, the server-room door) they are
//! the same directories herdr hands the plugin.

use std::path::{Path, PathBuf};

fn env_dir(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

fn home() -> PathBuf {
    dirs::home_dir().unwrap_or_else(std::env::temp_dir)
}

/// `building.toml`, `commands.toml`: files you edit.
pub fn config_dir() -> PathBuf {
    env_dir("HERDR_PLUGIN_CONFIG_DIR").unwrap_or_else(|| {
        env_dir("XDG_CONFIG_HOME")
            .unwrap_or_else(|| home().join(".config"))
            .join("herdr/plugins/config/argus")
    })
}

/// The journal, the door's requests and grants: files argus writes.
pub fn state_dir() -> PathBuf {
    env_dir("HERDR_PLUGIN_STATE_DIR").unwrap_or_else(|| {
        env_dir("XDG_STATE_HOME")
            .unwrap_or_else(|| home().join(".local/state"))
            .join("herdr/plugins/argus")
    })
}

/// `~` and `~/x` as the home directory; everything else as written.
pub fn expand(path: &str) -> PathBuf {
    expand_in(path, &home())
}

pub fn expand_in(path: &str, home: &Path) -> PathBuf {
    match path.strip_prefix('~') {
        Some("") => home.to_owned(),
        Some(rest) if rest.starts_with('/') => home.join(rest.trim_start_matches('/')),
        _ => PathBuf::from(path),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tilde_is_home_and_other_paths_stay() {
        let home = Path::new("/home/me");
        assert_eq!(expand_in("~", home), Path::new("/home/me"));
        assert_eq!(expand_in("~/code", home), Path::new("/home/me/code"));
        assert_eq!(expand_in("/srv/work", home), Path::new("/srv/work"));
        assert_eq!(expand_in("~other/x", home), Path::new("~other/x"));
    }
}
