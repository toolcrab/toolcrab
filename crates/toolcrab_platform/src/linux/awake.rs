//! Keeping the machine awake: the portal's Inhibit (idle and suspend), else the session's
//! `org.freedesktop.ScreenSaver.Inhibit` (KDE, XFCE). Each guard owns its bus connection, so
//! the inhibition ends with it, also when the app crashes. The choice and the guard's states
//! are plain Rust; the bus calls build on Linux only.

use crate::{AwakeGuard, Support};

/// The portal's `InhibitFlags` bits.
pub const INHIBIT_LOGOUT: u32 = 1;
pub const INHIBIT_USER_SWITCH: u32 = 2;
pub const INHIBIT_SUSPEND: u32 = 4;
pub const INHIBIT_IDLE: u32 = 8;
/// What keep awake inhibits at the portal.
pub const KEEP_AWAKE_FLAGS: u32 = INHIBIT_IDLE | INHIBIT_SUSPEND;

/// What the session bus says of one portal interface, asked without starting the portal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InterfaceSeen {
    /// The portal runs; its answer to "which version has the interface?".
    Running(Result<u32, VersionUnread>),
    /// Not running, but the bus starts it on the first call.
    Startable,
    /// Not running, and the bus cannot start it.
    Missing,
    /// The bus did not say whether the portal runs.
    Unknown,
}

/// Why the version of a portal's interface was not read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VersionUnread {
    /// The answer itself says that there is no portal or that it has no such interface.
    pub missing: bool,
    pub detail: String,
}

impl VersionUnread {
    /// `name` is the D-Bus name of the error, when the bus or the portal answered with one.
    pub fn told(interface: &str, name: Option<&str>, detail: String) -> Self {
        let missing = match name {
            Some(
                "org.freedesktop.DBus.Error.ServiceUnknown"
                | "org.freedesktop.DBus.Error.UnknownInterface",
            ) => true,
            Some("org.freedesktop.DBus.Error.InvalidArgs") => detail.contains(interface),
            _ => false,
        };
        Self { missing, detail }
    }
}

/// Who keeps the machine awake.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Inhibitor {
    Portal,
    ScreenSaver,
}

/// The inhibitor to use where the portal's Inhibit has `version` and the ScreenSaver name has
/// an owner (`screensaver`).
pub fn inhibitor(version: Option<u32>, screensaver: bool) -> Option<Inhibitor> {
    match version {
        Some(version) if version >= 1 => Some(Inhibitor::Portal),
        _ if screensaver => Some(Inhibitor::ScreenSaver),
        _ => None,
    }
}

/// Whether keep awake is offered. A portal not running yet counts: [`crate::keep_awake`] starts
/// it and falls back to the ScreenSaver. So does one of which nothing certain is known:
/// [`crate::keep_awake`] asks again.
pub fn support(seen: InterfaceSeen, screensaver: bool) -> Support {
    let offered = match seen {
        InterfaceSeen::Running(Ok(version)) => inhibitor(Some(version), screensaver).is_some(),
        InterfaceSeen::Running(Err(unread)) => screensaver || !unread.missing,
        InterfaceSeen::Startable | InterfaceSeen::Unknown => true,
        InterfaceSeen::Missing => screensaver,
    };
    if offered {
        Support::Available
    } else {
        Support::Absent
    }
}

/// `error` of an Inhibit call with what it means: [`crate::Unsupported`] when nobody offers the
/// call, [`crate::KeepAwakeRefused`] when the one asked answered with an error, `error` as it is
/// when no answer came. `name` is the D-Bus name of the error, when the bus or the service
/// answered with one.
///
/// Decision record: `docs/adr/0140-failures-say-why-in-the-apps-language.md`.
pub fn inhibit_failure(name: Option<&str>, error: anyhow::Error) -> anyhow::Error {
    let Some(name) = name else {
        return error;
    };
    match name.strip_prefix("org.freedesktop.DBus.Error.") {
        Some("NoReply" | "Timeout" | "TimedOut" | "Disconnected") => error,
        Some("ServiceUnknown" | "UnknownObject" | "UnknownInterface" | "UnknownMethod") => {
            error.context(crate::Unsupported("keeping the machine awake"))
        }
        _ => error.context(crate::KeepAwakeRefused),
    }
}

