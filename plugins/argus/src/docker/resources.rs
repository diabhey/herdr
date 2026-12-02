use super::engine::{json_lines, Engine};
use anyhow::{Context, Result};
use serde_json::Value;
use std::collections::BTreeMap;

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

/// What a row in the inventory stands for. Compose rows are either a whole
/// project or one service of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Container,
    Project,
    Service,
    Image,
    Volume,
    Network,
}

#[derive(Clone, Debug)]
pub(super) struct Item {
    pub kind: Kind,
    pub id: String,
    pub name: String,
    pub summary: String,
    pub state: String,
    pub project: String,
    /// Compose service name, for containers and service rows.
    pub service: String,
    /// Containers behind this row as (id, name): itself for a container,
    /// its replicas for a service, every container for a project.
    pub containers: Vec<(String, String)>,
    pub fields: Vec<(&'static str, String)>,
    pub(super) config_files: String,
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
        let service = label("com.docker.compose.service");
        let kind = match resource {
            Resource::Containers => Kind::Container,
            Resource::Compose => Kind::Project,
            Resource::Images => Kind::Image,
            Resource::Volumes => Kind::Volume,
            Resource::Networks => Kind::Network,
        };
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
                        ("Service", service.clone()),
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
        if id.is_empty() {
            return None;
        }
        let containers = if kind == Kind::Container {
            vec![(id.clone(), name.clone())]
        } else {
            Vec::new()
        };
        Some(Self {
            kind,
            project: if kind == Kind::Project {
                name.clone()
            } else {
                project
            },
            service: if kind == Kind::Container {
                service
            } else {
                String::new()
            },
            id,
            name,
            summary,
            state,
            containers,
            fields,
            config_files: s("ConfigFiles"),
        })
    }

    pub fn is_running(&self) -> bool {
        self.state == "running"
    }

    pub fn image_ref(&self) -> &str {
        &self.name
    }

