#!/usr/bin/env bash
# Fail unless CHANGELOG.md has a section with at least one bullet for a
# version: the notes the app shows after updating to it ("What's new").
#
#   scripts/check-changelog.sh 0.11.0     # leading "v" optional
#   scripts/check-changelog.sh            # the version in Cargo.toml
#
# Same rules as the app's parser (crates/boa-core/src/state/whats_new.rs): a
# "## X.Y.Z" heading ("## [X.Y.Z]", "## vX.Y.Z" and a trailing " - date" are
# fine), then a line starting with "- " or "* " before the next "## " or "# ".
# Called by scripts/release.sh before the bump and by check-version.sh when it
# checks a tag (the release workflow).
set -euo pipefail

cd "$(dirname "$0")/.."

version=${1:-$(scripts/check-version.sh)}
version=${version#v}
file=CHANGELOG.md
[ -f "$file" ] || { echo "error: no $file at the repo root" >&2; exit 1; }

status=0
awk -v want="$version" '
    function heading_version(line,    v) {
        v = substr(line, 4)
        sub(/^[ \t]+/, "", v)
        sub(/[ \t].*$/, "", v)
        gsub(/^\[|\]$/, "", v)
        sub(/^v/, "", v)
        return v
    }
    /^## / { inside = (heading_version($0) == want); if (inside) found = 1; next }
    /^# /  { inside = 0; next }
    inside && /^[-*] / { bullets++ }
    END {
        if (!found) exit 2
        if (!bullets) exit 3
    }
' "$file" || status=$?

case "$status" in
    0) echo "$file has notes for $version" ;;
    2) echo "error: $file has no \"## $version\" section. Add the release's user-facing changes (### New / ### Fixed) before releasing it." >&2 ;;
    3) echo "error: $file's \"## $version\" section has no bullets. List the release's user-facing changes before releasing it." >&2 ;;
    *) echo "error: could not read $file" >&2 ;;
esac
exit "$status"
