#!/bin/sh
# Plugin action → open sonar in a new tab with a terminal beside it, for an
# agent to answer questions about the scan.
set -eu
herdr="${HERDR_BIN_PATH:-herdr}"

# The terminal opens in a directory for the network this Mac is on, under the
# root named in $HERDR_PLUGIN_CONFIG_DIR/workspaces. Without that file, or off
# any network, it opens in $HOME.
terminal_dir=$HOME
config="${HERDR_PLUGIN_CONFIG_DIR:-}/workspaces"
if [ -n "${HERDR_PLUGIN_CONFIG_DIR:-}" ] && [ -f "$config" ]; then
    root=$(sed -n '1s/^[[:space:]]*//;1s/[[:space:]]*$//;1p' "$config")
    case "$root" in
        "~") root=$HOME ;;
        "~/"*) root="$HOME/${root#"~/"}" ;;
    esac
    if [ -n "$root" ] && made=$(sh run.sh workspace --root "$root" --state-dir "$HERDR_PLUGIN_STATE_DIR"); then
        terminal_dir=$made
    fi
fi

opened=$("$herdr" plugin pane open --plugin "$HERDR_PLUGIN_ID" --entrypoint scan --placement tab --focus)
pane=$(printf '%s' "$opened" | sed -n 's/.*"pane_id":"\([^"]*\)".*/\1/p')
tab=$(printf '%s' "$opened" | sed -n 's/.*"tab_id":"\([^"]*\)".*/\1/p')
if [ -z "$pane" ] || [ -z "$tab" ]; then
    echo "sonar: couldn't read the new pane from: $opened" >&2
    exit 1
fi
"$herdr" tab rename "$tab" sonar >/dev/null
# Sonar keeps 60% of the width; the grid needs it more than the terminal does.
"$herdr" pane split "$pane" --direction right --ratio 0.6 --cwd "$terminal_dir" --no-focus >/dev/null
# Switch to the new tab. The grid keeps focus, since the split took none.
"$herdr" tab focus "$tab" >/dev/null
