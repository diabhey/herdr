#!/bin/sh
# `t` in sonar → split a terminal off the right of sonar's pane, for an agent
# to answer questions about the scan. Herdr runs sonar with $HERDR_PANE_ID
# and the plugin's directories set.
set -eu
herdr="${HERDR_BIN_PATH:-herdr}"
cd "$(dirname -- "$0")"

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

# Sonar keeps 60% of the width; the grid needs it more than the terminal does.
"$herdr" pane split "$HERDR_PANE_ID" --direction right --ratio 0.6 --cwd "$terminal_dir" --focus >/dev/null
