//! The app-rules list of the clipboard's settings page: the apps with a rule (icon, name,
//! app id, the rule's select, a remove button) and "Add app…".

use gpui::prelude::*;
use gpui::{App, ObjectFit, PromptLevel, SharedString, Window, div, img, px};
use gpui_component::button::Button;
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
use gpui_component::{ActiveTheme, Sizable, h_flex, v_flex};
use toolcrab_ui::{icon_button, t, tokens};

use super::apps_logic::{
    add_choices, added_rule, confirm_buttons, confirm_text, confirm_title, empty_rules_text,
    needs_confirm, no_apps_text, rule_choices, rule_label,
};
use super::contract::ClipboardUi;
use crate::ClipboardHandle;
use crate::service::AppRule;
use toolcrab_platform::AppId;

/// The list as the page's `app-rules` control draws it, from the app's `ClipboardUi`.
pub fn rules_list(cx: &App) -> impl IntoElement + use<> {
    let model = cx.global::<ClipboardUi>().0.clone();
    let handle = model.read(cx).handle().clone();
    let rules = handle.app_rules();
    let muted = cx.theme().muted_foreground;
    let rows: Vec<_> = rules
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
            let remove = handle.clone();
            let removed = app.clone();
            let choose = handle.clone();
            let (chosen_app, chosen_name) = (app.clone(), look.name.to_string());
            let select = Button::new(SharedString::from(format!("rule-select-{app}")))
                .label(rule_label(rule))
                .small()
                .dropdown_menu(move |menu, _, _| {
                    rule_choices()
                        .into_iter()
                        .fold(menu, |menu, (choice, label)| {
                            let (handle, app, name) =
                                (choose.clone(), chosen_app.clone(), chosen_name.clone());
                            menu.item(PopupMenuItem::new(label).checked(choice == rule).on_click(
                                move |_, window, cx| {
                                    set_rule(&handle, &app, &name, choice, window, cx)
                                },
                            ))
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
                        SharedString::from(format!("never-remove-{app}")),
                        gpui_component::IconName::Close,
                        remove_rule_tooltip(&look.name),
                    )
                    .on_click(move |_, _, _| remove.set_app_rule(&removed, None)),
                )
        })
        .collect();
    let add = handle.clone();
    let add_button = Button::new("clipboard-add-app")
        .label(t!("settings.clipboard.add_app"))
        .small()
        .dropdown_menu(move |menu, _, _| {
            let running = toolcrab_platform::running_apps()
                .into_iter()
                .filter_map(|app| Some((app.app_id?, app.name)))
                .collect();
            let choices = add_choices(running, &add.app_rules());
            if choices.is_empty() {
                return menu.item(PopupMenuItem::new(no_apps_text()).disabled(true));
            }
            let menu = menu.max_h(px(320.0)).scrollable(true);
            choices.into_iter().fold(menu, |menu, (app, name)| {
                let handle = add.clone();
                menu.item(
                    PopupMenuItem::new(name.clone()).on_click(move |_, window, cx| {
                        set_rule(&handle, &app, &name, added_rule(&app), window, cx)
                    }),
                )
            })
        });
    v_flex()
        .w_full()
        .gap_2()
        .when(rows.is_empty(), |this| {
            this.child(div().text_sm().text_color(muted).child(empty_rules_text()))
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

/// The tooltip of the button that removes the rule of the app named `name`.
fn remove_rule_tooltip(name: &str) -> String {
    t!("settings.clipboard.remove_rule", app = name)
}

#[cfg(test)]
mod tests {
    use super::*;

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
