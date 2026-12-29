//! The replacements row of the settings page: one line per pair "heard → written" with its
//! remove button (in a scrolling box once there are many), then the fields of a new pair
//! with Add and the reason a pair was refused. Adding a `heard` that is listed (any case)
//! gives its line the new pair.

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, AppContext, Context, Entity, InteractiveElement, IntoElement, ParentElement,
    SharedString, Styled, Subscription, Window, div, px,
};
use gpui_component::button::Button;
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::setting::RenderOptions;
use gpui_component::{ActiveTheme, Disableable, Sizable, h_flex, v_flex};
use serde_json::json;
use toolcrab_core::Command;
use toolcrab_ui::attention::Tone;
use toolcrab_ui::failure_line::failure_line;
use toolcrab_ui::rows::Rows;
use toolcrab_ui::{Lucide, icon_button, t};

use super::contract::DictationUi;
use super::logic::{replacement_label, replacement_to_add};
use super::sending::{Change, send_and_wait, send_detached};
use crate::commands::{REPLACEMENT_ADD, REPLACEMENT_REMOVE};
use crate::service::replacements;
use toolcrab_ui::clicks::OnFirstClick;

/// About eight rows of a list.
const LIST_MAX_HEIGHT: f32 = 220.0;
/// A line (`min_h_6`) and the gap under it (`gap_1`).
const LINE: f32 = 24.0;
const LINE_GAP: f32 = 4.0;
/// The box's padding above and below the lines (`py_1`).
const BOX_PADDING: f32 = 4.0;
/// The user's pairs up to this many show without the scrolling box.
const MINE_UNBOXED: usize = 6;
/// The [`failure_line`] of a refused remove, under the list.
const REMOVE_REFUSED: &str = "dictation-replacements-remove-refused";
/// The [`failure_line`] of a refused Add, under the fields.
const ADD_REFUSED: &str = "dictation-replacements-add-refused";

/// The fields of a new pair, made on the first draw: an input needs the window.
struct Form {
    heard: Entity<InputState>,
    written: Entity<InputState>,
    /// The placeholders as last set, set again when the language changes.
    placeholders: [String; 2],
    /// Why the last Add was refused.
    error: Option<String>,
    /// Why the last remove was refused; it shows under the list, not under the fields.
    remove_error: Option<String>,
    /// The Add under way; until it ends the fields are read-only and another one is ignored.
    adding: Change,
    /// The pairs' lines, by `heard`.
    rows: Rows<String>,
    /// The `heard` of a pair just added, to scroll to once the list has it.
    reveal: Option<String>,
    _events: Vec<Subscription>,
}

fn placeholders() -> [String; 2] {
    [
        t!("settings.dictation.replacement_heard"),
        t!("settings.dictation.replacement_written"),
    ]
}

