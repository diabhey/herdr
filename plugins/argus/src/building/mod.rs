//! The building: the floors of the office, the harnesses each floor may start
//! and under which account, the personas a session can take, and the house
//! rules for the server room and for sounds.
//!
//! It is read from `building.toml` in the plugin config directory, or from the
//! file `argus load <file>` points at, and read again whenever that file
//! changes. Without a file the building is one ground floor with every harness
//! found on this machine. The file holds account names and private paths, so
//! it lives outside the repository.

pub mod defaults;
pub mod launch;

use crate::accounts::{self, Home, Signins};
use crate::paths;
use crate::sessions::spend::{self, Price};
use crate::sessions::{Provider, Session};
use anyhow::{Context, Result, bail};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// What a session may do at the server-room door.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Access {
    /// Wait at the door until someone in the office answers.
    Ask,
    Allow,
    Deny,
}

impl Access {
    /// The one that lets less through.
    pub fn stricter(self, other: Access) -> Access {
        let rank = |access| match access {
            Access::Allow => 0,
            Access::Ask => 1,
            Access::Deny => 2,
        };
        if rank(other) > rank(self) {
            other
        } else {
            self
        }
    }

    pub fn word(self) -> &'static str {
        match self {
            Access::Ask => "ask",
            Access::Allow => "allow",
            Access::Deny => "deny",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Floor {
    pub id: String,
    pub name: String,
    /// Folders that belong to this floor. A floor without any takes whatever
    /// no other floor claims.
    pub roots: Vec<PathBuf>,
    /// The harnesses this floor has a subscription for, as indices into
    /// `Building::harnesses`.
    pub harnesses: Vec<usize>,
    pub done_sound: Option<PathBuf>,
    pub request_sound: Option<PathBuf>,
    /// This floor's own rule at the server-room door.
    pub server_room: Option<Access>,
}

/// How a harness takes the first task.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Prompt {
    /// As the last argument: `claude "fix the bug"`.
    Argument,
    /// After a flag: `tool -i "fix the bug"`.
    Flag(String),
    /// It can't take one at launch: you type it in the session.
    Typed,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Harness {
    pub id: String,
    /// `Claude Code`.
    pub name: String,
    /// The herdr agent kind: claude, codex, cursor, …
    pub kind: String,
    /// The account the subscription is under. Shown in the launcher, never sent anywhere.
    pub account: Option<String>,
    /// The subscription's name, such as `Max`.
    pub plan: Option<String>,
    /// What the plan costs a month, in USD, when the file says.
    pub monthly: Option<f64>,
    /// The program and its arguments.
    pub command: Vec<String>,
    /// Environment that selects the account, such as `CLAUDE_CONFIG_DIR`.
    pub env: Vec<(String, String)>,
    pub prompt: Prompt,
    /// The folder it keeps its sign-in in, for a harness argus knows.
    pub home: Option<Home>,
    /// The account signed in there, as last seen. Not in the file.
    pub signed_in: Option<String>,
}

impl Harness {
    /// The account the file gives it, when that is an address and not a note
    /// such as `work`, which says nothing about who is signed in.
    fn address(&self) -> Option<&str> {
        self.account
            .as_deref()
            .filter(|account| account.contains('@'))
    }

    /// The account the file gives it and the one signed in, when they differ.
    fn swapped(&self) -> Option<(&str, &str)> {
        let (says, is) = (self.address()?, self.signed_in.as_deref()?);
        (!accounts::same(says, is)).then_some((says, is))
    }

    /// `Claude Code · you@example.com · Max`. When another account is signed
    /// in than the file says, that one, since it is the one that pays.
    pub fn label(&self) -> String {
        let account = match self.swapped() {
            Some((says, is)) => Some(format!("signed in as {is}, not {says}")),
            None => self.account.clone(),
        };
        [Some(self.name.clone()), account, self.plan.clone()]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" · ")
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Persona {
    pub id: String,
    pub name: String,
    /// One line for the launcher.
    pub about: String,
    /// Standing instructions the session starts with.
    pub brief: String,
    /// Extra arguments by harness kind.
    pub args: BTreeMap<String, Vec<String>>,
    /// This persona's own rule at the server-room door.
    pub server_room: Option<Access>,
}

/// One reviewer of a team: the tab it works in and what it looks for.
#[derive(Clone, Debug, PartialEq)]
pub struct Role {
    pub id: String,
    pub looks_for: String,
}

/// A review done by several sessions: reviewers that each look for one kind
/// of problem, then a lead that merges what they found.
#[derive(Clone, Debug, PartialEq)]
pub struct Team {
    pub id: String,
    /// In the new-session dialog: `Security review team`.
    pub name: String,
    pub about: String,
    /// In a sentence: `Security review`.
    pub title: String,
    pub reviewers: Vec<Role>,
    /// What every member starts with, and the arguments that keep it from
    /// changing anything.
    pub charter: Persona,
    /// What the lead is told before it is handed the reports.
    pub merge: String,
}

impl Team {
    /// What a reviewer is asked: its side of the review, then the subject.
    pub fn brief(&self, role: &Role, subject: &str) -> String {
        format!(
            "{}, your part: {}.\n{}\n\nWhat to review: {}",
            self.title,
            role.id,
            role.looks_for,
            subject.trim()
        )
    }
}

/// The house rules for the server room.
#[derive(Clone, Debug, PartialEq)]
pub struct Gate {
    pub access: Access,
    /// Commands that only look: `docker ps`, `docker logs`.
    pub read_only: Access,
    /// How long a grant lasts. Zero: until the session ends.
    pub grant_minutes: u64,
    /// How long a command waits at the door before it gives up.
    pub wait_seconds: u64,
    /// The programs behind the door.
    pub tools: Vec<String>,
    pub sandbox: Vec<String>,
}

impl Default for Gate {
    fn default() -> Self {
        Gate {
            access: Access::Ask,
            read_only: Access::Allow,
            grant_minutes: 0,
            wait_seconds: 90,
            tools: [
                "docker",
                "docker-compose",
                "podman",
                "nerdctl",
                "kubectl",
                "terraform",
                "aws",
                "az",
                "gcloud",
            ]
            .map(String::from)
            .to_vec(),
            sandbox: Vec::new(),
        }
    }
}

/// A name on the building's walls: yours, your company's, a product's.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Brand {
    pub name: String,
    /// The sign's colour, when the file picks one.
    pub color: Option<(u8, u8, u8)>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Sounds {
    pub done: Option<PathBuf>,
    pub request: Option<PathBuf>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Building {
    /// Newer top-level settings that this version skipped.
    pub warning: Option<String>,
    pub budget_30d: Option<f64>,
    pub checks: Vec<String>,
    pub name: String,
    /// Bottom to top: the first is the ground floor.
    pub floors: Vec<Floor>,
    pub harnesses: Vec<Harness>,
    pub personas: Vec<Persona>,
    /// Reviews that several sessions do together.
    pub teams: Vec<Team>,
    pub server_room: Gate,
    pub sounds: Sounds,
    /// Prices the file adds to the built-in list, or replaces in it.
    pub prices: Vec<(String, Price)>,
    /// Signs in the lobby and the board room.
    pub brands: Vec<Brand>,
    /// The name over your head as you walk the office.
    pub avatar: String,
    /// The file it was read from. None for the built-in building.
    pub source: Option<PathBuf>,
}

impl Building {
    /// `G` for the ground floor, then `1`, `2`, …
    pub fn level(index: usize) -> String {
        if index == 0 {
            "G".into()
        } else {
            index.to_string()
        }
    }

    /// The floor that takes folders no floor claims: the first without roots,
    /// else the ground floor.
    pub fn default_floor(&self) -> usize {
        self.floors
            .iter()
            .position(|floor| floor.roots.is_empty())
            .unwrap_or(0)
    }

    /// The floor a folder is on: the floor with the deepest root above it.
    pub fn floor_of(&self, cwd: Option<&str>) -> usize {
        let Some(cwd) = cwd.filter(|cwd| !cwd.is_empty()) else {
            return self.default_floor();
        };
        let cwd = Path::new(cwd);
        let resolved = std::fs::canonicalize(cwd).ok();
        self.floors
            .iter()
            .enumerate()
            .flat_map(|(index, floor)| floor.roots.iter().map(move |root| (index, root)))
            .filter(|(_, root)| {
                cwd.starts_with(root)
                    || resolved.as_ref().is_some_and(|path| path.starts_with(root))
            })
            .max_by_key(|(_, root)| root.components().count())
            .map_or_else(|| self.default_floor(), |(index, _)| index)
    }

    /// The floor a folder is really on, with links and `..` followed in the
    /// folder and in the roots. It decides which account a session starts
    /// under, so a link on one floor can't lend its account to another's
    /// folder. It reads the disk for every root: not for a draw loop.
    pub fn floor_of_real(&self, folder: &Path) -> usize {
        let Ok(folder) = std::fs::canonicalize(folder) else {
            return self.floor_of(folder.to_str());
        };
        self.floors
            .iter()
            .enumerate()
            .flat_map(|(index, floor)| floor.roots.iter().map(move |root| (index, root)))
            .filter_map(|(index, root)| Some((index, std::fs::canonicalize(root).ok()?)))
            .filter(|(_, root)| folder.starts_with(root))
            .max_by_key(|(_, root)| root.components().count())
            .map_or_else(|| self.default_floor(), |(index, _)| index)
    }

    /// The floor a session sits on: the one with the subscription it runs on.
    ///
    /// The account it is signed in to decides. Where that can't be told, the
    /// harness that uses the same sign-in folder does. When several floors
    /// have the subscription, or none has, it is the folder's floor.
    pub fn floor_for(
        &self,
        home: Option<&Home>,
        account: Option<&str>,
        cwd: Option<&str>,
    ) -> usize {
        let folder = self.floor_of(cwd);
        let Some(home) = home else {
            return folder;
        };
        let having = |test: &dyn Fn(&Harness) -> bool| -> Vec<usize> {
            self.floors
                .iter()
                .enumerate()
                .filter(|(_, floor)| {
                    floor
                        .harnesses
                        .iter()
                        .filter_map(|index| self.harnesses.get(*index))
                        .any(test)
                })
                .map(|(index, _)| index)
                .collect()
        };
        if let Some(account) = account {
            let under = |harness: &Harness| {
                harness
                    .address()
                    .is_some_and(|address| accounts::same(address, account))
            };
            let kind = |harness: &Harness| {
                Provider::from_agent(&harness.kind).is_some_and(|kind| kind == home.provider)
            };
            let floors = having(&under);
            if floors.contains(&folder) {
                return folder;
            }
            // One account can pay for Claude on one floor and Codex on another.
            if let [only] = having(&|harness| kind(harness) && under(harness))[..] {
                return only;
            }
            match floors[..] {
                [] => {}
                [only] => return only,
                _ => return folder,
            }
        }
        let floors = having(&|harness| {
            harness.home.as_ref() == Some(home)
                // A harness the file puts under another account isn't it.
                && (account.is_none() || harness.address().is_none())
        });
        match floors[..] {
            [only] => only,
            _ => folder,
        }
    }

    /// The floor of a session on disk, by who was signed in when it was last
    /// written.
    pub fn floor_of_transcript(
        &self,
        provider: Option<Provider>,
        path: &Path,
        cwd: Option<&str>,
        when: i64,
        signins: &Signins,
    ) -> usize {
        let home = provider.and_then(|provider| Home::of_transcript(provider, path));
        let account = home.as_ref().and_then(|home| signins.at(home, when));
        self.floor_for(home.as_ref(), account, cwd)
    }

    pub fn floor_of_session(&self, session: &Session, signins: &Signins) -> usize {
        self.floor_of_transcript(
            Some(session.provider),
            &session.path,
            session.cwd.as_deref(),
            session.modified,
            signins,
        )
    }

    /// Take over who is signed in where, for the labels.
    pub fn note_signins(&mut self, signins: &Signins) {
        for harness in &mut self.harnesses {
            harness.signed_in = harness
                .home
                .as_ref()
                .and_then(|home| signins.now(home))
                .map(str::to_owned);
        }
    }

    #[cfg(test)]
    pub fn harness(&self, id: &str) -> Option<&Harness> {
        self.harnesses.iter().find(|harness| harness.id == id)
    }

    pub fn persona(&self, id: &str) -> Option<&Persona> {
        self.personas.iter().find(|persona| persona.id == id)
    }

    pub fn team(&self, id: &str) -> Option<&Team> {
        self.teams.iter().find(|team| team.id == id)
    }

    /// The harnesses a floor can start.
    pub fn harnesses_on(&self, floor: usize) -> Vec<&Harness> {
        self.floors.get(floor).map_or_else(Vec::new, |floor| {
            floor
                .harnesses
                .iter()
                .filter_map(|index| self.harnesses.get(*index))
                .collect()
        })
    }

    /// The rule at the server-room door for a session: its persona's, else its
    /// floor's, else the building's.
    pub fn door_rule(&self, floor: usize, persona: Option<&str>) -> Access {
        persona
            .and_then(|id| self.persona(id))
            .and_then(|persona| persona.server_room)
            .or_else(|| self.floors.get(floor).and_then(|floor| floor.server_room))
            .unwrap_or(self.server_room.access)
    }

    /// The sound a floor plays when a session is done, and when one asks.
    pub fn done_sound(&self, floor: usize) -> Option<&Path> {
        self.floors
            .get(floor)
            .and_then(|floor| floor.done_sound.as_deref())
            .or(self.sounds.done.as_deref())
    }

    pub fn request_sound(&self, floor: usize) -> Option<&Path> {
        self.floors
            .get(floor)
            .and_then(|floor| floor.request_sound.as_deref())
            .or(self.sounds.request.as_deref())
    }

    /// The sound for a session on no floor of this building, like one reached
    /// over ssh: what a floor without its own would play.
    pub fn sound_off_floor(&self, done: bool) -> Option<&Path> {
        if done {
            self.sounds.done.as_deref()
        } else {
            self.sounds.request.as_deref()
        }
    }

    /// Whether any floor plays its own sounds.
    pub fn has_sounds(&self) -> bool {
        self.sounds.done.is_some()
            || self.sounds.request.is_some()
            || self
                .floors
                .iter()
                .any(|floor| floor.done_sound.is_some() || floor.request_sound.is_some())
    }
}

// ---------- the file ----------

#[derive(Deserialize)]
struct RawBuilding {
    #[serde(default)]
    checks: Vec<String>,
    budget_30d: Option<f64>,
    // Keep nested account, launch and door settings strict.
    #[serde(flatten)]
    extra: BTreeMap<String, toml::Value>,
    name: Option<String>,
    #[serde(default)]
    floors: Vec<RawFloor>,
    #[serde(default)]
    harnesses: Vec<RawHarness>,
    /// Absent: the built-in personas. An empty list: none.
    personas: Option<Vec<RawPersona>>,
    #[serde(default)]
    server_room: RawGate,
    #[serde(default)]
    sounds: RawSounds,
    #[serde(default)]
    prices: Vec<RawPrice>,
    #[serde(default)]
    brands: Vec<RawBrand>,
    avatar: Option<String>,
}

/// `"example.com"`, or `{ name = "example.com", color = "#ff5c8a" }`.
#[derive(Deserialize)]
#[serde(untagged)]
enum RawBrand {
    Name(String),
    Full { name: String, color: Option<String> },
}

/// The name tag when the building file gives none.
pub const DEFAULT_AVATAR: &str = "you";

/// The longest sign that still leaves the wall to its windows.
const BRAND_MAX: usize = 24;

fn brand_from(raw: RawBrand) -> Result<Brand> {
    let (name, color) = match raw {
        RawBrand::Name(name) => (name, None),
        RawBrand::Full { name, color } => (name, color),
    };
    let name = name.trim().to_owned();
    if name.is_empty() || name.chars().count() > BRAND_MAX {
        bail!("brand {name:?}: a sign is 1 to {BRAND_MAX} characters");
    }
    let color = match color {
        None => None,
        Some(text) => {
            let hex = text.trim().trim_start_matches('#');
            let value = u32::from_str_radix(hex, 16).ok().filter(|_| hex.len() == 6);
            let Some(value) = value else {
                bail!("brand {name:?}: color {text:?} is not #rrggbb");
            };
            Some(((value >> 16) as u8, (value >> 8) as u8, value as u8))
        }
    };
    Ok(Brand { name, color })
}

/// USD per million tokens for one model.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawPrice {
    model: String,
    input: f64,
    output: f64,
    /// Absent: a tenth of `input`.
    cache_read: Option<f64>,
    /// Absent: 1.25 × `input`, and twice `input` for the hour-long cache.
    cache_write: Option<f64>,
    cache_write_1h: Option<f64>,
    fast_input: Option<f64>,
    fast_output: Option<f64>,
    search_usd: Option<f64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawFloor {
    id: String,
    name: Option<String>,
    #[serde(default)]
    roots: Vec<String>,
    /// Absent: every harness in the building.
    harnesses: Option<Vec<String>>,
    done_sound: Option<String>,
    request_sound: Option<String>,
    server_room: Option<Access>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawHarness {
    id: String,
    name: Option<String>,
    kind: Option<String>,
    account: Option<String>,
    plan: Option<String>,
    monthly: Option<f64>,
    command: Option<Vec<String>>,
    #[serde(default)]
    env: BTreeMap<String, String>,
    /// `argument`, `typed`, or the flag the first task goes after.
    prompt: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawPersona {
    id: String,
    name: Option<String>,
    #[serde(default)]
    about: String,
    #[serde(default)]
    brief: String,
    #[serde(default)]
    args: BTreeMap<String, Vec<String>>,
    server_room: Option<Access>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawGate {
    access: Option<Access>,
    read_only: Option<Access>,
    grant_minutes: Option<u64>,
    wait_seconds: Option<u64>,
    tools: Option<Vec<String>>,
    sandbox: Option<Vec<String>>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawSounds {
    done: Option<String>,
    request: Option<String>,
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 32
        && id
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

fn check_id(what: &str, id: &str) -> Result<()> {
    if !valid_id(id) {
        bail!("{what} id {id:?}: use lowercase letters, digits and dashes, 32 at most");
    }
    Ok(())
}

/// A root as the floor matcher compares it: expanded, and with links
/// resolved when the folder exists.
fn root_path(text: &str, home: &Path) -> PathBuf {
    let path = paths::expand_in(text.trim_end_matches('/'), home);
    std::fs::canonicalize(&path).unwrap_or(path)
}

/// A harness that isn't spelled out takes its program and prompt style from its kind.
fn harness_from(raw: RawHarness, home: &Path) -> Result<Harness> {
    check_id("harness", &raw.id)?;
    let kind = raw.kind.unwrap_or_else(|| raw.id.clone());
    let known = defaults::KINDS.iter().find(|known| known.kind == kind);
    let command = match raw.command {
        Some(command) if !command.is_empty() => command,
        Some(_) => bail!("harness {:?}: `command` is empty", raw.id),
        None => match known {
            Some(known) => vec![known.program.to_owned()],
            None => bail!(
                "harness {:?}: kind {kind:?} has no known program, so set `command`",
                raw.id
            ),
        },
    };
    if raw
        .monthly
        .is_some_and(|monthly| !monthly.is_finite() || monthly < 0.0)
    {
        bail!("harness {:?}: `monthly` is not an amount", raw.id);
    }
    let prompt = match raw.prompt.as_deref() {
        Some("argument") => Prompt::Argument,
        Some("typed") => Prompt::Typed,
        Some(flag) if flag.starts_with('-') => Prompt::Flag(flag.to_owned()),
        Some(other) => bail!(
            "harness {:?}: `prompt` is {other:?}; use \"argument\", \"typed\" or a flag such as \"-i\"",
            raw.id
        ),
        None if known.is_some_and(|known| known.prompt_argument) => Prompt::Argument,
        None => Prompt::Typed,
    };
    for name in raw.env.keys() {
        let ok = !name.is_empty()
            && name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
            && !name.as_bytes()[0].is_ascii_digit();
        if !ok {
            bail!(
                "harness {:?}: {name:?} is not an environment variable name",
                raw.id
            );
        }
    }
    let env: Vec<(String, String)> = raw
        .env
        .into_iter()
        .map(|(name, value)| {
            let value = paths::expand_in(&value, home)
                .to_string_lossy()
                .into_owned();
            (name, value)
        })
        .collect();
    Ok(Harness {
        home: defaults::sign_in(&kind, &env, home),
        signed_in: None,
        name: raw
            .name
            .or_else(|| known.map(|known| known.name.to_owned()))
            .unwrap_or_else(|| raw.id.clone()),
        id: raw.id,
        kind,
        account: raw.account.filter(|account| !account.trim().is_empty()),
        plan: raw.plan.filter(|plan| !plan.trim().is_empty()),
        monthly: raw.monthly,
        command,
        env,
        prompt,
    })
}

/// Read a building from the text of a `building.toml`.
pub fn parse(text: &str, home: &Path) -> Result<Building> {
    let raw: RawBuilding = toml::from_str(text)?;
    let harnesses = if raw.harnesses.is_empty() {
        defaults::harnesses(home, &defaults::on_path)
    } else {
        raw.harnesses
            .into_iter()
            .map(|harness| harness_from(harness, home))
            .collect::<Result<Vec<_>>>()?
    };
    for (index, harness) in harnesses.iter().enumerate() {
        if harnesses[..index]
            .iter()
            .any(|other| other.id == harness.id)
        {
            bail!("two harnesses are called {:?}", harness.id);
        }
    }
    let personas = match raw.personas {
        None => defaults::personas(),
        Some(personas) => personas
            .into_iter()
            .map(|persona| {
                check_id("persona", &persona.id)?;
                Ok(Persona {
                    name: persona.name.unwrap_or_else(|| persona.id.clone()),
                    id: persona.id,
                    about: persona.about.trim().to_owned(),
                    brief: persona.brief.trim().to_owned(),
                    args: persona.args,
                    server_room: persona.server_room,
                })
            })
            .collect::<Result<Vec<_>>>()?,
    };
    for (index, persona) in personas.iter().enumerate() {
        if personas[..index].iter().any(|other| other.id == persona.id) {
            bail!("two personas are called {:?}", persona.id);
        }
    }
    let sound = |path: Option<String>| path.map(|path| paths::expand_in(&path, home));
    let mut floors = Vec::new();
    for floor in raw.floors {
        check_id("floor", &floor.id)?;
        if floors.iter().any(|other: &Floor| other.id == floor.id) {
            bail!("two floors are called {:?}", floor.id);
        }
        let on_floor = match floor.harnesses {
            None => (0..harnesses.len()).collect(),
            Some(ids) => ids
                .iter()
                .map(|id| {
                    harnesses
                        .iter()
                        .position(|harness| &harness.id == id)
                        .with_context(|| {
                            format!(
                                "floor {:?} lists harness {id:?}, which isn't defined. Defined: {}",
                                floor.id,
                                harnesses
                                    .iter()
                                    .map(|harness| harness.id.as_str())
                                    .collect::<Vec<_>>()
                                    .join(", ")
                            )
                        })
                })
                .collect::<Result<Vec<_>>>()?,
        };
        floors.push(Floor {
            name: floor.name.unwrap_or_else(|| floor.id.clone()),
            id: floor.id,
            roots: floor
                .roots
                .iter()
                .map(|root| root_path(root, home))
                .collect(),
            harnesses: on_floor,
            done_sound: sound(floor.done_sound),
            request_sound: sound(floor.request_sound),
            server_room: floor.server_room,
        });
    }
    if floors.is_empty() {
        floors.push(defaults::ground_floor(harnesses.len()));
    }
    let gate = Gate::default();
    let sandbox = match raw.server_room.sandbox {
        Some(args)
            if args.first().is_some_and(|p| Path::new(p).is_absolute())
                && !args.iter().any(|arg| arg.contains('\0')) =>
        {
            args
        }
        Some(_) => {
            bail!("server_room.sandbox needs an absolute executable path followed by its arguments")
        }
        None => Vec::new(),
    };
    let tools = raw.server_room.tools.unwrap_or(gate.tools);
    for tool in &tools {
        let plain = tool
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
            && tool
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'));
        if !plain {
            bail!("server_room.tools: {tool:?} is not a program name");
        }
    }
    let mut prices = Vec::new();
    for raw in raw.prices {
        let amounts = [
            Some(raw.input),
            Some(raw.output),
            raw.cache_read,
            raw.cache_write,
            raw.cache_write_1h,
            raw.fast_input,
            raw.fast_output,
            raw.search_usd,
        ];
        if raw.model.trim().is_empty() {
            bail!("a price has no model");
        }
        if amounts
            .iter()
            .flatten()
            .any(|amount| !amount.is_finite() || *amount < 0.0)
        {
            bail!(
                "price for {:?}: every amount is USD per million tokens, zero or more",
                raw.model
            );
        }
        if raw.fast_input.is_some() != raw.fast_output.is_some() {
            bail!("set fast_input and fast_output together");
        }
        prices.push((
            raw.model.trim().to_owned(),
            Price {
                fast: raw.fast_input.zip(raw.fast_output),
                search_usd: raw.search_usd,
                cache_write_5m: raw.cache_write,
                cache_write_1h: raw.cache_write_1h,
                ..spend::price(
                    raw.input,
                    raw.output,
                    raw.cache_read.unwrap_or(raw.input / 10.0),
                )
            },
        ));
    }
    let brands = raw
        .brands
        .into_iter()
        .map(brand_from)
        .collect::<Result<Vec<_>>>()?;
    let avatar = raw.avatar.map(|name| name.trim().to_owned());
    if avatar
        .as_ref()
        .is_some_and(|name| name.is_empty() || name.chars().count() > BRAND_MAX)
    {
        bail!("avatar: a name tag is 1 to {BRAND_MAX} characters");
    }
    let warning = (!raw.extra.is_empty()).then(|| {
        let keys = raw
            .extra
            .keys()
            .map(|key| key.escape_debug().to_string())
            .collect::<Vec<_>>();
        format!(
            "Ignored building keys {}. Check spelling or update Argus.",
            keys.join(", ")
        )
    });
    if raw.budget_30d.is_some_and(|v| !v.is_finite() || v <= 0.) {
        bail!("budget_30d must be a positive USD amount");
    }
    if raw
        .checks
        .iter()
        .any(|name| name.trim().is_empty() || name.contains(char::is_control))
    {
        bail!("checks must be nonempty commands");
    }
    Ok(Building {
        checks: raw.checks,
        budget_30d: raw.budget_30d,
        warning,
        name: raw.name.unwrap_or_else(|| "Office".into()),
        prices,
        brands,
        avatar: avatar.unwrap_or_else(|| DEFAULT_AVATAR.into()),
        floors,
        harnesses,
        personas,
        teams: defaults::teams(),
        server_room: Gate {
            access: raw.server_room.access.unwrap_or(gate.access),
            read_only: raw.server_room.read_only.unwrap_or(gate.read_only),
            grant_minutes: raw.server_room.grant_minutes.unwrap_or(gate.grant_minutes),
            wait_seconds: raw
                .server_room
                .wait_seconds
                .unwrap_or(gate.wait_seconds)
                .clamp(0, 3600),
            tools,
            sandbox,
        },
        sounds: Sounds {
            done: sound(raw.sounds.done),
            request: sound(raw.sounds.request),
        },
        source: None,
    })
}

// ---------- finding and following the file ----------

/// The pointer `argus load <file>` writes: the path of the building file.
pub fn pointer(config_dir: &Path) -> PathBuf {
    config_dir.join("building.path")
}

/// Which file holds the building: `ARGUS_BUILDING`, then what `argus load`
/// pointed at, then `building.toml` in the config directory.
pub fn locate(config_dir: &Path) -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("ARGUS_BUILDING").filter(|path| !path.is_empty()) {
        return Some(PathBuf::from(path));
    }
    if let Ok(text) = std::fs::read_to_string(pointer(config_dir))
        && let Some(line) = text.lines().map(str::trim).find(|line| !line.is_empty())
    {
        return Some(paths::expand(line));
    }
    let file = config_dir.join("building.toml");
    file.is_file().then_some(file)
}

fn home() -> PathBuf {
    dirs::home_dir().unwrap_or_else(std::env::temp_dir)
}

/// Read the building from `path`.
pub fn read(path: &Path) -> Result<Building> {
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("Could not read {}", path.display()))?;
    let mut building = parse(&text, &home()).with_context(|| format!("{}", path.display()))?;
    building.source = Some(path.to_owned());
    Ok(building)
}

/// The building in force, and what went wrong reading its file, if anything.
/// A file that doesn't parse leaves the built-in building standing, so a typo
/// never shuts the office.
pub fn load(config_dir: &Path) -> (Building, Option<String>) {
    match locate(config_dir) {
        None => (defaults::building(&home()), None),
        Some(path) => match read(&path) {
            Ok(building) => (building, None),
            Err(error) => (
                defaults::building(&home()),
                Some(format!("Building file ignored. {error:#}")),
            ),
        },
    }
}

/// Follows the building file: `poll` re-reads it when it, or the pointer to
/// it, changes.
pub struct Watch {
    config_dir: PathBuf,
    seen: Stamp,
}

type Stamp = (Option<PathBuf>, Option<SystemTime>, Option<SystemTime>);

fn modified(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path)
        .and_then(|meta| meta.modified())
        .ok()
}

impl Watch {
    pub fn new(config_dir: PathBuf) -> (Watch, Building, Option<String>) {
        let (building, trouble) = load(&config_dir);
        let seen = Self::stamp(&config_dir);
        (Watch { config_dir, seen }, building, trouble)
    }

    fn stamp(config_dir: &Path) -> Stamp {
        let file = locate(config_dir);
        let file_time = file.as_deref().and_then(modified);
        (file, file_time, modified(&pointer(config_dir)))
    }

    /// The new building when the file changed since the last look.
    pub fn poll(&mut self) -> Option<(Building, Option<String>)> {
        let now = Self::stamp(&self.config_dir);
        if now == self.seen {
            return None;
        }
        self.seen = now;
        Some(load(&self.config_dir))
    }
}

/// `argus load <file>`: check the file, then point the office at it.
pub fn point_at(config_dir: &Path, file: &Path) -> Result<Building> {
    let file = std::fs::canonicalize(file)
        .with_context(|| format!("Could not find {}", file.display()))?;
    let building = read(&file)?;
    std::fs::create_dir_all(config_dir)?;
    std::fs::write(pointer(config_dir), format!("{}\n", file.display()))
        .with_context(|| format!("Could not write {}", pointer(config_dir).display()))?;
    Ok(building)
}

/// `argus load --default`: forget the pointer. `building.toml` in the config
/// directory, if there is one, is in force again.
pub fn forget_pointer(config_dir: &Path) -> Result<()> {
    match std::fs::remove_file(pointer(config_dir)) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

/// The building as text, for `argus building` and after `argus load`.
pub fn describe(building: &Building) -> String {
    let mut out = String::new();
    if let Some(warning) = &building.warning {
        out.push_str(warning);
        out.push('\n');
    }
    let source = building
        .source
        .as_ref()
        .map_or_else(|| "built in".to_owned(), |path| path.display().to_string());
    out.push_str(&format!("{} ({source})\n", building.name));
    for (index, floor) in building.floors.iter().enumerate().rev() {
        let roots = if floor.roots.is_empty() {
            "everything else".to_owned()
        } else {
            floor
                .roots
                .iter()
                .map(|root| crate::sessions::tilde(&root.to_string_lossy()))
                .collect::<Vec<_>>()
                .join(", ")
        };
        out.push_str(&format!(
            "  {:>2}  {:<14} {roots}\n",
            Building::level(index),
            floor.name
        ));
        for harness in building.harnesses_on(index) {
            let monthly = harness
                .monthly
                .map(|monthly| format!(" · {} a month", spend::money(monthly)))
                .unwrap_or_default();
            out.push_str(&format!("        {}{monthly}\n", harness.label()));
        }
        if building.harnesses_on(index).is_empty() {
            out.push_str("        no harness: nothing can start here\n");
        }
    }
    let gate = &building.server_room;
    out.push_str(&format!(
        "   B  Server room    {}: {}; read-only commands: {}\n",
        gate.tools.join(", "),
        gate.access.word(),
        gate.read_only.word()
    ));
    if let Some(program) = gate.sandbox.first() {
        out.push_str(&format!("  Sandbox {program}\n"));
    } else {
        out.push_str("  PATH checks only. No sandbox configured.\n");
    }
    if let Some(limit) = building.budget_30d {
        out.push_str(&format!("  30-day budget {}\n", spend::money(limit)));
    }
    if !building.personas.is_empty() {
        let names: Vec<&str> = building
            .personas
            .iter()
            .map(|persona| persona.name.as_str())
            .collect();
        out.push_str(&format!("  Personas: {}\n", names.join(", ")));
    }
    if !building.prices.is_empty() {
        let models: Vec<&str> = building
            .prices
            .iter()
            .map(|(model, _)| model.as_str())
            .collect();
        out.push_str(&format!("  Prices from this file: {}\n", models.join(", ")));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_can_put_names_on_the_walls() {
        let building = building(
            r##"
brands = ["example.com", { name = "acme.io", color = "#ff5c8a" }]
"##,
        );
        assert_eq!(
            building.brands,
            [
                Brand {
                    name: "example.com".into(),
                    color: None
                },
                Brand {
                    name: "acme.io".into(),
                    color: Some((0xff, 0x5c, 0x8a))
                },
            ]
        );
        assert_eq!(building.avatar, "you");
        let named = parse("avatar = \"zed\"\n", Path::new(HOME)).expect("parses");
        assert_eq!(named.avatar, "zed");
        for bad in [
            "avatar = \" \"\n",
            "brands = [\"\"]\n",
            "brands = [\"a name far too long to hang on any wall\"]\n",
            "brands = [{ name = \"x\", color = \"pink\" }]\n",
        ] {
            assert!(parse(bad, Path::new(HOME)).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_file_can_say_what_plans_cost_and_price_a_model() {
        let building = building(
            r#"
[[harnesses]]
id = "claude"
plan = "Max 20x"
monthly = 200

[[prices]]
model = "gpt-9-nova"
input = 3
output = 12

[[prices]]
model = "claude-opus-5-5"
input = 1
output = 2
cache_read = 0.5
cache_write = 4
"#,
        );
        assert_eq!(building.harnesses[0].monthly, Some(200.0));
        let prices = spend::Prices::with(&building.prices);
        // A tenth of the input price for a cache read unless the file says.
        let nova = prices.of("gpt-9-nova").expect("priced");
        assert_eq!((nova.input, nova.output, nova.cache_read), (3.0, 12.0, 0.3));
        let opus = prices.of("claude-opus-5-5").expect("priced");
        assert_eq!((opus.input, opus.cache_read), (1.0, 0.5));
        assert_eq!(opus.cache_write_5m, Some(4.0));
        assert!(describe(&building).contains("Max 20x · $200.00 a month"));
        assert!(describe(&building).contains("Prices from this file: gpt-9-nova, claude-opus-5-5"));
        for bad in [
            "[[prices]]\nmodel = \"x\"\ninput = -1\noutput = 1\n",
            "[[prices]]\nmodel = \" \"\ninput = 1\noutput = 1\n",
            "[[harnesses]]\nid = \"claude\"\nmonthly = -5\n",
        ] {
            assert!(parse(bad, Path::new(HOME)).is_err(), "{bad}");
        }
    }

    const HOME: &str = "/home/me";

    fn building(text: &str) -> Building {
        parse(text, Path::new(HOME)).expect("parses")
    }

    const TWO_FLOORS: &str = r#"
name = "HQ"

[[floors]]
id = "personal"
name = "Personal"
roots = ["~/code"]
harnesses = ["claude", "codex"]

[[floors]]
id = "work"
name = "Work"
roots = ["~/work", "~/code/clients/acme"]
harnesses = ["claude-work", "cursor"]
done_sound = "~/sounds/work.mp3"
server_room = "deny"

[[harnesses]]
id = "claude"
account = "me@example.com"
plan = "Max"

[[harnesses]]
id = "claude-work"
kind = "claude"
account = "me@work.example"
env = { CLAUDE_CONFIG_DIR = "~/.claude-work" }

[[harnesses]]
id = "codex"

[[harnesses]]
id = "cursor"

[sounds]
done = "/sounds/done.mp3"
"#;

    #[test]
    fn floors_take_their_harnesses_and_accounts_from_the_file() {
        let building = building(TWO_FLOORS);
        assert_eq!(building.name, "HQ");
        assert_eq!(Building::level(0), "G");
        assert_eq!(Building::level(1), "1");
        let ground: Vec<String> = building
            .harnesses_on(0)
            .iter()
            .map(|harness| harness.label())
            .collect();
        assert_eq!(ground, ["Claude Code · me@example.com · Max", "Codex"]);
        let work = building.harnesses_on(1);
        assert_eq!(work[0].command, ["claude"]);
        assert_eq!(
            work[0].env,
            [(
                "CLAUDE_CONFIG_DIR".to_owned(),
                "/home/me/.claude-work".to_owned()
            )]
        );
        assert_eq!(work[1].command, ["cursor-agent"]);
        assert_eq!(work[1].prompt, Prompt::Argument);
    }

    #[test]
    fn a_folder_is_on_the_floor_with_the_deepest_root_above_it() {
        let building = building(TWO_FLOORS);
        assert_eq!(building.floor_of(Some("/home/me/code/herdr")), 0);
        assert_eq!(building.floor_of(Some("/home/me/work/shop/api")), 1);
        // A work client checked out under the personal root is still work.
        assert_eq!(building.floor_of(Some("/home/me/code/clients/acme/web")), 1);
        // A sibling that only shares a prefix of the name is not inside the root.
        assert_eq!(building.floor_of(Some("/home/me/work-notes")), 0);
        assert_eq!(building.floor_of(Some("/tmp/scratch")), 0);
        assert_eq!(building.floor_of(None), 0);
    }

    /// The sign-in folder `name` of the building's user.
    fn home(provider: Provider, name: &str) -> Home {
        Home {
            provider,
            dir: Path::new("/home/me").join(name),
        }
    }

    #[test]
    fn a_session_sits_on_the_floor_with_the_subscription_it_runs_on() {
        let building = building(TWO_FLOORS);
        let claude = home(Provider::Claude, ".claude");
        let work = home(Provider::Claude, ".claude-work");
        let codex = home(Provider::Codex, ".codex");
        let floor = |home: &Home, account, cwd| building.floor_for(Some(home), account, Some(cwd));
        let (mine, theirs) = (Some("me@example.com"), Some("ME@work.example"));
        let (code, shop) = ("/home/me/code/herdr", "/home/me/work/shop");
        // The folder doesn't matter once the account is known.
        assert_eq!(floor(&claude, mine, code), 0);
        assert_eq!(floor(&claude, mine, shop), 0);
        assert_eq!(floor(&work, theirs, code), 1);
        // Someone signed in to the work account in the personal folder: work
        // pays, so it is on work's floor.
        assert_eq!(floor(&claude, theirs, code), 1);
        // Codex under an account the file only gives to Claude.
        assert_eq!(floor(&codex, theirs, code), 1);
        // When the account can't be read, the harness that signs in there.
        assert_eq!(floor(&work, None, code), 1);
        assert_eq!(floor(&codex, None, shop), 0);
        assert_eq!(floor(&home(Provider::Cursor, ".cursor"), None, code), 1);
        // An account and a folder no floor has say nothing: the folder's.
        assert_eq!(floor(&claude, Some("new@example.com"), shop), 1);
        assert_eq!(floor(&home(Provider::Claude, ".claude-x"), None, shop), 1);
        assert_eq!(building.floor_for(None, None, Some(shop)), 1);
    }

    #[test]
    fn floors_that_share_a_subscription_are_told_apart_by_the_folder() {
        let building = building(
            r#"
[[floors]]
id = "one"
roots = ["~/one"]
[[floors]]
id = "two"
roots = ["~/two"]
[[harnesses]]
id = "claude"
account = "me@example.com"
"#,
        );
        let claude = home(Provider::Claude, ".claude");
        for account in [Some("me@example.com"), None] {
            for (floor, cwd) in ["/home/me/one/x", "/home/me/two/x"].into_iter().enumerate() {
                assert_eq!(building.floor_for(Some(&claude), account, Some(cwd)), floor);
            }
        }
    }

    #[test]
    fn an_account_on_several_floors_leaves_it_to_the_folder() {
        let building = building(
            r#"
[[floors]]
id = "one"
roots = ["~/one"]
harnesses = ["claude", "codex"]
server_room = "allow"
[[floors]]
id = "two"
roots = ["~/two"]
harnesses = ["claude"]
[[floors]]
id = "three"
roots = ["~/three"]
harnesses = ["codex"]
server_room = "deny"
[[floors]]
id = "work"
roots = ["~/work"]
harnesses = ["claude-work"]
[[harnesses]]
id = "claude"
account = "me@example.com"
[[harnesses]]
id = "codex"
account = "me@example.com"
[[harnesses]]
id = "claude-work"
kind = "claude"
account = "me@work.example"
env = { CLAUDE_CONFIG_DIR = "~/.claude-work" }
"#,
        );
        let claude = home(Provider::Claude, ".claude");
        let floor = |account, cwd| building.floor_for(Some(&claude), account, Some(cwd));
        for account in [Some("me@example.com"), None] {
            assert_eq!(floor(account, "/home/me/one/x"), 0);
            assert_eq!(floor(account, "/home/me/two/x"), 1);
            // Three has the account, for Codex. It is not sent to the first
            // floor, whose rule at the door is looser.
            assert_eq!(floor(account, "/home/me/three/x"), 2);
            assert_eq!(floor(account, "/home/me/work/x"), 3);
        }
    }

    #[test]
    fn the_stricter_rule_is_the_one_that_lets_less_through() {
        use Access::{Allow, Ask, Deny};
        for (a, b, strict) in [
            (Allow, Deny, Deny),
            (Deny, Allow, Deny),
            (Ask, Allow, Ask),
            (Allow, Ask, Ask),
            (Allow, Allow, Allow),
        ] {
            assert_eq!(a.stricter(b), strict);
        }
    }

    #[test]
    fn a_past_session_stays_with_the_account_that_paid_for_it() {
        let mut building = building(TWO_FLOORS);
        let claude = home(Provider::Claude, ".claude");
        let mut signins = Signins::default();
        signins.note(&claude, Some("me@example.com".into()), 1000);
        signins.note(&claude, Some("me@work.example".into()), 2000);
        let floor = |when| {
            building.floor_of_transcript(
                Some(Provider::Claude),
                Path::new("/home/me/.claude/projects/-code/a.jsonl"),
                Some("/home/me/code/herdr"),
                when,
                &signins,
            )
        };
        assert_eq!(floor(1500), 0);
        assert_eq!(floor(2500), 1);
        // Before anyone looked, the file's word for that folder stands.
        assert_eq!(floor(10), 0);

        building.note_signins(&signins);
        assert_eq!(
            building.harness("claude").expect("harness").label(),
            "Claude Code · signed in as me@work.example, not me@example.com · Max"
        );
        signins.note(&claude, Some("me@example.com".into()), 3000);
        building.note_signins(&signins);
        assert_eq!(
            building.harness("claude").expect("harness").label(),
            "Claude Code · me@example.com · Max"
        );
    }

    #[test]
    fn a_floor_without_roots_takes_what_no_floor_claims() {
        let building = building(
            r#"
[[floors]]
id = "work"
roots = ["~/work"]

[[floors]]
id = "attic"

[[harnesses]]
id = "codex"
"#,
        );
        assert_eq!(building.default_floor(), 1);
        assert_eq!(building.floor_of(Some("/tmp/scratch")), 1);
        assert_eq!(building.floor_of(Some("/home/me/work/x")), 0);
        // A floor that names no harnesses can start any of the building's.
        assert_eq!(building.harnesses_on(0).len(), 1);
    }

    #[test]
    fn the_door_rule_is_the_personas_then_the_floors_then_the_buildings() {
        let mut building = building(TWO_FLOORS);
        assert_eq!(building.door_rule(0, None), Access::Ask);
        assert_eq!(building.door_rule(1, None), Access::Deny);
        building.personas[0].server_room = Some(Access::Allow);
        let persona = building.personas[0].id.clone();
        assert_eq!(building.door_rule(1, Some(&persona)), Access::Allow);
        assert_eq!(building.door_rule(1, Some("nobody")), Access::Deny);
    }

    #[test]
    fn floors_play_their_own_sound_or_the_buildings() {
        let building = building(TWO_FLOORS);
        assert_eq!(building.done_sound(0), Some(Path::new("/sounds/done.mp3")));
        assert_eq!(
            building.done_sound(1),
            Some(Path::new("/home/me/sounds/work.mp3"))
        );
        assert_eq!(building.request_sound(1), None);
        assert!(building.has_sounds());
        // A session on no floor plays what a floor without its own would.
        assert_eq!(
            building.sound_off_floor(true),
            Some(Path::new("/sounds/done.mp3"))
        );
        assert_eq!(building.sound_off_floor(false), None);
    }

    #[test]
    fn the_example_file_in_the_repository_reads() {
        let building = building(include_str!("../../building.example.toml"));
        let floors: Vec<&str> = building
            .floors
            .iter()
            .map(|floor| floor.name.as_str())
            .collect();
        assert_eq!(floors, ["Personal", "Work"]);
        assert_eq!(building.harnesses.len(), 4);
        assert_eq!(
            building.harnesses_on(1)[0].account.as_deref(),
            Some("you@work.example")
        );
        assert_eq!(building.server_room, Gate::default());
        for value in ["[]", "['runner']", "['']"] {
            assert!(
                parse(
                    &format!("[server_room]\nsandbox = {value}"),
                    Path::new("/demo")
                )
                .is_err()
            );
        }
        assert!(parse("[server_room]\ntools = ['..']", Path::new("/demo")).is_err());
        assert_eq!(building.personas.len(), 5, "the built-in personas");
        assert!(!building.has_sounds());
    }

    #[test]
    fn mistakes_in_the_file_say_what_to_fix() {
        let error = |text: &str| format!("{:#}", parse(text, Path::new(HOME)).unwrap_err());
        assert!(
            error("[[floors]]\nid = \"a\"\nharnesses = [\"nope\"]\n[[harnesses]]\nid = \"codex\"")
                .contains("lists harness \"nope\", which isn't defined. Defined: codex")
        );
        assert!(error("[[floors]]\nid = \"Bad Id\"").contains("lowercase letters"));
        assert!(error("[[floors]]\nid = \"a\"\n[[floors]]\nid = \"a\"").contains("two floors"));
        assert!(
            error("[[harnesses]]\nid = \"mine\"")
                .contains("has no known program, so set `command`")
        );
        assert!(error("[[floors]]\nid = \"a\"\nroot = [\"~/x\"]").contains("unknown field"));
        assert!(error("[server_room]\naccess = \"maybe\"").contains("unknown variant"));
    }

    #[test]
    fn a_file_without_personas_gets_the_built_in_ones_and_an_empty_list_gets_none() {
        assert!(
            !building("[[harnesses]]\nid = \"codex\"")
                .personas
                .is_empty()
        );
        assert!(
            building("personas = []\n[[harnesses]]\nid = \"codex\"")
                .personas
                .is_empty()
        );
    }

    #[test]
    fn newer_top_level_settings_warn_without_changing_known_rules() {
        let config = building(
            r#"
avatar = "visitor"
future = "private value"
[art]
style = "large"
[server_room]
access = "deny"
[[harnesses]]
id = "codex"
account = "you@example.com"
"#,
        );
        assert_eq!(config.avatar, "visitor");
        assert_eq!(config.server_room.access, Access::Deny);
        assert!(describe(&config).contains("Ignored building keys art, future"));
        assert!(!describe(&config).contains("private value"));
        assert!(parse("avatar = 42", Path::new("/demo")).is_err());
        assert!(parse("[server_room]\nacess = 'deny'", Path::new("/demo")).is_err());
    }

    #[test]
    fn load_points_the_office_at_a_file_and_the_watch_sees_it_change() {
        let dir = std::env::temp_dir().join(format!("argus-building-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        let (mut watch, first, trouble) = Watch::new(dir.clone());
        assert_eq!(first.source, None);
        assert_eq!(trouble, None);
        assert!(watch.poll().is_none());

        let file = dir.join("mine.toml");
        std::fs::write(
            &file,
            "future = true\nname = \"Mine\"\n[[harnesses]]\nid = \"codex\"\n",
        )
        .expect("write");
        let loaded = point_at(&dir, &file).expect("loads");
        assert_eq!(loaded.name, "Mine");
        let (building, trouble) = watch.poll().expect("the pointer is new");
        assert_eq!(building.name, "Mine");
        assert!(building.warning.is_some());
        assert_eq!(trouble, None);
        assert!(watch.poll().is_none());

        // A broken file keeps the office open on the built-in building.
        std::fs::write(&file, "name = ").expect("write");
        std::fs::File::options()
            .write(true)
            .open(&file)
            .and_then(|file| {
                file.set_modified(SystemTime::now() + std::time::Duration::from_secs(5))
            })
            .expect("touch");
        let (building, trouble) = watch.poll().expect("the file changed");
        assert_eq!(building.source, None);
        assert!(trouble.is_some_and(|trouble| trouble.contains("Building file ignored")));

        forget_pointer(&dir).expect("forgets");
        assert!(locate(&dir).is_none());
        let _ = std::fs::remove_dir_all(dir);
    }
}
