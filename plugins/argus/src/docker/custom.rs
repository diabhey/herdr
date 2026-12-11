//! Your own commands, listed in the Actions menu next to the built-in ones.
//!
//! They live in `commands.toml` in the plugin config directory:
//!
//! ```toml
//! [[commands]]
//! name = "psql"
//! on = "containers"
//! command = "docker exec -it {id} psql -U postgres"
//! attach = true
//! key = "o"
//! ```

use super::resources::{Item, Kind};
use anyhow::{Context, Result, bail};
use serde::Deserialize;
use std::path::PathBuf;

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Custom {
    pub name: String,
    /// containers, services, projects, images, volumes or networks.
    pub on: String,
    pub command: String,
    /// Hand the terminal to the command, for anything interactive.
    #[serde(default)]
    pub attach: bool,
    /// Ask before running.
    #[serde(default)]
    pub confirm: bool,
    /// Key that runs it from the Actions menu.
    pub key: Option<char>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    #[serde(default)]
    commands: Vec<Custom>,
}

const TARGETS: [&str; 6] = [
    "containers",
    "services",
    "projects",
    "images",
    "volumes",
    "networks",
];

pub fn path() -> Option<PathBuf> {
    std::env::var_os("HERDR_PLUGIN_CONFIG_DIR")
        .map(PathBuf::from)
        .or_else(|| dirs::home_dir().map(|home| home.join(".config/herdr/plugins/config/argus")))
        .map(|dir| dir.join("commands.toml"))
}

/// The configured commands. No file means none, not an error.
pub fn load() -> Result<Vec<Custom>> {
    let Some(path) = path() else {
        return Ok(Vec::new());
    };
    match std::fs::read_to_string(&path) {
        Ok(text) => parse(&text).with_context(|| format!("{}", path.display())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(error).with_context(|| format!("Could not read {}", path.display())),
    }
}

fn parse(text: &str) -> Result<Vec<Custom>> {
    let file: File = toml::from_str(text)?;
    for command in &file.commands {
        if !TARGETS.contains(&command.on.as_str()) {
            bail!(
                "command {:?}: `on` must be one of {}",
                command.name,
                TARGETS.join(", ")
            );
        }
    }
    Ok(file.commands)
}

impl Custom {
    pub fn applies_to(&self, kind: Kind) -> bool {
        let target = match kind {
            Kind::Container => "containers",
            Kind::Service => "services",
            Kind::Project => "projects",
            Kind::Image => "images",
            Kind::Volume => "volumes",
            Kind::Network => "networks",
        };
        self.on == target
    }

    /// The command with placeholders filled in and shell-quoted.
    pub fn script(&self, item: &Item, context: &str) -> String {
        let image = match item.kind {
            Kind::Container => item.summary.as_str(),
            Kind::Image => item.name.as_str(),
            _ => "",
        };
        let container = item
            .containers
            .first()
            .map(|(id, _)| id.as_str())
            .unwrap_or_default();
        let mut script = String::new();
        let mut rest = self.command.as_str();
        while let Some(open) = rest.find('{') {
            script.push_str(&rest[..open]);
            let after = &rest[open + 1..];
            // A placeholder is `{word}`. Anything else, such as a shell group
            // `{ cmd; }`, passes through untouched.
            let close = after
                .find(|c: char| !c.is_ascii_lowercase())
                .filter(|&end| after[end..].starts_with('}'));
            let Some(close) = close else {
                script.push('{');
                rest = after;
                continue;
            };
            let value = match &after[..close] {
                "id" => Some(item.id.as_str()),
                "name" => Some(item.name.as_str()),
                "project" => Some(item.project.as_str()),
                "service" => Some(item.service.as_str()),
                "container" => Some(container),
                "image" => Some(image),
                "context" => Some(context),
                _ => None,
            };
            match value {
                Some(value) => script.push_str(&quote(value)),
                None => script.push_str(&rest[open..open + close + 2]),
            }
            rest = &after[close + 1..];
        }
        script.push_str(rest);
        script
    }
}

fn quote(value: &str) -> String {
    if !value.is_empty()
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/' | ':' | '@'))
    {
        value.to_owned()
    } else {
        format!("'{}'", value.replace('\'', r"'\''"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item() -> Item {
        Item {
            kind: Kind::Service,
            id: "shop/web".into(),
            name: "web".into(),
            summary: String::new(),
            state: "running".into(),
            project: "shop".into(),
            service: "web".into(),
            containers: vec![("c0ffee".into(), "shop-web-1".into())],
            fields: Vec::new(),
            config_files: String::new(),
        }
    }

    #[test]
    fn commands_parse_and_reject_unknown_targets() {
        let commands = parse(
            r#"
            [[commands]]
            name = "psql"
            on = "services"
            command = "docker exec -it {container} psql"
            attach = true
            key = "P"
            "#,
        )
        .expect("parses");
        assert_eq!(commands.len(), 1);
        assert!(commands[0].attach && commands[0].applies_to(Kind::Service));
        assert_eq!(commands[0].key, Some('P'));
        assert!(parse("[[commands]]\nname = \"x\"\non = \"pods\"\ncommand = \"true\"").is_err());
        assert!(parse("").expect("empty is fine").is_empty());
    }

    #[test]
    fn placeholders_are_filled_and_quoted() {
        let command = Custom {
            name: "x".into(),
            on: "services".into(),
            command: "echo {project} {service} {container} {context} {unknown} {".into(),
            attach: false,
            confirm: false,
            key: None,
        };
        assert_eq!(
            command.script(&item(), "my ctx"),
            "echo shop web c0ffee 'my ctx' {unknown} {"
        );
        let group = Custom {
            command: "{ printf '%s\\n' {name}; }".into(),
            ..command
        };
        assert_eq!(group.script(&item(), ""), "{ printf '%s\\n' web; }");
        assert_eq!(quote("it's"), r"'it'\''s'");
        assert_eq!(quote(""), "''");
    }
}
