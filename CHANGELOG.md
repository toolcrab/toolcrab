# Changelog

What changed in each version of Toolcrab, newest first. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the versions follow
[Semantic Versioning](https://semver.org/). A version with a suffix such as `-beta.1` is a
pre-release.

## [Unreleased]

## [0.6.0] - 2026-12-30

### Added

- Read aloud: Settings → Read aloud → Portuguese numbers chooses whose number words Portuguese is
  read with. With Portugal, 16 is “dezasseis” and a thousand million is “mil milhões”; with Brazil,
  “dezesseis” and “um bilhão”, as before. Automatic, the default, follows the first Portuguese in
  your system's languages: Portugal for European Portuguese and the regions Unicode CLDR groups with
  it, such as Angola and Mozambique, else Brazil.
- Uninstall: `toolcrab uninstall` removes Toolcrab from this computer, after a question. It takes
  Toolcrab out of your agents, with its status line and hooks in Claude Code and its backups and
  unfinished copies of their settings, quits the app, gives other apps their volumes back (Linux, Windows), and removes
  the start at login, what updates left beside the app and, on Linux, the entry in the apps menu.
  On macOS it resets Toolcrab's permissions, unless another copy of Toolcrab is found, and moves
  the app to the Trash. An AppImage is deleted; for a `.deb` it names the command to run, and on
  Windows the system's own uninstaller removes the program. It also deletes the models and updates
  that Toolcrab downloaded, which can take gigabytes, and says so in the question. Your settings,
  history and recordings stay, and it names the folders they are in, so that you can delete them by
  hand. Entries of another copy of Toolcrab stay and are named. `--dry-run` only shows what would be
  removed and what would stay, and `--integrations-only` leaves the app running and in place and
  deletes no downloads. Run it without `sudo`: with it, the command refuses and changes nothing.
- Removal (macOS, Linux): when you delete Toolcrab without `toolcrab uninstall`, a small helper asks
  whether to take its entries out of your agents, its status line and hooks out of Claude Code, and
  its start at login away, and to delete the models and updates it downloaded. Your settings, history
  and recordings stay. Nothing is removed before you click “Remove them”. The installed app sets the
  helper up when it starts, and only while there is something to clean up; downloaded models or
  updates alone are enough. On Linux it needs systemd.
- `toolcrab app quit` quits the app from a terminal. Agents cannot run it.

### Changed

- Agents: Disconnect leaves the entry of another copy of Toolcrab alone while the agent also has one
  of this copy.
- Clipboard: Clear all also deletes a damaged history that was put aside as a whole, and says so
  before you confirm. An agent's clear still leaves it.
- Languages (Windows): the app's language, Translate and Portuguese numbers also look at the
  languages listed in the Windows settings under Time & language, after the display language.
- Per-app audio: when the system cannot say which sound device is the default, Toolcrab asks again
  by itself for about two minutes. `toolcrab audio outputs` tells when the default could not be read,
  and why.

### Fixed

- Agents: removing Toolcrab from Claude Code no longer removes the entry of another copy of Toolcrab
  in another scope: each entry is removed from the scope it is in. Without Claude Code's CLI, an
  entry in the local scope of the home folder is removed too.
- Agents: when an agent's own program is not found, `toolcrab disconnect-agents` removes the entry
  left in its settings, also from Codex' `config.toml`, or says what to delete by hand. Before, such
  an entry stayed without a word. In OpenCode, and in Claude Desktop on Windows, every settings file
  that can hold the entry is cleaned.
- Agents: Disconnect takes Toolcrab's hook out of a group it shares with your own hooks in Claude
  Code, and Update no longer adds a second one there.
- Agents: Connect works with OpenCode 1.17.0 and later 1.x versions; before, it failed on every 1.x.
  An older OpenCode is said to be too old. With an old and a new OpenCode entry, the status follows
  the one your version uses, and Update leaves another copy's entry in the other place alone.
- Agents: an entry with wrong arguments, or made for another agent, now offers Update; before, it was
  shown as connected.
- Agents: settings of Claude Code or OpenCode that hold half of an emoji, as a cut text leaves it, can
  be read again. Before, Connect, Update and Disconnect failed on them.
- Uninstall (Windows): the uninstaller also deletes the backups Toolcrab made of your agents'
  settings, and takes its status line and hooks out of Claude Code even when the saved copy of your
  own status line cannot be read. It now deletes the models and updates that Toolcrab downloaded too.
  Your settings, history and recordings stay.
- Agents: connecting Hermes Agent now works; before, Connect always ended without a connection. It
  needs Hermes 1.0 or newer, and Toolcrab says so for an older one. When Hermes refuses, its reason
  is shown. An entry turned off in Hermes is shown as turned off, and Connect replaces it.
- Agents: an entry turned off in Codex or OpenCode is shown as turned off; before, it was shown as
  connected. Connect turns it on again. In OpenCode its other settings stay; in Codex the entry is
  removed and added anew. When Codex gives a reason why it keeps the entry off, the row shows it and
  Toolcrab leaves the entry as it is. When the entry holds an old path of Toolcrab, Update is
  offered. When it stays off after Connect, the row says that another settings file of the agent may
  be the cause.
- Agents: an entry that asks for an update can also be disconnected from its row; before, the row
  offered only Update. The Agents tab offers Disconnect for such an entry and for one that is turned
  off.
- Agents: the status that asks for an update now says “registered with another command” instead of
  “another path”, as the arguments may differ too.
- Claude Code: when the saved copy of your own status line cannot be read, Toolcrab's status line
  and hooks are no longer removed without putting yours back. Nothing is changed, and the message
  names the file to repair.
- Update (macOS): when Toolcrab can neither put a new version in place nor put the installed one
  back, About says so and under which hidden name the installed one is, until the app is back in
  its place. An app left hidden in an Applications folder by a failed move to Applications is told in
  the same way. `toolcrab update status` tells both in the new field `stranded`. When the hidden app
  is in an Applications folder and this copy can take its place, About has the button Move to
  Applications, also after you answered Not now to the question at the start.
- Update (macOS): two Toolcrab apps in one folder no longer delete each other's hidden copy.
- Update (macOS): Toolcrab started through a link is recognised as the installed app, so it gets
  updates.
- Update (Linux): an AppImage you changed by hand while Toolcrab runs is no longer overwritten when
  its size and date stayed the same. A new date alone no longer stops the update.
- Clipboard: deleting an entry or clearing the history always deletes the images and formatting too,
  once Undo is no longer offered, also when the history cannot be saved.
- Clipboard: a deleted text no longer comes back after a restart because the history could not be
  saved at that moment, for example on a full disk: Toolcrab saves it as soon as it can. After a
  damaged history file could not be put aside, it tries again with every change. Until the history is
  saved, deleting and clearing say that a restart may undo them.
- Clipboard: a history in a folder that could not be opened at the start is no longer replaced once
  the folder opens.
- Clipboard: Undo and Keep say when the entry could not come back because the history is full.
- Clipboard: a deleted entry brought back with Undo, or a password kept with “Keep”, no longer lands
  above copies you made after it.
- Dictation: when a change to a text action, a voice command, a replacement, a tag or the text of a
  dictation is refused, the form stays open with what you typed and says why, in the language of the
  app. Before, it closed as if the change was saved. Until the answer is there, the form takes no
  typing. The row of a dictation says why a text action was refused, too.
- Dictation: when removing a phrase, a voice command or a replacement is refused, the reason shows
  under that command or under the list of replacements.
- Dictation: when “Always” is refused on the offer to always write a word in a certain way, the
  reason shows and the offer is there again. Before, the offer was gone.
- Dictation: removing two phrases of your own voice command quickly no longer brings the first one
  back, and a phrase that is being added is no longer lost when you remove another.
- Dictation: a double click on a remove button in the settings or in the row of a dictation removes
  one entry. Before, the second click could remove the next one, or press Add after the last
  replacement was gone.
- Dictation and Text: a double click on a text action no longer cancels it at once, and one on its
  Cancel no longer starts an action again or presses Undo.
- Double clicks: the second click no longer lands on what took the place of the first button. One
  timer, clipboard entry, app rule or attention item is removed, not the next one too, and buttons in
  the rows of a list act once, on that row. A double click on Deny no longer allows the agent, one on
  Update in About no longer cancels the update, one on Keep no longer copies the password, and one on
  “Force stop” no longer answers its own question.
- Settings: a double click on a switch or a check box changes it once, and its second click no longer
  changes a switch that moved under the pointer.
- Launcher: pressing the remove button of a searched folder never removes another folder that moved
  there before you let go.
- Dictation: with “Show the text before sending” on, a text that is changed from outside the
  panel during the preview, by an agent, a text action or you, is no longer sent at once: the preview
  waits.
- Dictation: an edit you save in the list while the same dictation is open in the review panel is no
  longer lost when you paste, copy or close there: the panel shows the new text, unless you typed in it.
- Dictation: deleting a dictation, a speech model, a tag or all finished prompts says why when it
  fails. Before, nothing was said. A discarded recording that could not be deleted is shown in the
  list at once, with the reason; before, it came back only after a restart.
- Failures: when a dictation, a text action, a model download, the deletion of a text model, a module
  or the start at login fails, Toolcrab says what happened and what to do in the app's language. The
  technical detail is in the log.
- Start at login: when a change fails, the reason stays on the row until it is solved or you change
  the setting.
- Failures that appear below the visible part of a popover tab, a tool or the strips of the mixer are
  scrolled into view.
- Popover and tools: each tab and each tool opens at its top. Before, it opened as far down as the one
  shown before it.
- Dictation and Text: a sentence that is cut to fit shows in full in a tooltip.
- Dictation: a dictation you start and finish in Toolcrab itself is copied without the wrong reason
  “another app is in front” or “pasting is not allowed yet”.
- Dictation: a corrected name with a letter such as “ł”, “ő” or “ў” is learned only when it sounds
  like the words that were heard, as other names are. Before, an unrelated one was learned too.
- Read aloud: an amount that names its currency twice, such as “5 € euros” or “R$ 5 reais”, is read
  with the currency once.
- Read aloud: French short forms before a currency are read in full: “5 M€” is “cinq millions
  d'euros”, “3 Mds €” “trois milliards d'euros” and “200 k€” “deux cent mille euros”.
- Read aloud: Italian ordinals are read after an article with no noun: “al 3º” is “al terzo”, and
  “l'8º” is “l'ottavo”.
- Read aloud: Italian and Portuguese temperatures such as “5º stasera” and “5º abaixo de zero” are
  no longer read as “fifth”.
- Read aloud: Italian articles are shortened before a number that starts with a vowel: “il 8 dicembre”
  is “l'otto dicembre”.
- Read aloud: an Italian number before “mila” is read as one word: “21 mila” is “ventunmila”.
- Read aloud: the years of an Italian range such as “1990-1995” are read as years, not as two long
  number words.
- Read aloud: a phone number written without spaces is read as a phone number in Italian, Spanish,
  French and Portuguese when a word before it tells that it is one, as in “Chiamami al 3456789012”.
  Before, Italian read it as billions.
- Read aloud: in the same languages, a word that always means a phone, such as “teléfono”, may stand
  further before the number: “El teléfono de la casa de mi madre es el 612 345 678.”
- Read aloud: French “M.” is read as “monsieur” also after a greeting and other common openers, as in
  “Bonjour M. Dupont”.
- Read aloud: German no longer reads half of an amount such as “US$ 5” (“USfünf Dollar”); it stays
  as written.
- Read aloud: English sentences such as “Turn left after 200 meters.” next to German text no longer
  get German number words, and neither does a Russian “3 кг” or an English “Newer version needs
  16 GB.”
- Read aloud: numbers are read as words also in a sentence that quotes one word in another script, as
  in “Das Wort «мир» hat 3 Buchstaben.”
- Read aloud: a sentence whose language is not clear, such as a short one, is read with the voice of
  the nearest sentence whose language is. Before, it got the voice of the default language.
- Text: Kazakh text is no longer taken for Belarusian when it is translated or summarized, and a
  Russian or Ukrainian text with a Kazakh name in it is recognised.
- Homebrew: in the popover and the island, a failed operation has the Log button, and when Homebrew
  could not be started, the reason. Before, only the failure was shown.
- Processes: stopping a process that listens on several ports asks once, in the row you clicked.
  Before, the question stood in each of its rows, and confirming it in the lower one did nothing.
- Processes: a Stop question left open in one view no longer keeps the other view from showing new
  servers or processes and removing ended ones.
- Timer: when the list already holds 20 timers, starting another one says so. Before, nothing
  happened.
- Timer: a message under the time field that needs two lines no longer covers the first timer.
- Per-app audio: without an output or input device, the quick mute buttons say “No output” or “No
  input” instead of that the device has no mute control.
- Per-app audio: the master slider no longer keeps the volume of the device before when the volume of
  the new one is not known.
- Per-app audio (Windows): a boosted app can no longer stay silent for up to 3 seconds because
  another app closed just as Toolcrab started to control it.
- Per-app audio (Windows): in a window of certain widths, the play button of an app no longer
  makes its volume slider too short; the row takes two lines there.
- Per-app audio: with “Playing apps first” on, an app that only follows the master equalizer is no
  longer sorted as if you had changed it.
- Per-app audio (Linux): an app you no longer send to another device goes back to the device that is
  the default now. Before, it went back to the one that was the default when you sent it away.
- Per-app audio (Linux): an app gets its own volume back also after a change of its volume failed.
- The buttons at a selection and copy on select (macOS): after a drag that the app says selected
  nothing new, for example of a tab in a browser's side list or of a 3D view, the buttons no longer
  appear and copy on select no longer copies.
- macOS: showing a file in Finder or opening a link no longer freezes Toolcrab for as long as the
  system does not answer; it waits at most two seconds.
- Linux: the library Toolcrab talks to the desktop with (zbus) is updated to fix RUSTSEC-2026-0724:
  one message with an unknown header field could cut Toolcrab off from the desktop.
- Linux: when Toolcrab cannot ask the file manager to show a file because the system gives it no new
  thread, the file's folder opens at once. Before, nothing opened.
- Linux: when showing a kept copy of the settings file opens its folder instead, as without a file
  manager service, the notice goes away only once the folder opened. Before, it went away even when
  nothing opened.
- Linux: when files in several folders are shown and the program that opens one folder cannot start,
  the other folders are still opened.
- Tooltips: a word too long for one line is no longer cut inside the key hint after it, and Korean
  text breaks only at spaces.

## [0.5.0] - 2026-12-27

### Added

- Launcher: a new tab with the installed apps, the most used first. Type a few letters (a small
  typo is fine) and press Enter to open one. `toolcrab launcher list` and `toolcrab launcher open`
  do the same in a terminal. Agents may list the apps but never open one.
- Launcher: Toolcrab's own actions stand next to the apps: keep awake, start a timer, pick a
  colour, start a dictation, open a module and more. A click or Enter runs one; a switch such as
  Keep awake shows its state and leaves the list open. All, Apps, Actions and Files under the
  search field choose what is listed. Only you can run an action from the list, never an agent.
- Launcher: it finds your files by name. From the first time you open the launcher it searches the
  names in your Desktop, Documents and Downloads folders; before that it reads no folder. One that
  does not exist is left out. Settings → Launcher switches this off or changes the folders, and
  names them before the first opening; a folder you add there then joins them, and the search
  starts at once. When you empty the list, Files under the
  search field offers the three folders again, and so does All when you type. The search reads the names, dates and sizes there, never what is in a file. All shows the
  files that match beside the apps and actions, Files shows the files alone. Agents cannot search your files or change
  the folders.
- Launcher (macOS): when macOS does not let Toolcrab read one of the searched folders, or Desktop,
  Documents or Downloads inside one, All and Files name that folder above the list, also before you
  type, with the button “Open System Settings”. Find Toolcrab in the list there, allow the folder
  and come back: it is read again by itself, and when you open the launcher within 10 minutes, your
  text and the chosen filter are still there. The second button, “Don't search these folders”, takes
  the refused folders out of the list instead, and the notice goes; Settings → Launcher adds them
  again. Settings → Launcher and the permissions in Settings → General name a refused folder too and
  have the button to System Settings. The question macOS asks about these
  three folders says why Toolcrab reads them and what it reads, and the launcher stays open while
  you answer it.
- Launcher: a click or Enter opens a file in its usual app. A program or a script is shown in its
  folder instead. The folder button on the row, or Cmd+Enter (Ctrl+Enter on Windows and Linux),
  shows any file in its folder.
- Launcher: a file that is still in the cloud is found too, with a cloud mark, and the search
  never downloads it. A network disk inside a chosen folder is searched only when you add it to
  the list itself.
- Launcher: new files show up after you open the launcher again. A large folder is read again when
  its last reading is more than 5 minutes old, or when a search finds no file: the launcher looks
  once more before it says that nothing matches. Under that line it names the folders it searched
  and the chosen ones it could not search. While a folder is read for the first time, All
  and Files say so when you type. Refresh, beside the four choices while Files
  is chosen and in Settings → Launcher, reads all folders at once.
- Launcher: under Files and All the best matching file stands on top, and the other files stand
  under headings by time, the newest first: Today, Yesterday, Past 7 days, then months and years. A
  file counts by the later of the dates it was created and changed. Each heading shows how many
  files match in that time. A click on it lists the best matches of that time alone; the arrow in
  the heading or Escape goes back.
- Launcher: when more than 20 files that match lie in one folder and have a date in the same minute,
  as after unpacking an archive, they show as one row: the folder with their number. A click
  or Enter lists them; the arrow in the heading or Escape goes back.
- Launcher: before you type, Files offers up to five files to continue with: those you opened from
  the launcher, changed or added in the last 30 days, the newest first. Each says why it is there
  and how long ago that was. Toolcrab takes them from the dates in your chosen folders and from what
  you opened in the launcher, not from the system's list of recent files. The crossed-out eye beside
  Continue turns this off, and so does Files to continue with in Settings → Launcher.
- Launcher: a microphone button in the search field takes one spoken phrase as the search text,
  when Dictation is on. It opens nothing by itself.
- Launcher: while the speech model is not downloaded, a click on the microphone says so under the
  search field, with the size of the download and a Download button. The line then shows how far
  the download is, with Cancel, and Try again after a failure.
- Launcher: a button with a magnifying glass opens the launcher window in the centre of the screen.
  It is the first one above the tabs, also when you chose your own buttons there, and it stands on
  the Launcher page of the main window; the tray icon's menu has a Launcher entry. Each shows the
  hotkey when one is set.
- Launcher: a hotkey can open the same list with large rows in the centre of the screen from any
  app (Settings → Launcher; none by default), and closes it again; `toolcrab launcher_window open`
  and `close` do it from a terminal. With several displays it opens on the one under the pointer on
  a Mac and in an X11 session, and on the primary one on Windows and in a Wayland session.
- Launcher (macOS): you can drag a file, a folder or a package from its row into another app, such
  as Finder, Mail or a chat. Escape ends the drag while it is still inside the window. A file that
  is still in the cloud and a row that stands for many files cannot be dragged.
- Launcher: when you type under Files or All, a strip of bars above the files shows when they
  are from: one bar for each time that has matches, a taller one for more. A click on a bar, or
  Enter or Space on it, lists the best matches of that time alone; the same bar again lists all
  times, or all of the past 7 days when you typed "last week". The strip scrolls sideways, and Tab
  goes from bar to bar.
- Launcher: under Files the launcher window shows the selected file on the right: its name, its date
  and size, and a large picture once the selection rests for a moment. On a Mac the picture comes
  from Quick Look: an image, a page of a PDF, a still of a video or a document. On Linux it shows
  only when the system already has one, and on Windows there is only the icon of the file's kind.
  Before you type, no picture shows until you press an arrow key. A file that is still in the cloud
  has none, as a picture would download it, and neither has a package or a row that stands for many
  files.
- Launcher: under All and Files you can type or say a phrase, such as `pdf from last week about the
  invoice`, `photos from december` or `videos yesterday`. Toolcrab understands one kind of file and
  one time in it; every other word but small ones such as "from" and "the" must be in the file's
  name. Under All the apps and actions are still matched with the whole text. It understands
  English, Ukrainian, Russian, German, Spanish, French, Italian, Japanese, Portuguese and Turkish at
  once, whatever the language of the app. The time is today, yesterday, the day before yesterday,
  the past 7 days ("last week" means these too), last month, a month by name, this week (from
  Monday), this month, this year, last year, the weekend, last weekend, a weekday before today ("on
  friday", "since friday"), a number of days ago ("3 days ago"), the last days, weeks or months by
  their number ("last 30 days", "past two weeks"), or a year ("from 2023"), and the list covers all
  of it. A weekday or a year alone, as in `invoice 2023`, stays a part of the name. Japanese needs a
  space between the words. A word Toolcrab does not know stays a part of the name, so the list can
  be empty. When a phrase finds no file, the whole text is searched as a name, so `film script`
  finds `Film script.docx`; the row Understood then shows its words outlined.
- Launcher: the row Understood, above the bars, shows the kind and the time found in the phrase,
  under All also when no file is found: then it stands below the apps, with the line that no file
  matches. The time is outlined instead of filled when it is not what
  the list shows, as after you chose all times. A click on either one puts its words in quotes in
  the search field, and they are searched in the names instead. You can type the quotes yourself:
  `"last week" pdf`. One word alone, such as `december`, is always a name.
- Per-app audio (Windows): the equalizer for one app and the master equalizer now work on Windows
  too, from build 20348 (Windows 11). While an equalizer is not flat, the app's sound comes 20–40 ms
  late, and the Windows volume mixer shows the app at about 0 %. It does not play below 10 % volume,
  for an app that plays on two devices at once, or for one whose sound comes from a helper process.
- Per-app audio (macOS, Windows): a new equalizer mode, Points. Choose Points instead of Sliders in
  an equalizer's row to get a graph with up to 10 points. Double-click an empty place, or press Add
  point, to add one, and drag it to change its frequency (20 Hz to 20 kHz) and its gain (-12 to
  +12 dB, in steps of 0.5 dB). A point is a peak, a low shelf or a high shelf, and you can set its
  width. From the keyboard, Tab reaches a point, the arrows move it, Delete removes it, Enter goes
  to its controls and Escape goes back to the point. Agents and the command line can use `points`
  (`toolcrab audio equalizer Music --points 100:3,2500:-4:2`).
- Per-app audio (macOS, Windows): your own equalizer presets, up to 12. Save preset in an
  equalizer's row keeps its curve, from Sliders or Points, under a name you choose, and the preset
  becomes a chip beside the built-in ones in every equalizer. Save under the same name again to
  replace it: it then changes in every app that uses it. Edit presets renames and deletes them; an
  app that used a deleted preset keeps its sound as its Custom curve. Agents and the command line
  can use `audio.presets`, `audio.preset_save`, `audio.preset_rename` and `audio.preset_delete`,
  and `saved` on `audio.equalizer` and `audio.master_equalizer` plays one
  (`toolcrab audio equalizer Music --saved Night`).
- Per-app audio (macOS, Windows): when an equalizer or a volume above 100 % cannot play for an app,
  the app's open equalizer row or panel says why, and a warning mark shows on its closed row or
  strip. Before, the reason was only in a tooltip.

### Changed

- Per-app audio: the master equalizer is now a setting, Settings → Audio → Master equalizer, off by
  default. The setting explains what it costs: while the master is not flat, Toolcrab captures the
  sound of every app without its own equalizer and plays it again, so a short delay or a crackle is
  possible. A line in the master's equalizer row says so while it plays. If you already use a master
  equalizer that is not flat, it stays on after the update.
- Per-app audio: a thin bar under a mixer button shows that its setting changes the sound now: the
  volume, the balance, the output device or the equalizer. In the strips, the bar under the button
  that opens the panel sums up what the panel changes, and its tooltip lists it. A lit button now
  means only that its row is open.
- Window background (macOS): choose what is behind the content of Toolcrab's windows, in Settings →
  General → Window background. Solid is a plain colour. Transparent shows what is behind the window.
  Blur shows it blurred. Glass is the frosted glass of macOS 26 and later; an older macOS does not
  offer it and shows Blur instead. Background opacity, below it, goes from 60 to 100 % in steps
  of 5. A change shows at once in every window. While Reduce Transparency or Increase Contrast is on
  in System Settings, the windows stay solid, and your choice is kept for later.
- The windows look different by default (macOS): their background is now Glass at 70 % opacity, or
  Blur before macOS 26, so what is behind them shows through. To get the old look back, choose Solid
  in Settings → General → Window background. On Windows and Linux nothing changes: the windows stay
  solid.

### Fixed

- The buttons at a selection and copy on select (macOS): dragging a video's seek bar or another
  slider in a browser no longer shows the buttons when no text was selected.
- Tray icon: a click on it closes the open panel again after a mark (keep awake, a timer, a
  recording) appeared beside the icon. Before, the panel closed and opened again at once.
- Per-app audio (Windows): an app boosted above 100 % that plays nothing no longer keeps the
  computer from going to sleep. Toolcrab stops its copy of the sound after 10 seconds.
- Per-app audio (Windows): a volume you set in the Windows mixer is no longer overwritten with an
  older one when you change it while a boosted app plays nothing, or after Toolcrab ended
  unexpectedly.
- Per-app audio (Windows): two running copies of one program each get their own volume back.
- Per-app audio (Windows): the sound of a boosted app no longer drops out when another app starts
  to play or its volume changes.
- Per-app audio: inside an open equalizer the mixer's keys (the arrows, M, R, Backspace) no longer
  change the app's volume, mute it or select another app.
- Per-app audio: a screen reader now says which app or device the mixer's sliders and buttons belong
  to, and its press on an app's row or strip no longer moves the volume.
- Updates: Cancel ends a download at once when the network hangs. Before, it went on until the
  network gave up, 30 to 60 seconds later, and then showed as failed.
- Updates: Cancel now also counts in the last moments, while the download is checked or, on a Mac,
  unpacked. Before, the update still ended as ready to install. The downloaded installer is removed,
  and the version is offered again.
- Updates: Cancel, Install and Cancel again in quick succession now leaves the download cancelled.
  Before, the second Cancel could get lost.
- Clipboard history: a copied line of code such as `password: config.get()`, `token: null` or
  `let password = env.PASSWORD` no longer counts as a likely password, and neither does a key with
  no value (`password= host=db`) or a long name of a branch or a picture. Code that could be a real
  password, such as `password: input.value`, still counts.
- Clipboard history: more passwords and keys are recognised: one with more text behind it on the
  line (`psql password=hunter2 host=db`), one after `:=` or `=>`, names such as `PGPASSWORD` and
  `encryption_key`, a known token right before the full stop of a sentence, and more kinds of
  Stripe, Slack and GitLab tokens.
- Clipboard history: a long text gets the same answer every time it is checked for a password, and
  a line that ends in very many closing brackets is checked in milliseconds instead of seconds.
- Processes: Stop works again on a process that got the number of an ended program that had started
  Toolcrab. Before, Toolcrab took it for that program and refused until a restart. The programs
  Toolcrab really was started from stay protected, also when the system does not name them at first.
- Model downloads: a download you cancel no longer ends as “Download failed” some time later when
  the connection hangs. When you download another model while one still downloads, the first stops
  and the new one shows as downloading at once, with Cancel. Before, it looked as if nothing had
  started until the first had stopped.
- Dictation: recordings that wait for the speech model are now transcribed as soon as it is there,
  also when you cancelled its download and started it again. Before, they could go on waiting.
- Dictation: after you chose a speech model that is not downloaded while recordings were being
  transcribed, “Say the phrase” now says that the model is missing instead of that a dictation is
  being transcribed, and the recordings that wait are transcribed oldest first once it is there.
- Dictation: a recording you stopped while its first words were being transcribed now says that it
  waits for the speech model when you then choose one that is not downloaded. It keeps the words it
  has, and the rest is transcribed once the model is there. Before, it said “Transcribing…” though
  nothing ran.
- Dictation: a recording you stopped with Escape stays only in the list, also when Toolcrab was
  restarted before its words were transcribed. Before, its text could be copied or pasted once the
  speech model was there.
- Dictation: after Escape the panel no longer goes on showing “Saving…” while the recording waits
  for the speech model. It says that the recording is saved and closes after the usual time.
- Dictation: with “Show the text first”, a text whose review panel is no longer open is only saved in
  the list, and a notice says so. This happens when Toolcrab was restarted before the words were
  transcribed, when a newer dictation took the panel, or when you retry a failed one. Before, it
  was copied and could be pasted without you seeing it.
- Dictation: “After stopping” is now decided when you stop. If you change the setting while a
  recording is still being turned into text, the change applies to the next dictation, not to that
  one. Before, a text you wanted to see first could be pasted, and a text to be pasted could be
  only saved.
- Dictation: a recording started in Toolcrab’s own window no longer replaces what is on the
  clipboard when its review panel is gone, for example after a restart. It is saved in the list.
- Dictation: when an older recording gets its text while you review a newer one, its text actions no
  longer take the panel away from the newer text. The older text is saved in the list, and a
  notice says so, also when its text actions were skipped because another one was running.
- Dictation: words you added to a text now give the notice “Dictation saved” when the review panel is
  gone by the time they are ready, for example after a restart. Before, nothing was said. This also
  holds for a text that an earlier restart had interrupted.
- Dictation: when a recording stopped with Escape turns out to have no words, the panel now says
  “Nothing heard”, also when it already said that the recording is saved, even minutes ago. It says
  nothing if you closed that message yourself, are already recording again, or if another
  dictation is still being turned into text or is in review.
- Dictation: a recording stopped with Escape that you try again after a failure stays in the list,
  also when no words are found. Before, it was deleted without a word.
- Dictation: when you close the review panel before the text is ready and that cannot be saved, for
  example because the disk is full, the panel closes and a notice says why. The text is not pasted
  or copied; it stays in the list.
- Dictation: in the form of a voice command of your own, Space and Enter now choose “Insert a text”
  or “Stop the recording”. Before, only a click did.

## [0.4.1] - 2026-12-19

### Changed

- Read aloud: a paused reading no longer wakes Toolcrab 100 times a second. While paused it
  checks once a second; resume, a move to another sentence and the end still act at once.
- Clipboard island: the cards stay smooth while scrolling with very long copied texts. A card
  now reads only the lines it shows, and the cards no longer copy the whole history on every
  frame.

### Fixed

- Read aloud: a text with a NUL or another control character (copied from a terminal, a PDF or
  a hex viewer) no longer stops the reading as refused. Terminal colour codes such as `\x1b[0m`
  are skipped, and any other control character but a line break or a tab is read as a space.
- Read aloud: words such as `Node.js/Vue.js`, `v1.2/1.3` or `1/2.5` are read again instead of
  being dropped as file paths. A path such as `src/main.rs` or `~/notes/todo.md` is still left
  out.
- Read aloud (Russian, Ukrainian, English): an abbreviation spoken letter by letter, such as
  ФСБ, США or FBI, no longer comes out rushed or cut off: its piece gets time for each letter
  name. A word in capitals that reads as a word (NASA, НАТО) and a text written all in capitals
  keep the time they had.
- Dictation: an edit that cannot be written (a full disk, a folder that cannot be written)
  is now reported as failed and the dictation keeps its old text; before, the edit showed as
  saved and was gone after a restart. In the review panel, Close, Copy and Paste of a changed
  text then say "Could not save the dictation" and leave the panel open with the edit; an
  unchanged text writes nothing and never holds the panel.
- Dictation: when Text actions after stopping were due while another text action was still
  running, the text was pasted (and with Paste and Send also sent) without them. It now opens
  in the review panel with a notice instead, as after a failed action; only where the panel
  cannot show is it still pasted.
- Dictation: a second dictation that finished while the first was still being pasted or sent
  took its place: the first was not pasted, or its Enter was not pressed and both texts went
  out as one message. The second now waits until the first is pasted and sent.
- Clipboard history: when the history could not be saved (a full disk, a read-only folder) or
  Toolcrab quit at the wrong moment, an image or the formatting of an older entry could be lost.
  The files of a dropped or replaced entry are now deleted only after the history is saved, and
  files no saved entry names are cleaned up at the next start.
- Text actions: translating or cleaning up a long text no longer fails after the whole answer
  has streamed in. The answer may now use all the room the text model has, a text too long for
  that room is refused at once with "The text is too long", and an answer that still runs out of
  room is kept as the result, with a line saying it is cut (Undo brings the text before back).
  This holds in the text window and for dictation's text actions. An automatic action whose
  result is pasted with no review panel shown never pastes a cut answer: it counts as failed,
  and the text from before it is pasted.
- Text actions (Linux, Windows): Cancel on a long text stops about four times sooner while the
  model is still reading the text (on a slow processor about 4 seconds instead of 15), and
  quitting Toolcrab while a text action runs no longer freezes the app: it waits at most two
  seconds for the action to stop.
- The buttons at a selection and copy on select (macOS): dragging a web map or a page that
  pans with an open or closed hand cursor no longer brings the buttons back, nor copies, when
  something was selected on the page before: neither a text still selected elsewhere on the
  page nor the app's Copy. A double click on such a map no longer brings them either.
- Copy on select (macOS): a browser or an Electron app that was busy while Toolcrab switched
  its Accessibility tree on no longer keeps that switch on after copy on select stops or
  Toolcrab quits. Toolcrab now switches it off at the end even when the app did not answer,
  asks once more when switching it off fails, and logs a warning if it still did not work.
- Copy on select (macOS): Toolcrab no longer switches on the Accessibility tree of a browser or
  an Electron app that did not answer whether it was on. Such an app, when it answered late,
  could keep the switch on after Toolcrab was done, or have it switched off under VoiceOver or
  another tool that had it on. Toolcrab now switches it on only when the app says it is off.
- Copy on select (Windows): a selected text was recorded twice, first as a selection and then
  again as an ordinary copy, which took the selection mark off its entry and saved the history
  a second time. Toolcrab now knows its own copy however far one write moves the Windows
  clipboard's count; a copy you make right after it is still recorded as yours.
- Per-app audio (macOS): when the output device changes its sample rate while an app plays
  through Toolcrab (a Bluetooth headset switching to its call profile, a lossless track
  switching to 96 kHz, a new rate in Audio MIDI Setup), the app's equalizer and the master
  equalizer now follow it. Before, every band sat at the wrong frequency, and the fades, the
  limiter and the spectrum kept the old rate, until the app's sound was rebuilt for another
  reason.
- Per-app audio (Windows): an app boosted above 100 % no longer crackles when it plays loud or
  when its volume slider moves. Its gain now glides from one buffer to the next, a loud passage
  is lowered smoothly and rises back slowly, and the boost fades in when it starts and after a
  pause, as on macOS since 0.4.0.
- Agents and the CLI (Linux, Windows): `audio.equalizer` and `audio.master_equalizer` are no
  longer offered where there is no app equalizer, and `audio.set_output` and `audio.app_output`
  no longer where the system does not let Toolcrab choose the output device. A call answers
  that the command is not available on this system.
- Command line: a command whose output goes to a program that stops reading early, such as
  `toolcrab clipboard list | head -1`, no longer ends with an error and leaves an error report
  that the app then offers to send. It now ends quietly.
- Packages: THIRD-PARTY-LICENSES.txt now also holds the MIT licence texts of omnivoice.cpp and
  its ggml, the speech engine of read aloud on macOS.

## [0.4.0] - 2026-12-19

### Added

- Per-app audio (macOS): an equalizer for one app. The Equalizer button in an app's mixer row,
  next to Balance, opens a row of presets under it: Flat, Rock, Pop, Jazz, Classical, Bass
  boost, Treble boost, Vocal and Custom (the app's own curve), and under them ten band sliders
  (31 Hz to 16 kHz, -12 to +12 dB) that show the curve playing; dragging one changes the sound
  live and turns the choice to Custom; Reset after the presets sets the Custom curve back to
  0 dB. A click changes the sound at once, gliding over a few milliseconds so it never clicks;
  the button is highlighted while the sound is not flat, and the choice is remembered with the
  app's volume. Agents and the command line can use `audio.equalizer` (`toolcrab audio
  equalizer Music bass_boost`, or `--bands` with ten values in dB for an own curve);
  `audio.list` shows each app's choice and the curve it plays. Linux and Windows do not have it
  yet; an equalizer saved on a Mac is kept there but not played.
- Per-app audio: a new mixer layout, Strips, now the default (Rows can be chosen in Settings →
  Audio → Mixer layout). The island and the main window show vertical channel strips side by
  side, like a hardware mixer: Speakers and Mic always at the left (the header's
  device-controls button is for rows only; the Mic level still waits for its listen button,
  which sits beside the Mic's mute button and turns green while on), then one strip per app (scrolling sideways when they do not
  fit), each with its name, a level meter beside a fader with marks at +6, +4, 0, -6, -12, -20
  and -40 dB, the volume and its dB, and icon buttons to mute it and to select it (the selected
  strip gets a thick green frame; ← → move the selection, ↑ ↓ change its volume, M mutes it,
  R sets an app back to 100 %). The selected strip opens a panel under the strips with its icon
  and full name: for an app, Reset to 100 %, play / pause, its output device, its balance and
  its equalizer; for Speakers, the output device, the device balance and the master equalizer
  (each where the system and the app offer it); selecting it again closes the panel. With
  Settings → Audio → Scroll to the strip's panel when a strip is selected (shown in Strips,
  on by default) selecting a strip also glides the page smoothly until its panel shows (it
  jumps when the system asks to reduce motion; your own scroll stops it). The output picker,
  the input picker and the sort button (playing apps first) share one line right above the
  strips, with a thin line between each. Drag an app strip by its name sideways to put the
  apps in your own order: an accent line shows where it lands, the dragged strip dims, the
  strips scroll near their ends, Esc or a release outside the strips changes nothing; ⌥⇧← and
  ⌥⇧→ move the selected app strip one place. It is the same order the rows use. The whole layout scrolls up and down when the window or the island is too short.
  Over the app strips an up-down scroll moves the page and a sideways one (a trackpad swipe,
  Shift + wheel, a sideways wheel) moves the strips. The menu-bar panel always shows rows. A wide app row now shows the dB after the percent, such as `50% (−12 dB)`; on macOS
  the Speakers and Mic volumes show the device's own dB too, in the strips and in wide rows.
- Per-app audio (macOS): a master equalizer that every app plays unless it has its own choice;
  an app's own choice, Flat included, replaces the master curve rather than adding to it. While
  the master is Flat nothing changes and the sound plays directly, and an app that only follows
  it while playing to its own device (AirPlay, HDMI) is left alone there. In the mixer's rows the
  Speakers row has an equalizer button that opens the master's presets and band sliders under
  it, and an app's equalizer row starts with Default, which has the app follow the master (its
  sliders then show the master curve; moving one gives the app its own Custom curve). Agents
  and the command line can use `audio.master_equalizer` (`toolcrab audio master-equalizer
  rock`, or `--bands`), and `toolcrab audio equalizer Music default` has an app follow the
  master again; `audio.status` shows the master, and `audio.list` shows `default` for an app
  that follows it. Settings → Reset all keeps every equalizer; `audio.reset` for one app has it
  follow the master again, and without an app it also sets the master back to Flat.

### Fixed

- Per-app audio (macOS): an app whose volume Toolcrab changes could start to crackle after a
  couple of hours of play. Its sound now always keeps in step with the output device, and if it
  still starts to break up, Toolcrab sets up that app's volume control again by itself.

## [0.3.0] - 2026-12-18

### Added

- Read aloud (Mac with Apple silicon): reads the selected text or the clipboard aloud in a voice
  on this computer. The module is on after the update: the quick strip of the tray popover and
  the island has Read selection and Read clipboard, and Pause reading (Resume reading while
  paused) and Stop reading show there by themselves while a reading runs (they are not in the
  quick-strip lists); nothing is downloaded until you ask, and Settings → Modules turns it off.
  Until the voice model can read, the two buttons are greyed out and their tooltip says why. A
  sound says that a reading starts, that there is nothing to read or it failed, and that the
  text was cut (after 20,000 characters); a refused or failed reading also shows a system
  notification with the reason, which VoiceOver reads. Settings → Read aloud downloads the voice
  model once (about 630 to 900 MB, by what the Mac can run), shows its progress, can cancel or
  try again, and deletes it with the trash button; the voice model is for non-commercial use
  only (CC BY-NC 4.0). The page also sets how long the voice model stays in memory, the reading
  speed (0.5× to 2×) and the default language for text whose own cannot be told. It reads
  English, German, Spanish, French, Italian, Portuguese, Russian and Ukrainian. Agents can use
  `read_aloud.status`, `read_aloud.model_download`, `read_aloud.model_cancel`,
  `read_aloud.model_delete` and `read_aloud.stop`; they can never start a reading or see the
  text.
- Read aloud: a player bar shows at the bottom centre while a reading runs, to its end, where
  the app can show floating windows. Until the first sound, after a move until that part
  sounds, and when the sound ran out before the next part is made (the part heard stays marked),
  it shows "Preparing speech…" with a spinner. It shows the language, the whole text in
  a scrolling area that follows the part being read, marked (a click on a sentence goes to the
  part it is in), and a place line with a counter such as "3 / 12"; a click on the line goes to
  that part. A heading is read apart from the text under it, also on web pages. Its buttons are
  Previous, Repeat, Speed (a menu of the speeds of Settings), Pause / Resume and Stop, and a
  Close button sits at the top right over the text, as in the dictation panel. It never takes
  the keyboard focus. When a reading ends (at its end, by Stop or by a stop from elsewhere)
  while the pointer is over the bar, the bar stays with its text: Repeat reads it again from
  the start, Speed works, and Previous, Pause and Stop are dimmed; it goes 2 seconds after the
  pointer left it. Close stops a reading or takes the ended bar away, and so does Escape,
  pressed in any app while the bar shows (in other apps it needs the Accessibility permission;
  the key still reaches the app). A reading paused for 5 minutes ends by itself. The CLI has
  `read_aloud.pause`, `read_aloud.resume`, `read_aloud.previous`, `read_aloud.repeat`,
  `read_aloud.seek` (a part, from 0) and `read_aloud.play_sample`; like the read commands they
  are the user's only, and an agent never learns whether a reading runs.
- Read aloud: other apps play quieter while a reading sounds and come back on a pause and at the
  end (Settings → Read aloud → Lower other apps while reading aloud and Level of other apps, 20%
  by default; needs Per-app audio).
- Read aloud: Settings → Read aloud → Voices chooses one voice per language, Automatic or a
  built-in voice, with a play button (Play sample) at the right of each row to hear it first; it
  is greyed out until the voice model is ready. A new voice applies from the next reading.
- Read aloud: every voice's sample is recorded with the voice model and built into the app, so
  Play sample plays at once, the first time too, without loading the voice model. A sample just
  sounds: no player opens, the quick strip grows no Pause / Stop, and it always plays at normal
  speed whatever the reading speed. While it sounds its row's button is Stop sample.
  `read_aloud.stop` takes an optional `reading` to stop only that reading.
- Read aloud: a word or two such as "Hello!" is read with the sentence next to it, and a reading
  waits to start until it can go on without a pause after its first part.
- Read aloud: the voice model voices speech about twice as fast, and a breath the voice adds
  after a long pause is cut.
- Read aloud: a word a web page splits with a hyphen at a line end is read as one word, and the
  last word of a web selection is read whole, whichever way the selection was dragged and also
  when it starts in the middle of a paragraph.
- Read aloud: a silence longer than 0.8 s inside a part is shortened.
- Read aloud: the first sound comes about a third of a second sooner. A first sentence with a
  comma, semicolon, colon or dash after its first 3 to 12 words, and at least 6 words after it,
  is read as two parts: up to that mark, then the rest. The player counts the first part as a
  part of its own.
- Read aloud (macOS): Read selection reads a web selection in Chrome, Edge, Brave and other
  Chromium browsers also while copy on select is off. While the module is on, the browser in
  front builds the page's accessibility tree, as copy on select has it do; it is switched off
  again when the module is turned off or Toolcrab quits. In the first two seconds after the
  browser came to the front, Read selection may still find nothing selected.
- Read aloud (macOS, Chromium browsers): a web selection is read block by block. Every block (a
  heading, a list item, a paragraph, a table cell) is read as a part of its own, with the pause
  of a paragraph end after it, and the bullet or number the browser draws for a list item is
  not read aloud; words of the item itself always are. The player shows a heading larger and bold,
  and a list item with its bullet or number before it, its wrapped lines lined up after it.
- Settings → Selection (macOS and Windows), right after Clipboard: what happens by itself when
  you select text. Its Quick action is Nothing (at first), Copy or, on a Mac with Apple silicon,
  Read aloud (`[selection] quick_action` `"nothing"`, `"copy"` or `"read_aloud"`). Copy is copy
  on select as before, now on Windows too: the selection goes to the clipboard at once, as if you
  had copied it. Read aloud reads each new selection
  aloud at once, once. Where an app gives its selected text only through its own Copy, Read
  aloud presses that Copy and puts the clipboard back, but only while the clipboard is empty,
  holds what Toolcrab put there or holds something the clipboard history keeps (with the
  Clipboard module off it keeps nothing). Copy works while the Clipboard module is on, Read
  aloud while its module is on and its voice model is ready; while the chosen action cannot
  run, the page says what it waits for. "Text that cannot be edited", "Text in text fields"
  and the per-app list (now "Quick action per app") moved here from Settings → Clipboard and
  apply to both actions, as do the per-app rules of `[clipboard.apps]`; text that looks like a
  password or a token is never read aloud. On macOS, while a quick action is chosen or the
  buttons at a selection are on, the page has one Permission row for the Accessibility
  permission; Windows needs no permission.
- Buttons at a selection (macOS and Windows): when you select text in another app, a small row
  of buttons shows next to it, grouped by service with a divider between the groups:
  `[Copy][Paste] | [Read aloud] | [Translate][…] | [⚡] | [×]`. Copy and Paste come first as
  icons, and the row sits with Copy in line with the pointer, kept within the selection's width.
  Read aloud shows while Read aloud can read (Mac with Apple silicon), Translate and Summarize
  while the text model is downloaded (Settings → Text model). Copy, Read aloud, Translate and
  Summarize act once on the text selected; Copy puts it on the clipboard. On macOS, where an app
  gives its selected text only through its own Copy, a click presses that Copy and, for every
  button but Copy, puts the clipboard back as it was; when no text comes, the island says so. A
  selection dragged in a page that draws its own text (Google Docs) gets the buttons through the
  app's Copy too, at the pointer.
  Paste pastes what the clipboard holds over the selection, so a text copied once can replace
  selection after selection, and pastes nothing once another app is in front. It is always in
  the row: where the selection is read-only text or Toolcrab may not send the paste keys it is
  greyed out and its tooltip says "Paste works only in text you can edit". Of a service with
  more than one action (Translate and Summarize) the row shows the ones ticked in Settings →
  Selection → Text actions shown as buttons (`[selection] pinned`; Translate alone at first) and
  a "…" button (More actions) whose menu lists them all: a click on a name runs it, and the pin
  beside a name adds its button to the row or takes it away while the menu stays open. The ⚡
  button, there while a quick action can run, opens the menu "At every selection": a click on a
  quick action chooses it, or clears it when it is the one checked, as Settings → Selection
  does. While none is chosen ⚡ is a muted square; while one is, ⚡ shows that action's icon
  beside it. The buttons never take the keyboard focus, and each has a tooltip. After a drag
  that selected text they can read, they show at once. A click that selects the whole text of a
  field, such as a browser's address bar, gets them too, a moment later (it never starts the
  quick action Read aloud), and so does a selection dragged or double-clicked in a text field at
  a window's top. In an app that shows a panel of its own above a selection (Claude's desktop
  app) they show below the selection. They close by themselves after 6 seconds: a thin ring
  around Close shows the time left, stands while the pointer is over the buttons and runs on
  when it leaves, with at least 2 seconds left. They also close at a click elsewhere, a key
  press, a new selection or a switch of apps. They do not show for a selection of fewer than 2
  characters, in Toolcrab's own windows or after dragging a window, and password fields are
  never read. They show for every app and kind of text: the per-app list and the kinds of text
  of the Selection page apply to the quick action only. `[selection] buttons` (on by default)
  turns them off and `[selection] button_size` is `compact` (at first) or `large`; both are on
  Settings → Selection. On macOS, like copy on select, they need the Accessibility permission:
  after a read failed for want of it, the attention items and the Permissions page show it.
- Translate and Summarize at a selection (macOS and Windows): a click on Translate or Summarize
  by a selection opens a small window beside it (below the selection where it fits, else above)
  with the selected text and runs the action on the text model; the answer replaces the text and
  grows as it is written. The window's row has Summarize, Translate with a menu of languages,
  Undo and, while a run is at work, Cancel, and at its right Read aloud, Paste and Copy for the
  text it shows. One run at a time. Each action works on the text the window shows now, so
  Summarize after Translate summarizes the translation, and Undo steps back one result at a
  time, down to the selected text. Translate goes into the first of the language you picked
  last and the system's languages that is not the text's own; a language picked in its menu
  runs at once and is remembered (`[text] translate_to`, `"auto"` at first, on no Settings
  page). With no language to translate into, a line under the text asks you to choose one. The
  text's language is told from the text as a whole. A Cyrillic text with a letter neither
  Russian nor Ukrainian has, or in another language the app is sure of, is never taken for
  either; a short Bulgarian line without one can be. Summarize gives a long text (more than
  10 sentences or 1,500 characters) 3 to 5 main points and a shorter one one or two sentences;
  an edited Summarize instruction is used as it is, with no long form. A failure shows the
  selected text again with a line saying why. Read aloud reads the text shown and is there when
  Read aloud can read as the window opens. Copy copies the text and closes the window. Paste,
  there when the selection's app is known and a paste can work at its place, puts the text in
  place of the selection while that app is still in front and closes the window; about a second
  later the clipboard gets back what it held. The window never takes the keyboard focus, its
  buttons' tooltips show beside it, and it closes on its close button, on Escape, on a click
  outside it (a click on the read aloud player or the dictation panel keeps it) and when
  another app comes to the front, which also cancels a run; a new click by a selection moves
  it, replaces what it shows and cancels the run in flight. Translate and Summarize run on the
  same text model as Dictation's text actions, held in memory once for both.
- Windows: the buttons at a selection and copy on select need no permission. They work in Edge,
  Firefox, Notepad and Windows Terminal, among others. An app that does not tell Windows its
  selected text gets neither, as the VS Code editor (its Markdown preview works): Toolcrab never
  presses Ctrl+C there. Apps run as administrator and password fields get nothing. Translate and
  Summarize run on the processor, so they are slower than on a Mac. Read aloud is not on Windows.
- The Text module has the text model's commands, for the CLI and agents, also while Dictation
  is off: `text.status` lists each model's file, the chosen and the advised model and, after a
  failed deletion, `delete_error`; `text.model_download` downloads the chosen model or the one
  `id` names, `text.model_cancel` stops the download, and `text.model_delete` deletes a model's
  file (it answers at once, and `text.status` shows when the file is gone; an empty `id` is
  refused). Dictation's
  `dictation.text_model_download`, `_cancel` and `_delete` stay as they are.

### Changed

- BREAKING CHANGE: the copy-on-select settings have new ids for the CLI and MCP, with no alias
  for the old ones: `clipboard.copy_on_select` (true or false) is `selection.quick_action`
  (`"nothing"` or `"copy"`), `clipboard.select_read_only` is `selection.read_only`,
  `clipboard.select_fields` is `selection.fields` and `clipboard.select_apps` is
  `selection.apps`. `clipboard.select_app` keeps its name. A config file with the old keys
  moves them to `[selection]` and `[selection.apps]` by itself at the first start of this
  version, and the file as it was is kept beside it as `config.toml.v0`. The config file now
  has a top-level `config_version`, which the app writes.
- BREAKING CHANGE: the text model's settings belong to the Text module, with new ids for the
  CLI and MCP and no alias for the old ones: `dictation.text_model` is `text.model` and
  `dictation.text_model_keep` is `text.keep`. A config file with `[dictation] text_model` or
  `text_model_keep` moves them to `[text] model` and `keep` by itself at the first start of
  this version, and the file as it was is kept beside it as `config.toml.v0`. The two settings
  are on Settings → Text model, and so are the model's files: download, cancel, delete and the
  advice for this computer are there, no longer on Settings → Dictation. The choice names the
  models as the advice does (Small, Standard, Large). Dictation's offers to get the text model
  open that page, with the dictation panel aside while the Settings window is in front and back
  after it, and its rows say when the Text module is off.
- Dictation: the dictation panel and the read-aloud player bar share one place on the screen.
  The player bar takes the place of a dictation's review. While the review is hidden, switching
  apps does not close it yet. The place comes back when the player bar goes, or when the dictation
  hotkey stops the reading (nothing is pasted then). At that moment the usual rule for a switch
  of apps applies. If the app you dictated into, or Toolcrab, is in front, the review comes back
  with its text. If another app is in front by then, the review closes as on a switch of apps,
  and the text stays in the dictation list. A new recording ends the reading and takes the
  place. A paste-and-send review that was hidden does not send by itself, so you send it
  yourself. The panel's tooltips show in full beside their buttons.
- The dictation panel and the player bar now follow Hide from screen capture
  (`[general] hide_from_capture`), like the other windows.
- Dictation: the shipped Translate and Summarize instructions are reworded for any text, not
  only dictated speech, so their answers may read differently. Summarize gives a long text
  (more than 10 sentences or 1,500 characters) 3 to 5 main points and a shorter one one or two
  sentences with no bullet points, and the instruction asks for the summary in the text's own
  language, so not in English for a text that is not in English. An instruction you edited keeps
  your text, and Summarize then has no long form.

### Removed

- Linux (X11): copy on select is not offered in this version, so the Selection page does not
  show, and the CLI and MCP offer neither the `selection.*` settings nor `clipboard.select_app`.
  Its settings stay in the config file and it returns in a later version.

### Fixed

- Read aloud and Clipboard (copy on select): a web selection that starts in the middle of a
  paragraph, after a word the page splits at a line end, starts where it was selected instead of
  a few letters earlier; a short selection there, or one that starts with a space, holds nothing
  from outside it.
- Clipboard: copy on select also repairs a web selection when the mouse button is released over
  its heading or the text under the pointer (line break kept, drawn hyphens dropped, last word
  whole).
- Dictation: when the copy for a paste fails after the clipboard was already cleared, the
  clipboard gets back what it held instead of losing it. The text window's Paste does the same.

## [0.2.2] - 2026-12-06

### Added

- Timer: finished timers now leave the list by themselves a set time after they ended: 1 hour,
  1 day (the default), 7 days, or never, in Settings → Timer → Keep finished timers. A timer that
  ended while the Mac slept or Toolcrab was closed counts from when its end was announced, so it
  is always seen first. Running and paused timers always stay. A value Toolcrab does not know,
  or a config file it cannot read, removes nothing.
- Timer: the star on a timer pins it, as in the clipboard history: once done, a pinned timer
  stays in the list until you remove it, ready to restart. Unpinning a finished timer gives it
  the full keep time again from then, so it never goes at the click. Agents and the CLI use
  `timer.pin` and `timer.unpin`.
- Timer: a finished timer shows the time it was set for, the time Restart starts again, in place
  of the word Done ("25:00", with "Done 3 min ago" under its label), so the row fits the narrow
  panel. A label too long for the row ends in "…" and shows in full on hover. `toolcrab timer
  list` adds the time to a done timer's line ("(set for 25:00)").
- Timer: the "Timer done" notice, on the island and as a system notification, names each timer
  with the time it was set for ("Tea · 25:00, Eggs · 7:00"); a timer without a label shows its
  time alone.
- macOS: Settings → General → Permissions lists Notifications while the timer is on, allowed or
  not, with Allow (the system's prompt) or Open System Settings. With the island off, where
  "Timer done" can only show as a system notification, notifications turned off in System
  Settings also show a warning, "Notifications are off (Timer done)", which can be dismissed for
  the session. `toolcrab doctor` lists them too.

### Changed

- Linux AppImage: agent tools, the status line and hooks answer faster. Toolcrab no longer
  rereads both program files on each request from the same program; a changed file is still
  checked in full.
- Dictation: with Allow volume control for call apps on, Zoom, Teams, FaceTime and other call
  apps are now lowered while you dictate, like any other app, and come back when you stop. Off,
  they are still never touched.
- Timer: the line under a timer's label ("Done 3 min ago", "Paused") is a size smaller and
  lighter, as the hint line on a clipboard card.

### Fixed

- Claude Code: when its status line and hooks still point to another copy of Toolcrab (the app
  was moved, or a second copy runs), their reports no longer ask about an unnamed agent, fill
  Recent agent changes with refused rows or flash a blocked notice. The Claude Code row still
  says it needs an update, and Update fixes it.
- Claude Code on macOS and Linux: the status line and hooks Toolcrab adds now do nothing when
  Toolcrab's program is gone, so removing Toolcrab no longer makes every session start and end
  report a hook error.
  Ones added by 0.2.1 keep working and count as connected; they get the new form the next time
  Toolcrab writes them (Connect again, or after the app moved). Remove takes either form away
  and puts your own status line back.
- Windows: uninstalling Toolcrab now disconnects it from your agents and puts Claude Code's own
  status line back. An update keeps them connected. `toolcrab disconnect-agents` does the same
  by hand, without the app, on every system. Both take out only this copy of Toolcrab: what
  another copy in another folder registered stays while its program is there. When an agent
  cannot be disconnected (for example Claude Code's settings.json is read-only), the uninstall
  still goes on and then says which agent to clean up by hand; a silent uninstall writes it to
  its log instead.
- Updates and speech models: a download now refuses a plain `http:` address, also when a
  server redirects to one. A downloaded update kept in its folder is checked against its SHA-256
  before it is used again; one that does not match is removed and downloaded again.
- Clipboard: Clear all, and `toolcrab clipboard clear` with or without `--all`, now also deletes
  the entries kept aside because they could not be read (`history.json.unread` and older
  `history.json.unread.*` copies), and their notice goes away; pinned entries stay as before
  unless `--all`. An agent's clear still leaves them, and a whole history moved aside is never
  deleted. When the cleared history cannot be saved, they stay too, so they never come back
  without their copy.
- Clipboard: Clear all can now be clicked while such entries are kept aside, also when the
  history lists only pinned entries.
- Clipboard on Linux and Windows: browsers, terminals and code editors are now guarded as on
  macOS. Their entries show no one-click Never save, Add app gives them Delete passwords, and
  choosing Never save for one in Settings asks first.
- macOS: a rare crash when Toolcrab stopped watching the audio devices (for example when per-app
  audio was turned off) is gone.
- Timer on macOS and Linux: a timer that ends while the island is off or cannot show now gives a
  system notification ("Timer done" and its label), so the end is no longer silent with the
  sound off. Timers that end together give one, from Toolcrab by name. macOS asks for
  permission the first time one is needed and shows that first one once you answer; it shows
  none while notifications are off for Toolcrab in System Settings. With the island on, nothing
  changes.
- Clipboard: when an agent's `clipboard.copy` fails before it writes the clipboard, a copy
  another app makes at that moment now follows that app's rule (a Never save app's copy is
  not saved) instead of being kept as Toolcrab's own.
- Processes: `processes.stop` takes the `started_us` that `processes.list` and
  `processes.ports` give, and then refuses when the pid now names another process. An agent
  that passes the `started_us` it read from the list never stops a new process that got the
  same pid meanwhile; a stop by pid without it works as before, `toolcrab processes stop <pid>`
  too.
- Updates: the new version now starts only after the old one has stopped its modules (for
  example after it put back what a dictation's paste replaced on the clipboard), so the two
  never run them side by side.
- Per-app audio: `audio.app_output` (agents and `toolcrab audio app-output`) now answers with
  an error ("saved, not applied" and why) when the app could not be moved to the chosen device,
  instead of reporting success. The choice stays saved, as in the app's list. When the choice
  could not be saved either, it says "not saved, not applied". A device unplugged at that moment
  now gives "not applied" with "is not connected" too, instead of success.
- Homebrew: when a check fails (offline, for example), `toolcrab homebrew outdated` now says so
  on its first line and marks the list after it as from the check before, instead of printing
  that list, or "up to date", as if it were new.
- Clipboard on Windows: choosing an entry while an app that runs as administrator is in front
  now shows "Copied" with "Not pasted: the app in front runs as administrator" on the island,
  as dictation does, instead of closing without a sign. The entry is on the clipboard; press
  Ctrl+V to paste it.
- Linux: showing a file in the file manager no longer counts as failed when the file manager
  takes more than 2 seconds to start and then opens the window anyway; a kept config copy's
  notice now goes away once the file manager says it showed it. While it is still starting, or
  after an error, the notice stays, so Show in file manager can be clicked again. When the file
  manager refuses after those 2 seconds, the file's folder now opens instead, as it does on an
  immediate refusal.
- Linux: hotkeys and the keep awake request now take the desktop portal's signals only from the
  portal itself (`org.freedesktop.portal.Desktop`), also after it restarts, so another program
  on the session bus can no longer fire a hotkey by sending a signal with its id.
- Linux (X11): an `Xft.dpi` of 0, a negative one or one that is not a number no longer gives
  Toolcrab a zero or broken screen scale for placing its windows; it then takes the monitors'
  RandR scale, else 1.
- Windows: with Animation effects turned off (Settings → Accessibility → Visual effects), the
  island and the clipboard cards now move without animation, as they do on macOS and Linux
  when the system asks to reduce motion. The island follows a change of it at once, also while
  it is open.
- Clipboard: when config.toml cannot be read, the clipboard history now records no new copies
  until you choose Start fresh (or fix the file and restart), since your Never save apps are
  unknown then; the history can still be read and pasted from, and the notice says so.
- Dictation: a Keep recordings or Keep prompts value Toolcrab does not know, one that is not a
  string, or a config.toml it cannot read no longer deletes old recordings or prompts after
  7 days; nothing is deleted until you choose a period.
- Clipboard: when config.toml cannot be read, privacy mode is now on, so entries stay hidden
  until you point at them, until you turn it off.
- Hide from screen capture: when config.toml cannot be read, Toolcrab's windows now stay out of
  screenshots, recordings and screen sharing (Always) until you choose otherwise. A value Toolcrab does not know also hides them, instead of hiding them only while
  clipboard history shows.
- Colour picker: a history size that is not a whole number, or a config.toml Toolcrab cannot
  read, no longer cuts the colour history to 50 at the next pick; it keeps up to 500 until you
  choose a size.
- Start fresh after a config.toml that could not be read now saves the values that applied
  instead of the defaults (Keep recordings and Keep prompts forever, a colour history of 500,
  finished timers kept forever, privacy mode on, Hide from screen capture Always, Launch at
  login as the system has it), except the ones you changed, so they still apply after a
  restart. Launch at login no longer comes back on at the next start when you had turned it off.
- Timer: a timer whose time in timers.json is damaged (a huge number) no longer ends at once or
  closes Toolcrab when you resume, restart or add time to it; it keeps running.

## [0.2.1] - 2026-12-05

### Added

- Installers: every package now carries the licence texts of the third-party code inside it
  (THIRD-PARTY-LICENSES.txt), including whisper.cpp and llama.cpp.

### Changed

- Long lists now scroll smoothly however long they are: dictations, clipboard history, Homebrew
  packages and the operation log, ports, word replacements and the clipboard card strip on the
  island. Only the rows in view are drawn.
- Homebrew: the operation log now follows its end. New lines keep it at the bottom; scrolled
  up, it stays put and follows again once you scroll back to the end. A new operation starts at
  the end.
- Dictation: a new install picks the speech model that suits the computer: turbo on Apple
  silicon with 8 GB of memory or more, and the small model elsewhere, where turbo runs several
  times slower than real time. An existing setup is not changed.
- Reports: Report on GitHub, About → Report a problem and an agent's `report.open` now open an
  empty GitHub form and copy the report's details to the clipboard, with the log's last lines in
  full. Paste them into the form and read them before you submit, so nothing reaches GitHub
  unread. `toolcrab report` prints them.

### Fixed

- Dictation: after a paste, a clipboard that held something Toolcrab cannot read (such as an
  app's own format) is no longer emptied; the pasted text stays on it instead.
- Dictation: a dictation tagged Prompt is now kept for its days counting from its last paste
  into another app, also a paste from the list, instead of from when it was recorded.
- Dictation: without the review panel, a dictation continued from the list is now sent, or not,
  as its own stop says, not as the first stop did. When you added no words, nothing is pasted,
  copied or sent.
- Dictation (Linux, KDE and sway on Wayland): where the dictation panel cannot show, the Review
  ending, its hotkey and the live draft are hidden, and a saved Review pastes instead. Automatic
  text actions and Continue recording paste their result instead of leaving it in a review
  nobody can see; a dictation started in Toolcrab is copied.
- Dictation (Linux): a paste reported as failed no longer reaches the app later, after a
  suspend or a clock change while it waited.
- Agents: copying, pasting or retrying a dictation now needs "May read clipboard history", as
  reading its text does. An agent's stop or retry never presses Enter: a paste and send becomes
  a plain paste.
- Clipboard: one saved entry that cannot be read no longer resets the whole history. The rest,
  pins included, loads as before; the entries that could not be read are kept aside in a file of
  their own, which a notice names, and only clearing the history with its pins
  (`toolcrab clipboard clear --all`) deletes them. A whole history moved aside is never deleted
  by a clear.
- Clipboard: when a copy is held back as a likely password, an earlier unmarked copy of the same
  text is deleted from the history too. A pinned copy stays.
- Settings: when config.toml cannot be read, Toolcrab no longer saves the defaults over it.
  Changes are not saved until you choose Start fresh (or fix the file and restart), and a file
  that cannot be copied first is never saved over; Copy and save says when the copy still fails,
  and in which folder. When the settings cannot be written, `settings.set` says the change
  lasts this session only, and a notice with Try again stays until a save succeeds.
- Homebrew: checks now find new versions. A check first renews a package index older than the
  check interval with `brew update`, at most once per interval.
- Homebrew: a slow `brew update` no longer stops later checks or hangs quitting Toolcrab, and a
  stopped one no longer leaves git's lock file behind, which made every later `brew update`
  fail.
- Timer: timers that end at the same moment now show one notice naming them ("2 timers done",
  "Tea, Laundry") instead of only the last one.
- Media controls (Windows): a player that does not answer no longer swallows play, pause and
  skip; the key goes out as a media key. A key no longer acts twice (pausing and resuming, or
  skipping two tracks) when the player answers late.
- Per-app audio: the output balance no longer shows an older value right after a newer one was
  set.
- Linux: a start at login on a desktop with no tray icon (GNOME without the AppIndicator
  extension) now opens the main window after 10 seconds instead of showing nothing.
- Agents (Windows): Claude Desktop installed from the Microsoft Store is now found and
  connected.

## [0.2.0] - 2026-12-05

### Added

- Dictation: other apps play quieter while a dictation records and come back to their own
  volume when it stops, is cancelled or fails; a pause keeps them lower. "Lower other apps while
  dictating" (on at first) and "Level of other apps" (Silent, 20% or 50% of each app's own
  volume; 20% at first) are in Settings → Dictation. It needs the Per-app audio module. Calls
  and music production apps are not changed. On macOS and Linux nothing is lowered while
  Bluetooth headphones play and record with their own microphone, as the system already makes
  them quieter then. Per-app audio shows a note while other apps are lowered, and a volume you
  set meanwhile is kept.

### Changed

- Dictation (Windows and Linux): speech recognition now uses at most half the processor cores
  (up to 8), so the computer stays responsive while a dictation is decoded.
- Updates (Windows): when an agent is connected to Toolcrab, Settings → About says "Connected
  agents lose Toolcrab's tools until you restart them." while an update is pending, and the
  "update is ready" notice opens that page instead of restarting at once.
- Island: it now opens after the pointer rests on it for 0.75 s instead of 0.5 s, so passing
  over it opens it less often by mistake. Settings → Island → Open delay offers 0.25, 0.5, 0.75,
  1 and 1.2 s.
- Timer: the list shows the newest timer first, whether it runs, is paused or is done, so a
  new timer no longer sits below the finished ones. `toolcrab timer list` uses the same order.

### Fixed

- Per-app audio (macOS): an app whose volume goes back to 100 % no longer drops out for a
  moment with a slight crackle while it plays; Toolcrab lets go of it once it has been paused
  for a second. The short dip when control starts is shorter.
- Island: the volume notice no longer shows when nothing was pressed because the output
  device's mute could not be read for a moment, as seen with AirPods while a film plays.
- Settings: a saved value that is none of a dropdown's choices, such as an island open delay
  of 800 ms, now shows with its unit ("0.8 s") among the choices instead of as a bare number.
- Dictation: a dictation now also stops when the speech model writes the stop phrase with
  another word ending, such as «закончить записи» for «закончить запись».
- Dictation: a paste, and the Enter of paste and send, no longer go to another app when you
  switch apps in the moment before they are sent. The text stays copied instead. If only the
  Enter is held back, the notice says "Pasted, not sent: another app is in front".
- Dictation: when the Enter of paste and send cannot be pressed after the text went in, the
  notice says "Pasted, not sent: Enter could not be pressed", and the clipboard gets back what
  it held before.
- Dictation (Windows): dictating into an app that runs as administrator now says why the text
  was not pasted. The text is on the clipboard.
- Dictation (Linux, Wayland): dictation no longer says it pasted, or sends the Enter, when the
  desktop portal did not actually send the keys. A paste whose keys went out is no longer
  reported as failed.
- Dictation (Linux, X11): a copy you make just before Toolcrab puts the clipboard back after a
  dictation paste is no longer overwritten.
- Paste (Linux): on KDE and other native Wayland desktops, Toolcrab no longer pastes into its own
  window when that window is in front.
- Clipboard: file entries no longer freeze or slow down Toolcrab when their file sits on a
  network drive that does not answer.
- Clipboard: the Open button now notices within seconds when a file was deleted, or when the
  drive that holds it is plugged back in.
- Clipboard: the card under the pointer now has a grey outline, so it is no longer mistaken for
  the selected card.
- Clipboard (Windows): copying a broken or crafted image no longer freezes the clipboard history.
- Clipboard (Windows): a copy made while another app briefly holds the clipboard is no longer
  missing from the history.
- Clipboard (Linux): the history keeps recording new copies after the connection to the X server
  breaks or fails at start, instead of stopping until Toolcrab restarts.
- Open on clipboard file and image cards, and the Show buttons in Settings, now open the file or
  show it selected in Explorer on Windows. Where the system cannot show files, these buttons are
  hidden.
- Scrolling over a list or the release notes inside a page now moves the page on once the list
  reaches its top or bottom. A sideways swipe over such a list no longer scrolls it up or down.
- With the theme set to System, a window opened after a light/dark switch now shows the new look
  right away.
- If hiding a window from screen capture fails once, Toolcrab now tries again instead of leaving
  the window capturable.
- Timer: pausing or adding time to one timer no longer swallows the alert and sound of another
  timer that has just ended.
- Timer (Windows): the timer's end sound and the dictation pause sound now play. Where no system
  sound can play, their switches are no longer shown.
- Per-app audio: turning per-app audio off and on no longer shows a false "output switched"
  notice.
- Island: animations stay smooth after the app has run for days.
- Hotkeys (Windows): the double-tap shortcut keeps working after locking the screen (Win+L) or a
  UAC prompt.
- Hotkeys (Linux): hotkeys start working again by themselves after the desktop portal
  (xdg-desktop-portal) restarts, also when they could not be set up while the desktop was still
  starting. Settings shows them as pending meanwhile.
- Hotkeys (Linux): cancelling the desktop's shortcut dialog no longer reopens it again and again;
  the hotkeys wait until you click Assign.
- Linux: a session bus that answers slowly at login no longer hides the tray icon, hotkeys, media
  keys, keep awake and the colour picker until a restart. They appear once the bus answers.
- Linux: the tray icon now appears when the panel starts after Toolcrab at login (XFCE, waybar),
  or when GNOME's AppIndicator extension is turned on later.
- Media controls (Linux): a play, pause or skip that a slow media player carries out is no longer
  reported as failed.
- Homebrew (Linux): the open-in-terminal button now uses your `$TERMINAL` and finds common
  terminal apps, so it also shows on Arch, Fedora and similar.
- Updates (Linux): a Toolcrab started from inside another AppImage no longer offers an update
  that would overwrite that other app.
- Continuing a stopped download (an update or a dictation model) shows progress at once and can
  be cancelled right away.
- Agents (macOS and Linux): agent config folders set only in your shell profile (such as
  `CLAUDE_CONFIG_DIR` in `~/.zshrc`) are now found when Toolcrab starts from the Dock, Finder or
  at login.
- Agents (Windows): the Toolcrab path written into agent configs (the MCP entry and Claude Code's
  status line) no longer starts with `\\?\`, so an agent that runs it through `cmd` finds the
  program. Agents connected before show Update to write the new path.
- Uninstall (Windows): uninstalling while Toolcrab runs now ends it and its agent servers
  first, so its program and folder are removed and Toolcrab no longer starts again at the next
  login.
- A first `monitor.status`, `processes.list` or `processes.ports` from the CLI or an agent no
  longer freezes the app for a moment.

## [0.1.11] - 2026-12-04

### Added

- Dictation: pause a recording and continue it. The Pause button beside Stop holds the
  recording; Resume goes on in the same dictation, and the pause is left out of the text and the
  time. The microphone stays on while paused, and stopping, cancelling and the dictation hotkey
  still work. A notice reminds you that the recording is paused ("Remind that the recording is
  paused" in Settings → Dictation, every 5 minutes at first), and "Sound when speaking while
  paused" (off at first) plays a short sound when you talk into a paused recording. The island
  shows a paused recording in amber, and it pulses while it hears you speak. Agents can pause a
  dictation (`dictation.pause`); only you resume it.
- Clipboard: copy on select (macOS, and Linux on X11). Text you select goes to the clipboard at
  once, as if you had copied it. It is off at first: turn on "Copy on select" in Settings →
  Clipboard. "Text that cannot be edited" (web pages, documents, chats; on at first, macOS) and
  "Text in text fields" (off at first) choose what is copied, and "Copy on select per app" sets
  an app to Everywhere or Off; the terminals start as Everywhere. Password fields are never
  read, and a selection that looks like a password stays out of the history. The history marks
  these copies "Copied on select". On macOS it needs the Accessibility permission, and in
  Chromium browsers (Chrome, Edge, Brave…) Toolcrab turns on the browser's accessibility mode
  while it is on. Not on Windows, and not on Linux with Wayland.
- The attention centre: one list of what needs you, on Home and behind the attention button of
  the panel. Each row is an information, a warning or an error with one action (such as Resume,
  Update, Try again or Open Homebrew) and Dismiss; an error you have not seen yet also shows when
  the island opens. A new item shows a short mark on the closed island (it pulses unless "Pulse for
  attention" in Settings → Island is off). "Show an attention sign beside the menu bar icon"
  (the tray icon on Windows and Linux; off at first) keeps a sign there while something is
  listed. A dictation that failed stays in the list with Try again until it is decoded, pasted
  or deleted.
- The MCP server tells agents about copy on select where it is available, so an agent can say
  where to turn it on.

### Changed

- Dictation: after a dictation is pasted, the clipboard gets back what it held before (text
  with its formatting, an image, files), about 1 second after the paste, or about 3 seconds
  after the Enter of paste and send; what could not be kept leaves the clipboard empty. Nothing
  is put back once you copied something else. The pasted text is not kept in the clipboard
  history. A text that was only copied, or whose paste did not happen, stays on the clipboard as
  before.
- For agents, `dictation.discard`, `dictation.replacement_remove` and
  `dictation.voice_phrase_remove` are deletes: they run through `run_action` only, so an agent
  asks before it runs them. The CLI is unchanged.
- Clipboard: a password or a token inside a link (`https://user:password@…`, a token in the
  query) now counts as a likely password. A placeholder such as `<password>`, `${VAR}` or
  `{{token}}` does not.

### Fixed

- Per-app audio: the audio controller no longer keeps a CPU core busy after an app whose volume
  could not be set has quit.
- Per-app audio: changing the volume, mute or balance of an app that had just stopped playing
  no longer crashes Toolcrab.
- Per-app audio (macOS): on an output device that also has a microphone, such as a headset, an
  app's volume and level meter use the app's sound instead of the microphone, also after a
  Bluetooth headset switches profiles.
- A module you switch off gives its global hotkey back at once, and one you switch on gets its
  hotkey without a restart. Where the desktop assigns the shortcuts (Linux), a module that is off
  keeps its shortcut but a press does nothing.
- Recording a hotkey stops when its window closes or loses focus; the next combination typed in
  another Toolcrab window is no longer saved as the hotkey.
- User themes load: the themes folder is created and watched at start, and "Show themes folder"
  creates it again if it was removed.
- Clipboard: when the history file could not be read and was moved aside as broken, its images
  and formatting are kept, so the broken copy can still be restored in full.
- Dictation (macOS): the buttons of the dictation panel no longer look stretched for a moment
  when the panel changes its height, for example when the draft text appears.
- Island: dragging a window (or anything else held with a mouse button) across the island no
  longer opens it. The island opens again when the pointer comes back to it after the button is
  released.

## [0.1.10] - 2026-12-02

### Added

- Dictation: a Translate action. The review panel and the open row of the dictation list have a
  button that translates the text with the local text model into the language shown on it. Its
  menu offers your other dictation languages and, under "Other language", every dictation
  language. The language you pick is remembered ("Translate into" in Settings → Dictation;
  Automatic picks the first of your dictation languages that is not the language of the text,
  otherwise English). Translate can also run by itself after Stop, like the other text actions,
  and skips a text that is already in that language; Undo takes a translation back. It works with
  every text model, the small one included. For the CLI, `dictation.action_run` takes
  the language as `to`.
- Agents tab: a connected agent's card shows "Try asking" with example requests (what Toolcrab
  can do, your shortcuts, a timer). A click copies one to paste into the agent. The header opens
  and closes the block on every card at once (`[agent_hub] try_asking`). Claude Code's card also
  names `/mcp__toolcrab__tour`.
- The MCP server offers two prompts, `tour` and `shortcuts`; Claude Code lists them as
  `/mcp__toolcrab__tour` and `/mcp__toolcrab__shortcuts`.

### Changed

- Island: on a Mac with a notch, a notice or an activity widens the island only on the side that
  has something to show, so it no longer covers the menu-bar icons on the other side.
- Island: when `activities_in = "island"`, a running timer shows as a ring that empties as the
  time runs out, instead of digits, and keep awake stays visible beside it. With several
  activities they all show together, the most important next to the notch.
- Island: on a Mac screen without a notch the closed island is the thin strip at the top edge, as
  on Windows and Linux, instead of a capsule that covered the menus and status icons in the menu
  bar. "Strip thickness" in Settings → Island now applies there too.
- A running timer and keep awake now show in the menu bar (tray) icon instead of beside the notch,
  where they could cover an app's menus. They show beside Toolcrab's own icon: a microphone, a
  timer ring and a cup in a row on macOS, a dot on Windows and Linux. `[island] activities_in =
  "island"` (Settings → Island → "Show running activities in") puts them back; a thin strip still
  shows them.

## [0.1.9] - 2026-12-01

### Changed

- Dictation: the level meter while recording is a row of thin bars, one per frequency band of the
  microphone with the lows on the left, instead of five steps. The recording panel is a little
  wider for it.

### Fixed

- Dictation: the suggestion to add a language you spoke no longer stays for the next recording; it
  goes away when the recording panel that showed it closes, or when a new recording starts.

## [0.1.8] - 2026-12-01

### Added

- Homebrew tap for macOS: `brew install --cask toolcrab/tap/toolcrab`.
- Dictation: more ways to say the built-in voice commands in 43 of the 44 dictation languages. A
  built-in phrase that stops the recording now also works with "and paste" / "and send" in any verb
  form, for example "остановить запись и отправить" or "stop the recording and send it" (Korean and
  Tamil keep their fixed phrases).

## [0.1.7] - 2026-11-30

### Added

- About: a Support Toolcrab row that opens the Monobank jar that takes donations.
- The project page and the README show how to donate: the Monobank jar, its QR code and card
  number.

## [0.1.6] - 2026-11-30

### Changed

- Your settings are migrated when a new version changes how one is stored. The old
  `config.toml` is kept next to it as `config.toml.v<n>`, and a notice names the copy.
- One invalid value in `config.toml` no longer resets your other settings: a section's other
  values are kept, and only the value that cannot be read takes its default.
- An invalid switch under `[features]` reads as off instead of on.

### Fixed

- Agents: one Update now also updates Claude Code's usage link; the card no longer shows two
  Update buttons.
- Dictation: Cancel no longer runs past the edge of the recording panel.
- macOS: moving and resizing Toolcrab's own windows no longer logs an error at every start.

## [0.1.5] - 2026-11-30

### Added

- A fourth MCP tool, `run_change`, for commands that change something but delete nothing
  (Awake on, a volume, a timer). In Claude Desktop choose Always allow for it and keep
  `run_action` on ask: the agent stops asking for every change and still asks before it
  deletes, clears or stops something. `run_action` still runs any command.
- Claude Code's card in the Agents tab shows its usage and sessions, in the menu-bar panel,
  the island and the main window alike: the 5-hour and weekly limits with when they reset, and
  each running session with its project folder, model, context fill and subagents. Connect
  adds a status line and four session hooks to Claude Code's `settings.json` in the same step
  ("Show what will change" shows them); a Claude Code already connected gets them the first
  time the tab is shown. Your own status line keeps working and comes back on Remove (in the
  card or Settings → Agents) or on Disconnect; after Remove Toolcrab never adds them by itself
  again, and "Show usage and sessions" in the card turns them back on. Kept in memory only.
- An agent can offer to report a Toolcrab bug. When a command fails in a way that may be
  Toolcrab's own fault, the error tells the agent to ask you; if you say yes, it runs
  `report.open` and the prefilled GitHub bug page opens in your browser, with the agent's
  description of what happened (your home folder and names hidden), this system's details and
  the last log lines. Nothing is sent until you press Submit; one page per agent a minute.

### Changed

- A command that fails because a file or system call failed answers with the error code
  `internal` instead of `failed`.

### Fixed

- The Agents tab no longer says that Toolcrab works in the ChatGPT app's Codex. It works in the
  Codex CLI and the Codex IDE extension, which share `~/.codex/config.toml`; the ChatGPT app's
  chat does not load local MCP servers.

## [0.1.4] - 2026-11-30

### Added

- The macOS app updates itself: Restart to update downloads the zip, checks it against
  `SHA256SUMS`, unpacks it beside the installed app and checks the new app (bundle id, version,
  Developer ID signature of our team, notarisation) before it swaps the two and starts the new
  one. A failed check or swap leaves the installed app as it is. A copy that cannot be replaced
  (run from Downloads, a disk image or a folder you cannot write) still opens the download page.
- macOS: the normal way in is to drag Toolcrab to Applications in the `.dmg` window. A copy
  started outside Applications (from the disk image or Downloads) asks once "Move Toolcrab to
  Applications?". Move copies it to `/Applications` (or `~/Applications` when that one cannot
  be written), checks the copy's signature, starts it and puts the original from Downloads in
  the Trash; a disk image is left alone. An older Toolcrab there is replaced unless it runs;
  another app of the same name is never overwritten. Not now is remembered for that copy
  (`[update] move_declined`).

