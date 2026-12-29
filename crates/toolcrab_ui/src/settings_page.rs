//! A settings page as data ([`PageSpec`]: groups of controls, each bound to a registry setting)
//! and the one renderer that turns it into gpui-component's `SettingPage`. Every control but a
//! [`Control::Custom`] writes through [`host::store`], so a change is checked, stored and applied
//! like `settings.set`.

use std::rc::Rc;

use gpui::prelude::*;
use gpui::{Anchor, AnyElement, App, Axis, Pixels, SharedString, Styled, Window, div, px};
use gpui_component::button::Button;
use gpui_component::checkbox::Checkbox;
use gpui_component::label::Label;
use gpui_component::menu::PopupMenuItem;
use gpui_component::setting::{
    NumberFieldOptions, RenderOptions, SettingField, SettingGroup, SettingItem, SettingPage,
};
use gpui_component::switch::Switch;
use gpui_component::{ActiveTheme, Disableable, Sizable, StyledExt, v_flex};
use serde_json::{Value, json};
use toolcrab_core::Settings;
use toolcrab_platform::{Capabilities, Capability};

use crate::clicks::{MenuOnFirstClick, OnFirstClick};
use crate::scroll::RevealingRows;
use crate::{Lucide, host, t, tokens};

/// Content width at or below which every row is stacked; mirrors gpui-component's private
/// `STACKED_LAYOUT_MAX_WIDTH`, which it does not expose.
pub const STACKED_MAX_W: Pixels = px(480.);

/// Widest control in a horizontal row: past [`STACKED_MAX_W`] the row is at least 448 px
/// (page padding 2 × 16), the title column may take 60 % of it, the gap is 12 px.
pub const FIELD_MAX_W: Pixels = px(167.);

/// The row layout gpui-component picks for a settings page `content_width` wide.
pub fn row_layout(content_width: Pixels) -> Axis {
    if content_width <= STACKED_MAX_W {
        Axis::Vertical
    } else {
        Axis::Horizontal
    }
}

/// Caps a control at [`FIELD_MAX_W`] in a horizontal row; a stacked row keeps its full width.
pub fn capped<E: Styled>(element: E, layout: Axis) -> E {
    match layout {
        Axis::Horizontal => element.max_w(FIELD_MAX_W),
        Axis::Vertical => element,
    }
}

/// What a page asks the paste permission for; it picks the text that says why.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermissionNeed {
    Paste,
    /// Finding the caret (Accessibility on macOS).
    Caret,
    PasteAndCaret,
    /// Reading the selected text for copy on select (Accessibility on macOS).
    Selection,
}

impl PermissionNeed {
    /// The need of a page that pastes for the user (`paste`) and finds the caret with the
    /// permission (`caret`); `None` when it needs no permission row.
    pub fn of(paste: bool, caret: bool) -> Option<Self> {
        match (paste, caret) {
            (true, true) => Some(Self::PasteAndCaret),
            (true, false) => Some(Self::Paste),
            (false, true) => Some(Self::Caret),
            (false, false) => None,
        }
    }

    /// The key of the text that says why the permission is needed.
    pub fn why_key(self) -> &'static str {
        match self {
            Self::Paste => crate::key!("settings.clipboard.accessibility_why"),
            Self::Caret => crate::key!("settings.clipboard.accessibility_why_caret"),
            Self::PasteAndCaret => crate::key!("settings.clipboard.accessibility_why_both"),
            Self::Selection => crate::key!("settings.clipboard.accessibility_why_select"),
        }
    }
}

/// The paste permission (Accessibility on macOS, the Remote Desktop portal on Linux): "allowed",
/// or why `need` needs it with a button that asks the system.
pub fn paste_permission(need: PermissionNeed) -> Control {
    Control::custom("accessibility", move |options, _, cx| {
        if toolcrab_platform::accessibility_granted() {
            return div()
                .text_xs()
                .child(t!("settings.clipboard.accessibility_allowed"))
                .into_any_element();
        }
        capped(v_flex(), options.layout())
            .gap_1()
            .items_end()
            .child(div().text_xs().child(t!(need.why_key())))
            .children(
                crate::permission::accessibility_hint(cx).map(|hint| div().text_xs().child(hint)),
            )
            .child(
                capped(Button::new("allow-accessibility"), options.layout())
                    .label(t!("settings.clipboard.allow_accessibility"))
                    .small()
                    .tooltip(crate::tooltip::text(t!(
                        "settings.clipboard.allow_accessibility_tooltip"
                    )))
                    .on_first_click(|_, _, cx| {
                        crate::permission::ask(crate::permission::Asked::Accessibility, cx);
                    }),
            )
            .into_any_element()
    })
}

/// The label of registry setting `name` (`section.key`, or `theme`) in the user's language.
/// Its English is the registry's label, which `settings.list` prints; a test keeps them equal.
pub fn setting_label(name: &str) -> String {
    t!(&format!("settings.specs.{name}.label"))
}

/// The registry description of setting `name` in the user's language (only for settings
/// whose description the window shows).
pub fn setting_description(name: &str) -> String {
    t!(&format!("settings.specs.{name}.description"))
}

/// "Takes effect …" for setting `name` whose change does not apply at once, in the user's
/// language; its English is built from the registry's `restart`.
pub fn setting_restart(name: &str) -> String {
    t!(&format!("settings.specs.{name}.restart"))
}

/// The Per-app audio module's id: the module that lowers other apps.
pub const AUDIO_MODULE: &str = "audio";

