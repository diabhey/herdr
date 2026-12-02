# pulse

A herdr plugin that keeps a history of agent status and shows which agents are waiting on you, and for how long.

Herdr shows each agent's current status. Pulse adds the history. An event hook appends every agent status change to a journal, and a popup board draws the journal as one timeline per agent:

```
 pulse   4 agents   ● 2 working   ◆ 1 waiting on you   ○ 1 idle                  [-] 5m [+]
                              -5m                    -2m30s                    now busy
▸ ◆ reviewer   herdr/2   blocked 41s            ██████▓▓▓▓▓▓█████████████▓▓▓▓▓▓   48%
  ✓ tester     herdr/2   done 12s               ███▓▓▓▓████████████████▁▁▒▒▒▒▒▒   52%
  ● claude     herdr/1   working 3m                                    ██████████   61%
  ○ codex      herdr/1   idle 8m                ████▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁    9%
 reviewer herdr/2  wM:pG  "review auth diff"  busy 2m24s · waited 1m02s over 2 handoffs
 last 5m  agents worked 8m30s (1.7 at once)  ·  waited on you 2m10s over 4 handoffs  ·  longest 1m02s
```

Blocked and done agents sort to the top, longest wait first, and the selection follows the top row until you move it. Open the board and press Enter to go straight to the agent that has waited longest. In a popup the board closes once you land there.

## Install

```sh
herdr plugin install diabhey/herdr/plugins/pulse
```

The install runs `cargo build --release --locked`, so you need a Rust toolchain. For local work, link the checkout instead. `run.sh` rebuilds on every open, so a linked plugin always runs the current source.

```sh
herdr plugin link ~/code/diabhey/herdr/plugins/pulse
```

## Use

Bind the board to a key in `~/.config/herdr/config.toml`:

```toml
[[keys.command]]
key = "prefix+p"
type = "plugin_action"
command = "pulse.board"
description = "agent pulse"
```

Or run `herdr plugin action invoke pulse.board`. To keep it open next to your work, open it in a split or tab: `herdr plugin pane open --plugin pulse --entrypoint board --placement split`.

| Key | Does |
| --- | --- |
| `↑` `↓` / `j` `k` / wheel | Select an agent |
| `Enter` / click a selected row | Focus that agent |
| `n` / `Tab` | Next agent waiting on you |
| `+` `-` / click `[+]` `[-]` | Zoom the timeline from 5m to 24h |
| `q` / `Esc` | Close |

Timeline cells: `█` working, `▓` blocked, `▒` done (finished, output unread), `▁` idle. Any blocked time inside a cell wins it, so short waits stay visible when zoomed out. "Waited on you" counts blocked and done time together, and a handoff is one stretch of waiting.

For a standup or a script, print the same numbers as text:

```sh
pulse summary --hours 8 --journal ~/.local/state/herdr/plugins/pulse/journal.jsonl
```

Inside a plugin pane `--journal` defaults to `$HERDR_PLUGIN_STATE_DIR/journal.jsonl`.

## How it works

| Path | What it does |
| --- | --- |
| `record.sh` | Event hook for `pane.agent_status_changed`, `pane.moved` and `pane.closed`. Appends one JSON line with a timestamp and the server socket. Rotates at 1 MiB, keeping one old file. A `mkdir` lock covers the size check, rotation and append, because hooks run concurrently |
| `src/journal.rs` | Reads the journal, skipping torn lines. The board reads only its own session; `summary` reads them all |
| `src/model.rs` | Pure timeline math: per-pane histories, segments, timeline cells, waits, stats |
| `src/board.rs` | Board state and drawing |
| `src/host.rs` | Calls `herdr agent list`, `workspace list`, `tab list`, `agent focus` and `status server` through `HERDR_BIN_PATH` |

Pane ids repeat across herdr sessions, so pulse keys every pane by its server socket as well as its id. When `summary` finds more than one session in the journal it prefixes each row with the session name, such as `work:herdr/1`. Moving a pane to another workspace gives it a new id; pulse hands the old id's history to the new one, so the move doesn't double-count work.

Agents show the name you gave them with `herdr agent rename`, falling back to the agent type.

The board polls herdr once a second on a background thread. It also keeps the transitions it observes, so the current state is right even when the hook lags or the journal is missing. It drops its own observations once they are older than a day, the widest zoom. Agents that were already running before the plugin was linked start their timeline when pulse first sees them.

This crate declares its own empty `[workspace]`, so herdr's root `cargo` commands skip it.

```sh
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
```