### Changed

- macOS comes as a disk image, `Toolcrab-<version>-macos-arm64.dmg`: open it and drag
  Toolcrab to Applications. The image is signed and notarized like the app. The `.zip` stays
  in the release for the in-app update. The project page links the disk image.

### Fixed

- The project page is published again after a release (the run on the release tag was refused
  by the page's deploy rules; it now restarts itself on main).
- macOS: `toolcrab mcp` no longer puts a bouncing Toolcrab icon in the Dock. Every MCP server
  an agent started (Claude Desktop starts two) showed one for as long as it ran; it read the
  screen when it listed the tools.

## [0.1.3] - 2026-11-30

### Added

- An Agents tab right after Dictation, in the menu-bar panel, the island and the main window:
  every supported AI agent with one Connect each (disabled, with a note, for one not found on
  this computer), and for a connected agent its
  status, whether it may read the clipboard history and its last calls in Toolcrab. An orange
  dot on the tab's icon means no agent is connected yet. On macOS Codex also covers Codex in
  the ChatGPT desktop app (not its regular chat), after the app restarts. Claude Desktop's row
  asks for a restart while it runs without Toolcrab's server, also after Toolcrab restarted.
  Turn the tab off in Modules.
- A log file, `toolcrab.log` in the state folder, with what went wrong while Toolcrab ran;
  past 1 MB it moves to `toolcrab.log.1`, so it stays near 2 MB. It never holds clipboard
  contents, dictations, typed text or settings values; the home folder reads as `~`.
  `TOOLCRAB_LOG=debug` logs more. `toolcrab doctor` prints its path. A line names the thread
  and, on warnings and errors, the source file and line; it is cut at 2000 characters, and a
  library's source path starts at its crate. Your user name and full name read as `<user>`.
  The log also tells what the app did before a problem: what it started with (features, tray,
  language, screens, permissions), features starting and stopping, dictation and text action
  steps with times and character counts, model downloads, default sound device changes, update
  steps, the clipboard history, MCP clients and tool calls; never their words.
- About → Log: Show log shows the file (macOS and Linux; on Windows, Open log folder opens its
  folder) and Copy last lines copies the last 100 log lines (at most 16 KB). About → Report a
  problem → Open GitHub opens a GitHub bug page with this system's details and the last log lines, without an error
  report too. The error report's page and `toolcrab report` also end with the last log lines
  that fit in the link; when some do not, the page asks you to paste the copied lines. Nothing
  is sent until you submit the page.

### Changed

- The macOS app is signed with a Developer ID and notarized by Apple: it opens with a normal
  double click, without Open Anyway. Because its signature changes, macOS asks once more for
  the privacy permissions (Accessibility, Microphone, Screen & System Audio Recording, Login
  Items) after an update from 0.1.2 or earlier; Settings → General → Permissions shows what is
  missing.

## [0.1.2] - 2026-11-29

### Added

- A Permissions group at the end of the General page lists every permission the features
  you turned on need, start at login among them, each as allowed or with the button that
  asks for it. The island warns about a missing microphone too, not only about
  Accessibility.
- `toolcrab doctor` lists the microphone and start at login under "Permissions", next to
  Accessibility, each only where the system asks for it. On Windows the microphone reads
  as allowed there and in the Permissions group while Privacy & security allows it.

### Fixed

- On macOS, "Allow" for the microphone opens System Settings at Microphone when its prompt
  was already shown, instead of doing nothing.
- On macOS, when "Allow" opened the Accessibility pane and access is still missing, the
  Accessibility rows say what to do when Toolcrab already reads as on there (an older
  build's entry after an update): remove it with "−", then press Allow again.
- A permission you grant in the system's prompt or settings shows in Toolcrab within a
  second, on the settings pages, the media buttons and the island too, not only in the
  dictation's setup.
- On Windows, a microphone turned off in Privacy & security shows in the dictation's setup
  as blocked, with a button to that page, instead of only an error when the recording fails.
  A switch that reads off no longer stops a dictation by itself: the dictation starts, and
  only when the microphone really does not open does it say the microphone is blocked
  instead of the raw error.
- On macOS, a second press of the dictation hotkey while the microphone prompt is still on
  screen no longer opens System Settings over it. A settings pane opens only when you click
  a permission's button.
- The sound panel's microphone and system-audio notices go away within a second of your
  allowing it in the system's settings, while the panel stays open.
- Allowing one permission no longer stops Toolcrab from noticing that you allowed another.
- Start at login switched off in System Settings → General → Login Items (or Windows'
  Startup apps, or the desktop's startup apps) no longer looks on in Toolcrab: the row says
  where it is off, the island warns, and a button turns it back on (Windows, Linux) or opens
  that page (macOS). This shows within a few seconds while Toolcrab runs, not only after a
  restart, and a start-at-login entry deleted while the setting is on is written again.
- On Linux, a hotkey row whose desktop dialog you closed says so instead of only "None",
  and a row where the desktop failed to set up the keys offers "Assign keys" to try again.
- A colour pick that the desktop refused (Linux) or that could not start its loupe
  (Windows) shows a notice saying why, instead of ending silently as if you had pressed
  Esc. A pick you cancel stays silent.
- On Linux, the previous AppImage no longer keeps running in the background after
  "Restart to update" finished an update.

## [0.1.1] - 2026-11-29

### Fixed

- On macOS, "Allow" for pasting and the island's warning about the missing Accessibility
  permission open System Settings at Accessibility, instead of doing nothing when macOS
  shows no prompt.

## [0.1.0] - 2026-11-29

### Added

- A double-tap hotkey can name a side: `right_cmd+right_cmd` reacts to the right key only.
  Recording a double tap in Settings keeps the side you pressed; on macOS the dictation
  suggestions offer Right ⌘ twice.

### Changed

- Paste-and-send with text actions after stopping sends the text at once by default; the
  two-second preview before sending is a setting (Show the text before sending).
- A voice command is recognised when the speech model writes a word of it a little
  differently, such as "stop recordings and send".

## [0.1.0-beta.2] - 2026-11-29

### Added

- In-app update. Toolcrab looks for a new version from time to time and when you ask. The
  Windows installer and the AppImage update in place; the `.deb` and macOS open the download
  page. Settings → About shows the state, the release notes and the buttons, with "Later" and
  "Skip this version", and the settings to check less often or not at all.
- Error reports. When Toolcrab hits an error, it keeps a report on your computer. Settings →
  About shows it, and "Report on GitHub" opens a prefilled issue page that you read before you
  submit it; nothing is sent automatically. `toolcrab report` does the same from the terminal.
- `update.*` commands for the terminal and for AI agents. Agents may read the status and ask
  for a check; installing, skipping and the `[update]` settings are only yours to change.
- A code signing policy (`CODE_SIGNING.md`): what is signed, by whom, what Toolcrab connects
  to, and how to verify a download.

### Changed

- A shorter README; the settings are described in `docs/configuration.md` and the commands in
  `docs/cli.md`.

### Known limits

- Updates are not signed with a project key yet; a download is checked against the release's
  `SHA256SUMS` only.
- 0.1.0-beta.1 has no updater: update a copy of 0.1.0-beta.1 by hand once, from the releases
  page. From this version on, Toolcrab updates itself.

## [0.1.0-beta.1] - 2026-11-29

The first public pre-release. Known limits:

- The builds are not signed yet. macOS blocks the downloaded app the first time: open System
  Settings → Privacy & Security and choose Open Anyway. Windows warns about an unknown
  publisher: choose More info, then Run anyway.
- No automatic update yet: download a new version from the releases page.

### Added

- Clipboard history: text, links, images and files, with search and pinned entries. Choosing
  an entry can paste it into the app in front. Copies that look like a password are not saved
  by default.
- Audio mixer: each app that plays sound with its own volume (up to 200 %), mute, left/right
  balance and a live level. Play one app on another output device, or switch the system output
  device.
- Dictation: speak, and the speech becomes text on your computer, then is copied, pasted or
  shown first for editing. A list of your dictations with search, and text actions such as
  "Clean up" and "Summarize" that run on a local language model. The models are downloaded
  once, when you ask for them; after that nothing leaves the computer.
- More tools: mute buttons for the sound and the microphone, keep awake, a colour picker, a
  system monitor, timers, media controls, processes and ports, and Homebrew updates (macOS and
  Linux).
- The island: a shape at the top of the screen (on the notch on a Mac that has one) with quick
  buttons, widgets and short notices.
- A tray icon with a quick panel, and a main window with your tools and the settings, where
  each feature can be turned on or off.
- Launch at login, on by default.
- Every action is also a command for the terminal (`toolcrab …`) and for AI agents
  (`toolcrab mcp`). Agents need your permission first.
- 12 languages for the interface.
- Installers: macOS on Apple silicon (a .zip with the app, macOS 14.4 or later), Windows x64
  and ARM64 (an installer for your user only), Linux x86_64 and aarch64 (.deb and AppImage).
