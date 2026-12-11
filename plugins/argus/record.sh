#!/bin/sh
# Event hook: append one JSON line per session status change, pane move or
# pane close. Lines carry the server socket so herdr servers sharing this
# state dir stay apart. Then hand the event to argus, when it is built.
set -eu
journal="${HERDR_PLUGIN_STATE_DIR:?}/journal.jsonl"
socket=$(printf '%s' "${HERDR_SOCKET_PATH:-}" | sed 's/\\/\\\\/g; s/"/\\"/g')
event=$(printf '%s' "${HERDR_PLUGIN_EVENT_JSON:-null}" | tr -d '\n')
line=$(printf '{"t":%s,"s":"%s","e":%s}' "$(date +%s)" "$socket" "$event")

# Hooks run concurrently. Without a lock, two of them can both see an oversized
# journal, and the second rotation moves the fresh journal over the saved one.
# mkdir is atomic on every POSIX filesystem, and macOS ships no flock(1).
lock="$journal.lock"
waited=0
until mkdir "$lock" 2>/dev/null; do
    # The lock is held for a few milliseconds. One older than a minute was left
    # by a hook that was killed, so take it over.
    if [ -n "$(find "$lock" -prune -mmin +1 2>/dev/null)" ]; then
        rmdir "$lock" 2>/dev/null || true
        continue
    fi
    waited=$((waited + 1))
    if [ "$waited" -ge 600 ]; then
        echo "argus: journal lock $lock still held after 60s" >&2
        exit 1
    fi
    sleep 0.1
done
trap 'rmdir "$lock" 2>/dev/null || true' EXIT
trap 'exit 1' INT TERM

# Keep about 1 MiB live plus one rotated file (~6000 transitions in total).
if [ -f "$journal" ] && [ "$(wc -c < "$journal")" -gt 1048576 ]; then
    mv -f "$journal" "$journal.1"
fi
printf '%s\n' "$line" >> "$journal"

# The journal is written: let the next hook have it.
rmdir "$lock" 2>/dev/null || true
trap - EXIT

# argus plays the floor's sound when a session is done or waiting, and clears
# a closed pane's place at the server-room door. It never fails the hook.
root=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
if [ -x "$root/target/release/argus" ]; then
    "$root/target/release/argus" hook >/dev/null 2>&1 || true
fi
