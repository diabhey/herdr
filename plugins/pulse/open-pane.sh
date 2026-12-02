#!/bin/sh
# Plugin action → open the board popup.
set -eu
exec "${HERDR_BIN_PATH:-herdr}" plugin pane open --plugin "$HERDR_PLUGIN_ID" --entrypoint board
