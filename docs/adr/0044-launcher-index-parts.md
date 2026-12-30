# 0044. The file index has one part per walk, not per chosen folder

- Status: Accepted
- Date: 2026-12-28

## Context

The user can choose a folder inside another chosen folder, or the same folder through a link. Its
files must be listed once. A plan decides which folders are walked, and it changes when a disk
goes away or a link leads elsewhere.

## Decision

The index holds one part (`RootFiles`) for each walked folder.

- A chosen folder inside another one has a part of its own only when the walk of the outer one
  does not enter it. So the part that holds a file is the one with the deepest root around it.
- The state `Inside` or `SameAs` of a folder is the only record that its files are in the part of
  another folder. When a plan does not answer in time, such a folder keeps its state instead of
  becoming `NotAnswering`.
- A folder that cannot be used now keeps its old files, except when its real folder is now walked
  under another chosen path. Its files would then be in the index twice.
- A folder that is now read with another one gives up what it knew when its real path changed. It
  leads elsewhere, so its old part is not in the other folder.
- An inner folder is not walked by itself while the outer folder is unusable and its part is
  kept: the files of the inner one are still in that part.

## Consequences

- A disk that is away for a while does not empty the results.
- The state of a folder is data, not only a text for the Settings page. Overwriting `Inside` or
  `SameAs` loses the place of its files.

## Code

- `toolcrab_launcher/src/service/files/service.rs`: `Files::part_around`,
  `Files::look_and_plan`, `Files::apply`, `Folder::read_with`, `Folder::forget_files`.
- `toolcrab_launcher/src/service/files/roots.rs`: `FolderState`, `plan`.
