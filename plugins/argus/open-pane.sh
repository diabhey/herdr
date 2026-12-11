#!/bin/sh
# Plugin action → show argus.
#
#   board          A quick-look popup that closes once you inspect a session.
#   office, docker, boardroom
#                  The one pinned argus, on that screen. A running argus is
#                  brought back instead of opening another tab; without one,
#                  argus starts in a space of its own called "argus".
#   home           What herdr runs when it starts: the office, unless a file
#                  called `no-home` is in the plugin config folder.
set -eu
herdr="${HERDR_BIN_PATH:-herdr}"
screen="$1"

if [ "$screen" = home ]; then
    if [ -e "${HERDR_PLUGIN_CONFIG_DIR:-/nonexistent}/no-home" ]; then
        exit 0
    fi
    screen=office
fi

if [ "$screen" = board ]; then
    "$herdr" plugin pane open --plugin "$HERDR_PLUGIN_ID" --entrypoint board
    exit 0
fi

state="${HERDR_PLUGIN_STATE_DIR:?}"
lock="$state/office.pid"

# The running argus: the pane its office lock names, else any argus tab pane
# (one started before argus wrote its pane id).
running=""
if [ -f "$lock" ]; then
    pid=$(sed -n 1p "$lock")
    pane=$(sed -n 2p "$lock")
    if [ -n "$pid" ] && [ -n "$pane" ] && kill -0 "$pid" 2>/dev/null; then
        running=$pane
    fi
fi
if [ -z "$running" ]; then
    running=$("$herdr" pane list | jq -r --arg root "${HERDR_PLUGIN_ROOT:-/plugins/argus}" \
        '[.result.panes[] | select((.cwd // "") == $root)][0].pane_id // empty')
fi

if [ -n "$running" ] && "$herdr" plugin pane focus "$running" >/dev/null 2>&1; then
    # Ask it for the screen; it checks once a second.
    printf '%s\n' "$screen" > "$state/argus-screen"
    exit 0
fi

# Start argus in the argus space, making the space the first time.
workspace=$("$herdr" workspace list | jq -r '[.result.workspaces[] | select(.label == "argus")][0].workspace_id // empty')
starter=""
if [ -z "$workspace" ]; then
    created=$("$herdr" workspace create --label argus --no-focus)
    workspace=$(printf '%s' "$created" | jq -r '.result.workspace.workspace_id')
    starter=$(printf '%s' "$created" | jq -r '.result.root_pane.pane_id // empty')
fi
opened=$("$herdr" plugin pane open --plugin "$HERDR_PLUGIN_ID" --entrypoint "$screen" \
    --workspace "$workspace" --placement tab --focus)
tab=$(printf '%s' "$opened" | jq -r '.result.plugin_pane.pane.tab_id // empty')
if [ -n "$tab" ]; then
    "$herdr" tab rename "$tab" argus >/dev/null
    "$herdr" tab focus "$tab" >/dev/null
fi
# A new space comes with a shell tab; argus is all this space is for.
if [ -n "$starter" ]; then
    "$herdr" pane close "$starter" >/dev/null 2>&1 || true
fi
