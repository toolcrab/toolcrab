//! Keep-awake's [`FeatureUi`]: its quick-strip button, and the attention item after a switch-on
//! that failed or did not last.

use std::rc::Rc;

use gpui::{App, AsyncApp, Global, Subscription};
use serde_json::json;
use toolcrab_core::Command;
use toolcrab_core::fault::Cause;
use toolcrab_platform::TrayMark;
use toolcrab_ui::attention::{self, Item, Target, Tone};
use toolcrab_ui::fault::reason_in;
use toolcrab_ui::feature::{Action, FeatureUi, HasUi, OnChange, QuickSpec, Run, Toggle};
use toolcrab_ui::i18n::{locale, text_in};
use toolcrab_ui::{Lucide, QuickItem, ShowSection, host, key, t};

use crate::service::{Failure, Problem};
use crate::ui::{QUICK_ID, RECHECK};
use crate::{AwakeFeature, AwakeHandle, Changes, SET};

/// The keep-awake state, for its quick-strip button.
pub struct AwakeUi(pub AwakeHandle);

impl Global for AwakeUi {}

/// Keep-awake's UI, holding the feature's handle.
pub struct AwakeFeatureUi {
    handle: AwakeHandle,
}

impl HasUi for AwakeFeature {
    fn ui(&self) -> Rc<dyn FeatureUi> {
        Rc::new(AwakeFeatureUi {
            handle: self.awake_handle(),
        })
    }
}

impl FeatureUi for AwakeFeatureUi {
    fn id(&self) -> &'static str {
        "awake"
    }

    fn install(&self, cx: &mut App) {
        cx.set_global(AwakeUi(self.handle.clone()));
    }

    fn tray_mark(&self, cx: &App) -> Option<TrayMark> {
        let on = cx.try_global::<AwakeUi>()?.0.is_on();
        on.then_some(TrayMark::Awake)
    }

    /// Waits for the handle's change signal; while keep awake is on it also looks again every
    /// [`RECHECK`], since the process may end by itself. Off, nothing wakes it.
    fn observe_quick(&self, on_change: OnChange, cx: &mut App) -> Option<Subscription> {
        let handle = self.handle.clone();
        let mut changes = handle.changes();
        let task = cx.spawn(async move |cx| {
            let mut shown = handle.is_on();
            while look_again(&mut changes, shown, cx).await {
                let on = handle.is_on();
                if on != shown {
                    shown = on;
                    cx.update(|cx| on_change(cx));
                }
            }
        });
        Some(Subscription::new(move || drop(task)))
    }

    fn attention_rank(&self) -> u32 {
        28
    }

    fn attention(&self, _: &App) -> Vec<Item> {
        failed_items(self.handle.failure())
    }

    /// Looks as [`Self::observe_quick`] does, so an end by itself is told where no button shows.
    fn observe_attention(&self, on_change: OnChange, cx: &mut App) -> Option<Subscription> {
        let handle = self.handle.clone();
        let mut changes = handle.changes();
        let mut told = handle.failure();
        let task = cx.spawn(async move |cx| {
            let mut on = handle.is_on();
            while look_again(&mut changes, on, cx).await {
                on = handle.is_on();
                let failure = handle.failure();
                if failure != told {
                    told = failure;
                    cx.update(|cx| on_change(cx));
                }
            }
        });
        Some(Subscription::new(move || drop(task)))
    }

    fn quick_items(&self) -> Vec<QuickSpec> {
        vec![QuickSpec {
            id: QUICK_ID,
            title_key: key!("awake.quick.title"),
            rank: 30,
            default: true,
            actions: &["awake.set", "awake.status"],
            needs: None,
            automatic_only: false,
        }]
    }

    fn actions(&self, _: &App) -> Vec<Action> {
        vec![action(self.handle.is_on())]
    }

    fn build_quick(
        &self,
        ids: &[&str],
        _show_section: &ShowSection,
        cx: &mut App,
    ) -> Vec<QuickItem> {
        if !ids.contains(&QUICK_ID) {
            return Vec::new();
        }
        let handle = cx.global::<AwakeUi>().0.clone();
        vec![crate::ui::quick_item(
            handle,
            Rc::new(host::dispatch_from_quick),
            cx,
        )]
    }
}

/// Waits until the state has to be read again: at the next change, and while keep awake is `on`
/// at most [`RECHECK`]. False once the change signal is closed.
async fn look_again(changes: &mut Changes, on: bool, cx: &AsyncApp) -> bool {
    if !on {
        return changes.next().await.is_some();
    }
    let timer = cx.background_executor().timer(RECHECK);
    futures::future::select(Box::pin(changes.next()), timer).await;
    true
}

