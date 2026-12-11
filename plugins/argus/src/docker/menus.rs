//! The prune menu and bulk actions. Every choice asks for confirmation.

use super::Operation;
use super::engine::{Engine, json_lines};
use super::resources::{Item, Kind, Resource};
use anyhow::Result;
use serde_json::Value;
use std::collections::HashMap;

pub struct Choice {
    pub key: char,
    pub label: String,
    /// `docker system df` type whose reclaimable space this frees.
    pub usage: Option<&'static str>,
    pub operation: Operation,
}

fn choice(key: char, label: impl Into<String>, args: &[&str]) -> Choice {
    let label = label.into();
    Choice {
        key,
        operation: Operation::new(label.clone(), args.iter().map(|&a| a.into()).collect()),
        label,
        usage: None,
    }
}

pub fn prune() -> Vec<Choice> {
    let with = |mut choice: Choice, usage| {
        choice.usage = Some(usage);
        choice
    };
    vec![
        with(
            choice(
                'c',
                "Stopped containers",
                &["container", "prune", "--force"],
            ),
            "Containers",
        ),
        with(
            choice('i', "Dangling images", &["image", "prune", "--force"]),
            "Images",
        ),
        with(
            choice(
                'I',
                "All images no container uses",
                &["image", "prune", "--all", "--force"],
            ),
            "Images",
        ),
        with(
            choice('v', "Anonymous volumes", &["volume", "prune", "--force"]),
            "Local Volumes",
        ),
        with(
            choice(
                'V',
                "All unused volumes, named ones too",
                &["volume", "prune", "--all", "--force"],
            ),
            "Local Volumes",
        ),
        choice('n', "Unused networks", &["network", "prune", "--force"]),
        with(
            choice('b', "Build cache", &["builder", "prune", "--force"]),
            "Build Cache",
        ),
        choice(
            's',
            "Everything above except volumes",
            &["system", "prune", "--force"],
        ),
    ]
}

/// Reclaimable space per `docker system df` type, such as "1.2GB (40%)".
pub fn disk_usage(engine: &Engine) -> Result<HashMap<String, String>> {
    let output = engine.read(&["system", "df", "--format", "json"])?;
    Ok(json_lines::<Value>(&output)?
        .into_iter()
        .filter_map(|row| {
            Some((
                row["Type"].as_str()?.to_owned(),
                row["Reclaimable"].as_str()?.to_owned(),
            ))
        })
        .collect())
}

