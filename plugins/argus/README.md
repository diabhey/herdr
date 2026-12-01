# argus

A herdr plugin for Docker. It's a Rust rewrite of my LazyDocker fork: it lists containers, Compose projects, images, volumes and networks, and draws a live map of which containers talk to which.

It used to be a standalone TUI that also ran agents. Herdr already does workspaces, agents, detach and remote machines, so this plugin only does Docker.

## Install

```sh
herdr plugin install diabhey/herdr/plugins/argus
```

The install runs `cargo build --release --locked`, so you need a Rust toolchain. For local work, link the checkout instead. `run.sh` rebuilds on every pane open, which means a linked plugin always runs the current source.

```sh
herdr plugin link ~/code/diabhey/herdr/plugins/argus
```

## Use

`argus.docker` opens the workspace in a new tab named `argus`. Run it with `herdr plugin action invoke argus.docker`, or bind a key in `~/.config/herdr/config.toml`:

```toml
[[keys.command]]
key = "prefix+d"
type = "plugin_action"
command = "argus.docker"
description = "docker"
```

Press `?` inside the Docker pane for its keys. `q` closes it.

## Layout

| Path | What it does |
| --- | --- |
| `herdr-plugin.toml` | Panes and actions herdr registers |
| `run.sh` | Builds if needed, then runs `target/release/argus` |
| `open-pane.sh` | Action that opens the pane with the same name |
| `src/main.rs` | Terminal setup, keyboard and mouse dispatch |
| `src/docker/` | Inventory, actions, network map. Ported from LazyDocker, see `LAZYDOCKER-LICENSE` |
| `src/form.rs` | Run, Up, Pull and Create forms |

This crate declares its own empty `[workspace]`, so herdr's root `cargo` commands skip it.

```sh
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
```