/// A feature's rows that lower other apps: its `switch` setting (`duck_others`, read with
/// `read`) and, while it holds a `level`, its `percent` setting (`duck_percent`). None while
/// the Per-app audio module, which lowers them, is off; each row needs
/// [`Capability::PerAppVolume`].
pub fn duck_rows(
    settings: &Settings,
    switch: &'static str,
    percent: &'static str,
    level: Option<f32>,
    read: impl Fn(&App) -> bool + 'static,
    description: Text,
) -> Vec<Row> {
    if !settings.feature_enabled(AUDIO_MODULE) {
        return Vec::new();
    }
    let mut rows = vec![
        Row::new(Text::SettingLabel(switch), Control::switch(switch, read))
            .description(description)
            .needs(Some(Capability::PerAppVolume)),
    ];
    if let Some(level) = level {
        let choice = Control::integers(
            percent,
            toolcrab_core::duck::DUCK_PERCENT_CHOICES,
            (level * 100.0).round() as i64,
            duck_label,
        );
        rows.push(
            Row::new(Text::SettingLabel(percent), choice).needs(Some(Capability::PerAppVolume)),
        );
    }
    rows
}

fn duck_label(percent: i64) -> String {
    if percent == 0 {
        t!("settings.duck_silent")
    } else {
        t!("format.percent", value = percent)
    }
}

