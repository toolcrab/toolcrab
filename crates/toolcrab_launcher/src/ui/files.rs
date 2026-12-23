//! The file search in the section: when it is asked, and what its answer and its state change.

use std::sync::Arc;

use gpui::App;
use toolcrab_ui::host;

use super::logic::{self, FileState, TileKind};
use super::{LauncherModel, LauncherSection};
use crate::service::files::search::FileResults;
use crate::{ID, LauncherSettings};

impl LauncherModel {
    /// Asks for the files that match `text`; the number of the request (`FileSearch::ask`).
    pub fn ask_files(&self, text: &str) -> u64 {
        self.file_search.ask(text)
    }

    /// The last answer, which may be that to another section.
    pub fn file_results(&self) -> Arc<FileResults> {
        self.file_search.results()
    }

    /// How far the search for files is, by the settings and the states of the folders.
    pub fn file_state(&self, cx: &App) -> FileState {
        let settings = host::section::<LauncherSettings>(cx, ID);
        logic::file_state(&settings, &self.folders, |chosen| {
            self.read_before.contains(chosen)
        })
    }
}

impl LauncherSection {
    /// Asks for the files of the typed text if it asks for any. The last answer stays until the
    /// new one is there, so its files that match this text too do not blink.
    pub(super) fn ask_files(&mut self, cx: &App) {
        if logic::asks_files(self.filter, &self.query) {
            // Untrimmed: the answer is known by its text too.
            self.answer.newest = self.model.read(cx).ask_files(&self.query);
        }
    }

    /// Shows the files of a new answer to the newest request; any other answer changes nothing.
    pub(super) fn follow_answer(&mut self, cx: &App) {
        let results = self.model.read(cx).file_results();
        if results.generation != self.answer.newest || Arc::ptr_eq(&results, &self.answer.results) {
            return;
        }
        self.answer.results = results;
        let tiles = logic::with_files_of(&self.tiles, self.fresh_tiles(cx));
        self.replace_tiles(tiles, cx);
    }

    /// Takes how far the file search is now; true when that changed. Then the state line is made
    /// again, and the files are asked for again unless some are shown: only the user changes those.
    pub(super) fn follow_file_state(&mut self, cx: &App) -> bool {
        let state = self.model.read(cx).file_state(cx);
        if state == self.file_state {
            return false;
        }
        self.file_state = state;
        let is_file = |kind: &TileKind| matches!(kind, TileKind::File(_));
        if !self.tiles.iter().any(|tile| is_file(&tile.kind)) {
            self.ask_files(cx);
        }
        self.lay_out();
        true
    }
}
