//! Which subscription a session runs on. A harness keeps its sign-in in a
//! folder of its own, `~/.claude` or the one `CLAUDE_CONFIG_DIR` names, so
//! the folder a session was started with says which account pays for it.
//!
//! Only the account's email address is read, on this machine, and it is never
//! sent anywhere. What was signed in when is kept in `signins.json` in the
//! plugin's state directory: a folder can be signed in to another account
//! tomorrow, and what was spent today stays with today's.

use crate::sessions::Provider;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const CLAUDE_VAR: &str = "CLAUDE_CONFIG_DIR";
const CODEX_VAR: &str = "CODEX_HOME";
/// The variables that name a sign-in folder.
pub const HOME_VARS: [&str; 2] = [CLAUDE_VAR, CODEX_VAR];

/// The folder a harness keeps its sign-in in.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Home {
    pub provider: Provider,
    pub dir: PathBuf,
}

impl Home {
    /// The one a harness uses when its environment names no other.
    pub fn usual(provider: Provider, user: &Path) -> Home {
        let name = match provider {
            Provider::Claude => ".claude",
            Provider::Codex => ".codex",
            Provider::Cursor => ".cursor",
        };
        Home {
            provider,
            dir: user.join(name),
        }
    }

    /// The one a harness uses with this environment.
    pub fn with(provider: Provider, var: impl Fn(&str) -> Option<String>, user: &Path) -> Home {
        let named = match provider {
            Provider::Claude => var(CLAUDE_VAR),
            Provider::Codex => var(CODEX_VAR),
            Provider::Cursor => None,
        };
        match named.filter(|dir| !dir.trim().is_empty()) {
            Some(dir) => Home {
                provider,
                dir: PathBuf::from(dir.trim_end_matches('/')),
            },
            None => Home::usual(provider, user),
        }
    }

    /// The one a transcript was written in.
    pub fn of_transcript(provider: Provider, path: &Path) -> Option<Home> {
        let inside = match provider {
            Provider::Claude | Provider::Cursor => "projects",
            Provider::Codex => "sessions",
        };
        // The highest one: a project can have a folder of that name too.
        path.ancestors()
            .filter(|dir| dir.file_name().is_some_and(|name| name == inside))
            .last()
            .and_then(Path::parent)
            .map(|dir| Home {
                provider,
                dir: dir.to_owned(),
            })
    }

    fn key(&self) -> String {
        format!("{} {}", self.provider.label(), self.dir.display())
    }

    /// The account signed in there now.
    fn read(&self, user: &Path) -> Reading {
        match self.provider {
            Provider::Claude => {
                let inside = self.dir.join(".claude.json");
                // The usual folder's settings file is beside it, unless the
                // variable names that folder: then it is inside, as in any
                // other. Claude writes it as it runs, so the last one written
                // is the one in use.
                let beside = user.join(".claude.json");
                let written =
                    |file: &Path| std::fs::metadata(file).and_then(|meta| meta.modified());
                let file = if self.dir == user.join(".claude")
                    && written(&beside).ok() >= written(&inside).ok()
                {
                    beside
                } else {
                    inside
                };
                reading(&file, claude_account)
            }
            Provider::Codex => reading(&self.dir.join("auth.json"), codex_account),
            // Cursor keeps no address where it can be read.
            Provider::Cursor => Reading::Unknown,
        }
    }

    /// The account signed in there now, when it can be told.
    pub fn signed_in(&self, user: &Path) -> Option<String> {
        match self.read(user) {
            Reading::Account(account) => account,
            Reading::Unknown => None,
        }
    }
}

enum Reading {
    /// The file reads. None: nobody is signed in with a subscription.
    Account(Option<String>),
    /// It doesn't, which says nothing: it may be half written just now.
    Unknown,
}

fn reading(file: &Path, account: impl Fn(&str) -> Option<Option<String>>) -> Reading {
    std::fs::read_to_string(file)
        .ok()
        .and_then(|text| account(&text))
        .map_or(Reading::Unknown, |account| {
            Reading::Account(
                account
                    .map(|account| account.trim().to_owned())
                    .filter(|account| !account.is_empty()),
            )
        })
}

fn claude_account(text: &str) -> Option<Option<String>> {
    #[derive(Deserialize)]
    struct Settings {
        #[serde(rename = "oauthAccount")]
        account: Option<Account>,
    }
    #[derive(Deserialize)]
    struct Account {
        #[serde(rename = "emailAddress")]
        email: Option<String>,
    }
    let settings: Settings = serde_json::from_str(text).ok()?;
    Some(settings.account.and_then(|account| account.email))
}

/// Codex keeps the address only inside its identity token: the middle part
/// of three, base64 without padding. The token itself is not kept.
fn codex_account(text: &str) -> Option<Option<String>> {
    #[derive(Deserialize)]
    struct Auth {
        tokens: Option<Tokens>,
    }
    #[derive(Deserialize)]
    struct Tokens {
        id_token: Option<String>,
    }
    #[derive(Deserialize)]
    struct Claims {
        email: Option<String>,
    }
    let auth: Auth = serde_json::from_str(text).ok()?;
    let Some(token) = auth.tokens.and_then(|tokens| tokens.id_token) else {
        return Some(None);
    };
    let claims = base64url(token.split('.').nth(1)?)?;
    let claims: Claims = serde_json::from_slice(&claims).ok()?;
    Some(claims.email)
}