/// Keep-awake's item after its last switch-on failed or did not last: why, with a button that
/// tries again; the number brings a dismissed item back at the next failure.
pub fn failed_items(failure: Option<Failure>) -> Vec<Item> {
    let Some(Failure { problem, number }) = failure else {
        return Vec::new();
    };
    vec![Item {
        source: "awake",
        id: lead_key(problem).trim_start_matches("attention."),
        count: None,
        file: None,
        agent: None,
        tone: Tone::Error,
        text: failure_sentence_in(&locale(), problem),
        target: Target::Tool("awake"),
        activity: None,
        action: Some(attention::Action {
            label: key!("attention.action.try_again"),
            command: Some(SET),
        }),
        dismissible: true,
        version: Some(number.to_string()),
    }]
}

/// The key of what happened, without why: the start of [`failure_sentence_in`].
fn lead_key(problem: Problem) -> &'static str {
    match problem {
        Problem::EndedByItself => key!("attention.awake.ended"),
        Problem::NoWay
        | Problem::Refused
        | Problem::NoPermission
        | Problem::TimedOut
        | Problem::Unexpected => key!("attention.awake.failed"),
    }
}

/// The whole sentence about a switch-on that failed or did not last, in the language `locale`:
/// what happened, why, and what to do.
///
/// Decision record: `docs/adr/0140-failures-say-why-in-the-apps-language.md`.
fn failure_sentence_in(locale: &str, problem: Problem) -> String {
    let reason = match problem {
        Problem::EndedByItself => return text_in(locale, key!("awake.failure.ended"), &[]),
        Problem::NoWay => text_in(locale, key!("awake.failure.no_way"), &[]),
        Problem::Refused => text_in(locale, key!("awake.failure.refused"), &[]),
        Problem::NoPermission => reason_in(locale, Cause::NoPermission),
        Problem::TimedOut => reason_in(locale, Cause::TimedOut),
        Problem::Unexpected => reason_in(locale, Cause::Other),
    };
    text_in(locale, key!("awake.failure.text"), &[("reason", &reason)])
}

