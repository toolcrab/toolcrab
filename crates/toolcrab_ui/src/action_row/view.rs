//! The row's painting: its labels measured in a window ([`Measured`]), the buttons of its left
//! group ([`action_group`]), whose clicks go to the window ([`GroupClick`]), and the content of the
//! line over it ([`line_content`]).

use std::rc::Rc;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, ClickEvent, Context, ElementId, InteractiveElement, IntoElement,
    ParentElement, SharedString, Styled, Window, div, px,
};
use gpui_component::button::{Button, DropdownButton};
use gpui_component::menu::{DropdownMenu, PopupMenu, PopupMenuItem};
use gpui_component::spinner::Spinner;
use gpui_component::{Disableable, IconName, Sizable};

use super::{
    BUTTON_PAD, CARET, GET_MODEL, GET_MODEL_SETTINGS, Left, Line, MAX_ACTION_WIDTH, Named, Row,
    TRANSLATE_CHOOSE_TOOLTIP, TRANSLATE_CHOOSE_WIDTH, TRANSLATE_OTHER, TRANSLATE_TOOLTIP,
    Translate, button_width, failure_text, fitting, is_cut, label, translate_label,
    translate_width,
};
use crate::clicks::{each_click, first_click};
use crate::i18n::{label_text, speech_language_name};
use crate::{labelled_icon_button, languages_icon, named, t};

/// The width of `text` in a small button's font, in points.
pub fn label_width(text: &str, window: &Window) -> f64 {
    let size = gpui::rems(0.875).to_pixels(window.rem_size());
    f64::from(crate::line_width(
        text,
        window.text_style().font(),
        size,
        window,
    ))
}

/// A click in the group of text actions ([`action_group`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GroupClick {
    /// The action with this id.
    Run(String),
    /// Translate into this language.
    Translate(String),
    /// Translate into this language of the menu; the caller makes it the one Translate targets
    /// unless it is the button's target ([`stores_target`](super::stores_target)).
    TranslateTo(String),
    Undo,
    /// Cancel the action at work.
    Cancel,
}

/// Takes the clicks of [`action_group`].
pub type OnGroupClick = Rc<dyn Fn(GroupClick, &mut Window, &mut App)>;

/// Sends `click` to `on_click`.
fn sends(
    click: GroupClick,
    on_click: &OnGroupClick,
) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    let on_click = on_click.clone();
    move |_, window, cx| on_click(click.clone(), window, cx)
}

/// The width of the "More" button labelled `label`, in points.
pub fn more_width(label: &str, window: &Window) -> f64 {
    label_width(label, window) + BUTTON_PAD + CARET
}

/// The labels of the text actions and of "More", with their buttons' widths, in points.
pub struct Measured {
    labels: Vec<String>,
    widths: Vec<f64>,
    /// Per label, whether its button cuts it ([`is_cut`]).
    cut: Vec<bool>,
    more_label: String,
    more_width: f64,
    /// The Translate button's width; 0 without one ([`translate_width`]).
    translate_width: f64,
}

impl Measured {
    /// The labels of `row`'s actions and of "More", measured in `window`, with the Translate
    /// button of `translate` when the row shows one.
    pub fn of(row: &Row, translate: &Translate, window: &Window) -> Self {
        let labels: Vec<String> = row.actions.iter().map(|a| label_text(&label(a))).collect();
        let texts: Vec<f64> = labels.iter().map(|l| label_width(l, window)).collect();
        let widths = texts.iter().map(|&w| button_width(w)).collect();
        let cut = texts.iter().map(|&w| is_cut(w)).collect();
        let more_label = t!("dictation.panel.more");
        let more_width = more_width(&more_label, window);
        let translate_width = match row.translate {
            true => translate_width(
                translate
                    .target
                    .as_deref()
                    .map(|code| label_width(&translate_label(code), window)),
            ),
            false => 0.0,
        };
        Self {
            labels,
            widths,
            cut,
            more_label,
            more_width,
            translate_width,
        }
    }

    /// The Translate button's width, in points; 0 without one.
    pub fn translate(&self) -> f64 {
        self.translate_width
    }

    /// How many action buttons show in `room` ([`fitting`]).
    pub fn fit(&self, room: f64) -> usize {
        fitting(&self.widths, self.more_width, room)
    }

    /// The action buttons' widths, in points.
    pub fn widths(&self) -> &[f64] {
        &self.widths
    }

    /// The "More" button's width, in points.
    pub fn more(&self) -> f64 {
        self.more_width
    }
}

