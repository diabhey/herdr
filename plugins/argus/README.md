# argus

Open Argus in herdr to see which coding session needs you next. Each session has a desk. Its agents stand beside it. A floor is a subscription: the sessions on it run under its account.

For example, the storefront session below has a question. Press `Enter` to answer it in its terminal. Use the office key to come back, then press `Tab` to see why the API session wants to run Docker.

```text
 argus    1 Office    2 Server room    3 Board room
 ┌ $  Board room ─────────────────── $12.40 today ┐
 │    ▂▅▁▃█▂▁▄▆▂▃▇                                │
 ├ 1  Work ───────────────────────────────────────┤
 │    storefront     gradebook       api          │
 │    ◌ waiting      ∿ 2 agents      ▤ at door    │
 ├ G  Personal ───────────────────────────────────┤
 │    notes          site                         │
 │    ∿ working      ✓ pnpm test                  │
 ├ B  Server room ──────────────────────── 6/8 up ┤
 │    ▤ api · docker compose up -d postgres       │
 └────────────────────────────────────────────────┘
 5 sessions   ◌ 1 waiting on you   ▤ 1 at the door
 ▸ storefront   fix the returns flow
 ⏎ inspect   n new session   tab next waiting   l list
```

Press `l` for the session card, checks, agents and door requests, including requests from other panes. Press `h` for transcripts and past sessions. The board room shows usage at API list prices and any income you recorded.

## House rules

1. **You manage sessions.** A session is one harness in one folder under one account, working on one task. It may start as many agents as it wants. They show beside its desk, and you steer the session, not them.
2. **The subscription decides the floor.** A session sits on the floor that has the account it is signed in to. The folder decides where a new session starts. A floor can only start a harness it has a subscription for, so the office never starts a work folder under your personal account.
3. **Sessions don't chat.** A session speaks up in three cases. It has a question for you, it is done, or it wants into the server room. Each one plays a sound and moves the session to the top. Nothing else does.
4. **Done means it ran.** Next to "done" the list shows which checks the session ran since you last asked it for something, and how they came out. A session that edited files and ran nothing says so.
5. **Sessions ask before changing infrastructure.** The server room covers the tools you list. A grant applies to the session across all those tools. Use a sandbox runner when the harness needs enforced limits.
6. **You answer.** The office lets nobody into the server room on its own, and it ends no session on its own.
7. **Closing the office stops nothing.** Sessions run in herdr panes on the herdr server. They keep going until they finish or you end them.
8. **Nothing is scored.** There is no cash, shop, level, trophy, sync score, streak or token budget.
9. **Money is counted.** The board room shows what the sessions spent, priced at API list prices, and what you recorded as made. Spend it can't read or price is named on the screen and is never shown as zero.

## Install

```sh
herdr plugin install diabhey/herdr/plugins/argus
```

The install runs `cargo build --release --locked`, so you need a Rust toolchain. For local work, link the checkout instead. `run.sh` rebuilds on every open, so a linked plugin always runs the current source.

```sh
herdr plugin link ~/code/herdr/plugins/argus
```

The `argus` commands in this file are the plugin's own binary. To run them from a shell, put it on your `PATH`:

```sh
ln -s ~/code/herdr/plugins/argus/target/release/argus ~/.local/bin/argus
```

## Open it

Bind the entry points in `~/.config/herdr/config.toml`:

```toml
[[keys.command]]
key = "prefix+shift+o"
type = "plugin_action"
command = "argus.office"
description = "office"

[[keys.command]]
key = "prefix+a"
type = "plugin_action"
command = "argus.board"
description = "argus"

[[keys.command]]
key = "prefix+d"
type = "plugin_action"
command = "argus.docker"
description = "argus docker"

[[keys.command]]
key = "prefix+m"
type = "plugin_action"
command = "argus.boardroom"
description = "argus board room"
```

`argus.office`, `argus.docker` and `argus.boardroom` show the one pinned argus, on the Office, Server room or Board room screen. There is only ever one. When argus is already running these bring it back from any space and switch it to that screen. Otherwise argus starts in a space of its own called `argus`. `argus.board` opens the office in a popup that closes when you inspect a session.

The office binding is also the way back. Press `i` in the office to go into a session's terminal, read it, answer it, steer it. Press the office key and you are back in the office.

The key always ends in the office, however often you press it. The office remembers the terminal the key was pressed in, and `Esc` in the office, with nothing else open, takes you back to that terminal. In the pinned office, `q` also goes back. Use `Ctrl+C` to close it. The quick peek popup closes with `q` or when you inspect a session.

### Make the office home

The office opens when herdr starts. A startup hook brings up the pinned argus in its space and focuses it, so the building is the first thing on screen. To turn that off, create an empty file called `no-home` in the plugin config directory.

To give the office the whole window, hide herdr's sidebar and tab bar in `~/.config/herdr/config.toml`:

```toml
[ui]
sidebar_start_collapsed = true
sidebar_collapsed_mode = "hidden"
hide_tab_bar_when_single_tab = true
```

This hides the sidebar in every space, not only in the office. `prefix+b` brings it back, and herdr remembers a toggle you made by hand over what the config says.

A key that needs no prefix makes the way back one keystroke from any terminal:

```toml
[[keys.command]]
key = "ctrl+alt+o"
type = "plugin_action"
command = "argus.office"
description = "office"
```

## The building file

`building.toml` in the plugin config directory describes the building. `building.example.toml` in this folder is a commented starting point.

```sh
cp building.example.toml "$(herdr plugin config-dir argus)/building.toml"
```

```toml
name = "HQ"

[[floors]]
id = "personal"
name = "Personal"
roots = ["~/code"]
harnesses = ["claude", "codex"]

[[floors]]
id = "work"
name = "Work"
roots = ["~/work"]
harnesses = ["claude-work", "cursor"]

[[harnesses]]
id = "claude"
account = "you@example.com"

[[harnesses]]
id = "claude-work"
kind = "claude"
account = "you@work.example"
env = { CLAUDE_CONFIG_DIR = "~/.claude-work" }

[[harnesses]]
id = "codex"

[[harnesses]]
id = "cursor"
```

Floors run bottom to top, so the first one is the ground floor. A session is on the floor that lists a harness with the account it is signed in to:

