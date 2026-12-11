# argus

A herdr plugin with two screens. Office puts your coding agents in an office, a small idle game, with the agent board beside it: every agent you have running, whoever needs you at the top. Server room is the office's Docker side: a Rust rewrite of my LazyDocker fork whose live map is a server room, a rack for every container and a cable for every connection.

```
 argus   1 Office   2 Server room
 3 agents   ◌ 1 waiting on you   sync ▂▄▆█   2.2M tokens today   4 days in sync

▸ ◌ herdr  which sound plays when an agent finishes?             waiting 41s
  ∿ fix copilot detection on windows                             thinking 3m
  ─ docs  review the install page                                 resting 2h

 ⏎ jump   n next waiting   d end   ? keys                              q close
```

Herdr tells you an agent's status. Argus puts them all on one screen, keeps score of how quickly you answer the ones waiting on you, and gets you to the one that needs you in one key. Press `h` to read sessions too: what you asked and what the agent replied, without switching panes.

## Install

```sh
herdr plugin install diabhey/herdr/plugins/argus
```

The install runs `cargo build --release --locked`, so you need a Rust toolchain. For local work, link the checkout instead. `run.sh` rebuilds on every open, so a linked plugin always runs the current source.

```sh
herdr plugin link ~/code/diabhey/herdr/plugins/argus
```

## Open it

Bind the entry points in `~/.config/herdr/config.toml`:

```toml
[[keys.command]]
key = "prefix+a"
type = "plugin_action"
command = "argus.board"
description = "argus agents"

[[keys.command]]
key = "prefix+shift+o"
type = "plugin_action"
command = "argus.office"
description = "office"

[[keys.command]]
key = "prefix+d"
type = "plugin_action"
command = "argus.docker"
description = "argus docker"
```

`argus.board` opens a popup on the Office screen. It closes when you jump to an agent. `argus.office` and `argus.docker` show the one pinned argus, on the Office or Server room screen. There is only ever one: when argus is already running these bring it back, from any space, and switch it to that screen; otherwise argus starts in a space of its own called `argus`, made the first time. herdr's sidebar office (`▣ open`) runs the office binding, so it lands on the same argus. Both are the same app, so `1` and `2` (or a click on the tab bar) switch screens in either one.

To keep the Office screen open next to your work, open it in a split: `herdr plugin pane open --plugin argus --entrypoint board --placement split`.

## The Office screen

