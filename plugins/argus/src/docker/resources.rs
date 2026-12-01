use super::engine::{json_lines, Engine};
use anyhow::{Context, Result};
use serde_json::Value;

pub(super) const MAP_LABEL: &str = "argus.netmap.probe";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Resource {
    #[default]
    Containers,
    Compose,
    Images,
    Volumes,
    Networks,
}

impl Resource {
    pub const ALL: [Self; 5] = [
        Self::Containers,
        Self::Compose,
        Self::Images,
        Self::Volumes,
        Self::Networks,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Containers => "Containers",
            Self::Compose => "Compose",
            Self::Images => "Images",
            Self::Volumes => "Volumes",
            Self::Networks => "Networks",
        }
    }

    pub fn change(self, delta: isize) -> Self {
        let index = Self::ALL
            .iter()
            .position(|&resource| resource == self)
            .unwrap_or_default();
        Self::ALL[(index as isize + delta).rem_euclid(Self::ALL.len() as isize) as usize]
    }
}

#[derive(Clone, Debug)]
pub(super) struct Item {
    pub id: String,
    pub name: String,
    pub summary: String,
    pub state: String,
    pub project: String,
    pub fields: Vec<(&'static str, String)>,
    config_files: String,
}

impl Item {
    fn new(resource: Resource, json: Value) -> Option<Self> {
        let s = |field: &str| json[field].as_str().unwrap_or_default().to_owned();
        let labels = s("Labels");
        let label = |name| {
            labels
                .split(',')
                .filter_map(|pair| pair.split_once('='))
                .find_map(|(key, value)| (key == name).then_some(value))
                .unwrap_or_default()
                .to_owned()
        };
        let project = label("com.docker.compose.project");
        let (id, name, summary, state, fields) = match resource {
            Resource::Containers => {
                if label(MAP_LABEL) == "true" || label("lazydocker.netmap.probe") == "true" {
                    return None;
                }
                (
                    s("ID"),
                    s("Names"),
                    s("Image"),
                    s("State"),
                    vec![
                        ("Status", s("Status")),
                        ("Image", s("Image")),
                        ("Ports", s("Ports")),
                        ("Networks", s("Networks")),
                        ("Project", project.clone()),
                        ("Service", label("com.docker.compose.service")),
                        ("ID", s("ID")),
                    ],
                )
            }
            Resource::Compose => (
                s("Name"),
                s("Name"),
                s("Status"),
                s("Status"),
                vec![("Status", s("Status")), ("Compose files", s("ConfigFiles"))],
            ),
            Resource::Images => {
                let id = s("ID");
                let repo = s("Repository");
                let tag = s("Tag");
                let name = if repo.is_empty() || repo == "<none>" || tag == "<none>" {
                    id.clone()
                } else {
                    format!("{repo}:{tag}")
                };
                (
                    id.clone(),
                    name,
                    s("Size"),
                    String::new(),
                    vec![
                        ("ID", id),
                        ("Size", s("Size")),
                        ("Created", s("CreatedSince")),
                    ],
                )
            }
            Resource::Volumes => (
                s("Name"),
                s("Name"),
                s("Driver"),
                String::new(),
                vec![
                    ("Driver", s("Driver")),
                    ("Scope", s("Scope")),
                    ("Mountpoint", s("Mountpoint")),
                ],
            ),
            Resource::Networks => (
                s("ID"),
                s("Name"),
                s("Driver"),
                String::new(),
                vec![
                    ("Driver", s("Driver")),
                    ("Scope", s("Scope")),
                    ("ID", s("ID")),
                ],
            ),
        };
        (!id.is_empty()).then_some(Self {
            id,
            name,
            summary,
            state,
            project,
            fields,
            config_files: s("ConfigFiles"),
        })
    }

    pub fn image_ref(&self) -> &str {
        &self.name
    }

    pub fn compose_args(&self) -> Vec<String> {
        let mut args = vec!["compose".into(), "--project-name".into(), self.name.clone()];
        for file in self.config_files.split(',').filter(|file| !file.is_empty()) {
            args.extend(["--file".into(), file.to_owned()]);
        }
        args
    }

    pub fn has_compose_files(&self) -> bool {
        !self.config_files.is_empty()
    }
}

pub(super) fn list(engine: &Engine, resource: Resource) -> Result<Vec<Item>> {
    let args: &[&str] = match resource {
        Resource::Containers => &["container", "ls", "--all", "--no-trunc", "--format", "json"],
        Resource::Compose => &["compose", "ls", "--all", "--format", "json"],
        Resource::Images => &["image", "ls", "--no-trunc", "--format", "json"],
        Resource::Volumes => &["volume", "ls", "--format", "json"],
        Resource::Networks => &["network", "ls", "--no-trunc", "--format", "json"],
    };
    let output = engine.read(args)?;
    let records = if resource == Resource::Compose {
        serde_json::from_str(&output).context("Could not parse Compose projects")?
    } else {
        json_lines(&output)?
    };
    let mut items: Vec<_> = records
        .into_iter()
        .filter_map(|record| Item::new(resource, record))
        .collect();
    items.sort_by(|a, b| (&a.project, &a.name, &a.id).cmp(&(&b.project, &b.name, &b.id)));
    Ok(items)
}
