//! The About page: a found error report ([`crash::view::Notice`]), the app's name and version
//! with a link to the release notes, and, on a copy that updates, the update panel
//! ([`update::view::Panel`]) and the `[update]` settings.

use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use gpui::prelude::*;
use gpui::{AnyElement, App, ClipboardItem, SharedString, Window, div, px};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::progress::Progress;
use gpui_component::{ActiveTheme, Disableable, Sizable, h_flex, v_flex};
use toolcrab_core::Settings;
use toolcrab_ui::clicks::OnFirstClick;
use toolcrab_ui::host::read_section;
use toolcrab_ui::scroll::ChainScroll as _;
use toolcrab_ui::settings_page::{Control, Group, PageSpec, Row, Text, capped};
use toolcrab_ui::{Lucide, i18n, key, t, tn};
use toolcrab_update::notes::Line;
use toolcrab_update::service::Request;

use super::agents_page::row_button;
use crate::crash::{self, Report, view::Notice};
use crate::update::view::{self, Action, Panel};
use crate::update::{self, Reach, UpdateSettings};
use crate::{app_log, doctor, move_app};

/// The page of the releases, whose notes say what each version brought.
const RELEASES_URL: &str = concat!(env!("CARGO_PKG_REPOSITORY"), "/releases");
/// The Monobank jar that takes donations to Toolcrab.
const DONATE_URL: &str = "https://send.monobank.ua/jar/5dT98qVKc";
/// The choices of `[update] check_every_hours`, in hours.
const CHECK_CHOICES: [u32; 6] = [1, 6, 12, 24, 72, 168];
/// The release notes scroll past this height.
const NOTES_MAX_HEIGHT: f32 = 220.0;

pub fn about_page(reach: Reach) -> PageSpec {
    PageSpec {
        id: view::PAGE,
        label_key: key!("settings.pages.about"),
        icon: Lucide::Info,
        rank: u32::MAX,
        groups: Rc::new(move |settings, _| about_groups(reach, settings, &crash::shown())),
    }
}

/// The groups of the About page for a copy of `reach`: first the newest of `reports`, on every
/// build; then a development build shows only its version, the log, the report and support; a copy that opens the download page
/// has no "download automatically".
pub(super) fn about_groups(reach: Reach, settings: &Settings, reports: &[Report]) -> Vec<Group> {
    let error = crash::view::notice(reports).map(error_group);
    let mut app = Group::new()
        .row(app_row(reach))
        .row(log_row())
        .row(report_row())
        .row(support_row());
    if reach == Reach::Off {
        return error.into_iter().chain([app]).collect();
    }
    app = app.row(
        Row::new(
            Text::Key(key!("settings.about.updates")),
            Control::custom("update", |_, window, cx| update_panel(window, cx)),
        )
        .vertical(),
    );
    let now: UpdateSettings = read_section(settings, update::SECTION).0;
    let mut options = Group::new().row(
        Row::new(
            Text::SettingLabel("update.check"),
            Control::switch("update.check", |cx| shown_settings(cx).check),
        )
        .description(Text::SettingDescription("update.check")),
    );
    if now.check {
        options = options.row(Row::new(
            Text::SettingLabel("update.check_every_hours"),
            interval_control(now.check_every_hours),
        ));
        if reach == Reach::InPlace {
            options = options.row(
                Row::new(
                    Text::SettingLabel("update.automatic"),
                    Control::switch("update.automatic", |cx| shown_settings(cx).automatic),
                )
                .description(Text::SettingDescription("update.automatic")),
            );
        }
    }
    error.into_iter().chain([app, options]).collect()
}

fn error_group(notice: Notice) -> Group {
    Group::new().row(
        Row::new(
            Text::Key(key!("settings.about.error.title")),
            Control::custom("error_report", move |_, _, cx| error_panel(&notice, cx)),
        )
        .vertical(),
    )
}