/// Actions over every listed row, so a filter narrows what they touch.
pub fn bulk(resource: Resource, items: &[&Item], filtered: bool) -> Vec<Choice> {
    let scope = if filtered { " matching the filter" } else { "" };
    let ids = |pick: &dyn Fn(&Item) -> bool| -> Vec<String> {
        items
            .iter()
            .filter(|item| pick(item))
            .map(|item| item.id.clone())
            .collect()
    };
    let mut choices = Vec::new();
    let mut add = |key, verb: &str, noun: &str, args: &[&str], targets: Vec<String>| {
        if targets.is_empty() {
            return;
        }
        let label = format!(
            "{verb} {} {noun}{}{scope}",
            targets.len(),
            if targets.len() == 1 { "" } else { "s" }
        );
        let mut command: Vec<String> = args.iter().map(|&arg| arg.into()).collect();
        command.extend(targets);
        choices.push(Choice {
            key,
            operation: Operation::new(label.clone(), command),
            label,
            usage: None,
        });
    };
    match resource {
        Resource::Containers => {
            let running = ids(&|item| item.state == "running");
            let paused = ids(&|item| item.state == "paused");
            let stopped = ids(&|item| matches!(item.state.as_str(), "exited" | "created" | "dead"));
            add(
                'x',
                "Stop",
                "running container",
                &["container", "stop"],
                running.clone(),
            );
            add(
                'r',
                "Restart",
                "running container",
                &["container", "restart"],
                running.clone(),
            );
            add(
                'p',
                "Pause",
                "running container",
                &["container", "pause"],
                running.clone(),
            );
            add(
                'U',
                "Unpause",
                "paused container",
                &["container", "unpause"],
                paused,
            );
            add(
                'k',
                "Kill",
                "running container",
                &["container", "kill"],
                running,
            );
            add(
                's',
                "Start",
                "stopped container",
                &["container", "start"],
                stopped.clone(),
            );
            add(
                'd',
                "Remove",
                "stopped container",
                &["container", "rm"],
                stopped,
            );
        }
        Resource::Compose => {
            let projects: Vec<&Item> = items
                .iter()
                .copied()
                .filter(|item| item.kind == Kind::Project && item.has_compose_files())
                .collect();
            // Services count on their own only when their project isn't
            // listed, as when a filter matches just the service.
            let services: Vec<&Item> = items
                .iter()
                .copied()
                .filter(|item| {
                    item.kind == Kind::Service
                        && item.has_compose_files()
                        && !projects.iter().any(|project| project.name == item.project)
                })
                .collect();
            let count =
                |n: usize, noun: &str| format!("{n} {noun}{}", if n == 1 { "" } else { "s" });
            for (key, verb, args, whole_projects_only) in [
                ('u', "Up", &["up", "--detach"][..], false),
                ('r', "Restart", &["restart"], false),
                ('x', "Stop", &["stop"], false),
                ('D', "Down", &["down"], true),
            ] {
                let services: &[&Item] = if whole_projects_only { &[] } else { &services };
                let what = match (projects.len(), services.len()) {
                    (0, 0) => continue,
                    (p, 0) => count(p, "project"),
                    (0, s) => count(s, "service"),
                    (p, s) => format!("{} and {}", count(p, "project"), count(s, "service")),
                };
                let label = format!("{verb} {what}{scope}");
                let mut steps: Vec<Vec<String>> = projects
                    .iter()
                    .map(|project| {
                        let mut step = project.compose_args();
                        step.extend(args.iter().map(|&arg| arg.to_owned()));
                        step
                    })
                    .collect();
                // One command per project naming all its matched services, so
                // Compose orders them and restarts each dependent once.
                let mut by_project: Vec<(&Item, Vec<String>)> = Vec::new();
                for service in services {
                    match by_project
                        .iter_mut()
                        .find(|(first, _)| first.project == service.project)
                    {
                        Some((_, names)) => names.push(service.service.clone()),
                        None => by_project.push((service, vec![service.service.clone()])),
                    }
                }
                for (first, names) in by_project {
                    let mut step = first.compose_args();
                    step.extend(args.iter().map(|&arg| arg.to_owned()));
                    step.extend(names);
                    steps.push(step);
                }
                choices.push(Choice {
                    key,
                    operation: Operation::batch(label.clone(), steps),
                    label,
                    usage: None,
                });
            }
        }
        Resource::Images => add(
            'd',
            "Remove",
            "listed image",
            &["image", "rm"],
            items
                .iter()
                .map(|item| item.image_ref().to_owned())
                .collect(),
        ),
        Resource::Volumes => add(
            'd',
            "Remove",
            "listed volume",
            &["volume", "rm"],
            ids(&|_| true),
        ),
        Resource::Networks => add(
            'd',
            "Remove",
            "listed network",
            &["network", "rm"],
            // Docker's own networks can't be removed.
            ids(&|item| !matches!(item.name.as_str(), "bridge" | "host" | "none")),
        ),
    }
    choices
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::docker::resources::tests_support::container;

    #[test]
    fn compose_bulk_acts_on_services_a_filter_left_alone() {
        let mut service = container("worker", "shop", "worker", "running");
        service.kind = Kind::Service;
        service.config_files = "/src/compose.yaml".into();
        let choices = bulk(Resource::Compose, &[&service], true);
        let labels: Vec<_> = choices.iter().map(|choice| choice.label.as_str()).collect();
        assert_eq!(
            labels,
            [
                "Up 1 service matching the filter",
                "Restart 1 service matching the filter",
                "Stop 1 service matching the filter",
            ]
        );
        assert!(choices[2].operation.describe().ends_with("stop worker"));
    }

    #[test]
    fn services_of_one_project_share_one_compose_command() {
        let service = |name: &str| {
            let mut item = container(name, "shop", name, "running");
            item.kind = Kind::Service;
            item.config_files = "/src/compose.yaml".into();
            item
        };
        let (db, web) = (service("db"), service("web"));
        let choices = bulk(Resource::Compose, &[&db, &web], true);
        let restart = choices
            .iter()
            .find(|choice| choice.key == 'r')
            .expect("restart offered");
        assert_eq!(restart.label, "Restart 2 services matching the filter");
        let text = restart.operation.describe();
        assert_eq!(text.matches("docker compose").count(), 1);
        assert!(text.ends_with("restart db web"));
    }
}
