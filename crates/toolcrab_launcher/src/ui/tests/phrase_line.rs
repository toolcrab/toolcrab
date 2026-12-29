//! The microphone while the speech model is not there: its button, the line under the field and
//! the button in that line.

use toolcrab_ui::failure_line::{FAILURE_LINE_HEIGHT, failure_height};
use toolcrab_ui::phrase::{DownloadFailure, FailureCause, Line, READY_FOR, SetupButton};

use super::*;

const MISSING: &str = "To speak, download the speech model (574 MB).";
const READY: &str = "The speech model is ready.";
const NO_CALLS: [&str; 0] = [];

fn downloading(percent: u8) -> Offer {
    Offer::NeedsSetup(Setup::Downloading { percent })
}

fn failed(cause: FailureCause) -> Offer {
    Offer::NeedsSetup(Setup::Failed(DownloadFailure {
        cause,
        detail: "raw".into(),
    }))
}

fn progress(percent: u8) -> Option<String> {
    Some(format!("Downloading the speech model… {percent}%"))
}

impl Rig {
    /// The source offers `offer` from now on, and tells of it.
    fn offers(&mut self, fake: &FakePhrases, offer: Offer) {
        fake.offer.replace(offer);
        self.tell(fake);
    }

    fn press_button(&mut self) {
        let center = self.button().expect("drawn").center();
        self.click(center.x.into(), center.y.into());
    }

    fn button(&mut self) -> Option<Bounds<Pixels>> {
        self.window.debug_bounds("launcher-phrase-button")
    }

    fn has_mark(&mut self) -> bool {
        self.window.debug_bounds("launcher-mic-mark").is_some()
    }

    fn section_height(&mut self) -> f32 {
        self.window.read(|cx| self.view.read(cx).height())
    }

    fn button_focused(&mut self) -> bool {
        let focus = self
            .window
            .read(|cx| self.view.read(cx).phrase_focus.clone());
        self.window.update(|window, _| focus.is_focused(window))
    }

    fn mouse_down(&mut self, at: Point<Pixels>) {
        self.window.simulate_event(MouseDownEvent {
            position: at,
            button: MouseButton::Left,
            click_count: 1,
            ..Default::default()
        });
    }

    fn mouse_up(&mut self, at: Point<Pixels>) {
        self.window.simulate_event(MouseUpEvent {
            position: at,
            button: MouseButton::Left,
            click_count: 1,
            ..Default::default()
        });
        self.work();
    }

    /// Whether any tile ignores a press now.
    fn holds_tiles(&mut self) -> bool {
        self.window.read(|cx| {
            let view = self.view.read(cx);
            let now = cx.background_executor().now();
            assert!(!view.tiles.is_empty());
            (view.tiles.iter()).any(|tile| view.guard.holds(&tile.key, now))
        })
    }

    fn tab_to_button(&mut self) {
        for _ in 0..4 {
            self.keys("tab");
            if self.button_focused() {
                return;
            }
        }
        panic!("Tab does not reach the button");
    }
}

#[gpui::test]
fn a_click_in_each_state_shows_its_line_and_the_button_does_what_it_says(cx: &mut TestAppContext) {
    let (mut rig, fake) = with_phrases("launcher-ui-model-states", cx);
    let place = rig.window.debug_bounds("launcher-mic");
    let disk_full =
        Some("Download failed: the disk is full. Free some space, then try again.".to_string());
    for (offer, mic, has_mark, line, call) in [
        (
            missing(),
            Mic::NeedsSetup,
            true,
            Some(MISSING.into()),
            "set up",
        ),
        (
            downloading(0),
            Mic::SettingUp,
            false,
            progress(0),
            "cancel set up",
        ),
        (
            downloading(1),
            Mic::SettingUp,
            false,
            progress(1),
            "cancel set up",
        ),
        (
            downloading(99),
            Mic::SettingUp,
            false,
            progress(99),
            "cancel set up",
        ),
        (
            downloading(100),
            Mic::SettingUp,
            false,
            progress(100),
            "cancel set up",
        ),
        (
            failed(FailureCause::DiskFull),
            Mic::NeedsSetup,
            true,
            disk_full,
            "set up",
        ),
    ] {
        rig.offers(&fake, offer.clone());
        assert_eq!((rig.mic(), rig.has_mark()), (mic, has_mark), "{offer:?}");
        assert_eq!(rig.window.debug_bounds("launcher-mic"), place, "{offer:?}");
        assert_eq!((rig.phrase_line(), rig.button()), (None, None), "{offer:?}");
        rig.click_mic();
        assert_eq!(fake.calls(), NO_CALLS, "{offer:?}: the click only tells");
        assert!(rig.ran().is_empty(), "{offer:?}: no other window opens");
        assert_eq!(rig.phrase_line(), line, "{offer:?}");
        rig.press_button();
        assert_eq!(fake.calls(), [call], "{offer:?}");
        rig.reopen();
    }
    assert_eq!((rig.closed.get(), rig.panels_closed()), (0, 0));
}