/// One message (or the end) seen on the watch of a held inhibition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Seen<'a> {
    /// A portal Request's `Response`: the object path it came from and its code, `None` when
    /// the body was unreadable.
    Response {
        path: Option<&'a str>,
        code: Option<u32>,
    },
    /// The ScreenSaver name changed its owner.
    OwnerChanged,
    /// The watch has no more messages: the connection is gone.
    Closed,
    Failed(String),
}

/// Why a hold ended by itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ended {
    /// The portal answered our request with this code (`None`: unreadable).
    Response(Option<u32>),
    OwnerChanged,
    Closed,
    Failed(String),
}

impl std::fmt::Display for Ended {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Response(Some(code)) => write!(f, "the portal sent Response code {code}"),
            Self::Response(None) => write!(f, "the portal sent an unreadable Response"),
            Self::OwnerChanged => write!(f, "the ScreenSaver service changed its owner"),
            Self::Closed => write!(f, "the bus stream closed"),
            Self::Failed(error) => write!(f, "the bus stream failed: {error}"),
        }
    }
}

/// Whether `seen` ends a hold on the portal request at path `request` (`None`: a ScreenSaver
/// hold). The portal sends `Response` 0 right after a successful Inhibit; only another code ends.
pub fn ending(request: Option<&str>, seen: Seen<'_>) -> Option<Ended> {
    match seen {
        Seen::Response { path, code } => {
            let ours = request.is_some() && path == request;
            (ours && code != Some(0)).then_some(Ended::Response(code))
        }
        Seen::OwnerChanged => request.is_none().then_some(Ended::OwnerChanged),
        Seen::Closed => Some(Ended::Closed),
        Seen::Failed(error) => Some(Ended::Failed(error)),
    }
}

/// An inhibition while it is held.
pub trait Hold: Send {
    /// Why the system dropped it, once it did (the bus connection or the request is gone).
    fn ended(&mut self) -> Option<Ended>;
    fn release(&mut self);
}

/// The guard over a [`Hold`]: ended once released or dropped by the system.
pub struct Held<H: Hold>(Option<H>);

impl<H: Hold> Held<H> {
    pub fn new(hold: H) -> Self {
        Self(Some(hold))
    }
}

impl<H: Hold> AwakeGuard for Held<H> {
    fn has_ended(&mut self) -> bool {
        if let Some(reason) = self.0.as_mut().and_then(Hold::ended) {
            log::warn!("keep awake ended by itself: {reason}");
            self.0 = None;
        }
        self.0.is_none()
    }

    fn end(&mut self) {
        if let Some(mut hold) = self.0.take() {
            hold.release();
        }
    }
}

#[cfg(target_os = "linux")]
pub(crate) use bus::keep_awake;

#[cfg(target_os = "linux")]
mod bus {
    use std::collections::HashMap;
    use std::pin::Pin;
    use std::task::{Context, Poll, Waker};
    use std::time::Duration;

    use anyhow::Result;
    use zbus::blocking::Connection;
    use zbus::export::futures_core::Stream;
    use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

    use super::{
        Ended, Held, Hold, Inhibitor, KEEP_AWAKE_FLAGS, Seen, ending, inhibit_failure, inhibitor,
    };
    use crate::AwakeGuard;
    use crate::linux::portal;

    const REASON: &str = "Keep awake is on";
    const SCREENSAVER_PATH: &str = "/org/freedesktop/ScreenSaver";
    /// Keep awake is switched on the main thread; a hung bus must not freeze it for long.
    const CALL_TIMEOUT: Duration = Duration::from_secs(3);

    enum Token {
        Request(OwnedObjectPath),
        Cookie(u32),
    }

    /// The connection that holds the inhibition and the signals that say it ended.
    struct Inhibition {
        connection: Connection,
        ends: zbus::MessageStream,
        token: Token,
    }

    impl Hold for Inhibition {
        fn ended(&mut self) -> Option<Ended> {
            let mut context = Context::from_waker(Waker::noop());
            let request = match &self.token {
                Token::Request(path) => Some(path.as_str()),
                Token::Cookie(_) => None,
            };
            loop {
                let ended = match Pin::new(&mut self.ends).poll_next(&mut context) {
                    Poll::Pending => return None,
                    Poll::Ready(None) => ending(request, Seen::Closed),
                    Poll::Ready(Some(Err(error))) => {
                        ending(request, Seen::Failed(error.to_string()))
                    }
                    Poll::Ready(Some(Ok(message))) if request.is_some() => {
                        let header = message.header();
                        let code = message
                            .body()
                            .deserialize::<(u32, HashMap<String, OwnedValue>)>()
                            .ok()
                            .map(|(code, _)| code);
                        let path = header.path().map(|path| path.as_str());
                        ending(request, Seen::Response { path, code })
                    }
                    Poll::Ready(Some(Ok(_))) => ending(request, Seen::OwnerChanged),
                };
                if ended.is_some() {
                    return ended;
                }
            }
        }