/// When the newest report happened, its summary, what sending means, and the buttons; drawing
/// it counts as seeing the report, whose attention item then goes.
fn error_panel(notice: &Notice, cx: &mut App) -> AnyElement {
    if crash::see() {
        cx.defer(|cx| cx.refresh_windows());
    }
    let muted = cx.theme().muted_foreground;
    let mut when = i18n::ago(now_unix().saturating_sub(notice.newest.time));
    if let Some(earlier) = notice.earlier_text() {
        when = format!("{when} · {earlier}");
    }
    let reported = notice.clone();
    let mut buttons = h_flex()
        .gap_2()
        .flex_wrap()
        .child(
            Button::new("about-error-report")
                .label(t!("settings.about.error.report"))
                .small()
                .primary()
                .on_first_click(move |_, _, cx| file(&reported.issue_filing(&app_log::tail()), cx)),
        )
        .child(
            Button::new("about-error-dismiss")
                .label(notice.dismiss_label())
                .small()
                .on_first_click(|_, _, cx| {
                    if let Err(error) = crash::dismiss_shown() {
                        log::warn!("error report: not deleted: {error}");
                    }
                    cx.refresh_windows();
                }),
        );
    if toolcrab_platform::REVEALS_FILES {
        let path = notice.newest.path.clone();
        buttons = buttons.child(
            Button::new("about-error-show")
                .label(t!("settings.about.error.show"))
                .small()
                .on_first_click(move |_, _, _| {
                    if let Err(error) = toolcrab_platform::reveal_in_file_manager(&path) {
                        log::warn!("{error:#}");
                    }
                }),
        );
    }
    v_flex()
        .w_full()
        .gap_2()
        .child(div().text_xs().text_color(muted).child(when))
        .child(div().w_full().text_sm().truncate().child(notice.summary()))
        .child(
            div()
                .text_xs()
                .text_color(muted)
                .child(t!("settings.about.error.privacy")),
        )
        .child(buttons)
        .into_any_element()
}

fn shown_settings(cx: &App) -> UpdateSettings {
    crate::settings::section(cx, update::SECTION)
}

/// The app's name with its version (and, for a development build, that it does not update)
/// and the button that opens the release notes.
fn app_row(reach: Reach) -> Row {
    let notes = Control::custom("release_notes", |options, _, _| {
        capped(Button::new("about-release-notes"), options.layout())
            .label(t!("settings.about.release_notes"))
            .small()
            .on_first_click(|_, _, _| open(RELEASES_URL))
            .into_any_element()
    })
    .live_description(move |_| {
        let version = t!(
            "settings.about.version",
            version = env!("CARGO_PKG_VERSION")
        );
        match reach {
            Reach::Off => format!("{version}\n{}", t!("settings.about.development")),
            Reach::Page | Reach::InPlace => version,
        }
    });
    Row::new(Text::Plain("Toolcrab".into()), notes)
}

/// A button of the Log row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LogButton {
    /// Copies the log's last lines.
    Copy,
    /// Selects the log file in the file manager.
    Reveal,
    /// Opens the log's folder, where the OS cannot select a file.
    OpenFolder,
}

/// The Log row's buttons in order, the always-present one nearest the edge: "Copy last lines"
/// while the log `has_lines`, then the file shown (`reveals_files`) or its folder opened.
fn log_buttons(reveals_files: bool, has_lines: bool) -> Vec<LogButton> {
    let show = if reveals_files {
        LogButton::Reveal
    } else {
        LogButton::OpenFolder
    };
    let copy = has_lines.then_some(LogButton::Copy);
    copy.into_iter().chain([show]).collect()
}

fn log_row() -> Row {
    let buttons = Control::custom("log", |_, window, cx| {
        let buttons = log_buttons(toolcrab_platform::REVEALS_FILES, app_log::has_lines());
        h_flex()
            .gap_2()
            .flex_wrap()
            .justify_end()
            .children(buttons.into_iter().map(|button| {
                match button {
                    LogButton::Copy => copy_log_button(window, cx),
                    LogButton::Reveal => Button::new("about-show-log")
                        .label(t!("settings.about.log.show"))
                        .small()
                        .on_first_click(|_, _, _| show_log(LogButton::Reveal)),
                    LogButton::OpenFolder => Button::new("about-open-log-folder")
                        .label(t!("settings.about.log.open_folder"))
                        .small()
                        .on_first_click(|_, _, _| show_log(LogButton::OpenFolder)),
                }
            }))
            .into_any_element()
    });
    Row::new(Text::Key(key!("settings.about.log.title")), buttons)
        .description(Text::Key(key!("settings.about.log.description")))
}

