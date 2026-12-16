//! What the pill's tests share: a gesture's end, reads and offers, and a pasteboard an app's
//! pressed Copy can be kept on.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use anyhow::Result;
use futures::channel::mpsc::{self, UnboundedReceiver};
use gpui::{App, Global};
use serde_json::Value;
use toolcrab_core::selection::{Inbox, Listener, Press, PressEngine, Pressing, SelectionHub};
use toolcrab_platform::{
    AppId, CopyFocus, CopyOffer, Editability, FakeSelection, GestureKind, Pasteboard,
    PasteboardContent, PasteboardRead, PasteboardSnapshot, Pid, PressWindow, RichText, ScreenRect,
    SelectionEnd, SelectionRead, TextBlock,
};
use toolcrab_ui::feature::{FeatureUi, Origin, SelectionAction, UiRegistry, read_given};
use toolcrab_ui::host::Host;

use super::act::{Clicks, Keeps, OpenBoard, PasteInto};
use super::{Events, Msg, PillSource};

/// Where the test gestures end.
pub const AT: (f64, f64) = (300.0, 400.0);
/// The app in front.
pub const APP: Pid = Pid(42);

/// Where the test clicks' pill was selected: each value apart from a default.
pub fn origin() -> Origin {
    Origin {
        pid: Some(APP),
        app: Some(AppId::bundle("com.apple.TextEdit")),
        editability: Editability::Editable,
        rect: Some(ScreenRect {
            x: 120.0,
            y: 380.0,
            width: 240.0,
            height: 40.0,
        }),
        pointer: AT,
    }
}

