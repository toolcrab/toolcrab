//! "Allow once": an allowed agent's call refused only because the agent may not read the clipboard
//! history ([`crate::agents::permission::decide`]) or because a switch its command needs is off
//! (the command guard of [`crate::settings_commands`]) becomes a request the user may allow.
//! Allowed, the same call (agent key, command, arguments as the guard compares them) passes the
//! rules the user was shown, once. Nothing else is bypassed and nothing is saved: requests and
//! grants live in memory, and a change of the agent's record drops them.

use std::time::{Duration, Instant};

use gpui::{App, Global};
use serde_json::Value;
use toolcrab_core::{CommandError, ErrorCode};

/// How long a request waits, a grant stays usable and a dismissal keeps the call from asking.
pub const LIFETIME: Duration = Duration::from_secs(5 * 60);
/// Most requests waiting at once per agent key.
pub const MAX_WAITING: usize = 5;

/// An allowed agent's call on its way to the guard: the agent's record key and the refusal
/// [`crate::agents::permission::decide`] gave it for reading the clipboard history, if any.
#[derive(Debug, Clone)]
pub struct Call {
    pub key: &'static str,
    pub reads: Option<CommandError>,
}

/// A rule a request needs the user to set aside for one call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rule {
    /// The agent's record does not allow reading the clipboard history.
    ClipboardReads,
    /// The `[agents]` switch with this key is off (a [`toolcrab_core::Gate`]'s switch).
    Switch(&'static str),
}

/// A call the user may allow once.
#[derive(Debug, Clone, PartialEq)]
pub struct Request {
    pub id: u64,
    /// The agent's record key ([`crate::agents::permission::key()`]).
    pub agent: &'static str,
    pub command: String,
    /// The agent log's one-line summary of the call (it leaves out a clipboard entry).
    pub summary: String,
    pub rules: Vec<Rule>,
    pub asked: Instant,
    /// The arguments as compared (a clipboard entry by its lasting name).
    args: Value,
    state: State,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Waiting,
    /// Allowed at this time; used up by the first matching call.
    Granted(Instant),
    /// Dismissed at this time; the same call does not ask again meanwhile.
    Dismissed(Instant),
}

impl Request {
    fn is(&self, agent: &str, command: &str, args: &Value) -> bool {
        self.agent == agent && self.command == command && &self.args == args
    }

    /// The arguments as compared; only the user's own window shows what they name.
    pub fn args(&self) -> &Value {
        &self.args
    }

    /// Whether every rule in `rules` is one the user was shown.
    fn covers(&self, rules: &[Rule]) -> bool {
        rules.iter().all(|rule| self.rules.contains(rule))
    }

    fn live(&self, now: Instant) -> bool {
        let since = match self.state {
            State::Waiting => self.asked,
            State::Granted(at) | State::Dismissed(at) => at,
        };
        now.saturating_duration_since(since) < LIFETIME
    }
}

/// What asking about a call came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Asked {
    /// A new request with this id waits.
    New(u64),
    /// The same call waits already.
    Waiting,
    /// The user dismissed the same call less than [`LIFETIME`] ago.
    Declined,
    /// The agent has [`MAX_WAITING`] requests waiting; nothing was recorded.
    Full,
}

/// The requests and grants, oldest first. What has expired at `now` never counts.
#[derive(Debug, Default)]
pub struct Once {
    requests: Vec<Request>,
    next: u64,
}

impl Global for Once {}

impl Once {
    fn expire(&mut self, now: Instant) {
        self.requests.retain(|request| request.live(now));
    }

    /// Asks the user about agent `agent`'s call of `command` with `args`, refused by `rules`;
    /// `summary` is called only for a new request.
    pub fn ask(
        &mut self,
        now: Instant,
        agent: &'static str,
        command: &str,
        args: Value,
        rules: Vec<Rule>,
        summary: impl FnOnce() -> String,
    ) -> Asked {
        self.expire(now);
        self.requests.retain(|r| {
            !r.is(agent, command, &args)
                || matches!(r.state, State::Dismissed(_))
                || r.covers(&rules)
        });
        if let Some(same) = self.requests.iter().find(|r| r.is(agent, command, &args)) {
            return match same.state {
                State::Dismissed(_) => Asked::Declined,
                State::Waiting | State::Granted(_) => Asked::Waiting,
            };
        }
        let waiting = self
            .requests
            .iter()
            .filter(|r| r.agent == agent && r.state == State::Waiting)
            .count();
        if waiting >= MAX_WAITING {
            return Asked::Full;
        }
        self.next += 1;
        self.requests.push(Request {
            id: self.next,
            agent,
            command: command.to_string(),
            summary: summary(),
            rules,
            asked: now,
            args,
            state: State::Waiting,
        });
        Asked::New(self.next)
    }