/// The button that copies this system's details and the log's last lines and opens an empty
/// GitHub bug form to paste them into.
fn report_row() -> Row {
    let button = Control::custom("report", |options, _, _| {
        capped(Button::new("about-report-problem"), options.layout())
            .label(t!("settings.about.report.open"))
            .small()
            .on_first_click(|_, _, cx| file(&crash::bug_page(doctor::AppState::Running), cx))
            .into_any_element()
    });
    Row::new(Text::Key(key!("settings.about.report.title")), button)
        .description(Text::Key(key!("settings.about.report.description")))
}

/// The button that opens the donation page.
fn support_row() -> Row {
    let button = Control::custom("support", |options, _, _| {
        capped(Button::new("about-support"), options.layout())
            .label(t!("settings.about.support.open"))
            .small()
            .on_first_click(|_, _, _| open(DONATE_URL))
            .into_any_element()
    });
    Row::new(Text::Key(key!("settings.about.support.title")), button)
        .description(Text::Key(key!("settings.about.support.description")))
}

/// How long "Copied" stays on the copy button, as on the app's other copy buttons.
const COPIED_FOR: Duration = Duration::from_secs(2);

/// "Copy last lines", which reads "Copied" for [`COPIED_FOR`] after a click.
fn copy_log_button(window: &mut Window, cx: &mut App) -> Button {
    let copied = window.use_keyed_state("about-copy-log", cx, |_, _| false);
    let done = *copied.read(cx);
    Button::new("about-copy-log")
        .label(if done {
            t!("settings.about.log.copied")
        } else {
            t!("settings.about.log.copy")
        })
        .icon(if done { Lucide::Check } else { Lucide::Copy })
        .small()
        .on_first_click(move |_, _, cx| {
            if *copied.read(cx) {
                return;
            }
            cx.write_to_clipboard(ClipboardItem::new_string(app_log::tail()));
            copied.update(cx, |copied, cx| {
                *copied = true;
                cx.notify();
            });
            let copied = copied.clone();
            cx.spawn(async move |cx| {
                cx.background_executor().timer(COPIED_FOR).await;
                copied.update(cx, |copied, cx| {
                    *copied = false;
                    cx.notify();
                });
            })
            .detach();
        })
}

/// Shows the log as `how` says ([`LogButton::Reveal`] or [`LogButton::OpenFolder`]), making its
/// folder before the first line.
fn show_log(how: LogButton) {
    let Some(path) = app_log::path() else {
        return;
    };
    let Some(folder) = path.parent() else {
        return;
    };
    if let Err(error) = std::fs::create_dir_all(folder) {
        log::warn!("cannot create {}: {error}", folder.display());
    }
    let shown = match how {
        LogButton::OpenFolder => toolcrab_platform::open_folder(folder),
        _ => toolcrab_platform::reveal_in_file_manager(&path),
    };
    if let Err(error) = shown {
        log::warn!("{error:#}");
    }
}

/// The dropdown of `check_every_hours`, `hours` the value in use.
fn interval_control(hours: u32) -> Control {
    Control::integers(
        "update.check_every_hours",
        CHECK_CHOICES.map(i64::from),
        i64::from(hours),
        |hours| interval_label(u32::try_from(hours).unwrap_or_default()),
    )
}

/// "1 hour", "12 hours", "1 day", "7 days".
pub(super) fn interval_label(hours: u32) -> SharedString {
    if hours >= 24 && hours.is_multiple_of(24) {
        tn!("settings.about.days", u64::from(hours / 24)).into()
    } else {
        tn!("settings.about.hours", u64::from(hours)).into()
    }
}

fn open(url: &str) {
    if let Err(error) = toolcrab_platform::open_url(url) {
        log::warn!("{error:#}");
    }
}

fn file(filing: &crash::Filing, cx: &mut App) {
    if let Err(error) = filing.file(cx) {
        log::warn!("{error:#}");
    }
}

fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