pub fn end() -> SelectionEnd {
    SelectionEnd {
        at: Some(AT),
        from: Some((200.0, 400.0)),
        window: PressWindow::Content,
        kind: GestureKind::Unknown,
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

/// A pasteboard that holds one text, or nothing at all as the empty text, and lets the app's
/// Copy put another there.
#[derive(Clone, Default)]
pub struct Board(Arc<Mutex<(i64, String)>>);

impl Pasteboard for Board {
    fn change_count(&self) -> i64 {
        self.0.lock().unwrap().0
    }

    fn read(&self) -> Result<PasteboardRead> {
        let text = self.0.lock().unwrap().1.clone();
        if text.is_empty() {
            return Ok(PasteboardRead::Empty);
        }
        Ok(PasteboardRead::Content {
            content: PasteboardContent::Text(text),
            source_app: None,
            rich: RichText::default(),
        })
    }

    fn is_empty(&self) -> bool {
        self.0.lock().unwrap().1.is_empty()
    }

    fn write(&self, content: &PasteboardContent, _: &RichText, _: bool) -> Result<()> {
        let PasteboardContent::Text(text) = content else {
            anyhow::bail!("text only");
        };
        let mut state = self.0.lock().unwrap();
        *state = (state.0 + 1, text.clone());
        Ok(())
    }

    fn clear(&self) -> Result<()> {
        let mut state = self.0.lock().unwrap();
        *state = (state.0 + 1, String::new());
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

/// One write to a `Board`: the text, whether it came with formatting, whether it was concealed.
pub type Write = (String, bool, bool);

/// A `Board` that also keeps every write.
#[derive(Clone, Default)]
pub struct Writes {
    pub board: Board,
    pub writes: Arc<Mutex<Vec<Write>>>,
}

impl Writes {
    /// A board holding `text`.
    pub fn holding(text: &str) -> Self {
        let writes = Self::default();
        *writes.board.0.lock().unwrap() = (0, text.into());
        writes
    }

    pub fn open(&self) -> OpenBoard {
        let this = self.clone();
        Arc::new(move || Ok(Box::new(this.clone()) as Box<dyn Pasteboard>))
    }

    pub fn written(&self) -> Vec<Write> {
        self.writes.lock().unwrap().clone()
    }
}

impl Pasteboard for Writes {
    fn change_count(&self) -> i64 {
        self.board.change_count()
    }

    fn read(&self) -> Result<PasteboardRead> {
        self.board.read()
    }

    fn is_empty(&self) -> bool {
        self.board.is_empty()
    }

    fn write(&self, content: &PasteboardContent, rich: &RichText, concealed: bool) -> Result<()> {
        if let PasteboardContent::Text(text) = content {
            let formatted = *rich != RichText::default();
            self.writes
                .lock()
                .unwrap()
                .push((text.clone(), formatted, concealed));
        }
        self.board.write(content, rich, concealed)
    }

    fn clear(&self) -> Result<()> {
        self.board.clear()
    }

    fn snapshot(&self, cap: usize) -> Result<Option<PasteboardSnapshot>> {
        self.board.snapshot(cap)
    }
}

/// The texts a fake clipboard history holds.
pub type History = Arc<Mutex<Vec<String>>>;

/// The clipboard's `KeptCheck` while it is stopped (nothing at all, Toolcrab's own write), or
/// a text `history` holds, as if the history held it.
pub fn keeps(history: &History) -> Keeps {
    let stopped = toolcrab_clipboard::ClipboardFeature::default().kept_check();
    let history = history.clone();
    Arc::new(move |prepared| {
        stopped.kept(prepared)
            || matches!(
                &prepared.read,
                PasteboardRead::Content { content: PasteboardContent::Text(text), .. }
                    if history.lock().unwrap().contains(text)
            )
    })
}

/// A selection's text with two blocks.
pub fn text_source(text: &str) -> PillSource {
    let half = text.len() / 2;
    let block = |end| TextBlock {
        end,
        kind: toolcrab_platform::BlockKind::Text,
        marker: 0,
    };
    PillSource::Text {
        text: text.into(),
        blocks: vec![block(half), block(text.len())],
    }
}

/// The clicks of a pill shown for gesture 0 in `APP` on `source`, writing to `board`, and what
/// they send; the listener fetches and holds the inbox's source.
pub fn clicks(source: PillSource, board: OpenBoard) -> (Clicks, UnboundedReceiver<Msg>, Listener) {
    clicks_in(&FakeSelection::default(), source, board)
}

/// `clicks` on a `CanCopy` source in `APP`, whose Copy puts `copies` on `board` (nothing when
/// `None`), with the app's selection.
pub fn copy_clicks(
    board: &Writes,
    copies: Option<&'static str>,
) -> (Clicks, UnboundedReceiver<Msg>, Listener, FakeSelection) {
    let selection = FakeSelection::default();
    let app_board = board.board.clone();
    let offer = CopyOffer {
        pid: APP,
        ..offer(None)
    };
    selection.offer_copy(offer.clone(), move || {
        if let Some(text) = copies {
            app_board
                .write(
                    &PasteboardContent::Text(text.into()),
                    &RichText::default(),
                    false,
                )
                .unwrap();
        }
    });
    let (clicks, receiver, listener) =
        clicks_in(&selection, PillSource::CanCopy(offer), board.open());
    (clicks, receiver, listener, selection)
}

fn clicks_in(
    selection: &FakeSelection,
    source: PillSource,
    board: OpenBoard,
) -> (Clicks, UnboundedReceiver<Msg>, Listener) {
    selection.bring_to_front(Some(APP));
    let selection = selection.clone();
    let hub = SelectionHub::new(move || Ok(Box::new(selection.clone())));
    let mut listener = hub.listen(|| {}).unwrap();
    listener.set_fetching(true);
    let (sender, receiver) = mpsc::unbounded();
    let clicks = Clicks {
        gestures: 0,
        origin: origin(),
        source,
        inbox: listener.inbox(),
        events: Events(sender),
        board,
        engine: PressEngine::default(),
        paste: pastes().0,
        acted: Cell::new(false),
    };
    (clicks, receiver, listener)
}

/// The apps a fake paste was asked to paste into, in order.
pub type Pasted = Arc<Mutex<Vec<Option<Pid>>>>;

/// A paste that only keeps the app it was asked to paste into.
pub fn pastes() -> (PasteInto, Pasted) {
    let pasted = Pasted::default();
    let kept = pasted.clone();
    let paste: PasteInto = Arc::new(move |pid, _, _| kept.lock().unwrap().push(pid));
    (paste, pasted)
}

/// What a fake selection action was run on: the text, the blocks and where it was selected.
pub type Runs = Rc<RefCell<Vec<(String, Vec<TextBlock>, Option<Origin>)>>>;

/// A selection action `id` that is ready while `ready` holds and keeps what it runs on.
pub fn action(id: &'static str, ready: &Rc<Cell<bool>>, runs: &Runs) -> SelectionAction {
    let (ready, runs) = (ready.clone(), runs.clone());
    SelectionAction {
        id,
        title_key: read_given::TITLE_KEY,
        hint_key: read_given::HINT_KEY,
        icon: read_given::ICON,
        rank: read_given::RANK,
        ready: Rc::new(move |_| ready.get()),
        run: Rc::new(move |given, _| {
            runs.borrow_mut()
                .push((given.text, given.blocks, given.origin))
        }),
    }
}

/// A feature that offers the actions it holds on a selection.
struct Offers(Vec<SelectionAction>);

impl FeatureUi for Offers {
    fn id(&self) -> &'static str {
        "offers"
    }

    fn selection_actions(&self) -> Vec<SelectionAction> {
        self.0.clone()
    }
}

/// Registers one feature that offers `actions` on a selection.
pub fn register(actions: Vec<SelectionAction>, cx: &mut App) {
    cx.set_global(UiRegistry(vec![Rc::new(Offers(actions))]));
}

/// Whether `receiver` got a `Msg::Clicked`, and nothing else.
pub fn clicked(receiver: &mut UnboundedReceiver<Msg>) -> bool {
    let mut got = Vec::new();
    while let Ok(msg) = receiver.try_recv() {
        got.push(matches!(msg, Msg::Clicked));
    }
    got == [true]
}

/// What the test host stored, in order: the setting's name and its value.
#[derive(Default)]
pub struct Stored(pub Vec<(String, Value)>);

impl Global for Stored {}

/// Installs a host whose `store` keeps each value in `Stored` and puts a word into the app's
/// settings (`section.key`), then redraws the windows, as the Settings window's store does.
pub fn install_host(cx: &mut App) {
    cx.set_global(Stored::default());
    cx.set_global(Host {
        settings: crate::settings::get,
        log_problems: crate::settings::log_problems,
        update: |cx, change| crate::settings::update(cx, |settings| change(settings)),
        store: |name, value, cx| {
            let (section, key) = name.split_once('.').unwrap();
            let word = value.as_str().unwrap().to_owned();
            crate::settings::update(cx, |settings| settings.set_key(section, key, word));
            cx.global_mut::<Stored>().0.push((name.into(), value));
            cx.refresh_windows();
        },
        dispatch: |_, _| true,
        leaves_panels: |_| false,
        is_running: |_, _| true,
        show_tool: |_, _| {},
        show_settings: |_, _| {},
        main_window_active: |_| false,
        close_panels: |_| {},
        config_path: |_| None,
        loaded_at_start: |_| true,
        config_unread: |_| false,
        expected_width: |_, _| 0.0,
        rebind_hotkeys: |_| {},
    });
}

/// The values the test host stored.
pub fn stored(cx: &App) -> Vec<(String, Value)> {
    cx.global::<Stored>().0.clone()
}
