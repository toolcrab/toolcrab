//! The microphone while the speech model is not there: its button, the line under the field and
//! the button in that line.

use toolcrab_ui::phrase::{DownloadFailure, FailureCause, READY_FOR};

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
    let disk_full = Some("Download failed: the disk is full".to_string());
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
    rig.press_button();
    rig.offers(&fake, downloading(40));
    rig.offers(&fake, failed(FailureCause::Network));
    let offline = "Download failed: no internet connection, or it broke";
    assert_eq!(
        (rig.mic(), rig.phrase_line()),
        (Mic::NeedsSetup, Some(offline.into()))
    );
    rig.press_button();
    assert_eq!(fake.calls(), ["cancel set up", "set up", "set up"]);
    rig.offers(&fake, downloading(41));
    assert_eq!(
        (rig.mic(), rig.phrase_line()),
        (Mic::SettingUp, progress(41))
    );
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
        let text = size.lines as f32 * logic::PHRASE_LINE_HEIGHT;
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
        heights.push(size.lines);
        rig.offers(&fake, Offer::Ready);
        rig.window.simulate_input("z");
        rig.keys("escape");
    }
    assert!(heights[0] > 1 && heights[2] == 1, "{heights:?}");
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
