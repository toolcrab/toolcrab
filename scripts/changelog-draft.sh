#!/bin/bash
# Prints a DRAFT CHANGELOG.md section for the next version from the Conventional Commit
# subjects since the last tag (or since <from-ref>). It is only a starting point: rewrite the
# lines for users (what they can do now, in plain words), merge and drop lines, then paste
# the result into CHANGELOG.md under "## [<version>] - <date>".
#
#   scripts/changelog-draft.sh              since the last tag
#   scripts/changelog-draft.sh v0.1.0       since that ref
#
# feat → Added, fix → Fixed, perf and refactor → Changed (refactors only matter to users when
# they change behaviour: drop the others). ci, docs, test, build, chore, style and subjects
# that are not Conventional Commits are left out. "type(scope)!: text" becomes "- Text".
set -euo pipefail

cd "$(dirname "$0")/.."

if [[ $# -gt 0 ]]; then
    from=$1
else
    from=$(git describe --tags --abbrev=0 2>/dev/null) || from=""
fi
if [[ -n "$from" ]] && ! git rev-parse --verify --quiet "$from^{commit}" >/dev/null; then
    echo "no commit $from" >&2
    exit 1
fi
range=${from:+$from..}HEAD

git log --no-merges --format=%s "$range" | awk '
    function add(kind, text) { items[kind] = items[kind] "- " toupper(substr(text, 1, 1)) substr(text, 2) "\n" }
    {
        if (!match($0, /^[A-Za-z]+(\([^)]*\))?!?: */)) next
        type = tolower(substr($0, 1, RLENGTH))
        text = substr($0, RLENGTH + 1)
        sub(/[(!:].*/, "", type)
        if (text == "") next
        if (type == "feat") add("Added", text)
        else if (type == "fix") add("Fixed", text)
        else if (type == "perf" || type == "refactor") add("Changed", text)
    }
    END {
        print "## [Unreleased] - YYYY-MM-DD"
        split("Added Changed Fixed", order, " ")
        for (i = 1; i <= 3; i++)
            if (order[i] in items) printf "\n### %s\n\n%s", order[i], items[order[i]]
    }
'