/// The buttons of `left` for `actions` labelled by `measured`: the action buttons, "More" with
/// the rest in a menu opening at `menu` (its anchor and the most height it takes), the Translate
/// button for `translate` with its menu opening there too, Undo; or Cancel while one runs.
/// `prefix` makes the element ids; a click, Cancel's too, goes to `on_click`, but the later clicks
/// of a double click that began on an action, Translate or Cancel do nothing. `tip` shows a button's tooltip.
#[expect(
    clippy::too_many_arguments,
    reason = "the row's content comes from the caller's model, while the ids, the menu's place and the callbacks differ in each window"
)]
pub fn action_group(
    left: &Left,
    actions: &[Named],
    measured: Measured,
    translate: &Translate,
    prefix: &str,
    menu: (gpui::Anchor, f32),
    on_click: OnGroupClick,
    tip: Tip,
) -> Vec<gpui::AnyElement> {
    let id = |name: &str| SharedString::from(format!("{prefix}-{name}"));
    let max_w = px(MAX_ACTION_WIDTH as f32);
    match left {
        Left::Empty => Vec::new(),
        Left::Running { action, cancelling } => {
            let label = t!("dictation.panel.action_cancel", action = label_text(action));
            let cancel = id("cancel");
            vec![
                Button::new(id("cancel"))
                    .small()
                    .icon(Spinner::new())
                    .label(label)
                    .disabled(*cancelling)
                    .debug_selector(move || cancel.to_string())
                    .on_click(first_click(sends(GroupClick::Cancel, &on_click)))
                    .into_any_element(),
            ]
        }
        Left::Actions {
            shown,
            more,
            translate: has_translate,
            enabled,
            undo,
        } => {
            let (shown, enabled) = (*shown, *enabled);
            let translate_width = measured.translate();
            let Measured {
                labels,
                cut,
                more_label,
                ..
            } = measured;
            let mut group: Vec<gpui::AnyElement> = actions[..shown]
                .iter()
                .zip(labels.iter().zip(&cut))
                .map(|(action, (label, &cut))| {
                    let holder = id(&format!("{}-tip", action.id));
                    let button = Button::new(id(&action.id))
                        .small()
                        .max_w(max_w)
                        .label(label.clone())
                        .disabled(!enabled)
                        .on_click(first_click(sends(
                            GroupClick::Run(action.id.clone()),
                            &on_click,
                        )));
                    tip(
                        holder,
                        cut.then(|| label.clone().into()),
                        button.into_any_element(),
                    )
                })
                .collect();
            if *more {
                let more_id = id("more");
                let button = Button::new(more_id.clone())
                    .small()
                    .debug_selector(move || more_id.to_string())
                    .label(more_label)
                    .dropdown_caret(true)
                    .disabled(!enabled);
                group.push(if enabled {
                    let rest: Vec<(String, String)> = actions[shown..]
                        .iter()
                        .zip(&labels[shown..])
                        .map(|(a, l)| (a.id.clone(), l.clone()))
                        .collect();
                    let (anchor, room) = menu;
                    let on_click = on_click.clone();
                    button
                        .dropdown_menu_with_anchor(anchor, move |menu, _, _| {
                            let menu = menu.max_h(px(room)).scrollable(true);
                            rest.iter().fold(menu, |menu, (action, label)| {
                                let (action, on_click) = (action.clone(), on_click.clone());
                                menu.item(PopupMenuItem::new(label.clone()).on_click(
                                    move |_, window, cx| {
                                        on_click(GroupClick::Run(action.clone()), window, cx)
                                    },
                                ))
                            })
                        })
                        .into_any_element()
                } else {
                    button.into_any_element()
                });
            }
            if *has_translate {
                group.push(translate_button(
                    translate,
                    enabled.then_some(menu),
                    translate_width,
                    id("translate"),
                    &on_click,
                    tip,
                ));
            }
            group.extend(undo.as_ref().map(|undo| {
                let tooltip = match &undo.action {
                    Some(action) => t!("dictation.panel.undo", action = label_text(action)),
                    None => t!("dictation.panel.undo_edit"),
                };
                let button = labelled_icon_button(id("undo"), IconName::Undo2, tooltip.clone())
                    .disabled(!undo.enabled)
                    .on_click(each_click(id("undo"), sends(GroupClick::Undo, &on_click)));
                tip(
                    id("undo-tip"),
                    Some(tooltip.into()),
                    button.into_any_element(),
                )
            }));
            group
        }
    }
}

