//! The paste keeper: copies a text for a paste, concealed, keeping what the pasteboard held before,
//! and puts that back once pasted. Two keepers at once (on different threads) keep the user's
//! content too: each kept copy is recorded with what it stands for ([`Pasteboard::keep_earlier`]),
//! so a second keeper reading the first one's copy keeps the user's content instead of nothing.

use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use anyhow::Result;

use crate::{Pasteboard, PasteboardContent, PasteboardRead, RichText};

/// What the pasteboard held before a copy for a paste.
#[derive(Debug, Clone, PartialEq)]
pub enum Earlier {
    /// Read whole: it goes back.
    Content(PasteboardContent, RichText),
    /// Nothing, or a marked copy (concealed, transient) that is not read: the put-back clears.
    Nothing,
    /// Content that could not be read (forms Toolcrab does not read, a failed or timed-out
    /// read): the put-back leaves the copy, as clearing would lose it for sure.
    Unreadable,
}

/// A copy for a paste: its text and what the pasteboard held before.
#[derive(Debug, Clone, PartialEq)]
pub struct Kept {
    earlier: Earlier,
    /// The text copied.
    text: String,
    /// [`Pasteboard::change_count`] right before that copy.
    found: i64,
    /// [`Pasteboard::change_count`] right after that copy.
    count: i64,
}

impl Kept {
    /// What the pasteboard held before this copy: what [`put_back`] writes back.
    pub fn earlier(&self) -> &Earlier {
        &self.earlier
    }

    /// What goes back after `newer`, a later copy for a paste made before this one was put
    /// back: this content while the pasteboard did not change between the two copies (it held
    /// this copy's text), else what `newer` kept (the user copied in between).
    pub fn carried_over(self, newer: Kept) -> Kept {
        if newer.found != self.count {
            return newer;
        }
        Kept {
            earlier: self.earlier,
            ..newer
        }
    }
}

/// The longest the read of what the pasteboard held may hold up a paste. A slow owner on X11 could
/// take 3 s, long after the user stopped. Ours.
pub const KEEP_READ_LIMIT: Duration = Duration::from_millis(500);

/// From the paste keys to the [`put_back`], so that the app has read the pasted text (some read it
/// a moment later). Ours.
pub const RESTORE_DELAY: Duration = Duration::from_secs(1);

/// Held across each keeper call, so no other keeper reads or writes between a copy and its
/// record, or between a put-back's check and its write.
static KEEPING: Mutex<()> = Mutex::new(());

fn keeping() -> MutexGuard<'static, ()> {
    KEEPING.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What the pasteboard holds before a copy for a paste, to put back after it. A put-back of
/// Toolcrab's (a keeper's or copy on select's) reads as concealed: [`Pasteboard::put_back_content`]
/// tells it from another app's secret, as [`Pasteboard::kept_earlier`] tells a keeper's own copy.
/// An empty read is [`Earlier::Nothing`] only where the pasteboard says it holds no type at all
/// ([`Pasteboard::is_empty`]).
fn earlier(pasteboard: &dyn Pasteboard, count: i64) -> Earlier {
    match pasteboard.read_within(KEEP_READ_LIMIT) {
        Ok(PasteboardRead::Content { content, rich, .. }) => Earlier::Content(content, rich),
        Ok(PasteboardRead::Concealed) => pasteboard
            .put_back_content(count)
            .map(|(content, rich)| Earlier::Content(content, rich))
            .or_else(|| pasteboard.kept_earlier(count))
            .unwrap_or(Earlier::Nothing),
        Ok(PasteboardRead::Transient) => Earlier::Nothing,
        Ok(PasteboardRead::Empty) if pasteboard.is_empty() => Earlier::Nothing,
        Ok(PasteboardRead::Empty) => Earlier::Unreadable,
        Err(error) => {
            log::warn!("the clipboard is not kept for after the paste: {error:#}");
            Earlier::Unreadable
        }
    }
}

