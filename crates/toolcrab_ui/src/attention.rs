//! The attention model: things the user should act on, from several producers. Unlike the
//! island's notices, they stay until their cause is gone and always lead somewhere ([`Target`]).
//! One button lists them all; its look and the look of each row come from the item's [`Tone`].

use std::rc::Rc;

use gpui::prelude::*;
use gpui::{App, Div, SharedString, Stateful, Window, WindowTextSystem, px};
use gpui_component::button::Button;
use gpui_component::{ActiveTheme, Sizable, h_flex};

pub use toolcrab_core::notice::{Target, Tone};

use crate::clicks::OnFirstClick;
use crate::failure_line::{failure_height, failure_line};
use crate::{Lucide, key, line_width_in, t, tokens};

/// The key of the label of an item without an action of its own: it opens its [`Item::target`].
pub const OPEN: &str = key!("attention.action.open");

/// The main button of an item's row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Action {
    /// The key of its label.
    pub label: &'static str,
    /// The command it runs as the user's click; `None`: it opens the [`Item::target`].
    pub command: Option<&'static str>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    /// The feature (or app part) that produced it.
    pub source: &'static str,
    /// Stable for `attention.list`: what the item says, such as `homebrew.updates`; its text
    /// is the key `attention.<id>`, or names more than `attention.list` may tell.
    pub id: &'static str,
    /// How many of the thing there are (updates, copies), for an item that counts.
    pub count: Option<u64>,
    /// A file, an app or an action the text names (`%{file}`).
    pub file: Option<String>,
    /// The key of the agent the text names (`%{agent}`); its name is resolved per language.
    pub agent: Option<String>,
    pub tone: Tone,
    /// In the current language; the items are made again for each draw.
    pub text: String,
    pub target: Target,
    /// The island activity that shows the same cause with an attention of its own; while it
    /// is on the island's board, the island's attention mark leaves this item out
    /// ([`Item::shown_by`]).
    pub activity: Option<&'static str>,
    /// Its row's button; `None`: "Open", which runs `target`.
    pub action: Option<Action>,
    /// Its row offers Dismiss; a dismissed item comes back when its `count` or `version` changes.
    pub dismissible: bool,
    /// What besides `count` brings a dismissed item back when it changes (the offered version).
    pub version: Option<String>,
}

/// What tells an item apart from the others across draws: its source and id.
pub type Key = (&'static str, &'static str);

/// What an item says: its key with its count and version. Seen, new and dismissed all go by it,
/// so an item whose count or version changed is new again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct State {
    pub key: Key,
    pub count: Option<u64>,
    pub version: Option<String>,
}

impl Item {
    pub fn key(&self) -> Key {
        (self.source, self.id)
    }

    pub fn state(&self) -> State {
        State {
            key: self.key(),
            count: self.count,
            version: self.version.clone(),
        }
    }

    /// Its row's button: its own action, else "Open".
    pub fn action(&self) -> Action {
        self.action.unwrap_or(Action {
            label: OPEN,
            command: None,
        })
    }

    /// Whether one of `activities` (the ids of those on the board) shows its cause.
    pub fn shown_by(&self, activities: &[&str]) -> bool {
        self.activity.is_some_and(|id| activities.contains(&id))
    }
}

/// The items of every source, in the order the sources first gave some.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Attention {
    items: Vec<Item>,
}

impl Attention {
    /// Replaces every item of `source` with `items` (none: the source has nothing now). A
    /// source keeps its place; a new one goes last. Items of another source in `items` are
    /// ignored.
    pub fn set(&mut self, source: &'static str, items: Vec<Item>) {
        let items: Vec<Item> = items.into_iter().filter(|i| i.source == source).collect();
        match self.items.iter().position(|item| item.source == source) {
            Some(at) => {
                self.items.retain(|item| item.source != source);
                let at = at.min(self.items.len());
                self.items.splice(at..at, items);
            }
            None => self.items.extend(items),
        }
    }