The left side is the office, a terminal port of [Agent Office](https://github.com/sdirkse/herdr-agent-office) by Stefan Dirkse (MIT, see `src/office/LICENSE-agent-office`). The room is half-block pixel art, two pixels to a terminal cell. The right side is the agent board, described below, and every board key works as before.

Each agent has a desk. Working agents sit with their back to you and type while code scrolls up their laptop. An agent that needs you stands and waves under a blinking `!`. Idle and finished agents walk to the open floor to chat, sit on the sofa, get coffee or play ping-pong. Shirts follow the agent: Claude orange, Codex green, Cursor blue, Gemini purple, Copilot violet, opencode amber. The agent selected on the board gets a yellow outline round its desk, and clicking a person or a desk jumps to that agent. A vacant desk opens a new tab for one.

Working agents earn $0.01 a second. `s` opens the shop in place of the board, `u` shows growth and `t` trophies; `esc` brings the board back.

- **Shop.** Desk upgrades (an ergonomic chair is +5%, a monitor +10%, two per desk), floor furniture (a coffee machine is +5% at every desk) and wall pieces. After buying a desk item, pick desks with the arrows and `⏎`. A piece of furniture follows the arrows or the mouse, outlined green where it fits. **Arrange furniture** moves pieces or stores them with `x`. Floor and wall styles cost $25 once, from the Loft on.
- **Growth.** Garage, Loft, Office floor, Penthouse. Moving needs that office's goals: $150 earned and 3 pieces of furniture for the Loft, $500 and 4 upgraded desks for the Office floor, $1,500 and 4 agents working at once for the Penthouse. From there, $3,000 raises a funding round (`⏎` twice): you start over in the garage with +50% income for good. Each round makes the goals harder.
- **◆ Credits** count what your agents' usage would have cost at API list prices since the office first ran, from Claude Code logs and the nuncius log for Codex and Cursor. They buy the gold laptop, the aquarium, the ping-pong table and the arcade. The price table is in `src/office/credits.rs`.

The office keeps paying while argus is shut: on opening, it pays for the working time in the journal, capping any one stretch that no event ended at three hours. Only one argus runs the office at a time so nobody is paid twice; a second one shows it read-only and takes over when the first closes. The game saves to `office.json` in the plugin state directory every ten seconds and when argus closes.

### The agent board

The board lists live agents, one row each, most urgent first: blocked, then done with output you haven't read, then working, then idle. Each row shows the agent's tab name when you named the tab, then, dimmed, the last thing you asked it. A tab still called by its number shows the last thing you asked on its own. Slash commands and one-word replies like `exit` or `yes` are skipped, since they don't say what the session is about. Two rows that would read the same get their workspace and tab added. On the right is the status and how long it has held it. When argus has no record of when the status began, because the agent was already idle before the journal saw it, the row shows the status without a time rather than guess. The selection follows the most urgent agent until you move it, so opening argus and pressing Enter takes you to whoever has waited longest.

Each agent's mark shows its state: `∿` thinking (working), `◌` waiting on you (blocked, an open thought bubble), `✓` done with output you haven't read, `─` resting (idle).

### Sync

The header keeps score of how quickly you answer an agent that is blocked on you. An answer within a minute scores in full, and the score falls to nothing at ten minutes. A question still open counts once it is a minute old, so an ignored agent costs you before you answer it. Done agents don't count: unread output isn't a question, and an agent left done overnight shouldn't sink the score.

Each day's score is saved to `days.json` beside the journal. A day at three bars or more is in sync, and once two days in a row are, the header says how many. Days with nothing to score don't break the run, and a slow morning doesn't end it either: today only counts once it is in sync.

The meter is four rising bars that light up as the score climbs: green from three bars, yellow at two, red below. It shows up once there is a question to score. It covers the last 30 minutes; `+` and `-` widen or narrow that from 5 minutes to 24 hours.

The title comes from the session: Claude's generated title, a Cursor or Codex session's first prompt, or the pane's terminal title when argus can't find a transcript.

### Energy

The header shows the tokens your agents used today: input, cache writes and output, read from Claude and Codex transcripts. Cache reads are left out; they cost a fraction of the rest and would swamp the number. Cursor transcripts don't record usage. To play against a daily budget, put one in `budget.toml` in the plugin config directory (`herdr plugin config-dir argus`):

```toml
daily_tokens = 5_000_000
```

The number then becomes an energy meter: four bars that go out as the day's budget is used.

### Sessions

`h` adds sessions. The screen splits: agents on the left, and on the right the selected agent's transcript as it happens, the conversation only until `f` shows tool calls and reasoning too. Under the live agents, "recent sessions" lists the last eight Claude, Codex and Cursor sessions from the past three days that no open pane is running. Select one to read it. Press `h` again to list every session on disk, and once more to hide them. Closed panes stay hidden; press `c` to list them.

The footer shows the keys you need most: jump, next waiting, and `d`, which reads `d end` on a live agent and `d delete` on a past session. `?` shows the rest.

Agents on your saved SSH machines get a section per machine, but only while the machine has agents. Add one with `herdr machine add <ssh-host>` and argus picks it up within ten seconds. A machine that stops answering keeps its last known agents and its section says `unreachable, last known`. Transcripts stay on that machine, so the right side says so instead of showing one.

| Key | Does |
| --- | --- |
| `↑` `↓` / `j` `k` / wheel | Select an agent or session |
| `Enter` / click a selected row | Focus the agent's pane |
| `n` / `Tab` | Next agent waiting on you |
| `p` | Suspend the agent with Ctrl+Z |
| `r` | Bring it back with `fg` |
| `d` / `Delete` | End the agent and close its pane, or move a past session to the Trash. Asks first: `y` ends the agent, `t` ends it and moves its session to the Trash too |
| `X` | Clean up old sessions |
| `c` | Show or hide closed panes |
| `h` | Show recent sessions and the transcript, then every session, then neither |
| `+` `-` | Widen or narrow the window sync covers, from 5m to 24h |
| `?` | Show every key in the footer, or only the essentials |
| `D` / `2` | Server room screen |
| `q` / `Esc` | Close |

Pause works with agents that support Ctrl+Z in a job-control shell. Resume runs `fg` when the shell is back at its prompt with a single stopped job, and clears any unfinished input at that prompt first. On another machine, resume needs bash or zsh in the pane, because the job check for other shells reads local processes.

### The session

The right side follows the selected agent's transcript and adds new lines as the agent writes them. `❯` is your prompt, `✻` the agent's reasoning, `▸` a tool call, `⎿` its result (red when it failed), and `⏺` a reply. Subagents' lines carry their name, such as `[Explore]`.

| Key | Does |
| --- | --- |
| `f` | Show the conversation, everything, tool calls, or reasoning |
| `a` | Show every agent, the main one, or one subagent at a time |
| `e` | Expand: full reasoning, replies and tool output instead of the first lines |
| `/` | Search. Keeps only matching lines. `Enter` keeps the search, `Esc` clears it |
| `J` `K` / `PgUp` `PgDn` / wheel over it | Scroll. `F` goes back to following new lines |
| `S` | Save a digest and copy it to the clipboard |

The digest is markdown for picking a session up somewhere else, such as a fresh session after a crash: what you asked, the longest reasoning, the commands it ran, the files it changed, its errors, and where it left off. Argus saves it to `digests/` in the plugin state directory.

Where argus finds each transcript:

| Agent | Transcript | How argus matches a pane to it |
| --- | --- | --- |
| Claude Code | `~/.claude/projects/<folder>/<id>.jsonl`, subagents in `<id>/subagents/` | Herdr reports the session id |
| Codex | `~/.codex/sessions/YYYY/MM/DD/rollout-*.jsonl` | The newest session started in the pane's folder |
| Cursor | `~/.cursor/projects/<folder>/agent-transcripts/<id>/<id>.jsonl`, subagents beside it | The newest transcript for the pane's folder |

If you run Claude with more than one account through `CLAUDE_CONFIG_DIR`, argus also reads every `~/.claude-<name>/projects` folder, plus `CLAUDE_CONFIG_DIR` itself when it's set. Those sessions show as `claude <name>`, so a session from `~/.claude-work` reads `claude work`. A `~/.claude-<name>` folder without a `projects` folder directly inside it, like a backup, is skipped.

Two Codex or Cursor panes in the same folder both show the newest session there, because neither tells herdr which session a pane runs. Codex rollouts can reach hundreds of megabytes, so for a file over 16 MB argus reads the last 16 MB and says so. Cursor stamps only your prompts, so its tool calls show the time of the prompt they answer, and its transcripts don't include tool results.

### Cleaning up

Transcripts pile up. My Codex sessions alone came to 1.4 GB. `d` on a past session moves its files to the Trash after you confirm. `X` offers three ages, 7, 30 and 90 days, each with how many sessions are older and their size, so you see what goes before anything moves. Pick one and confirm.

Argus moves files to the Trash (`~/.Trash` on macOS, `~/.local/share/Trash/files` elsewhere) rather than deleting them, so you can put a session back. It never touches a session an open pane is running, and it only moves files under `~/.claude/projects` (and the other Claude profiles' `projects` folders), `~/.codex/sessions` and `~/.cursor/projects`. For Claude that's the `.jsonl` and its folder of subagents, and for Cursor the session's whole folder. Age is when the transcript was last written. A Claude session in the Trash can't be resumed with `claude --resume` until you move it back.

The same reader works from a shell:

```sh
argus sessions --days 7     # every session, newest first
argus digest 6a0879ae       # a session's digest, by id or its first characters
```

## The Server room screen

The screen is the Docker workspace, and its Live map is the office's server room: a rack for every container in the map's scope, grouped by Compose project, filling the whole detail area. A running container's lights blink green, faster the more CPU it uses, with a blue flicker for activity. A paused one glows amber, a restarting one flashes amber, and a stopped one shows a single red light. Under each rack are the container's name, its CPU or state, and the port it serves when something is connected to it. A handful of containers in a big pane get the room drawn twice as large, so it fills the space; many pack in at normal size. Containers Docker no longer lists drop out of the room. Click a rack to select that container; the room stays whole. The wheel scrolls a room taller than the pane, and `v` swaps the room for the text list of endpoints.

Every connection the map finds is a cable: up out of the rack, along its own lane in the tray under the ceiling, and down into the container it talks to, or up to the host switch or the internet uplink on the wall. Cables into one container share a colour. A cable carrying traffic is bright, with packets running along it, faster the more it carries; an open but quiet one is dimmer; one that has closed is a grey dashed line.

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

An event hook appends every agent status change to a journal in the plugin state directory, so sync has history even while argus is closed.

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
| `src/board/` | The agent board. `mod.rs` builds the list and handles keys, `view.rs` draws it, `trace.rs` lays out a session for the right side, `model.rs` is pure timeline math, `journal.rs` reads the journal, `days.rs` keeps each day's sync score and the streak, `host.rs` talks to herdr and saved machines |
| `src/sessions/` | Transcripts. `catalog.rs` finds Claude, Codex and Cursor sessions from each file's first and last few hundred kilobytes, `parse.rs` turns their lines into events and follows a file as it grows, `digest.rs` writes the markdown hand-off, `usage.rs` adds up the tokens used today |
| `src/office/` | The office. `mod.rs` lays out the screen and handles its keys and clicks, `engine.rs` is the economy and saving, `catalog.rs` the shop, offices and rounds, `room.rs` the floor plan and walking paths, `people.rs` moves the agents, `paint.rs` and `canvas.rs` draw the half-block room, `credits.rs` counts ◆ credits, `journal.rs` pays for time argus was shut |
| `src/office/server_room.rs` | The server room: racks laid out by project, their lights, and which rack a click hit |
| `src/workspace.rs` | The Docker workspace and its forms |
| `src/docker/` | Inventory, actions, network map. `stats.rs` samples usage for the graphs, `logs.rs` holds the log options, `menus.rs` the prune and bulk menus, `custom.rs` reads `commands.toml`. Ported from LazyDocker, see `LAZYDOCKER-LICENSE` |

Argus polls herdr once a second on its own thread. Each saved SSH machine gets a thread too, polling every three seconds, so a slow link only delays that machine. Another thread looks for new transcripts every five seconds; a scan stats every file and rereads only the ones that grew, which takes about 4 ms for 300 sessions once the first scan is done. The open transcript has a reader thread of its own that parses only appended lines, so a busy session costs what it writes. The Docker screen refreshes its lists and runs `docker stats` every two seconds while it is showing.

Pane ids repeat across herdr sessions, so the board keys every pane by its server socket as well as its id. When `summary` finds more than one session in the journal it prefixes each row with the session name, such as `work:herdr/1`. Moving a pane to another workspace gives it a new id, and the board hands the old id's history to the new one so the move doesn't double-count work.

This crate declares its own empty `[workspace]`, so herdr's root `cargo` commands skip it.

```sh
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
cargo test --locked print_board -- --ignored --nocapture       # the agent board with sample data
cargo test --locked print_live_board -- --ignored --nocapture  # the same with this machine's agents and transcripts
cargo run --release -- office-snapshot office.json [garage|loft|office|shop|growth]  # a demo office as JSON cells
```
