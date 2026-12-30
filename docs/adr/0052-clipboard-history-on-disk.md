# 0052. The clipboard history never loses or keeps entries by accident

- Status: Accepted
- Date: 2026-12-28

## Context

The history is a JSON file with image and formatting files beside it. How a damaged file is kept is
in [ARCHITECTURE.md, section 10](../../ARCHITECTURE.md#10-configuration-and-data). The history loads
on the watcher's thread while commands may already change it.

## Decision

**A damaged history**

- When the damaged file could be neither moved nor copied aside, it stays where it is and is never
  saved over: saving is off.
- While saving is off, every change of the history first tries again to put aside what could not be
  read, as a load does: a damaged file whole, or the unread entries alone. When that works, saving is
  on again and the change is saved, so a deleted text is gone from `history.json` too. The end of an
  undo and a `clear` that lists nothing try it as well. The retry is part of `save`, not of the
  removals alone: a new copy is lost at the restart just as a deleted entry comes back.
- The retry puts aside only what is still damaged as the load found it. A file that reads otherwise,
  such as a whole history in a folder that could not be opened at the start, may hold entries that
  were never listed. It is left for the next start, and saving stays off.
- A folder that cannot be opened counts as holding a history. Otherwise a save would replace that
  history once the folder opens.
- A change whose save failed, or wrote nothing because saving is off, is remembered as owed
  (`Superseded::owed`), and every later chance saves it: the next change, the end of an undo, once a
  minute, and the stop. Retries at the undo and the stop alone would lose the removal when Toolcrab
  is killed after the disk had room again.
- What is put aside is never read back by a load, but it can hold a text that the user deleted: a
  damaged file may name the same content. The attention item says so, names the file, also after a
  retry, and names "Clear all" as the way to delete it. Deleting one entry leaves these files, as
  they cannot be edited safely.
- The user's `clear`, of the unpinned entries too, deletes every file put aside, whole or of unread
  entries, as it means that no old history is left. The button's tooltip says before the first click
  and at the confirm step how many such files go too, also those of earlier runs. They are deleted
  only after the history was saved.
- An agent's `clear` leaves them: the user can undo it, and a deleted file cannot come back.
- Only regular files with the exact names a load gives are deleted: `history.json.broken` and
  `history.json.unread`, and both with a number. A link or a folder with such a name stays.
- The answers of `delete` and `clear` say how many damaged files went (`damaged_files_deleted`) and
  how many are still there (`damaged_files_left`). A link, and `history.json` itself while saving is
  off, count as still there. When the user's `clear` leaves one, a notice says it.
- The loaded entries and whether they may be saved are set under one hold of the history lock, so no
  change sees a loaded history that cannot be saved.
- An entry that the user or an agent removes takes its files with it, whether the save worked, failed
  or is off: a delete, a clear, the end of an undo, a password held back or expired. A removed image
  that stays on the disk is a privacy fault, and that weighs more than an entry that comes back whole.
  The index is still saved first. The files go too that the index on disk names for the same entry or
  the same content, as an unsaved change may have replaced them.
- A file that another listed or held entry uses stays. A held entry keeps its files until its undo
  ends, and an entry is moved between the history and a hold under one hold of the history lock, so
  no clear in between takes its files.
- A file that a new copy replaced or the limit dropped, which nobody asked to delete, goes only when
  the index on disk does not name it. While a save fails or saving is off, it waits, as its entry
  comes back at the next start.
- Copies that were never saved end with the run, so their files are deleted at the stop.
- A load leaves out an image entry whose image is gone, and the formatting whose file is gone. The
  index may still name files that a removal deleted, and an entry without its image shows nothing.
- When saving is still off after the retry, a `delete` or `clear` says that a restart may undo it. An answer that names
  only the removal would be false: the saved text comes back, without its formatting. One
  check decides it for every answer, `Shared::saving_off`: the command adds `"written": false`, as the
  audio presets do, and the texts and the notice of the window say it in words.
- `clear` saves `history.json` even when it removed no entry, if files were put aside. The
  load may have failed to save the file again. It would still hold the unread entries, and they
  would come back after `clear` deleted their kept copy.
- `clear` deletes the images and formatting files that the bytes of a file put aside name, except
  those that a listed or held entry uses or another kept copy names. The bytes are searched, as a
  damaged file cannot always be parsed.

**Entries**

- Formatting files have a name of their own for each copy. When the same content is copied again,
  only one set is kept, and the files of the other are returned as orphans to delete.
- When a likely password is held back, the user is told "not saved". So an earlier plain copy of the
  same text leaves the history too. This does not happen on Toolcrab's own write, which is the user
  choosing that entry.
- A style that turns bold off wins over the bold tag it stands on. Google Docs wraps a whole copy in
  such a tag.

## Consequences

- While a damaged file cannot be put aside, new copies are gone after a restart.
- While saving is off, each change reads `history.json` once more under the history lock, which a
  save already holds while it writes the same file.
- The service keeps in memory which entries with files the index on disk holds
  (`Superseded::saved`), as only that tells which files may go while a change is not saved.
- After a crash while saving is off, the files of that run's copies are still there. The next load
  that may delete orphans removes them. A load that cannot read the history deletes nothing,
  so they stay while `history.json` can be neither read nor put aside. The owner accepted this limit on
  2026-12-29.
- A history that could not be opened at the start is not loaded in the same run when it can be read
  later. The copies of that run are lost at the restart, and a deleted text comes back when the old
  history holds it. The owner accepted this limit on 2026-12-29.
- Code that merges entries must return the files it does not keep, or they stay on the disk.
- `clear` must keep its order: save first, then delete the kept copies.
- Entries that only a damaged file still held, pinned ones too, are gone after the user's `clear`.

## Code

- `toolcrab_clipboard/src/service/mod.rs`: `Worker::run`, `Worker::record`,
  `ClipboardService::delete`, `ClipboardService::clear`, `ClipboardService::drop`, `save`,
  `Shared::discard`, `Shared::saving_off`.
- `toolcrab_clipboard/src/service/store.rs`: `Store::drop_gone_files`, `Store::delete_set_aside`,
  `Store::put_aside_again`.
- `toolcrab_clipboard/src/commands.rs`: `removal`.
- `toolcrab_clipboard/src/ui/apps_logic.rs`: `deletion_text`, `clear_text`.
- `toolcrab_clipboard/src/service/history.rs`: `History::insert`, `remove_unmarked_same`.
- `toolcrab_clipboard/src/service/formatting.rs`: test `the_other_tags_and_inline_styles`.