#[gpui::test]
fn the_line_follows_the_download_to_its_end_and_nothing_listens(cx: &mut TestAppContext) {
    let (mut rig, fake) = with_phrases("launcher-ui-model-ends", cx);
    rig.offers(&fake, missing());
    rig.click_mic();
    rig.press_button();
    for percent in [0, 1, 99, 100] {
        rig.offers(&fake, downloading(percent));
        assert_eq!(rig.phrase_line(), progress(percent));
    }
    rig.window.simulate_input("ze");
    assert_eq!(
        rig.phrase_line(),
        progress(100),
        "typing leaves the progress"
    );
    assert_eq!(fake.calls(), ["set up"]);
    rig.offers(&fake, Offer::Ready);
    assert_eq!(
        (rig.mic(), rig.phrase_line()),
        (Mic::Idle, Some(READY.into()))
    );
    assert_eq!((rig.button(), rig.has_mark()), (None, false));
    assert_eq!(rig.state().0, "ze");
    rig.advance(READY_FOR);
    rig.work();
    assert_eq!((rig.mic(), rig.phrase_line()), (Mic::Idle, None));
    assert_eq!(fake.calls(), NO_CALLS, "it does not listen by itself");
    rig.click_mic();
    assert_eq!(fake.calls(), ["start 1"]);
    assert_eq!(rig.phrase_line(), Some(LISTENING.into()));
}

#[gpui::test]
fn the_ready_line_goes_with_the_next_key_or_click(cx: &mut TestAppContext) {
    let (mut rig, fake) = with_phrases("launcher-ui-model-ready", cx);
    let ready = |rig: &mut Rig| {
        rig.offers(&fake, missing());
        rig.click_mic();
        rig.offers(&fake, Offer::Ready);
        assert_eq!(rig.phrase_line(), Some(READY.into()));
    };
    ready(&mut rig);
    rig.window.simulate_input("z");
    assert_eq!(rig.phrase_line(), None);
    ready(&mut rig);
    rig.click_mic();
    assert_eq!(rig.phrase_line(), Some(LISTENING.into()), "at once");
}

#[gpui::test]
fn a_cancel_and_a_failure_offer_the_download_again(cx: &mut TestAppContext) {
    let (mut rig, fake) = with_phrases("launcher-ui-model-again", cx);
    rig.offers(&fake, downloading(40));
    rig.click_mic();
    rig.press_button();
    rig.offers(&fake, missing());
    assert_eq!(
        (rig.mic(), rig.phrase_line()),
        (Mic::NeedsSetup, Some(MISSING.into()))
    );
    rig.advance(OPEN_GUARD);
    rig.press_button();
    rig.offers(&fake, downloading(40));
    rig.offers(&fake, failed(FailureCause::Network));
    let offline = "Download failed: no internet connection, or it broke. Check the connection, then try again.";
    assert_eq!(
        (rig.mic(), rig.phrase_line()),
        (Mic::NeedsSetup, Some(offline.into()))
    );
    rig.advance(OPEN_GUARD);
    rig.press_button();
    assert_eq!(fake.calls(), ["cancel set up", "set up", "set up"]);
    rig.offers(&fake, downloading(41));
    assert_eq!(
        (rig.mic(), rig.phrase_line()),
        (Mic::SettingUp, progress(41))
    );
}

