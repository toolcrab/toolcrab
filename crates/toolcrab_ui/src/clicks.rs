//! Which clicks of a row, such as a double click, a control takes: every click handler is attached
//! with [`OnFirstClick::on_first_click`] or [`OnEachClick::on_each_click`]. After the first click
//! something else may be under the pointer: the next entry of a list, or another button. A button
//! that removes an entry also has that entry in its element id, not its place in the list, so that
//! a press on one entry and a release over another is no click.
//!
//! Decision record: `docs/adr/0040-launcher-double-click.md`.
//!
//! Decision record: `docs/adr/0141-every-click-handler-says-first-or-each.md`.

#![expect(
    clippy::disallowed_methods,
    reason = "the one place that attaches click handlers; everything else goes through it"
)]

use std::ops::Range;

use gpui::prelude::*;
use gpui::{
    Anchor, App, ClickEvent, Context, Div, ElementId, Global, InteractiveText, Interactivity,
    MouseButton, MouseDownEvent, Stateful, StyleRefinement, Window, WindowId, div,
};
use gpui_component::Selectable;
use gpui_component::button::{Button, DropdownButton};
use gpui_component::checkbox::Checkbox;
use gpui_component::menu::{DropdownMenu, PopupMenu, PopupMenuItem};
use gpui_component::popover::Popover;
use gpui_component::sidebar::SidebarMenuItem;
use gpui_component::switch::Switch;

/// Whether the click or press number `click_count` is one of its own and not a later one of a row.
/// 0 is one too: macOS counts the release of a long press so.
pub fn is_first(click_count: usize) -> bool {
    takes(click_count, false)
}

/// Whether a button takes the click number `click_count` of a row; `began_here` when it takes each
/// click of a row that began on it.
fn takes(click_count: usize, began_here: bool) -> bool {
    click_count <= 1 || began_here
}

/// The control that takes the clicks of the last row, by [`OnEachClick`]; `None` when that row
/// began on another control.
#[derive(Default)]
struct Began(Option<(WindowId, Option<ElementId>)>);

impl Global for Began {}

/// A control that acts once for a row of clicks. This is the default, also for a control that
/// starts and stops, or opens and closes: a double click on it counts once.
pub trait OnFirstClick: Sized {
    /// What the handler gets.
    type Event: ?Sized;
    /// The control with its handler.
    type Attached;

    /// Calls `run` for the first click of a row, and for Space and Enter; the later clicks do
    /// nothing.
    fn on_first_click(
        self,
        run: impl Fn(&Self::Event, &mut Window, &mut App) + 'static,
    ) -> Self::Attached;
}

