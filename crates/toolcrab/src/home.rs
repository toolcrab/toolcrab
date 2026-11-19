//! The main window's Home: who and what this is (the user's name, the Toolcrab version, a few
//! facts about the Mac, read once when the view is made), the attention items, a divider and
//! the Home widget panel (`widgets::Place::Home`). The user's name comes from the OS on each
//! start and is only drawn, never saved or logged.

use std::rc::Rc;
use std::time::{Duration, SystemTime};

use gpui::prelude::*;
use gpui::{AnyView, App, Context, SharedString, Window, div, px};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::{ActiveTheme, IconName, Sizable, h_flex, v_flex};
use toolcrab_monitor::service::layout::Span;
use toolcrab_platform::MachineFacts;
use toolcrab_ui::{ShowSection, t, tn, tokens};

use crate::attention::{self, Severity};
use crate::widgets::{self, Place, Widget};

/// Its id in the main window's tool list; no feature has it.
pub const ID: &str = "home";
/// A longer name is cut with "…" (the line truncates too, this keeps the text sane).
pub const NAME_MAX_CHARS: usize = 60;

/// The name to greet: the full name, else the short one, each trimmed; `None` when both are
/// missing or blank.
pub fn display_name(full: Option<&str>, short: Option<&str>) -> Option<String> {
    let name = [full, short]
        .into_iter()
        .flatten()
        .map(str::trim)
        .find(|name| !name.is_empty())?;
    if name.chars().count() <= NAME_MAX_CHARS {
        return Some(name.to_string());
    }
    let cut: String = name.chars().take(NAME_MAX_CHARS - 1).collect();
    Some(format!("{}…", cut.trim_end()))
}

/// Its name in the sidebar and above the page.
pub fn title() -> String {
    t!("home.title")
}

pub fn version_text(version: &str) -> String {
    t!("home.version", version = version)
}

/// Time since boot: "less than a minute", "12 min", "3 h 5 min", "1 day 4 h", "9 days 0 h".
pub fn uptime_text(up: Duration) -> String {
    let minutes = up.as_secs() / 60;
    let (days, hours, minutes) = (minutes / (24 * 60), minutes / 60 % 24, minutes % 60);
    match (days, hours, minutes) {
        (0, 0, 0) => t!("home.uptime.under_a_minute"),
        (0, 0, minutes) => tn!("home.uptime.minutes", minutes),
        (0, hours, minutes) => t!(
            "home.uptime.hours_minutes",
            hours = tn!("home.uptime.hours", hours),
            minutes = tn!("home.uptime.minutes", minutes)
        ),
        (days, hours, _) => t!(
            "home.uptime.days_hours",
            days = tn!("home.uptime.days", days),
            hours = tn!("home.uptime.hours", hours)
        ),
    }
}

/// Installed memory in whole GB (powers of 1024, as "About This Mac"), or MB below 1 GB; the
/// units are those of `i18n::bytes`.
pub fn memory_text(bytes: u64) -> String {
    const MB: u64 = 1 << 20;
    const GB: u64 = 1 << 30;
    if bytes >= GB {
        let value = (bytes as f64 / GB as f64).round();
        t!("format.bytes.gb", value = value)
    } else {
        t!("format.bytes.mb", value = bytes / MB)
    }
}

/// The facts line as the key of its label and the value, leaving out what the OS did not
/// tell; the uptime is computed for `now` (left out when the boot time is later, after a clock
/// change). The values are machine data, shown as the OS gives them.
pub fn fact_items(facts: &MachineFacts, now: SystemTime) -> Vec<(&'static str, String)> {
    let uptime = facts
        .boot_time
        .and_then(|boot| now.duration_since(boot).ok())
        .map(uptime_text);
    [
        (
            toolcrab_ui::key!("home.facts.macos"),
            facts.os_version.clone(),
        ),
        (toolcrab_ui::key!("home.facts.chip"), facts.chip.clone()),
        (toolcrab_ui::key!("home.facts.model"), facts.model.clone()),
        (
            toolcrab_ui::key!("home.facts.memory"),
            facts.memory.map(memory_text),
        ),
        (toolcrab_ui::key!("home.facts.uptime"), uptime),
    ]
    .into_iter()
    .filter_map(|(label, value)| value.map(|value| (label, value)))
    .collect()
}

pub struct HomeView {
    name: Option<String>,
    facts: MachineFacts,
    panel: Option<BuiltPanel>,
}

/// The widget panel as last built, and what it was built for.
struct BuiltPanel {
    shown: Vec<(Widget, Span)>,
    addable: Vec<Widget>,
    view: AnyView,
}