#[gpui::test]
fn the_button_of_the_line_takes_the_first_click_of_a_row(cx: &mut TestAppContext) {
    let (mut rig, fake) = with_phrases("launcher-ui-model-row", cx);
    rig.offers(&fake, missing());
    rig.click_mic();
    let center = rig.button().expect("drawn").center();
    let (x, y) = (center.x.into(), center.y.into());
    for (click_count, calls) in [(2, &[][..]), (3, &[]), (1, &["set up"]), (2, &[])] {
        rig.click_number(click_count, x, y);
        assert_eq!(fake.calls(), calls, "{click_count}");
    }
}

#[gpui::test]
fn a_double_click_on_download_does_not_cancel_it(cx: &mut TestAppContext) {
    let (mut rig, fake) = with_phrases("launcher-ui-model-double", cx);
    rig.offers(&fake, missing());
    rig.click_mic();
    let center = rig.button().expect("drawn").center();
    let (x, y) = (center.x.into(), center.y.into());
    rig.click_number(1, x, y);
    rig.offers(&fake, downloading(0));
    rig.click_number(2, x, y);
    assert_eq!(fake.calls(), ["set up"]);
    assert_eq!(rig.phrase_line(), progress(0));
}

#[gpui::test]
fn a_download_that_ends_while_the_launcher_is_closed_leaves_only_the_microphone(
    cx: &mut TestAppContext,
) {
    let (mut rig, fake) = with_phrases("launcher-ui-model-closed", cx);
    let shows = |rig: &mut Rig, shown: bool| {
        rig.surface.update(&mut rig.window, |surface, cx| {
            surface.shown = shown;
            cx.notify();
        });
        rig.window.run_until_parked();
    };
    for (end, mic) in [
        (Offer::Ready, Mic::Idle),
        (failed(FailureCause::Network), Mic::NeedsSetup),
        (downloading(80), Mic::SettingUp),
    ] {
        rig.offers(&fake, downloading(40));
        rig.click_mic();
        assert_eq!(rig.phrase_line(), progress(40));
        shows(&mut rig, false);
        rig.offers(&fake, end);
        shows(&mut rig, true);
        rig.work();
        assert_eq!((rig.mic(), rig.phrase_line()), (mic, None));
        assert_eq!(fake.calls(), NO_CALLS, "closing cancels no download");
    }
}

#[gpui::test]
fn a_model_that_goes_or_downloads_elsewhere_changes_the_open_launcher(cx: &mut TestAppContext) {
    let (mut rig, fake) = with_phrases("launcher-ui-model-elsewhere", cx);
    rig.offers(&fake, missing());
    assert_eq!((rig.mic(), rig.has_mark()), (Mic::NeedsSetup, true));
    rig.click_mic();
    rig.offers(&fake, downloading(7));
    assert_eq!(
        (rig.mic(), rig.phrase_line()),
        (Mic::SettingUp, progress(7))
    );
    rig.offers(&fake, Offer::Ready);
    rig.offers(&fake, missing());
    assert_eq!((rig.mic(), rig.phrase_line()), (Mic::NeedsSetup, None));
    rig.click_mic();
    rig.offers(&fake, Offer::Absent);
    assert_eq!((rig.mic(), rig.phrase_line()), (Mic::Absent, None));
    assert_eq!((rig.button(), rig.has_mark()), (None, false));
    assert_eq!(rig.window.debug_bounds("launcher-mic"), None);
}