impl Form {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let placeholders = placeholders();
        let [heard_text, written_text] = placeholders.clone();
        let heard = cx.new(|cx| InputState::new(window, cx).placeholder(heard_text));
        let written = cx.new(|cx| InputState::new(window, cx).placeholder(written_text));
        let mut events: Vec<Subscription> =
            [&heard, &written]
                .into_iter()
                .map(|field| {
                    cx.subscribe_in(field, window, |form, _, event: &InputEvent, window, cx| {
                        match event {
                            InputEvent::PressEnter { .. } => form.add(window, cx),
                            InputEvent::Change if form.error.is_some() => {
                                form.error = None;
                                cx.notify();
                            }
                            _ => {}
                        }
                    })
                })
                .collect();
        if let Some(ui) = cx.try_global::<DictationUi>() {
            let model = ui.0.clone();
            events.push(cx.observe(&model, |form: &mut Self, _, cx| {
                form.sync(cx);
                cx.notify();
            }));
        }
        let mut form = Self {
            heard,
            written,
            placeholders,
            error: None,
            remove_error: None,
            adding: Change::default(),
            rows: Rows::new(px(LINE + LINE_GAP)),
            reveal: None,
            _events: events,
        };
        form.sync(cx);
        form
    }

    /// Follows the service's list; shows a pair just added once it is in.
    ///
    /// Decision record: `docs/adr/0084-gpui-window-updates.md`.
    fn sync(&mut self, cx: &App) {
        let Some(ui) = cx.try_global::<DictationUi>() else {
            return;
        };
        let list = &ui.0.read(cx).replacements;
        if !self
            .rows
            .keys()
            .iter()
            .eq(list.iter().map(|entry| &entry.heard))
        {
            self.rows
                .sync(list.iter().map(|entry| entry.heard.clone()).collect());
        }
        if let Some(heard) = &self.reveal {
            let at = replacements::place(list, heard);
            if at < list.len() {
                if list.len() > MINE_UNBOXED {
                    self.rows.reveal(at);
                }
                self.reveal = None;
            }
        }
    }

    fn follow_language(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let now = placeholders();
        if self.placeholders == now {
            return;
        }
        self.placeholders = now.clone();
        let [heard, written] = now;
        self.heard
            .update(cx, |input, cx| input.set_placeholder(heard, window, cx));
        self.written
            .update(cx, |input, cx| input.set_placeholder(written, window, cx));
    }

    /// Sends the typed pair and empties both fields; a refused pair stays with its reason.
    fn add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.adding.under_way() {
            return;
        }
        let heard = self.heard.read(cx).value().to_string();
        let written = self.written.read(cx).value().to_string();
        let locale = toolcrab_ui::i18n::locale();
        match replacement_to_add(&locale, &heard, &written) {
            Ok(entry) => {
                let args = json!({ "heard": entry.heard, "written": entry.written });
                send_and_wait(
                    self,
                    |form| Some((&mut form.adding, &mut form.error)),
                    Command::new(REPLACEMENT_ADD, args),
                    window,
                    cx,
                    |form, outcome, window, cx| match outcome {
                        Ok(()) => form.added(entry.heard, window, cx),
                        Err(reason) => form.error = Some(reason),
                    },
                );
            }
            Err(reason) => {
                self.error = Some(reason);
                cx.notify();
            }
        }
    }

    fn added(&mut self, heard: String, window: &mut Window, cx: &mut Context<Self>) {
        self.reveal = Some(heard);
        self.sync(cx);
        for field in [&self.heard, &self.written] {
            field.update(cx, |input, cx| input.set_value("", window, cx));
        }
    }

    /// Sends the remove of the pair of `heard`; the list says why it was refused.
    ///
    /// Decision record: `docs/adr/0130-dictation-refusal-reaches-its-reader.md`.
    fn remove(&mut self, heard: &str, cx: &mut Context<Self>) {
        self.remove_error = None;
        let args = json!({ "heard": heard });
        send_detached(
            Command::new(REPLACEMENT_REMOVE, args),
            cx,
            |form: &mut Self, reason, _| form.remove_error = Some(reason),
        );
    }
}

/// Line `i` of the service's list: the pair and its remove button.
fn line(form: &Entity<Form>, i: usize, cx: &App) -> AnyElement {
    let Some(entry) = cx
        .try_global::<DictationUi>()
        .and_then(|ui| ui.0.read(cx).replacements.get(i).cloned())
    else {
        return div().into_any_element();
    };
    let label = SharedString::from(replacement_label(&entry));
    let heard = entry.heard;
    let id = SharedString::from(format!("dictation-replacement-remove-{heard}"));
    let selector = id.to_string();
    let form = form.clone();
    h_flex()
        .w_full()
        .min_h_6()
        .gap_2()
        .items_center()
        .child(
            toolcrab_ui::tooltip::tipped(div().id(("dictation-replacement", i)), &label)
                .flex_1()
                .min_w_0()
                .truncate()
                .text_sm()
                .child(label),
        )
        .child(
            icon_button(id, Lucide::X, t!("settings.dictation.replacement_remove"))
                .debug_selector(move || selector)
                .flex_none()
                .on_first_click(move |_, _, cx| {
                    form.update(cx, |form, cx| form.remove(&heard, cx));
                }),
        )
        .into_any_element()
}

/// The row's control; it follows the service's list.
pub fn render(_: &RenderOptions, window: &mut Window, cx: &mut App) -> AnyElement {
    let form = window.use_keyed_state("dictation-replacements", cx, Form::new);
    form.update(cx, |form, cx| form.follow_language(window, cx));
    view(&form, cx)
}