/// The update panel as the worker's status reads now; drawing it counts as seeing the latest
/// notice, whose attention item then goes.
fn update_panel(window: &mut Window, cx: &mut App) -> AnyElement {
    let Some(status) = update::status(cx) else {
        return div().into_any_element();
    };
    let panel = view::panel(
        status,
        shown_settings(cx).check,
        now_unix(),
        update::stranded(),
    );
    let warns_agents = update::warns_agents(cx);
    if update::see_notice(cx) {
        cx.defer(|cx| cx.refresh_windows());
    }
    let repair = panel
        .move_folder()
        .filter(|folder| can_repair(folder, window, cx))
        .map(|folder| {
            let folder = folder.to_path_buf();
            Box::new(move |cx: &mut App| move_app::repair(folder.clone(), cx)) as Repair
        });
    let check_now = |cx: &mut App| ask(Request::CheckNow, cx);
    draw_panel(panel, warns_agents, repair, check_now, cx)
}

/// What the button "Move to Applications" of the stranded app's notice does.
type Repair = Box<dyn Fn(&mut App)>;

/// [`move_app::can_repair`] for `folder`, asked once while the page is shown; false until the
/// answer is there.
fn can_repair(folder: &Path, window: &mut Window, cx: &mut App) -> bool {
    let key = SharedString::from(format!("about-stranded-{}", folder.display()));
    let folder = folder.to_path_buf();
    let answer = window.use_keyed_state(key, cx, |_, cx| {
        let probe = move_app::can_repair(folder, cx);
        cx.spawn(async move |answer, cx| {
            let can = probe.await;
            let _ = answer.update(cx, |answer, cx| {
                *answer = can;
                cx.notify();
            });
        })
        .detach();
        false
    });
    *answer.read(cx)
}

/// `warns_agents`: the state line is followed by [`view::AGENTS_WARNING`]. `repair`: the stranded
/// app's notice has the button "Move to Applications", which runs it. `check_now`: what "Check now"
/// does, once for a row of fast clicks.
///
/// Decision record: `docs/adr/0040-launcher-double-click.md`.
fn draw_panel(
    panel: Panel,
    warns_agents: bool,
    repair: Option<Repair>,
    check_now: impl Fn(&mut App) + 'static,
    cx: &App,
) -> AnyElement {
    let muted = cx.theme().muted_foreground;
    let failed = matches!(panel.detail, Some(view::Detail::Failure(_)));
    let state = v_flex()
        .flex_1()
        .min_w_0()
        .child(div().text_sm().child(panel.line()))
        .when_some(panel.detail_text(), |this, detail| {
            let color = if failed { cx.theme().danger } else { muted };
            this.child(div().text_sm().text_color(color).child(detail))
        })
        .when_some(panel.stranded_text(), |this, stranded| {
            this.child(
                div()
                    .text_sm()
                    .text_color(cx.theme().danger)
                    .child(stranded),
            )
        })
        .when_some(repair, |this, repair| {
            this.child(div().text_sm().child(t!("settings.about.stranded_move")))
                .child(
                    h_flex().pt_1().child(
                        div().debug_selector(|| "about-stranded-move".into()).child(
                            Button::new("about-stranded-move")
                                .label(t!("move_app.move"))
                                .small()
                                .disabled(move_app::moving(cx))
                                .on_first_click(move |_, _, cx| repair(cx)),
                        ),
                    ),
                )
        })
        .when(warns_agents, |this| {
            this.child(
                div()
                    .text_sm()
                    .text_color(cx.theme().warning)
                    .child(t!(view::AGENTS_WARNING)),
            )
        });
    let check = h_flex()
        .flex_none()
        .gap_2()
        .items_center()
        .when_some(panel.checked_text(), |this, checked| {
            this.child(div().text_xs().text_color(muted).child(checked))
        })
        .child(
            row_button("about-check-now", t!("settings.about.check_now"), check_now)
                .disabled(!panel.check_now),
        );
    let mut body = v_flex().w_full().gap_3().child(
        h_flex()
            .w_full()
            .gap_3()
            .items_start()
            .child(state)
            .child(check),
    );
    if let Some(progress) = panel.progress {
        body = body.child(
            h_flex()
                .w_full()
                .gap_2()
                .items_center()
                .child(
                    div().flex_1().child(
                        Progress::new("about-update-progress")
                            .value(progress.fraction.unwrap_or(0.0) * 100.0),
                    ),
                )
                .child(
                    div()
                        .flex_none()
                        .text_xs()
                        .text_color(muted)
                        .child(progress.text()),
                ),
        );
    }
    if let Some(offer) = &panel.offer {
        body = body.child(
            v_flex()
                .gap_1()
                .child(
                    div()
                        .text_sm()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .child(t!("settings.about.notes", version = offer.version)),
                )
                .child(notes(&offer.notes, muted)),
        );
    }
    if !panel.actions.is_empty() {
        let page_url = panel.offer.as_ref().map(|offer| offer.page_url.clone());
        body = body.child(h_flex().gap_2().flex_wrap().children(
            panel.actions.iter().enumerate().map(|(index, action)| {
                let (request, page_url) = (action.request(), page_url.clone());
                action_button(*action, index == 0, move |cx| match request {
                    Some(request) => ask(request, cx),
                    None => page_url.iter().for_each(|url| open(url)),
                })
            }),
        ));
    }
    body.into_any_element()
}

