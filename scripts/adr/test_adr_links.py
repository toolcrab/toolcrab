"""Tests of the ADR link check: python3 -m unittest discover -s scripts/adr"""

import contextlib
import io
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))
import adr_links  # noqa: E402
from adr_links import (  # noqa: E402
    count,
    find_other_paths,
    find_references,
    names_rust_file,
    problems_of,
)

ADR = "docs/adr/0042-some-title.md"
OTHER = "docs/adr/0043-other-title.md"
LINE = f"Decision record: `{ADR}`."


class References(unittest.TestCase):
    def finds(self, text, *expected):
        self.assertEqual(find_references(text), list(expected), text)

    def test_nothing_to_find(self):
        self.finds("")
        self.finds("\n")
        self.finds("/// A doc.\nfn a() {}\n")

    def test_a_path_without_the_marker_is_no_reference(self):
        self.finds(f"/// See `{ADR}`.\n")

    def test_a_sentence_about_a_decision_record_is_no_reference(self):
        self.finds("/// Reads the decision record of an item, or all decision records.\n")

    def test_an_item_doc(self):
        self.finds(f"/// Does it.\n///\n/// {LINE}\nfn a() {{}}\n", (3, ADR))

    def test_a_file_header(self):
        self.finds(f"//! {LINE}\n", (1, ADR))

    def test_an_indented_line_and_crlf(self):
        self.finds(f"mod a {{\r\n    /// {LINE}\r\n    fn a() {{}}\r\n}}\r\n", (2, ADR))

    def test_the_last_line_needs_no_newline(self):
        self.finds(f"//! {LINE}", (1, ADR))

    def test_consecutive_lines(self):
        other = LINE.replace(ADR, OTHER)
        self.finds(f"/// {LINE}\n/// {other}\n", (1, ADR), (2, OTHER))

    def test_other_comments_are_malformed(self):
        for comment in (
            f"// {LINE}",
            f"//// {LINE}",
            f"// SAFETY: {LINE}",
            f"/* {LINE} */",
            f"/** {LINE} */",
            f"a(); // {LINE}",
        ):
            with self.subTest(comment=comment):
                self.finds(comment, (1, None))

    def test_a_doc_look_alike_inside_a_block_comment_is_malformed(self):
        self.finds(f"/*\n/// {LINE}\n*/\n", (2, None))

    def test_strings_are_ignored(self):
        self.finds(f'let a = "/// {LINE}";\n')
        self.finds(f'let a = r#"\n/// {LINE}\n"#;\n')

    def test_malformed_lines(self):
        for line in (
            f"Decision record: {ADR}.",
            f"Decision record: `{ADR}`",
            f"Decision record: `{ADR}`. More.",
            f"See it. {LINE}",
            f"Decision record:  `{ADR}`.",
            f"Decision Record: `{ADR}`.",
            f"Decision record: [`{ADR}`].",
            "Decision record: `docs/0042-some-title.md`.",
            "Decision record: `docs/adr/old/0042-some-title.md`.",
            "Decision record: `docs/adr/042-some-title.md`.",
            "Decision record: `docs/adr/00042-some-title.md`.",
            "Decision record: `docs/adr/0042-some-title`.",
            "Decision record: 0042.",
            "Decision record:",
            f"Decision records: `{ADR}`.",
            f"Decision record `{ADR}`.",
            f"Decision  record: `{ADR}`.",
        ):
            with self.subTest(line=line):
                self.finds(f"/// {line}\n", (1, None))


class OtherPaths(unittest.TestCase):
    def finds(self, text, *expected):
        self.assertEqual(find_other_paths(text), list(expected), text)

    def test_a_path_whatever_the_words_around_it(self):
        for line in (
            f"See `{ADR}`.",
            f"ADR: {ADR}",
            f"Decision-record: `{ADR}`.",
            f"See [the ADR](../../{ADR}).",
            f"Decision record: `{ADR}`",
        ):
            with self.subTest(line=line):
                self.finds(f"/// {line}\n", (1, ADR))
                self.finds(f"/** a\n{line} */\n", (2, ADR))

    def test_two_paths_in_a_line(self):
        self.finds(f"//! {ADR}, {OTHER}\n", (1, ADR), (1, OTHER))

    def test_no_other_path(self):
        self.finds("")
        self.finds(f"/// {LINE}\n")
        self.finds("/// The records are in docs/adr/ as .md files.\n")
        self.finds(f'// {ADR}\nlet a = "{ADR}";\n')


class CodeSection(unittest.TestCase):
    def test_a_rust_file_in_the_section(self):
        self.assertTrue(names_rust_file("# 1\n\n## Code\n\n- `a/b.rs`: `f`.\n"))
        self.assertTrue(names_rust_file("## Code\r\n\r\n- `a/b.rs`"))

    def test_no_rust_file_in_the_section(self):
        self.assertFalse(names_rust_file("## Code\n\n- `a.py`, `b.rst`\n"))
        self.assertFalse(names_rust_file("## Code\n"))
        self.assertFalse(names_rust_file("## Code"))

    def test_no_section(self):
        self.assertFalse(names_rust_file(""))
        self.assertFalse(names_rust_file("## Context\n\n`a.rs`\n"))
        self.assertFalse(names_rust_file("### Code\n\n`a.rs`\n"))
        self.assertFalse(names_rust_file("## Code style\n\n`a.rs`\n"))

    def test_the_section_ends_at_the_next_heading(self):
        self.assertFalse(names_rust_file("`a.rs`\n## Code\n\n- `a.py`\n\n## Notes\n\n`b.rs`\n"))
        self.assertFalse(names_rust_file("## Code\n## Notes\n`b.rs`\n"))

    def test_a_smaller_heading_does_not_end_the_section(self):
        self.assertTrue(names_rust_file("## Code\n\n### Windows\n\n- `a.rs`\n"))