#[gpui::test]
fn the_button_is_a_tab_stop_that_keys_press_and_keeps_the_keyboard(cx: &mut TestAppContext) {
    let (mut rig, fake) = with_phrases("launcher-ui-model-keys", cx);
    rig.offers(&fake, missing());
    rig.click_mic();
    rig.tab_to_button();
    for (key, offer, call) in [
        ("enter", downloading(0), "set up"),
        ("space", missing(), "cancel set up"),
        ("space", failed(FailureCause::Disk), "set up"),
        ("enter", downloading(0), "set up"),
    ] {
        rig.keys(key);
        assert_eq!(fake.calls(), [call], "{key}");
        rig.offers(&fake, offer);
        assert!(rig.button_focused(), "the next button has it");
        rig.advance(OPEN_GUARD);
    }
    assert!(rig.launched().is_empty(), "Enter opened no tile");
}

#[gpui::test]
fn the_field_gets_the_keyboard_of_a_button_that_went_and_a_late_enter_opens_nothing(
    cx: &mut TestAppContext,
) {
    let (mut rig, fake) = with_phrases("launcher-ui-model-focus", cx);
    for end in [Offer::Ready, Offer::Absent] {
        rig.offers(&fake, downloading(99));
        rig.click_mic();
        rig.tab_to_button();
        rig.advance(OPEN_GUARD);
        rig.offers(&fake, end.clone());
        assert!(rig.field_focused(), "{end:?}");
        rig.keys("enter");
        assert!(rig.launched().is_empty(), "{end:?}: meant for Cancel");
    }
    rig.advance(OPEN_GUARD);
    rig.keys("enter");
    assert_eq!(rig.launched(), ["org.a.mail"]);
}

#[gpui::test]
fn a_second_enter_on_a_button_that_went_with_the_first_opens_nothing(cx: &mut TestAppContext) {
    let (mut rig, fake) = with_phrases("launcher-ui-model-second-enter", cx);
    for end in [Offer::Ready, Offer::Absent] {
        rig.offers(&fake, downloading(99));
        rig.click_mic();
        rig.tab_to_button();
        rig.advance(OPEN_GUARD);
        rig.keys("enter");
        assert_eq!(fake.calls(), ["cancel set up"], "{end:?}");
        rig.offers(&fake, end.clone());
        assert!(rig.field_focused(), "{end:?}");
        rig.keys("enter");
        assert!(rig.launched().is_empty(), "{end:?}: meant for Cancel");
    }
    rig.advance(OPEN_GUARD);
    rig.keys("enter");
    assert_eq!(rig.launched(), ["org.a.mail"]);
}

#[gpui::test]
fn another_focus_stays_when_the_line_goes(cx: &mut TestAppContext) {
    let (mut rig, fake) = with_phrases("launcher-ui-model-other-focus", cx);
    rig.offers(&fake, downloading(99));
    rig.click_mic();
    rig.tab_to_button();
    rig.keys("tab");
    assert!(!rig.button_focused() && !rig.field_focused());
    rig.offers(&fake, Offer::Ready);
    assert!(!rig.field_focused());
}

#[gpui::test]
fn the_line_with_a_button_takes_the_height_its_text_needs(cx: &mut TestAppContext) {
    let (mut rig, fake) = with_phrases("launcher-ui-model-height", cx);
    let before = (rig.chip(Filter::All).top(), rig.section_height());
    let mut heights = Vec::new();
    for width in [308.0, 420.0, 900.0] {
        rig.fit(width);
        let (top, height) = (rig.chip(Filter::All).top(), rig.section_height());
        rig.offers(&fake, missing());
        rig.click_mic();
        let size = rig.window.read(|cx| rig.view.read(cx).phrase_size);
        let room = logic::phrase_height(size);
        let text = size.text;
        assert_eq!(room, text.max(logic::PHRASE_BUTTON_HEIGHT), "{width}");
        let more = room + tokens::GAP;
        assert_eq!(rig.chip(Filter::All).top(), top + px(more), "{width}");
        assert_eq!(rig.section_height(), height + more, "{width}");
        let line = rig.window.debug_bounds("launcher-phrase-line").unwrap();
        let button = rig.button().unwrap();
        assert_eq!(line.size.height, px(text), "{width}: no line is cut");
        assert_eq!(button.size.height, px(logic::PHRASE_BUTTON_HEIGHT));
        assert!(line.right() <= button.left(), "{width}");
        assert_eq!(button.right(), px(width), "at the edge");
        heights.push(size.text);
        rig.offers(&fake, Offer::Ready);
        rig.window.simulate_input("z");
        rig.keys("escape");
    }
    let one = logic::PHRASE_LINE_HEIGHT;
    assert!(heights[0] > one && heights[2] == one, "{heights:?}");
    rig.fit(308.0);
    assert_eq!((rig.chip(Filter::All).top(), rig.section_height()), before);
}