/// Keep awake as a toggle that is `on` or off now.
fn action(on: bool) -> Action {
    Action {
        id: "awake.toggle".into(),
        title: t!("awake.quick.title").into(),
        icon: Lucide::Coffee,
        toggle: Some(Toggle {
            on,
            word: if on {
                t!("ui.toggle.on")
            } else {
                t!("ui.toggle.off")
            }
            .into(),
        }),
        run: Run::Command(Command::new(SET, json!({}))),
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use gpui::prelude::*;
    use gpui::{Context, TestAppContext, Window, div, px};
    use toolcrab_core::Feature;
    use toolcrab_ui::attention::{Attention, row, row_height};
    use toolcrab_ui::failure_line::FAILURE_LINE_HEIGHT;
    use toolcrab_ui::testing::check_actions;

    use super::*;
    use crate::service::tests::FakeSpawner;

    const PROBLEMS: [Problem; 6] = [
        Problem::NoWay,
        Problem::Refused,
        Problem::NoPermission,
        Problem::TimedOut,
        Problem::Unexpected,
        Problem::EndedByItself,
    ];

    fn set(feature: &mut AwakeFeature, args: serde_json::Value) -> anyhow::Result<bool> {
        let answer = feature.handle(Command::new(SET, args))?;
        Ok(answer["on"].as_bool().unwrap())
    }

    #[gpui::test]
    fn a_failed_start_is_told_until_a_good_one_or_a_switch_off(cx: &mut TestAppContext) {
        let spawner = FakeSpawner::default();
        let mut feature = AwakeFeature::with_spawner(Box::new(spawner.clone()));
        feature.start().unwrap();
        let ui = feature.ui();
        let told = Rc::new(Cell::new(0));
        let count = told.clone();
        let _observed = cx.update(|cx| {
            let on_change: OnChange = Rc::new(move |_| count.set(count.get() + 1));
            ui.observe_attention(on_change, cx)
        });
        let check = |shown: Option<&str>, times: usize, step: &str| {
            cx.run_until_parked();
            let items = cx.update(|cx| ui.attention(cx));
            let versions: Vec<_> = items.iter().map(|item| item.version.as_deref()).collect();
            assert_eq!(versions, Vec::from_iter(shown.map(Some)), "{step}");
            for item in &items {
                assert_eq!(
                    item.text,
                    "Keep awake did not switch on: the system refused it or could not do it. \
                     Try again.",
                    "{step}"
                );
            }
            assert_eq!(told.get(), times, "{step}: told of");
        };
        check(None, 0, "at start");
        spawner.0.lock().unwrap().fail = true;
        let error = set(&mut feature, json!({})).unwrap_err().to_string();
        assert!(error.contains("os error 13"), "an agent reads why: {error}");
        assert!(!feature.awake_handle().is_on());
        check(Some("1"), 1, "failed");
        set(&mut feature, json!({ "on": true })).unwrap_err();
        check(Some("2"), 2, "failed again");
        assert!(!set(&mut feature, json!({ "on": false })).unwrap());
        check(None, 3, "switched off");
        set(&mut feature, json!({})).unwrap_err();
        check(Some("3"), 4, "failed once more");
        spawner.0.lock().unwrap().fail = false;
        assert!(set(&mut feature, json!({})).unwrap());
        check(None, 5, "on");
        assert!(!set(&mut feature, json!({})).unwrap());
        check(None, 5, "off again");
        spawner.0.lock().unwrap().fail = true;
        set(&mut feature, json!({})).unwrap_err();
        check(Some("4"), 6, "failed before the module stops");
        feature.stop();
        check(None, 7, "the module is off");
    }

    #[gpui::test]
    fn an_end_by_itself_is_told_within_a_recheck_and_goes_as_a_failed_start_does(
        cx: &mut TestAppContext,
    ) {
        let spawner = FakeSpawner::default();
        let mut feature = AwakeFeature::with_spawner(Box::new(spawner.clone()));
        feature.start().unwrap();
        let ui = feature.ui();
        let told = Rc::new(Cell::new(0));
        let count = told.clone();
        let _observed = cx.update(|cx| {
            let on_change: OnChange = Rc::new(move |_| count.set(count.get() + 1));
            ui.observe_attention(on_change, cx)
        });
        let check = |shown: Option<&str>, times: usize, step: &str| {
            cx.run_until_parked();
            let items = cx.update(|cx| ui.attention(cx));
            let versions: Vec<_> = items.iter().map(|item| item.version.as_deref()).collect();
            assert_eq!(versions, Vec::from_iter(shown.map(Some)), "{step}");
            for item in &items {
                assert_eq!(item.id, "awake.ended", "{step}");
                assert_eq!(
                    item.text,
                    "Keep awake switched off by itself: the system ended it. Switch it on again.",
                    "{step}"
                );
            }
            assert_eq!(told.get(), times, "{step}: told of");
        };
        let end = || {
            spawner.0.lock().unwrap().exit = true;
            cx.executor().advance_clock(RECHECK);
        };
        assert!(set(&mut feature, json!({})).unwrap());
        cx.run_until_parked();
        cx.executor().advance_clock(RECHECK * 3);
        check(None, 0, "on and it lasts");
        spawner.0.lock().unwrap().exit = true;
        check(None, 0, "ended, not looked at yet");
        cx.executor().advance_clock(RECHECK);
        check(Some("1"), 1, "ended by itself");
        cx.executor().advance_clock(RECHECK * 3);
        check(Some("1"), 1, "told once");
        assert!(set(&mut feature, json!({})).unwrap());
        check(None, 2, "a good switch-on");
        end();
        check(Some("2"), 3, "ended again");
        assert!(!set(&mut feature, json!({ "on": false })).unwrap());
        check(None, 4, "switched off");
        assert!(set(&mut feature, json!({})).unwrap());
        check(None, 4, "on once more");
        assert!(!set(&mut feature, json!({})).unwrap());
        end();
        check(None, 4, "the user switched it off");
        assert!(set(&mut feature, json!({})).unwrap());
        check(None, 4, "on before the module stops");
        feature.stop();
        end();
        check(None, 4, "the module stopped it");
        feature.start().unwrap();
        assert!(set(&mut feature, json!({})).unwrap());
        check(None, 4, "on in the module started again");
        end();
        check(Some("3"), 5, "ended a third time");
        feature.stop();
        check(None, 6, "the module is off");
    }

    #[test]
    fn a_failure_is_an_error_whose_button_tries_again() {
        assert!(failed_items(None).is_empty());
        let feature = AwakeFeature::with_spawner(Box::new(FakeSpawner::default()));
        for (problem, number) in PROBLEMS.into_iter().zip(1..) {
            let items = failed_items(Some(Failure { problem, number }));
            let [item] = items.as_slice() else {
                panic!("{items:?}");
            };
            assert_eq!(item.source, feature.id());
            let ended = problem == Problem::EndedByItself;
            let id = if ended { "awake.ended" } else { "awake.failed" };
            assert_eq!(item.id, id, "{problem:?}");
            assert_eq!(item.tone, Tone::Error);
            assert_eq!(item.action().command, Some(SET));
            assert!(item.dismissible);
            let mut kept = Attention::default();
            kept.set(feature.id(), items.clone());
            assert_eq!(kept.count(), 1, "the source is the feature");
            let again = failed_items(Some(Failure {
                problem,
                number: number + 1,
            }));
            assert_ne!(again[0].state(), item.state(), "a new one is not dismissed");
        }
        assert_eq!(
            text_in("en", "attention.awake.failed", &[]),
            "Keep awake did not switch on",
            "what `attention.list` says"
        );
        assert_eq!(
            text_in("en", "attention.awake.ended", &[]),
            "Keep awake switched off by itself"
        );
    }

    #[test]
    fn each_problem_has_a_sentence_of_its_own_in_each_language() {
        for language in toolcrab_ui::i18n::LANGUAGES {
            let code = language.code;
            let texts = PROBLEMS.map(|problem| failure_sentence_in(code, problem));
            for (n, (problem, text)) in PROBLEMS.into_iter().zip(&texts).enumerate() {
                let lead = text_in(code, lead_key(problem), &[]);
                assert!(text.starts_with(&lead), "{code}: {text}");
                assert!(text.ends_with(['.', '。']), "{code}: {text}");
                for raw in ["%{", "awake.failure", "os error", "ortal"] {
                    assert!(!text.contains(raw), "{code}: {text}");
                }
                assert!(!texts[..n].contains(text), "{code}: {text} twice");
                assert!(
                    code == "en" || *text != failure_sentence_in("en", problem),
                    "{text} untranslated in {code}"
                );
            }
        }
    }

    struct Shown(Item, f32);

    impl Render for Shown {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let line = row("failed", 0, &self.0, Rc::new(|_, _, _| {}), cx);
            div().flex().flex_col().w(px(self.1)).child(line)
        }
    }

    #[gpui::test]
    fn the_whole_sentence_is_drawn_and_its_height_counted_at_a_narrow_width(
        cx: &mut TestAppContext,
    ) {
        cx.update(gpui_component::init);
        for (problem, width) in PROBLEMS.into_iter().flat_map(|p| [(p, 160.0), (p, 280.0)]) {
            let item = failed_items(Some(Failure { problem, number: 1 })).remove(0);
            let shown = Shown(item.clone(), width);
            let (_, cx) = cx.add_window_view(|_, _| shown);
            cx.run_until_parked();
            let drawn = cx.debug_bounds("failed-row-0").unwrap();
            let line = cx.debug_bounds("attention-item").unwrap();
            let words = cx.debug_bounds("attention-item-text").unwrap();
            let measured = cx.update(|_, cx| row_height(&item, width, cx));
            let at = format!("{problem:?} at {width}");
            assert_eq!(f32::from(drawn.size.height), measured, "{at}");
            assert!(measured >= 2.0 * FAILURE_LINE_HEIGHT, "{at}: {measured}");
            assert_eq!(words.size.height, line.size.height, "{at}: not cut");
            assert!(words.right() <= px(width), "{at}: {words:?}");
        }
    }

    #[test]
    fn the_action_toggles_and_tells_the_state() {
        let commands = AwakeFeature::with_spawner(Box::new(FakeSpawner::default())).commands();
        for on in [true, false] {
            let action = action(on);
            let word = if on { "On" } else { "Off" }.into();
            assert_eq!(action.toggle, Some(Toggle { on, word }));
            check_actions(&[action], &commands);
        }
    }

    #[test]
    fn the_ui_is_the_feature_s_and_declares_only_its_default_quick_button() {
        let feature = AwakeFeature::with_spawner(Box::new(FakeSpawner::default()));
        let ui = feature.ui();
        assert_eq!(ui.id(), feature.id());
        assert_eq!(
            ui.quick_items(),
            [QuickSpec {
                id: "awake.keep",
                title_key: "awake.quick.title",
                rank: 30,
                default: true,
                actions: &["awake.set", "awake.status"],
                needs: None,
                automatic_only: false,
            }]
        );
        assert!(ui.section().is_none());
        assert!(ui.widgets().is_empty());
        assert!(ui.settings_page().is_none());
        assert!(ui.live("anything").is_none());
    }
}
