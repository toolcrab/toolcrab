//! The per-app lists of the clipboard's settings page, one component for both: the app rules
//! and the copy-on-select apps. Each row has the app's icon, name and id, its rule's select and
//! a remove button; "Add app…" adds a running app.

use std::collections::BTreeMap;
use std::rc::Rc;

use gpui::prelude::*;
use gpui::{Anchor, App, ObjectFit, PromptLevel, SharedString, Window, div, img, px};
use gpui_component::button::Button;
use gpui_component::menu::PopupMenuItem;
use gpui_component::{ActiveTheme, Sizable, h_flex, v_flex};
use toolcrab_ui::clicks::{MenuOnFirstClick, OnFirstClick};
use toolcrab_ui::{icon_button, t, tokens};

use super::apps_logic::{
    add_choices, added_rule, confirm_buttons, confirm_text, confirm_title, empty_rules_text,
    empty_select_text, needs_confirm, no_apps_text, rule_choices, rule_label, select_rule_choices,
    select_rule_label,
};
use super::contract::ClipboardUi;
use crate::ClipboardHandle;
use crate::service::{AppRule, SelectAppRule};
use toolcrab_platform::AppId;

/// Gives the app (with its shown name) a rule, or removes it (`None`).
type SetRule<R> = Rc<dyn Fn(&AppId, &str, Option<R>, &mut Window, &mut App)>;

/// One per-app list as the page draws it.
struct Table<R> {
    /// The start of its element ids.
    id: &'static str,
    rules: BTreeMap<AppId, R>,
    choices: Vec<(R, String)>,
    label: fn(R) -> String,
    /// Shown while `rules` is empty.
    empty: String,
    /// The remove button's tooltip for the app named so.
    remove_tooltip: fn(&str) -> String,
    /// The rule "Add app…" gives.
    added: fn(&AppId) -> R,
    set: SetRule<R>,
}

pub fn rules_list(cx: &App) -> impl IntoElement + use<> {
    let handle = handle(cx);
    let set = handle.clone();
    table(
        Table {
            id: "rule",
            rules: handle.app_rules(),
            choices: rule_choices().to_vec(),
            label: rule_label,
            empty: empty_rules_text(),
            remove_tooltip: remove_rule_tooltip,
            added: added_rule,
            set: Rc::new(move |app, name, rule, window, cx| match rule {
                Some(rule) => set_rule(&set, app, name, rule, window, cx),
                None => set.set_app_rule(app, None),
            }),
        },
        cx,
    )
}

pub fn select_apps_list(cx: &App) -> impl IntoElement + use<> {
    let handle = handle(cx);
    let set = handle.clone();
    table(
        Table {
            id: "select",
            rules: handle.select_app_rules(),
            choices: select_rule_choices().to_vec(),
            label: select_rule_label,
            empty: empty_select_text(),
            remove_tooltip: remove_select_tooltip,
            added: |_| SelectAppRule::Everywhere,
            set: Rc::new(move |app, _, rule, _, _| set.set_select_app_rule(app, rule)),
        },
        cx,
    )
}

fn handle(cx: &App) -> ClipboardHandle {
    cx.global::<ClipboardUi>().0.read(cx).handle().clone()
}

