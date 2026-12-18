//! The user's own plain copy of a text, as the selection pill's and the text window's Copy make
//! it: written off the main thread unless the clipboard holds exactly that text, and logged by
//! what became of it, never by the text. Also the icons of Copy and Paste.

use std::sync::Arc;

use gpui::App;
use toolcrab_platform::{Pasteboard, PasteboardContent, PasteboardRead};

use crate::Lucide;

/// The icon of a Copy button.
pub const COPY_ICON: Lucide = Lucide::Copy;
/// The icon of a Paste button.
pub const PASTE_ICON: Lucide = Lucide::ClipboardPaste;

/// Opens the pasteboard a copy writes to; a fake in tests.
pub type OpenBoard = Arc<dyn Fn() -> anyhow::Result<Box<dyn Pasteboard>> + Send + Sync>;

/// Writes `text` as a plain copy of the user (unmarked, not concealed) unless the clipboard
/// holds exactly it; whether it wrote.
pub fn copy_text(board: &dyn Pasteboard, text: &str) -> anyhow::Result<bool> {
    let held = matches!(
        board.read(),
        Ok(PasteboardRead::Content { content: PasteboardContent::Text(held), .. }) if held == text
    );
    if held {
        return Ok(false);
    }
    board.write_text(text, false)?;
    Ok(true)
}

/// `copy_text`, for the log: what became of the copy. A failure is logged as an error that
/// `who` (the caller's log prefix) begins.
pub fn copy_logged(board: &dyn Pasteboard, text: &str, who: &str) -> &'static str {
    match copy_text(board, text) {
        Ok(true) => "copy written",
        Ok(false) => "copy skipped, the clipboard holds the text",
        Err(error) => {
            log::error!("{who} cannot copy the text: {error:#}");
            "copy failed"
        }
    }
}

/// Copies `text` as the user's plain copy (`copy_text`) on the background executor, as a
/// pasteboard read may wait on the app that holds the content, and logs `"{who} {what}"`:
/// copy written, skipped or failed. `who` is the caller's log prefix, such as `pill: gesture 3`.
pub fn copy_in_background(open: OpenBoard, text: String, who: String, cx: &App) {
    cx.background_executor()
        .spawn(async move {
            let did = match open() {
                Ok(board) => copy_logged(board.as_ref(), &text, &who),
                Err(error) => {
                    log::error!("{who} cannot copy the text: {error:#}");
                    "copy failed"
                }
            };
            log::debug!("{who} {did}");
        })
        .detach();
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;
    use toolcrab_core::testing::{capture_logs, logged};
    use toolcrab_platform::RichText;
    use toolcrab_platform::keeper::Board;

    use super::*;
    use crate::testing::SharedBoard;

    fn text(text: &str) -> PasteboardRead {
        PasteboardRead::Content {
            content: PasteboardContent::Text(text.into()),
            source_app: None,
            rich: RichText::default(),
        }
    }

    #[gpui::test]
    fn a_copy_writes_the_text_once_plain_unmarked_and_not_concealed(cx: &mut TestAppContext) {
        let board = SharedBoard::new(Board::holding(text("something else")));
        cx.update(|cx| {
            copy_in_background(board.open(), "one two three".into(), "test:".into(), cx);
        });
        cx.run_until_parked();
        assert_eq!(
            board.0.writes(),
            [(
                PasteboardContent::Text("one two three".into()),
                RichText::default(),
                false
            )]
        );
        assert_eq!(board.0.change_count(), 1, "one write");
    }

    #[gpui::test]
    fn a_copy_writes_nothing_when_the_clipboard_holds_the_text(cx: &mut TestAppContext) {
        let board = SharedBoard::new(Board::holding(text("one two three")));
        cx.update(|cx| {
            copy_in_background(board.open(), "one two three".into(), "test:".into(), cx);
        });
        cx.run_until_parked();
        assert!(board.0.writes().is_empty());
        assert_eq!(board.0.change_count(), 0);
    }

    #[test]
    fn a_failed_write_reads_as_failed() {
        let board = Board::default();
        *board.failing.lock().unwrap() = true;
        assert!(copy_text(&board, "words").is_err());
        assert_eq!(copy_logged(&board, "words", "test:"), "copy failed");
    }

    #[gpui::test]
    fn the_log_tells_what_became_of_the_copy_never_the_text(cx: &mut TestAppContext) {
        capture_logs();
        const MARKER: &str = "ui-copy-marker-8d2f41";
        let failing = Board::default();
        *failing.failing.lock().unwrap() = true;
        for (who, board) in [
            ("copy-test-a", SharedBoard::new(Board::default())),
            (
                "copy-test-b",
                SharedBoard::new(Board::holding(text(MARKER))),
            ),
            ("copy-test-c", SharedBoard::new(failing)),
        ] {
            cx.update(|cx| copy_in_background(board.open(), MARKER.into(), who.into(), cx));
            cx.run_until_parked();
        }
        let unopened: OpenBoard = Arc::new(|| anyhow::bail!("no pasteboard"));
        cx.update(|cx| copy_in_background(unopened, MARKER.into(), "copy-test-d".into(), cx));
        cx.run_until_parked();
        let lines = logged();
        for line in [
            "copy-test-a copy written",
            "copy-test-b copy skipped",
            "copy-test-c cannot copy the text",
            "copy-test-c copy failed",
            "copy-test-d cannot copy the text",
            "copy-test-d copy failed",
        ] {
            assert!(lines.iter().any(|logged| logged.contains(line)), "{line}");
        }
        assert!(lines.iter().all(|line| !line.contains(MARKER)));
    }
}
