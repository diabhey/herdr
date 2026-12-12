//! Tells commands that only look (`docker ps`, `docker compose logs`) from
//! commands that change something (`docker run`, `docker compose up`), so the
//! door can let the first kind through without asking.
//!
//! It reads the words of the command, nothing more. Anything it doesn't
//! recognise counts as a change.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    /// Reads state. Starts, stops, builds, pulls and deletes nothing.
    Read,
    Change,
}

impl Class {
    pub fn word(self) -> &'static str {
        match self {
            Class::Read => "read",
            Class::Change => "change",
        }
    }
}

/// Global `docker` options that take a value in the next word.
const DOCKER_VALUE_FLAGS: [&str; 9] = [
    "--config",
    "-c",
    "--context",
    "-H",
    "--host",
    "-l",
    "--log-level",
    "--tlscacert",
    "--tlscert",
];
/// `docker compose` options that take a value in the next word.
const COMPOSE_VALUE_FLAGS: [&str; 9] = [
    "-f",
    "--file",
    "-p",
    "--project-name",
    "--profile",
    "--env-file",
    "--project-directory",
    "--parallel",
    "--progress",
];
/// Commands that read, at the top level.
const READ_COMMANDS: [&str; 13] = [
    "ps", "images", "logs", "inspect", "version", "info", "stats", "top", "port", "diff",
    "history", "events", "search",
];
/// Verbs that read, under any group: `docker volume ls`, `docker context show`.
const READ_VERBS: [&str; 17] = [
    "ls", "list", "ps", "inspect", "logs", "top", "port", "stats", "history", "diff", "df", "info",
    "events", "show", "version", "services", "images",
];
/// `docker compose` verbs that read.
const COMPOSE_READ_VERBS: [&str; 9] = [
    "ps", "logs", "config", "ls", "top", "images", "version", "port", "events",
];
const GROUPS: [&str; 16] = [
    "container",
    "image",
    "volume",
    "network",
    "system",
    "context",
    "buildx",
    "builder",
    "manifest",
    "plugin",
    "node",
    "service",
    "stack",
    "secret",
    "config",
    "trust",
];

/// `-h` is left out on purpose: `docker run -h web` sets a hostname.
fn is_help(word: &str) -> bool {
    matches!(word, "--help" | "help")
}

/// The first word that isn't an option, skipping options that take a value.
/// Also says whether a help or version flag came first.
fn next_word<'a>(
    args: &'a [String],
    value_flags: &[&str],
) -> (Option<&'a str>, &'a [String], bool) {
    let mut index = 0;
    let mut asks_help = false;
    while index < args.len() {
        let word = args[index].as_str();
        if !word.starts_with('-') {
            return (Some(word), &args[index + 1..], asks_help);
        }
        if is_help(word) || matches!(word, "--version" | "-v") {
            asks_help = true;
        }
        // `--flag=value` carries its value; `--flag value` takes the next word.
        index += if !word.contains('=') && value_flags.contains(&word) {
            2
        } else {
            1
        };
    }
    (None, &[], asks_help)
}

/// `--help` among the options right after a command: `docker run --help`.
/// After the first plain word it belongs to something else, as in
/// `docker run alpine --help`.
fn help_follows(rest: &[String]) -> bool {
    rest.iter()
        .take_while(|word| word.starts_with('-'))
        .any(|word| word == "--help")
}

fn compose(args: &[String]) -> Class {
    match next_word(args, &COMPOSE_VALUE_FLAGS) {
        (_, _, true) | (None, _, _) => Class::Read,
        (Some(verb), rest, _)
            if is_help(verb) || COMPOSE_READ_VERBS.contains(&verb) || help_follows(rest) =>
        {
            Class::Read
        }
        _ => Class::Change,
    }
}

pub const INFRA: &[&str] = &["kubectl", "terraform", "aws", "az", "gcloud"];

/// The options kubectl's credential plugins put before the `aws` command.
const AWS_VALUE_FLAGS: [&str; 3] = ["--region", "--profile", "--output"];

/// `aws` arguments with those leading options dropped; any other leading
/// option leaves them as they are, so the command asks first.
fn aws_command(args: &[String]) -> &[String] {
    let mut index = 0;
    while let Some(word) = args.get(index) {
        let name = word.split('=').next().unwrap_or(word);
        if !AWS_VALUE_FLAGS.contains(&name) {
            break;
        }
        index += if word.contains('=') { 1 } else { 2 };
    }
    args.get(index..).unwrap_or(&[])
}

// Only exact command paths qualify. Unknown leading flags and plugins ask first.
fn infrastructure(tool: &str, args: &[String]) -> Class {
    let args = if tool == "aws" {
        aws_command(args)
    } else {
        args
    };
    let get = |i: usize| args.get(i).map_or("", String::as_str);
    // `terraform providers` lists; its `lock` and `mirror` write files.
    if tool == "terraform" && get(0) == "providers" && matches!(get(1), "lock" | "mirror") {
        return Class::Change;
    }
    let read = matches!(get(0), "version" | "--version" | "--help")
        || matches!(
            (tool, get(0), get(1), get(2)),
            (
                "kubectl",
                "get" | "describe" | "logs" | "top" | "api-resources" | "api-versions",
                _,
                _
            ) | ("terraform", "show" | "output" | "providers", _, _)
                | ("terraform", "state", "list" | "show", _)
                | ("aws", "sts", "get-caller-identity", _)
                // What kubectl runs for a cluster's credentials, so
                // `kubectl get` works without a visit to the door.
                | ("aws", "eks", "get-token", _)
                | ("az", "account", "get-access-token", _)
                | ("gcloud", "config", "config-helper", _)
                | ("aws", "ec2", "describe-instances", _)
                | ("aws", "s3", "ls", _)
                | ("az", "account" | "group" | "vm", "show" | "list", _)
                | ("gcloud", "compute", "instances", "list" | "describe")
                | ("gcloud", "projects", "list" | "describe", _)
        );
    if read
        && !args
            .iter()
            .any(|w| w.starts_with("--raw") || w.starts_with("--flags-file"))
    {
        Class::Read
    } else {
        Class::Change
    }
}