fn base64url(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    let (mut held, mut bits) = (0u32, 0u32);
    for byte in text.trim_end_matches('=').bytes() {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'-' | b'+' => 62,
            b'_' | b'/' => 63,
            _ => return None,
        };
        held = (held << 6 | u32::from(value)) & 0xffff;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((held >> bits) as u8);
        }
    }
    Some(out)
}

/// Your home folder.
pub fn user() -> PathBuf {
    dirs::home_dir().unwrap_or_else(std::env::temp_dir)
}

/// The sign-in folders to look at whether or not anything runs in them:
/// `~/.claude`, each `~/.claude-<name>`, and `~/.codex`.
pub fn usual_homes(user: &Path) -> Vec<Home> {
    crate::sessions::claude_roots(user)
        .into_iter()
        .map(|(_, dir)| Home {
            provider: Provider::Claude,
            dir,
        })
        .chain([Home::usual(Provider::Codex, user)])
        .collect()
}

/// Two addresses for one account.
pub fn same(a: &str, b: &str) -> bool {
    a.trim().eq_ignore_ascii_case(b.trim())
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Since {
    at: i64,
    /// None: signed out, or signed in without a subscription.
    account: Option<String>,
}

/// Which account each sign-in folder was signed in to, and since when.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Signins {
    /// By folder, oldest first.
    #[serde(default)]
    homes: BTreeMap<String, Vec<Since>>,
}

impl Signins {
    pub fn load(state_dir: &Path) -> Signins {
        std::fs::read_to_string(state_dir.join("signins.json"))
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    /// Only you can read it: it has your addresses in it.
    pub fn save(&self, state_dir: &Path) -> std::io::Result<()> {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let path = state_dir.join("signins.json");
        let tmp = path.with_extension(format!("json.tmp{}", std::process::id()));
        std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)?
            .write_all(&serde_json::to_vec(self)?)?;
        std::fs::rename(tmp, path)
    }

