#!/bin/sh
# Plugin action → open the pane entrypoint of the same name. Tab panes get
# their tab named after the pane (e.g. "argus") instead of a number; the
# board opens as a popup, which has no tab of its own to rename.
set -eu
herdr="${HERDR_BIN_PATH:-herdr}"
opened=$("$herdr" plugin pane open --plugin "$HERDR_PLUGIN_ID" --entrypoint "$1")
printf '%s\n' "$opened"
[ "$1" = board ] && exit 0
tab=$(printf '%s' "$opened" | jq -r '.result.plugin_pane.pane.tab_id // empty')
label=$(printf '%s' "$opened" | jq -r '.result.plugin_pane.pane.label // empty')
if [ -n "$tab" ] && [ -n "$label" ]; then
    "$herdr" tab rename "$tab" "$label" >/dev/null
fi
