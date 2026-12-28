//! What the user typed, kept while something takes them away from the launcher: the next section
//! of the same kind that the user opens starts with it.

use std::path::PathBuf;

use gpui::{Context, Window};
use toolcrab_ui::{Presentation, opener};

use super::logic::Filter;
use super::{LauncherModel, LauncherSection};

/// How long a kept search waits for the user: enough to change something in the system's settings,
/// and short enough that the text is still the one they are busy with. In seconds.
pub(super) const KEPT_FOR: u64 = 10 * 60;

/// Whether a section shown as `taker` goes on with what one shown as `keeper` kept. The island is
/// apart from the panels: a text comes back only in the kind of surface it was typed in.
/// The main window's page does not close, so its text needs no keeping.
fn takes_from(taker: Presentation, keeper: Presentation) -> bool {
    use Presentation::{Centre, Island, Popover, Window};
    match keeper {
        Popover | Centre => matches!(taker, Popover | Centre),
        Island => taker == Island,
        Window => false,
    }
}

/// The text and the filter of a section.
#[derive(Debug)]
pub(super) struct KeptSearch {
    query: String,
    filter: Filter,
    keeper: Presentation,
    /// By the system's clock (Unix seconds), which goes on while the computer sleeps.
    at: u64,
}

impl LauncherModel {
    /// Whether a folder in its first reading is one that the system guards, holds one or is inside
    /// one. By the paths as they are spelled, since the disk may block: a link is not followed.
    pub(super) fn may_have_asked(&self) -> bool {
        let guarded = self.files.guarded();
        let mut folders = self.folders.iter().map(|status| &status.chosen);
        folders.any(|chosen| {
            let is_near =
                |guarded: &PathBuf| chosen.starts_with(guarded) || guarded.starts_with(chosen);
            guarded.iter().any(is_near) && self.is_first_reading(chosen)
        })
    }

    /// Keeps `query` and `filter` for [`Self::take_search`], in place of what was kept before.
    fn keep_search(&mut self, query: String, filter: Filter, keeper: Presentation) {
        let at = self.launcher.unix_now();
        self.kept_search = Some(KeptSearch {
            query,
            filter,
            keeper,
            at,
        });
    }

    /// Gives what was kept last and forgets it; `None` too when that is longer ago than
    /// [`KEPT_FOR`] or the clock was moved back since. What `taker` may not take stays.
    fn take_search(&mut self, taker: Presentation) -> Option<(String, Filter)> {
        let kept = self
            .kept_search
            .take_if(|kept| takes_from(taker, kept.keeper))?;
        let age = self.launcher.unix_now().checked_sub(kept.at)?;
        (age <= KEPT_FOR).then_some((kept.query, kept.filter))
    }
}

impl LauncherSection {
    /// Keeps the text and the filter of this section for the next opening by the user. Nothing,
    /// and what was kept before stays, when the text is blank or no section could take it.
    pub(super) fn keep_search(&self, cx: &mut Context<Self>) {
        let keeper = self.presentation;
        if self.query.trim().is_empty() || !takes_from(keeper, keeper) {
            return;
        }
        let (query, filter) = (self.query.clone(), self.filter);
        self.model
            .update(cx, |model, _| model.keep_search(query, filter, keeper));
    }

    /// Goes on with the kept search in an opening whose field is empty. One by an agent leaves it
    /// until the user asks for a section, and one by hover for the next opening, as this one ends
    /// when the pointer leaves. To be called before [`Self::choose_for_user`], which
    /// ends the wait for the user.
    ///
    /// Decision record: `docs/adr/0049-launcher-render-follows-state.md`.
    pub(super) fn restore_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let is_for_user = self.awaits_user && !opener::shown_by_agent(window, cx);
        if !is_for_user
            || opener::opened_by_hover(window, cx)
            || !self.query.is_empty()
            || self.is_composing(window, cx)
        {
            return;
        }
        let taker = self.presentation;
        let kept = (self.model).update(cx, |model, _| model.take_search(taker));
        let Some((query, filter)) = kept else {
            return;
        };
        self.filter = filter;
        self.refused_seen = None;
        self.replace_text(query, window, cx);
        window.request_animation_frame();
    }
}