    /// Look at who is signed in now. Returns whether any account changed.
    pub fn look<'a>(
        &mut self,
        homes: impl IntoIterator<Item = &'a Home>,
        user: &Path,
        now: i64,
    ) -> bool {
        let mut changed = false;
        for home in homes {
            if let Reading::Account(account) = home.read(user) {
                changed |= self.note(home, account, now);
            }
        }
        changed
    }

    pub fn note(&mut self, home: &Home, account: Option<String>, now: i64) -> bool {
        let seen = self.homes.entry(home.key()).or_default();
        if seen.last().is_some_and(|last| last.account == account) {
            return false;
        }
        seen.push(Since { at: now, account });
        true
    }

    pub fn knows(&self, home: &Home) -> bool {
        self.homes.contains_key(&home.key())
    }

    /// The sign-ins on record with a look at who is signed in now.
    pub fn current(state_dir: &Path, now: i64) -> Signins {
        let user = user();
        let mut signins = Signins::load(state_dir);
        signins.look(&usual_homes(&user), &user, now);
        signins
    }

    /// The account signed in to a folder, as last seen.
    pub fn now(&self, home: &Home) -> Option<&str> {
        self.homes.get(&home.key())?.last()?.account.as_deref()
    }

    /// The account that was signed in to a folder then. None before the
    /// office first looked: who it was then isn't known.
    pub fn at(&self, home: &Home, when: i64) -> Option<&str> {
        self.homes
            .get(&home.key())?
            .iter()
            .rev()
            .find(|since| since.at <= when)?
            .account
            .as_deref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_usual_folders_settings_are_the_ones_written_last() {
        let user = std::env::temp_dir().join(format!("argus-settings-{}", std::process::id()));
        std::fs::create_dir_all(user.join(".claude")).expect("folder");
        let write = |file: &str, email: &str, at: u64| {
            let path = user.join(file);
            let text = format!(r#"{{"oauthAccount":{{"emailAddress":"{email}"}}}}"#);
            std::fs::write(&path, text).expect("write");
            let at = std::time::UNIX_EPOCH + std::time::Duration::from_secs(at);
            let file = std::fs::File::options().write(true).open(&path);
            file.expect("open").set_modified(at).expect("time");
        };
        let home = Home::usual(Provider::Claude, &user);
        let who = || home.signed_in(&user);
        assert_eq!(who(), None);
        // CLAUDE_CONFIG_DIR names the usual folder: the file is inside it.
        write(".claude/.claude.json", "inside@example.com", 100);
        assert_eq!(who().as_deref(), Some("inside@example.com"));
        write(".claude.json", "beside@example.com", 200);
        assert_eq!(who().as_deref(), Some("beside@example.com"));
        write(".claude/.claude.json", "inside@example.com", 300);
        assert_eq!(who().as_deref(), Some("inside@example.com"));
        std::fs::remove_dir_all(user).expect("cleanup");
    }

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("argus-accounts-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch folder");
        dir
    }

    fn token(claims: &str) -> String {
        const DIGITS: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
        let mut text = String::new();
        for chunk in claims.as_bytes().chunks(3) {
            let word = chunk
                .iter()
                .fold(0u32, |word, byte| word << 8 | u32::from(*byte))
                << (8 * (3 - chunk.len()));
            for digit in 0..=chunk.len() {
                text.push(DIGITS[(word >> (18 - 6 * digit)) as usize & 63] as char);
            }
        }
        format!("e30.{text}.c2ln")
    }

    #[test]
    fn the_environment_names_the_sign_in_folder_and_the_usual_one_is_the_default() {
        let user = Path::new("/home/me");
        let none = |_: &str| None;
        let work = |name: &str| (name == CLAUDE_VAR).then(|| "/home/me/.claude-work/".to_owned());
        let dir = |provider, var: &dyn Fn(&str) -> Option<String>| {
            Home::with(provider, var, user).dir.display().to_string()
        };
        assert_eq!(dir(Provider::Claude, &none), "/home/me/.claude");
        assert_eq!(dir(Provider::Claude, &work), "/home/me/.claude-work");
        // Claude's variable says nothing about Codex.
        assert_eq!(dir(Provider::Codex, &work), "/home/me/.codex");
        assert_eq!(
            dir(Provider::Claude, &|_| Some(String::new())),
            "/home/me/.claude"
        );
    }

    #[test]
    fn a_transcript_says_which_folder_it_was_written_in() {
        let of = |provider, path: &str| {
            Home::of_transcript(provider, Path::new(path)).map(|home| home.dir)
        };
        assert_eq!(
            of(
                Provider::Claude,
                "/home/me/.claude-work/projects/-w/projects/a.jsonl"
            ),
            Some("/home/me/.claude-work".into())
        );
        assert_eq!(
            of(
                Provider::Codex,
                "/home/me/.codex/sessions/2026/12/01/rollout.jsonl"
            ),
            Some("/home/me/.codex".into())
        );
        assert_eq!(of(Provider::Claude, "/t/a.jsonl"), None);
    }

    #[test]
    fn the_account_is_read_from_each_harness_own_file() {
        let user = scratch("read");
        std::fs::create_dir_all(user.join(".claude-work")).expect("folder");
        std::fs::create_dir_all(user.join(".codex")).expect("folder");
        let write = |path: &str, text: &str| std::fs::write(user.join(path), text).expect("write");
        write(
            ".claude.json",
            r#"{"projects":{},"oauthAccount":{"emailAddress":"you@example.com"}}"#,
        );
        write(
            ".claude-work/.claude.json",
            r#"{"oauthAccount":{"emailAddress":"you@work.example"}}"#,
        );
        let id = token(r#"{"sub":"1","email":"you@example.com","name":"Zoë ~?"}"#);
        write(
            ".codex/auth.json",
            &format!(r#"{{"auth_mode":"chatgpt","tokens":{{"id_token":"{id}"}}}}"#),
        );
        let work = Home {
            provider: Provider::Claude,
            dir: user.join(".claude-work"),
        };
        let claude = Home::usual(Provider::Claude, &user);
        let codex = Home::usual(Provider::Codex, &user);
        assert_eq!(claude.signed_in(&user).as_deref(), Some("you@example.com"));
        assert_eq!(work.signed_in(&user).as_deref(), Some("you@work.example"));
        assert_eq!(codex.signed_in(&user).as_deref(), Some("you@example.com"));
        assert_eq!(Home::usual(Provider::Cursor, &user).signed_in(&user), None);

        let mut signins = Signins::default();
        assert!(signins.look([&claude, &work, &codex], &user, 100));
        assert!(!signins.look([&claude, &work, &codex], &user, 200));
        // A file caught half written says nothing, so the account stands.
        write(".claude.json", r#"{"oauthAcc"#);
        assert!(!signins.look([&claude], &user, 300));
        assert_eq!(signins.now(&claude), Some("you@example.com"));
        // An API key is no subscription.
        write(
            ".codex/auth.json",
            r#"{"OPENAI_API_KEY":"x","tokens":null}"#,
        );
        assert!(signins.look([&codex], &user, 400));
        assert_eq!(signins.now(&codex), None);
        std::fs::remove_dir_all(user).expect("clean up");
    }

    #[test]
    fn what_was_signed_in_then_stands_after_someone_else_signs_in() {
        let home = Home::usual(Provider::Claude, Path::new("/home/me"));
        let mut signins = Signins::default();
        assert!(signins.note(&home, Some("you@example.com".into()), 100));
        assert!(signins.note(&home, Some("you@work.example".into()), 500));
        assert_eq!(signins.at(&home, 50), None);
        assert_eq!(signins.at(&home, 100), Some("you@example.com"));
        assert_eq!(signins.at(&home, 499), Some("you@example.com"));
        assert_eq!(signins.at(&home, 900), Some("you@work.example"));

        let state = scratch("save");
        signins.save(&state).expect("saves");
        assert_eq!(Signins::load(&state), signins);
        std::fs::remove_dir_all(state).expect("clean up");
    }
}