        fn release(&mut self) {
            let released = match &self.token {
                Token::Request(path) => self.connection.call_method(
                    Some(portal::DESKTOP),
                    path.as_str(),
                    Some("org.freedesktop.portal.Request"),
                    "Close",
                    &(),
                ),
                Token::Cookie(cookie) => self.connection.call_method(
                    Some(portal::SCREENSAVER),
                    SCREENSAVER_PATH,
                    Some(portal::SCREENSAVER),
                    "UnInhibit",
                    cookie,
                ),
            };
            if let Err(error) = released {
                log::warn!("keep awake was not released, the connection ends it: {error}");
            }
        }
    }

    pub(crate) fn keep_awake() -> Result<Box<dyn AwakeGuard>> {
        let connection = zbus::blocking::connection::Builder::session()?
            .method_timeout(CALL_TIMEOUT)
            .build()?;
        zbus::block_on(portal::register_app(connection.inner()));
        let version = zbus::block_on(portal::version_of(connection.inner(), portal::INHIBIT));
        let screensaver = portal::has_owner(&connection, portal::SCREENSAVER);
        let held = match inhibitor(version.as_ref().ok().copied(), screensaver) {
            Some(Inhibitor::Portal) => match by_portal(connection.clone()) {
                Err(error) if screensaver => {
                    log::warn!("the Inhibit portal failed, using the ScreenSaver: {error:#}");
                    by_screensaver(connection)
                }
                held => held,
            },
            Some(Inhibitor::ScreenSaver) => by_screensaver(connection),
            None => Err(match version {
                Err(unread) if !unread.missing => anyhow::anyhow!(
                    "the version of {} was not read: {}",
                    portal::INHIBIT,
                    unread.detail
                ),
                _ => crate::Unsupported("keeping the machine awake").into(),
            }),
        }?;
        Ok(Box::new(Held::new(held)))
    }

    fn watch(
        connection: &Connection,
        rule: zbus::MatchRule<'static>,
    ) -> Result<zbus::MessageStream> {
        Ok(zbus::block_on(zbus::MessageStream::for_match_rule(
            rule,
            connection.inner(),
            None,
        ))?)
    }

    fn failure(error: zbus::Error) -> anyhow::Error {
        let name = match &error {
            zbus::Error::MethodError(name, _, _) => Some(name.to_string()),
            _ => None,
        };
        inhibit_failure(name.as_deref(), error.into())
    }

    /// Decision record: `docs/adr/0010-linux-dbus-and-portals.md`.
    fn by_portal(connection: Connection) -> Result<Inhibition> {
        let rule = zbus::MatchRule::builder()
            .msg_type(zbus::message::Type::Signal)
            .sender(portal::DESKTOP)?
            .interface("org.freedesktop.portal.Request")?
            .member("Response")?
            .build();
        let ends = watch(&connection, rule)?;
        let options = HashMap::from([
            ("handle_token", Value::from("toolcrab_awake")),
            ("reason", Value::from(REASON)),
        ]);
        let reply = connection
            .call_method(
                Some(portal::DESKTOP),
                portal::DESKTOP_PATH,
                Some(portal::INHIBIT),
                "Inhibit",
                &("", KEEP_AWAKE_FLAGS, options),
            )
            .map_err(failure)?;
        let path: OwnedObjectPath = reply.body().deserialize()?;
        Ok(Inhibition {
            connection,
            ends,
            token: Token::Request(path),
        })
    }

