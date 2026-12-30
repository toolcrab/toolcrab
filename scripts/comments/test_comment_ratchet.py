"""Tests of the comment check: python3 -m unittest discover -s scripts/comments"""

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
import comment_ratchet  # noqa: E402
from comment_ratchet import (  # noqa: E402
    DOC,
    PLAIN,
    SAFETY,
    compare,
    format_baseline,
    lines_of,
    over,
    parse_baseline,
    scan,
)


class Scanner(unittest.TestCase):
    def finds(self, text, *expected):
        self.assertEqual(scan(text), list(expected), text)

    def test_a_file_without_comments(self):
        self.finds("")
        self.finds("\n")
        self.finds("let a = b / c;\n")

    def test_a_file_of_comments_only(self):
        self.finds("// a\n// b\n", (1, PLAIN), (2, PLAIN))

    def test_the_last_line_needs_no_newline(self):
        self.finds("a();\n// x", (2, PLAIN))
        self.finds("//", (1, PLAIN))

    def test_a_trailing_comment(self):
        self.finds("a(); // x\nb();\n", (1, PLAIN))

    def test_a_url_in_a_comment_is_one_comment(self):
        self.finds("// see https://a.b // c\n", (1, PLAIN))

    def test_crlf(self):
        self.finds("a();\r\n// SAFETY: x\r\n// y\r\n\r\n// z\r\n", (2, SAFETY), (3, SAFETY), (5, PLAIN))

    def test_strings(self):
        self.finds('"a // b"; "/* c";')
        self.finds(r'"\"//"; "\\"; // x', (1, PLAIN))
        self.finds('b"//"; c"//"; // x', (1, PLAIN))

    def test_a_string_over_lines_keeps_the_line_count(self):
        self.finds('"a\n// b \\\n c"; // x', (3, PLAIN))

    def test_raw_strings(self):
        self.finds('r"//\\"; // x', (1, PLAIN))
        self.finds('r#"a " // b"#; // x', (1, PLAIN))
        self.finds('br##"a "# // b"##; // x', (1, PLAIN))
        self.finds('br"//"; cr"//"; cr#"" //"#; // x', (1, PLAIN))

    def test_a_raw_string_over_lines(self):
        self.finds('r#"\n// a\n"b" /* c\n"#;\n// x', (5, PLAIN))

    def test_a_raw_identifier_is_not_a_raw_string(self):
        self.finds('r#type("//"); // x', (1, PLAIN))

    def test_an_identifier_that_ends_in_r_before_a_string(self):
        self.finds(r'attr"\"//"; // x', (1, PLAIN))

    def test_char_and_byte_literals(self):
        for literal in ("'/'", "'\"'", r"'\''", r"'\\'", "b'/'", "b'\"'", r"b'\''", r"'\u{2f}'", r"'\x2f'"):
            self.finds(f"{literal}; // x\n", (1, PLAIN))
            self.finds(f'{literal}; "// x"\n')

    def test_lifetimes_and_labels(self):
        self.finds("fn f<'a>() {} // x", (1, PLAIN))
        self.finds("fn f<'a>(x: &'a str, y: &'static str) {} // 'x'", (1, PLAIN))
        self.finds("'outer: loop { break 'outer; } // x", (1, PLAIN))
        self.finds("&'a/* x */ str", (1, PLAIN))
        self.finds("f::<'a>('\"', \"//\")")

    def test_block_comments(self):
        self.finds("/* a /* b */ c */ d(); // x", (1, PLAIN), (1, PLAIN))
        self.finds("/* a /* b */ // c */ d();", (1, PLAIN))
        self.finds('/* " */ "// a"', (1, PLAIN))

    def test_a_block_comment_counts_each_of_its_lines(self):
        self.finds("/*\n a\n\n*/\nb();", (1, PLAIN), (2, PLAIN), (3, PLAIN), (4, PLAIN))
        self.finds("a(); /* b\n c */ d(); // e", (1, PLAIN), (2, PLAIN), (2, PLAIN))

    def test_unterminated_input_ends(self):
        self.finds("a(); /* b\n /* c */", (1, PLAIN), (2, PLAIN))
        for text in ('"// a', '"a\\', 'r#"// a"', "'", "'\\", "b'", "/"):
            self.finds(text)

    def test_line_docs(self):
        self.finds("/// a\n//! b\n///\n", (1, DOC), (2, DOC), (3, DOC))
        self.finds("//// a\n//\n", (1, PLAIN), (2, PLAIN))

    def test_block_docs(self):
        self.finds("/** a\n b */", (1, DOC), (2, DOC))
        self.finds("/*! a */", (1, DOC))
        self.finds("/**/ a();", (1, PLAIN))
        self.finds("/*** a */", (1, PLAIN))

    def test_a_safety_run(self):
        self.finds("// SAFETY: a\nunsafe {}", (1, SAFETY))
        self.finds("  // SAFETY: a\n  // b\n  // c\n", (1, SAFETY), (2, SAFETY), (3, SAFETY))
        self.finds("//SAFETY: a", (1, SAFETY))

    def test_safety_starts_in_the_middle_of_a_run(self):
        self.finds("// a\n// b\n// SAFETY: c\n// d\n", (1, PLAIN), (2, PLAIN), (3, SAFETY), (4, SAFETY))

    def test_what_ends_a_safety_run(self):
        self.finds("// SAFETY: a\n\n// b", (1, SAFETY), (3, PLAIN))
        self.finds("// SAFETY: a\nunsafe {}\n// b", (1, SAFETY), (3, PLAIN))
        self.finds("// SAFETY: a\n/// b\n// c", (1, SAFETY), (2, DOC), (3, PLAIN))
        self.finds("// SAFETY: a\nb(); // c", (1, SAFETY), (2, PLAIN))

    def test_safety_must_come_first(self):
        self.finds("// the SAFETY: of this", (1, PLAIN))
        self.finds("// SAFETY of this", (1, PLAIN))

    def test_trailing_and_block_safety(self):
        self.finds("unsafe {} // SAFETY: a\n// b", (1, SAFETY), (2, PLAIN))
        self.finds("/* SAFETY: a\n b */ unsafe {}", (1, SAFETY), (2, SAFETY))

    def test_a_line_with_two_plain_comments_is_one_line(self):
        self.assertEqual(lines_of(scan("/* a */ b(); // c\n// d"), PLAIN), [1, 2])


