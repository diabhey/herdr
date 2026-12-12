#!/bin/sh
# Privacy check for this fork: stops private details from reaching a public
# remote. It looks at what a commit adds (lines and file names), at commit
# messages and at author and committer names and addresses.
#
#   scripts/privacy_check.sh              every commit on HEAD that upstream lacks
#   scripts/privacy_check.sh <range>      the commits git rev-list gives for <range>
#   scripts/privacy_check.sh --tree       the files that differ from upstream, as they are now
#   scripts/privacy_check.sh --install    install it as this clone's pre-push hook
#
# What counts as private is not in this repository. It is a file of extended
# regular expressions, one a line, matched without regard to case:
#   $HERDR_PRIVACY_PATTERNS, else ~/.config/herdr/privacy-patterns.txt
# Lines starting with # and empty lines are skipped. Without the file the
# check fails, so a push never goes out unchecked.
set -eu

root=$(git rev-parse --show-toplevel)
cd "$root"
patterns_file="${HERDR_PRIVACY_PATTERNS:-${XDG_CONFIG_HOME:-$HOME/.config}/herdr/privacy-patterns.txt}"

if [ "${1:-}" = "--install" ]; then
    hook="$(git rev-parse --git-path hooks)/pre-push"
    printf '%s\n' '#!/bin/sh' '# Installed by scripts/privacy_check.sh --install.' \
        'exec "$(git rev-parse --show-toplevel)/scripts/privacy_check.sh" --pre-push "$@"' > "$hook"
    chmod +x "$hook"
    echo "privacy check: installed $hook"
    exit 0
fi

if [ ! -r "$patterns_file" ]; then
    echo "privacy check: no patterns file at $patterns_file" >&2
    echo "Create it (one regular expression a line) or set HERDR_PRIVACY_PATTERNS. Nothing was checked, so nothing may be pushed." >&2
    exit 2
fi
patterns=$(mktemp)
# A finding is noted in a file, because the scans run in pipelines and a
# variable set there is lost.
found=$(mktemp)
trap 'rm -f "$patterns" "$found"' EXIT
grep -v -E '^[[:space:]]*(#|$)' "$patterns_file" > "$patterns" || true
if [ ! -s "$patterns" ]; then
    echo "privacy check: $patterns_file lists nothing, so there is nothing to look for"
    exit 0
fi

# Print what matched in the text on stdin, each line under a label.
report() {
    matches=$(grep -I -n -i -E -f "$patterns" || true)
    if [ -n "$matches" ]; then
        echo 1 > "$found"
        printf '%s\n' "$matches" | cut -c1-160 | sed "s|^|  $1: |"
    fi
}

upstream_refs() {
    git for-each-ref --format='%(refname)' refs/remotes/upstream | head -1
}

scan_commits() {
    for commit in "$@"; do
        short=$(git rev-parse --short "$commit")
        git log -1 --format='%an <%ae>%n%cn <%ce>' "$commit" | report "$short author"
        git log -1 --format='%B' "$commit" | report "$short message"
        # Added lines and the names of files touched. Removing a private
        # line is the fix, so removed lines are not held against a commit.
        git show --format= -U0 --no-color "$commit" | grep -E '^\+' | report "$short adds"
    done
}

case "${1:-}" in
    --tree)
        if [ -n "$(upstream_refs)" ]; then
            files=$(git diff --name-only upstream/master...HEAD)
        else
            files=$(git ls-files)
        fi
        for file in $files; do
            if [ -f "$file" ]; then
                report "$file" < "$file"
            fi
        done
        ;;
    --pre-push)
        remote="${2:-origin}"
        zero=0000000000000000000000000000000000000000
        while read -r _local_ref local_sha _remote_ref remote_sha; do
            [ "$local_sha" = "$zero" ] && continue
            if [ "$remote_sha" = "$zero" ] || ! git cat-file -e "$remote_sha" 2>/dev/null; then
                # A new branch, or one rewritten from history we don't have:
                # everything no remote branch already holds.
                commits=$(git rev-list "$local_sha" --not --remotes="$remote" --remotes=upstream)
            else
                commits=$(git rev-list "$local_sha" --not "$remote_sha" --remotes=upstream)
            fi
            # shellcheck disable=SC2086 # one argument per commit id
            scan_commits $commits
        done
        ;;
    "")
        # shellcheck disable=SC2046
        scan_commits $(git rev-list HEAD --not --remotes=upstream)
        ;;
    *)
        # shellcheck disable=SC2046
        scan_commits $(git rev-list "$@")
        ;;
esac

if [ -s "$found" ]; then
    echo "privacy check: private details found above. Replace them with made-up ones before this goes anywhere public." >&2
    exit 1
fi
echo "privacy check: clean"