/// A control where each fast click is meant, such as a step back or "+1".
pub trait OnEachClick: Sized {
    /// Calls `run` for every click of a row that began on this control, and for Space and Enter,
    /// but for none of a row that began on another one. The element's id tells the controls of a
    /// window apart.
    fn on_each_click(self, run: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self;
}

/// An element that follows each press, for what is no button: a track that seeks, or a press kept
/// from what lies beneath.
pub trait OnEachPress: InteractiveElement {
    /// Calls `run` when `button`, or with `None` any button, goes down on the element.
    fn on_each_press(
        self,
        button: Option<MouseButton>,
        run: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        match button {
            Some(button) => self.on_mouse_down(button, run),
            None => self.on_any_mouse_down(run),
        }
    }
}

impl<E: InteractiveElement> OnEachPress for E {}

impl<E> OnFirstClick for Stateful<E>
where
    Self: StatefulInteractiveElement,
{
    type Event = ClickEvent;
    type Attached = Self;

    fn on_first_click(self, run: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.on_click(first_click(run))
    }
}

impl<E> OnEachClick for Stateful<E>
where
    Self: StatefulInteractiveElement,
{
    fn on_each_click(mut self, run: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        let id = self.interactivity().element_id.clone();
        self.on_click(each_click(id, run))
    }
}

impl OnEachClick for Button {
    fn on_each_click(mut self, run: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        let id = self.interactivity().element_id.clone();
        self.on_click(each_click(id, run))
    }
}

macro_rules! told_the_click {
    ($($control:ty),+) => {$(
        impl OnFirstClick for $control {
            type Event = ClickEvent;
            type Attached = Self;

            fn on_first_click(
                self,
                run: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
            ) -> Self {
                self.on_click(first_click(run))
            }
        }
    )+};
}

told_the_click!(Button, PopupMenuItem, SidebarMenuItem);

macro_rules! told_the_value {
    ($($control:ty),+) => {$(
        impl OnFirstClick for $control {
            type Event = bool;
            type Attached = Div;

            fn on_first_click(
                self,
                run: impl Fn(&bool, &mut Window, &mut App) + 'static,
            ) -> Div {
                first_press(self.on_change(run))
            }
        }
    )+};
}

told_the_value!(Switch, Checkbox);

/// `run` for a button that acts once for a row of clicks: the later ones do nothing.
///
/// Decision record: `docs/adr/0130-dictation-refusal-reaches-its-reader.md`.
fn first_click(
    run: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    move |click, window, cx| {
        if is_first(click.click_count()) {
            cx.default_global::<Began>().0 = None;
            run(click, window, cx);
        }
    }
}

/// `control`, such as a switch, without the later presses of a row of clicks: for a control whose
/// handler is not told the click number. Keys reach it as before.
fn first_press(control: impl IntoElement) -> Div {
    div()
        .capture_any_mouse_down(|press, _, cx| {
            if is_first(press.click_count) {
                cx.default_global::<Began>().0 = None;
            } else {
                cx.stop_propagation();
            }
        })
        .child(control)
}

/// `text` with `run` for the first click of a row on one of its `ranges` (byte ranges of the text);
/// `run` gets the index of that range. The later clicks do nothing.
pub fn text_on_first_click(
    text: InteractiveText,
    ranges: Vec<Range<usize>>,
    run: impl Fn(usize, &mut Window, &mut App) + 'static,
) -> Div {
    first_press(text.on_click(ranges, run))
}

/// The trigger of a popover or a menu, without the later presses of a row of clicks on it.
///
/// Decision record: `docs/adr/0141-every-click-handler-says-first-or-each.md`.
#[derive(IntoElement)]
pub struct FirstPressTrigger<T: IntoElement + 'static>(T);

impl<T: IntoElement + 'static> RenderOnce for FirstPressTrigger<T> {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        first_press(self.0)
    }
}

impl<T: Selectable + IntoElement + 'static> Selectable for FirstPressTrigger<T> {
    fn selected(self, selected: bool) -> Self {
        Self(self.0.selected(selected))
    }

    fn is_selected(&self) -> bool {
        self.0.is_selected()
    }

    fn secondary_selected(self, selected: bool) -> Self {
        Self(self.0.secondary_selected(selected))
    }

    fn open(self, open: bool) -> Self {
        Self(self.0.open(open))
    }

    fn is_open(&self) -> bool {
        self.0.is_open()
    }
}

impl<T: Styled + IntoElement + 'static> Styled for FirstPressTrigger<T> {
    fn style(&mut self) -> &mut StyleRefinement {
        self.0.style()
    }
}

impl<T: InteractiveElement + IntoElement + 'static> InteractiveElement for FirstPressTrigger<T> {
    fn interactivity(&mut self) -> &mut Interactivity {
        self.0.interactivity()
    }
}

impl<T: DropdownMenu> DropdownMenu for FirstPressTrigger<T> {}

/// A popover that opens or closes once for a row of clicks on its trigger.
///
/// Decision record: `docs/adr/0141-every-click-handler-says-first-or-each.md`.
pub trait TriggerOnFirstClick {
    /// Opens and closes the popover with `trigger`; Space and Enter always count. The later clicks
    /// neither toggle the popover nor count as clicks outside it.
    fn trigger_on_first_click(self, trigger: impl Selectable + IntoElement + 'static) -> Self;
}

impl TriggerOnFirstClick for Popover {
    fn trigger_on_first_click(self, trigger: impl Selectable + IntoElement + 'static) -> Self {
        self.trigger(FirstPressTrigger(trigger))
    }
}

/// A button whose menu opens or closes once for a row of clicks on it.
///
/// Decision record: `docs/adr/0141-every-click-handler-says-first-or-each.md`.
pub trait MenuOnFirstClick: DropdownMenu {
    /// Opens and closes a menu with this control; Space and Enter always count. `build` adds the
    /// lines and `anchor` is the corner of the menu that stays at the control.
    fn menu_on_first_click(
        self,
        anchor: Anchor,
        build: impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static,
    ) -> impl IntoElement + 'static {
        FirstPressTrigger(self).dropdown_menu_with_anchor(anchor, build)
    }

