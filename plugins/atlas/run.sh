#!/bin/sh
# Launch the atlas binary from this plugin directory. For `herdr plugin link`
# (no build step), rebuild quietly so the pane always runs the current source.
set -eu
root=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
bin="$root/target/release/atlas"
if command -v cargo >/dev/null 2>&1; then
    cargo build --quiet --release --locked --manifest-path "$root/Cargo.toml"
elif [ ! -x "$bin" ]; then
    echo "atlas: $bin is missing and cargo is not on PATH" >&2
    exit 1
fi
exec "$bin" "$@"