fn table<R: Copy + PartialEq + 'static>(table: Table<R>, cx: &App) -> impl IntoElement + use<R> {
    let model = cx.global::<ClipboardUi>().0.clone();
    let muted = cx.theme().muted_foreground;
    let id = table.id;
    let rows: Vec<_> = table
        .rules
        .iter()
        .map(|(app, rule)| {
            let rule = *rule;
            let look = model.read(cx).app_look(app);
            let icon = match look.icon {
                Some(icon) => img(icon)
                    .size(px(tokens::APP_ICON))
                    .flex_none()
                    .object_fit(ObjectFit::Contain)
                    .into_any_element(),
                None => div()
                    .size(px(tokens::APP_ICON))
                    .flex_none()
                    .into_any_element(),
            };
            let (remove, removed) = (table.set.clone(), app.clone());
            let removed_name = look.name.to_string();
            let remove_id = SharedString::from(format!("{id}-remove-{app}"));
            let selector = remove_id.to_string();
            let (choose, choices) = (table.set.clone(), table.choices.clone());
            let (chosen_app, chosen_name) = (app.clone(), look.name.to_string());
            let select_id = SharedString::from(format!("{id}-select-{app}"));
            let select_selector = select_id.to_string();
            let select = Button::new(select_id)
                .label((table.label)(rule))
                .small()
                .debug_selector(move || select_selector)
                .menu_on_first_click(Anchor::TopLeft, move |menu, _, _| {
                    choices.iter().fold(menu, |menu, (choice, label)| {
                        let (set, app, name, choice) = (
                            choose.clone(),
                            chosen_app.clone(),
                            chosen_name.clone(),
                            *choice,
                        );
                        menu.item(
                            PopupMenuItem::new(label.clone())
                                .checked(choice == rule)
                                .on_first_click(move |_, window, cx| {
                                    set(&app, &name, Some(choice), window, cx)
                                }),
                        )
                    })
                });
            h_flex()
                .gap_2()
                .items_center()
                .child(icon)
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(div().text_sm().truncate().child(look.name.clone()))
                        .child(
                            div()
                                .text_xs()
                                .text_color(muted)
                                .truncate()
                                .child(app.to_string()),
                        ),
                )
                .child(select)
                .child(
                    icon_button(
                        remove_id,
                        gpui_component::IconName::Close,
                        (table.remove_tooltip)(&look.name),
                    )
                    .debug_selector(move || selector)
                    .on_first_click(move |_, window, cx| {
                        remove(&removed, &removed_name, None, window, cx)
                    }),
                )
        })
        .collect();
    let (add, ruled, added) = (table.set.clone(), table.rules.clone(), table.added);
    let add_button = Button::new(SharedString::from(format!("clipboard-add-{id}-app")))
        .label(t!("settings.clipboard.add_app"))
        .small()
        .menu_on_first_click(Anchor::TopLeft, move |menu, _, _| {
            let running = toolcrab_platform::running_apps()
                .into_iter()
                .filter_map(|app| Some((app.app_id?, app.name)))
                .collect();
            let choices = add_choices(running, &ruled);
            if choices.is_empty() {
                return menu.item(PopupMenuItem::new(no_apps_text()).disabled(true));
            }
            let menu = menu.max_h(px(320.0)).scrollable(true);
            choices.into_iter().fold(menu, |menu, (app, name)| {
                let set = add.clone();
                let rule = added(&app);
                let item = PopupMenuItem::new(name.clone());
                let item = item
                    .on_first_click(move |_, window, cx| set(&app, &name, Some(rule), window, cx));
                menu.item(item)
            })
        });
    v_flex()
        .w_full()
        .gap_2()
        .when(rows.is_empty(), |this| {
            this.child(div().text_sm().text_color(muted).child(table.empty))
        })
        .children(rows)
        .child(h_flex().child(add_button))
}

/// Gives `app` the rule `rule`; "Never save" for a protected app is confirmed first.
fn set_rule(
    handle: &ClipboardHandle,
    app: &AppId,
    name: &str,
    rule: AppRule,
    window: &mut Window,
    cx: &mut App,
) {
    if !needs_confirm(app, rule) {
        handle.set_app_rule(app, Some(rule));
        return;
    }
    let buttons = confirm_buttons();
    let answers = [buttons[1].as_str(), buttons[0].as_str()];
    let answer = window.prompt(
        PromptLevel::Warning,
        &confirm_title(name),
        Some(&confirm_text(name)),
        &answers,
        cx,
    );
    let (handle, app) = (handle.clone(), app.clone());
    cx.spawn(async move |_| {
        if answer.await == Ok(0) {
            handle.set_app_rule(&app, Some(AppRule::Never));
        }
    })
    .detach();
}

fn remove_rule_tooltip(name: &str) -> String {
    t!("settings.clipboard.remove_rule", app = name)
}