class Ratchet(unittest.TestCase):
    def test_equal(self):
        self.assertEqual(compare({}, {}), [])
        self.assertEqual(compare({"a.rs": 2, "b.rs": 0}, {"a.rs": 2}), [])

    def test_one_over_and_one_under(self):
        self.assertEqual(compare({"a.rs": 3}, {"a.rs": 2}), [("a.rs", 2, 3)])
        self.assertEqual(compare({"a.rs": 1}, {"a.rs": 2}), [("a.rs", 2, 1)])
        self.assertEqual(compare({"a.rs": 0}, {"a.rs": 1}), [("a.rs", 1, 0)])

    def test_a_new_file(self):
        self.assertEqual(compare({"a.rs": 1}, {}), [("a.rs", 0, 1)])
        self.assertEqual(compare({"a.rs": 0}, {}), [])

    def test_a_gone_file(self):
        self.assertEqual(compare({}, {"a.rs": 1}), [("a.rs", 1, None)])

    def test_gains_only_reports_a_file_over(self):
        self.assertEqual(over(compare({"a.rs": 3}, {"a.rs": 2})), [("a.rs", 2, 3)])
        self.assertEqual(over(compare({"new.rs": 1}, {})), [("new.rs", 0, 1)])

    def test_gains_only_is_silent_otherwise(self):
        self.assertEqual(over(compare({"under.rs": 1}, {"under.rs": 2})), [])
        self.assertEqual(over(compare({"clean.rs": 0}, {"clean.rs": 1})), [])
        self.assertEqual(over(compare({}, {"gone.rs": 1})), [])
        self.assertEqual(over(compare({"equal.rs": 2, "none.rs": 0}, {"equal.rs": 2})), [])

    def test_gains_only_picks_the_file_over_among_others(self):
        actual = {"over.rs": 3, "under.rs": 1, "equal.rs": 4}
        baseline = {"over.rs": 2, "under.rs": 2, "equal.rs": 4, "gone.rs": 5}
        self.assertEqual(over(compare(actual, baseline)), [("over.rs", 2, 3)])

    def test_the_baseline_round_trips(self):
        text = "12\tcrates/a b/x.rs\n1\tcrates/a/y.rs\n"
        counts = {"crates/a/y.rs": 1, "crates/a b/x.rs": 12}
        self.assertEqual(parse_baseline(text), counts)
        self.assertEqual(format_baseline({**counts, "clean.rs": 0}), text)
        self.assertEqual(parse_baseline(""), {})
        self.assertEqual(format_baseline({}), "")

    def test_a_malformed_baseline_line(self):
        for line in ("", "a.rs", "3 a.rs", "x\ta.rs", "0\ta.rs", "-1\ta.rs", "3\t", "<<<<<<< HEAD", "1\tok.rs"):
            with self.subTest(line=line), self.assertRaisesRegex(ValueError, "baseline line 2"):
                parse_baseline(f"1\tok.rs\n{line}\n")


