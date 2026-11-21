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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InterfaceSeen {
    /// The portal runs; the interface's version, `None` when it lacks the interface.
    Running(Option<u32>),
    /// Not running, but the bus starts it on the first call.
    Startable,
    Missing,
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

/// Whether keep awake is offered. A portal not running yet counts: `keep_awake` starts it and
/// falls back to the ScreenSaver.
pub fn support(seen: InterfaceSeen, screensaver: bool) -> Support {
    let offered = match seen {
        InterfaceSeen::Running(version) => inhibitor(version, screensaver).is_some(),
        InterfaceSeen::Startable => true,
        InterfaceSeen::Missing => screensaver,
    };
    if offered {
        Support::Available
    } else {
        Support::Absent
    }
}

/// An inhibition while it is held.
pub trait Hold: Send {
    /// False once the system dropped it (the bus connection or the request is gone).
    fn alive(&mut self) -> bool;
    /// Gives it back.
    fn release(&mut self);
}

/// The guard over a `Hold`: ended once released or dropped by the system.
pub struct Held<H: Hold>(Option<H>);

impl<H: Hold> Held<H> {
    pub fn new(hold: H) -> Self {
        Self(Some(hold))
    }
}

impl<H: Hold> AwakeGuard for Held<H> {
    fn has_ended(&mut self) -> bool {
        if self.0.as_mut().is_some_and(|hold| !hold.alive()) {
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
    use zbus::zvariant::{OwnedObjectPath, Value};

    use super::{Held, Hold, Inhibitor, KEEP_AWAKE_FLAGS, inhibitor};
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
        fn alive(&mut self) -> bool {
            let mut context = Context::from_waker(Waker::noop());
            loop {
                match Pin::new(&mut self.ends).poll_next(&mut context) {
                    Poll::Pending => return true,
                    Poll::Ready(None | Some(Err(_))) => return false,
                    Poll::Ready(Some(Ok(message))) => {
                        let ours = match &self.token {
                            Token::Request(path) => message
                                .header()
                                .path()
                                .is_some_and(|seen| seen.as_str() == path.as_str()),
                            Token::Cookie(_) => true,
                        };
                        if ours {
                            return false;
                        }
                    }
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
                eprintln!("toolcrab: keep awake was not released, the connection ends it: {error}");
            }
        }
    }

    pub(crate) fn keep_awake() -> Result<Box<dyn AwakeGuard>> {
        let connection = zbus::blocking::connection::Builder::session()?
            .method_timeout(CALL_TIMEOUT)
            .build()?;
        zbus::block_on(portal::register_app(connection.inner()));
        let version = portal::property(&connection, portal::INHIBIT, "version").ok();
        let screensaver = portal::has_owner(&connection, portal::SCREENSAVER);
        let held = match inhibitor(version, screensaver) {
            Some(Inhibitor::Portal) => match by_portal(connection.clone()) {
                Err(error) if screensaver => {
                    eprintln!(
                        "toolcrab: the Inhibit portal failed, using the ScreenSaver: {error:#}"
                    );
                    by_screensaver(connection)
                }
                held => held,
            },
            Some(Inhibitor::ScreenSaver) => by_screensaver(connection),
            None => Err(crate::Unsupported("keeping the machine awake").into()),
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

    fn by_portal(connection: Connection) -> Result<Inhibition> {
        // Watched before the call: a refusal arrives as a Response right after it.
        let rule = zbus::MatchRule::builder()
            .msg_type(zbus::message::Type::Signal)
            .interface("org.freedesktop.portal.Request")?
            .member("Response")?
            .build();
        let ends = watch(&connection, rule)?;
        let options = HashMap::from([
            ("handle_token", Value::from("toolcrab_awake")),
            ("reason", Value::from(REASON)),
        ]);
        let reply = connection.call_method(
            Some(portal::DESKTOP),
            portal::DESKTOP_PATH,
            Some(portal::INHIBIT),
            "Inhibit",
            &("", KEEP_AWAKE_FLAGS, options),
        )?;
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
        let reply = connection.call_method(
            Some(portal::SCREENSAVER),
            SCREENSAVER_PATH,
            Some(portal::SCREENSAVER),
            "Inhibit",
            &(portal::app_name(), REASON),
        )?;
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
        let cases = [
            (Running(Some(3)), false, Support::Available),
            (Running(Some(1)), true, Support::Available),
            (Running(None), true, Support::Available),
            (Running(Some(0)), true, Support::Available),
            (Running(None), false, Support::Absent),
            (Running(Some(0)), false, Support::Absent),
            (Startable, false, Support::Available),
            (Startable, true, Support::Available),
            (Missing, true, Support::Available),
            (Missing, false, Support::Absent),
        ];
        for (seen, screensaver, expected) in cases {
            assert_eq!(
                support(seen, screensaver),
                expected,
                "{seen:?}, screensaver {screensaver}"
            );
        }
    }

    #[derive(Default)]
    struct Log {
        alive: bool,
        asked: usize,
        released: usize,
    }

    struct FakeHold(Arc<Mutex<Log>>);

    impl Hold for FakeHold {
        fn alive(&mut self) -> bool {
            let mut log = self.0.lock().unwrap();
            log.asked += 1;
            log.alive
        }

        fn release(&mut self) {
            self.0.lock().unwrap().released += 1;
        }
    }

    fn held() -> (Held<FakeHold>, Arc<Mutex<Log>>) {
        let log = Arc::new(Mutex::new(Log {
            alive: true,
            ..Log::default()
        }));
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
        log.lock().unwrap().alive = false;
        assert!(guard.has_ended());
        log.lock().unwrap().alive = true;
        assert!(guard.has_ended(), "it does not come back");
        guard.end();
        let log = log.lock().unwrap();
        assert_eq!(log.released, 0, "nothing left to give back");
        assert_eq!(log.asked, 2);
    }
}