fn view(form: &Entity<Form>, cx: &App) -> AnyElement {
    let state = form.read(cx);
    let count = state.rows.len();
    let lines: Vec<AnyElement> = if count > MINE_UNBOXED {
        vec![bounded(form, cx)]
    } else {
        (0..count).map(|i| line(form, i, cx)).collect()
    };
    let adding = form.clone();
    let busy = state.adding.under_way();
    let add = h_flex()
        .w_full()
        .gap_2()
        .items_center()
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(Input::new(&state.heard).small().readonly(busy)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(Input::new(&state.written).small().readonly(busy)),
        )
        .child(
            Button::new("dictation-replacement-add")
                .debug_selector(|| "dictation-replacement-add".into())
                .small()
                .flex_none()
                .label(t!("settings.dictation.replacement_add"))
                .loading(busy)
                .disabled(busy)
                .on_first_click(move |_, window, cx| {
                    adding.update(cx, |form, cx| form.add(window, cx));
                }),
        );
    let refused = |id: &'static str, reason: &Option<String>| {
        (reason.clone()).map(|reason| failure_line(id, Tone::Error, reason, cx))
    };
    v_flex()
        .w_full()
        .gap_1()
        .children(lines)
        .children(refused(REMOVE_REFUSED, &state.remove_error))
        .child(add)
        .children(refused(ADD_REFUSED, &state.error))
        .into_any_element()
}