class CommandLine(unittest.TestCase):
    """Runs a copy of the script in a git repository of its own."""

    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.top = Path(folder.name) / "a repo"
        self.script = self.top / "scripts/comments/comment_ratchet.py"
        self.baseline = self.script.with_name("baseline.txt")
        self.script.parent.mkdir(parents=True)
        shutil.copy(comment_ratchet.__file__, self.script)
        self.git("init", "--quiet")
        self.old = self.write("crates/a/old.rs", "// a\n// b\n")
        self.clean = self.write("crates/a/clean file.rs", "a();\n")
        self.baseline.write_text("2\tcrates/a/old.rs\n")

    def git(self, *args):
        subprocess.run(["git", "-C", self.top, *args], check=True, capture_output=True)

    def write(self, path, text):
        file = self.top / path
        file.parent.mkdir(parents=True, exist_ok=True)
        file.write_text(text, encoding="utf-8")
        return file

    def exits(self, code, *args, cwd=None, script=None, **env):
        """Runs the script, checks its exit code, and returns what it printed to stdout."""
        done = subprocess.run(
            [sys.executable, script or self.script, *args],
            cwd=cwd or self.top,
            env={**os.environ, **env},
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            encoding="utf-8",
        )
        self.assertEqual(done.returncode, code, done.stdout + done.stderr)
        if code == 3:
            self.assertRegex(done.stderr, r"\Aerror: [^\n]+\n\Z")
            return done.stderr
        self.assertEqual(done.stderr, "")
        return done.stdout

    def cannot_run(self, message):
        for option in ((), ("--gains-only",), ("--gains-only", self.old), ("--update",)):
            with self.subTest(option=option):
                self.assertIn(message, self.exits(3, *option))

    def test_ok_and_a_problem(self):
        self.exits(0)
        self.write("crates/a/new.rs", "// a\n")
        self.exits(1)

    def test_a_merge_conflict_in_the_baseline(self):
        self.baseline.write_text("<<<<<<< HEAD\n2\tcrates/a/old.rs\n")
        self.cannot_run("baseline line 1")

    def test_no_baseline(self):
        self.baseline.unlink()
        self.cannot_run("baseline.txt")

    def test_a_file_that_is_not_utf_8(self):
        self.old.write_bytes(b"// \xff\n")
        self.cannot_run("crates/a/old.rs: not UTF-8")

    def test_a_baseline_that_is_not_utf_8(self):
        self.baseline.write_bytes(b"\xff\n")
        self.cannot_run("baseline.txt: not UTF-8")

    def test_a_failing_git(self):
        shutil.rmtree(self.top / ".git")
        (self.top / ".git").write_text("not a git file\n")
        self.cannot_run("git ls-files failed: fatal:")

    def test_any_other_exception(self):
        for error, line in ((RuntimeError("a\nb"), "error: a b\n"), (KeyError(), "error: KeyError\n")):
            stderr = io.StringIO()
            with mock.patch.object(comment_ratchet, "check", side_effect=error):
                with contextlib.redirect_stderr(stderr):
                    self.assertEqual(comment_ratchet.main(["comment_ratchet.py"]), 3)
            self.assertEqual(stderr.getvalue(), line)

    def test_gains_only_without_a_path_checks_all_files(self):
        self.exits(0, "--gains-only")
        self.clean.write_text("// a\n")
        self.assertIn("crates/a/clean file.rs:1: // a", self.exits(1, "--gains-only"))

    def test_gains_only_of_a_path_ignores_other_files(self):
        self.write("crates/a/new.rs", "// a\n")
        self.exits(0, "--gains-only", self.clean)
        self.exits(0, "--gains-only", self.old)

    def test_gains_only_of_absolute_and_relative_paths(self):
        self.clean.write_text("// a\n")
        error = "error: crates/a/clean file.rs: 1 plain"
        self.assertIn(error, self.exits(1, "--gains-only", self.clean))
        self.assertIn(error, self.exits(1, "--gains-only", self.clean.resolve()))
        relative = ("old.rs", "../a/clean file.rs")
        self.assertIn(error, self.exits(1, "--gains-only", *relative, cwd=self.clean.parent))

    def test_gains_only_skips_what_is_no_rust_file_under_crates(self):
        self.write("crates/a/new.rs", "// a\n")
        others = [self.write(path, "// a\n") for path in ("build.rs", "crates/a/b.txt")]
        self.exits(0, "--gains-only", *others, self.top / "crates/gone.rs", self.top / "crates", "/")

    def test_gains_only_of_a_path_in_another_letter_case(self):
        self.clean.write_text("// a\n")
        other_case = self.top / "Crates/a/CLEAN file.rs"
        if not other_case.exists():
            self.skipTest("the file system is case-sensitive")
        printed = self.exits(1, "--gains-only", other_case)
        self.assertIn("error: crates/a/clean file.rs: 1 plain", printed)

    def test_gains_only_of_a_symlink(self):
        self.clean.write_text("// a\n")
        link = self.top / "link.rs"
        link.symlink_to(self.clean)
        self.assertIn("error: crates/a/clean file.rs: 1 plain", self.exits(1, "--gains-only", link))

    def test_a_character_that_stdout_cannot_encode(self):
        self.write("crates/a/clean file.rs", "// a → b\n")
        for option in ((), ("--gains-only", self.clean)):
            with self.subTest(option=option):
                printed = self.exits(1, *option, PYTHONIOENCODING="ascii")
                self.assertIn("crates/a/clean file.rs:1: // a \\u2192 b\n", printed)

    def test_gains_only_in_a_linked_worktree(self):
        self.git("add", ".")
        for setting in ("user.name=a", "user.email=a@b.c", "commit.gpgsign=false"):
            self.git("config", *setting.split("="))
        self.git("commit", "-m", "a")
        self.git("worktree", "add", "-b", "linked", "linked tree")
        linked = self.top / "linked tree"
        edited = linked / "crates/a/clean file.rs"
        edited.write_text("// a\n")
        script = linked / "scripts/comments/comment_ratchet.py"
        self.exits(1, "--gains-only", edited, script=script)
        self.exits(0, "--gains-only", self.clean, script=script)
        self.exits(0, "--gains-only", edited)

    def test_list(self):
        self.assertEqual(self.exits(0, "--list", self.clean), "")
        old = "crates/a/old.rs:1: // a\ncrates/a/old.rs:2: // b\n"
        self.assertEqual(self.exits(0, "--list"), old)
        self.assertEqual(self.exits(0, "--list", "crates/a/old.rs"), old)

    def test_list_of_a_folder(self):
        self.write("crates/a/src/deep.rs", "// c\n")
        self.write("crates/a/src/notes.txt", "// d\n")
        self.write("crates/ab/other.rs", "// e\n")
        old = "crates/a/old.rs:1: // a\ncrates/a/old.rs:2: // b\n"
        deep = "crates/a/src/deep.rs:1: // c\n"
        self.assertEqual(self.exits(0, "--list", "crates/a"), old + deep)
        self.assertEqual(self.exits(0, "--list", ".", cwd=self.top / "crates/a/src"), deep)
        self.assertEqual(self.exits(0, "--list", "crates/a/src", self.old), deep + old)
        self.assertEqual(self.exits(0, "--list", "scripts"), "")
        self.exits(3, "--list", "crates/gone")

    def test_update_lowers_and_removes(self):
        self.write("crates/a/low.rs", "// a\n")
        self.baseline.write_text(
            "1\tcrates/a/clean file.rs\n3\tcrates/a/gone.rs\n2\tcrates/a/low.rs\n2\tcrates/a/old.rs\n"
        )
        self.assertEqual(self.exits(0, "--update"), "baseline: 8 -> 3 plain comment lines\n")
        self.assertEqual(self.baseline.read_bytes(), b"1\tcrates/a/low.rs\n2\tcrates/a/old.rs\n")

    def test_update_refuses_to_raise_and_to_add(self):
        self.write("crates/a/new.rs", "// a\n")
        self.write("crates/a/old.rs", "// a\n// b\n// c\n")
        before = self.baseline.read_bytes()
        printed = self.exits(1, "--update")
        self.assertIn("error: crates/a/new.rs: 1 plain comment lines, the baseline allows 0", printed)
        self.assertIn("error: crates/a/old.rs: 3 plain comment lines, the baseline allows 2", printed)
        self.assertEqual(self.baseline.read_bytes(), before)

    def test_update_holds_a_lowering_back_while_another_file_gains(self):
        self.old.write_text("// a\n")
        self.clean.write_text("// a\n")
        self.exits(1, "--update")
        self.assertEqual(self.baseline.read_bytes(), b"2\tcrates/a/old.rs\n")
        self.clean.write_text("a();\n")
        self.exits(0, "--update")
        self.assertEqual(self.baseline.read_bytes(), b"1\tcrates/a/old.rs\n")

    def test_the_moved_hint_needs_a_gone_file(self):
        self.write("crates/a/new.rs", "// a\n")
        for option in ((), ("--update",)):
            with self.subTest(option=option):
                self.assertNotIn(comment_ratchet.MOVED_HINT, self.exits(1, *option))
        self.old.unlink()
        for option in ((), ("--update",)):
            with self.subTest(option=option, gone=True):
                self.assertIn(comment_ratchet.MOVED_HINT, self.exits(1, *option))

    def test_update_after_a_rename_changes_nothing(self):
        self.write("crates/a/low.rs", "// a\n")
        self.baseline.write_text("3\tcrates/a/low.rs\n2\tcrates/a/old.rs\n")
        before = self.baseline.read_bytes()
        self.old.rename(self.old.with_name("renamed.rs"))
        printed = self.exits(1, "--update")
        self.assertIn("error: crates/a/renamed.rs: 2 plain", printed)
        self.assertIn("move its line in the baseline by hand", printed)
        self.assertEqual(self.baseline.read_bytes(), before)

    def test_the_check_after_a_rename_does_not_advise_update(self):
        self.old.rename(self.old.with_name("renamed.rs"))
        printed = self.exits(1)
        self.assertIn("move its line in the baseline by hand", printed)
        self.assertNotIn("--update", printed)

    def test_update_after_a_deletion(self):
        self.old.unlink()
        self.assertIn("--update", self.exits(1))
        self.exits(0, "--update")
        self.assertEqual(self.baseline.read_bytes(), b"")
        self.exits(0)


if __name__ == "__main__":
    unittest.main()