    fn by_screensaver(connection: Connection) -> Result<Inhibition> {
        let rule = zbus::MatchRule::builder()
            .msg_type(zbus::message::Type::Signal)
            .sender("org.freedesktop.DBus")?
            .interface("org.freedesktop.DBus")?
            .member("NameOwnerChanged")?
            .arg(0, portal::SCREENSAVER)?
            .build();
        let ends = watch(&connection, rule)?;
        let reply = connection
            .call_method(
                Some(portal::SCREENSAVER),
                SCREENSAVER_PATH,
                Some(portal::SCREENSAVER),
                "Inhibit",
                &(portal::app_name(), REASON),
            )
            .map_err(failure)?;
        let cookie: u32 = reply.body().deserialize()?;
        Ok(Inhibition {
            connection,
            ends,
            token: Token::Cookie(cookie),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[test]
    fn keep_awake_inhibits_idle_and_suspend_only() {
        assert_eq!(KEEP_AWAKE_FLAGS, 0b1100);
        assert_eq!(KEEP_AWAKE_FLAGS & INHIBIT_LOGOUT, 0);
        assert_eq!(KEEP_AWAKE_FLAGS & INHIBIT_USER_SWITCH, 0);
        assert_ne!(KEEP_AWAKE_FLAGS & INHIBIT_IDLE, 0);
        assert_ne!(KEEP_AWAKE_FLAGS & INHIBIT_SUSPEND, 0);
    }

    #[test]
    fn the_portal_comes_first_and_the_screensaver_is_the_fallback() {
        for screensaver in [false, true] {
            for version in [1, 3, u32::MAX] {
                assert_eq!(
                    inhibitor(Some(version), screensaver),
                    Some(Inhibitor::Portal)
                );
            }
        }
        let fallback = Some(Inhibitor::ScreenSaver);
        assert_eq!(inhibitor(None, true), fallback);
        assert_eq!(inhibitor(Some(0), true), fallback, "no real interface");
        assert_eq!(inhibitor(None, false), None);
        assert_eq!(inhibitor(Some(0), false), None);
    }

    #[test]
    fn keep_awake_is_offered_where_either_inhibitor_is() {
        use InterfaceSeen::*;
        let unread = |missing| {
            Running(Err(VersionUnread {
                missing,
                detail: "why".into(),
            }))
        };
        let cases = [
            (Running(Ok(3)), false, Support::Available),
            (Running(Ok(1)), true, Support::Available),
            (Running(Ok(0)), true, Support::Available),
            (Running(Ok(0)), false, Support::Absent),
            (unread(true), true, Support::Available),
            (unread(true), false, Support::Absent),
            (unread(false), true, Support::Available),
            (unread(false), false, Support::Available),
            (Startable, false, Support::Available),
            (Startable, true, Support::Available),
            (Missing, true, Support::Available),
            (Missing, false, Support::Absent),
            (Unknown, true, Support::Available),
            (Unknown, false, Support::Available),
        ];
        for (seen, screensaver, expected) in cases {
            assert_eq!(
                support(seen.clone(), screensaver),
                expected,
                "{seen:?}, screensaver {screensaver}"
            );
        }
    }

    #[test]
    fn an_inhibit_error_says_whether_nobody_offers_it_it_was_refused_or_no_answer_came() {
        #[derive(Debug, PartialEq)]
        enum Means {
            NoWay,
            Refused,
            Unsaid,
        }
        let cases = [
            (None, Means::Unsaid),
            (Some("org.freedesktop.DBus.Error.NoReply"), Means::Unsaid),
            (Some("org.freedesktop.DBus.Error.Timeout"), Means::Unsaid),
            (Some("org.freedesktop.DBus.Error.TimedOut"), Means::Unsaid),
            (
                Some("org.freedesktop.DBus.Error.Disconnected"),
                Means::Unsaid,
            ),
            (
                Some("org.freedesktop.DBus.Error.ServiceUnknown"),
                Means::NoWay,
            ),
            (
                Some("org.freedesktop.DBus.Error.UnknownObject"),
                Means::NoWay,
            ),
            (
                Some("org.freedesktop.DBus.Error.UnknownInterface"),
                Means::NoWay,
            ),
            (
                Some("org.freedesktop.DBus.Error.UnknownMethod"),
                Means::NoWay,
            ),
            (
                Some("org.freedesktop.DBus.Error.AccessDenied"),
                Means::Refused,
            ),
            (
                Some("org.freedesktop.portal.Error.NotAllowed"),
                Means::Refused,
            ),
            (Some("org.example.UnknownMethod"), Means::Refused),
            (Some(""), Means::Refused),
        ];
        for (name, expected) in cases {
            let error = inhibit_failure(name, anyhow::anyhow!("the raw words"));
            let means = if crate::is_unsupported(&error) {
                Means::NoWay
            } else if error.is::<crate::KeepAwakeRefused>() {
                Means::Refused
            } else {
                Means::Unsaid
            };
            assert_eq!(means, expected, "{name:?}");
            assert!(format!("{error:#}").ends_with("the raw words"), "{name:?}");
        }
    }

    const OURS: &str = "/org/freedesktop/portal/desktop/request/1_42/toolcrab_awake";

    fn response(path: Option<&str>, code: Option<u32>) -> Seen<'_> {
        Seen::Response { path, code }
    }

    #[test]
    fn only_a_non_zero_response_on_our_request_ends_a_portal_hold() {
        let cases = [
            (Some(0), None),
            (Some(1), Some(Ended::Response(Some(1)))),
            (Some(2), Some(Ended::Response(Some(2)))),
            (Some(u32::MAX), Some(Ended::Response(Some(u32::MAX)))),
            (None, Some(Ended::Response(None))),
        ];
        for (code, expected) in cases {
            assert_eq!(
                ending(Some(OURS), response(Some(OURS), code)),
                expected,
                "{code:?}"
            );
        }
    }

    #[test]
    fn a_response_for_another_request_or_without_a_path_is_ignored() {
        let other = "/org/freedesktop/portal/desktop/request/1_42/other";
        let prefix = "/org/freedesktop/portal/desktop/request/1_42/toolcrab";
        for code in [Some(0), Some(1), Some(2), Some(u32::MAX), None] {
            for path in [Some(other), Some(prefix), Some(""), None] {
                assert_eq!(ending(Some(OURS), response(path, code)), None, "{path:?}");
            }
            assert_eq!(
                ending(None, response(Some(OURS), code)),
                None,
                "a ScreenSaver hold has no request"
            );
        }
    }

    #[test]
    fn a_closed_or_failed_watch_ends_either_hold() {
        for request in [Some(OURS), None] {
            assert_eq!(ending(request, Seen::Closed), Some(Ended::Closed));
            assert_eq!(
                ending(request, Seen::Failed("gone".into())),
                Some(Ended::Failed("gone".into()))
            );
        }
    }

    #[test]
    fn an_owner_change_ends_only_a_screensaver_hold() {
        assert_eq!(ending(None, Seen::OwnerChanged), Some(Ended::OwnerChanged));
        assert_eq!(ending(Some(OURS), Seen::OwnerChanged), None);
    }

    #[test]
    fn the_reason_names_what_ended_it() {
        assert_eq!(
            Ended::Response(Some(2)).to_string(),
            "the portal sent Response code 2"
        );
        assert_eq!(
            Ended::Response(None).to_string(),
            "the portal sent an unreadable Response"
        );
        assert_eq!(Ended::Closed.to_string(), "the bus stream closed");
        assert_eq!(
            Ended::Failed("io".into()).to_string(),
            "the bus stream failed: io"
        );
        assert_eq!(
            Ended::OwnerChanged.to_string(),
            "the ScreenSaver service changed its owner"
        );
    }

    #[derive(Default)]
    struct Log {
        ended: Option<Ended>,
        asked: usize,
        released: usize,
    }

    struct FakeHold(Arc<Mutex<Log>>);

    impl Hold for FakeHold {
        fn ended(&mut self) -> Option<Ended> {
            let mut log = self.0.lock().unwrap();
            log.asked += 1;
            log.ended.clone()
        }

        fn release(&mut self) {
            self.0.lock().unwrap().released += 1;
        }
    }

    fn held() -> (Held<FakeHold>, Arc<Mutex<Log>>) {
        let log = Arc::new(Mutex::new(Log::default()));
        (Held::new(FakeHold(log.clone())), log)
    }

    #[test]
    fn a_guard_runs_until_ended_and_releases_once() {
        let (mut guard, log) = held();
        assert!(!guard.has_ended());
        assert!(!guard.has_ended(), "asking twice does not end it");
        guard.end();
        assert!(guard.has_ended());
        guard.end();
        let log = log.lock().unwrap();
        assert_eq!(log.released, 1, "ending twice releases once");
        assert_eq!(log.asked, 2, "an ended guard asks the bus no more");
    }

    #[test]
    fn a_guard_the_system_dropped_has_ended_and_is_not_released() {
        let (mut guard, log) = held();
        assert!(!guard.has_ended());
        log.lock().unwrap().ended = Some(Ended::Response(Some(2)));
        assert!(guard.has_ended());
        log.lock().unwrap().ended = None;
        assert!(guard.has_ended(), "it does not come back");
        guard.end();
        let log = log.lock().unwrap();
        assert_eq!(log.released, 0, "nothing left to give back");
        assert_eq!(log.asked, 2);
    }
}
