"""PostToolUse hook: after an edit of a Rust file, check that file for new plain comments.

Reads the hook's JSON from stdin. The repository is found from the edited file, so the hook
also works in a git worktree. The check itself skips a file that is not under crates/.
Exit 2 hands the check's output back to the agent, and only when the check found a new comment:
its exit code 1 together with its report on stdout. A check that could not run never blocks,
and neither does one that crashed (Python also exits with 1 then, but prints to stderr only).
"""

import json
import os
import subprocess
import sys

GAINS_FOUND = 1
BLOCK = 2


def main():
    path = json.load(sys.stdin).get("tool_input", {}).get("file_path", "")
    if not path.endswith(".rs") or not os.path.isfile(path):
        return 0
    path = os.path.realpath(path)
    top = subprocess.run(
        ["git", "-C", os.path.dirname(path), "rev-parse", "--show-toplevel"],
        capture_output=True, text=True,
    ).stdout.strip()
    check = os.path.join(top, "scripts", "comments", "comment_ratchet.py")
    if not top or not os.path.isfile(check):
        return 0
    done = subprocess.run(
        [sys.executable, check, "--gains-only", path], capture_output=True, text=True,
    )
    if done.returncode != GAINS_FOUND or not done.stdout:
        return 0
    sys.stderr.write(done.stdout + done.stderr)
    return BLOCK


if __name__ == "__main__":
    try:
        sys.exit(main())
    except Exception:
        sys.exit(0)