    /// As [`Self::menu_on_first_click`]; `on_open_change` is told each open (`true`) and close
    /// (`false`) of the menu, and nothing for a later click of a row.
    ///
    /// Decision record: `docs/adr/0141-every-click-handler-says-first-or-each.md`.
    fn told_menu_on_first_click(
        self,
        anchor: Anchor,
        build: impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static,
        on_open_change: impl Fn(&bool, &mut Window, &mut App) + 'static,
    ) -> impl IntoElement + 'static {
        FirstPressTrigger(self)
            .dropdown_menu_with_anchor(anchor, build)
            .on_open_change(on_open_change)
    }
}

impl MenuOnFirstClick for Button {}

/// A split button whose menu opens or closes once for a row of clicks on its menu half.
///
/// Decision record: `docs/adr/0141-every-click-handler-says-first-or-each.md`.
pub trait SplitMenuOnFirstClick {
    /// Opens and closes a menu with the menu half; Space and Enter always count. The later clicks
    /// reach neither half. `build` adds the lines and `anchor` is the corner of the menu that stays
    /// at the menu half.
    fn split_menu_on_first_click(
        self,
        anchor: Anchor,
        build: impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static,
    ) -> impl IntoElement + 'static;
}

impl SplitMenuOnFirstClick for DropdownButton {
    fn split_menu_on_first_click(
        self,
        anchor: Anchor,
        build: impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static,
    ) -> impl IntoElement + 'static {
        first_press(self.dropdown_menu_with_anchor(anchor, build))
    }
}

