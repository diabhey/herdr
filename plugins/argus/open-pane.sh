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
#
# The office key is also the way back. Pressed from a terminal it shows the
# office and remembers that terminal. Pressed in the office it returns there,
# and so does Esc in the office.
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
root="${HERDR_PLUGIN_ROOT:-/plugins/argus}"

# The pinned argus: the pane its office lock names, while its process lives.
pinned=""
if [ -f "$lock" ]; then
    pid=$(sed -n 1p "$lock")
    pane=$(sed -n 2p "$lock")
    if [ -n "$pid" ] && [ -n "$pane" ] && kill -0 "$pid" 2>/dev/null; then
        pinned=$pane
    fi
fi

# Focus a pane as a plugin pane. 0: done. 2: it is not a plugin pane. 1: any
# other failure, which proves nothing about the pane.
focus_plugin_pane() {
    out=$("$herdr" plugin pane focus "$1" 2>&1) && return 0
    case "$out" in
        *plugin_pane_not_found*) return 2 ;;
    esac
    return 1
}

# Other panes that look like argus: titled argus, in the plugin's folder. One
# is either an argus started before it wrote its pane id, or what a server
# restart left of the office, since herdr brings a plugin pane back as a plain
# shell. Only a live one can be focused as a plugin pane, so trying tells.
running=$pinned
stale=""
for pane in $("$herdr" pane list | jq -r --arg root "$root" \
    '.result.panes[] | select((.label // "") == "argus" and (.cwd // "") == $root) | .pane_id'); do
    [ "$pane" = "$pinned" ] && continue
    code=0
    focus_plugin_pane "$pane" || code=$?
    case $code in
        0) [ -n "$running" ] || running=$pane ;;
        2) stale="$stale $pane" ;;
    esac
done

# Where the key was pressed: the pane and tab in front when the action ran.
from_pane="${HERDR_PANE_ID:-}"
from_tab="${HERDR_TAB_ID:-}"
back="$state/return-to"

# Pressed in the office itself: go back to where it was opened from.
if [ "$screen" = office ] && [ -n "$running" ] && [ "$from_pane" = "$running" ]; then
    if [ -f "$back" ]; then
        pane=$(sed -n 1p "$back")
        tab=$(sed -n 2p "$back")
        "$herdr" agent focus "$pane" >/dev/null 2>&1 \
            || "$herdr" tab focus "$tab" >/dev/null 2>&1 || true
    fi
    exit 0
fi
# Pressed anywhere else: remember it, so the office can send you back.
if [ -n "$from_pane" ] && [ "$from_pane" != "$running" ]; then
    printf '%s\n%s\n' "$from_pane" "$from_tab" > "$back"
fi

# The office is somewhere else now: a leftover shell only clutters the space.
close_stale() {
    for pane in $stale; do
        "$herdr" pane close "$pane" >/dev/null 2>&1 || true
    done
}

if [ -n "$running" ]; then
    code=0
    focus_plugin_pane "$running" || code=$?
    if [ "$code" -eq 0 ]; then
        # Ask it for the screen; it checks once a second.
        printf '%s\n' "$screen" > "$state/argus-screen"
        close_stale
        exit 0
    fi
    # The lock named a pane that is no longer an argus.
    [ "$code" -eq 2 ] && stale="$stale $running"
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
close_stale
