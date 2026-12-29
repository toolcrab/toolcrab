//! Which clicks of a row, such as a double click, a button takes. The first one may have put
//! something else under the pointer: the next entry of a list, or another button. A button that
//! removes an entry also has that entry in its element id, not its place in the list, so that a
//! press on one entry and a release over another is no click.
//!
//! Decision record: `docs/adr/0040-launcher-double-click.md`.

use gpui::prelude::*;
use gpui::{App, ClickEvent, Div, ElementId, Global, Window, WindowId, div};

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

/// The button of [`each_click`] that took the last first click; `None` when another one did.
#[derive(Default)]
struct Began(Option<(WindowId, ElementId)>);

impl Global for Began {}

/// `run` for a button that acts once for a row of clicks: the later ones do nothing.
///
/// Decision record: `docs/adr/0130-dictation-refusal-reaches-its-reader.md`.
pub fn first_click(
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
pub fn first_press(control: impl IntoElement) -> Div {
    div()
        .capture_any_mouse_down(|press, _, cx| {
            if !is_first(press.click_count) {
                cx.stop_propagation();
            }
        })
        .child(control)
}

/// `run` for the button `id` where each fast click is meant, such as a step back: it takes every
/// click of a row, but none of a row that began on a button of [`first_click`].
///
/// Decision record: `docs/adr/0130-dictation-refusal-reaches-its-reader.md`.
pub fn each_click(
    id: impl Into<ElementId>,
    run: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    let id = id.into();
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

    use gpui::{Empty, MouseClickEvent, MouseUpEvent, TestAppContext};

    use super::*;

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
        let undo = each_click("undo", note(&taken, "undo"));
        let again = each_click("undo", note(&taken, "again"));
        let other = each_click("other", note(&taken, "other"));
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
        let undo = each_click("undo", note(&taken, "undo"));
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
}