/// The Translate menu's items for `codes`, the `target` checked; a click translates into it.
fn language_items(
    menu: PopupMenu,
    codes: &[String],
    target: Option<&String>,
    on_click: &OnGroupClick,
) -> PopupMenu {
    codes.iter().fold(menu, |menu, code| {
        let (to, on_click) = (code.clone(), on_click.clone());
        menu.item(
            PopupMenuItem::new(speech_language_name(code).to_string())
                .checked(target == Some(code))
                .on_click(move |_, window, cx| {
                    on_click(GroupClick::TranslateTo(to.clone()), window, cx)
                }),
        )
    })
}

/// The Translate menu's groups of languages, a separator between two, and the languages of its
/// "Other language" submenu (none when empty): [`Translate::own`] then [`Translate::other`] in the
/// submenu, or both in the menu when it is flat; the others alone without own ones.
fn menu_groups(translate: &Translate) -> (Vec<&[String]>, &[String]) {
    let Translate {
        own, other, flat, ..
    } = translate;
    if own.is_empty() {
        (vec![other.as_slice()], &[])
    } else if *flat {
        let groups = [own.as_slice(), other.as_slice()];
        (
            groups
                .into_iter()
                .filter(|codes| !codes.is_empty())
                .collect(),
            &[],
        )
    } else {
        (vec![own.as_slice()], other)
    }
}

/// What `line` shows inside the host's box (its height, padding, text size and colour): for
/// [`Line::GetModel`] its text cut to the room and the small Settings button `button`, whose click
/// goes to `on_get_model`; for [`Line::Failed`] the sentence in the current locale
/// ([`failure_text`]), wrapping, or cut to the room too when `one_line`. `tip`'s holder, which may
/// shrink, has the given id and shows the whole of a cut text.
pub fn line_content(
    line: &Line,
    button: impl Into<ElementId>,
    on_get_model: impl Fn(&mut App) + 'static,
    (id, tip): (SharedString, Tip),
    one_line: bool,
) -> Vec<AnyElement> {
    let tipped = |text: String| {
        let whole = SharedString::from(text);
        let shown = div().truncate().child(whole.clone()).into_any_element();
        tip(id, Some(whole), shown)
    };
    match line {
        Line::GetModel => vec![
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .child(tipped(t!(GET_MODEL)))
                .into_any_element(),
            Button::new(button)
                .xsmall()
                .outline()
                .label(t!(GET_MODEL_SETTINGS))
                .on_click(move |_, _, cx| on_get_model(cx))
                .into_any_element(),
        ],
        Line::Failed(error) => {
            let text = failure_text(&crate::i18n::locale(), error).unwrap_or_default();
            vec![if one_line {
                tipped(text)
            } else {
                text.into_any_element()
            }]
        }
    }
}

/// The Translate button: a split button translating into the target with a menu of the other
/// languages, or without a target one button that opens the menu. The menu opens at `menu`, as
/// the "More" menu does; without one the button is a disabled plain one `width` wide. `tip`
/// shows the tooltip, over the whole of a split button.
fn translate_button(
    translate: &Translate,
    menu: Option<(gpui::Anchor, f32)>,
    width: f64,
    id: SharedString,
    on_click: &OnGroupClick,
    tip: Tip,
) -> gpui::AnyElement {
    let Some((anchor, room)) = menu else {
        return Button::new(id)
            .small()
            .w(px(width as f32))
            .icon(languages_icon())
            .when_some(translate.target.as_ref(), |button, code| {
                button.label(translate_label(code))
            })
            .dropdown_caret(true)
            .disabled(true)
            .into_any_element();
    };
    let items = {
        let translate = translate.clone();
        let on_click = on_click.clone();
        move |menu: PopupMenu, window: &mut Window, cx: &mut Context<PopupMenu>| {
            let target = translate.target.as_ref();
            let (groups, other) = menu_groups(&translate);
            let mut menu = menu.max_h(px(room)).scrollable(true);
            for (at, codes) in groups.into_iter().enumerate() {
                if at > 0 {
                    menu = menu.separator();
                }
                menu = language_items(menu, codes, target, &on_click);
            }
            if other.is_empty() {
                return menu;
            }
            let (other, target, on_click) = (other.to_vec(), target.cloned(), on_click.clone());
            menu.separator()
                .submenu(t!(TRANSLATE_OTHER), window, cx, move |submenu, _, _| {
                    let submenu = submenu.max_h(px(room)).scrollable(true);
                    language_items(submenu, &other, target.as_ref(), &on_click)
                })
        }
    };
    let holder = SharedString::from(format!("{id}-tip"));
    match &translate.target {
        Some(code) => {
            let tooltip: SharedString =
                t!(TRANSLATE_TOOLTIP, language = speech_language_name(code)).into();
            let label = translate_label(code);
            let split = DropdownButton::new(id.clone())
                .button(
                    Button::new(SharedString::from(format!("{id}-main")))
                        .small()
                        .icon(languages_icon())
                        .accessibility_label(named(&label, &tooltip))
                        .label(label)
                        .on_click(first_click(sends(
                            GroupClick::Translate(code.clone()),
                            on_click,
                        ))),
                )
                .menu_accessibility_label(t!(TRANSLATE_CHOOSE_TOOLTIP))
                .dropdown_menu_with_anchor(anchor, items);
            tip(holder, Some(tooltip), split.into_any_element())
        }
        None => {
            let tooltip: SharedString = t!(TRANSLATE_CHOOSE_TOOLTIP).into();
            let button = Button::new(id)
                .small()
                .w(px(TRANSLATE_CHOOSE_WIDTH as f32))
                .icon(languages_icon())
                .dropdown_caret(true)
                .accessibility_label(tooltip.clone())
                .dropdown_menu_with_anchor(anchor, items);
            tip(holder, Some(tooltip), button.into_any_element())
        }
    }
}