    pub fn items(&self) -> &[Item] {
        &self.items
    }

    /// Keeps only the items `keep` says yes to, in their order.
    pub fn retain(&mut self, keep: impl FnMut(&Item) -> bool) {
        self.items.retain(keep);
    }

    pub fn count(&self) -> usize {
        self.items.len()
    }

    /// The highest tone, `None` without items.
    pub fn highest(&self) -> Option<Tone> {
        self.items.iter().map(|item| item.tone).max()
    }
}

/// The icon of `tone`, each its own shape: a circled "i", a triangle, a circled cross.
pub fn icon(tone: Tone) -> Lucide {
    match tone {
        Tone::Info => Lucide::Info,
        Tone::Warning => Lucide::TriangleAlert,
        Tone::Error => Lucide::CircleX,
    }
}

/// The theme colour of `tone`: `info`, `warning`, `danger`.
pub fn colour(tone: Tone, cx: &App) -> gpui::Hsla {
    let theme = cx.theme();
    match tone {
        Tone::Info => theme.info,
        Tone::Warning => theme.warning,
        Tone::Error => theme.danger,
    }
}

/// The [`Tone::Error`] items of `items` not in `seen`, in their order.
pub fn unseen_errors(items: &[Item], seen: &[State]) -> Vec<Item> {
    items
        .iter()
        .filter(|item| item.tone == Tone::Error && !seen.contains(&item.state()))
        .cloned()
        .collect()
}

/// What a click in a row asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    /// The item's action ([`Item::action()`]).
    Act,
    Dismiss,
}

/// Takes the clicks of a row.
pub type OnChoice = Rc<dyn Fn(Choice, &mut Window, &mut App)>;

/// Between the text and the buttons, and between the buttons.
const ROW_GAP: f32 = 4.0;

/// The width of the action button of a row with this `label`: the label on one line and the
/// paddings and borders of a gpui-component `xsmall` button.
fn action_width(label: &str, cx: &App) -> f32 {
    let rem = f32::from(cx.theme().font_size);
    let font = gpui::font(cx.theme().font_family.clone());
    let text_system = WindowTextSystem::new(cx.text_system().clone());
    let label = line_width_in(label, font, px(0.75 * rem), &text_system);
    (label + 0.5 * rem + 2.0).ceil()
}

/// The height of [`row`] with `item` when it is `width` points wide.
pub fn row_height(item: &Item, width: f32, cx: &App) -> f32 {
    let dismiss = if item.dismissible {
        ROW_GAP + tokens::ICON_BUTTON
    } else {
        0.0
    };
    let beside = width - ROW_GAP - action_width(&t!(item.action().label), cx) - dismiss;
    if beside >= tokens::ROW_TEXT_MIN_WIDTH {
        failure_height(&item.text, beside, cx).max(tokens::ICON_BUTTON)
    } else {
        failure_height(&item.text, width, cx) + ROW_GAP + tokens::ICON_BUTTON
    }
}