fn remove_select_tooltip(name: &str) -> String {
    t!("settings.clipboard.select_remove", app = name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Context, TestAppContext, VisualTestContext};

    use super::super::ClipboardModel;
    use super::super::tests::click_at;

    /// Both lists of the page, one under the other.
    struct Lists;

    impl Render for Lists {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            v_flex()
                .size_full()
                .child(rules_list(cx))
                .child(select_apps_list(cx))
        }
    }

    #[gpui::test]
    fn a_double_click_on_remove_removes_one_apps_rule(cx: &mut TestAppContext) {
        let handle = crate::ClipboardFeature::default().clipboard_handle();
        for app in ["com.a", "com.b", "com.c"] {
            handle.set_app_rule(&AppId::from(app), Some(AppRule::Passwords));
            handle.set_select_app_rule(&AppId::from(app), Some(SelectAppRule::Everywhere));
        }
        cx.update(|cx| {
            gpui_component::init(cx);
            let model = ClipboardModel::new(handle.clone(), cx);
            cx.set_global(ClipboardUi(model));
        });
        let (_, cx) = cx.add_window_view(|_, _| Lists);
        let left = || (handle.app_rules().len(), handle.select_app_rules().len());
        let place = |selector: &'static str, cx: &mut VisualTestContext| {
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
            cx.debug_bounds(selector).expect(selector)
        };
        for (first, next, one, two) in [
            ("rule-remove-com.a", "rule-remove-com.b", (2, 3), (1, 3)),
            ("select-remove-com.a", "select-remove-com.b", (1, 2), (1, 1)),
        ] {
            let position = place(first, cx).center();
            for click_count in [1, 2, 3] {
                click_at(position, click_count, cx);
                assert_eq!(left(), one, "{first} {click_count}");
                assert!(place(next, cx).contains(&position), "the next app's button");
            }
            click_at(position, 1, cx);
            assert_eq!(left(), two, "{first}");
        }
    }

    #[gpui::test]
    fn a_rule_of_the_menu_is_chosen_by_a_first_click_only(cx: &mut TestAppContext) {
        let handle = crate::ClipboardFeature::default().clipboard_handle();
        let app = AppId::from("com.a");
        let [first, .., last] = select_rule_choices().map(|(rule, _)| rule);
        handle.set_select_app_rule(&app, Some(last));
        cx.update(|cx| {
            gpui_component::init(cx);
            let model = ClipboardModel::new(handle.clone(), cx);
            cx.set_global(ClipboardUi(model));
        });
        let (_, cx) = cx.add_window_view(|_, _| Lists);
        cx.run_until_parked();
        for (click_count, expected) in [(2, last), (3, last), (1, first)] {
            let button = cx.debug_bounds("select-select-com.a").unwrap();
            click_at(button.center(), 1, cx);
            let first_item = gpui::point(button.left() + px(20.), button.bottom() + px(20.));
            click_at(first_item, click_count, cx);
            assert_eq!(
                handle.select_app_rules()[&app],
                expected,
                "click {click_count}"
            );
            cx.simulate_keystrokes("escape");
            cx.run_until_parked();
        }
    }

    #[gpui::test]
    fn a_double_click_on_a_rule_leaves_its_menu_open(cx: &mut TestAppContext) {
        let handle = crate::ClipboardFeature::default().clipboard_handle();
        let app = AppId::from("com.a");
        let [first, .., last] = select_rule_choices().map(|(rule, _)| rule);
        handle.set_select_app_rule(&app, Some(last));
        cx.update(|cx| {
            gpui_component::init(cx);
            let model = ClipboardModel::new(handle.clone(), cx);
            cx.set_global(ClipboardUi(model));
        });
        let (_, cx) = cx.add_window_view(|_, _| Lists);
        cx.run_until_parked();
        let button = cx.debug_bounds("select-select-com.a").unwrap();
        for click_count in [1, 2] {
            click_at(button.center(), click_count, cx);
        }
        let first_item = gpui::point(button.left() + px(20.), button.bottom() + px(20.));
        click_at(first_item, 1, cx);
        assert_eq!(handle.select_app_rules()[&app], first, "the menu was open");
    }

    #[test]
    fn the_remove_tooltip_names_the_app_whatever_its_name() {
        assert_eq!(
            remove_rule_tooltip("1Password"),
            "Save copies from 1Password again"
        );
        assert_eq!(remove_rule_tooltip(""), "Save copies from  again");
        let long = "A".repeat(300);
        assert_eq!(
            remove_rule_tooltip(&long),
            format!("Save copies from {long} again")
        );
        assert_eq!(
            remove_rule_tooltip("%{app}"),
            "Save copies from %{app} again",
            "a name that looks like a placeholder stays as it is"
        );
    }
}