/// The release notes, scrolling past [`NOTES_MAX_HEIGHT`].
fn notes(lines: &[Line], muted: gpui::Hsla) -> impl IntoElement + use<> {
    let rows: Vec<AnyElement> = lines
        .iter()
        .map(|line| match line {
            Line::Heading(text) => div()
                .pt_1()
                .text_sm()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .child(text.clone())
                .into_any_element(),
            Line::Bullet(text) => h_flex()
                .items_start()
                .gap_2()
                .text_sm()
                .child(div().flex_none().text_color(muted).child("•"))
                .child(div().flex_1().min_w_0().child(text.clone()))
                .into_any_element(),
            Line::Text(text) => div().text_sm().child(text.clone()).into_any_element(),
        })
        .collect();
    v_flex()
        .w_full()
        .max_h(px(NOTES_MAX_HEIGHT))
        .gap_1()
        .children(rows)
        .id("about-update-notes")
        .overflow_y_chained()
        .scrollbar()
}

/// The button for `action`, which `run` does; the primary one when `first`.
fn action_button(action: Action, first: bool, run: impl Fn(&mut App) + 'static) -> Button {
    let id = match action {
        Action::Update => "about-update",
        Action::OpenPage => "about-open-page",
        Action::Later => "about-later",
        Action::Skip => "about-skip",
        Action::Cancel => "about-cancel",
        Action::Restart => "about-restart",
        Action::TryAgain => "about-try-again",
    };
    let button = row_button(id, action.label(), run);
    if first { button.primary() } else { button }
}