1. Argus finds the folder the session keeps its sign-in in. That is `CLAUDE_CONFIG_DIR` or `CODEX_HOME` from the session's own environment, or else `~/.claude` or `~/.codex`.
2. It reads the address signed in there and looks for a floor with a harness whose `account` is that address.
3. When the address can't be read, as with Cursor, the floor is the one that lists a harness using the same folder.
4. When several floors have the account, the floor of the session's folder wins if it is one of them. If it isn't, the only floor with that account for that harness does. In every other case the folder decides: the floor whose root is the deepest folder above it. A folder under no root lands on the first floor without roots, or on the ground floor when every floor has roots.

So write the address you sign in with as `account`. If you sign in to another account, its sessions move to that account's floor within a few seconds. The floor's card, the launcher and `argus building` then say `signed in as … not …`. Argus reads only the address, keeps it in `signins.json` in the plugin's state directory, and sends it nowhere.

The file can live somewhere else, such as a private dotfiles repo. Point the office at it:

```sh
argus load ~/dotfiles/building.toml   # check the file, then use it
argus load --default                  # back to building.toml in the config directory
argus building                        # print the building in force
```

`L` in the office does the same from a prompt. A running office reads the file again within two seconds of a change.

The file holds account names and private paths. Keep it out of this repository. `.gitignore` here already skips `building.toml` and `*.local.toml`.

Without a file the building is one ground floor that takes every folder, with every harness argus finds on your `PATH`. Claude Code gets one harness per account folder, `~/.claude` and each `~/.claude-<name>`.

Argus warns about unfamiliar top-level keys, skips those settings and loads the rest. Older copies need one upgrade to gain this behavior. Unknown keys in a floor, harness or server-room rule still stop launches.

If the file doesn't parse, the office says so and keeps running on the building it had. It starts nothing until the file reads again. The built-in floors could put a session under the wrong account, and that is worse than not starting one.