    /// `docker compose` with this row's project and files. Service rows still
    /// need the service name appended after the subcommand.
    pub fn compose_args(&self) -> Vec<String> {
        let mut args = vec![
            "compose".into(),
            "--project-name".into(),
            self.project.clone(),
        ];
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
    if resource == Resource::Compose {
        let projects: Vec<Value> =
            serde_json::from_str(&output).context("Could not parse Compose projects")?;
        let containers = engine.read(&[
            "container",
            "ls",
            "--all",
            "--no-trunc",
            "--filter",
            "label=com.docker.compose.project",
            "--format",
            "json",
        ])?;
        let containers = json_lines(&containers)?
            .into_iter()
            .filter_map(|record| Item::new(Resource::Containers, record))
            .collect();
        return Ok(compose_tree(projects, containers));
    }
    let mut items: Vec<_> = json_lines(&output)?
        .into_iter()
        .filter_map(|record| Item::new(resource, record))
        .collect();
    items.sort_by(|a, b| (&a.project, &a.name, &a.id).cmp(&(&b.project, &b.name, &b.id)));
    Ok(items)
}

/// Each project followed by its services, both sorted by name. A service row
/// stands for every container (replica) of that service.
fn compose_tree(projects: Vec<Value>, containers: Vec<Item>) -> Vec<Item> {
    let mut projects: Vec<Item> = projects
        .into_iter()
        .filter_map(|record| Item::new(Resource::Compose, record))
        .collect();
    let mut services: BTreeMap<(String, String), Vec<Item>> = BTreeMap::new();
    for container in containers {
        if container.project.is_empty() || container.service.is_empty() {
            continue;
        }
        if !projects
            .iter()
            .any(|project| project.name == container.project)
        {
            // Compose lists projects it can still see; keep orphans reachable.
            projects.push(Item {
                kind: Kind::Project,
                id: container.project.clone(),
                name: container.project.clone(),
                summary: String::new(),
                state: String::new(),
                project: container.project.clone(),
                service: String::new(),
                containers: Vec::new(),
                fields: Vec::new(),
                config_files: String::new(),
            });
        }
        services
            .entry((container.project.clone(), container.service.clone()))
            .or_default()
            .push(container);
    }
    projects.sort_by(|a, b| a.name.cmp(&b.name));
    let mut items = Vec::new();
    for mut project in projects {
        let rows: Vec<Item> = services
            .iter()
            .filter(|((name, _), _)| *name == project.name)
            .map(|((_, service), replicas)| service_row(&project, service, replicas))
            .collect();
        project.containers = rows
            .iter()
            .flat_map(|row| row.containers.iter().cloned())
            .collect();
        items.push(project);
        items.extend(rows);
    }
    items
}

fn service_row(project: &Item, service: &str, replicas: &[Item]) -> Item {
    let running = replicas.iter().filter(|item| item.is_running()).count();
    let first = &replicas[0].state;
    let state = if replicas.iter().all(|item| &item.state == first) {
        first.clone()
    } else if running > 0 {
        "running".into()
    } else {
        first.clone()
    };
    let field = |name: &str| {
        let mut values: Vec<&str> = replicas
            .iter()
            .filter_map(|item| {
                item.fields
                    .iter()
                    .find(|(key, _)| *key == name)
                    .map(|(_, value)| value.as_str())
            })
            .filter(|value| !value.is_empty())
            .collect();
        values.dedup();
        values.join(", ")
    };
    let summary = if replicas.len() > 1 {
        format!("{running}/{} running", replicas.len())
    } else {
        field("Status")
    };
    Item {
        kind: Kind::Service,
        id: format!("{}/{service}", project.name),
        name: service.to_owned(),
        summary: summary.clone(),
        state,
        project: project.name.clone(),
        service: service.to_owned(),
        containers: replicas
            .iter()
            .map(|item| (item.id.clone(), item.name.clone()))
            .collect(),
        fields: vec![
            ("Status", summary),
            ("Containers", field_names(replicas)),
            ("Image", field("Image")),
            ("Ports", field("Ports")),
            ("Networks", field("Networks")),
            ("Project", project.name.clone()),
        ],
        config_files: project.config_files.clone(),
    }
}

fn field_names(replicas: &[Item]) -> String {
    replicas
        .iter()
        .map(|item| item.name.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
pub(super) mod tests_support {
    use super::*;
    use serde_json::json;

    pub fn container(name: &str, project: &str, service: &str, state: &str) -> Item {
        Item::new(
            Resource::Containers,
            json!({
                "ID": format!("id-{name}"),
                "Names": name,
                "Image": "app:dev",
                "State": state,
                "Status": state,
                "Labels": format!("com.docker.compose.project={project},com.docker.compose.service={service}"),
            }),
        )
        .expect("container parses")
    }
}

#[cfg(test)]
mod tests {
    use super::tests_support::container;
    use super::*;
    use serde_json::json;

    #[test]
    fn compose_rows_list_each_project_then_its_services() {
        let projects = vec![
            json!({"Name": "shop", "Status": "running(2)", "ConfigFiles": "/src/shop/compose.yaml"}),
            json!({"Name": "blog", "Status": "exited(1)", "ConfigFiles": "/src/blog/compose.yaml"}),
        ];
        let containers = vec![
            container("shop-web-1", "shop", "web", "running"),
            container("shop-web-2", "shop", "web", "exited"),
            container("shop-db-1", "shop", "db", "running"),
            container("blog-app-1", "blog", "app", "exited"),
        ];
        let rows = compose_tree(projects, containers);
        let names: Vec<_> = rows
            .iter()
            .map(|row| (row.kind, row.name.as_str()))
            .collect();
        assert_eq!(
            names,
            [
                (Kind::Project, "blog"),
                (Kind::Service, "app"),
                (Kind::Project, "shop"),
                (Kind::Service, "db"),
                (Kind::Service, "web"),
            ]
        );
        let web = &rows[4];
        assert_eq!(web.state, "running");
        assert_eq!(web.summary, "1/2 running");
        assert_eq!(web.containers.len(), 2);
        assert_eq!(rows[2].containers.len(), 3);
        assert_eq!(
            web.compose_args(),
            [
                "compose",
                "--project-name",
                "shop",
                "--file",
                "/src/shop/compose.yaml"
            ]
        );
    }

    #[test]
    fn containers_of_unlisted_projects_still_get_a_project_row() {
        let rows = compose_tree(Vec::new(), vec![container("x-api-1", "x", "api", "exited")]);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].kind, Kind::Project);
        assert!(!rows[0].has_compose_files());
    }
}
