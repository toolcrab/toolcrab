#!/bin/bash
# Prints the release notes of one version: the body of its "## [<version>] - <date>" section
# of CHANGELOG.md, without the heading and without blank lines around it, then a footer that
# links how to verify a download and the code signing policy (SignPath Foundation asks for the
# words "Code signing policy" on the release page). Fails when the section is missing or empty,
# so a tag without notes stops the release.
#
#   packaging/changelog.sh 0.1.0-beta.1
#   CHANGELOG=other.md packaging/changelog.sh 0.1.0   read another file (for tests)
set -euo pipefail

[[ $# -eq 1 && -n "$1" ]] || { echo "usage: packaging/changelog.sh <version>" >&2; exit 2; }
version=$1
file=${CHANGELOG:-$(dirname "$0")/../CHANGELOG.md}
[[ -f "$file" ]] || { echo "no $file" >&2; exit 1; }

# The heading is compared as text, not as a pattern: "[0.1.0]" never matches "[0.1.0-beta.1]".
body=$(awk -v head="## [$version]" '
    /^## / {
        if (found) exit
        if (substr($0, 1, length(head)) == head) found = 1
        next
    }
    found { lines[++n] = $0 }
    END {
        first = 1
        while (first <= n && lines[first] ~ /^[[:space:]]*$/) first++
        while (n >= first && lines[n] ~ /^[[:space:]]*$/) n--
        for (i = first; i <= n; i++) print lines[i]
        exit (found ? 0 : 3)
    }
' "$file") || {
    echo "$file has no section \"## [$version] - <date>\": add the release notes for $version" >&2
    exit 1
}

[[ -n "$body" ]] || { echo "the section of $version in $file is empty: write its release notes" >&2; exit 1; }
policy=https://github.com/toolcrab/toolcrab/blob/main/CODE_SIGNING.md
printf '%s\n\n%s\n\n%s\n' "$body" \
    "To check a download, see [How to verify a download]($policy#how-to-verify-a-download)." \
    "[Code signing policy]($policy)"