/// Puts `text` on the pasteboard, concealed so no clipboard history records it, and keeps what the
/// pasteboard held before, to [`put_back`] once pasted. A write that fails after it may have
/// cleared the pasteboard writes the content read before back (as [`Pasteboard::put_back`]) and
/// still returns its own error.
pub fn copy_keeping(pasteboard: &dyn Pasteboard, text: &str) -> Result<Kept> {
    let _keeping = keeping();
    let found = pasteboard.change_count();
    let earlier = earlier(pasteboard, found);
    if let Err(error) = pasteboard.write_text(text, true) {
        if !crate::is_pasteboard_untouched(&error)
            && let Earlier::Content(content, rich) = &earlier
            && let Err(back) = pasteboard.put_back(content, rich)
        {
            log::error!("the clipboard is not given back after a failed copy: {back:#}");
        }
        return Err(error);
    }
    let count = pasteboard.change_count();
    pasteboard.keep_earlier(count, &earlier);
    Ok(Kept {
        earlier,
        text: text.to_string(),
        found,
        count,
    })
}

/// Unless the pasteboard changed since the copy of `kept`: writes what it held before back, marked
/// concealed, or clears it when it held nothing to keep (empty, concealed, transient); leaves the
/// copy when what it held could not be read ([`Earlier::Unreadable`]), which from then on stands
/// for nothing: a later copy over it keeps [`Earlier::Nothing`].
pub fn put_back(pasteboard: &dyn Pasteboard, kept: &Kept) -> Result<()> {
    let _keeping = keeping();
    let earlier = match &kept.earlier {
        Earlier::Content(content, rich) => Some((content, rich)),
        Earlier::Nothing => None,
        Earlier::Unreadable => {
            log::info!("the clipboard is left as is after the paste: what it held was unreadable");
            if pasteboard.kept_earlier(kept.count).is_some() {
                pasteboard.keep_earlier(kept.count, &Earlier::Nothing);
            }
            return Ok(());
        }
    };
    pasteboard.restore(earlier, kept.count)?;
    Ok(())
}

/// No paste follows the copy of `kept`: writes its text again as a plain copy, unless the
/// pasteboard changed since.
pub fn unconceal(pasteboard: &dyn Pasteboard, kept: &Kept) -> Result<()> {
    let _keeping = keeping();
    if pasteboard.changed_since(kept.count) {
        return Ok(());
    }
    pasteboard.write_text(&kept.text, false)
}

#[cfg(any(test, feature = "test-support"))]
pub use board::Board;

#[cfg(any(test, feature = "test-support"))]
mod board {
    use std::sync::Mutex;
    use std::time::Duration;

    use anyhow::{Result, anyhow, bail};

    use super::Earlier;
    use crate::{
        AppId, Pasteboard, PasteboardContent, PasteboardRead, PasteboardUntouched, RichText,
    };

    /// A pasteboard in memory: a write bumps the count and reads back as written (concealed
    /// as `Concealed`); `copy_elsewhere` is another app's copy. Its put-back and kept-copy
    /// records are its own, so tests running at once never share them.
    #[derive(Default)]
    pub struct Board {
        count: Mutex<i64>,
        /// What a read answers; `None`: it holds no type at all (`is_empty`).
        pub now: Mutex<Option<Result<PasteboardRead, String>>>,
        /// Toolcrab's last write, whether concealed; `None` after a clear or another copy.
        held: Mutex<Option<(PasteboardContent, bool)>>,
        writes: Mutex<Vec<(PasteboardContent, RichText, bool)>>,
        /// A write or a clear fails while set.
        pub failing: Mutex<bool>,
        /// The next write fails, saying the board is untouched (`is_pasteboard_untouched`).
        pub untouched: Mutex<bool>,
        /// The next writes clear the board, then fail with these errors, first to last, as a
        /// write that macOS refuses after its clear.
        pub refusing: Mutex<Vec<&'static str>>,
        /// The last `put_back`: the change count right after it and its content.
        put_back: Mutex<Option<(i64, PasteboardContent, RichText)>>,
        /// The last `keep_earlier`.
        kept: Mutex<Option<(i64, Earlier)>>,
        /// The limit of each read, `None` for an unbounded one.
        pub read_limits: Mutex<Vec<Option<Duration>>>,
        /// Another app's copy is seen but not counted yet (`change_pending`).
        pending: Mutex<bool>,
    }