/// Shows the tooltip of an element: the element in a holder `id` with the tooltip's text as
/// written (`None`: no tooltip), such as [`PopupTips::tipped`](crate::popup_tip::PopupTips::tipped)
/// or GPUI's own tooltip.
pub type Tip<'a> =
    &'a dyn Fn(SharedString, Option<SharedString>, gpui::AnyElement) -> gpui::AnyElement;

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use gpui::{
        Entity, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, Pixels, Point, Render,
        TestAppContext, VisualTestContext, point,
    };
    use toolcrab_core::notice::Label;

    use super::*;
    use crate::action_row::{UndoButton, left};
    use crate::popup_tip::PopupTips;

    /// The group of `left` for `actions`, its clicks kept in `clicks`.
    struct Group {
        left: Left,
        actions: Vec<Named>,
        translate: Translate,
        tips: PopupTips,
        clicks: Rc<RefCell<Vec<GroupClick>>>,
    }

    impl Render for Group {
        fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            use gpui::ParentElement as _;
            let row = Row {
                actions: &self.actions,
                translate: true,
                model: true,
                at_work: None,
                busy_elsewhere: false,
                undo: Some(None),
            };
            let measured = Measured::of(&row, &self.translate, window);
            let clicks = self.clicks.clone();
            let on_click: OnGroupClick =
                Rc::new(move |click, _, _| clicks.borrow_mut().push(click));
            let tips = &self.tips;
            gpui_component::h_flex()
                .items_start()
                .size_full()
                .children(action_group(
                    &self.left,
                    &self.actions,
                    measured,
                    &self.translate,
                    "p",
                    (gpui::Anchor::TopLeft, 200.0),
                    on_click,
                    &|id, tip, element| tips.tipped(id, tip, element).into_any_element(),
                ))
        }
    }

    fn actions() -> Vec<Named> {
        ["a", "b", "c"]
            .map(|id| Named {
                id: id.into(),
                name: id.to_uppercase(),
                builtin: false,
            })
            .into()
    }

    fn translate() -> Translate {
        Translate {
            target: Some("fr".into()),
            own: vec!["de".into()],
            other: vec!["it".into()],
            flat: false,
        }
    }

    #[test]
    fn the_menu_puts_other_languages_in_a_submenu_unless_flat() {
        let translate = translate();
        let (own, other) = (translate.own.clone(), translate.other.clone());
        assert_eq!(
            menu_groups(&translate),
            (vec![own.as_slice()], other.as_slice())
        );
        let flat = translate.clone().flat();
        let none: &[String] = &[];
        assert_eq!(
            menu_groups(&flat),
            (vec![own.as_slice(), other.as_slice()], none)
        );
        let alone = Translate {
            own: Vec::new(),
            ..translate
        };
        assert_eq!(menu_groups(&alone), (vec![other.as_slice()], none));
        assert_eq!(menu_groups(&alone.flat()), (vec![other.as_slice()], none));
    }

    /// Draws the group of `left` and gives its window and its clicks.
    fn drawn(
        cx: &mut TestAppContext,
        left: Left,
    ) -> (&mut VisualTestContext, Rc<RefCell<Vec<GroupClick>>>) {
        let (_, window, clicks) = drawn_group(cx, left);
        (window, clicks)
    }

    /// [`drawn`], with the group, whose `left` a test can change.
    fn drawn_group(
        cx: &mut TestAppContext,
        left: Left,
    ) -> (
        Entity<Group>,
        &mut VisualTestContext,
        Rc<RefCell<Vec<GroupClick>>>,
    ) {
        cx.update(gpui_component::init);
        let clicks: Rc<RefCell<Vec<GroupClick>>> = Rc::default();
        let kept = clicks.clone();
        let (group, window) = cx.add_window_view(|_, _| Group {
            left,
            actions: actions(),
            translate: translate(),
            tips: PopupTips::default(),
            clicks: kept,
        });
        window.run_until_parked();
        (group, window, clicks)
    }

    fn show(group: &Entity<Group>, left: &Left, window: &mut VisualTestContext) {
        group.update(window, |group, cx| {
            group.left = left.clone();
            cx.notify();
        });
        window.run_until_parked();
    }

    /// The click number `click_count` of a row of clicks, at `position`.
    fn click_at(position: Point<Pixels>, click_count: usize, window: &mut VisualTestContext) {
        window.simulate_event(MouseDownEvent {
            button: MouseButton::Left,
            position,
            click_count,
            ..Default::default()
        });
        window.simulate_event(MouseUpEvent {
            button: MouseButton::Left,
            position,
            click_count,
            ..Default::default()
        });
        window.run_until_parked();
    }

    /// The buttons with `shown` of the actions, and Cancel, which takes their place.
    fn both(shown: usize) -> (Left, Left) {
        let actions = Left::Actions {
            shown,
            more: false,
            translate: true,
            enabled: true,
            undo: None,
        };
        let running = Left::Running {
            action: Label::Plain("A".into()),
            cancelling: false,
        };
        (actions, running)
    }

    /// A point near the left edge of `selector`.
    fn left_in(selector: &'static str, window: &mut VisualTestContext) -> Point<Pixels> {
        let bounds = window.debug_bounds(selector).expect(selector);
        point(bounds.left() + px(8.0), bounds.center().y)
    }

    #[gpui::test]
    fn the_later_clicks_of_a_double_click_on_an_action_do_not_cancel_it(cx: &mut TestAppContext) {
        for (shown, button, run) in [
            (1, "p-a-tip", GroupClick::Run("a".into())),
            (0, "p-translate-tip", GroupClick::Translate("fr".into())),
        ] {
            let (actions, running) = both(shown);
            let (group, window, clicks) = drawn_group(cx, actions);
            let at = left_in(button, window);
            click_at(at, 1, window);
            assert_eq!(*clicks.borrow(), std::slice::from_ref(&run));

            show(&group, &running, window);
            let cancel = window.debug_bounds("p-cancel").expect("cancel");
            assert!(cancel.contains(&at), "Cancel is under the pointer");
            for click_count in [2, 3] {
                click_at(at, click_count, window);
                assert_eq!(
                    *clicks.borrow(),
                    std::slice::from_ref(&run),
                    "{click_count}"
                );
            }
            click_at(at, 1, window);
            assert_eq!(*clicks.borrow(), [run, GroupClick::Cancel]);
        }
    }

    #[gpui::test]
    fn the_later_clicks_of_a_double_click_on_cancel_start_no_action(cx: &mut TestAppContext) {
        for (shown, button, run) in [
            (1, "p-a-tip", GroupClick::Run("a".into())),
            (0, "p-translate-tip", GroupClick::Translate("fr".into())),
        ] {
            let (actions, running) = both(shown);
            let (group, window, clicks) = drawn_group(cx, running);
            let at = left_in("p-cancel", window);
            for click_count in [1, 2] {
                click_at(at, click_count, window);
                assert_eq!(*clicks.borrow(), [GroupClick::Cancel], "{click_count}");
            }

            show(&group, &actions, window);
            let action = window.debug_bounds(button).expect(button);
            assert!(action.contains(&at), "the action is under the pointer");
            click_at(at, 3, window);
            assert_eq!(*clicks.borrow(), [GroupClick::Cancel]);
            click_at(at, 1, window);
            assert_eq!(*clicks.borrow(), [GroupClick::Cancel, run]);
        }
    }

    #[gpui::test]
    fn each_click_of_a_row_on_undo_takes_a_step_back(cx: &mut TestAppContext) {
        let (mut actions, _) = both(1);
        if let Left::Actions { undo, .. } = &mut actions {
            *undo = Some(UndoButton {
                action: None,
                enabled: true,
            });
        }
        let (window, clicks) = drawn(cx, actions);
        let at = window.debug_bounds("p-undo-tip").expect("undo").center();
        for click_count in [1, 2, 3] {
            click_at(at, click_count, window);
        }
        assert_eq!(*clicks.borrow(), vec![GroupClick::Undo; 3]);
    }

    #[gpui::test]
    fn the_later_clicks_of_a_double_click_on_cancel_take_no_step_back(cx: &mut TestAppContext) {
        let (_, running) = both(0);
        let ended = Left::Actions {
            shown: 0,
            more: false,
            translate: false,
            enabled: true,
            undo: Some(UndoButton {
                action: None,
                enabled: true,
            }),
        };
        let (group, window, clicks) = drawn_group(cx, running);
        let at = left_in("p-cancel", window);
        click_at(at, 1, window);
        show(&group, &ended, window);
        let undo = window.debug_bounds("p-undo-tip").expect("undo");
        assert!(undo.contains(&at), "Undo is under the pointer");
        for click_count in [2, 3] {
            click_at(at, click_count, window);
            assert_eq!(*clicks.borrow(), [GroupClick::Cancel], "{click_count}");
        }
        for click_count in [1, 2] {
            click_at(at, click_count, window);
        }
        assert_eq!(
            *clicks.borrow(),
            [GroupClick::Cancel, GroupClick::Undo, GroupClick::Undo]
        );
    }

    fn click(window: &mut VisualTestContext, selector: &'static str) {
        let at = window.debug_bounds(selector).expect(selector).center();
        window.simulate_click(at, Modifiers::none());
        window.run_until_parked();
    }

    #[gpui::test]
    fn two_of_three_actions_fit_and_more_translate_and_undo_are_drawn_and_send_their_clicks(
        cx: &mut TestAppContext,
    ) {
        let actions = actions();
        let row = Row {
            actions: &actions,
            translate: true,
            model: true,
            at_work: None,
            busy_elsewhere: false,
            undo: Some(None),
        };
        let left = left(&row, true, 2);
        assert!(matches!(
            left,
            Left::Actions {
                shown: 2,
                more: true,
                translate: true,
                enabled: true,
                undo: Some(UndoButton { enabled: true, .. }),
            }
        ));
        let (window, clicks) = drawn(cx, left);
        for selector in [
            "p-a-tip",
            "p-b-tip",
            "p-more",
            "p-translate-tip",
            "p-undo-tip",
        ] {
            assert!(window.debug_bounds(selector).is_some(), "{selector}");
        }
        assert!(window.debug_bounds("p-c-tip").is_none(), "in More");
        click(window, "p-b-tip");
        click(window, "p-undo-tip");
        assert_eq!(
            *clicks.borrow(),
            [GroupClick::Run("b".into()), GroupClick::Undo]
        );
    }

    #[gpui::test]
    fn while_an_action_runs_one_cancel_button_sends_cancel(cx: &mut TestAppContext) {
        let running = Left::Running {
            action: Label::Plain("A".into()),
            cancelling: false,
        };
        let (window, clicks) = drawn(cx, running);
        for selector in ["p-a-tip", "p-more", "p-translate-tip", "p-undo-tip"] {
            assert!(window.debug_bounds(selector).is_none(), "{selector}");
        }
        click(window, "p-cancel");
        assert_eq!(*clicks.borrow(), [GroupClick::Cancel]);
    }

    #[gpui::test]
    fn a_cancel_button_while_cancelling_takes_no_click(cx: &mut TestAppContext) {
        let cancelling = Left::Running {
            action: Label::Plain("A".into()),
            cancelling: true,
        };
        let (window, clicks) = drawn(cx, cancelling);
        click(window, "p-cancel");
        assert!(clicks.borrow().is_empty());
    }

    #[gpui::test]
    fn an_empty_group_draws_nothing(cx: &mut TestAppContext) {
        let (window, _) = drawn(cx, Left::Empty);
        for selector in [
            "p-a-tip",
            "p-more",
            "p-translate-tip",
            "p-undo-tip",
            "p-cancel",
        ] {
            assert!(window.debug_bounds(selector).is_none(), "{selector}");
        }
    }
}
