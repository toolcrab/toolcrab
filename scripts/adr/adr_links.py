#!/usr/bin/env python3
"""Checks that the decision records (ADRs) and the Rust code under crates/ point to each other.

Usage: python3 scripts/adr/adr_links.py

Exit codes: 0 = ok, 1 = the check found a problem, 2 = wrong options, 3 = the check could not run.

The item a decision belongs to names its ADR in a line of its own in its `///` or `//!` doc:

    /// Decision record: `docs/adr/0042-kebab-title.md`.

The check fails on a line that names an ADR that does not exist, on a `Decision record:` line in any
other form (also a plural, extra spaces, or no colon before a path in docs/adr/), on any other
docs/adr/ path of a `.md` file in a doc comment that does not exist, and on an ADR that no Rust file
names. So a doc sentence with the words "decision record" followed by a colon, or together with a
docs/adr/ path, must be a reference line in the exact form. An ADR whose `## Code` section names no
`.rs` file needs no such line. New files that git does not track yet count too; ignored files do
not. Standard library only.

The rule and its reasons: docs/adr/0001-code-comments.md.
"""

import argparse
import re
import sys
from collections import Counter
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "comments"))
from comment_ratchet import (  # noqa: E402
    COULD_NOT_RUN,
    DOC,
    OK,
    PROBLEM_FOUND,
    ROOT,
    accept_any_character,
    lines_of,
    one_line,
    read,
    rust_files,
    scan,
)

ADR_GLOB = "docs/adr/[0-9][0-9][0-9][0-9]-*.md"

MARKER = re.compile(
    r"decision\s+records?\b.*docs/adr/|decision\s+records?\s*:", re.IGNORECASE
)
REFERENCE = re.compile(r"//[/!] Decision record: `(docs/adr/[0-9]{4}-[^`/\s]+\.md)`\.")
ADR_PATH = re.compile(r"docs/adr/[^`\s]+?\.md\b")
CODE_SECTION = re.compile(r"^## Code[ \t]*\n(.*?)(?=^## |\Z)", re.MULTILINE | re.DOTALL)
RUST_FILE = re.compile(r"\.rs\b")

FORM = "/// Decision record: `docs/adr/NNNN-kebab-title.md`."


def find_references(text):
    """The `Decision record:` lines in a Rust source's comments, as (line number, ADR path).

    The path is None for a malformed line, and for one in a comment that is not a doc comment.
    """
    source = text.split("\n")
    kinds = {}
    for line, kind in scan(text):
        kinds.setdefault(line, set()).add(kind)
    found = []
    for line, kind in sorted(kinds.items()):
        if MARKER.search(source[line - 1]):
            exact = REFERENCE.fullmatch(source[line - 1].strip())
            found.append((line, exact[1] if exact and kind == {DOC} else None))
    return found


def find_other_paths(text):
    """The docs/adr/ paths in a Rust source's doc comments, as (line number, path).

    A well-formed `Decision record:` line is left to `find_references`.
    """
    source = text.split("\n")
    return [
        (line, path)
        for line in (lines_of(scan(text), DOC) if ADR_PATH.search(text) else [])
        if not REFERENCE.fullmatch(source[line - 1].strip())
        for path in ADR_PATH.findall(source[line - 1])
    ]


def names_rust_file(adr_text):
    """Whether the ADR's `## Code` section names a `.rs` file."""
    section = CODE_SECTION.search(adr_text.replace("\r\n", "\n"))
    return bool(section and RUST_FILE.search(section[1]))


def problems_of(references, adrs):
    """The error messages for the references and the ADRs.

    `references` is {Rust path: result of `find_references`}; `adrs` is {ADR path: whether a Rust
    file must name it}.
    """
    problems = []
    for path, found in sorted(references.items()):
        for line, adr in found:
            if adr is None:
                problems.append(f"{path}:{line}: not in the exact form `{FORM}`")
            elif adr not in adrs:
                problems.append(f"{path}:{line}: no such ADR: {adr}")
    named = count(references)
    for adr, needs_reference in sorted(adrs.items()):
        if needs_reference and not named[adr]:
            problems.append(
                f"{adr}: no Rust item points to this ADR\n"
                f"  add to the doc comment of the item it rules: /// Decision record: `{adr}`."
            )
    return problems


def count(references):
    """How many well-formed lines name each ADR."""
    return Counter(adr for found in references.values() for _, adr in found if adr)


def adr_files(pattern):
    return sorted(path.relative_to(ROOT).as_posix() for path in ROOT.glob(pattern))


def check():
    texts = {path: read(path) for path in rust_files()}
    references = {path: find_references(text) for path, text in texts.items()}
    adrs = {path: names_rust_file(read(path)) for path in adr_files(ADR_GLOB)}
    existing = set(adr_files("docs/adr/**/*.md"))
    problems = problems_of(references, adrs)
    for path, text in texts.items():
        for line, named in find_other_paths(text):
            if named not in existing:
                problems.append(f"{path}:{line}: no such file: {named}")
    for problem in problems:
        print(f"error: {problem}")
    if problems:
        return PROBLEM_FOUND
    print(f"ok: {len(adrs)} ADRs, {sum(count(references).values())} reference lines")
    return OK


def main(argv):
    parser = argparse.ArgumentParser(
        description="Checks the links between the ADRs and the Rust code.",
        epilog="Exit codes: 0 = ok, 1 = the check found a problem, 2 = wrong options, "
        "3 = the check could not run.",
    )
    parser.parse_args(argv[1:])
    try:
        accept_any_character()
        return check()
    except Exception as error:
        print(f"error: {one_line(error)}", file=sys.stderr)
        return COULD_NOT_RUN


if __name__ == "__main__":
    sys.exit(main(sys.argv))
