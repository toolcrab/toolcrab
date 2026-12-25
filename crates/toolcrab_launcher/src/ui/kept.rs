//! What the user typed, kept while something takes them away from the launcher: the next section
//! the user opens starts with it.

use gpui::{Context, Window};
use toolcrab_ui::opener;

use super::logic::Filter;
use super::{LauncherModel, LauncherSection};

/// How long a kept search waits for the user: enough to change something in the system's settings,
/// and short enough that the text is still the one they are busy with. In seconds.
pub(super) const KEPT_FOR: u64 = 10 * 60;

/// The text and the filter of a section.
#[derive(Debug)]
pub(super) struct KeptSearch {
    query: String,
    filter: Filter,
    /// By the system's clock (Unix seconds), which goes on while the computer sleeps.
    at: u64,
}

impl LauncherModel {
    /// Keeps `query` and `filter` for [`Self::take_search`], in place of what was kept before.
    pub(super) fn keep_search(&mut self, query: String, filter: Filter) {
        let at = self.launcher.unix_now();
        self.kept_search = Some(KeptSearch { query, filter, at });
    }

    /// Gives what was kept last and forgets it; `None` too when that is longer ago than
    /// [`KEPT_FOR`] or the clock was moved back since.
    fn take_search(&mut self) -> Option<(String, Filter)> {
        let kept = self.kept_search.take()?;
        let age = self.launcher.unix_now().checked_sub(kept.at)?;
        (age <= KEPT_FOR).then_some((kept.query, kept.filter))
    }
}

impl LauncherSection {
    /// Keeps the text and the filter of this section for the next opening by the user.
    pub(super) fn keep_search(&self, cx: &mut Context<Self>) {
        let (query, filter) = (self.query.clone(), self.filter);
        self.model
            .update(cx, |model, _| model.keep_search(query, filter));
    }

    /// Goes on with the kept search in an opening whose field is empty. One by an agent leaves it
    /// until the user asks for a section. To be called before [`Self::choose_for_user`], which
    /// ends the wait for the user.
    pub(super) fn restore_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let is_for_user = self.awaits_user && !opener::shown_by_agent(window, cx);
        if !is_for_user || !self.query.is_empty() || self.is_composing(window, cx) {
            return;
        }
        let kept = self.model.update(cx, |model, _| model.take_search());
        let Some((query, filter)) = kept else {
            return;
        };
        self.filter = filter;
        self.refused_seen = None;
        self.replace_text(query, window, cx);
        // For the island, which read this section's height before.
        window.request_animation_frame();
    }
}