/// `run` for the button `id`: it takes every click of a row that began on it.
///
/// Decision record: `docs/adr/0130-dictation-refusal-reaches-its-reader.md`.
fn each_click(
    id: Option<ElementId>,
    run: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    move |click, window, cx| {
        let here = Some((window.window_handle().window_id(), id.clone()));
        let began = &mut cx.default_global::<Began>().0;
        if takes(click.click_count(), *began == here) {
            *began = here;
            run(click, window, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use gpui::{
        Empty, Entity, InteractiveText, Modifiers, MouseClickEvent, MouseUpEvent, Render,
        StyledText, TestAppContext, VisualTestContext, point, px,
    };
    use gpui_component::setting::SettingField;

    use super::*;
    use crate::testing::{click_at, press_key};

    fn mouse(click_count: usize) -> ClickEvent {
        ClickEvent::Mouse(MouseClickEvent {
            up: MouseUpEvent {
                click_count,
                ..Default::default()
            },
            ..Default::default()
        })
    }

    #[test]
    fn only_a_click_of_its_own_is_first() {
        for (click_count, first) in [(0, true), (1, true), (2, false), (3, false)] {
            assert_eq!(is_first(click_count), first, "{click_count}");
            assert_eq!(takes(click_count, false), first, "{click_count}");
            assert!(takes(click_count, true), "{click_count}");
        }
    }

    type Taken = Rc<RefCell<Vec<&'static str>>>;

    fn note(
        taken: &Taken,
        name: &'static str,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + use<> {
        let taken = taken.clone();
        move |_, _, _| taken.borrow_mut().push(name)
    }

    #[gpui::test]
    fn the_later_clicks_of_a_row_remove_no_entry_and_a_new_one_does(cx: &mut TestAppContext) {
        let taken = Taken::default();
        let first = first_click(note(&taken, "first"));
        let next = first_click(note(&taken, "next"));
        let (_, cx) = cx.add_window_view(|_, _| Empty);
        cx.update(|window, cx| {
            first(&mouse(1), window, cx);
            next(&mouse(2), window, cx);
            next(&mouse(3), window, cx);
            assert_eq!(*taken.borrow(), ["first"]);
            next(&mouse(1), window, cx);
            assert_eq!(*taken.borrow(), ["first", "next"], "a click of its own");
            first(&mouse(2), window, cx);
            first(&mouse(0), window, cx);
            first(&ClickEvent::Keyboard(Default::default()), window, cx);
            assert_eq!(
                *taken.borrow(),
                ["first", "next", "first", "first"],
                "an entry that came back, by a long press and by a key"
            );
        });
    }

    #[gpui::test]
    fn each_click_counts_only_in_a_row_that_began_there(cx: &mut TestAppContext) {
        let taken = Taken::default();
        let cancel = first_click(note(&taken, "cancel"));
        let undo = each_click(Some("undo".into()), note(&taken, "undo"));
        let again = each_click(Some("undo".into()), note(&taken, "again"));
        let other = each_click(Some("other".into()), note(&taken, "other"));
        let (_, cx) = cx.add_window_view(|_, _| Empty);
        cx.update(|window, cx| {
            undo(&mouse(2), window, cx);
            assert!(taken.borrow().is_empty(), "it began on no button");
            undo(&mouse(1), window, cx);
            again(&mouse(2), window, cx);
            undo(&mouse(3), window, cx);
            assert_eq!(*taken.borrow(), ["undo", "again", "undo"], "drawn anew");
            other(&mouse(4), window, cx);
            cancel(&mouse(4), window, cx);
            assert_eq!(taken.borrow().len(), 3);
            cancel(&mouse(1), window, cx);
            undo(&mouse(2), window, cx);
            undo(&mouse(3), window, cx);
            assert_eq!(taken.borrow()[3..], ["cancel"]);
            undo(&mouse(1), window, cx);
            assert_eq!(taken.borrow()[3..], ["cancel", "undo"]);
        });
    }

    #[gpui::test]
    fn a_row_in_one_window_is_none_in_another(cx: &mut TestAppContext) {
        let taken = Taken::default();
        let undo = each_click(Some("undo".into()), note(&taken, "undo"));
        let one = cx.add_window(|_, _| Empty);
        let two = cx.add_window(|_, _| Empty);
        one.update(cx, |_, window, cx| undo(&mouse(1), window, cx))
            .unwrap();
        two.update(cx, |_, window, cx| undo(&mouse(2), window, cx))
            .unwrap();
        assert_eq!(taken.borrow().len(), 1);
        one.update(cx, |_, window, cx| undo(&mouse(2), window, cx))
            .unwrap();
        assert_eq!(taken.borrow().len(), 2);
    }

    /// Dictate, which becomes Stop, and a stepper beside it.
    struct Controls {
        dictating: bool,
        steps: Rc<RefCell<usize>>,
    }

    impl Render for Controls {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let label = if self.dictating { "Stop" } else { "Dictate" };
            let steps = self.steps.clone();
            div()
                .child(
                    Button::new("dictate")
                        .label(label)
                        .debug_selector(|| "dictate".into())
                        .on_first_click(cx.listener(|this, _, _, cx| {
                            this.dictating = !this.dictating;
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("step")
                        .label("+1")
                        .debug_selector(|| "step".into())
                        .on_each_click(move |_, _, _| *steps.borrow_mut() += 1),
                )
        }
    }

    fn controls(cx: &mut TestAppContext) -> (Entity<Controls>, &mut VisualTestContext) {
        cx.update(gpui_component::init);
        let (view, cx) = cx.add_window_view(|_, _| Controls {
            dictating: false,
            steps: Rc::default(),
        });
        cx.run_until_parked();
        (view, cx)
    }

    #[gpui::test]
    fn a_toggle_changes_once_in_a_row_of_clicks_and_again_in_the_next_row(cx: &mut TestAppContext) {
        let (view, cx) = controls(cx);
        let at = cx.debug_bounds("dictate").unwrap().center();
        let dictating = |cx: &mut VisualTestContext| view.read_with(cx, |view, _| view.dictating);
        for click_count in [2, 3] {
            click_at(at, click_count, cx);
            assert!(!dictating(cx), "a row begun elsewhere, {click_count}");
        }
        for (row, after) in [(1, true), (2, false)] {
            for click_count in [1, 2, 3] {
                click_at(at, click_count, cx);
                assert_eq!(dictating(cx), after, "row {row}, click {click_count}");
            }
        }
    }

    #[gpui::test]
    fn a_stepper_takes_each_click_of_its_own_row_and_none_of_the_toggles(cx: &mut TestAppContext) {
        let (view, cx) = controls(cx);
        let steps = view.read_with(cx, |view, _| view.steps.clone());
        let [toggle, step] =
            ["dictate", "step"].map(|name| cx.debug_bounds(name).unwrap().center());
        for click_count in [1, 2, 3] {
            click_at(step, click_count, cx);
            assert_eq!(*steps.borrow(), click_count);
        }
        click_at(toggle, 1, cx);
        click_at(step, 2, cx);
        assert_eq!(*steps.borrow(), 3, "the row began on the toggle");
    }

    #[gpui::test]
    fn space_and_enter_count_each_time_however_fast(cx: &mut TestAppContext) {
        assert_eq!(ClickEvent::Keyboard(Default::default()).click_count(), 1);
        let (view, cx) = controls(cx);
        let steps = view.read_with(cx, |view, _| view.steps.clone());
        cx.update(|window, cx| window.focus_next(cx));
        for (key, dictating) in [("space", true), ("space", false), ("enter", true)] {
            press_key(key, cx);
            assert_eq!(view.read_with(cx, |view, _| view.dictating), dictating);
        }
        cx.update(|window, cx| window.focus_next(cx));
        for (key, count) in [("enter", 1), ("enter", 2), ("space", 3)] {
            press_key(key, cx);
            assert_eq!(*steps.borrow(), count);
        }
    }

    #[gpui::test]
    fn a_press_on_a_switch_ends_the_row_of_a_stepper(cx: &mut TestAppContext) {
        let (_, cx) = cx.add_window_view(|_, _| SwitchAlone);
        cx.run_until_parked();
        let (here, at) =
            cx.update(|window, _| (window.window_handle().window_id(), point(px(5.), px(5.))));
        for (click_count, ended) in [(2, false), (1, true)] {
            cx.update(|_, cx| cx.set_global(Began(Some((here, Some("step".into()))))));
            click_at(at, click_count, cx);
            let began = cx.update(|_, cx| cx.global::<Began>().0.is_none());
            assert_eq!(began, ended, "{click_count}");
        }
    }

    struct SwitchAlone;

    impl Render for SwitchAlone {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            first_press(div().size(px(20.)))
        }
    }

    #[gpui::test]
    fn an_element_follows_each_press_of_its_buttons(cx: &mut TestAppContext) {
        for (button, taken) in [(Some(MouseButton::Left), 2), (None, 3)] {
            let presses = Rc::new(RefCell::new(0));
            let counted = presses.clone();
            let (_, cx) = cx.add_window_view(|_, _| Pressed(button, counted));
            cx.run_until_parked();
            let at = point(px(5.), px(5.));
            click_at(at, 1, cx);
            click_at(at, 2, cx);
            cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
            assert_eq!(*presses.borrow(), taken, "{button:?}");
        }
    }

    #[gpui::test]
    fn a_range_of_a_text_takes_the_first_click_of_a_row(cx: &mut TestAppContext) {
        let taken = Rc::new(RefCell::new(Vec::new()));
        let noted = taken.clone();
        let (_, cx) = cx.add_window_view(|_, _| Ranges(noted));
        cx.run_until_parked();
        let [one, two] = ["one", "two"].map(|name| cx.debug_bounds(name).unwrap().center());
        for (at, click_count, after) in [
            (one, 2, &[][..]),
            (one, 1, &["one 1"]),
            (one, 2, &["one 1"]),
            (two, 3, &["one 1"]),
            (two, 1, &["one 1", "two 1"]),
            (two, 1, &["one 1", "two 1", "two 1"]),
        ] {
            click_at(at, click_count, cx);
            assert_eq!(*taken.borrow(), after, "click {click_count}");
        }
    }

    /// Two texts of two ranges each, and what was clicked.
    struct Ranges(Rc<RefCell<Vec<String>>>);

    impl Render for Ranges {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .flex()
                .flex_col()
                .items_start()
                .children(["one", "two"].map(|name| {
                    let taken = self.0.clone();
                    let text = InteractiveText::new(name, StyledText::new(name));
                    text_on_first_click(text, vec![0..1, 1..name.len()], move |range, _, _| {
                        taken.borrow_mut().push(format!("{name} {range}"));
                    })
                    .debug_selector(move || name.into())
                }))
        }
    }

    struct Pressed(Option<MouseButton>, Rc<RefCell<usize>>);

    impl Render for Pressed {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let presses = self.1.clone();
            div()
                .size(px(20.))
                .on_each_press(self.0, move |_, _, _| *presses.borrow_mut() += 1)
        }
    }

    /// A popover with a stepper in it, and a menu of one line.
    #[derive(Default)]
    struct Popups {
        /// Each open and close of the popover.
        popover: Rc<RefCell<Vec<bool>>>,
        steps: Rc<RefCell<usize>>,
        chosen: Rc<RefCell<usize>>,
    }

    impl Render for Popups {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let popover = self.popover.clone();
            let (steps, chosen) = (self.steps.clone(), self.chosen.clone());
            let button =
                |id: &'static str| Button::new(id).label(id).debug_selector(move || id.into());
            div()
                .flex()
                .items_start()
                .gap(px(200.))
                .child(
                    Popover::new("popover")
                        .trigger_on_first_click(button("open"))
                        .on_open_change(move |open, _, _| popover.borrow_mut().push(*open))
                        .content(move |_, _, _| {
                            let steps = steps.clone();
                            Button::new("step")
                                .label("+1")
                                .debug_selector(|| "step".into())
                                .on_each_click(move |_, _, _| *steps.borrow_mut() += 1)
                        }),
                )
                .child(
                    button("list").menu_on_first_click(Anchor::TopLeft, move |menu, _, _| {
                        let chosen = chosen.clone();
                        let line = PopupMenuItem::element(|_, _| {
                            div().child("line").debug_selector(|| "line".into())
                        });
                        menu.item(line.on_first_click(move |_, _, _| *chosen.borrow_mut() += 1))
                    }),
                )
        }
    }

    #[gpui::test]
    fn a_popover_and_a_menu_open_and_close_once_in_a_row_of_clicks(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let (view, cx) = cx.add_window_view(|_, _| Popups::default());
        cx.run_until_parked();
        for (trigger, inside) in [("open", "step"), ("list", "line")] {
            let at = cx.debug_bounds(trigger).unwrap().center();
            for click_count in [2, 3] {
                click_at(at, click_count, cx);
                assert!(
                    cx.debug_bounds(inside).is_none(),
                    "{trigger}: a row begun elsewhere, {click_count}"
                );
            }
            for (row, open) in [(1, true), (2, false), (3, true), (4, false)] {
                for click_count in [1, 2, 3] {
                    click_at(at, click_count, cx);
                    assert_eq!(
                        cx.debug_bounds(inside).is_some(),
                        open,
                        "{trigger}: row {row}, click {click_count}"
                    );
                }
            }
        }
        let told = view.read_with(cx, |view, _| view.popover.clone());
        assert_eq!(*told.borrow(), [true, false, true, false]);
    }

    /// A menu that notes each of its opens and closes.
    struct ToldMenu(Rc<RefCell<Vec<bool>>>);

    impl Render for ToldMenu {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let told = self.0.clone();
            let button = Button::new("told")
                .label("told")
                .debug_selector(|| "told".into());
            div()
                .flex()
                .items_start()
                .child(button.told_menu_on_first_click(
                    Anchor::TopLeft,
                    |menu, _, _| {
                        menu.item(PopupMenuItem::element(|_, _| {
                            div().child("line").debug_selector(|| "line".into())
                        }))
                    },
                    move |open, _, _| told.borrow_mut().push(*open),
                ))
        }
    }

    #[gpui::test]
    fn a_told_menu_tells_each_open_and_close_and_no_later_click(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let told = Rc::new(RefCell::new(Vec::new()));
        let noted = told.clone();
        let (_, cx) = cx.add_window_view(|_, _| ToldMenu(noted));
        cx.run_until_parked();
        let at = cx.debug_bounds("told").unwrap().center();
        for click_count in [2, 3] {
            click_at(at, click_count, cx);
            assert!(told.borrow().is_empty(), "begun elsewhere, {click_count}");
        }
        let changes = [true, false, true];
        for (row, open) in changes.into_iter().enumerate() {
            for click_count in [1, 2, 3] {
                click_at(at, click_count, cx);
                let shown = cx.debug_bounds("line").is_some();
                assert_eq!(shown, open, "{row} {click_count}");
                assert_eq!(*told.borrow(), changes[..=row], "{row} {click_count}");
            }
        }
        press_key("escape", cx);
        assert!(cx.debug_bounds("line").is_none(), "closed by the key");
        assert_eq!(*told.borrow(), [true, false, true, false]);
        click_at(at, 1, cx);
        click_at(point(px(5.), px(500.)), 1, cx);
        assert!(cx.debug_bounds("line").is_none(), "by a click outside");
        assert_eq!(*told.borrow(), [true, false, true, false, true, false]);
    }

    #[gpui::test]
    fn an_open_popover_takes_the_clicks_in_it_and_closes_by_one_outside(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let (view, cx) = cx.add_window_view(|_, _| Popups::default());
        cx.run_until_parked();
        let trigger = cx.debug_bounds("open").unwrap().center();
        click_at(trigger, 1, cx);
        let step = cx.debug_bounds("step").unwrap().center();
        for click_count in [1, 2, 3] {
            click_at(step, click_count, cx);
            let steps = view.read_with(cx, |view, _| *view.steps.borrow());
            assert_eq!(steps, click_count, "each click of the stepper");
        }
        assert!(cx.debug_bounds("step").is_some(), "still open");
        click_at(point(px(5.), px(500.)), 1, cx);
        assert!(cx.debug_bounds("step").is_none(), "a click outside");
        click_at(trigger, 1, cx);
        assert!(cx.debug_bounds("step").is_some(), "opened again");
    }

    #[gpui::test]
    fn the_keys_open_a_popover_and_a_menu_each_time(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let (_, cx) = cx.add_window_view(|_, _| Popups::default());
        cx.run_until_parked();
        for inside in ["step", "line"] {
            cx.update(|window, cx| window.focus_next(cx));
            for (key, open) in [
                ("enter", true),
                ("escape", false),
                ("enter", true),
                ("escape", false),
            ] {
                press_key(key, cx);
                assert_eq!(cx.debug_bounds(inside).is_some(), open, "{inside}: {key}");
            }
        }
    }

    #[gpui::test]
    fn a_line_of_a_menu_runs_for_a_first_click_only(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let (view, cx) = cx.add_window_view(|_, _| Popups::default());
        cx.run_until_parked();
        let trigger = cx.debug_bounds("list").unwrap().center();
        for (click_count, chosen) in [(2, 0), (1, 1)] {
            click_at(trigger, 1, cx);
            let line = cx.debug_bounds("line").expect("an open menu").center();
            click_at(line, click_count, cx);
            assert_eq!(view.read_with(cx, |view, _| *view.chosen.borrow()), chosen);
        }
    }

    /// Clippy must refuse `$attach`; where it does not, the expectation is unfulfilled and Clippy
    /// fails here.
    macro_rules! refused {
        ($($attach:expr;)+) => {$(
            #[expect(clippy::disallowed_methods, reason = "proves that clippy.toml names it")]
            let _ = $attach;
        )+};
    }

    #[test]
    fn clippy_refuses_every_raw_way_to_attach_a_handler_that_the_app_uses() {
        refused! {
            div().id("a").on_click(|_, _, _| {});
            div().on_mouse_down(MouseButton::Left, |_, _, _| {});
            div().on_any_mouse_down(|_, _, _| {});
            div().interactivity().on_click(|_, _, _| {});
            InteractiveText::new("a", StyledText::new("a")).on_click(Vec::new(), |_, _, _| {});
            Button::new("a").on_click(|_, _, _| {});
            PopupMenuItem::new("a").on_click(|_, _, _| {});
            SidebarMenuItem::new("a").on_click(|_, _, _| {});
            Switch::new("a").on_click(|_, _, _| {});
            Switch::new("a").on_change(|_, _, _| {});
            Checkbox::new("a").on_click(|_, _, _| {});
            Checkbox::new("a").on_change(|_, _, _| {});
            Popover::new("a").trigger(Button::new("b"));
            Button::new("a").dropdown_menu(|menu, _, _| menu);
            Button::new("a").dropdown_menu_with_anchor(Anchor::TopLeft, |menu, _, _| menu);
            DropdownButton::new("a").dropdown_menu(|menu, _, _| menu);
            DropdownButton::new("a").dropdown_menu_with_anchor(Anchor::TopLeft, |menu, _, _| menu);
            SettingField::<gpui::SharedString>::dropdown(Vec::new(), |_| "".into(), |_, _| {});
            SettingField::<gpui::SharedString>::scrollable_dropdown(
                Vec::new(),
                |_| "".into(),
                |_, _| {},
            );
        }
    }
}