fn ask(request: Request, cx: &mut App) {
    if let Err(error) = update::request(request, cx) {
        log::warn!("update: {}", error.message);
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};

    use gpui::{Context, Modifiers, TestAppContext, VisualTestContext, size};
    use toolcrab_update::machine::State;
    use toolcrab_update::service::Status;

    use super::super::agents_page::tests::{click, draw};
    use super::*;
    use crate::update::Stranded;

    /// The update panel while an app is stranded in an Applications folder, or while none is.
    struct Shown {
        stranded: bool,
        repairs: bool,
        /// How often "Move to Applications" or "Check now" ran.
        clicks: Rc<Cell<usize>>,
    }

    impl Render for Shown {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let status = Status {
                state: State::UpToDate,
                offer: None,
                page_only: None,
                snoozed: false,
                last_check: None,
                error: None,
                notice: None,
            };
            let stranded = self.stranded.then(|| Stranded {
                hidden: "/Users/me/Applications/.toolcrab-old-Toolcrab".into(),
                own: false,
            });
            let count = || {
                let clicks = self.clicks.clone();
                move |_: &mut App| clicks.set(clicks.get() + 1)
            };
            let repair = self.repairs.then(|| Box::new(count()) as Repair);
            let panel = view::panel(&status, true, 0, stranded);
            div()
                .size_full()
                .child(draw_panel(panel, false, repair, count(), cx))
        }
    }

    fn show(
        stranded: bool,
        repairs: bool,
        cx: &mut TestAppContext,
    ) -> (Rc<Cell<usize>>, &mut VisualTestContext) {
        cx.update(gpui_component::init);
        let clicks = Rc::new(Cell::new(0));
        let shown = Shown {
            stranded,
            repairs,
            clicks: clicks.clone(),
        };
        let (_, window) = cx.add_window_view(|_, _| shown);
        window.simulate_resize(size(px(700.0), px(500.0)));
        window.run_until_parked();
        (clicks, window)
    }

    #[gpui::test]
    fn the_notice_of_a_stranded_app_has_a_button_that_runs_the_move(cx: &mut TestAppContext) {
        let (clicks, window) = show(true, true, cx);
        let button = window.debug_bounds("about-stranded-move").expect("drawn");
        window.simulate_click(button.center(), Modifiers::default());
        assert_eq!(clicks.get(), 1);
    }

    #[gpui::test]
    fn a_double_click_starts_one_check_and_one_move(cx: &mut TestAppContext) {
        for id in ["about-check-now", "about-stranded-move"] {
            let (clicks, window) = show(true, true, cx);
            let place = window.debug_bounds(id).expect("drawn").center();
            click(window, place, 2);
            assert_eq!(clicks.get(), 0, "{id}: begun elsewhere");
            for click_count in [1, 2, 3] {
                click(window, place, click_count);
                assert_eq!(clicks.get(), 1, "{id}: click {click_count}");
            }
            click(window, place, 1);
            assert_eq!(clicks.get(), 2, "{id}: a click of its own");
        }
    }

    #[gpui::test]
    fn the_button_takes_no_click_while_a_move_runs(cx: &mut TestAppContext) {
        cx.update(move_app::set_moving_for_test);
        let (clicks, window) = show(true, true, cx);
        let button = window.debug_bounds("about-stranded-move").expect("drawn");
        window.simulate_click(button.center(), Modifiers::default());
        assert_eq!(clicks.get(), 0);
    }

    #[gpui::test]
    fn without_a_move_that_repairs_there_is_no_button(cx: &mut TestAppContext) {
        for stranded in [true, false] {
            let (_, window) = show(stranded, false, cx);
            assert!(window.debug_bounds("about-stranded-move").is_none());
        }
    }

    #[gpui::test]
    fn a_double_click_on_update_or_cancel_does_not_press_the_button_that_replaced_it(
        cx: &mut TestAppContext,
    ) {
        for (first, id, next, next_id) in [
            (
                Action::Update,
                "about-update",
                Action::Cancel,
                "about-cancel",
            ),
            (
                Action::Cancel,
                "about-cancel",
                Action::Update,
                "about-update",
            ),
        ] {
            let runs = Rc::new(RefCell::new(Vec::new()));
            let noted = runs.clone();
            let window = draw(cx, move |_| {
                let action = if noted.borrow().is_empty() {
                    first
                } else {
                    next
                };
                let noted = noted.clone();
                let button = action_button(action, true, move |cx| {
                    noted.borrow_mut().push(action);
                    cx.refresh_windows();
                });
                h_flex().child(button).into_any_element()
            });
            let place = window.debug_bounds(id).expect("drawn").center();
            click(window, place, 1);
            assert!(window.debug_bounds(next_id).unwrap().contains(&place));
            click(window, place, 2);
            assert_eq!(*runs.borrow(), [first]);
            click(window, place, 1);
            assert_eq!(*runs.borrow(), [first, next], "a click of its own");
        }
    }

    fn described(reach: Reach, settings: &Settings) -> Vec<String> {
        described_with(reach, settings, &[])
    }

    fn described_with(reach: Reach, settings: &Settings, reports: &[Report]) -> Vec<String> {
        about_groups(reach, settings, reports)
            .iter()
            .flat_map(|group| &group.rows)
            .map(|row| match row.setting() {
                Some(setting) => setting.to_string(),
                None => row.describe()["control"]["custom"].as_str().unwrap().into(),
            })
            .collect()
    }

    #[test]
    fn a_development_build_shows_only_its_version_the_log_the_report_and_support() {
        assert_eq!(
            described(Reach::Off, &Settings::default()),
            ["release_notes", "log", "report", "support"]
        );
    }

    #[test]
    fn the_log_is_shown_on_every_os_and_copied_only_when_it_has_lines() {
        use LogButton::{Copy, OpenFolder, Reveal};
        assert_eq!(log_buttons(true, true), [Copy, Reveal]);
        assert_eq!(log_buttons(true, false), [Reveal], "nothing to copy");
        assert_eq!(
            log_buttons(false, true),
            [Copy, OpenFolder],
            "where no file can be selected, its folder opens"
        );
        assert_eq!(log_buttons(false, false), [OpenFolder]);
        assert_eq!(
            log_buttons(toolcrab_platform::REVEALS_FILES, false)[0],
            if cfg!(any(
                target_os = "macos",
                target_os = "linux",
                target_os = "windows"
            )) {
                Reveal
            } else {
                OpenFolder
            },
            "Finder, the Linux file manager and Explorer select the log file"
        );
    }

    #[test]
    fn checking_off_hides_the_interval_and_the_automatic_download() {
        let on = Settings::default();
        let mut off = Settings::default();
        off.set_key(update::SECTION, "check", false);
        assert_eq!(
            described(Reach::InPlace, &on),
            [
                "release_notes",
                "log",
                "report",
                "support",
                "update",
                "update.check",
                "update.check_every_hours",
                "update.automatic"
            ]
        );
        assert_eq!(
            described(Reach::InPlace, &off),
            [
                "release_notes",
                "log",
                "report",
                "support",
                "update",
                "update.check"
            ]
        );
        assert_eq!(
            described(Reach::Page, &on),
            [
                "release_notes",
                "log",
                "report",
                "support",
                "update",
                "update.check",
                "update.check_every_hours"
            ],
            "a copy that opens the download page downloads nothing by itself"
        );
    }

    fn report(id: &str, time: u64) -> Report {
        Report {
            id: id.into(),
            path: format!("/tmp/{id}.txt").into(),
            time,
            version: "0.1.0".into(),
            os: "macOS 15.1 (aarch64)".into(),
            install: "app bundle".into(),
            thread: "worker".into(),
            location: "crates/toolcrab/src/x.rs:12:5".into(),
            message: "boom".into(),
            backtrace: String::new(),
        }
    }

    #[test]
    fn a_found_report_comes_first_on_every_build_and_no_report_shows_nothing() {
        let settings = Settings::default();
        let one = [report("10-1", 10)];
        let several = [report("20-1", 20), report("10-1", 10)];
        for reach in [Reach::Off, Reach::Page, Reach::InPlace] {
            let without = described(reach, &settings);
            assert!(!without.contains(&"error_report".to_string()), "{reach:?}");
            for reports in [&one[..], &several[..]] {
                let with = described_with(reach, &settings, reports);
                assert_eq!(with[0], "error_report", "{reach:?}");
                assert_eq!(with[1..], without[..], "{reach:?}");
            }
        }
        let groups = about_groups(Reach::Off, &settings, &several);
        assert_eq!(groups.len(), 2, "one group however many reports");
        assert_eq!(groups[0].rows.len(), 1);
    }

    fn options(settings: &Settings) -> Vec<(String, String)> {
        let row = about_groups(Reach::InPlace, settings, &[])
            .into_iter()
            .flat_map(|group| group.rows)
            .find(|row| row.setting() == Some("update.check_every_hours"))
            .expect("the interval row");
        let Control::Dropdown { options, .. } = row.control else {
            panic!("a dropdown");
        };
        options
            .into_iter()
            .map(|(value, label)| (value.to_string(), label.to_string()))
            .collect()
    }

    #[test]
    fn the_interval_reads_in_hours_below_a_day_and_in_days_from_there() {
        let shown = options(&Settings::default());
        let pairs: Vec<(&str, &str)> = shown
            .iter()
            .map(|(value, label)| (value.as_str(), label.as_str()))
            .collect();
        assert_eq!(
            pairs,
            [
                ("1", "1 hour"),
                ("6", "6 hours"),
                ("12", "12 hours"),
                ("24", "1 day"),
                ("72", "3 days"),
                ("168", "7 days")
            ]
        );
        assert_eq!(interval_label(23), "23 hours");
        assert_eq!(interval_label(25), "25 hours");
        assert_eq!(interval_label(48), "2 days");
    }

    #[test]
    fn a_hand_edited_interval_is_offered_in_its_place() {
        let mut settings = Settings::default();
        settings.set_key(update::SECTION, "check_every_hours", 30);
        let values: Vec<String> = options(&settings).into_iter().map(|(v, _)| v).collect();
        assert_eq!(values, ["1", "6", "12", "24", "30", "72", "168"]);
        settings.set_key(update::SECTION, "check_every_hours", 24);
        assert_eq!(options(&settings).len(), CHECK_CHOICES.len());
    }
}
