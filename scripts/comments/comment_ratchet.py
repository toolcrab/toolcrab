#!/usr/bin/env python3
"""Checks that the Rust code under crates/ gains no plain comments.

Usage: python3 scripts/comments/comment_ratchet.py [OPTION]

Options: --gains-only [PATH…], --update, --report, --list [PATH…]; --help explains them.
Exit codes: 0 = ok, 1 = the check found a problem, 2 = wrong options, 3 = the check could not run.

Clippy has no lint that bans comments, so this script is the lint. Doc comments (`///`, `//!`,
`/** */`, `/*! */`) and `SAFETY:` comments are allowed; every other comment is plain. The unit is
a source line that holds a part of a plain comment. baseline.txt, next to this script, holds the
number of such lines per file, and a file's number only goes down. New files that git does not track
yet count too; ignored files do not. Standard library only.

The rule and its reasons: docs/adr/0001-code-comments.md.
"""

import argparse
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
BASELINE = Path(__file__).resolve().parent / "baseline.txt"
COMMAND = "python3 scripts/comments/comment_ratchet.py"

DOC, SAFETY, PLAIN = "doc", "safety", "plain"

OK, PROBLEM_FOUND, COULD_NOT_RUN = 0, 1, 3

TOKEN = re.compile(
    r"""
      (?P<line>//[^\n]*)
    | (?P<block>/\*)
    | [bc]?r(?P<hashes>\#*)".*?(?:"(?P=hashes)|\Z)
    | [bc]?"(?:\\.|[^"\\])*(?:"|\Z)
    | b?'(?:\\u\{[^}]*\}|\\x..|\\.|[^\\'\n])'
    | '?\w+
    | [^\w'"/]+
    | .
    """,
    re.VERBOSE | re.DOTALL,
)
BLOCK_EDGE = re.compile(r"/\*|\*/")
DOC_START = re.compile(r"///(?!/)|//!|/\*\*(?![*/])|/\*!")
SAFETY_START = re.compile(r"/[/*]\s*SAFETY:")

HINT = f"""\
New plain comments are not allowed. Say it in the code (a name, a type, an assert message,
`#[expect(lint, reason = "…")]`), in a `///` doc when it is the item's contract, or in an ADR
under docs/adr/ when it is a decision. `// SAFETY:` on unsafe code is allowed.
When code only moved between files, move its count in {BASELINE.relative_to(ROOT)} by hand."""

MOVED_HINT = f"""\
A file in the baseline is gone. If a file was moved: move its line in the baseline by hand, that is
put the new path in its place in {BASELINE.relative_to(ROOT)}. If the new path
already has a line, add the count to it."""


def block_end(text, start):
    """The end of the block comment at `start`; nested ones count. Unterminated: the text's end."""
    depth = 0
    for edge in BLOCK_EDGE.finditer(text, start):
        depth += 1 if edge.group() == "/*" else -1
        if depth == 0:
            return edge.end()
    return len(text)


def scan(text):
    """The comments of a Rust source: one (line number, kind) per line that a comment touches."""
    found = []
    pos, line, line_start = 0, 1, 0
    run_line, run_kind = None, None
    while pos < len(text):
        token = TOKEN.match(text, pos)
        end = block_end(text, pos) if token["block"] else token.end()
        newlines = text.count("\n", pos, end)
        if token["line"] or token["block"]:
            if DOC_START.match(text, pos):
                kind = DOC
            else:
                kind = SAFETY if SAFETY_START.match(text, pos) else PLAIN
                if token["line"] and not text[line_start:pos].strip():
                    if run_line == line - 1 and run_kind == SAFETY:
                        kind = SAFETY
                    run_line, run_kind = line, kind
            found += [(line + n, kind) for n in range(newlines + 1)]
        if newlines:
            line += newlines
            line_start = text.rfind("\n", pos, end) + 1
        pos = end
    return found


def lines_of(found, kind):
    """The sorted, distinct line numbers of one kind in a scan's result."""
    return sorted({line for line, each in found if each == kind})