    impl Board {
        /// A board whose reads answer `read`.
        pub fn holding(read: PasteboardRead) -> Self {
            let board = Self::default();
            *board.now.lock().unwrap() = Some(Ok(read));
            board
        }

        /// Another app copied `read`.
        pub fn copy_elsewhere(&self, read: PasteboardRead) {
            *self.count.lock().unwrap() += 1;
            *self.now.lock().unwrap() = Some(Ok(read));
            *self.held.lock().unwrap() = None;
        }

        fn read_now(&self) -> Result<PasteboardRead> {
            match self.now.lock().unwrap().clone() {
                Some(Ok(read)) => Ok(read),
                Some(Err(error)) => bail!(error),
                None => Ok(PasteboardRead::Empty),
            }
        }

        /// Another app emptied the pasteboard: it holds no type at all (`is_empty`).
        pub fn clear_elsewhere(&self) {
            *self.count.lock().unwrap() += 1;
            *self.now.lock().unwrap() = None;
            *self.held.lock().unwrap() = None;
        }

        /// `copy_elsewhere` whose count is still to come (`change_pending`).
        pub fn copy_settling(&self, read: PasteboardRead) {
            *self.now.lock().unwrap() = Some(Ok(read));
            *self.held.lock().unwrap() = None;
            *self.pending.lock().unwrap() = true;
        }

        /// Every write, oldest first, with whether concealed.
        pub fn writes(&self) -> Vec<(PasteboardContent, RichText, bool)> {
            self.writes.lock().unwrap().clone()
        }

        /// What Toolcrab wrote last and whether concealed; `None` when it reads otherwise.
        pub fn held(&self) -> Option<(PasteboardContent, bool)> {
            self.held.lock().unwrap().clone()
        }
    }

    impl Pasteboard for Board {
        fn change_count(&self) -> i64 {
            *self.count.lock().unwrap()
        }

        fn change_pending(&self) -> bool {
            *self.pending.lock().unwrap()
        }

        fn read(&self) -> Result<PasteboardRead> {
            self.read_limits.lock().unwrap().push(None);
            self.read_now()
        }

        fn read_within(&self, limit: Duration) -> Result<PasteboardRead> {
            self.read_limits.lock().unwrap().push(Some(limit));
            self.read_now()
        }

        fn write(
            &self,
            content: &PasteboardContent,
            rich: &RichText,
            concealed: bool,
        ) -> Result<()> {
            if *self.failing.lock().unwrap() {
                bail!("the board fails");
            }
            if std::mem::take(&mut *self.untouched.lock().unwrap()) {
                return Err(anyhow!(PasteboardUntouched));
            }
            let refusal = {
                let mut refusing = self.refusing.lock().unwrap();
                (!refusing.is_empty()).then(|| refusing.remove(0))
            };
            if let Some(refusal) = refusal {
                self.clear()?;
                bail!(refusal);
            }
            *self.count.lock().unwrap() += 1;
            let read = if concealed {
                PasteboardRead::Concealed
            } else {
                PasteboardRead::Content {
                    content: content.clone(),
                    source_app: Some(AppId::bundle("com.example.Source")),
                    rich: rich.clone(),
                }
            };
            *self.now.lock().unwrap() = Some(Ok(read));
            *self.held.lock().unwrap() = Some((content.clone(), concealed));
            let write = (content.clone(), rich.clone(), concealed);
            self.writes.lock().unwrap().push(write);
            Ok(())
        }

        /// Nothing was ever written, or it was cleared; a set `Empty` read is unreadable content.
        fn is_empty(&self) -> bool {
            self.now.lock().unwrap().is_none()
        }

