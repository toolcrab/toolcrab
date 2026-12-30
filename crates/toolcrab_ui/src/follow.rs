//! A model that follows a service's changes on the main thread: the service calls a change
//! callback from any thread, the model takes the service's state at once and then at most once
//! per [`UPDATE_GAP`], always the latest, and redraws only when something it holds changed.

use std::sync::Arc;
use std::time::Duration;

use futures::StreamExt;
use futures::channel::mpsc::{self, UnboundedReceiver};
use gpui::{App, Entity};

/// The shortest time between two updates of a following model (a download reports often).
pub const UPDATE_GAP: Duration = Duration::from_millis(100);

/// The change callback a service calls from any thread.
pub type OnChange = Arc<dyn Fn() + Send + Sync>;

/// The changes a service reported through its [`OnChange`], not yet taken.
pub struct Changes(UnboundedReceiver<()>);

/// A callback to give the service and the changes it reports. Give the callback before the
/// model reads the service's first state, so no change between the two is lost.
pub fn changes() -> (OnChange, Changes) {
    let (sender, receiver) = mpsc::unbounded();
    let on_change: OnChange = Arc::new(move || {
        let _ = sender.unbounded_send(());
    });
    (on_change, Changes(receiver))
}

impl Changes {
    /// Runs `update` on `model` for each change: at once after a quiet time, else once the
    /// [`UPDATE_GAP`] since the last update is over, once for every change reported meanwhile.
    /// `update` takes the service's state and says whether it changed; only then is the model
    /// notified. Ends once the model is gone or the service dropped its callback (replaced it).
    pub fn follow<T: 'static>(
        self,
        model: &Entity<T>,
        mut update: impl FnMut(&mut T) -> bool + 'static,
        cx: &mut App,
    ) {
        let Changes(mut changes) = self;
        let weak = model.downgrade();
        cx.spawn(async move |cx| {
            while changes.next().await.is_some() {
                while changes.try_recv().is_ok() {}
                let alive = weak.update(cx, |model, cx| {
                    if update(model) {
                        cx.notify();
                    }
                });
                if alive.is_err() {
                    return;
                }
                cx.background_executor().timer(UPDATE_GAP).await;
            }
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};

    use gpui::{AppContext, TestAppContext};

    use super::*;

    /// What the model holds and how often it was updated.
    #[derive(Default)]
    struct Model {
        seen: u32,
        updates: u32,
    }

    struct Follower {
        model: Entity<Model>,
        on_change: Option<OnChange>,
        /// The service's state, as the test sets it.
        state: Arc<AtomicU32>,
        notified: Arc<AtomicU32>,
        /// Held by the follow loop's update while the loop runs.
        running: Arc<()>,
    }

    fn start(cx: &mut TestAppContext) -> Follower {
        let state = Arc::new(AtomicU32::new(0));
        let notified = Arc::new(AtomicU32::new(0));
        let running = Arc::new(());
        let (on_change, changes) = changes();
        let model = cx.update(|cx| {
            let model = cx.new(|_| Model::default());
            let counted = notified.clone();
            cx.observe(&model, move |_, _| {
                counted.fetch_add(1, Ordering::SeqCst);
            })
            .detach();
            let (read, held) = (state.clone(), running.clone());
            changes.follow(
                &model,
                move |model| {
                    let _ = &held;
                    model.updates += 1;
                    let now = read.load(Ordering::SeqCst);
                    let changed = model.seen != now;
                    model.seen = now;
                    changed
                },
                cx,
            );
            model
        });
        Follower {
            model,
            on_change: Some(on_change),
            state,
            notified,
            running,
        }
    }

    impl Follower {
        fn change(&self, to: u32) {
            self.state.store(to, Ordering::SeqCst);
            (self.on_change.as_ref().unwrap())();
        }

        /// After `elapsed`: (the state the model holds, its updates, its notifications).
        fn after(&self, elapsed: Duration, cx: &mut TestAppContext) -> (u32, u32, u32) {
            cx.executor().advance_clock(elapsed);
            cx.run_until_parked();
            cx.update(|cx| {
                let model = self.model.read(cx);
                (
                    model.seen,
                    model.updates,
                    self.notified.load(Ordering::SeqCst),
                )
            })
        }

        fn loop_runs(&self) -> bool {
            Arc::strong_count(&self.running) > 1
        }
    }

    #[gpui::test]
    fn nothing_happens_without_a_change(cx: &mut TestAppContext) {
        let follower = start(cx);
        assert_eq!(follower.after(UPDATE_GAP * 10, cx), (0, 0, 0));
        assert!(follower.loop_runs());
    }

    #[gpui::test]
    fn the_first_change_is_taken_at_once(cx: &mut TestAppContext) {
        let follower = start(cx);
        follower.change(1);
        assert_eq!(follower.after(Duration::ZERO, cx), (1, 1, 1));
    }

    #[gpui::test]
    fn changes_within_the_gap_come_as_one_update_with_the_latest_state(cx: &mut TestAppContext) {
        let follower = start(cx);
        follower.change(1);
        assert_eq!(follower.after(Duration::ZERO, cx), (1, 1, 1));
        for state in 2..=5 {
            follower.change(state);
        }
        let before = UPDATE_GAP - Duration::from_millis(1);
        assert_eq!(follower.after(before, cx), (1, 1, 1), "not before the gap");
        assert_eq!(
            follower.after(Duration::from_millis(1), cx),
            (5, 2, 2),
            "the last one is not lost"
        );
        assert_eq!(follower.after(UPDATE_GAP * 10, cx), (5, 2, 2), "once");
    }

    #[gpui::test]
    fn a_change_after_a_quiet_time_is_taken_at_once(cx: &mut TestAppContext) {
        let follower = start(cx);
        follower.change(1);
        follower.after(UPDATE_GAP * 3, cx);
        follower.change(2);
        assert_eq!(follower.after(Duration::ZERO, cx), (2, 2, 2));
    }

    #[gpui::test]
    fn an_update_that_changed_nothing_does_not_notify(cx: &mut TestAppContext) {
        let follower = start(cx);
        follower.change(0);
        assert_eq!(follower.after(Duration::ZERO, cx), (0, 1, 0));
        follower.change(0);
        assert_eq!(follower.after(UPDATE_GAP, cx), (0, 2, 0));
    }

    #[gpui::test]
    fn a_dropped_callback_ends_the_loop_after_the_change_already_sent(cx: &mut TestAppContext) {
        let mut follower = start(cx);
        follower.change(1);
        follower.after(Duration::ZERO, cx);
        follower.change(2);
        follower.on_change = None;
        assert_eq!(
            follower.after(UPDATE_GAP, cx),
            (2, 2, 2),
            "the change sent before is still taken"
        );
        assert!(follower.loop_runs(), "in its gap");
        assert_eq!(follower.after(UPDATE_GAP, cx), (2, 2, 2));
        assert!(!follower.loop_runs());
    }

    #[gpui::test]
    fn the_loop_ends_once_the_model_is_gone(cx: &mut TestAppContext) {
        let follower = start(cx);
        let Follower {
            model,
            on_change,
            running,
            ..
        } = follower;
        drop(model);
        cx.run_until_parked();
        (on_change.unwrap())();
        cx.run_until_parked();
        assert_eq!(Arc::strong_count(&running), 1);
    }
}