/// What `tool args…` would do. `tool` is the program's name: `docker`,
/// `docker-compose`, `podman`. Any other program is a change unless it only
/// asks for help or its version.
pub fn classify(tool: &str, args: &[String]) -> Class {
    if INFRA.contains(&tool) {
        return infrastructure(tool, args);
    }
    if tool == "docker-compose" {
        return compose(args);
    }
    let known = matches!(tool, "docker" | "podman" | "nerdctl");
    let (command, rest, asks_help) = next_word(args, &DOCKER_VALUE_FLAGS);
    let Some(command) = command else {
        // No command at all prints usage.
        return if known || asks_help || args.is_empty() {
            Class::Read
        } else {
            Class::Change
        };
    };
    if asks_help || is_help(command) || help_follows(rest) {
        return Class::Read;
    }
    if !known {
        return if command == "version" {
            Class::Read
        } else {
            Class::Change
        };
    }
    if command == "compose" {
        return compose(rest);
    }
    if READ_COMMANDS.contains(&command) {
        return Class::Read;
    }
    if GROUPS.contains(&command) {
        return match next_word(rest, &[]) {
            (_, _, true) | (None, _, _) => Class::Read,
            (Some(verb), rest, _)
                if is_help(verb) || READ_VERBS.contains(&verb) || help_follows(rest) =>
            {
                Class::Read
            }
            _ => Class::Change,
        };
    }
    Class::Change
}

#[cfg(test)]
mod tests {
    use super::*;

    fn class(line: &str) -> Class {
        let mut words = line.split_whitespace().map(str::to_owned);
        let tool = words.next().expect("a tool");
        classify(&tool, &words.collect::<Vec<_>>())
    }

    #[test]
    fn looking_is_read_only() {
        for line in [
            "docker",
            "docker ps -a",
            "docker --context desktop-linux ps",
            "docker -H unix:///var/run/docker.sock images",
            "docker logs -f api",
            "docker inspect api",
            "docker stats --no-stream",
            "docker container ls",
            "docker image inspect node:22",
            "docker volume ls",
            "docker network inspect bridge",
            "docker system df",
            "docker context show",
            "docker compose ps",
            "docker compose -f infra/compose.yml -p shop logs -f api",
            "docker compose config",
            "docker-compose ps",
            "docker run --help",
            "docker --version",
            "docker compose up --help",
            "podman ps",
            "kubectl version",
            "kubectl get pods",
            "terraform state list",
            "terraform providers",
            "terraform providers schema -json",
            "aws ec2 describe-instances",
            // What kubectl runs to sign in to a cluster.
            "aws eks get-token --cluster-name demo",
            "aws --region eu-west-1 eks get-token --cluster-name demo --output json",
            "aws --profile=dev --region eu-west-1 sts get-caller-identity",
            "az account get-access-token --resource demo",
            "gcloud config config-helper --format=json",
            "az vm list",
            "gcloud compute instances list",
        ] {
            assert_eq!(class(line), Class::Read, "{line}");
        }
    }

    #[test]
    fn starting_stopping_building_and_deleting_are_changes() {
        for line in [
            "docker run --rm -it alpine sh",
            "docker exec api env",
            "docker build -t app .",
            "docker pull postgres:17",
            "docker rm -f api",
            "docker stop api",
            "docker cp api:/etc/passwd .",
            "docker login",
            "docker container prune -f",
            "docker volume rm data",
            "docker system prune -a",
            "docker context use orbstack",
            "docker compose up -d",
            "docker compose -f infra/compose.yml down -v",
            "docker compose exec api sh",
            "docker-compose up",
            "docker --context desktop-linux run alpine",
            // A value that looks like a read verb is still the value.
            "docker --context ps run alpine",
            // `-h` is a hostname here, and this `--help` goes to the container.
            "docker run -h web alpine",
            "docker run --rm alpine --help",
            "docker compose run api --help",
            "docker somethingnew",
            "podman run alpine",
            "terraform apply",
            "terraform providers lock -platform=linux_amd64",
            "terraform providers mirror out",
            "aws iam create-user",
            "aws --region eu-west-1 iam create-user",
            "aws --endpoint-url http://localhost eks get-token",
            "aws --region",
            "aws eks update-kubeconfig --name demo",
            "gcloud auth print-access-token",
            "az vm delete",
            "gcloud projects delete demo",
            "kubectl get --raw=/api",
            "kubectl --context get delete pod api",
            "kubectl delete pod api",
        ] {
            assert_eq!(class(line), Class::Change, "{line}");
        }
    }
}