#[gpui::test]
fn a_line_that_moves_the_tiles_by_itself_holds_them(cx: &mut TestAppContext) {
    let (mut rig, fake) = with_phrases("launcher-ui-model-guard", cx);
    rig.offers(&fake, missing());
    rig.click_mic();
    rig.keys("enter");
    assert_eq!(
        rig.launched().len(),
        1,
        "the user's own click holds nothing"
    );
    rig.advance(OPEN_GUARD);
    rig.offers(&fake, missing());
    rig.click_mic();
    rig.offers(&fake, Offer::Ready);
    rig.advance(OPEN_GUARD);
    rig.advance(READY_FOR - OPEN_GUARD);
    rig.work();
    assert_eq!(rig.phrase_line(), None);
    rig.keys("enter");
    assert_eq!(rig.launched().len(), 1, "the list moved up just now");
    rig.advance(OPEN_GUARD);
    rig.keys("enter");
    assert_eq!(rig.launched().len(), 2);
}

#[gpui::test]
fn in_every_language_and_width_the_progress_keeps_one_size_and_no_line_is_cut(
    cx: &mut TestAppContext,
) {
    let mut rig = Rig::ready("launcher-ui-model-locales", Presentation::Window, cx);
    let locales = i18n::available();
    assert_eq!(locales.len(), 12);
    let widths = || {
        [308.0, 900.0]
            .into_iter()
            .chain((200..480).map(|n| n as f32))
    };
    for code in locales {
        let text = |percent: u8| {
            let percent = i18n::text_in(code, "format.percent", &[("value", &percent)]);
            i18n::text_in(code, "ui.phrase.downloading", &[("percent", &percent)])
        };
        let label = i18n::text_in(code, "settings.model.cancel", &[]);
        let mut would_move = false;
        for width in widths() {
            let mut sizes = |widest: Option<String>| {
                [0, 9, 10, 41, 99, 100].map(|percent| {
                    let line = Line {
                        text: text(percent),
                        widest: widest.clone(),
                        spoken: None,
                        is_failure: false,
                        button: Some(SetupButton::Cancel),
                    };
                    rig.window.update(|window, cx| {
                        super::super::phrase_line::size_of(&line, Some(&label), width, window, cx)
                    })
                })
            };
            let steady = sizes(Some(text(100)));
            let own = sizes(None);
            assert_eq!(steady, [steady[0]; 6], "{code} {width}");
            for size in own {
                assert!(size.text <= steady[0].text, "{code} {width}: cut");
            }
            would_move |= own != steady;
        }
        assert!(would_move, "{code}: a width where the digits matter");
    }
}

#[gpui::test]
fn a_download_from_0_to_100_moves_and_holds_no_tile(cx: &mut TestAppContext) {
    let (mut rig, fake) = with_phrases("launcher-ui-model-steady", cx);
    let mut lines = Vec::new();
    // Between these widths the English text goes from two lines to one.
    for width in [308.0, 900.0]
        .into_iter()
        .chain((320..400).step_by(4).map(|n| n as f32))
    {
        rig.fit(width);
        rig.offers(&fake, failed(FailureCause::Network));
        rig.click_mic();
        rig.advance(OPEN_GUARD);
        let before = rig.section_height();
        rig.offers(&fake, downloading(0));
        let height = rig.section_height();
        assert_eq!(rig.holds_tiles(), height != before, "{width}: it appeared");
        rig.advance(OPEN_GUARD);
        let place = (rig.chip(Filter::All), height);
        for percent in 0..=100 {
            rig.offers(&fake, downloading(percent));
            assert_eq!(rig.phrase_line(), progress(percent));
            assert!(!rig.holds_tiles(), "{width}: {percent}");
            let now = (rig.chip(Filter::All), rig.section_height());
            assert_eq!(now, place, "{width}: {percent}");
        }
        lines.push(rig.window.read(|cx| rig.view.read(cx).phrase_size.text));
        rig.offers(&fake, Offer::Ready);
        assert!(rig.holds_tiles(), "{width}: the button went");
        rig.advance(READY_FOR);
        rig.work();
        assert!(rig.holds_tiles(), "{width}: the line went");
        rig.advance(OPEN_GUARD);
    }
    let one = logic::PHRASE_LINE_HEIGHT;
    assert!(
        lines.contains(&one) && lines.contains(&(2.0 * one)),
        "{lines:?}"
    );
}

