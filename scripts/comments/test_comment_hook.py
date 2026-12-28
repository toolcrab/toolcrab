"""Tests of the hook that runs the comment check after an edit of a Rust file."""

import json
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

COMMENTS = Path(__file__).resolve().parent
HOOK = COMMENTS.parents[1] / ".claude/hooks/comment_check.py"


@unittest.skipUnless(HOOK.is_file(), "the hook file is absent")
class Hook(unittest.TestCase):
    """Runs the hook on files of a git repository that holds a copy of the check."""

    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.top = Path(folder.name) / "a repo"
        copy = self.top / "scripts/comments"
        shutil.copytree(COMMENTS, copy, ignore=shutil.ignore_patterns("__pycache__"))
        self.script = copy / "comment_ratchet.py"
        self.baseline = copy / "baseline.txt"
        self.baseline.write_text("")
        subprocess.run(["git", "init", "--quiet", self.top], check=True, capture_output=True)
        self.clean = self.write("crates/a/clean.rs", "a();\n")

    def write(self, path, text):
        file = self.top / path
        file.parent.mkdir(parents=True, exist_ok=True)
        file.write_text(text)
        return file

    def exits(self, code, stdin):
        """Runs the hook, checks its exit code, and returns what it printed to stderr."""
        done = subprocess.run(
            [sys.executable, HOOK],
            input=stdin,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            encoding="utf-8",
        )
        self.assertEqual(done.returncode, code, done.stdout + done.stderr)
        self.assertEqual(done.stdout, "")
        return done.stderr

    def passes(self, file):
        self.assertEqual(self.exits(0, self.edit_of(file)), "")

    def edit_of(self, file):
        return json.dumps({"tool_input": {"file_path": str(file)}})

    def test_a_clean_file(self):
        self.passes(self.clean)

    def test_a_new_comment(self):
        file = self.write("crates/a/new.rs", "// a\n")
        report = self.exits(2, self.edit_of(file))
        self.assertIn("error: crates/a/new.rs: 1 plain comment lines", report)
        self.assertIn("crates/a/new.rs:1: // a\n", report)

    def test_a_new_comment_in_another_file(self):
        self.write("crates/a/new.rs", "// a\n")
        self.passes(self.clean)

    def test_a_file_that_is_not_rust(self):
        self.passes(self.write("crates/a/notes.txt", "// a\n"))

    def test_a_rust_file_outside_crates(self):
        self.passes(self.write("build.rs", "// a\n"))

    def test_input_that_is_not_json(self):
        self.assertEqual(self.exits(0, "{"), "")

    def test_a_check_with_a_syntax_error(self):
        file = self.write("crates/a/new.rs", "// a\n")
        self.script.write_text("<<<<<<< HEAD\n")
        self.passes(file)

    def test_a_broken_baseline(self):
        file = self.write("crates/a/new.rs", "// a\n")
        self.baseline.write_text("<<<<<<< HEAD\n")
        self.passes(file)


if __name__ == "__main__":
    unittest.main()