def parse_baseline(text):
    """Reads `<count><TAB><path>` lines into {path: count}."""
    counts = {}
    for number, line in enumerate(text.splitlines(), 1):
        count, _, path = line.partition("\t")
        if not re.fullmatch(r"[1-9][0-9]*", count) or not path or path in counts:
            raise ValueError(
                f"baseline line {number}: {line!r} is not a new `<count><TAB><path>` entry"
            )
        counts[path] = int(count)
    return counts


def format_baseline(counts):
    """The baseline's text: sorted by path, without the files that have no plain comments."""
    return "".join(f"{count}\t{path}\n" for path, count in sorted(counts.items()) if count)


def compare(actual, baseline):
    """The files that differ, as (path, baseline count, actual count or None for a gone file).

    `actual` names every file, also those with 0.
    """
    return [
        (path, baseline.get(path, 0), actual.get(path))
        for path in sorted(actual.keys() | baseline.keys())
        if actual.get(path) != baseline.get(path, 0)
    ]


def over(problems):
    """The differences of `compare` whose actual count is above the baseline's."""
    return [(path, was, now) for path, was, now in problems if (now or 0) > was]


def read(path):
    """A file's text with its line ends as they are."""
    try:
        return (ROOT / path).read_bytes().decode("utf-8")
    except UnicodeDecodeError as error:
        raise ValueError(f"{path}: not UTF-8: {error}") from error


def read_baseline():
    return parse_baseline(read(BASELINE))


def rust_files():
    """The Rust files under crates/ that exist and git does not ignore, relative to the root."""
    listed = subprocess.run(
        ["git", "ls-files", "-z", "--cached", "--others", "--exclude-standard", "crates/*.rs"],
        cwd=ROOT,
        capture_output=True,
    )
    if listed.returncode:
        raise OSError(f"git ls-files failed: {listed.stderr.decode('utf-8', 'replace')}")
    paths = listed.stdout.decode("utf-8").split("\0")
    return sorted({path for path in paths if path and (ROOT / path).is_file()})


def identity(path):
    """What two paths to the same file or folder share, also through a link or in another case."""
    status = Path(path).stat()
    return status.st_dev, status.st_ino


def rust_files_among(paths):
    """Those of `rust_files` that the given absolute or relative paths lead to."""
    wanted = {identity(path) for path in paths if Path(path).is_file()}
    return [path for path in rust_files() if identity(ROOT / path) in wanted]


def rust_files_under(folder):
    """Those of `rust_files` that are in the folder or in a folder below it."""
    wanted = identity(folder)
    return [path for path in rust_files() if wanted in map(identity, (ROOT / path).parents)]


def plain_counts(files):
    return {path: len(lines_of(scan(read(path)), PLAIN)) for path in files}


def print_plain(path, width=None):
    """Prints `path:line: text` for each plain comment line of a file."""
    text = read(path)
    source = text.split("\n")
    for line in lines_of(scan(text), PLAIN):
        print(f"{path}:{line}: {source[line - 1].strip()[:width]}")


def print_gains(gains):
    for path, was, now in gains:
        print(f"error: {path}: {now} plain comment lines, the baseline allows {was}")
        print_plain(path, width=100)


def print_hints(problems):
    """Prints what to do about gains, given all the differences of `compare`."""
    if any(now is None for _, _, now in problems):
        print(f"\n{MOVED_HINT}")
    print(f"\n{HINT}")


def check_gains(paths):
    """The check of files over the baseline only: of the given paths, or of all files if none."""
    actual = plain_counts(rust_files_among(paths) if paths else rust_files())
    gains = over(compare(actual, read_baseline()))
    print_gains(gains)
    if gains:
        print_hints(gains)
        return PROBLEM_FOUND
    print("ok: no file is over the baseline")
    return OK


