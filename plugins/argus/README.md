# argus

A herdr plugin that shows everything running on one board: your coding agents and your Docker containers, with whoever needs you at the top. Behind the board sits a full Docker workspace, a Rust rewrite of my LazyDocker fork with a live map of which containers talk to which.

```
 argus   1 Running   2 Docker                                                                          docker: default
 3 agents  ● 1 working  ◆ 1 waiting on you   │   5 containers  ● 1 running  ◆ 2 need you              [-] 30m [+]
                                                   -30m                              -15m                                now busy
  ◆ reviewer          herdr/1       blocked 41s                ███████████████████████████████████████████████████▓▓  81%
  ● claude            herdr/1       working 28m        █████████████████████████████████████████████████████████████  94%
  ○ codex             herdr/1       idle 8m                                                                             0%
── containers ──────────────────────────────────────────────────────────────────────────────────────────────────────────────
▸ ◆ shop-migrate-1    shop/migrate  exited 1 5m                                                    ████▓▓▓▓▓▓▓▓▓▓▓▓▓   5%
  ◆ shop-api-1        shop/api      restarting 20s                                                                 ▓   0%
  ● shop-db-1         shop/db       up 2h          █████████████████████████████████████████████████████████████████ 100%
  ○ shop-worker-1     shop/worker   exited 12m             ████████████████████████████▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁  48%
 shop-migrate-1 shop/migrate  shop/migrate:dev  Exited (1) 5 minutes ago
 [⏎] Logs  [r] Start  [d] Remove
 last 30m  agents worked 52m39s (1.8 at once)  ·  waited on you 41s over 1 handoff  ·  longest 41s (reviewer herdr/1)
```

Herdr shows each agent's current status. Argus adds the history, and puts containers next to the agents because both are things you started and have to keep an eye on. A blocked agent and a crash-looping container are the same problem for you. Something stopped and is waiting for you to look.

## Install

```sh
herdr plugin install diabhey/herdr/plugins/argus
```

The install runs `cargo build --release --locked`, so you need a Rust toolchain. For local work, link the checkout instead. `run.sh` rebuilds on every open, so a linked plugin always runs the current source.

```sh
herdr plugin link ~/code/diabhey/herdr/plugins/argus
```

## Open it

Bind both entry points in `~/.config/herdr/config.toml`:

```toml
[[keys.command]]
key = "prefix+a"
type = "plugin_action"
command = "argus.board"
description = "argus board"

[[keys.command]]
key = "prefix+d"
type = "plugin_action"
command = "argus.docker"
description = "argus docker"
```

`argus.board` opens a popup on the board. It closes when you jump to an agent. `argus.docker` opens a tab named `argus` on the Docker screen. Both are the same app, so `1` and `2` (or a click on the tab bar) switch screens in either one.

To keep the board open next to your work, open it in a split: `herdr plugin pane open --plugin argus --entrypoint board --placement split`.

## The board

Agents come first, then containers. Within each section, whatever needs you sorts to the top, longest wait first. The selection follows the most urgent lane until you move it, so opening the board and pressing Enter takes you to whoever has waited longest.

The same keys work on agents and containers. The action row under the board shows what applies to the selected lane, and every action there can also be clicked.

| Key | Agent | Container |
| --- | --- | --- |
| `Enter` / click a selected row | Focus its pane | Open its live logs on the Docker screen |
| `p` | Suspend with Ctrl+Z | Pause |
| `r` | Bring back with `fg` | Unpause, start, or restart, depending on its state |
| `d` / `Delete` | Close its pane | Stop it, or remove it once stopped |

`d` always asks first. Confirm with `y` or a click on `[y] Yes`. Cancel with `n` or `Esc`.

| Key | Does |
| --- | --- |
| `↑` `↓` / `j` `k` / wheel | Select a lane |
| `n` / `Tab` | Next lane waiting on you |
| `+` `-` / click `[+]` `[-]` | Zoom the timeline from 5m to 24h |
| `D` / `2` | Docker screen |
| `q` / `Esc` | Close |

Timeline cells: `█` working (agent) or up (container), `▓` needs you, `▒` done (finished, output unread), `▁` idle. Any needs-you time inside a cell wins it, so short waits stay visible when zoomed out.

### What "needs you" means

An agent needs you when it is blocked on a question or done with output you haven't read. "Waited on you" counts both, and a handoff is one stretch of waiting.

A container needs you when it is unhealthy, restarting, dead, or exited with an error in the last hour. Exit codes 130, 137 and 143 come from `docker stop` and Ctrl+C, so they count as stopped, not failed, unless docker reports an OOM kill. After an hour a failure turns idle. Stopped containers stay on the board while their stop is inside the timeline window, then drop off.

Pause works with agents that support Ctrl+Z in a job-control shell. Resume runs `fg` when the shell is back at its prompt with a single stopped job, and clears any unfinished input at that prompt first. Closing an agent's pane keeps its recorded timeline and any conversation history the agent saved.

### Other machines

Agents on your saved SSH machines show up too, each machine in its own section under this one's agents. Add a machine with `herdr machine add <ssh-host>` and argus picks it up within ten seconds. No restart needed. Disabling or removing the machine drops its section.

`p`, `r`, `d` and Enter work on those agents the same way, routed with `herdr --machine`. Enter focuses the pane on that machine but can't switch your herdr window to it, so argus stays open and tells you to pick the machine in the sidebar. Resume on another machine needs bash or zsh in the pane, because the job check for other shells reads local processes.

A machine that stops answering keeps its last known agents, its section title says `unreachable, last known`, and the header names it. Argus retries every 15 seconds.

