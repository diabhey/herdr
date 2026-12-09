#!/bin/sh
# Plugin action → open atlas in a new tab. Press t in atlas for a terminal
# beside it.
set -eu
herdr="${HERDR_BIN_PATH:-herdr}"

opened=$("$herdr" plugin pane open --plugin "$HERDR_PLUGIN_ID" --entrypoint scan --placement tab --focus)
tab=$(printf '%s' "$opened" | sed -n 's/.*"tab_id":"\([^"]*\)".*/\1/p')
if [ -z "$tab" ]; then
    echo "atlas: couldn't read the new tab from: $opened" >&2
    exit 1
fi
"$herdr" tab rename "$tab" atlas >/dev/null
"$herdr" tab focus "$tab" >/dev/null
