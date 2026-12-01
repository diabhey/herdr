#!/bin/sh
# Plugin action → open the pane entrypoint of the same name. Argus panes open in
# their own tab, so name that tab after the pane (e.g. "argus") instead of a number.
set -eu
herdr="${HERDR_BIN_PATH:-herdr}"
opened=$("$herdr" plugin pane open --plugin "$HERDR_PLUGIN_ID" --entrypoint "$1")
printf '%s\n' "$opened"
tab=$(printf '%s' "$opened" | jq -r '.result.plugin_pane.pane.tab_id // empty')
label=$(printf '%s' "$opened" | jq -r '.result.plugin_pane.pane.label // empty')
if [ -n "$tab" ] && [ -n "$label" ]; then
    "$herdr" tab rename "$tab" "$label" >/dev/null
fi