        fn clear(&self) -> Result<()> {
            if *self.failing.lock().unwrap() {
                bail!("the board fails");
            }
            *self.count.lock().unwrap() += 1;
            *self.now.lock().unwrap() = None;
            *self.held.lock().unwrap() = None;
            Ok(())
        }

        fn put_back(&self, content: &PasteboardContent, rich: &RichText) -> Result<()> {
            self.write(content, rich, true)?;
            *self.put_back.lock().unwrap() =
                Some((self.change_count(), content.clone(), rich.clone()));
            Ok(())
        }

        fn put_back_content(&self, count: i64) -> Option<(PasteboardContent, RichText)> {
            let put_back = self.put_back.lock().unwrap();
            put_back
                .as_ref()
                .filter(|(at, ..)| *at == count)
                .map(|(_, content, rich)| (content.clone(), rich.clone()))
        }

        fn keep_earlier(&self, count: i64, earlier: &Earlier) {
            *self.kept.lock().unwrap() = Some((count, earlier.clone()));
        }

        fn kept_earlier(&self, count: i64) -> Option<Earlier> {
            let kept = self.kept.lock().unwrap();
            kept.as_ref()
                .filter(|(at, _)| *at == count)
                .map(|(_, earlier)| earlier.clone())
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::AppId;

    fn held(content: PasteboardContent, rich: RichText) -> PasteboardRead {
        PasteboardRead::Content {
            content,
            source_app: Some(AppId::bundle("com.example.Source")),
            rich,
        }
    }

    fn text(s: &str) -> PasteboardContent {
        PasteboardContent::Text(s.into())
    }

    fn plain(s: &str) -> (PasteboardContent, RichText, bool) {
        (text(s), RichText::default(), false)
    }

    fn concealed(s: &str) -> (PasteboardContent, RichText, bool) {
        (text(s), RichText::default(), true)
    }

    fn rich() -> RichText {
        RichText {
            rtf: Some(b"{\\rtf1 Hi}".to_vec()),
            html: Some(b"<b>Hi</b>".to_vec()),
        }
    }

    fn kept(
        earlier: Option<(PasteboardContent, RichText)>,
        text: &str,
        found: i64,
        count: i64,
    ) -> Kept {
        Kept {
            earlier: earlier.map_or(Earlier::Nothing, |(content, rich)| {
                Earlier::Content(content, rich)
            }),
            text: text.into(),
            found,
            count,
        }
    }

    #[test]
    fn a_copy_for_a_paste_is_concealed_and_keeps_text_with_its_formatting_an_image_or_files() {
        let files = PasteboardContent::Files(vec![PathBuf::from("/tmp/a.txt"), "/tmp/b".into()]);
        let cases = [
            (text("Hi"), rich()),
            (text(""), RichText::default()),
            (
                PasteboardContent::Image(vec![0x89, b'P', b'N', b'G']),
                RichText::default(),
            ),
            (files, RichText::default()),
        ];
        for (content, rich) in cases {
            let board = Board::holding(held(content.clone(), rich.clone()));
            let got = copy_keeping(&board, "Dictated.").unwrap();
            assert_eq!(
                got,
                kept(Some((content.clone(), rich)), "Dictated.", 0, 1),
                "{content:?}: the count after the copy"
            );
            assert_eq!(board.writes(), [concealed("Dictated.")]);
        }
    }

    #[test]
    fn the_read_before_a_copy_for_a_paste_is_bounded_and_a_plain_copy_reads_nothing() {
        let board = Board::holding(held(text("Mine."), RichText::default()));
        copy_keeping(&board, "Dictated.").unwrap();
        assert_eq!(*board.read_limits.lock().unwrap(), [Some(KEEP_READ_LIMIT)]);
        assert!(
            KEEP_READ_LIMIT <= Duration::from_millis(500),
            "a few hundred ms"
        );
        board.write_text("Copied.", false).unwrap();
        assert_eq!(board.read_limits.lock().unwrap().len(), 1);
    }

    #[test]
    fn after_an_empty_concealed_or_transient_pasteboard_the_put_back_clears_it() {
        let reads = [
            None,
            Some(Ok(PasteboardRead::Concealed)),
            Some(Ok(PasteboardRead::Transient)),
        ];
        for read in reads {
            let board = Board::default();
            *board.now.lock().unwrap() = read.clone();
            let got = copy_keeping(&board, "Dictated.").unwrap();
            assert_eq!(got, kept(None, "Dictated.", 0, 1), "{read:?}");
            assert_eq!(board.writes(), [concealed("Dictated.")], "{read:?}");
            put_back(&board, &got).unwrap();
            assert_eq!(board.read().unwrap(), PasteboardRead::Empty, "{read:?}");
            assert_eq!(board.held(), None, "{read:?}: the text is gone");
            assert_eq!(board.change_count(), 2, "{read:?}");
        }
    }

    #[test]
    fn after_content_that_could_not_be_read_the_put_back_leaves_the_copy() {
        let reads = [Ok(PasteboardRead::Empty), Err("unreadable".to_string())];
        for read in reads {
            let board = Board::default();
            *board.now.lock().unwrap() = Some(read.clone());
            let got = copy_keeping(&board, "Dictated.").unwrap();
            assert_eq!(got.earlier, Earlier::Unreadable, "{read:?}");
            put_back(&board, &got).unwrap();
            assert_eq!(
                board.writes(),
                [concealed("Dictated.")],
                "{read:?}: no write"
            );
            assert_eq!(
                board.held(),
                Some((text("Dictated."), true)),
                "{read:?}: never emptied"
            );
            assert_eq!(board.change_count(), 1, "{read:?}");
        }
    }

    #[test]
    fn an_unreadable_earlier_content_is_carried_over_only_while_the_pasteboard_is_unchanged() {
        let board = Board::holding(PasteboardRead::Empty);
        let first = copy_keeping(&board, "One.").unwrap();
        let second = copy_keeping(&board, "Two.").unwrap();
        let carried = first.clone().carried_over(second);
        assert_eq!(
            carried.earlier,
            Earlier::Unreadable,
            "still what the user had"
        );
        assert_eq!(carried.text, "Two.");
        board.copy_elsewhere(held(text("Mine"), RichText::default()));
        let third = copy_keeping(&board, "Three.").unwrap();
        let carried = first.carried_over(third);
        assert_eq!(
            carried.earlier,
            Earlier::Content(text("Mine"), RichText::default()),
            "the user copied in between"
        );
        put_back(&board, &carried).unwrap();
        assert_eq!(
            board.writes().last(),
            Some(&(text("Mine"), RichText::default(), true))
        );
    }

    #[test]
    fn a_failed_copy_fails_and_keeps_nothing() {
        let board = Board::holding(held(text("Mine"), RichText::default()));
        *board.failing.lock().unwrap() = true;
        assert!(copy_keeping(&board, "Dictated.").is_err());
        assert!(board.writes().is_empty());
    }

    #[test]
    fn the_put_back_writes_or_clears_only_while_nothing_was_copied_since() {
        for earlier in [Some(held(text("Mine"), rich())), None] {
            for moved in [false, true] {
                let board = Board::default();
                *board.now.lock().unwrap() = earlier.clone().map(Ok);
                let got = copy_keeping(&board, "Dictated.").unwrap();
                if moved {
                    board.copy_elsewhere(held(text("Newer"), RichText::default()));
                }
                put_back(&board, &got).unwrap();
                let case = format!("earlier {}, moved {moved}", earlier.is_some());
                let want = match (moved, earlier.is_some()) {
                    (false, true) => vec![concealed("Dictated."), (text("Mine"), rich(), true)],
                    _ => vec![concealed("Dictated.")],
                };
                assert_eq!(board.writes(), want, "{case}");
                let read = board.read().unwrap();
                if moved {
                    assert_eq!(read, held(text("Newer"), RichText::default()), "{case}");
                } else if earlier.is_none() {
                    assert_eq!(read, PasteboardRead::Empty, "{case}: cleared");
                }
                assert_eq!(
                    board.put_back_content(board.change_count()).is_some(),
                    !moved && earlier.is_some(),
                    "{case}"
                );
            }
        }
    }

    #[test]
    fn a_copy_not_pasted_is_written_again_plain_unless_the_user_copied_since() {
        for moved in [false, true] {
            let board = Board::holding(held(text("Mine"), rich()));
            let got = copy_keeping(&board, "Dictated.").unwrap();
            if moved {
                board.copy_elsewhere(held(text("Newer"), RichText::default()));
            }
            unconceal(&board, &got).unwrap();
            if moved {
                assert_eq!(board.writes(), [concealed("Dictated.")]);
                assert_eq!(
                    board.read().unwrap(),
                    held(text("Newer"), RichText::default())
                );
            } else {
                assert_eq!(board.writes(), [concealed("Dictated."), plain("Dictated.")]);
                assert_eq!(board.held(), Some((text("Dictated."), false)));
            }
        }
    }

    #[test]
    fn the_next_copy_takes_the_content_put_back_while_the_pasteboard_is_unchanged() {
        let board = Board::holding(held(text("Mine"), rich()));
        let first = copy_keeping(&board, "One.").unwrap();
        put_back(&board, &first).unwrap();
        assert_eq!(board.read().unwrap(), PasteboardRead::Concealed);
        let again = copy_keeping(&board, "Two.").unwrap();
        assert_eq!(again, kept(Some((text("Mine"), rich())), "Two.", 2, 3));
        put_back(&board, &again).unwrap();

        board.copy_elsewhere(held(text("Copied since."), RichText::default()));
        let third = copy_keeping(&board, "Three.").unwrap();
        assert_eq!(
            third.earlier,
            Earlier::Content(text("Copied since."), RichText::default()),
            "read, not remembered"
        );
        put_back(&board, &third).unwrap();

        board.copy_elsewhere(PasteboardRead::Concealed);
        let secret = copy_keeping(&board, "Four.").unwrap();
        assert_eq!(
            secret.earlier,
            Earlier::Nothing,
            "another app's secret is not taken for ours"
        );
    }

    #[test]
    fn a_copy_not_counted_yet_is_left_alone_by_the_put_back_and_the_plain_copy() {
        for unconcealing in [false, true] {
            let board = Board::holding(held(text("Mine"), rich()));
            let got = copy_keeping(&board, "Dictated.").unwrap();
            board.copy_settling(held(text("Copied just now."), RichText::default()));
            if unconcealing {
                unconceal(&board, &got).unwrap();
            } else {
                put_back(&board, &got).unwrap();
            }
            assert_eq!(board.writes(), [concealed("Dictated.")], "{unconcealing}");
            assert_eq!(
                board.read().unwrap(),
                held(text("Copied just now."), RichText::default()),
                "{unconcealing}"
            );
        }
        let board = Board::holding(held(text("Mine"), rich()));
        let got = copy_keeping(&board, "Dictated.").unwrap();
        put_back(&board, &got).unwrap();
        assert_eq!(board.writes().len(), 2, "nothing pending: put back");
    }

    #[test]
    fn a_put_back_by_copy_on_select_is_kept_with_its_formatting_like_a_dictations_own() {
        let board = Board::holding(held(text("Mine"), rich()));
        board.put_back(&text("Mine"), &rich()).unwrap();
        assert_eq!(board.read().unwrap(), PasteboardRead::Concealed);
        let got = copy_keeping(&board, "Dictated.").unwrap();
        assert_eq!(got, kept(Some((text("Mine"), rich())), "Dictated.", 1, 2));
        put_back(&board, &got).unwrap();
        assert_eq!(
            board.writes().last(),
            Some(&(text("Mine"), rich(), true)),
            "put back, not cleared"
        );

        board.put_back(&text("Mine"), &rich()).unwrap();
        board.copy_elsewhere(PasteboardRead::Concealed);
        let secret = copy_keeping(&board, "Again.").unwrap();
        assert_eq!(
            secret.earlier,
            Earlier::Nothing,
            "a secret copied right after it"
        );
    }

    #[test]
    fn a_carried_over_content_stays_and_takes_the_text_and_counts_of_the_later_copy() {
        let first = kept(Some((text("Mine"), rich())), "One.", 3, 4);
        let later = |found| kept(None, "Two.", found, 9);
        assert_eq!(
            first.clone().carried_over(later(4)),
            kept(Some((text("Mine"), rich())), "Two.", 4, 9)
        );
        for moved in [5, 8, 3] {
            assert_eq!(
                first.clone().carried_over(later(moved)),
                later(moved),
                "found {moved}: the later copy's content"
            );
        }
    }

    #[test]
    fn a_second_copy_carries_the_first_content_over_unless_the_user_copied_in_between() {
        for copied in [false, true] {
            let board = Board::holding(held(text("Mine"), rich()));
            let first = copy_keeping(&board, "One.").unwrap();
            if copied {
                board.copy_elsewhere(held(text("Newer"), RichText::default()));
            }
            let second = copy_keeping(&board, "Two.").unwrap();
            let got = first.carried_over(second);
            let want = if copied { text("Newer") } else { text("Mine") };
            assert!(
                matches!(&got.earlier, Earlier::Content(content, _) if *content == want),
                "copied: {copied}"
            );
            put_back(&board, &got).unwrap();
            assert_eq!(board.writes().last().unwrap().0, want, "copied: {copied}");
        }
    }

    #[test]
    fn two_keepers_at_once_give_back_the_users_content_in_either_order() {
        for first_back_first in [true, false] {
            let board = Board::holding(held(text("Mine"), rich()));
            let first = copy_keeping(&board, "One.").unwrap();
            let second = copy_keeping(&board, "Two.").unwrap();
            if first_back_first {
                put_back(&board, &first).unwrap();
                put_back(&board, &second).unwrap();
            } else {
                put_back(&board, &second).unwrap();
                put_back(&board, &first).unwrap();
            }
            assert_eq!(
                board.held(),
                Some((text("Mine"), true)),
                "first put back first: {first_back_first}"
            );
        }
    }

    #[test]
    fn a_failed_copy_still_remembers_the_content_put_back() {
        let board = Board::holding(held(text("Mine"), rich()));
        let first = copy_keeping(&board, "One.").unwrap();
        put_back(&board, &first).unwrap();
        *board.failing.lock().unwrap() = true;
        assert!(copy_keeping(&board, "Two.").is_err());
        *board.failing.lock().unwrap() = false;
        let again = copy_keeping(&board, "Three.").unwrap();
        assert_eq!(again.earlier, Earlier::Content(text("Mine"), rich()));
    }

    #[test]
    fn a_copy_refused_after_the_clear_gives_back_the_text_or_image_held() {
        let image = PasteboardContent::Image(vec![0x89, b'P', b'N', b'G']);
        for (content, formatting) in [(text("Mine"), rich()), (image, RichText::default())] {
            let board = Board::holding(held(content.clone(), formatting.clone()));
            *board.refusing.lock().unwrap() = vec!["refused"];
            let error = copy_keeping(&board, "Dictated.").unwrap_err();
            assert_eq!(error.to_string(), "refused");
            assert_eq!(board.held(), Some((content.clone(), true)), "{content:?}");
            assert_eq!(
                board.writes(),
                [(content.clone(), formatting.clone(), true)],
                "only the content given back"
            );
            assert_eq!(
                board.put_back_content(board.change_count()),
                Some((content, formatting)),
                "recorded as a put-back"
            );
        }
    }

    #[test]
    fn a_copy_refused_after_the_clear_leaves_an_empty_board_empty() {
        let board = Board::default();
        *board.refusing.lock().unwrap() = vec!["refused"];
        assert_eq!(
            copy_keeping(&board, "Dictated.").unwrap_err().to_string(),
            "refused"
        );
        assert!(board.writes().is_empty());
        assert!(board.is_empty());
    }

    #[test]
    fn a_copy_that_failed_untouched_leaves_the_board_as_it_was() {
        let board = Board::holding(held(text("Mine"), rich()));
        *board.untouched.lock().unwrap() = true;
        let error = copy_keeping(&board, "Dictated.").unwrap_err();
        assert!(crate::is_pasteboard_untouched(&error));
        assert!(board.writes().is_empty());
        assert_eq!(board.change_count(), 0);
        assert_eq!(board.read().unwrap(), held(text("Mine"), rich()));
    }

    #[test]
    fn a_failed_give_back_after_a_refused_copy_still_tells_the_first_error() {
        let board = Board::holding(held(text("Mine"), rich()));
        *board.refusing.lock().unwrap() = vec!["first", "second"];
        let error = copy_keeping(&board, "Dictated.").unwrap_err();
        assert_eq!(error.to_string(), "first");
        assert!(
            board.refusing.lock().unwrap().is_empty(),
            "given back, refused"
        );
        assert!(board.writes().is_empty());
    }

    #[test]
    fn two_keepers_at_once_leave_an_unreadable_content_as_is_in_either_order() {
        for first_back_first in [true, false] {
            let board = Board::holding(PasteboardRead::Empty);
            let first = copy_keeping(&board, "One.").unwrap();
            let second = copy_keeping(&board, "Two.").unwrap();
            assert_eq!(second.earlier, Earlier::Unreadable);
            if first_back_first {
                put_back(&board, &first).unwrap();
                put_back(&board, &second).unwrap();
            } else {
                put_back(&board, &second).unwrap();
                put_back(&board, &first).unwrap();
            }
            assert_eq!(
                board.held(),
                Some((text("Two."), true)),
                "first put back first: {first_back_first}: not cleared"
            );
        }
    }

    #[test]
    fn a_kept_copy_is_recorded_for_its_count_only() {
        let board = Board::holding(held(text("Mine"), rich()));
        copy_keeping(&board, "One.").unwrap();
        board.copy_elsewhere(PasteboardRead::Concealed);
        let second = copy_keeping(&board, "Two.").unwrap();
        assert_eq!(
            second.earlier,
            Earlier::Nothing,
            "a password manager's copy after it is not taken for the user's content"
        );
        assert_eq!(board.put_back_content(1), None, "not a put-back");
    }

    #[test]
    fn a_users_copy_between_two_kept_copies_is_what_the_second_keeps() {
        let board = Board::holding(held(text("Mine"), rich()));
        let first = copy_keeping(&board, "One.").unwrap();
        board.copy_elsewhere(held(text("Newer"), RichText::default()));
        let second = copy_keeping(&board, "Two.").unwrap();
        assert_eq!(
            second.earlier,
            Earlier::Content(text("Newer"), RichText::default())
        );
        put_back(&board, &first).unwrap();
        put_back(&board, &second).unwrap();
        assert_eq!(board.held(), Some((text("Newer"), true)));
    }

    #[test]
    fn one_keeper_after_an_unreadable_content_left_as_is_clears_after_its_next_copy() {
        let board = Board::holding(PasteboardRead::Empty);
        let first = copy_keeping(&board, "One.").unwrap();
        put_back(&board, &first).unwrap();
        assert_eq!(board.held(), Some((text("One."), true)), "the copy is left");
        let second = copy_keeping(&board, "Two.").unwrap();
        assert_eq!(second.earlier, Earlier::Nothing);
        put_back(&board, &second).unwrap();
        assert_eq!(board.held(), None, "cleared");
        assert_eq!(board.read().unwrap(), PasteboardRead::Empty);
    }
}