/// A text of the page, looked up when the page is built.
#[derive(Debug, Clone, PartialEq)]
pub enum Text {
    /// A key of the locale files ([`key!`](crate::key)).
    Key(&'static str),
    /// The label of a registry setting ([`setting_label`]).
    SettingLabel(&'static str),
    /// The description of a registry setting ([`setting_description`]).
    SettingDescription(&'static str),
    /// Already in the user's language.
    Plain(String),
}

impl Text {
    pub fn text(&self) -> String {
        match self {
            Text::Key(key) => t!(key),
            Text::SettingLabel(name) => setting_label(name),
            Text::SettingDescription(name) => setting_description(name),
            Text::Plain(text) => text.clone(),
        }
    }

    fn describe(&self) -> Value {
        match self {
            Text::Key(key) => json!({ "key": key, "en": self.text() }),
            Text::SettingLabel(name) => json!({ "setting_label": name, "en": self.text() }),
            Text::SettingDescription(name) => {
                json!({ "setting_description": name, "en": self.text() })
            }
            Text::Plain(text) => json!({ "plain": text }),
        }
    }
}

pub type ReadBool = Rc<dyn Fn(&App) -> bool>;
pub type ReadText = Rc<dyn Fn(&App) -> SharedString>;
pub type ReadNumber = Rc<dyn Fn(&App) -> f64>;
/// The value to store for a new bool, number or text; [`WriteChoice`] may store nothing.
pub type WriteBool = Rc<dyn Fn(bool, &App) -> Value>;
pub type WriteNumber = Rc<dyn Fn(f64, &App) -> Value>;
pub type WriteText = Rc<dyn Fn(&str, &App) -> Value>;
pub type WriteChoice = Rc<dyn Fn(&str, &App) -> Option<Value>>;
/// Builds a page's groups from the current settings and the session's capabilities.
pub type Groups = Rc<dyn Fn(&Settings, &Capabilities) -> Vec<Group>>;
/// Draws a control the declared kinds cannot express (a read-only text, a button, a list).
pub type Draw = Rc<dyn Fn(&RenderOptions, &mut Window, &mut App) -> AnyElement>;
/// A text read at each draw, already in the user's language.
pub type ReadDescription = Rc<dyn Fn(&App) -> String>;

/// A control and the registry setting it writes (`section.key`). Each `write` gives the value
/// to store; `None` stores nothing.
#[derive(Clone)]
pub enum Control {
    Switch {
        setting: &'static str,
        read: ReadBool,
        write: WriteBool,
    },
    Checkbox {
        setting: &'static str,
        read: ReadBool,
        write: WriteBool,
    },
    /// A dropdown of `(value, label)`; capped in a horizontal row.
    Dropdown {
        setting: &'static str,
        options: Vec<(SharedString, SharedString)>,
        read: ReadText,
        write: WriteChoice,
    },
    Number {
        setting: &'static str,
        min: f64,
        max: f64,
        step: f64,
        read: ReadNumber,
        write: WriteNumber,
    },
    /// A text field; capped in a horizontal row.
    Input {
        setting: &'static str,
        read: ReadText,
        write: WriteText,
    },
    /// Drawn by the feature; `kind` names it in the golden file. `note`, already in the user's
    /// language, is shown as a line under the row's description. `description`, when set, is
    /// shown in place of the row's own (which the golden file and the search keep).
    Custom {
        kind: &'static str,
        draw: Draw,
        note: Option<String>,
        description: Option<ReadDescription>,
    },
}

impl Control {
    /// A switch that stores what it shows.
    pub fn switch(setting: &'static str, read: impl Fn(&App) -> bool + 'static) -> Self {
        Control::Switch {
            setting,
            read: Rc::new(read),
            write: Rc::new(|on, _| json!(on)),
        }
    }

    /// A dropdown that stores the chosen value as text.
    pub fn words(
        setting: &'static str,
        options: Vec<(SharedString, SharedString)>,
        read: impl Fn(&App) -> SharedString + 'static,
    ) -> Self {
        Control::Dropdown {
            setting,
            options,
            read: Rc::new(read),
            write: Rc::new(|value, _| Some(json!(value))),
        }
    }

    /// A dropdown of whole numbers that stores the chosen one as a number: `choices`, with
    /// `current` (the value in use) put among them in order when it is none of them, each shown
    /// as `label` gives it.
    pub fn integers<L: Into<SharedString>>(
        setting: &'static str,
        choices: impl IntoIterator<Item = i64>,
        current: i64,
        label: impl Fn(i64) -> L,
    ) -> Self {
        let mut values: Vec<i64> = choices.into_iter().collect();
        if !values.contains(&current) {
            values.push(current);
            values.sort_unstable();
        }
        let shown = SharedString::from(current.to_string());
        Control::Dropdown {
            setting,
            options: values
                .into_iter()
                .map(|value| (SharedString::from(value.to_string()), label(value).into()))
                .collect(),
            read: Rc::new(move |_| shown.clone()),
            write: Rc::new(|value, _| value.parse::<i64>().ok().map(|number| json!(number))),
        }
    }

    pub fn custom(
        kind: &'static str,
        draw: impl Fn(&RenderOptions, &mut Window, &mut App) -> AnyElement + 'static,
    ) -> Self {
        Control::Custom {
            kind,
            draw: Rc::new(draw),
            note: None,
            description: None,
        }
    }

    /// A custom control with `note` under the row's description; other controls are kept as
    /// they are.
    pub fn note(mut self, note: Option<String>) -> Self {
        if let Control::Custom { note: slot, .. } = &mut self {
            *slot = note;
        }
        self
    }

    /// A custom control whose row shows `description` as it reads at each draw in place of the
    /// row's own; other controls are kept as they are.
    pub fn live_description(mut self, description: impl Fn(&App) -> String + 'static) -> Self {
        if let Control::Custom {
            description: slot, ..
        } = &mut self
        {
            *slot = Some(Rc::new(description));
        }
        self
    }

    fn describe(&self) -> Value {
        match self {
            Control::Switch { setting, .. } => json!({ "kind": "switch", "setting": setting }),
            Control::Checkbox { setting, .. } => json!({ "kind": "checkbox", "setting": setting }),
            Control::Dropdown {
                setting, options, ..
            } => json!({
                "kind": "dropdown",
                "setting": setting,
                "options": options
                    .iter()
                    .map(|(value, label)| [value.to_string(), label.to_string()])
                    .collect::<Vec<_>>(),
            }),
            Control::Number {
                setting,
                min,
                max,
                step,
                ..
            } => json!({
                "kind": "number",
                "setting": setting,
                "min": min,
                "max": max,
                "step": step,
            }),
            Control::Input { setting, .. } => json!({ "kind": "input", "setting": setting }),
            Control::Custom {
                kind, note: None, ..
            } => json!({ "kind": "custom", "custom": kind }),
            Control::Custom {
                kind,
                note: Some(note),
                ..
            } => json!({ "kind": "custom", "custom": kind, "note": note }),
        }
    }
}

/// One row: its label, an optional description under it, the control; `vertical` stacks it
/// whatever the width. A row that `needs` a capability the session lacks is not shown.
#[derive(Clone)]
pub struct Row {
    pub label: Text,
    pub description: Option<Text>,
    pub control: Control,
    pub vertical: bool,
    pub needs: Option<Capability>,
}

impl Row {
    pub fn new(label: Text, control: Control) -> Self {
        Self {
            label,
            description: None,
            control,
            vertical: false,
            needs: None,
        }
    }

    /// Shown only where the session offers `capability` (beyond what its page needs).
    pub fn needs(mut self, capability: Option<Capability>) -> Self {
        self.needs = capability;
        self
    }

    pub fn description(mut self, description: Text) -> Self {
        self.description = Some(description);
        self
    }

    /// The registry setting (`section.key`) the row edits: its control's, else the one its
    /// label names; `None` for a row of no setting.
    pub fn setting(&self) -> Option<&'static str> {
        match (&self.control, &self.label) {
            (
                Control::Switch { setting, .. }
                | Control::Checkbox { setting, .. }
                | Control::Dropdown { setting, .. }
                | Control::Number { setting, .. }
                | Control::Input { setting, .. },
                _,
            ) => Some(setting),
            (Control::Custom { .. }, Text::SettingLabel(name)) => Some(name),
            (Control::Custom { .. }, _) => None,
        }
    }

    /// The row for the golden file, with what it needs.
    pub fn describe(&self) -> Value {
        json!({
            "label": self.label.describe(),
            "description": self.description.as_ref().map(Text::describe),
            "control": self.control.describe(),
            "vertical": self.vertical,
            "needs": self.needs.map(Capability::name),
        })
    }

    pub fn vertical(mut self) -> Self {
        self.vertical = true;
        self
    }
}

#[derive(Clone, Default)]
pub struct Group {
    pub title: Option<Text>,
    pub description: Option<Text>,
    pub rows: Vec<Row>,
}

impl Group {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn title(mut self, title: Text) -> Self {
        self.title = Some(title);
        self
    }

    pub fn row(mut self, row: Row) -> Self {
        self.rows.push(row);
        self
    }

    pub fn rows(mut self, rows: impl IntoIterator<Item = Row>) -> Self {
        self.rows.extend(rows);
        self
    }
}

/// The groups as shown with `capabilities`: without the rows it does not offer, a row offered
/// with a limit saying it after its description, and without a group left with no row.
pub fn offered(groups: Vec<Group>, capabilities: &Capabilities) -> Vec<Group> {
    groups
        .into_iter()
        .filter_map(|mut group| {
            group.rows.retain(|row| capabilities.offers(row.needs));
            for row in &mut group.rows {
                if let Some(limit) = row.needs.and_then(|need| capabilities.get(need).limit()) {
                    let text = match &row.description {
                        Some(description) => format!("{} {}", description.text(), t!(limit)),
                        None => t!(limit),
                    };
                    row.description = Some(Text::Plain(text));
                }
            }
            (!group.rows.is_empty()).then_some(group)
        })
        .collect()
}

/// A page of the Settings window. `groups` reads the settings it depends on (a row that shows
/// only while another setting is on).
#[derive(Clone)]
pub struct PageSpec {
    /// Its word for commands (`window.open --page`): a feature's page uses the feature id.
    pub id: &'static str,
    /// The key of its name in the sidebar.
    pub label_key: &'static str,
    pub icon: Lucide,
    /// Its place in the sidebar among the feature pages (lower first).
    pub rank: u32,
    pub groups: Groups,
}

impl PageSpec {
    pub fn label(&self) -> String {
        t!(self.label_key)
    }

    /// The groups shown with `settings` and `capabilities` ([`offered`]); none: the page is
    /// not listed.
    pub fn offered(&self, settings: &Settings, capabilities: &Capabilities) -> Vec<Group> {
        offered((self.groups)(settings, capabilities), capabilities)
    }

    /// The page as gpui-component draws it, its controls capped for `layout`.
    pub fn render(
        &self,
        layout: Axis,
        settings: &Settings,
        capabilities: &Capabilities,
    ) -> SettingPage {
        let rows = RevealingRows::default();
        self.offered(settings, capabilities)
            .into_iter()
            .fold(SettingPage::new(self.label()), |page, group| {
                page.group(render_group(group, layout, &rows))
            })
    }

    /// What the page shows with `settings` where every capability is offered, with what each
    /// row needs, for the golden file.
    pub fn describe(&self, settings: &Settings) -> Value {
        let groups: Vec<Value> = (self.groups)(settings, &Capabilities::ALL)
            .iter()
            .map(|group| {
                json!({
                    "title": group.title.as_ref().map(Text::describe),
                    "description": group.description.as_ref().map(Text::describe),
                    "rows": group.rows.iter().map(Row::describe).collect::<Vec<_>>(),
                })
            })
            .collect();
        json!({
            "page": self.id,
            "label_key": self.label_key,
            "label": self.label(),
            "icon": format!("{:?}", self.icon),
            "groups": groups,
        })
    }
}

fn render_group(group: Group, layout: Axis, rows: &RevealingRows) -> SettingGroup {
    let mut rendered = SettingGroup::new();
    if let Some(title) = group.title {
        rendered = rendered.title(title.text());
    }
    if let Some(description) = group.description {
        rendered = rendered.description(description.text());
    }
    let items = group.rows.into_iter();
    rendered.items(items.map(|row| render_row(row, layout, rows)))
}

/// The muted text under `row`'s label: its description, then its control's note on a line of
/// its own.
fn shown_description(row: &Row) -> Option<String> {
    let note = match &row.control {
        Control::Custom { note, .. } => note.clone(),
        _ => None,
    };
    with_note(row.description.as_ref().map(Text::text), note)
}

/// `description`, then `note` on a line of its own.
fn with_note(description: Option<String>, note: Option<String>) -> Option<String> {
    match (description, note) {
        (Some(description), Some(note)) => Some(format!("{description}\n{note}")),
        (description, note) => description.or(note),
    }
}

/// A switch that acts on the first click of a row of clicks only, and on Space and Enter. `title`
/// is its accessible name; `store` gets the new value.
///
/// Decision record: `docs/adr/0040-launcher-double-click.md`.
pub fn switch_field(
    title: impl Into<SharedString>,
    read: impl Fn(&App) -> bool + 'static,
    store: impl Fn(bool, &mut App) + 'static,
) -> SettingField<SharedString> {
    let (title, store) = (title.into(), Rc::new(store));
    SettingField::render(move |options, _, cx| {
        let store = store.clone();
        Switch::new("check")
            .accessibility_label(title.clone())
            .checked(read(cx))
            .disabled(options.is_disabled())
            .with_size(options.size())
            .on_first_click(move |on, _, cx| store(*on, cx))
            .debug_selector(|| "switch-field".into())
    })
}

/// As [`switch_field`], a check box.
pub fn checkbox_field(
    title: impl Into<SharedString>,
    read: impl Fn(&App) -> bool + 'static,
    store: impl Fn(bool, &mut App) + 'static,
) -> SettingField<SharedString> {
    let (title, store) = (title.into(), Rc::new(store));
    SettingField::render(move |options, _, cx| {
        let store = store.clone();
        Checkbox::new("check")
            .accessibility_label(title.clone())
            .checked(read(cx))
            .disabled(options.is_disabled())
            .with_size(options.size())
            .on_first_click(move |on, _, cx| store(*on, cx))
            .debug_selector(|| "checkbox-field".into())
    })
}

/// A menu of `options`, `(value, label)`, that opens or closes once for a row of clicks, and on
/// Space and Enter; [`capped`] for `layout`. `title` begins its accessible name; `store` gets the
/// chosen value.
///
/// Decision record: `docs/adr/0141-every-click-handler-says-first-or-each.md`.
fn dropdown_field(
    title: impl Into<SharedString>,
    options: Vec<(SharedString, SharedString)>,
    layout: Axis,
    read: impl Fn(&App) -> SharedString + 'static,
    store: impl Fn(&SharedString, &mut App) + 'static,
) -> SettingField<SharedString> {
    let (title, store) = (title.into(), Rc::new(store));
    SettingField::render(move |row, _, cx| {
        let current = read(cx);
        let shown = options
            .iter()
            .find(|(value, _)| *value == current)
            .map_or_else(|| current.clone(), |(_, label)| label.clone());
        let button = Button::new("btn")
            .when(row.layout() == Axis::Vertical, |this| this.w_full())
            .accessibility_label(format!("{title}: {shown}"))
            .label(shown)
            .dropdown_caret(true)
            .outline()
            .disabled(row.is_disabled())
            .with_size(row.size())
            .debug_selector(|| "dropdown-field".into());
        let (options, store) = (options.clone(), store.clone());
        capped(button, layout).menu_on_first_click(Anchor::TopRight, move |menu, _, _| {
            options.iter().fold(menu, |menu, (value, label)| {
                let line = PopupMenuItem::new(label.clone()).checked(*value == current);
                let (value, store) = (value.clone(), store.clone());
                menu.item(line.on_first_click(move |_, _, cx| store(&value, cx)))
            })
        })
    })
}

fn render_row(row: Row, layout: Axis, rows: &RevealingRows) -> SettingItem {
    let label = row.label.text();
    let description = shown_description(&row);
    let mut item = match row.control {
        Control::Switch {
            setting,
            read,
            write,
        } => {
            let field = switch_field(
                label.clone(),
                move |cx| read(cx),
                move |on, cx| host::store(setting, write(on, cx), cx),
            );
            SettingItem::new(label, field)
        }
        Control::Checkbox {
            setting,
            read,
            write,
        } => {
            let field = checkbox_field(
                label.clone(),
                move |cx| read(cx),
                move |on, cx| host::store(setting, write(on, cx), cx),
            );
            SettingItem::new(label, field)
        }
        Control::Dropdown {
            setting,
            options,
            read,
            write,
        } => {
            let field = dropdown_field(
                label.clone(),
                options,
                layout,
                move |cx| read(cx),
                move |value, cx| {
                    if let Some(value) = write(value, cx) {
                        host::store(setting, value, cx);
                    }
                },
            );
            SettingItem::new(label, field)
        }
        Control::Number {
            setting,
            min,
            max,
            step,
            read,
            write,
        } => SettingItem::new(
            label,
            SettingField::number_input(
                NumberFieldOptions { min, max, step },
                move |cx| read(cx),
                move |number, cx| host::store(setting, write(number, cx), cx),
            ),
        ),
        Control::Input {
            setting,
            read,
            write,
        } => SettingItem::new(
            label,
            capped(
                SettingField::input(
                    move |cx| read(cx),
                    move |text, cx| host::store(setting, write(&text, cx), cx),
                ),
                layout,
            ),
        ),
        Control::Custom {
            draw,
            note,
            description: live,
            ..
        } => {
            let live = live.map(|live| (live, note));
            return custom_row(label, description, live, row.vertical, draw, rows.clone());
        }
    };
    if row.vertical {
        item = item.layout(Axis::Vertical);
    }
    if let Some(description) = description {
        item = item.description(description);
    }
    item
}

/// A row with a custom control, drawn as gpui-component draws an item except that the control
/// keeps its whole width and the text wraps in what is left. gpui-component's text column
/// cannot shrink below its unwrapped line (up to 60 % of the row), so a wide control next to a
/// long description was pushed past the window's edge. Beside the control the text takes at most
/// 60 % of the row. The control goes under the text, at the right edge, when it leaves the text
/// less than [`tokens::ROW_TEXT_MIN_WIDTH`]; the text then takes the whole row. `description` is
/// what the search finds and, without `live` (the control's description with its note), what shows
/// under the label. It is one of `rows`, so the page scrolls to a failure line that appears in the
/// control. Tests find the text by `custom-row-text` and the control by `custom-row-control`.
///
/// Decision record: `docs/adr/0096-section-and-row-layout.md`.
fn custom_row(
    label: String,
    description: Option<String>,
    live: Option<(ReadDescription, Option<String>)>,
    vertical: bool,
    draw: Draw,
    rows: RevealingRows,
) -> SettingItem {
    let keywords: Vec<String> = [Some(label.clone()), description.clone()]
        .into_iter()
        .flatten()
        .collect();
    SettingItem::render(move |options, window, cx| {
        let layout = if vertical || options.layout() == Axis::Vertical {
            Axis::Vertical
        } else {
            Axis::Horizontal
        };
        let horizontal = layout == Axis::Horizontal;
        let field = draw(&options.with_layout(layout), window, cx);
        let shown = match &live {
            Some((live, note)) => with_note(Some(live(cx)), note.clone()),
            None => description.clone(),
        };
        let text = v_flex()
            .debug_selector(|| "custom-row-text".into())
            .map(|this| {
                if horizontal {
                    this.flex_1().min_w(px(tokens::ROW_TEXT_MIN_WIDTH))
                } else {
                    this.w_full()
                }
            })
            .child(Label::new(label.clone()).text_sm())
            .when_some(shown, |this, description| {
                this.child(
                    div()
                        .size_full()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child(description),
                )
            });
        let control = div()
            .debug_selector(|| "custom-row-control".into())
            .flex_none()
            .child(field);
        let row = div().w_full().gap_3();
        let row = if horizontal {
            let control_column = div()
                .flex()
                .flex_none()
                .justify_end()
                .min_w_2_5()
                .ml_neg_3()
                .pl_3()
                .child(control);
            row.h_flex()
                .flex_wrap()
                .items_center()
                .justify_end()
                .child(text)
                .child(control_column)
        } else {
            row.v_flex().child(text).child(control)
        };
        rows.row(SharedString::from(label.clone()), row)
    })
    .keywords(keywords)
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use gpui::{Context, Render, TestAppContext};

    use super::*;
    use crate::i18n::{LANGUAGES, text_in};
    use crate::testing::{click_at, press_key};

    #[test]
    fn the_permission_says_what_it_is_needed_for_and_no_need_has_no_row() {
        let need = |paste, caret| PermissionNeed::of(paste, caret).map(PermissionNeed::why_key);
        assert_eq!(need(false, false), None);
        assert_eq!(
            need(true, false),
            Some("settings.clipboard.accessibility_why")
        );
        assert_eq!(
            need(false, true),
            Some("settings.clipboard.accessibility_why_caret")
        );
        assert_eq!(
            need(true, true),
            Some("settings.clipboard.accessibility_why_both")
        );
        let [paste, caret, both] = [
            PermissionNeed::Paste,
            PermissionNeed::Caret,
            PermissionNeed::PasteAndCaret,
        ]
        .map(|need| text_in("en", need.why_key(), &[]));
        assert!(
            paste.to_lowercase().contains("past") && !paste.contains("caret"),
            "{paste}"
        );
        assert!(
            caret.contains("caret") && !caret.to_lowercase().contains("past"),
            "{caret}"
        );
        assert!(both.contains("caret") && both.contains("Pasting"), "{both}");
        let select = text_in("en", PermissionNeed::Selection.why_key(), &[]);
        assert!(
            select.contains("select") && !select.to_lowercase().contains("past"),
            "{select}"
        );
        for language in LANGUAGES {
            for need in [
                PermissionNeed::Caret,
                PermissionNeed::PasteAndCaret,
                PermissionNeed::Selection,
            ] {
                let key = need.why_key();
                let text = text_in(language.code, key, &[]);
                assert!(
                    !text.is_empty() && text != key,
                    "{key} in {}",
                    language.code
                );
                if language.code != "en" {
                    assert_ne!(text, text_in("en", key, &[]), "{key} in {}", language.code);
                }
            }
        }
    }

    #[test]
    fn a_custom_controls_note_is_a_line_of_its_own_under_the_description() {
        let custom = |note: Option<&str>| {
            Control::custom("hotkey", |_, _, _| gpui::Empty.into_any_element())
                .note(note.map(str::to_string))
        };
        let row = |description: Option<&str>, control: Control| {
            let row = Row::new(Text::Plain("Global hotkey".into()), control);
            match description {
                Some(text) => row.description(Text::Plain(text.into())),
                None => row,
            }
        };
        let shown = |description, control| shown_description(&row(description, control));
        assert_eq!(
            shown(Some("Starts a dictation."), custom(Some("Press Fn + F5."))),
            Some("Starts a dictation.\nPress Fn + F5.".into())
        );
        assert_eq!(
            shown(None, custom(Some("Press Fn + F5."))),
            Some("Press Fn + F5.".into())
        );
        assert_eq!(
            shown(Some("Starts a dictation."), custom(None)),
            Some("Starts a dictation.".into())
        );
        assert_eq!(shown(None, custom(None)), None);
        let switch = Control::switch("dictation.enabled", |_| true).note(Some("ignored".into()));
        assert_eq!(shown(Some("On."), switch), Some("On.".into()));
        assert_eq!(
            custom(Some("Press Fn + F5.")).describe()["note"],
            "Press Fn + F5."
        );
        assert!(custom(None).describe().get("note").is_none());
    }

    #[gpui::test]
    fn a_whole_number_outside_the_choices_is_offered_in_its_place_with_its_unit(
        cx: &mut gpui::TestAppContext,
    ) {
        let choices = [250, 500, 750, 1000, 1200];
        let seconds = |ms: i64| format!("{} s", ms as f64 / 1000.0);
        let offered = |current: i64| {
            let Control::Dropdown {
                options,
                read,
                write,
                ..
            } = Control::integers("island.open_delay_ms", choices, current, seconds)
            else {
                panic!("a dropdown");
            };
            let shown = cx.update(|cx| read(cx));
            assert_eq!(cx.update(|cx| write(&shown, cx)), Some(json!(current)));
            let label = options
                .iter()
                .find(|(value, _)| *value == shown)
                .map(|(_, label)| label.to_string())
                .expect("the value in use is among the options");
            let values: Vec<i64> = options
                .iter()
                .map(|(value, _)| value.parse().unwrap())
                .collect();
            (values, label)
        };
        assert_eq!(
            offered(800),
            (vec![250, 500, 750, 800, 1000, 1200], "0.8 s".into())
        );
        assert_eq!(offered(750), (choices.to_vec(), "0.75 s".into()));
        assert_eq!(offered(250), (choices.to_vec(), "0.25 s".into()));
        assert_eq!(offered(1200), (choices.to_vec(), "1.2 s".into()));
        assert_eq!(
            offered(751),
            (vec![250, 500, 750, 751, 1000, 1200], "0.751 s".into())
        );
        assert_eq!(
            offered(249),
            (vec![249, 250, 500, 750, 1000, 1200], "0.249 s".into())
        );
        assert_eq!(
            offered(1201),
            (vec![250, 500, 750, 1000, 1200, 1201], "1.201 s".into())
        );
    }

    struct OneRow(Control);

    impl Render for OneRow {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let row = Row::new(Text::Plain("Row".into()), self.0.clone());
            let rows = RevealingRows::default();
            let group = render_group(Group::new().row(row), Axis::Horizontal, &rows);
            let page = SettingPage::new("page").group(group);
            div()
                .size_full()
                .child(gpui_component::setting::Settings::new("settings").page(page))
        }
    }

    const SIDEBAR: f32 = 200.0;

    /// A custom row with this label, control and description on a page whose content is this wide.
    struct CustomRow(String, Draw, f32, Option<String>);

    impl Render for CustomRow {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let draw = self.1.clone();
            let control =
                Control::custom("test", move |options, window, cx| draw(options, window, cx));
            let mut row = Row::new(Text::Plain(self.0.clone()), control);
            if let Some(description) = &self.3 {
                row = row.description(Text::Plain(description.clone()));
            }
            let rows = RevealingRows::default();
            let group = render_group(Group::new().row(row), row_layout(px(self.2)), &rows);
            let page = SettingPage::new("page").group(group);
            div().w(px(self.2 + SIDEBAR)).h(px(600.0)).child(
                gpui_component::setting::Settings::new("settings")
                    .sidebar_width(px(SIDEBAR))
                    .page(page),
            )
        }
    }