impl HomeView {
    pub fn new(_: &mut Context<Self>) -> Self {
        Self {
            name: display_name(
                toolcrab_platform::user_full_name().as_deref(),
                toolcrab_platform::user_name().as_deref(),
            ),
            facts: toolcrab_platform::machine_facts(),
            panel: None,
        }
    }

    /// The panel for the widgets of the moment, built again only when they change.
    fn panel(&mut self, cx: &mut Context<Self>) -> AnyView {
        let shown = widgets::shown_now(Place::Home, cx);
        let addable = widgets::addable_now(Place::Home, cx);
        if let Some(built) = &self.panel
            && built.shown == shown
            && built.addable == addable
        {
            return built.view.clone();
        }
        let view =
            widgets::panel_view(Place::Home, shown.clone(), addable.clone(), show_tool(), cx);
        self.panel = Some(BuiltPanel {
            shown,
            addable,
            view: view.clone(),
        });
        view
    }

    fn render_info(&self, cx: &App) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let facts = fact_items(&self.facts, SystemTime::now())
            .into_iter()
            .map(|(label, value)| {
                h_flex()
                    .gap_1()
                    .child(div().text_color(muted).child(t!(label)))
                    .child(value)
            });
        v_flex()
            .w_full()
            .gap_1()
            .children(self.name.clone().map(|name| {
                div()
                    .w_full()
                    .truncate()
                    .text_size(px(tokens::TEXT_BODY + 3.0))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(name)
            }))
            .child(
                div()
                    .text_size(px(tokens::TEXT_SMALL))
                    .text_color(muted)
                    .child(version_text(env!("CARGO_PKG_VERSION"))),
            )
            .child(
                h_flex()
                    .flex_wrap()
                    .gap_x_4()
                    .gap_y_1()
                    .text_size(px(tokens::TEXT_SMALL))
                    .children(facts),
            )
    }

    /// The attention items, each a button to what it leads to; nothing without items.
    fn render_attention(&self, cx: &App) -> Option<impl IntoElement + use<>> {
        let current = attention::current(cx);
        if current.count() == 0 {
            return None;
        }
        let theme = cx.theme();
        let rows = current.items().iter().enumerate().map(|(index, item)| {
            let target = item.target;
            let (icon, color) = match item.severity {
                Severity::Warning => (IconName::TriangleAlert, theme.warning),
                Severity::Error => (IconName::CircleAlert, theme.danger),
            };
            Button::new(SharedString::from(format!("home-attention-{index}")))
                .icon(icon)
                .label(item.text.clone())
                .ghost()
                .small()
                .text_color(color)
                .tab_stop(true)
                // Deferred: opening a tool updates this window, which is busy with the click.
                .on_click(move |_, _, cx| cx.defer(move |cx| attention::run(target, cx)))
        });
        Some(v_flex().items_start().gap_1().children(rows))
    }
}

/// Opens a running tool in the main window; the timer and output widgets use it.
fn show_tool() -> ShowSection {
    Rc::new(|id, _, cx| {
        let Some(id) = crate::popover::running_section_ids(cx)
            .into_iter()
            .find(|running| *running == id)
        else {
            return false;
        };
        cx.defer(move |cx| crate::main_window::show_tool(id, cx));
        true
    })
}

