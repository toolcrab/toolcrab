# 0142. An uninstall deletes what Toolcrab downloaded and keeps the person's own content

- Status: Accepted
- Date: 2026-12-29

## Context

`toolcrab uninstall` removes the app, its entries and what updates left beside it, but says nothing about the
folders in which Toolcrab keeps its files. The downloaded models there take gigabytes. The settings take
kilobytes, and a person who installs Toolcrab again, or removed it by mistake, would have to set up
everything anew without them. The history and the recordings exist nowhere else.

macOS has one folder for everything. Linux has one each for config, data, state and cache. Windows has one for the
config and one for the rest.

## Decision

- **An uninstall deletes the downloaded files**, because they can be downloaded again and take gigabytes. These are
  the models (`models` in the data folder) and the update downloads (`updates` in the cache folder).
- **The whole uninstall deletes them after the leftovers and before the program.** The app has quit by then and
  cannot write to them. While it still runs, nothing is deleted. `--integrations-only` never deletes them.
- **The clean-up after a removal by hand deletes them too** ([0139](0139-removal-watcher-asks-never-acts-alone.md)),
  because the Trash is the usual way to remove an app on macOS. It is the same step, with the looks before and after
  the delete and the rule for links. The question says before the answer what goes, with the size when it is known,
  and what stays, so the result does not name the folders that stay. This clean-up does not look whether the app
  still runs.
- **The Windows uninstaller deletes them too**, because it runs `toolcrab uninstall --yes` before it removes the
  program. It ends the command after 180 s, because the app alone may take 65 s to quit, and it removes the program
  also when the command failed.
- **The folders are looked up again right before the delete, and looked at once more after it.** Only a folder from that
  look is deleted, and the report says "deleted" only of a folder that is gone.
- **A folder that could not be deleted is a failure, and the program stays**, so that the command can run again.
- **The settings, the history, the recordings and the other content of the person stay.** The report names the
  folders that they are in. A folder inside another one is not named again. The runtime folder is not named, because
  it holds only the socket.
- **A link is never followed and never deleted through.** What it leads to may belong to another program. A folder
  counts as a link also when the folder of Toolcrab's around it is one, because a delete would go through that link.
  A link above Toolcrab's folders, such as a home folder on another disk, does not count. The report names such a
  folder and asks the person to delete what the link leads to. That is no failure, because a second run would keep it
  too.
- **The size of the downloaded files counts no link, and is unknown when a part cannot be read.** A smaller number
  would look exact and be wrong.
- **A folder without an absolute path is refused, and with it all the others.** Such a path depends on the folder
  that the command is started in, and shows that the environment is not as expected.
- **The report names the folders with the person's content also when the app could not be quit.** Nobody wanted them
  removed, so "not removed: Toolcrab is still running" would be wrong. A folder that stays is no failure.
- **When the paths cannot be told from the start, nothing is deleted, the report names no folder and a warning on
  stderr says why.** The downloads are then left and the program still goes. When the paths could be told for the plan
  but not for the delete, that is a failure like any other.

## Options considered

- **Keep everything unless the person asks with a flag.** It lost because the gigabytes would stay for everyone who
  does not know the flag, and the command goes away together with the program.
- **Delete everything, also the settings.** It lost because the settings take no room worth freeing and the content
  cannot be brought back.
- **Follow a link and delete what it leads to.** It lost because nothing shows whose files those are.

## Consequences

- After an uninstall Toolcrab's folders are still there, without the large files.
- All copies of Toolcrab share these folders, so another copy has to download its models again.
- A model that a person put into `models` by hand goes too.
- When the models are behind a link, they stay.

## Code

- `crates/toolcrab/src/uninstall/data.rs`: `own_data`, `OwnData`, `Folder`.
- `crates/toolcrab/src/uninstall/quit.rs`: `Outside`.
- `crates/toolcrab/src/uninstall/facts.rs`: `own_data`.
- `crates/toolcrab/src/uninstall/plan.rs`: `plan`, `plan_after_removal`, `Keep::Link`, `Keep::PersonsContent`.
- `crates/toolcrab/src/uninstall/run.rs`: `run`, `Real::download`.
- `crates/toolcrab/src/uninstall.rs`: `remove`, `after_removal`.
- `crates/toolcrab/src/removal_watcher/clean_up.rs`: `downloads`, `clean_up`.
- `crates/toolcrab/src/removal_watcher/window.rs`: `Texts::new`.
- `packaging/windows/toolcrab.iss`: `CleanUp`.