    /// Turns waiting request `id` into a grant; false when no such request waits.
    pub fn allow(&mut self, now: Instant, id: u64) -> bool {
        self.settle(now, id, State::Granted(now))
    }

    /// Dismisses waiting request `id`; false when no such request waits.
    pub fn dismiss(&mut self, now: Instant, id: u64) -> bool {
        self.settle(now, id, State::Dismissed(now))
    }

    fn settle(&mut self, now: Instant, id: u64, state: State) -> bool {
        self.expire(now);
        let waiting = self
            .requests
            .iter_mut()
            .find(|r| r.id == id && r.state == State::Waiting);
        waiting.map(|request| request.state = state).is_some()
    }

    /// Uses up the grant for this exact call refused now by `rules`; false when there is none or
    /// it was given for fewer rules.
    pub fn take_grant(
        &mut self,
        now: Instant,
        agent: &str,
        command: &str,
        args: &Value,
        rules: &[Rule],
    ) -> bool {
        self.expire(now);
        let granted = self.requests.iter().position(|r| {
            r.is(agent, command, args) && matches!(r.state, State::Granted(_)) && r.covers(rules)
        });
        granted.map(|at| self.requests.remove(at)).is_some()
    }

    /// Drops agent `agent`'s requests, grants and dismissals.
    pub fn forget(&mut self, agent: &str) {
        self.requests.retain(|r| r.agent != agent);
    }

    /// Whether agent `agent` holds a grant for some call of `command`; uses nothing up.
    pub fn has_grant(&self, now: Instant, agent: &str, command: &str) -> bool {
        self.requests.iter().any(|r| {
            r.agent == agent
                && r.command == command
                && matches!(r.state, State::Granted(_))
                && r.live(now)
        })
    }

    /// The requests waiting for the user at `now`, oldest first.
    pub fn waiting(&self, now: Instant) -> Vec<Request> {
        self.requests
            .iter()
            .filter(|r| r.state == State::Waiting && r.live(now))
            .cloned()
            .collect()
    }

    /// How many requests were ever recorded; it grows with each new one.
    pub fn recorded(&self) -> u64 {
        self.next
    }
}

/// The refusal for a call `asked` about: `refusal` itself, with `confirmation_needed` and a
/// sentence to call again while a request waits, or a sentence that the user declined.
pub fn refusal(refusal: CommandError, asked: Asked) -> CommandError {
    match asked {
        Asked::New(_) | Asked::Waiting => CommandError::new(
            ErrorCode::ConfirmationNeeded,
            format!("{} {ASKED}", refusal.message),
        ),
        Asked::Declined => {
            CommandError::new(refusal.code, format!("{} {DECLINED}", refusal.message))
        }
        Asked::Full => refusal,
    }
}

const ASKED: &str = "Toolcrab asked the user to allow this one call; once they allow it, send \
                     the same call again.";
const DECLINED: &str = "The user declined to allow this call a moment ago.";

/// Redraws the windows, so whatever lists the requests follows.
pub(crate) fn changed(cx: &mut App) {
    cx.refresh_windows();
}

/// [`changed`] for a request just recorded, now and once it has expired.
pub(crate) fn redraw_now_and_at_expiry(cx: &mut App) {
    changed(cx);
    cx.spawn(async move |cx| {
        cx.background_executor().timer(LIFETIME).await;
        cx.update(changed);
    })
    .detach();
}

/// The requests waiting for the user now, oldest first.
pub fn waiting(cx: &App) -> Vec<Request> {
    cx.try_global::<Once>()
        .map_or_else(Vec::new, |once| once.waiting(Instant::now()))
}