class Problems(unittest.TestCase):
    def test_empty_inputs(self):
        self.assertEqual(problems_of({}, {}), [])
        self.assertEqual(problems_of({"a.rs": []}, {}), [])

    def test_all_linked(self):
        references = {"a.rs": [(1, ADR), (9, OTHER)], "b.rs": [(2, ADR)]}
        self.assertEqual(problems_of(references, {ADR: True, OTHER: True}), [])
        self.assertEqual(count(references), {ADR: 2, OTHER: 1})

    def test_a_missing_adr(self):
        self.assertEqual(problems_of({"a.rs": [(3, ADR)]}, {}), [f"a.rs:3: no such ADR: {ADR}"])

    def test_a_malformed_line_does_not_link(self):
        malformed, unlinked = problems_of({"a.rs": [(3, None)]}, {ADR: True})
        self.assertTrue(malformed.startswith("a.rs:3: not in the exact form"), malformed)
        self.assertTrue(unlinked.startswith(f"{ADR}: no Rust item points to this ADR\n"), unlinked)

    def test_the_hint_is_a_line_the_check_accepts(self):
        (problem,) = problems_of({}, {ADR: True})
        hint = problem[problem.index("///") :]
        self.assertEqual(find_references(hint), [(1, ADR)])

    def test_an_adr_that_needs_no_reference(self):
        self.assertEqual(problems_of({}, {ADR: False}), [])
        self.assertEqual(problems_of({"a.rs": [(1, ADR)]}, {ADR: False}), [])


class CommandLine(unittest.TestCase):
    """Runs a copy of the script in a git repository of its own."""

    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.top = Path(folder.name) / "a repo"
        self.script = self.top / "scripts/adr/adr_links.py"
        ratchet = Path(adr_links.__file__).resolve().parents[1] / "comments/comment_ratchet.py"
        for source, copy in (
            (adr_links.__file__, self.script),
            (ratchet, self.top / "scripts/comments/comment_ratchet.py"),
        ):
            copy.parent.mkdir(parents=True)
            shutil.copy(source, copy)
        subprocess.run(["git", "init", "--quiet", self.top], check=True, capture_output=True)
        self.write(ADR, "## Code\n\n- `crates/a/a.rs`\n")
        self.write(OTHER, "## Code\n\n- `a.py`\n")
        self.write("crates/a/a.rs", f"//! {LINE}\n\n/// {LINE}\nfn a() {{}}\n")

    def write(self, path, text):
        file = self.top / path
        file.parent.mkdir(parents=True, exist_ok=True)
        file.write_text(text, encoding="utf-8")
        return file

    def exits(self, code, *args, **env):
        """Runs the script, checks its exit code, and returns its stdout and stderr."""
        done = subprocess.run(
            [sys.executable, self.script, *args],
            cwd=self.top,
            env={**os.environ, **env},
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            encoding="utf-8",
        )
        self.assertEqual(done.returncode, code, done.stdout + done.stderr)
        return done.stdout, done.stderr

    def test_ok_counts_each_reference_line(self):
        self.assertEqual(self.exits(0), ("ok: 2 ADRs, 2 reference lines\n", ""))

    def test_an_adr_that_no_rust_file_names(self):
        self.write("crates/a/a.rs", "fn a() {}\n")
        printed, _ = self.exits(1)
        self.assertTrue(printed.startswith(f"error: {ADR}: no Rust item points"), printed)

    def test_a_path_that_does_not_exist(self):
        self.write("docs/adr/README.md", "")
        self.write("crates/a/b.rs", f"/// See `docs/adr/README.md`, `{OTHER}`.\n")
        self.exits(0)
        self.write("crates/a/b.rs", "/// See\n/// `docs/adr/9999-x.md`.\n")
        error = "error: crates/a/b.rs:2: no such file: docs/adr/9999-x.md\n"
        self.assertEqual(self.exits(1), (error, ""))

    def test_a_character_that_stdout_cannot_encode(self):
        self.write("crates/a/b.rs", "/// See `docs/adr/9999-→.md`.\n")
        printed, _ = self.exits(1, PYTHONIOENCODING="ascii")
        self.assertIn("docs/adr/9999-\\u2192.md", printed)

    def test_wrong_options(self):
        self.exits(2, "--list")

    def test_a_check_that_cannot_run(self):
        (self.top / "crates/a/a.rs").write_bytes(b"\xff")
        printed, error = self.exits(3)
        self.assertEqual(printed, "")
        self.assertRegex(error, r"\Aerror: crates/a/a\.rs: not UTF-8[^\n]+\n\Z")

    def test_any_other_exception(self):
        stderr = io.StringIO()
        with mock.patch.object(adr_links, "check", side_effect=RuntimeError("a\nb")):
            with contextlib.redirect_stderr(stderr):
                self.assertEqual(adr_links.main(["adr_links.py"]), 3)
        self.assertEqual(stderr.getvalue(), "error: a b\n")


if __name__ == "__main__":
    unittest.main()
