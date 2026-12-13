//! What the pill's tests share: a gesture's end, reads and offers, and a pasteboard an app's
//! pressed Copy can be kept on.

use std::sync::{Arc, Mutex};

use anyhow::Result;
use toolcrab_core::selection::{Inbox, Press, PressEngine, Pressing};
use toolcrab_platform::{
    AppId, CopyFocus, CopyOffer, Editability, FakeSelection, Pasteboard, PasteboardContent,
    PasteboardRead, PasteboardSnapshot, Pid, PressWindow, RichText, SelectionEnd, SelectionRead,
};

/// Where the test gestures end.
pub const AT: (f64, f64) = (300.0, 400.0);
/// The app in front.
pub const APP: Pid = Pid(42);

pub fn end() -> SelectionEnd {
    SelectionEnd {
        at: Some(AT),
        from: Some((200.0, 400.0)),
        window: PressWindow::Content,
    }
}

pub fn read_of(text: &str, app: Option<AppId>) -> SelectionRead {
    SelectionRead {
        text: text.into(),
        app,
        editability: Editability::Editable,
        blocks: Vec::new(),
    }
}

pub fn offer(app: Option<AppId>) -> CopyOffer {
    CopyOffer {
        app,
        pid: Pid(7),
        focus: CopyFocus::Field,
    }
}

/// A pasteboard that holds one text and lets the app's Copy put another there.
#[derive(Clone, Default)]
pub struct Board(Arc<Mutex<(i64, String)>>);

impl Pasteboard for Board {
    fn change_count(&self) -> i64 {
        self.0.lock().unwrap().0
    }

    fn read(&self) -> Result<PasteboardRead> {
        Ok(PasteboardRead::Content {
            content: PasteboardContent::Text(self.0.lock().unwrap().1.clone()),
            source_app: None,
            rich: RichText::default(),
        })
    }

    fn write(&self, content: &PasteboardContent, _: &RichText, _: bool) -> Result<()> {
        let PasteboardContent::Text(text) = content else {
            anyhow::bail!("text only");
        };
        let mut state = self.0.lock().unwrap();
        *state = (state.0 + 1, text.clone());
        Ok(())
    }

    fn snapshot(&self, _cap: usize) -> Result<Option<PasteboardSnapshot>> {
        Ok(Some(PasteboardSnapshot { items: Vec::new() }))
    }
}

/// Presses the app's Copy for `inbox`'s current gesture through `engine`, as copy on select
/// would; while a listener fetches, the hub keeps it as awaited until the press is dropped,
/// then as giving no text.
pub fn press(
    engine: &PressEngine,
    board: &Board,
    selection: &FakeSelection,
    inbox: &Inbox,
) -> Press {
    selection.offer_copy(offer(None), || {});
    let prepared = engine.prepare(board).unwrap();
    match engine
        .press(board, inbox, prepared, &offer(None), end(), || true)
        .unwrap()
    {
        Pressing::Pressed(press) => *press,
        Pressing::NotPressed(why) => panic!("not pressed: {why:?}"),
    }
}