    /// The bounds of the text and of the control of a [`CustomRow`].
    fn custom_row_at(
        label: &str,
        draw: Draw,
        width: f32,
        cx: &mut TestAppContext,
    ) -> [gpui::Bounds<Pixels>; 2] {
        bounds_of(CustomRow(label.into(), draw, width, None), cx)
    }

    fn bounds_of(row: CustomRow, cx: &mut TestAppContext) -> [gpui::Bounds<Pixels>; 2] {
        let width = row.2;
        let (_, cx) = cx.add_window_view(|_, _| row);
        cx.simulate_resize(gpui::size(px(width + SIDEBAR), px(600.0)));
        cx.run_until_parked();
        ["custom-row-text", "custom-row-control"].map(|name| cx.debug_bounds(name).unwrap())
    }

    /// The control of Dictation's "Model file" row in German after a failed download, with the
    /// button of the advised model.
    fn failed_german_model() -> Draw {
        use crate::attention::Tone;
        use crate::model_block::{ModelView, state_row};
        let text = |key| text_in("de", key, &[]);
        let reason = text("settings.model.failure.network");
        let failed = text_in("de", "settings.model.failed", &[("reason", &reason)]);
        let (retry, advised) = (
            text("settings.model.retry"),
            text("settings.dictation.model_advice_use"),
        );
        Rc::new(move |_, _, cx| {
            let view = ModelView {
                text: failed.clone(),
                fraction: None,
                button: Some((retry.clone(), "test.model_download")),
                alert: Some(Tone::Error),
                shortens: false,
                detail: None,
            };
            let row = gpui_component::h_flex().justify_end();
            let on_button = Rc::new(|_: &'static str, _: &mut App| {});
            state_row(row, view, true, ("model", 0), on_button, None, cx)
                .child(
                    Button::new("advice")
                        .label(advised.clone())
                        .small()
                        .flex_none(),
                )
                .into_any_element()
        })
    }

    #[gpui::test]
    fn a_wide_control_goes_under_a_text_it_leaves_too_little_width(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let label = text_in("de", "settings.dictation.model_state", &[]);
        let mut edge = None;
        for (width, under) in [(481.0, true), (485.0, true), (486.0, false), (580.0, false)] {
            let [text, control] = custom_row_at(&label, failed_german_model(), width, cx);
            let at = format!("{width}: {text:?} {control:?}");
            assert!(text.size.width >= px(tokens::ROW_TEXT_MIN_WIDTH), "{at}");
            assert_eq!(control.top() >= text.bottom(), under, "{at}");
            assert_eq!(control.left() >= text.right(), !under, "{at}");
            let to_edge = px(width) - control.right();
            assert_eq!(*edge.get_or_insert(to_edge), to_edge, "{at}: at the edge");
        }
    }

    #[gpui::test]
    fn a_custom_control_wraps_only_when_the_text_gets_less_than_its_minimum(
        cx: &mut TestAppContext,
    ) {
        cx.update(gpui_component::init);
        let wide = |width: f32| -> Draw {
            Rc::new(move |_, _, _| div().w(px(width)).h_6().into_any_element())
        };
        let content = f32::from(STACKED_MAX_W) + 1.0;
        let [text, small] = custom_row_at("Log", wide(80.0), content, cx);
        assert!(small.left() >= text.right() && small.top() < text.bottom());
        let row = f32::from(small.right() - text.left());
        let widest = row - 12.0 - tokens::ROW_TEXT_MIN_WIDTH;
        for (control, under) in [
            (f32::from(FIELD_MAX_W), false),
            (widest - 1.0, false),
            (widest, false),
            (widest + 1.0, true),
            (row, true),
        ] {
            let [text, drawn] = custom_row_at("Log", wide(control), content, cx);
            let at = format!("{control} of {row}: {text:?} {drawn:?}");
            assert_eq!(drawn.top() >= text.bottom(), under, "{at}");
            assert!(text.size.width >= px(tokens::ROW_TEXT_MIN_WIDTH), "{at}");
            assert_eq!(drawn.right(), small.right(), "{at}: at the edge");
            assert_eq!(text.left(), small.right() - px(row), "{at}");
        }
        let normal = crate::tokens::WINDOW_WIDTH - crate::tokens::WINDOW_SIDEBAR;
        let long = "A label that needs several lines beside its control. ".repeat(6);
        for (label, control) in [
            ("Log", 24.0),
            ("Log", 80.0),
            ("Log", f32::from(FIELD_MAX_W)),
            (long.as_str(), f32::from(FIELD_MAX_W)),
        ] {
            let [text, drawn] = custom_row_at(label, wide(control), normal, cx);
            let at = format!("{label}, {control} at {normal}: {text:?} {drawn:?}");
            assert!(drawn.left() >= text.right(), "{at}");
            assert!(
                drawn.top() < text.bottom() && text.top() < drawn.bottom(),
                "{at}"
            );
        }
    }

    #[gpui::test]
    fn a_long_description_stops_at_60_percent_beside_its_control_and_fills_the_row_over_it(
        cx: &mut TestAppContext,
    ) {
        cx.update(gpui_component::init);
        let long = "What this row does, in more words than one line of it can hold. ".repeat(3);
        let mut drawn = |content: f32, control: f32| {
            let draw: Draw = Rc::new(move |_, _, _| div().w(px(control)).h_6().into_any_element());
            bounds_of(
                CustomRow("Log".into(), draw, content, Some(long.clone())),
                cx,
            )
        };
        let normal = tokens::WINDOW_WIDTH - tokens::WINDOW_SIDEBAR;
        for content in [f32::from(STACKED_MAX_W) + 1.0, normal, 1_200.0] {
            let [text, small] = drawn(content, 24.0);
            let row = f32::from(small.right() - text.left());
            let share = 0.6 * row;
            let at_share = row - 12.0 - share;
            let widest = row - 12.0 - tokens::ROW_TEXT_MIN_WIDTH;
            let mut tallest = px(0.0);
            for (control, width, under) in [
                (24.0, share, false),
                (at_share - 1.0, share, false),
                (at_share + 10.0, share - 10.0, false),
                (widest - 1.0, tokens::ROW_TEXT_MIN_WIDTH + 1.0, false),
                (widest, tokens::ROW_TEXT_MIN_WIDTH, false),
                (widest + 1.0, row, true),
                (row - 5.0, row, true),
                (row, row, true),
            ] {
                let [text, drawn] = drawn(content, control);
                let at = format!("{control} of {row}: {text:?} {drawn:?}");
                let off = f32::from(text.size.width) - width;
                assert!(off.abs() <= 1.0, "{at}: not {width}");
                assert_eq!(drawn.size.width.round(), px(control).round(), "{at}");
                assert_eq!(drawn.right(), small.right(), "{at}: at the edge");
                if under {
                    assert_eq!(drawn.top(), text.bottom() + px(12.0), "{at}");
                    assert!(text.size.height < tallest, "{at}: fewer lines");
                } else {
                    assert!(drawn.left() >= text.right() + px(11.0), "{at}: the gap");
                    assert!(drawn.top() < text.bottom(), "{at}");
                    tallest = tallest.max(text.size.height);
                }
            }
        }
    }

    #[gpui::test]
    fn a_switch_and_a_check_box_take_the_first_click_of_a_row_and_each_key(
        cx: &mut TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_component::init(cx);
            cx.set_global(host::Host {
                store: |_, _, cx| cx.refresh_windows(),
                ..crate::testing::quiet_host()
            });
        });
        for selector in ["switch-field", "checkbox-field"] {
            let on = Rc::new(Cell::new(false));
            let setting = "clipboard.enabled";
            let shown = on.clone();
            let read: ReadBool = Rc::new(move |_| shown.get());
            let stored = on.clone();
            let write: WriteBool = Rc::new(move |value, _| {
                stored.set(value);
                json!(value)
            });
            let control = match selector {
                "switch-field" => Control::Switch {
                    setting,
                    read,
                    write,
                },
                _ => Control::Checkbox {
                    setting,
                    read,
                    write,
                },
            };
            let (_, cx) = cx.add_window_view(|_, _| OneRow(control));
            cx.run_until_parked();
            let position = cx.debug_bounds(selector).unwrap().center();
            for click_count in [2, 3] {
                click_at(position, click_count, cx);
                assert!(
                    !on.get(),
                    "{selector}: a row begun elsewhere, {click_count}"
                );
            }
            for click_count in [1, 2, 3] {
                click_at(position, click_count, cx);
                assert!(on.get(), "{selector}: a double click, {click_count}");
            }
            click_at(position, 1, cx);
            assert!(!on.get(), "{selector}: a click of its own");
            let by_space = (0..10).any(|_| {
                cx.update(|window, cx| window.focus_next(cx));
                cx.run_until_parked();
                press_key("space", cx);
                on.get()
            });
            assert!(by_space, "{selector}: Space on one of the tab stops");
            press_key("enter", cx);
            assert!(!on.get(), "{selector}: Enter");
        }
    }

    #[gpui::test]
    fn a_dropdown_opens_once_in_a_row_of_clicks_and_stores_the_chosen_line(
        cx: &mut TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_component::init(cx);
            cx.set_global(host::Host {
                store: |_, _, cx| cx.refresh_windows(),
                ..crate::testing::quiet_host()
            });
        });
        let chosen = Rc::new(Cell::new("a"));
        let (shown, stored) = (chosen.clone(), chosen.clone());
        let control = Control::Dropdown {
            setting: "language",
            options: vec![("a".into(), "First".into()), ("b".into(), "Second".into())],
            read: Rc::new(move |_| shown.get().into()),
            write: Rc::new(move |value, _| {
                stored.set(if value == "b" { "b" } else { "a" });
                Some(json!(value))
            }),
        };
        let (_, cx) = cx.add_window_view(|_, _| OneRow(control));
        cx.run_until_parked();
        let at = cx.debug_bounds("dropdown-field").unwrap().center();
        let choose_last = |cx: &mut gpui::VisualTestContext| {
            press_key("up", cx);
            press_key("enter", cx);
        };
        for (clicks, after) in [(&[2][..], "a"), (&[1, 2], "b")] {
            for click_count in clicks {
                click_at(at, *click_count, cx);
            }
            choose_last(cx);
            assert_eq!(chosen.get(), after, "{clicks:?}");
        }
    }
}