def check():
    actual = plain_counts(rust_files())
    problems = compare(actual, read_baseline())
    gains = over(problems)
    drops = [problem for problem in problems if problem not in gains]
    print_gains(gains)
    for path, was, now in drops:
        state = "the file is gone" if now is None else f"{now} plain comment lines"
        print(f"error: {path}: {state}, the baseline still says {was}")
    if gains:
        print_hints(problems)
    elif drops:
        print(f"\nTighten the baseline: run `{COMMAND} --update` and commit it.")
    else:
        print(f"ok: {sum(actual.values())} plain comment lines, as in the baseline")
    return PROBLEM_FOUND if problems else OK


def update():
    """Lowers the baseline, or leaves the file as it is when a count would have to go up."""
    actual, baseline = plain_counts(rust_files()), read_baseline()
    problems = compare(actual, baseline)
    gains = over(problems)
    if gains:
        print_gains(gains)
        print("\n--update never raises a count. The baseline was not changed.")
        print_hints(problems)
        return PROBLEM_FOUND
    BASELINE.write_text(format_baseline(actual), encoding="utf-8")
    print(f"baseline: {sum(baseline.values())} -> {sum(actual.values())} plain comment lines")
    return OK


def report():
    files = rust_files()
    total_lines = 0
    kinds = (PLAIN, SAFETY, DOC)
    crates = {}
    for path in files:
        text = read(path)
        total_lines += text.count("\n") + (text != "" and not text.endswith("\n"))
        found = scan(text)
        row = crates.setdefault(path.split("/")[1], [0, 0, 0])
        for column, kind in enumerate(kinds):
            row[column] += len(lines_of(found, kind))
    totals = [sum(row[column] for row in crates.values()) for column in range(len(kinds))]
    print(f"{len(files)} files, {total_lines} lines\n")
    rows = sorted(crates.items(), key=lambda item: (-item[1][0], item[0]))
    width = max([len(name) for name in crates] + [len("total")])
    for name, row in [("", kinds), ("total", totals), *rows]:
        print(f"{name:<{width}}" + "".join(f"{cell:>8}" for cell in row))
    return OK


def list_plain(paths):
    chosen = []
    for path in paths:
        if Path(path).is_dir():
            chosen += rust_files_under(path)
        else:
            chosen.append(str(Path(path).resolve().relative_to(ROOT)))
    for path in chosen if paths else rust_files():
        print_plain(path)
    return OK


def one_line(error):
    return " ".join(str(error).split()) or type(error).__name__


def accept_any_character():
    """Makes stdout escape the characters that its encoding does not have."""
    if hasattr(sys.stdout, "reconfigure"):
        sys.stdout.reconfigure(errors="backslashreplace")


def main(argv):
    parser = argparse.ArgumentParser(
        description="Checks that the Rust code gains no plain comments (no option: the CI check).",
        epilog="Exit codes: 0 = ok, 1 = the check found a problem, 2 = wrong options, "
        "3 = the check could not run.",
    )
    group = parser.add_mutually_exclusive_group()
    group.add_argument(
        "--gains-only",
        nargs="*",
        metavar="PATH",
        help="the check, but only for files over the baseline (default: all files); a PATH that is "
        "no Rust file under crates/ is skipped; for the hook that runs after an edit",
    )
    group.add_argument(
        "--update",
        action="store_true",
        help="lower the baseline to the actual counts; changes nothing if a count would go up",
    )
    group.add_argument("--report", action="store_true", help="print the totals, also per crate")
    group.add_argument(
        "--list",
        nargs="*",
        metavar="PATH",
        help="print each plain comment line (default: all files); a PATH that is a folder stands "
        "for the Rust files under it",
    )
    args = parser.parse_args(argv[1:])
    try:
        accept_any_character()
        if args.update:
            return update()
        if args.report:
            return report()
        if args.list is not None:
            return list_plain(args.list)
        if args.gains_only is not None:
            return check_gains(args.gains_only)
        return check()
    except Exception as error:
        print(f"error: {one_line(error)}", file=sys.stderr)
        return COULD_NOT_RUN


if __name__ == "__main__":
    sys.exit(main(sys.argv))