#[gpui::test]
fn a_failure_is_drawn_whole_beside_its_button_or_alone(cx: &mut TestAppContext) {
    let (mut rig, fake) = with_phrases("launcher-ui-failure-whole", cx);
    let reason = "Nothing heard. Say the phrase again, a little closer to the microphone.";
    let mut wraps = Vec::new();
    for width in [230.0, 308.0, 900.0] {
        rig.fit(width);
        for has_button in [true, false] {
            let (top, height) = (rig.chip(Filter::All).top(), rig.section_height());
            if has_button {
                rig.offers(&fake, failed(FailureCause::DiskFull));
                rig.click_mic();
            } else {
                rig.click_mic();
                rig.hears(&fake, not_heard(reason));
            }
            let at = format!("{width}, button: {has_button}");
            let text = rig.phrase_line().expect(&at);
            assert_eq!(rig.button().is_some(), has_button, "{at}");
            let line = rig.window.debug_bounds("launcher-phrase-line").unwrap();
            let words = rig
                .window
                .debug_bounds("launcher-phrase-line-text")
                .unwrap();
            let whole =
                (rig.window).update(|_, cx| failure_height(&text, line.size.width.into(), cx));
            assert_eq!(line.size.height, px(whole), "{at}");
            assert_eq!(words.size.height, px(whole), "{at}");
            let room = match has_button {
                true => whole.max(logic::PHRASE_BUTTON_HEIGHT),
                false => whole,
            };
            let more = room + tokens::GAP;
            assert_eq!(rig.chip(Filter::All).top(), top + px(more), "{at}");
            assert_eq!(rig.section_height(), height + more, "{at}");
            wraps.push(whole > FAILURE_LINE_HEIGHT);
            rig.offers(&fake, Offer::Ready);
            rig.window.simulate_input("z");
            rig.keys("escape");
        }
    }
    assert!(wraps.contains(&true) && wraps.contains(&false), "{wraps:?}");
}

#[gpui::test]
fn a_quick_second_press_on_download_does_not_cancel_it(cx: &mut TestAppContext) {
    let (mut rig, fake) = with_phrases("launcher-ui-model-twice", cx);
    let instant = Duration::from_millis(1);
    for key in ["enter", "space"] {
        rig.offers(&fake, missing());
        rig.click_mic();
        rig.tab_to_button();
        rig.advance(OPEN_GUARD);
        rig.keys(key);
        rig.offers(&fake, downloading(0));
        rig.keys(key);
        assert_eq!(fake.calls(), ["set up"], "{key}");
        rig.advance(OPEN_GUARD - instant);
        rig.offers(&fake, downloading(1));
        rig.window.simulate_keystrokes(key);
        rig.advance(instant);
        rig.release(key);
        assert_eq!(fake.calls(), NO_CALLS, "{key}: just before the end");
        rig.keys(key);
        assert_eq!(
            fake.calls(),
            ["cancel set up"],
            "{key}: a percent is no change"
        );
        rig.offers(&fake, Offer::Ready);
        rig.advance(READY_FOR);
        rig.work();
    }
    rig.offers(&fake, missing());
    rig.click_mic();
    rig.press_button();
    rig.offers(&fake, downloading(0));
    rig.press_button();
    assert_eq!(fake.calls(), ["set up"], "the mouse");
    rig.advance(OPEN_GUARD);
    rig.press_button();
    assert_eq!(fake.calls(), ["cancel set up"], "the mouse, later");
}

