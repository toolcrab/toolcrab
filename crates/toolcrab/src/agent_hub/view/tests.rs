//! A row of fast clicks in the tab presses one button, whatever comes under the pointer.

use std::cell::RefCell;

use gpui::{TestAppContext, point};

use super::*;
use crate::settings_window::agents_page::tests::{click, draw};

type Drawing = fn(bool, Box<dyn Fn(&mut App)>) -> Button;

#[gpui::test]
fn a_double_click_does_not_press_the_button_that_replaced_the_first(cx: &mut TestAppContext) {
    let cases: [(&'static str, &'static str, Drawing); 3] = [
        (
            "agent-hub-Connect-0",
            "agent-hub-Disconnect-0",
            |done, run| {
                let action = if done {
                    Action::Disconnect
                } else {
                    Action::Connect
                };
                action_button(0, action, run)
            },
        ),
        (
            "agent-hub-claude-install",
            "agent-hub-claude-remove",
            |done, run| match done {
                false => install_button(false, false, run),
                true => remove_button(false, run),
            },
        ),
        (
            "agent-hub-claude-remove",
            "agent-hub-claude-install",
            |done, run| match done {
                false => remove_button(false, run),
                true => install_button(false, false, run),
            },
        ),
    ];
    for (first, next, button) in cases {
        let runs = Rc::new(RefCell::new(Vec::new()));
        let noted = runs.clone();
        let window = draw(cx, move |_| {
            let done = !noted.borrow().is_empty();
            let noted = noted.clone();
            let run = Box::new(move |cx: &mut App| {
                noted.borrow_mut().push(done);
                cx.refresh_windows();
            });
            h_flex()
                .w_full()
                .justify_end()
                .child(button(done, run))
                .into_any_element()
        });
        let bounds = window.debug_bounds(first).expect(first);
        let place = point(bounds.right() - px(12.0), bounds.center().y);
        click(window, place, 1);
        let replaced = window.debug_bounds(next).expect(next);
        assert!(replaced.contains(&place), "{next} took the place");
        click(window, place, 2);
        assert_eq!(*runs.borrow(), [false], "{first}");
        click(window, place, 1);
        assert_eq!(*runs.borrow(), [false, true], "a click of its own");
    }
}

fn card(index: usize, try_open: bool) -> Card {
    Card {
        entry: Entry {
            index,
            name: "Agent",
            chatgpt: None,
            status: None,
            button: None,
            disconnect: None,
            working: None,
            note: None,
            failed: false,
        },
        clipboard_reads: None,
        calls: Vec::new(),
        usage: None,
        examples: ["one", "two", "three"].map(String::from).to_vec(),
        tour: None,
        try_open,
    }
}

#[gpui::test]
fn a_double_click_that_opens_try_asking_copies_no_example_of_the_card_above(
    cx: &mut TestAppContext,
) {
    let window = draw(cx, |cx| {
        let open = super::super::try_open(cx);
        v_flex()
            .children([0, 1].map(|index| try_block(&card(index, open), cx)))
            .into_any_element()
    });
    window.update(|_, cx| super::super::set_try_open(false, cx));
    window.run_until_parked();
    let place = window.debug_bounds("agent-hub-try-1").unwrap().center();
    click(window, place, 2);
    assert!(!window.update(|_, cx| super::super::try_open(cx)));
    click(window, place, 1);
    assert!(window.update(|_, cx| super::super::try_open(cx)));
    let under = [
        "agent-hub-try-0-0",
        "agent-hub-try-0-1",
        "agent-hub-try-0-2",
    ]
    .into_iter()
    .any(|id| window.debug_bounds(id).unwrap().contains(&place));
    assert!(under, "an example of the first card took the place");
    click(window, place, 2);
    assert_eq!(window.read_from_clipboard(), None);
    click(window, place, 1);
    assert!(window.read_from_clipboard().is_some(), "a click of its own");
}