impl Render for HomeView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let panel = self.panel(cx);
        v_flex()
            .w_full()
            .gap(px(tokens::GAP))
            .child(self.render_info(cx))
            .children(self.render_attention(cx))
            .child(toolcrab_ui::divider(cx).w_full().mb(px(tokens::GAP)))
            .child(panel)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINUTE: u64 = 60;
    const HOUR: u64 = 60 * MINUTE;
    const DAY: u64 = 24 * HOUR;

    fn up(seconds: u64) -> String {
        uptime_text(Duration::from_secs(seconds))
    }

    #[test]
    fn the_name_is_the_full_one_else_the_short_one_else_none() {
        assert_eq!(
            display_name(Some("Ada Example"), Some("ada")),
            Some("Ada Example".into())
        );
        assert_eq!(display_name(None, Some("ada")), Some("ada".into()));
        assert_eq!(
            display_name(Some("   "), Some(" ada ")),
            Some("ada".into()),
            "a blank full name falls back, trimmed"
        );
        assert_eq!(display_name(Some(""), Some("")), None);
        assert_eq!(display_name(None, None), None);
        assert_eq!(
            display_name(Some("Zoë Ünïcode"), None),
            Some("Zoë Ünïcode".into())
        );
    }

    #[test]
    fn a_long_name_is_cut_at_a_character_boundary() {
        let exact = "é".repeat(NAME_MAX_CHARS);
        assert_eq!(display_name(Some(&exact), None), Some(exact.clone()));
        let long = format!("{exact}x");
        let cut = display_name(Some(&long), None).unwrap();
        assert_eq!(cut.chars().count(), NAME_MAX_CHARS);
        assert!(cut.ends_with('…'));
        let spaced = format!("{} tail", "a".repeat(NAME_MAX_CHARS - 2));
        assert_eq!(
            display_name(Some(&spaced), None).unwrap(),
            format!("{}…", "a".repeat(NAME_MAX_CHARS - 2)),
            "no space before the ellipsis"
        );
    }

    #[test]
    fn the_uptime_reads_naturally_at_each_boundary() {
        assert_eq!(up(0), "less than a minute");
        assert_eq!(up(MINUTE - 1), "less than a minute");
        assert_eq!(up(MINUTE), "1 min");
        assert_eq!(up(HOUR - 1), "59 min");
        assert_eq!(up(HOUR), "1 h 0 min");
        assert_eq!(up(3 * HOUR + 5 * MINUTE + 59), "3 h 5 min");
        assert_eq!(up(DAY - 1), "23 h 59 min");
        assert_eq!(up(DAY), "1 day 0 h");
        assert_eq!(up(DAY + 4 * HOUR + 30 * MINUTE), "1 day 4 h");
        assert_eq!(up(2 * DAY - 1), "1 day 23 h");
        assert_eq!(up(2 * DAY), "2 days 0 h");
        assert_eq!(up(400 * DAY + HOUR), "400 days 1 h");
    }

    #[test]
    fn each_unit_of_the_uptime_takes_its_plural_form() {
        for (count, day) in [(1, "1 day"), (2, "2 days"), (5, "5 days"), (21, "21 days")] {
            assert_eq!(up(count * DAY), format!("{day} 0 h"), "{count} days");
        }
        for count in [1, 2, 5, 21] {
            assert_eq!(up(count * HOUR), format!("{count} h 0 min"), "{count} h");
            assert_eq!(up(count * MINUTE), format!("{count} min"), "{count} min");
        }
        assert_eq!(
            up(DAY + 21 * HOUR + 59 * MINUTE),
            "1 day 21 h",
            "minutes left out"
        );
    }

    #[test]
    fn memory_is_shown_in_whole_gigabytes() {
        assert_eq!(memory_text(8 << 30), "8 GB");
        assert_eq!(memory_text(128 << 30), "128 GB");
        assert_eq!(memory_text((16 << 30) - (1 << 20)), "16 GB", "rounded");
        assert_eq!(memory_text(1 << 30), "1 GB");
        assert_eq!(memory_text((1 << 30) - 1), "1023 MB");
        assert_eq!(memory_text(0), "0 MB");
    }

    fn shown(items: Vec<(&'static str, String)>) -> Vec<(String, String)> {
        items
            .into_iter()
            .map(|(label, value)| (t!(label), value))
            .collect()
    }

    #[test]
    fn the_facts_leave_out_what_is_unknown() {
        let boot = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
        let facts = MachineFacts {
            os_version: Some("99.1".into()),
            model: Some("Mac99,1".into()),
            chip: Some("Test Chip".into()),
            memory: Some(16 << 30),
            boot_time: Some(boot),
        };
        let now = boot + Duration::from_secs(2 * HOUR);
        let pairs = |items: &[(&str, &str)]| -> Vec<(String, String)> {
            items
                .iter()
                .map(|(label, value)| (label.to_string(), value.to_string()))
                .collect()
        };
        assert_eq!(
            shown(fact_items(&facts, now)),
            pairs(&[
                ("macOS", "99.1"),
                ("Chip", "Test Chip"),
                ("Model", "Mac99,1"),
                ("Memory", "16 GB"),
                ("Uptime", "2 h 0 min"),
            ])
        );
        assert!(fact_items(&MachineFacts::default(), now).is_empty());
        let before_boot = boot - Duration::from_secs(1);
        assert!(
            shown(fact_items(&facts, before_boot))
                .iter()
                .all(|(label, _)| label != "Uptime"),
            "a clock set back: no uptime rather than a wrong one"
        );
        let only_memory = MachineFacts {
            memory: Some(8 << 30),
            ..MachineFacts::default()
        };
        assert_eq!(
            shown(fact_items(&only_memory, now)),
            [("Memory".to_string(), "8 GB".to_string())]
        );
    }

    #[test]
    fn the_version_line_names_the_app() {
        assert_eq!(version_text("1.2.3"), "Toolcrab 1.2.3");
        assert!(version_text(env!("CARGO_PKG_VERSION")).starts_with("Toolcrab "));
        assert_eq!(
            version_text(""),
            "Toolcrab ",
            "an empty version stays empty"
        );
        assert_eq!(title(), "Home");
    }
}