/// A box of lines that scrolls by itself past [`LIST_MAX_HEIGHT`], so the page keeps its height.
///
/// Decision record: `docs/adr/0096-section-and-row-layout.md`.
fn bounded(form: &Entity<Form>, cx: &App) -> AnyElement {
    let rows = &form.read(cx).rows;
    let form = form.clone();
    let count = rows.len();
    let lines = count as f32 * (LINE + LINE_GAP) - LINE_GAP;
    let height = lines.min(LIST_MAX_HEIGHT - 2.0 * BOX_PADDING);
    div()
        .w_full()
        .border_1()
        .border_color(cx.theme().border)
        .rounded(cx.theme().radius)
        .py(px(BOX_PADDING))
        .child(
            rows.list(move |i, _, cx| {
                div()
                    .px_2()
                    .when(i + 1 < count, |this| this.pb(px(LINE_GAP)))
                    .child(line(&form, i, cx))
                    .into_any_element()
            })
            .w_full()
            .h(px(height))
            .scrollbar(),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use gpui::{TestAppContext, VisualTestContext};
    use toolcrab_core::{CommandError, ErrorCode};
    use toolcrab_ui::failure_line::{FAILURE_LINE_HEIGHT, failure_height};
    use toolcrab_ui::host::Host;
    use toolcrab_ui::testing::quiet_host;

    use super::super::sending::testing::{
        Page, click_at, draw, follow, hold, install, middle, press, press_at, release_at, turn_off,
        window,
    };
    use super::*;
    use crate::Shared;
    use crate::commands::refusal_text;
    use crate::service::testing::{rig, wait_for};
    use crate::service::{Cause, Error, Fault};

    const REMOVE_A: &str = "dictation-replacement-remove-pa";
    const REMOVE_B: &str = "dictation-replacement-remove-pb";

    #[gpui::test]
    fn a_refused_pair_stays_typed_with_its_reason(cx: &mut TestAppContext) {
        let shared = install(rig("ui-replacement-form"), cx);
        let cx = window(cx);
        let form = cx.update(|window, cx| cx.new(|cx| Form::new(window, cx)));
        let add = |cx: &mut VisualTestContext| {
            cx.update(|window, cx| {
                form.update(cx, |form, cx| {
                    for (field, text) in [(&form.heard, "tool crab"), (&form.written, "Toolcrab")] {
                        field.update(cx, |input, cx| input.set_value(text, window, cx));
                    }
                    form.add(window, cx);
                });
            });
            cx.run_until_parked();
            form.read_with(cx, |form, cx| {
                (form.heard.read(cx).value().to_string(), form.error.clone())
            })
        };
        let remove = |cx: &mut VisualTestContext| {
            form.update(cx, |form, cx| form.remove("tool crab", cx));
            cx.run_until_parked();
            form.read_with(cx, |form, _| form.remove_error.clone())
        };
        let listed = |count: usize| {
            wait_for("the list", || {
                shared.read_snapshot(|s| s.replacements.len()) == Some(count)
            });
        };

        assert_eq!(add(cx), (String::new(), None));
        listed(1);
        assert_eq!(remove(cx), None);
        listed(0);

        turn_off(cx);
        let off = Some(t!("dictation.section.not_running"));
        assert_eq!(add(cx), ("tool crab".into(), off.clone()));
        assert_eq!(remove(cx), off);

        install(rig("ui-replacement-form-2"), cx);
        cx.update(|_, cx| {
            cx.set_global(Host {
                ask: |_, _| Err(CommandError::new(ErrorCode::Failed, "disk full")),
                ..quiet_host()
            });
        });
        let failed = Some(t!("dictation.refusal.failed"));
        assert_eq!(add(cx), ("tool crab".into(), failed.clone()));
        form.update(cx, |form, _| form.error = Some("of Add".into()));
        assert_eq!(remove(cx), failed);
        let of_add = form.read_with(cx, |form, _| form.error.clone());
        assert_eq!(of_add, Some("of Add".into()), "Add keeps its own reason");
        form.update(cx, |form, _| form.error = None);
        assert_eq!(remove(cx), failed);
        let of_add = form.read_with(cx, |form, _| form.error.clone());
        assert_eq!(of_add, None, "nothing was added");
    }

    #[gpui::test]
    fn nothing_typed_while_a_pair_is_sent_is_lost(cx: &mut TestAppContext) {
        let shared = install(rig("ui-replacement-typed"), cx);
        let mut made = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let form = cx.new(|cx| Form::new(window, cx));
            made = Some(form.clone());
            Page::new(move |_, cx| view(&form, cx))
        });
        let form = made.unwrap();
        cx.update(|window, cx| {
            form.update(cx, |form, cx| {
                let written = form.written.clone();
                written.update(cx, |input, cx| input.set_value("b", window, cx));
                form.heard.update(cx, |input, cx| input.focus(window, cx));
            });
        });
        let fields = |cx: &mut VisualTestContext| {
            form.read_with(cx, |form, cx| {
                [&form.heard, &form.written].map(|field| field.read(cx).value().to_string())
            })
        };
        press("a", cx);
        assert_eq!(fields(cx), ["a", "b"], "typing works before");

        let gate = hold(&shared);
        press("enter", cx);
        assert!(form.read_with(cx, |form, _| form.adding.under_way()));
        for key in ["x", "enter"] {
            press(key, cx);
            assert_eq!(fields(cx), ["a", "b"], "read-only until the answer: {key}");
        }
        drop(gate);
        cx.run_until_parked();
        assert_eq!(fields(cx), ["", ""], "the sent pair goes");
        assert_eq!(form.read_with(cx, |form, _| form.error.clone()), None);
        press("c", cx);
        assert_eq!(fields(cx), ["c", ""], "the next pair is typed on");
        cx.run_until_parked();
        assert_eq!(fields(cx), ["c", ""]);
        assert_eq!(shared.read_snapshot(|s| s.replacements.len()), Some(1));
    }

    /// The drawn list of the pairs whose `heard` are `pairs`.
    fn listed<'a>(
        name: &str,
        pairs: &[&str],
        cx: &'a mut TestAppContext,
    ) -> (Arc<Shared>, &'a mut VisualTestContext) {
        let shared = install(rig(name), cx);
        for heard in pairs {
            add(heard, cx);
        }
        wait_for("the pairs", || heard(&shared).len() == pairs.len());
        follow(&shared, cx);
        let (_, cx) = cx.add_window_view(|window, cx| {
            let form = cx.new(|cx| Form::new(window, cx));
            Page::new(move |_, cx| view(&form, cx))
        });
        (shared, cx)
    }

    fn add(heard: &str, cx: &mut TestAppContext) {
        let args = json!({ "heard": heard, "written": "X" });
        cx.update(|cx| toolcrab_ui::host::ask(Command::new(REPLACEMENT_ADD, args), cx))
            .unwrap();
    }

    fn heard(shared: &Shared) -> Vec<String> {
        shared
            .read_snapshot(|s| s.replacements.iter().map(|r| r.heard.clone()).collect())
            .unwrap()
    }

    /// Unboxed and in the scrolling box; the first, a middle and the only pair.
    #[gpui::test]
    fn a_double_click_removes_one_pair(cx: &mut TestAppContext) {
        let all = ["pa", "pb", "pc", "pd", "pe", "pf", "pg", "ph"];
        for (name, pairs, button, gone) in [
            ("ui-remove-first", &all[..3], REMOVE_A, "pa"),
            ("ui-remove-middle", &all[..3], REMOVE_B, "pb"),
            ("ui-remove-only", &all[..1], REMOVE_A, "pa"),
            ("ui-remove-boxed", &all[..], REMOVE_B, "pb"),
        ] {
            let (shared, cx) = listed(name, pairs, cx);
            let at = middle(button, cx);
            for click_count in [1, 2, 3] {
                click_at(at, click_count, cx);
                cx.run_until_parked();
                draw(cx);
            }
            let left: Vec<&str> = pairs.iter().copied().filter(|p| *p != gone).collect();
            assert_eq!(heard(&shared), left, "{name}");
        }
    }

    #[gpui::test]
    fn a_double_click_on_add_sends_one_pair(cx: &mut TestAppContext) {
        install(rig("ui-replacement-row-add"), cx);
        cx.update(|cx| cx.set_global(quiet_host()));
        let mut made = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let form = cx.new(|cx| Form::new(window, cx));
            form.update(cx, |form, cx| {
                for (field, text) in [(&form.heard, "tool crab"), (&form.written, "Toolcrab")] {
                    field.update(cx, |input, cx| input.set_value(text, window, cx));
                }
            });
            made = Some(form.clone());
            Page::new(move |_, cx| view(&form, cx))
        });
        let form = made.unwrap();
        for (click_count, acts) in [(2, false), (3, false), (1, true), (2, false), (3, false)] {
            form.update(cx, |form, _| form.error = None);
            click_at(middle("dictation-replacement-add", cx), click_count, cx);
            cx.run_until_parked();
            let refused = form.read_with(cx, |form, _| form.error.is_some());
            assert_eq!(refused, acts, "click {click_count}");
        }
    }

    #[gpui::test]
    fn a_press_does_not_remove_the_pair_that_moved_under_it(cx: &mut TestAppContext) {
        let (shared, cx) = listed("ui-remove-moved", &["pa", "pb", "pc"], cx);
        let at = middle(REMOVE_B, cx);
        press_at(at, 1, cx);
        let gone = Command::new(REPLACEMENT_REMOVE, json!({ "heard": "pa" }));
        cx.update(|_, cx| toolcrab_ui::host::ask(gone, cx)).unwrap();
        wait_for("the remove", || heard(&shared).len() == 2);
        follow(&shared, cx);
        draw(cx);
        release_at(at, 1, cx);
        cx.run_until_parked();
        assert_eq!(heard(&shared), ["pb", "pc"]);

        click_at(at, 1, cx);
        cx.run_until_parked();
        assert_eq!(heard(&shared), ["pb"], "a whole click there removes pc");
    }

    /// Double-clicks the remove button of the only pair with `typed` in the fields of a new one;
    /// the pairs left and what the row says of Add.
    fn double_click_on_the_only_pair(
        name: &str,
        typed: [&str; 2],
        cx: &mut TestAppContext,
    ) -> (Vec<String>, Option<String>) {
        let shared = install(rig(name), cx);
        add("pa", cx);
        wait_for("the pair", || heard(&shared).len() == 1);
        follow(&shared, cx);
        let mut made = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let form = cx.new(|cx| Form::new(window, cx));
            made = Some(form.clone());
            Page::new(move |_, cx| view(&form, cx))
        });
        let form = made.unwrap();
        cx.update(|window, cx| {
            form.update(cx, |form, cx| {
                for (field, text) in [&form.heard, &form.written].into_iter().zip(typed) {
                    field.update(cx, |input, cx| input.set_value(text, window, cx));
                }
            });
        });
        let at = middle(REMOVE_A, cx);
        for click_count in [1, 2] {
            click_at(at, click_count, cx);
            cx.run_until_parked();
            draw(cx);
        }
        let error = form.read_with(cx, |form, _| form.error.clone());
        (heard(&shared), error)
    }

    #[gpui::test]
    fn a_double_click_on_the_only_pair_does_not_press_add(cx: &mut TestAppContext) {
        let empty = double_click_on_the_only_pair("ui-remove-add-empty", ["", ""], cx);
        let typed = double_click_on_the_only_pair("ui-remove-add-typed", ["tool", "Tool"], cx);
        assert_eq!([empty, typed], [(vec![], None), (vec![], None)]);
    }

    /// A refused remove and a refused Add, each with a short reason and with the longest one of
    /// all languages, under a plain and under a scrolling list.
    #[gpui::test]
    fn why_a_change_was_refused_is_whole_and_the_row_grows_with_it(cx: &mut TestAppContext) {
        const ROW: &str = "row";
        const BUTTON: &str = "dictation-replacement-add";
        const GAP: f32 = 4.0;
        let error = Error::Failed(Fault {
            cause: Cause::NoPermission,
            reason: "raw".into(),
        });
        let longest = toolcrab_ui::i18n::available()
            .into_iter()
            .map(|locale| refusal_text(locale, &error))
            .max_by_key(|text| text.chars().count())
            .unwrap();
        let all = ["pa", "pb", "pc", "pd", "pe", "pf", "pg", "ph"];
        for (name, pairs, width) in [
            ("ui-replacement-why-narrow", &all[..1], 276.0),
            ("ui-replacement-why-boxed", &all[..], 276.0),
            ("ui-replacement-why-wide", &all[..1], 1200.0),
        ] {
            let shared = install(rig(name), cx);
            for heard in pairs {
                add(heard, cx);
            }
            wait_for("the pairs", || heard(&shared).len() == pairs.len());
            follow(&shared, cx);
            let mut made = None;
            let (_, cx) = cx.add_window_view(|window, cx| {
                let form = cx.new(|cx| Form::new(window, cx));
                made = Some(form.clone());
                Page::new(move |_, cx| {
                    let row = div().w_full().debug_selector(|| ROW.into());
                    div()
                        .size_full()
                        .child(row.child(view(&form, cx)))
                        .into_any_element()
                })
            });
            let form = made.unwrap();
            cx.simulate_resize(gpui::size(px(width), px(900.0)));
            let mut drawn = |remove: Option<&str>, add: Option<&str>| {
                form.update(cx, |form, _| {
                    form.remove_error = remove.map(String::from);
                    form.error = add.map(String::from);
                });
                draw(cx);
                let height = f32::from(cx.debug_bounds(ROW).expect(ROW).size.height);
                let button = f32::from(cx.debug_bounds(BUTTON).expect(BUTTON).top());
                let lines = [
                    (REMOVE_REFUSED, "dictation-replacements-remove-refused-text"),
                    (ADD_REFUSED, "dictation-replacements-add-refused-text"),
                ]
                .map(|(line, words)| {
                    let line = cx.debug_bounds(line)?;
                    Some((line.size, cx.debug_bounds(words).expect(words).size.height))
                });
                let whole = [remove, add].map(|text| {
                    text.map(|text| cx.update(|_, cx| failure_height(text, width, cx)))
                });
                (height, button, lines, whole)
            };
            let before = drawn(None, None);
            assert_eq!(before.2, [None, None]);
            for text in ["Not done.", &longest] {
                for (remove, add) in [
                    (Some(text), None),
                    (None, Some(text)),
                    (Some(text), Some(text)),
                ] {
                    let at = format!("{name}: {remove:?}, {add:?}");
                    let (height, button, lines, whole) = drawn(remove, add);
                    let sizes = whole.map(|h| h.map(|h| (gpui::size(px(width), px(h)), px(h))));
                    assert_eq!(lines, sizes, "{at}");
                    let grown = whole.map(|h| h.map_or(0.0, |h| h + GAP));
                    assert_eq!(height - before.0, grown[0] + grown[1], "{at}");
                    assert_eq!(button - before.1, grown[0], "{at}: under the list");
                    let wraps = text == longest && width < 1200.0;
                    for whole in whole.into_iter().flatten() {
                        assert_eq!(whole > FAILURE_LINE_HEIGHT, wraps, "{at}");
                    }
                }
            }
            assert_eq!(drawn(None, None), before, "{name}: given back");
        }
    }
}
