# Toolcrab

`ARCHITECTURE.md` is the map of the code, `docs/practices/` holds the performance rules, and
`docs/adr/` holds the decisions.

## Comments

This rule replaces any general habit or plugin convention about comments. Write no plain `//` or
`/* */` comment in Rust code under `crates/`. Instead:

- Say it in the code: a name, a type, an assert message, `#[expect(lint, reason = "…")]`.
- The contract of an item goes into its `///` doc.
- A decision goes into an ADR (see "Decisions"). The item it rules gets this line in its doc
  comment: ``/// Decision record: `docs/adr/NNNN-kebab-title.md`.``
- Unfinished work goes to the owner as an issue, never into a TODO.

Allowed: `///` and `//!` docs, and `// SAFETY:` on `unsafe` code.

Doc comments (the reasons are in `docs/adr/0109-doc-comments-state-the-contract.md`):

- State the contract only: what a caller must know and cannot read from the signature (units,
  defaults, what `None` means, the thread, errors, ordering, a difference between the OSes).
- Do not restate the signature, and do not tell how the body works. If a sentence must change when
  the body changes but the behaviour does not, leave it out.
- Do not name the callers of the item. A duty of the caller is contract.
- A reason that explains the contract may take up to 3 lines. A longer one goes into an ADR.
- Refer to other code with a rustdoc link (``[`Name`]``, ``[`Type::method`]``), never with a bare
  name in backticks: the docs build fails on a broken link. What cannot be linked is said in plain
  words, without the name. The item's own parameters, fields and variants, and the names of OS and
  library APIs, stay in plain backticks.
- Write no links in test docs: rustdoc does not check them. The test's name carries the scenario.

When you touch a file, do not add to its old comments. Delete the ones that no longer earn their
place, then run `python3 scripts/comments/comment_ratchet.py --update`.

The check is `python3 scripts/comments/comment_ratchet.py`. CI runs it, and a hook in
`.claude/settings.json` runs it on the edited file after each edit of a Rust file. To clean up old
comments, use the `/delete-comment` skill.

## Clicks

Attach every click handler through `toolcrab_ui::clicks`: `on_first_click` (the default, toggles
included: a double click counts once) or `on_each_click` (steppers, "+1", "next"). Clippy refuses the
raw `on_click` (`clippy.toml`); never `#[allow]` or `#[expect]` it at a handler. A control of a new
kind is added to `clicks.rs`. Why: `docs/adr/0141-every-click-handler-says-first-or-each.md`.

## Decisions

Before you call work done, ask: did this session decide something, with the owner, by research, by
a spike or by comparing options? If yes, write an ADR under `docs/adr/` in the same change, also
when the decision is not about code (process, tooling, release, scope):

- Say what was decided, why, which options were weighed and why they lost, and what the research
  found (numbers, sources), so that the next session does not redo it.
- Take the next free number and add the ADR to the index in `docs/adr/README.md`. The template is
  there too, and what counts as a decision.
- For Rust code, add the `Decision record:` line to the item.

## No shortcuts

A piece of work has three possible outcomes:

- Do it properly now.
- Do not do it, and say so in the final report.
- A real limit stands in the way (an OS, a library, a measurement, a cost): stop that part and give
  the owner the limit, the options and your pick. Never accept a limit on your own. After the owner
  accepts it, write a "known limit" ADR and put the `Decision record:` line on the item.

A workaround that hides a symptom and leaves its cause is a shortcut too. Remove code that no caller
uses; do not keep it "for later". Never leave a shortcut with nothing written: no "for now" code, no
stub, no silenced lint or ignored test without a reason, no swallowed error without the reason in
the item's doc. In code, the reason goes where the tool sees it: `#[expect(lint, reason = "…")]` or
`#[allow(lint, reason = "…")]`, `#[ignore = "…"]` on a test, an assert message. Commit no `todo!()`,
`unimplemented!()` or `dbg!()`.

The final report of a session or an agent names every shortcut taken and every part left undone. A
bug outside the change goes to a GitHub issue or the task's fix plan, not into a comment. The
reasons are in `docs/adr/0108-no-silent-shortcuts.md`.

## Before a pull request

Run what the `linux` job in `.github/workflows/ci.yml` runs:

```sh
packaging/changelog.sh "$(packaging/version.sh)"
python3 -m unittest discover -s site
python3 -m unittest discover -s packaging/macos
python3 -m unittest discover -s scripts/comments
python3 scripts/comments/comment_ratchet.py
python3 -m unittest discover -s scripts/adr
python3 scripts/adr/adr_links.py
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
RUSTDOCFLAGS="-D warnings -A rustdoc::private_intra_doc_links" cargo doc --no-deps --workspace --document-private-items
TOOLCRAB_OS_WORDS=macos cargo test --workspace
```
