#!/bin/sh
# Event hook: append one JSON line per agent status change, pane move or pane
# close. Lines carry the server socket so sessions sharing this state dir stay
# apart.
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
        echo "pulse: journal lock $lock still held after 60s" >&2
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