| Key | In | What it does |
| --- | --- | --- |
| `name` | top level | The building's name |
| `avatar` | top level | The name on the tag over your figure as it walks the office. Defaults to `you` |
| `brands` | top level | Names to hang as signs in the lobby (the ground floor's wall) and the board room. A string, or `{ name = "example.com", color = "#ff5c8a" }` |
| `id`, `name` | `[[floors]]` | The floor. Ids are lowercase letters, digits and dashes |
| `roots` | `[[floors]]` | Folders whose new sessions start on the floor. They also decide between floors that share an account |
| `harnesses` | `[[floors]]` | Harness ids the floor can start. Leave it out for all of them |
| `done_sound`, `request_sound` | `[[floors]]` | Sounds for this floor |
| `server_room` | `[[floors]]`, `[[personas]]` | `ask`, `allow` or `deny` for this floor or persona |
| `kind` | `[[harnesses]]` | What herdr calls the agent. Defaults to the id |
| `account` | `[[harnesses]]` | The address you sign in with. It puts sessions on their floor and shows in the launcher. Never sent anywhere |
| `plan` | `[[harnesses]]` | The plan's name, shown in the launcher |
| `monthly` | `[[harnesses]]` | What the plan costs a month in USD. The board room adds these up |
| `command` | `[[harnesses]]` | Program and arguments. Known kinds have a default |
| `env` | `[[harnesses]]` | Environment that selects the account |
| `prompt` | `[[harnesses]]` | `argument`, a flag such as `-m`, or `typed` |
| `model`, `input`, `output` | `[[prices]]` | USD per million tokens for a model the built-in list lacks, or one you pay another price for |
| `cache_read`, `cache_write`, `cache_write_1h` | `[[prices]]` | Cache prices. Left out, they are a tenth of `input`, 1.25 times it and twice it |

## The Office screen

The building fills the screen, drawn in half-block pixels, two to a terminal cell. It descends from [Agent Office](https://github.com/sdirkse/herdr-agent-office) by Stefan Dirkse (MIT, see `src/office/LICENSE-agent-office`). Three lines under it say how many sessions there are and who is waiting, show the selected session as one row, and hold prompts and key hints. `l` puts the session list beside the building, and `h` does too when it opens transcripts.

Every floor is a strip, the ground floor lowest. The floors share the height there is. The server room is the basement under them and stays in view whatever you select. Your saved remote machines stand at its far end, each a cabinet with its name, how many sessions run there, and a red light when it stops answering. The Server room screen lists them on its first line. Each saved machine also has a level of its own under the server room, marked `U1`, `U2` and so on, with a desk for each of its sessions and a free desk marked `+ ssh terminal`. Walk down to it and press `Enter` at the lift, or `n` from anywhere on the level, to open `ssh` to that machine in a new tab. A level with nothing running is drawn with the building only when the pane has rows left over after the floors and the board room. Otherwise the server room says how many levels are hidden, and the level takes the pane when you walk down to it. The board room sits on top when the pane is tall enough for it and for every floor. Its wall screen has a bar for each of the last 14 days, today's in rose, and the bar pulses while a session is working. Click the room or press `b` for the Board room screen.

| You see | It means |
| --- | --- |
| Typing, code scrolling up the laptop | Working |
| Standing and waving under a blinking `!` | Waiting on you |
| Standing under a blinking `▤` | Waiting at the server-room door |
| Seated, a `✓` over the desk | Done, with output you haven't read |
| Seated, the laptop dark | Idle |
| Small figures beside the desk | The agents the session has at work |
| A light running along the rail above them | An agent is writing right now |
| An empty desk marked `+ new session` | Click it, or press `n` |

Shirts follow the harness: Claude orange, Codex green, Cursor blue, Gemini purple, Copilot violet, opencode amber. Desks keep their order by pane, so nobody moves when their status changes. Click a desk to select its session and click it again to inspect it.

Each arrow key moves the way it points. `←` and `→` go to the desk on that side. `↑` and `↓` go to the desk in the row above or below, and from the top or bottom row to the next floor, where you arrive in the column you left. A row shorter than the one you left ends at its last desk. `→` past a row's last desk is the lift, and from the lift `↑` and `↓` ride to the lift on the next floor. Your character walks to wherever the selection goes. Press `Enter` to inspect the session there.

To walk at your own pace, hold `Shift` with the arrows. Walk along the aisle in front of the desks. On a floor with several rows, the gap beside each desk and the passage at the right connect them. The highlight follows the desk you approach.

The stairs sit beside the lift when space permits. Press `<` to go down or `>` to go up, from any row. In a short pane, go down past the server room to bring one remote level into view. Return to a local floor before starting a new session. On a machine's level `n` opens a terminal there.

`z` opens the selected floor to fill the screen. Each desk then has room under it for what the session was asked and what each of its agents is for. An agent that is writing right now is lit. `Esc` goes back to the whole building.

### Colours

The office uses one palette, heartbyte: plum rooms, blush text and rose for whatever needs you. Session states share one family. A working session is pale rose, a finished one blush, and one waiting on you the strongest rose, which is also the colour of the selection. herdr's `heartbyte` theme uses the same colours, so the office and the rest of the window match:

```toml
[theme]
name = "heartbyte"
```

Three things keep their own colours because the colour carries the meaning: the rack lights in the server room, the harness shirts, and money up or down in the board room. The palette is made for a dark terminal background.

### The session list

The list is hidden until you press `l`. It groups sessions by floor, the top floor first. Inside a floor the session that needs you most comes first: a question or a knock at the door, then done with output you haven't read, then working, then idle. Until you move the selection it follows the session that has waited longest, so opening argus and pressing Enter takes you to it.

Each row is the name under the desk, then, dimmed, the last thing you asked the session. A session that waits on you shows what it said instead, in quotes: its last question, or the last line of its reply. The name is the tab's when you named the tab, else the workspace's, else the folder's. On the right are the facts that matter before the state: `▤ inside` when the session holds server-room access, how many agents it has at work, once it is done its checks, and what it spent today. The header says what the building spent today and each floor's heading says what that floor spent.

Under the list is the selection in more detail. For a session that is its folder, harness and account, what it was asked, how its last reply ended, the checks it ran, what it spent today and over the last 365 days, where it stands at the door, and every agent it started with what the agent is for. For a floor it is the floor's folders, harnesses and door rule.

Sessions on your saved SSH machines get a section per machine, but only while the machine has sessions. Add one with `herdr machine add <ssh-host>` and argus picks it up within ten seconds. A machine that stops answering keeps its last known sessions and its section says `unreachable, last known`. Use the lift below the server room to visit their desks. A machine with nothing running keeps its level, so you can open a terminal on it and start something.

A session you reach with `ssh` from a pane here runs on that host, so it sits with that host and not on a floor. Argus asks herdr what each session's pane is running, when the session shows up and every three seconds after. While that is `ssh` or `autossh`, the desk is on the level of the saved machine with that host or label, or on a level of the host's own when no saved machine matches. In the list it is in that machine's section, or under `<host> · over ssh` for a host that isn't saved. Through a jump host, as in `ssh -t jump ssh studio`, the last host counts.

- **Its name.** The desk goes by the title the far side set, or by the harness when there is none. The pane's workspace, tab and folder are this machine's and say nothing about it.
- **What works.** The pane is here, so `Enter` goes to it and `m` messages it. Suspend and resume it in its own terminal.
- **What isn't read.** Its transcript, checks and spend stay on that host. Argus doesn't read them and the board room doesn't count them. Its commands run on that host, so they don't come to this machine's server-room door.
- **What isn't recognized.** `ssh` counts when it is the pane's foreground job itself. Started through a wrapper such as `caffeinate` or `sshpass`, or reached with `mosh` or `docker exec`, the session still shows as a local one in the pane's folder.
- **Two sessions in one pane.** Argus goes by what the pane runs now. A local session you suspend moves to the host's level while you run `ssh` from its shell, and comes back when that ends.

| Key | Does |
| --- | --- |
| `←` `→` | The desk on that side. Past a row's last desk is the lift. In the server room they walk its aisle |
| `↑` `↓` | The desk in the row above or below. From the top or bottom row, the floor above or below. Under the ground floor is the server room, where `Enter` goes in, and then each remote machine's level |
| `[` `]` | The floor below or above, from any row |
| `<` / `>` | The same by the stairs |
| `Shift` + arrows | Walk freely. Approach a desk to select its session |
| `j` `k` / wheel | Select the next floor or session in list order. In a pane too narrow for the building, `↑` and `↓` do this too |
| `z` | Open the floor, or go back to the building |
| `i` / `Enter` / click a selected row | Inspect: go to the session's terminal. A session in a saved machine's herdr opens in a new tab. At the lift on a saved machine's level, an `ssh` terminal on it |
| `m` | Message the session from the office: type an answer, or press an option when it shows a choice |
| `n` | New session on this floor. On a saved machine's level, an `ssh` terminal on that machine in a new tab |
| `Tab` / `w` | Next session waiting on you |
| `!` | Open or close the Needs you card |
| `y` `x` | Let the session into the server room, or refuse it. `x` also takes back an answer |
| `p` | Suspend the session with Ctrl+Z |
| `r` | Bring it back with `fg` |
| `d` / `Delete` | End the session and close its pane, or move a past session to the Trash. A Claude Code session outside herdr ends and its terminal stays open. Asks first |
| `h` | Show transcripts and recent sessions, then every session, then neither |
| `c` | Show or hide closed panes |
| `X` | Clean up old sessions |
| `L` | Load a building file |
| `l` | Show or hide the session list beside the building |
| `?` | Show every key in the footer, or only the essentials |
| `D` / `2` | Server room screen |
| `b` / `3` | Board room screen |
| `Esc` | Leave an open floor or a search, then go back to the terminal the office was opened from |
| `q` | Go back in the pinned office. Close a popup or standalone office |
| `Ctrl+C` | Close the office. Sessions keep running |

Pause works with harnesses that support Ctrl+Z in a job-control shell. Resume runs `fg` when the shell is back at its prompt with a single stopped job, and clears any unfinished input at that prompt first. On another machine, resume needs bash or zsh in the pane, because the job check for other shells reads local processes.

### What needs you

When a session needs you, a card opens over the top right of the office. It shows one thing at a time: who is asking, how long they have waited, what they are asking about, and a button for each thing you can do. Click a button. Every button runs one fixed command, and nothing answers for you.

| The session | The card shows | Buttons |
| --- | --- | --- |
| Shows a numbered menu, such as an approval | The question as it is on the session's screen | One per answer. A click presses that number in the session |
| Shows a question without a numbered menu | The bottom of its screen | `Answer with keys`, which sends your next keys to it, as `m` does |
| Stands at the server-room door | The command it wants to run and its folder | `Let in`, `Refuse` |
| Finished a turn | How its last reply ended | `Reply`, which opens the message line |

Every card also has `Open terminal`, `Later` and, with more than one thing waiting, `Next`. Door requests and questions come first, longest wait first. Finished turns come after them. `Next` and `Tab` walk your character to the desk the card is about.

`Later` puts one thing off. It stays in the office and in the count, and the card moves on. `Esc` or the `✕` closes the card. A closed card leaves a button on the line under the building, such as `! 2 need you`. Click it or press `!` to open the card again, which also brings back what you put off. A card you closed stays closed until something new asks.

A menu becomes buttons only when it is the last numbered list on the session's screen, one of its lines carries the `❯` or `›` cursor that Claude Code and Codex draw, and no more than three lines follow it. A numbered plan with a `(y/n)` under it gets no buttons, because a click must never press a key on a guess. Before a click sends its number, argus reads the session's screen again. If the question or its answers changed, argus sends nothing and shows what is there now.

After a click the card says what it sent and offers no answers until the session shows a new menu or carries on. When the card changes what it shows, its buttons ignore clicks for a little over half a second, so the second click of a double click can't land on a button that was not there for the first. A menu with more answers than the pane has rows for gets no buttons either: use `Other keys`. In a pane under 42 columns or 14 rows the card is not drawn, and `!` says so.

A session in a saved machine's own herdr has `Open in a new tab` only, since its screen is on that machine. A reviewer in a review team gets no card once it has reported, because the lead reads its report. The lead's finished turn gets one.

### Answer from the office

You don't have to open a session's terminal to answer it. Select the session and press `m`.

- **It asked in words.** A box shows how its last reply ended, and the line under the building takes your answer. `Enter` sends it to the session as if you had typed it there. `Esc` drops it.
- **It shows a choice,** such as an approval with numbered options. The box shows the question as it is on the session's screen, and your next key goes straight to it: a digit or a letter, `Enter`, `Tab` or the arrows. `Esc` leaves without sending anything. The box closes when the session carries on.

The same key messages a session that is working or idle, so you can steer one without leaving the building. Messages go to panes on this machine, and that includes a session you reach over `ssh` from one. For a session in a saved machine's own herdr, `Enter` opens its terminal in a new tab.

Argus reads what a session said from its transcript and what a choice says from the bottom of its screen. It sends your answer through herdr and types nothing else.

### Start a session

`n` opens the launcher for the selected floor.

- **Folder.** Folders the floor's sessions are in come first, then recent ones, then every folder under the floor's roots. Type to narrow the list. For any other folder, browse: `→` opens the chosen folder, `←` goes up to the one above, and typing a path from `/` or `~` lists what is there as you type. A click chooses a folder and a second click opens it. While browsing, type a dot to see hidden folders. A folder of another floor moves the session to that floor, with that floor's harnesses. A folder under no root goes where such sessions sit.
- **Harness.** Only the floor's subscriptions, each with its account.
- **Persona.** Optional. A charter for one session, or a review team. See below.
- **Task.** Optional. One task, one session. Say what's wrong, what done looks like, and the command that proves it.

Enter opens a tab in the workspace that already works in that folder, or a new workspace named after the folder, and starts the harness there. With a task the session starts on it and you stay in the office. Without one argus takes you to the session so you can type.

Argus runs the harness's own program with the account's environment, through a small script that deletes itself as it starts. A shell function or alias called `claude` can't swap the account. For Claude Code without a `CLAUDE_CONFIG_DIR` of its own, argus unsets one inherited from the shell.

Sessions you start by hand show up in the office too, on the floor with their subscription.

### Sessions outside herdr

A Claude Code or Codex session you start in any other terminal has a desk too, within a few seconds: in a Ghostty tab, in VS Code's terminal, over an ssh login to this machine. The note under its desk says where it is, such as `─ idle · in Ghostty`. The list, the transcript, its agents, its checks and what it spent work as for any other session.

You can end a Claude Code session from here. Walk to its desk, press `d`, then `y`. It gets the same signal a shutdown sends and has ten seconds to finish. If it is still running after that, the office says so. One suspended with Ctrl+Z can't act on that signal, so it is killed. Its terminal stays open at the shell. `t` moves its transcript to the Trash too, unless another running session has it open. Codex you end in its own terminal: its turns run in a background server, which goes on when only the program in the terminal is ended.

You can't steer it, because its keys are in its own terminal. `Enter` and `m` say where it is, and its question shows on the card without buttons. To move a Claude Code session into herdr, end it and run the `claude --resume` line its card gives you, in a pane in the same folder.

- **Claude Code** keeps a file per running session in its config folder, and argus reads the state there. Argus looks in `~/.claude`, each `~/.claude-<name>`, and any other folder a running `claude` was started with. Transcripts are read from the first two only, so a session in any other folder has a desk without its last question and reply.
- **Codex** keeps no such file. Argus looks for `codex` programs with a terminal and takes the state from the newest transcript in the folder. A question on its screen can't be seen, so it shows as working. Two Codex sessions in one folder show the same state.
- **What isn't there.** Sessions started with another `HOME` than the office's, other harnesses, one-shot runs such as `codex exec`, and the desktop apps. No sound plays for a session outside herdr, and its commands don't come to the server-room door. On WSL these sessions aren't looked for, because reading another program's environment can hang there.

### Personas

A persona is a charter for one session: what it may touch, what counts as done, and when it must stop and ask. It is not a character. The built-in five are deliberately few, because fixed teams of specialists tend to do worse than one capable session that splits its own work.

| Persona | Charter | Harness arguments |
| --- | --- | --- |
| Builder | Owns one task end to end. Done means the change ran, with the command and its output shown. Three failed rounds on the same check and it stops | Harness default |
| Scout | Reads, searches and explains. Changes nothing. Answers with file and line | Claude: plan mode. Codex: read-only sandbox. Cursor: ask mode |
| Reviewer | Reviews a change it did not write. Counts its findings and marks each Important, Nit or Pre-existing, with file and line | Claude: plan mode. Codex: read-only sandbox. Cursor: plan mode |
| Verifier | Proves a change works by running it. Changes no product code. A flaky test is a finding | Harness default |
| Lead | Splits work too big for one context, hands the reading to its own agents on smaller models, keeps the edits and the decisions | Harness default |

Every persona is told that Docker sits behind the server-room door and that a refusal is final. Claude Code gets the charter as an appended system prompt. Other harnesses get it in front of the task.

Define your own under `[[personas]]` in the building file. They replace the built-in ones. `personas = []` turns personas off.

### Review teams

Review is the one job where several sessions beat one. A reader who did not write the code and looks for one kind of problem finds what a generalist skims past. So the office has one built-in team, and it only reads.

Pick **Security review team** in the launcher's Persona field, say what to review in Task, and press `Enter`. The harness has to be Claude Code.

| Reviewer | Looks at |
| --- | --- |
| `access` | Sign-in, sessions, permissions and tokens, and how secrets and personal data are stored, logged and sent |
| `input` | What untrusted input can reach: queries, commands, paths, templates, redirects and parsing |
| `deps` | Dependencies and their versions, configuration and defaults, cryptography, and the build and deploy files |

1. The three reviewers start together. Each is a session at its own desk, in a tab named after its part.
2. A reviewer ends its report with a count, such as `Findings: 2 Important, 1 Nit, 0 Pre-existing.` Only that line makes what it said a report. The line that counts sessions also counts the reviewers that are done: `security review of storefront 2/3`.
3. When every reviewer has reported, the office starts a fourth session in a tab named `lead` and hands it the reports. The lead merges them into one report and adds no findings of its own.
4. The office says when the review is ready and how many findings it has. Read the report at the lead's desk. Argus also saves it under `reviews/` in the plugin's state folder, one file per review, readable only by you.

One review is four sessions on your subscription. All four start in Claude's plan mode and are told not to edit files.

A reviewer whose turn ends without the findings line has not reported. It asked you something, was interrupted, or hit an error. It shows as waiting, like any session, and after twenty seconds the office says which one it is. Answer it with `m`: what it said before your answer stays part of its report. A reviewer whose tab you close is left out: the lead starts once the others have reported, and is told who left. If no reviewer reports, the review ends without a lead. The same goes for the lead: no findings line, no finished review.

The lead is handed everything a reviewer said, whole. A report longer than 12,000 characters keeps its end, where the findings are.

The office tab runs the review, so start one there and not in the popup. A review in progress carries on when the office restarts, and waits when herdr stops answering. A herdr restart ends its sessions: reviewers that had not reported by then are left out. A lead that is due while the building file doesn't load waits until it does.

The team needs Claude Code because herdr's Claude integration says which transcript each session writes. The four sessions share one folder, so nothing else tells their reports apart. If a reviewer has stopped and the office can't read its report, the office says so. Check the integration with `herdr integration status`.

### The server-room door

Argus puts a wrapper for each configured tool first on the session's `PATH`. The table shows how the default rules handle Docker. Argus also recognizes selected reads such as `kubectl get pods`, `terraform state list`, `aws ec2 describe-instances`, `az vm list` and `gcloud compute instances list`. The sign-in helpers kubectl runs for a cluster also pass: `aws eks get-token`, `az account get-access-token` and `gcloud config config-helper`. `terraform providers lock` and `mirror` write files, so they ask. An unfamiliar command asks for approval.

| The command | With the default rules |
| --- | --- |
| Only looks: `docker ps`, `docker logs`, `docker compose config` | Runs |
| Changes something: `docker run`, `docker compose up`, `docker rm` | Waits at the door |
| Anything argus doesn't recognise | Waits at the door |

A waiting session stands at its desk under a blinking `▤`, herdr shows a toast and plays the request sound, and the session goes to the top of the list. Select it and press `y` to let it in or `x` to refuse. Let in, the command runs at once and the session stays inside until it ends, or for `grant_minutes`. Refused, the command exits with a message that tells the agent to carry on without that tool and not to look for another way.

A command waits `wait_seconds`, 90 by default, then gives up with a message that tells the agent to say it is waiting and try again later. The request stays open in the office for half an hour, so you can answer after the fact.

```toml
[server_room]
access = "ask"      # ask, allow or deny
read_only = "allow" # commands that only look
grant_minutes = 0   # 0: until the session ends
wait_seconds = 90
tools = ["docker", "docker-compose", "podman", "nerdctl", "kubectl", "terraform", "aws", "az", "gcloud"]
```

A floor or a persona can set its own `server_room`. The floor is the one the session's desk is on, so its subscription picks the rule. When the session works in a folder of another floor and that floor's rule is stricter, the stricter one holds. To try the door before you enforce it, start with `access = "allow"`. Everything runs, and the log shows what would have had to ask.

```sh
argus gate                 # who is waiting, who is inside, who was refused
argus gate grant w1:p2     # answer from a shell
argus gate deny w1:p2
argus gate forget w1:p2    # take the answer back
argus gate log 50          # the last 50 tool calls and what the door did
```

Sessions you start by hand don't pass the door unless their shell has the stand-ins on its `PATH`. To put every herdr pane behind it, add this to your shell's startup file:

```sh
[ -n "$HERDR_ENV" ] && PATH="$HOME/.local/state/herdr/plugins/argus/gate/bin:$PATH"
```

`argus gate path` prints that folder if yours is somewhere else.

An explicit `tools` list replaces the defaults. An existing list of just Docker and Compose keeps that coverage until you edit it. A grant covers **all listed tools in that session**. Set `read_only = "ask"` to review reads too. If the pane ID is missing or Argus cannot read the rules or save a request, the wrapper stops the call. The infrastructure wrappers hide arguments in the approval prompt and log. Docker arguments can still appear there.

A wrapper only sees commands on its path. Absolute paths, SDK calls and other shells can skip it. To run new Argus sessions under an existing isolation policy, set `sandbox` in the same `[server_room]` table. For example, `sandbox = ["/opt/office/run-isolated", "--"]` tells Argus to pass the harness and its arguments to that executable. Supply your own runner and policy. Argus checks the executable before opening a new pane and never retries a refused launch outside the runner. Existing sessions keep their original environment.

### Sounds

herdr already plays a sound when a session is done and another when one is waiting, and `[ui.sound]` in herdr's config sets your own files. Argus adds sounds per floor, so you can hear which floor is calling:

```toml
[[floors]]
id = "work"
done_sound = "~/sounds/work-done.mp3"
request_sound = "~/sounds/work-ask.mp3"

[sounds]             # for floors that don't set their own
done = "~/sounds/done.mp3"
```

Argus plays them from its event hook, so they work while the office is shut. It stays quiet for the pane you are looking at. The floor is the one the session's desk is on. A session over ssh is on no floor, so it plays the `[sounds]` ones. herdr's own sounds still play, so to hear only the floors', set `enabled = false` under `[ui.sound]`.

### Transcripts

`h` adds transcripts. The screen splits, sessions on the left and the selected one's transcript on the right as it happens. It shows the conversation only until `f` adds tool calls and reasoning. Under the live sessions, "recent sessions" lists the last eight Claude, Codex and Cursor sessions from the past three days that no open pane is running. Press `h` again to list every session on disk, and once more to hide them. With a floor open, the list keeps to that floor's folders.

`>` is your prompt, `∴` the reasoning, `●` a tool call and `⎿` its result. A result that failed is marked `✗` in rose. A reply has no mark and sits indented under the prompt. Lines from a session's agents carry the agent's name, such as `[Explore]`.

| Key | Does |
| --- | --- |
| `f` | Show the conversation, everything, tool calls, or reasoning |
| `a` | Show every agent, the session itself, or one of its agents at a time |
| `e` | Expand: full reasoning, replies and tool output instead of the first lines |
| `/` | Search. Keeps only matching lines. `Enter` keeps the search, `Esc` clears it |
| `J` `K` / `PgUp` `PgDn` / wheel over it | Scroll. `F` goes back to following new lines |
| `S` | Save a digest and copy it to the clipboard |

The digest is markdown for picking a session up somewhere else, such as a fresh session after a crash: what you asked, the longest reasoning, the commands it ran, the files it changed, its errors, and where it left off. Argus saves it to `digests/` in the plugin state directory.

Where argus finds each transcript:

| Harness | Transcript | How argus matches a pane to it | Its agents |
| --- | --- | --- | --- |
| Claude Code | `~/.claude/projects/<folder>/<id>.jsonl` | Herdr reports the session id | `<id>/subagents/agent-*.jsonl`, each with a `.meta.json` saying what it is for and whether it finished |
| Codex | `~/.codex/sessions/YYYY/MM/DD/rollout-*.jsonl` | The newest session started in the pane's folder | Inside the session's own file, so the office shows none |
| Cursor | `~/.cursor/projects/<folder>/agent-transcripts/<id>/<id>.jsonl` | The newest transcript for the pane's folder | `subagents/*.jsonl` beside it. Done once quiet for 90 seconds |

If you run Claude with more than one account through `CLAUDE_CONFIG_DIR`, argus also reads every `~/.claude-<name>/projects` folder, plus `CLAUDE_CONFIG_DIR` itself when it's set. Those sessions show as `claude <name>`, so a session from `~/.claude-work` reads `claude work`. A `~/.claude-<name>` folder without a `projects` folder directly inside it, like a backup, is skipped.

Two Codex or Cursor panes in the same folder both show the newest session there, because neither tells herdr which session a pane runs. Codex rollouts can reach hundreds of megabytes, so for a file over 16 MB argus reads the last 16 MB and says so. Cursor stamps only your prompts, so its tool calls show the time of the prompt they answer, and its transcripts don't include tool results. That is why a Cursor session's checks show as run, never as passed.

### Checks

Add `checks = ["just verify", "pnpm smoke"]` before the first table in the building file to recognize your own checks. Argus reads the commands from transcripts. It never runs them for you.

The checks beside "done" come from the transcript. Argus looks at what the session ran since your last ask that says something, so `yes` and `continue` don't reset it. It knows the common test, build and lint commands: `cargo test`, `pytest`, `npm test`, `go test`, `tsc`, `just check` and their relatives. The full list is in `src/sessions/evidence.rs`.

It states what ran. It can't tell you the work is right. Read `3 edits, no checks` as the session to look at before you trust it.

### Cleaning up

Transcripts pile up. My Codex sessions alone came to 1.4 GB. `d` on a past session moves its files to the Trash after you confirm. `X` offers three ages, 7, 30 and 90 days, each with how many sessions are older and their size, so you see what goes before anything moves. Pick one and confirm.

Argus moves files to the Trash (`~/.Trash` on macOS, `~/.local/share/Trash/files` elsewhere) and deletes nothing, so you can put a session back. It never touches a session an open pane is running, and it only moves files under `~/.claude/projects` (and the other Claude profiles' `projects` folders), `~/.codex/sessions` and `~/.cursor/projects`. For Claude that's the `.jsonl` and its folder of agents, and for Cursor the session's whole folder. Age is when the transcript was last written. A Claude session in the Trash can't be resumed with `claude --resume` until you move it back.

The same reader works from a shell:

```sh
argus sessions --days 7     # every session, newest first
argus digest 6a0879ae       # a session's digest, by id or its first characters
```

## The Server room screen

Press `R` at the top level to check Docker on enabled SSH machines. The header shows running and total container counts from that check. The controls below still act on the local Docker context.

Click a machine on that line to open `ssh` to it in a new tab. From the office, walk down to the machine's level and press `Enter` at the lift, or `n`. The tab opens in the office's own space and is named after the machine. It is an ordinary tab, so `ssh` asks for a password there when it needs one, and you close it like any other. A host you only reach from a pane's `ssh`, without saving it, has a level but no terminal to open, because its name doesn't say which user or port reaches it. Save it with `herdr machine add`.

To work on a remote session, select its underground desk and press `Enter`. Argus checks the session identity and opens a new tab that attaches to its terminal over SSH, so the office stays where it is. Switch away or close the tab as you would any other. To detach and keep the tab, press `Ctrl+B` twice, then `q`. The first `Ctrl+B` belongs to your own herdr, and the second reaches the remote terminal. This needs `herdr` on the remote path. Argus types the `ssh` line into the new tab's shell, so it opens nothing when the machine's target, its session or the terminal's id has characters other than letters, digits and `._:@-`. A target may also have `[]/%`.

The screen is the Docker workspace, and its Live map is the server room at full size: a rack for every container in the map's scope, grouped by Compose project. A running container's lights blink green, faster the more CPU it uses, with a blue flicker for activity. A paused one glows amber, a restarting one flashes amber, and a stopped one shows a single red light. Under each rack are the container's name, its CPU or state, and the port it serves when something is connected to it. A handful of containers in a big pane get the room drawn twice as large. Click a rack to select that container. The wheel scrolls a room taller than the pane, and `v` swaps the room for the text list of endpoints.

Every connection the map finds is a cable: up out of the rack, along its own lane in the tray under the ceiling, and down into the container it talks to, or up to the host switch or the internet uplink on the wall. Cables into one container share a colour. A cable carrying traffic is bright, with packets running along it. An open but quiet one is dimmer, and one that has closed is a grey dashed line.

From the Office screen you see the same room as the basement strip. Argus reads the containers and their load every six seconds while another screen is showing, and says so in the office when a running container stops. An engine it can't reach shows as `docker unreachable` with the reason, never as an empty room.

Containers, Compose projects, images, volumes and networks sit in stacked panels on the left. The right side shows the selection: overview, logs, stats, processes, environment, config, or the live map. Press `?` there for every key. `Esc` steps back until nothing is open, then returns to the office. `1` goes straight back.

Each Compose project lists its services under it. Select a service to read its logs, graph it, or act on it: restart, rebuild (`up --build`), force recreate, pull, pause, stop, kill, remove, or open a shell. These run `docker compose <verb> <service>`, so Compose rules still apply. `up` starts the services it depends on, and restarting a service also restarts dependents that set `restart: true`. A service with replicas sums them.

`Enter` opens the Actions menu for the selection. Every action has a key shown next to it, so `Enter` then `r` restarts. Anything that stops, replaces or deletes something asks first and shows the exact docker command.

| Key | Does |
| --- | --- |
| `g` `s` `t` | Logs, stats graphs, processes (`docker top`) |
| `i` `E` | Config, environment |
| `e` | Shell into a running container or service |
| `b` | Bulk actions on every listed row. Filter with `/` first to narrow them, e.g. `/shop` then `b` `x` stops every running shop container |
| `X` | Prune stopped containers, images, volumes, networks or build cache, with how much each frees |

What you do on this screen is you, so it doesn't pass the door.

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

## The Board room screen

The board room shows money and nothing else. The room is on top. Its big wall screen charts what was spent on each of the last 30 days, each bar split by floor, and today's bar pulses while a session is working. Beside it one screen has the totals for today, seven days and thirty, and says how the chosen period compares with the one before it. The last screen is for money made. Under the room the same dollars are listed by project, by session and by model, biggest first.

The top line picks the scope, the whole building or one floor, and shows what each spent in the period. A project is the git repository a session's folder is in. A worktree counts under the repository it came from.

| Key | Does |
| --- | --- |
| `[` `]` / `←` `→` | The building, then each floor |
| `p` / `Tab` | Today, 7 days, 30 days |
| `t` `w` `m` | Today, 7 days or 30 days directly |
| `i` | Enter income for today in the selected scope. Save with `Enter` or cancel with `Esc`. |
| `1` / `Esc` | Back to the office |
| `2` | Server room screen |
| `q` | Return to the pinned office or close a popup or standalone window |

### Where the dollars come from

Argus reads the token usage each harness writes to its transcripts and prices it at API list prices. A subscription bills a flat fee, so these dollars are what the usage would cost on the API. They are not your invoice. They do put sessions, projects and floors on one scale. Only transcripts on this machine are read, so a session on another machine is not counted, whether it is in a saved machine's herdr or over `ssh` from a pane here. Set `monthly` on a harness and the board room also says what your plans cost.

| Harness | What argus reads | What counts |
| --- | --- | --- |
| Claude Code | Each reply's usage, in the session's transcript and in each of its agents' | Every reply once. A resumed session's transcript repeats earlier replies, and those aren't billed again |
| Codex | The running token totals it logs | What the total grew by |
| Cursor | Timestamped assistant replies with a model and explicit token usage | Sessions without usage appear in the missing count |

The board compares 30 days of priced usage with the plans in the selected scope. Put `budget_30d = 250` before the first table in the building file to show a warning when the whole office reaches $250 over 30 days. The warning leaves sessions running.

Argus uses recorded Codex fast and priority tiers and counts web searches reported in Claude usage. Set `fast_input` and `fast_output` together in a model's price table. Set `search_usd` to the cost of one search. Missing rates appear separately, so check the warnings before relying on totals. When a copied reply identifies an available original session, Argus credits that session. Otherwise it keeps the first copy it counted.

The built-in Claude and GPT prices date from 2026-12-11. After 90 days, the Board room and `argus spend` remind you to check the rates. A model that isn't on the list has no price. Its tokens show as `no price`, stay out of the totals, and the screen names the model. Give it a price in the building file:

```toml
[[prices]]
model = "some-new-model"
input = 3.00     # USD per million tokens
output = 15.00
```

A price for a model that is on the list replaces the listed one. The building file has no key for the long-prompt rates, so the listed ones stay. So do the listed fast rates when you leave `fast_input` and `fast_output` out.

A session's dollars are on the floor whose account was signed in when it last wrote. Argus records sign-ins from 0.15 on. For anything older, the `account` in the building file decides.

Argus keeps 365 days of usage by session in `spend.json`. A new price applies to the stored counts. On upgrade, Argus checks existing Codex transcripts for service tiers again. Older Claude totals stay in the ledger. A ledger from before 0.8 kept 62 days. On its first pass, 0.8 reads the Claude transcripts still on disk again and adds the older replies back, each once. Only newly read replies contribute search counts.

`argus spend` prints the same numbers in a shell:

```sh
argus spend              # the last 7 days
argus spend --days 30    # or --days 1
```

### Money made

Press `i` in the board room to record today's income in USD. Use a negative amount for a refund. Select a floor first to credit that floor. To add a note or use a different date, edit `income.toml` in the plugin config directory.

```toml
[[income]]
date = "2026-12-01"
amount = 1200
floor = "work"        # optional, a floor's id
note = "Invoice 12"   # optional
```

The Made screen then shows the total for the chosen period and scope, and the net against what was spent. Without the file the screen stays dark and says nothing is recorded. It never shows a zero it didn't read. A file that doesn't parse is said in red. Keep this file out of any public repository, the same as the building file.

### The sidebar figure

The office row in herdr's sidebar shows today's usage at API list prices, rounded to the nearest cent. herdr reads it from `spent_today` in `office.json` in the plugin state directory. Argus writes the same amount as `cash` too, because a herdr client from before the rename reads that name. If the idle game argus used to be left a save in the plugin state directory, argus keeps it as `office-game-save.json`.

## History

An event hook appends every session status change to a journal in the plugin state directory, so the office knows how long a status has held even while argus was closed.

For a standup or a script, print which sessions worked and which waited:

```sh
argus summary --hours 8 --journal ~/.local/state/herdr/plugins/argus/journal.jsonl
```

Inside a plugin pane `--journal` defaults to `$HERDR_PLUGIN_STATE_DIR/journal.jsonl`.

## Where the rules come from

Most of the house rules follow what Anthropic's developers wrote up on [claude.dev](https://claude.dev/) between October and December 2026.

- [How the Claude Code team thinks about verification](https://claude.dev/blog/how-the-claude-code-team-thinks-about-verification/) is behind "done means it ran", the three-rounds limit in the Builder's charter, and starting a new gate in a mode that only logs.
- [How the Claude Code team does code review](https://claude.dev/blog/solving-code-review-at-anthropic/) is behind the Reviewer's charter: fresh context, a count first, Important, Nit or Pre-existing, file and line as evidence. Its line "an agent's approval never counts as a person's" is rule 6.
- [Unhobbling agent harnesses](https://claude.dev/blog/unhobbling-agent-harnesses/) is why there are five personas and not fifteen, why their briefs give a goal and a stopping point and no step lists, and why none of them shouts in capitals.
- [Safely scaling multi-agent teams](https://claude.dev/blog/safely-scaling-multi-agent-teams-with-fable-5-2/) is behind logging every Docker call against the session that made it, and behind agents that coordinate through their work and not through chatter.
- [Building effective agent automations](https://claude.dev/blog/building-effective-agent-automations/) gave "report a failed read as unreadable, never as a quiet day". That is why an unreachable Docker engine is not drawn as an empty room, why a building file that doesn't parse stops new sessions, and why the board room names the spend it couldn't read or price.
- [Claude Code in the cloud](https://claude.dev/blog/claude-code-in-the-cloud/) gave "one task, one session" and the launcher's hint about what a task should say.
- [Getting started with Claude Code mods](https://claude.dev/blog/getting-started-with-claude-code-mods/) is where "a safety net, not a permission system" comes from. The door says the same about itself.

## Layout

| Path | What it does |
| --- | --- |
| `herdr-plugin.toml` | Panes, actions, the startup hook and event hooks herdr registers |
| `building.example.toml` | A commented building file to copy |
| `run.sh` | Builds if needed, then runs `target/release/argus` |
| `open-pane.sh` | Action that opens the pane with the same name. `home` is what the startup hook runs |
| `record.sh` | Event hook for `pane.agent_status_changed`, `pane.moved` and `pane.closed`. Appends one JSON line with a timestamp and the server socket, then runs `argus hook`. Rotates at 1 MiB, keeping one old file. A `mkdir` lock covers the size check, rotation and append, because hooks run concurrently |
| `src/main.rs` | Session launching and shared state |
| `src/cli.rs` | Command parsing and shell reports |
| `src/app.rs` | Input, screen changes and terminal setup |
| `src/stop.rs` | Stopping without a key: on a signal, or when the terminal is gone |
| `src/pollers.rs` | Background updates from herdr, saved machines, transcripts and the spend ledger |
| `src/accounts.rs` | Which sign-in folder a session uses, who is signed in there, and since when |
| `src/outside.rs`, `src/process.rs` | Sessions in terminals herdr doesn't have, and what the system says about running programs |
| `src/reviews.rs` | Review teams at work: which reviewers have reported, when the lead starts, and where the merged report is kept |
| `src/building/` | The building file. `mod.rs` reads and checks it and follows it as it changes, `defaults.rs` is the built-in building, personas and review team, `launch.rs` writes the script a new session runs |
| `src/office/` | The building's picture. `mod.rs` stacks the floors and records click targets, `floor.rs` is a floor's plan, `paint.rs` draws a floor, `basement.rs` the server-room strip, `boardroom.rs` the board room on top of the building and at full size, `launch.rs` the new-session dialog, `canvas.rs` the half-block canvas |
| `src/office/server_room.rs` | The server room at full size: racks laid out by project, their lights, and which rack a click hit |
| `src/boardroom/` | The Board room screen. `report.rs` adds the ledger up by day, floor, project, session and model, `income.rs` reads `income.toml`, `mod.rs` draws the screen and handles its keys |
| `src/board/` | The session list. `mod.rs` builds it and handles keys, `view.rs` draws it, `trace.rs` lays out a transcript, `model.rs` is timeline math, `journal.rs` reads the journal, `host.rs` talks to herdr and saved machines. `tray.rs` keeps what is waiting on you and reads a menu off a screen, and `tray_view.rs` draws the Needs you card |
| `src/sessions/` | Transcripts. `catalog.rs` finds Claude, Codex and Cursor sessions from each file's first and last few hundred kilobytes, `parse.rs` turns their lines into events and follows a file as it grows, `team.rs` reads which agents a session started, `evidence.rs` which checks it ran, `digest.rs` writes the markdown hand-off, `spend.rs` keeps the spend ledger and the price list |
| `src/gate/` | The server-room door. `mod.rs` keeps requests, grants and the log as files, `classify.rs` tells looking from changing, `run.rs` is what the `docker` stand-in runs |
| `src/workspace.rs` | The Docker workspace and its forms |
| `src/docker/` | Inventory, actions, network map. `stats.rs` samples usage for the graphs, `logs.rs` holds the log options, `menus.rs` the prune and bulk menus, `custom.rs` reads `commands.toml`. Ported from LazyDocker, see `LAZYDOCKER-LICENSE` |

Argus polls herdr once a second on its own thread. That thread also asks herdr for each session's foreground job, when the session shows up and every third poll after, to tell a session over ssh from a local one. A look takes about 4 ms. Every third poll it also lists this machine's programs with `ps` to find sessions outside herdr, which takes about 40 ms, and every fifth it reads who is signed in. Each saved SSH machine gets a thread too, polling every three seconds, so a slow link only delays that machine. Another thread looks for new transcripts every five seconds and reads what they gained into the spend ledger. A scan stats every file and rereads only the ones that grew, which takes about 4 ms for 300 sessions once the first scan is done. A fourth reads which agents each live session has started, every two seconds, by listing the folder beside its transcript. The open transcript has a reader thread of its own that parses only appended lines, so a busy session costs what it writes.

Pane ids repeat across herdr servers, so the list and the door key every pane by its server socket as well as its id. Herdr reuses a pane id after its pane closes, so a pane that closes gives up its place at the door, and a session that later gets the same id starts with a clean slate.

This crate declares its own empty `[workspace]`, so herdr's root `cargo` commands skip it.

```sh
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
cargo test --locked print_board -- --ignored --nocapture       # the session list with sample data
cargo test --locked print_live_board -- --ignored --nocapture  # the same with this machine's sessions
python3 tools/test_hooks.py
python3 tools/smoke_restart.py  # disposable named server, requires local sockets
cargo run --locked -- office-snapshot /tmp/office.json underground
uv run tools/cells2png.py /tmp/office.json /tmp/office.png
```

The snapshot command uses demo sessions and a fixed clock. It never needs a running server. Choose a view from `building`, `desk`, `walking`, `stairs`, `lift`, `brands`, `basement`, `cabinets`, `underground`, `short`, `list`, `floor`, `launcher`, `transcript`, `needs-choice`, `needs-door`, `needs-report`, `server` or `boardroom`. The three `needs` views show the Needs you card. The `server` view shows the Docker map. The PNG tool uses Pillow. Pass `--font PATH` for a different monospace font.

To look at what a running client drew, read its pane with colours and turn that into a picture. This one needs no libraries:

```sh
herdr pane read <pane> --source visible --format ansi > /tmp/screen.ansi
python3 tools/ansi2png.py /tmp/screen.ansi /tmp/screen.png
```