The journal only records this machine's server, so another machine's timeline starts when argus first sees it. Install argus on that machine too (`herdr --machine <label> plugin link /absolute/path/to/argus` once it's checked out and built there) to keep its own history and see its Docker.

## The Docker screen

Containers, Compose projects, images, volumes and networks sit in stacked panels on the left. The right side shows the selection: overview, logs, stats, processes, environment, config, or a live map of which containers talk to which. Press `?` there for every key. `Esc` steps back until nothing is open, then returns to the board. `1` goes straight back.

Each Compose project lists its services under it. Select a service to read its logs, graph it, or act on it: restart, rebuild (`up --build`), force recreate, pull, pause, stop, kill, remove, or open a shell. These run `docker compose <verb> <service>`, so Compose rules still apply: `up` starts the services it depends on, and restarting a service also restarts dependents that set `restart: true`. A service with replicas sums them.

`Enter` opens the Actions menu for the selection. Every action has a key shown next to it, so `Enter` then `r` restarts. Anything that stops, replaces or deletes something asks first and shows the exact docker command.

| Key | Does |
| --- | --- |
| `g` `s` `t` | Logs, stats graphs, processes (`docker top`) |
| `i` `E` | Config, environment |
| `e` | Shell into a running container or service |
| `b` | Bulk actions on every listed row. Filter with `/` first to narrow them, e.g. `/shop` then `b` `x` stops every running shop container |
| `X` | Prune stopped containers, images, volumes, networks or build cache, with how much each frees |

The sidebar shows live CPU next to each running container, service and project. The stats view graphs CPU and memory for the last ten minutes or so, newest on the right, with network and disk rates below. Sampling runs while the Docker screen is showing, so the graphs fill in as you watch.

In logs:

| Key | Does |
| --- | --- |
| `f` | Follow or pause |
| `-` `+` | Read less or further back: 200 lines, 1000 lines, 15m, 1h, 6h, 24h, all |
| `F` | Find. Keeps only matching lines and highlights the match. `Esc` clears it |
| `T` `w` | Timestamps, wrap |
| `S` | Save what's shown to `logs/` in the plugin state directory |

### Custom commands

Put your own commands in `commands.toml` in the plugin config directory (`herdr plugin config-dir argus`). They show up in the Actions menu for the kind of row they target.

```toml
[[commands]]
name = "psql"
on = "services"              # containers, services, projects, images, volumes or networks
command = "docker exec -it {container} psql -U postgres"
attach = true                # hand it the terminal; without this it runs in the background
key = "o"                    # optional key in the Actions menu

[[commands]]
name = "Disk usage"
on = "containers"
command = "docker exec {id} df -h /"
```

Placeholders are `{id}`, `{name}`, `{project}`, `{service}`, `{container}` (the first container behind a service or project), `{image}` and `{context}`. Argus shell-quotes each value. Commands run with `sh -c` against the same Docker context as argus. A background command's last few lines of output show in the status line. Set `confirm = true` to ask first. A key that clashes with a built-in action in the same menu, or `q`, is ignored. The file is read each time the Actions menu opens, so edits apply straight away.

## History

An event hook appends every agent status change to a journal in the plugin state directory, so agent history exists even while argus is closed. Containers have no hook. Argus asks docker when each container started and stopped, which gives the current run a timeline, and records changes it sees while open. A container's earlier runs don't show.

For a standup or a script, print the agent numbers as text:

```sh
argus summary --hours 8 --journal ~/.local/state/herdr/plugins/argus/journal.jsonl
```

Inside a plugin pane `--journal` defaults to `$HERDR_PLUGIN_STATE_DIR/journal.jsonl`.

## Layout

| Path | What it does |
| --- | --- |
| `herdr-plugin.toml` | Panes, actions and event hooks herdr registers |
| `run.sh` | Builds if needed, then runs `target/release/argus` |
| `open-pane.sh` | Action that opens the pane with the same name |
| `record.sh` | Event hook for `pane.agent_status_changed`, `pane.moved` and `pane.closed`. Appends one JSON line with a timestamp and the server socket. Rotates at 1 MiB, keeping one old file. A `mkdir` lock covers the size check, rotation and append, because hooks run concurrently |
| `src/main.rs` | Arguments, terminal setup, the tab bar, pollers and screen switching |
| `src/board/` | The board. `model.rs` is pure timeline math, `journal.rs` reads the journal, `host.rs` talks to herdr and saved machines, `containers.rs` polls docker and maps container state to board status |
| `src/workspace.rs` | The Docker screen and its forms |
| `src/docker/` | Inventory, actions, network map. `stats.rs` samples usage for the graphs, `logs.rs` holds the log options, `menus.rs` the prune and bulk menus, `custom.rs` reads `commands.toml`. Ported from LazyDocker, see `LAZYDOCKER-LICENSE` |

Argus polls herdr once a second and docker every two seconds, each on its own thread, so a slow docker daemon never holds up agent status. Each saved SSH machine gets its own thread too, polling every three seconds, so a slow link only delays that machine. While the Docker screen is open it also runs `docker stats` every two seconds for the graphs. While docker is down it retries every ten seconds and the board says so.

Pane ids repeat across herdr sessions, so the board keys every pane by its server socket as well as its id. When `summary` finds more than one session in the journal it prefixes each row with the session name, such as `work:herdr/1`. Moving a pane to another workspace gives it a new id, and the board hands the old id's history to the new one so the move doesn't double-count work.

This crate declares its own empty `[workspace]`, so herdr's root `cargo` commands skip it.

```sh
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
cargo test --locked preview -- --ignored --nocapture   # prints the board with sample data
```