#[gpui::test]
fn a_press_on_a_button_that_became_another_before_the_release_does_nothing(
    cx: &mut TestAppContext,
) {
    let (mut rig, fake) = with_phrases("launcher-ui-model-held", cx);
    for (then, call) in [
        (failed(FailureCause::Network), None),
        (missing(), None),
        (downloading(41), Some("cancel set up")),
    ] {
        rig.offers(&fake, downloading(40));
        rig.click_mic();
        rig.advance(OPEN_GUARD);
        let center = rig.button().expect("drawn").center();
        rig.mouse_down(center);
        rig.offers(&fake, then.clone());
        rig.advance(OPEN_GUARD);
        rig.mouse_up(center);
        assert_eq!(fake.calls(), Vec::from_iter(call), "{then:?}: the mouse");
        rig.offers(&fake, downloading(40));
        rig.advance(OPEN_GUARD);
        rig.tab_to_button();
        for is_held in [false, true] {
            rig.enter_down(is_held);
            rig.offers(&fake, then.clone());
            rig.advance(OPEN_GUARD);
        }
        rig.enter_down(true);
        rig.release("enter");
        assert_eq!(fake.calls(), Vec::from_iter(call), "{then:?}: a held Enter");
        rig.keys("enter");
        assert_eq!(fake.calls().len(), 1, "{then:?}: a new press");
        assert!(rig.launched().is_empty());
        rig.reopen();
    }
}

#[gpui::test]
fn a_change_that_is_not_drawn_yet_makes_no_release_act(cx: &mut TestAppContext) {
    let (mut rig, fake) = with_phrases("launcher-ui-model-undrawn", cx);
    rig.offers(&fake, downloading(99));
    rig.click_mic();
    rig.advance(OPEN_GUARD);
    let button = rig.button().expect("drawn").center();
    let mic = rig
        .window
        .debug_bounds("launcher-mic")
        .expect("drawn")
        .center();
    for (at, now) in [(button, failed(FailureCause::Network)), (mic, Offer::Ready)] {
        rig.mouse_down(at);
        fake.offer.replace(now);
        rig.mouse_up(at);
        assert_eq!(fake.calls(), NO_CALLS);
        rig.offers(&fake, downloading(99));
        rig.advance(OPEN_GUARD);
    }
}

#[gpui::test]
fn a_press_on_a_microphone_that_changed_before_the_release_does_nothing(cx: &mut TestAppContext) {
    let (mut rig, fake) = with_phrases("launcher-ui-mic-held", cx);
    let at = rig
        .window
        .debug_bounds("launcher-mic")
        .expect("drawn")
        .center();
    for before in [downloading(99), missing()] {
        rig.offers(&fake, before.clone());
        rig.mouse_down(at);
        rig.offers(&fake, Offer::Ready);
        rig.mouse_up(at);
        assert_eq!((rig.mic(), fake.calls()), (Mic::Idle, vec![]), "{before:?}");
    }
    rig.offers(&fake, downloading(99));
    rig.keys("tab");
    assert!(!rig.field_focused());
    rig.enter_down(false);
    rig.offers(&fake, Offer::Ready);
    rig.enter_down(true);
    rig.release("enter");
    assert_eq!(
        (rig.mic(), fake.calls()),
        (Mic::Idle, vec![]),
        "a held Enter"
    );
    rig.keys("enter");
    assert_eq!(fake.calls(), ["start 1"], "it kept the keyboard");
    rig.mouse_down(at);
    rig.hears(&fake, not_heard("nothing"));
    rig.mouse_up(at);
    assert_eq!(rig.mic(), Mic::Idle, "a click to stop starts no other");
    assert_eq!(fake.calls(), ["cancel 1"]);
    rig.click_mic();
    assert_eq!(fake.calls(), ["start 2"]);
}