/// One item as a row, at least [`tokens::ICON_BUTTON`] tall: its text whole beside its tone's icon
/// ([`failure_line`]), then its action as a button and, when it is dismissible, Dismiss at the
/// edge. The buttons stand beside the text, or under it when they leave it too little width.
/// `prefix` keeps the element ids apart between views, and `index` is its place in the list.
/// [`row_height`] is its height.
///
/// Decision record: `docs/adr/0140-failures-say-why-in-the-apps-language.md`.
pub fn row(
    prefix: &'static str,
    index: usize,
    item: &Item,
    on: OnChoice,
    cx: &App,
) -> Stateful<Div> {
    let id =
        |part: &str| SharedString::from(format!("{prefix}-{part}-{}-{}", item.source, item.id));
    let act = on.clone();
    let label = t!(item.action().label);
    let buttons = h_flex()
        .flex_none()
        .h(px(tokens::ICON_BUTTON))
        .gap(px(ROW_GAP))
        .child(
            Button::new(id("act"))
                .w(px(action_width(&label, cx)))
                .label(label)
                .outline()
                .xsmall()
                .flex_none()
                .tab_stop(true)
                .debug_selector(move || format!("{prefix}-act-{index}"))
                .on_first_click(move |_, window, cx| act(Choice::Act, window, cx)),
        )
        .when(item.dismissible, |buttons| {
            buttons.child(
                crate::icon_button(id("dismiss"), Lucide::X, t!("attention.action.dismiss"))
                    .debug_selector(move || format!("{prefix}-dismiss-{index}"))
                    .flex_none()
                    .tab_stop(true)
                    .on_first_click(move |_, window, cx| on(Choice::Dismiss, window, cx)),
            )
        });
    h_flex()
        .id(id("row"))
        .debug_selector(move || format!("{prefix}-row-{index}"))
        .w_full()
        .flex_none()
        .min_h(px(tokens::ICON_BUTTON))
        .gap(px(ROW_GAP))
        .flex_wrap()
        .justify_end()
        .child(
            failure_line("attention-item", item.tone, item.text.clone(), cx)
                .flex_1()
                .min_w(px(tokens::ROW_TEXT_MIN_WIDTH)),
        )
        .child(buttons)
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use gpui::{
        Context, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, TestAppContext,
        VisualTestContext, div,
    };

    use super::*;
    use crate::failure_line::FAILURE_LINE_HEIGHT;

    /// One item in a list this wide.
    struct OneRow(Item, f32);

    impl Render for OneRow {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let row = row("rows", 0, &self.0, Rc::new(|_, _, _| {}), cx);
            div().flex().flex_col().w(px(self.1)).child(row)
        }
    }

    /// An item that says `text`, whose button has this label.
    fn telling(text: &str, label: &'static str, dismissible: bool) -> Item {
        Item {
            text: text.into(),
            action: Some(Action {
                label,
                command: None,
            }),
            dismissible,
            ..item("a", "1", Tone::Error)
        }
    }

    #[gpui::test]
    fn a_row_is_as_tall_as_measured_at_every_width(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let text = "The recording could not be read. Try again later.";
        for (label, dismissible) in [
            (OPEN, false),
            (OPEN, true),
            ("attention.action.copy_and_save", true),
        ] {
            let item = telling(text, label, dismissible);
            let (view, cx) = cx.add_window_view(|_, _| OneRow(item.clone(), 120.0));
            let mut under = 0;
            for width in 120..440 {
                view.update(cx, |view, cx| {
                    view.1 = width as f32;
                    cx.notify();
                });
                cx.run_until_parked();
                let row = cx.debug_bounds("rows-row-0").unwrap();
                let line = cx.debug_bounds("attention-item").unwrap();
                let act = cx.debug_bounds("rows-act-0").unwrap();
                let measured = cx.update(|_, cx| row_height(&item, width as f32, cx));
                let at = format!("{label} {dismissible} at {width}");
                assert_eq!(f32::from(row.size.height), measured, "{at}");
                under += usize::from(act.top() >= line.bottom());
            }
            assert!(0 < under && under < 320, "{label}: both ways, {under}");
        }
    }

    #[gpui::test]
    fn an_items_text_is_drawn_whole_and_its_row_grows_with_it(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let long = t!(
            "attention.clipboard.history_reset",
            file = "/Users/me/Library/Application Support/toolcrab/history.broken"
        );
        for (text, action, width, under) in [
            ("Disk full", OPEN, 280.0, false),
            (long.as_str(), OPEN, 280.0, false),
            (long.as_str(), OPEN, 160.0, true),
            (long.as_str(), "attention.action.copy_and_save", 200.0, true),
            (long.as_str(), OPEN, 4_000.0, false),
        ] {
            let row = OneRow(telling(text, action, true), width);
            let (_, cx) = cx.add_window_view(|_, _| row);
            cx.run_until_parked();
            let row = cx.debug_bounds("rows-row-0").unwrap();
            let line = cx.debug_bounds("attention-item").unwrap();
            let act = cx.debug_bounds("rows-act-0").unwrap();
            let dismiss = cx.debug_bounds(DISMISS).unwrap();
            let measured = cx.update(|_, cx| failure_height(text, line.size.width.into(), cx));
            let at = format!("{text:?} at {width}");
            assert_eq!(f32::from(line.size.height), measured, "{at}");
            let least = px(tokens::ROW_TEXT_MIN_WIDTH);
            assert!(line.size.width >= least, "{at}: {line:?}");
            assert!(row.bottom() >= line.bottom() && row.bottom() >= act.bottom());
            assert_eq!(act.top() >= line.bottom(), under, "{at}: {act:?}");
            assert_eq!(dismiss.right(), px(width), "{at}: Dismiss at the edge");
            let one_line = measured == FAILURE_LINE_HEIGHT;
            assert_eq!(one_line, text == "Disk full" || width == 4_000.0, "{at}");
            if one_line {
                assert_eq!(row.size.height, px(tokens::ICON_BUTTON), "{at}");
            }
        }
    }

    /// The items as rows, and the choices made; each choice takes its item away.
    struct Rows(Rc<RefCell<Vec<Item>>>, Rc<RefCell<Vec<Choice>>>);

    impl Render for Rows {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let items = self.0.borrow().clone();
            let rows = items.iter().enumerate().map(|(index, item)| {
                let (left, taken, key) = (self.0.clone(), self.1.clone(), item.key());
                let on: OnChoice = Rc::new(move |choice, window, _| {
                    taken.borrow_mut().push(choice);
                    left.borrow_mut().retain(|item| item.key() != key);
                    window.refresh();
                });
                row("rows", index, item, on, cx)
            });
            div().size_full().children(rows.collect::<Vec<_>>())
        }
    }

    /// Three dismissible items as rows, and the middle of the first one's Dismiss.
    fn rows(
        cx: &mut TestAppContext,
    ) -> (
        Rc<RefCell<Vec<Item>>>,
        gpui::Point<gpui::Pixels>,
        &mut VisualTestContext,
    ) {
        cx.update(gpui_component::init);
        let items = ["1", "2", "3"].map(|id| Item {
            dismissible: true,
            ..item("a", id, Tone::Error)
        });
        let left = Rc::new(RefCell::new(items.to_vec()));
        let drawn = left.clone();
        let (_, cx) = cx.add_window_view(|_, _| Rows(drawn, Rc::default()));
        cx.run_until_parked();
        let position = cx.debug_bounds(DISMISS).unwrap().center();
        (left, position, cx)
    }

    const DISMISS: &str = "rows-dismiss-0";

    fn press(position: gpui::Point<gpui::Pixels>, click_count: usize, cx: &mut VisualTestContext) {
        cx.simulate_event(MouseDownEvent {
            button: MouseButton::Left,
            position,
            click_count,
            ..Default::default()
        });
    }

    fn release(
        position: gpui::Point<gpui::Pixels>,
        click_count: usize,
        cx: &mut VisualTestContext,
    ) {
        cx.simulate_event(MouseUpEvent {
            button: MouseButton::Left,
            position,
            click_count,
            ..Default::default()
        });
        cx.run_until_parked();
    }

    #[gpui::test]
    fn a_double_click_on_dismiss_dismisses_one_item(cx: &mut TestAppContext) {
        let (left, position, cx) = rows(cx);
        for click_count in [1, 2, 3] {
            press(position, click_count, cx);
            release(position, click_count, cx);
            assert_eq!(left.borrow().len(), 2, "{click_count}");
            assert!(cx.debug_bounds(DISMISS).unwrap().contains(&position));
        }
        cx.simulate_click(position, Modifiers::default());
        assert_eq!(left.borrow().len(), 1);
    }

    #[gpui::test]
    fn a_double_click_on_an_items_action_runs_one(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let items = ["1", "2", "3"].map(|id| item("a", id, Tone::Error));
        let (left, taken) = (Rc::new(RefCell::new(items.to_vec())), Rc::default());
        let drawn = Rows(left.clone(), Rc::clone(&taken));
        let (_, cx) = cx.add_window_view(|_, _| drawn);
        cx.run_until_parked();
        let act = "rows-act-0";
        let position = cx.debug_bounds(act).unwrap().center();
        for click_count in [1, 2, 3] {
            press(position, click_count, cx);
            release(position, click_count, cx);
            assert_eq!(*taken.borrow(), [Choice::Act], "{click_count}");
            assert!(cx.debug_bounds(act).unwrap().contains(&position));
        }
        cx.simulate_click(position, Modifiers::default());
        assert_eq!(left.borrow().len(), 1);
    }

    #[gpui::test]
    fn a_press_on_one_item_and_a_release_over_another_dismisses_none(cx: &mut TestAppContext) {
        let (left, position, cx) = rows(cx);
        press(position, 1, cx);
        left.borrow_mut().remove(0);
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        assert!(cx.debug_bounds(DISMISS).unwrap().contains(&position));
        release(position, 1, cx);
        assert_eq!(left.borrow().len(), 2);
        cx.simulate_click(position, Modifiers::default());
        assert_eq!(left.borrow().len(), 1);
    }

    fn item(source: &'static str, id: &'static str, tone: Tone) -> Item {
        Item {
            source,
            id,
            count: None,
            file: None,
            agent: None,
            tone,
            text: id.into(),
            target: Target::Tool(source),
            activity: None,
            action: None,
            dismissible: false,
            version: None,
        }
    }

    #[test]
    fn an_item_without_an_action_of_its_own_opens_its_target() {
        let plain = item("a", "1", Tone::Info);
        assert_eq!(
            plain.action(),
            Action {
                label: OPEN,
                command: None
            }
        );
        let resume = Action {
            label: "attention.action.resume",
            command: Some("dictation.resume"),
        };
        let own = Item {
            action: Some(resume),
            ..plain
        };
        assert_eq!(own.action(), resume);
        for language in crate::i18n::LANGUAGES {
            for key in [
                OPEN,
                "attention.action.resume",
                "attention.action.open_homebrew",
                "settings.permissions.open_settings",
                "attention.action.dismiss",
            ] {
                let text = crate::i18n::text_in(language.code, key, &[]);
                assert!(!text.is_empty() && text != key, "{} {key}", language.code);
            }
        }
    }

    #[test]
    fn an_item_is_shown_by_its_activity_only_while_that_one_is_on_the_board() {
        let plain = item("dictation", "dictation.paused", Tone::Warning);
        assert!(!plain.shown_by(&[]));
        assert!(!plain.shown_by(&["dictation.recording"]), "names none");
        let paused = Item {
            activity: Some("dictation.recording"),
            ..plain
        };
        assert!(!paused.shown_by(&[]), "the activity is absent");
        assert!(!paused.shown_by(&["timer.running"]));
        assert!(paused.shown_by(&["timer.running", "dictation.recording"]));
    }

    #[test]
    fn retain_keeps_the_order_of_the_items_left() {
        let mut attention = model(&[
            item("a", "1", Tone::Info),
            item("b", "2", Tone::Error),
            item("c", "3", Tone::Warning),
        ]);
        attention.retain(|item| item.id != "2");
        let ids: Vec<_> = attention.items().iter().map(|i| i.id).collect();
        assert_eq!(ids, ["1", "3"]);
        assert_eq!(attention.highest(), Some(Tone::Warning));
        attention.retain(|_| false);
        assert_eq!(attention, Attention::default());
    }

    fn model(items: &[Item]) -> Attention {
        let mut attention = Attention::default();
        for source in ["a", "b", "c"] {
            let of: Vec<Item> = items
                .iter()
                .filter(|i| i.source == source)
                .cloned()
                .collect();
            attention.set(source, of);
        }
        attention
    }

    #[test]
    fn the_tones_order_information_below_warnings_below_errors() {
        assert!(Tone::Info < Tone::Warning && Tone::Warning < Tone::Error);
    }

    #[test]
    fn the_button_takes_the_highest_tone_and_counts_every_item_of_every_source() {
        let none = model(&[]);
        assert_eq!((none.highest(), none.count()), (None, 0));
        let info = model(&[item("a", "1", Tone::Info), item("b", "2", Tone::Info)]);
        assert_eq!((info.highest(), info.count()), (Some(Tone::Info), 2));
        let warning = model(&[item("a", "1", Tone::Info), item("c", "2", Tone::Warning)]);
        assert_eq!(
            (warning.highest(), warning.count()),
            (Some(Tone::Warning), 2)
        );
        let error = model(&[
            item("a", "1", Tone::Error),
            item("a", "2", Tone::Warning),
            item("b", "3", Tone::Info),
        ]);
        assert_eq!((error.highest(), error.count()), (Some(Tone::Error), 3));
    }

    #[test]
    fn each_tone_has_its_own_icon() {
        let names: Vec<String> = [Tone::Info, Tone::Warning, Tone::Error]
            .into_iter()
            .map(|tone| format!("{:?}", icon(tone)))
            .collect();
        assert_eq!(names, ["Info", "TriangleAlert", "CircleX"]);
    }

    #[test]
    fn only_errors_not_seen_yet_open_as_rows_in_order() {
        assert!(unseen_errors(&[], &[]).is_empty());
        let items = [
            item("a", "info", Tone::Info),
            item("a", "warning", Tone::Warning),
            item("b", "first", Tone::Error),
            item("c", "second", Tone::Error),
        ];
        let ids = |rows: Vec<Item>| rows.into_iter().map(|i| i.id).collect::<Vec<_>>();
        let (first, second) = (items[2].state(), items[3].state());
        assert_eq!(ids(unseen_errors(&items[..2], &[])), Vec::<&str>::new());
        assert_eq!(ids(unseen_errors(&items, &[])), ["first", "second"]);
        assert_eq!(
            ids(unseen_errors(&items, std::slice::from_ref(&first))),
            ["second"]
        );
        let elsewhere = item("c", "first", Tone::Error).state();
        assert_eq!(
            ids(unseen_errors(&items, &[elsewhere])),
            ["first", "second"],
            "a key is its source and id together"
        );
        assert!(unseen_errors(&items, &[first.clone(), second]).is_empty());
        let again = [
            Item {
                count: Some(2),
                ..items[2].clone()
            },
            Item {
                version: Some("2".into()),
                ..items[3].clone()
            },
        ];
        assert_eq!(
            ids(unseen_errors(&again, &[first, items[3].state()])),
            ["first", "second"],
            "another count or version: not seen yet"
        );
    }

    #[test]
    fn an_items_state_is_its_key_count_and_version() {
        let plain = item("a", "1", Tone::Info);
        assert_eq!(plain.state(), plain.clone().state());
        assert_eq!(plain.state().key, ("a", "1"));
        let counted = Item {
            count: Some(1),
            ..plain.clone()
        };
        assert_ne!(plain.state(), counted.state());
        let versioned = Item {
            version: Some("1.2.0".into()),
            ..plain.clone()
        };
        assert_ne!(plain.state(), versioned.state());
        let retold = Item {
            text: "other words".into(),
            tone: Tone::Error,
            ..plain.clone()
        };
        assert_eq!(
            plain.state(),
            retold.state(),
            "the text and tone do not count"
        );
    }
}
