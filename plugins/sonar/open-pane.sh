#!/bin/sh
# Plugin action → open the pane entrypoint of the same name.
set -eu
herdr="${HERDR_BIN_PATH:-herdr}"
exec "$herdr" plugin pane open --plugin "$HERDR_PLUGIN_ID" --entrypoint "$1"