/// Allows request `id` once (the user's path); false when it no longer waits.
pub fn allow(id: u64, cx: &mut App) -> bool {
    let allowed = cx.default_global::<Once>().allow(Instant::now(), id);
    changed(cx);
    allowed
}

/// Dismisses request `id` (the user's path); false when it no longer waits.
pub fn dismiss(id: u64, cx: &mut App) -> bool {
    let dismissed = cx.default_global::<Once>().dismiss(Instant::now(), id);
    changed(cx);
    dismissed
}

/// Whether agent `agent` holds a grant for a call of `command` now; uses nothing up.
pub(crate) fn has_grant(agent: &str, command: &str, cx: &App) -> bool {
    cx.try_global::<Once>()
        .is_some_and(|once| once.has_grant(Instant::now(), agent, command))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const MINUTE: Duration = Duration::from_secs(60);
    const UNNAMED: &str = crate::agents::permission::UNNAMED;

    fn ask(once: &mut Once, now: Instant, agent: &'static str, entry: &str) -> Asked {
        once.ask(
            now,
            agent,
            "clipboard.get",
            json!({ "entry": entry }),
            vec![Rule::ClipboardReads],
            || "clipboard.get".into(),
        )
    }

    fn take(once: &mut Once, now: Instant, agent: &str, entry: &str) -> bool {
        let args = json!({ "entry": entry });
        once.take_grant(now, agent, "clipboard.get", &args, &[Rule::ClipboardReads])
    }

    #[test]
    fn a_call_asked_twice_is_one_waiting_request() {
        let (mut once, now) = (Once::default(), Instant::now());
        assert_eq!(ask(&mut once, now, "codex", "a"), Asked::New(1));
        assert_eq!(ask(&mut once, now, "codex", "a"), Asked::Waiting);
        let waiting = once.waiting(now);
        assert_eq!(waiting.len(), 1);
        let request = &waiting[0];
        assert_eq!(
            (request.id, request.agent, request.command.as_str()),
            (1, "codex", "clipboard.get")
        );
        assert_eq!(
            (request.summary.as_str(), &request.rules, request.asked),
            ("clipboard.get", &vec![Rule::ClipboardReads], now)
        );
        assert!(!take(&mut once, now, "codex", "a"), "waiting is no grant");
    }

    #[test]
    fn an_allowed_request_is_one_grant_for_that_exact_call() {
        let (mut once, now) = (Once::default(), Instant::now());
        let Asked::New(id) = ask(&mut once, now, "codex", "a") else {
            panic!()
        };
        assert!(once.allow(now, id));
        assert!(!once.allow(now, id), "allowed once only");
        assert!(once.waiting(now).is_empty());
        assert!(once.has_grant(now, "codex", "clipboard.get"));
        assert!(!take(&mut once, now, "codex", "b"), "other arguments");
        assert!(!take(&mut once, now, UNNAMED, "a"), "another agent");
        let args = json!({ "entry": "a" });
        let rules = [Rule::ClipboardReads];
        let other = once.take_grant(now, "codex", "clipboard.copy", &args, &rules);
        assert!(!other, "another command");
        assert!(take(&mut once, now, "codex", "a"));
        assert!(!take(&mut once, now, "codex", "a"), "used up");
        assert!(!once.has_grant(now, "codex", "clipboard.get"));
        assert_eq!(
            ask(&mut once, now, "codex", "a"),
            Asked::New(2),
            "asks anew"
        );
    }

    #[test]
    fn a_grant_covers_only_the_rules_the_user_was_shown() {
        let (mut once, now) = (Once::default(), Instant::now());
        let args = json!({ "entry": "a" });
        let more = [
            Rule::ClipboardReads,
            Rule::Switch("agents.reveal_passwords"),
        ];
        ask(&mut once, now, "codex", "a");
        once.allow(now, 1);
        let get = "clipboard.get";
        assert!(
            !once.take_grant(now, "codex", get, &args, &more),
            "a new rule"
        );
        let asked = once.ask(now, "codex", get, args.clone(), more.to_vec(), String::new);
        assert_eq!(asked, Asked::New(2), "asks with the rules refusing it now");
        assert_eq!(once.waiting(now)[0].rules, more);
        assert!(!take(&mut once, now, "codex", "a"), "the old grant is gone");
        once.allow(now, 2);
        assert!(take(&mut once, now, "codex", "a"), "fewer rules than shown");
    }

    #[test]
    fn forgetting_an_agent_drops_its_requests_grants_and_dismissals() {
        let (mut once, now) = (Once::default(), Instant::now());
        for entry in ["a", "b", "c"] {
            ask(&mut once, now, "codex", entry);
        }
        ask(&mut once, now, UNNAMED, "a");
        once.allow(now, 1);
        once.dismiss(now, 2);
        once.forget("codex");
        assert_eq!(once.waiting(now).len(), 1, "another agent's request stays");
        assert!(!take(&mut once, now, "codex", "a"));
        assert!(matches!(ask(&mut once, now, "codex", "b"), Asked::New(_)));
    }

    #[test]
    fn a_request_and_a_grant_expire_after_their_lifetime() {
        let (mut once, start) = (Once::default(), Instant::now());
        ask(&mut once, start, "codex", "a");
        assert_eq!(once.waiting(start + LIFETIME - MINUTE).len(), 1);
        assert!(once.waiting(start + LIFETIME).is_empty());
        assert!(!once.allow(start + LIFETIME, 1), "expired");
        let later = start + LIFETIME;
        let Asked::New(id) = ask(&mut once, later, "codex", "a") else {
            panic!()
        };
        let allowed = later + 4 * MINUTE;
        assert!(once.allow(allowed, id));
        assert!(take(&mut once, allowed + LIFETIME - MINUTE, "codex", "a"));
        ask(&mut once, later, "codex", "b");
        let Asked::New(id) = ask(&mut once, later, "codex", "c") else {
            panic!()
        };
        once.allow(later, id);
        assert!(
            !take(&mut once, later + LIFETIME, "codex", "c"),
            "grant expired"
        );
        assert!(!once.has_grant(later + LIFETIME, "codex", "clipboard.get"));
    }

    #[test]
    fn an_agent_has_at_most_five_waiting_requests() {
        let (mut once, now) = (Once::default(), Instant::now());
        for entry in ["1", "2", "3", "4", "5"] {
            assert!(matches!(ask(&mut once, now, "codex", entry), Asked::New(_)));
        }
        assert_eq!(ask(&mut once, now, "codex", "6"), Asked::Full);
        assert_eq!(ask(&mut once, now, "codex", "1"), Asked::Waiting);
        assert!(matches!(ask(&mut once, now, UNNAMED, "6"), Asked::New(_)));
        assert_eq!(once.waiting(now).len(), 6);
        once.allow(now, 1);
        assert!(matches!(ask(&mut once, now, "codex", "6"), Asked::New(_)));
    }

    #[test]
    fn a_dismissed_call_does_not_ask_again_for_a_while() {
        let (mut once, now) = (Once::default(), Instant::now());
        ask(&mut once, now, "codex", "a");
        assert!(once.dismiss(now, 1));
        assert!(once.waiting(now).is_empty());
        assert!(!once.allow(now, 1), "a dismissed request cannot be allowed");
        assert_eq!(ask(&mut once, now + MINUTE, "codex", "a"), Asked::Declined);
        assert!(!take(&mut once, now + MINUTE, "codex", "a"));
        assert!(matches!(
            ask(&mut once, now + LIFETIME, "codex", "a"),
            Asked::New(_)
        ));
    }

    #[test]
    fn the_refusal_says_whether_the_user_was_asked() {
        let base = CommandError::new(ErrorCode::Failed, "Refused: no.");
        let asked = refusal(base.clone(), Asked::New(1));
        assert_eq!(asked.code, ErrorCode::ConfirmationNeeded);
        assert_eq!(
            asked.message,
            "Refused: no. Toolcrab asked the user to allow this one call; once they allow it, \
             send the same call again."
        );
        assert_eq!(refusal(base.clone(), Asked::Waiting), asked);
        let declined = refusal(base.clone(), Asked::Declined);
        assert_eq!(declined.code, ErrorCode::Failed);
        assert_eq!(
            declined.message,
            "Refused: no. The user declined to allow this call a moment ago."
        );
        assert_eq!(refusal(base.clone(), Asked::Full), base);
    }
}
