//! Where a finished dictation's text goes: the system pasteboard and the app in front, behind
//! a trait so the service is tested against `FakeOutlet`.

use anyhow::Result;
use toolcrab_platform::{AppId, Capability, Pasteboard, PasteboardContent, RichText};

use super::deliver::Moment;

/// The system as delivery sees it. Not for the main thread (`frontmost` talks to the X server
/// on Linux).
pub trait Outlet: Send {
    /// The app in front now; `None` when unknown.
    fn frontmost(&self) -> Option<AppId>;
    /// Toolcrab itself is the active app.
    fn toolcrab_active(&self) -> bool;
    /// This session offers sending the paste keys and the user allowed it.
    fn can_paste(&self) -> bool;
    /// This session offers sending the paste keys at all, allowed or not.
    fn paste_offered(&self) -> bool {
        true
    }
    /// Puts `text` on the pasteboard as plain text.
    fn copy(&self, text: &str) -> Result<()>;
    /// Sends the paste keys to the app in front.
    fn paste(&self) -> Result<()>;
    /// This session brings another app to the front (`activate`).
    fn activate_offered(&self) -> bool {
        true
    }
    /// Asks the system to bring `app` to the front; it may land a moment later.
    fn activate(&self, app: &AppId) -> Result<()>;
    /// `app` runs now with a window to bring forward (`toolcrab_platform::running_apps`).
    fn running(&self, app: &AppId) -> bool;
    /// Sends Enter to the app in front, as `paste` sends the paste keys.
    fn press_enter(&self) -> Result<()>;

    /// The three facts `deliver::decide` needs, read now.
    fn moment(&self) -> Moment {
        Moment {
            frontmost: self.frontmost(),
            toolcrab_active: self.toolcrab_active(),
            can_paste: self.can_paste(),
        }
    }
}

/// The real system, through `toolcrab_platform`.
pub struct SystemOutlet {
    pasteboard: Box<dyn Pasteboard>,
}

impl SystemOutlet {
    pub fn new() -> Result<Self> {
        Ok(Self {
            pasteboard: toolcrab_platform::system_pasteboard()?,
        })
    }
}

impl Outlet for SystemOutlet {
    fn frontmost(&self) -> Option<AppId> {
        toolcrab_platform::frontmost_app()
    }

    fn toolcrab_active(&self) -> bool {
        toolcrab_platform::this_app_is_active()
    }

    fn can_paste(&self) -> bool {
        self.paste_offered() && toolcrab_platform::accessibility_granted()
    }

    fn paste_offered(&self) -> bool {
        toolcrab_platform::capabilities().offers(Some(Capability::SyntheticPaste))
    }

    fn copy(&self, text: &str) -> Result<()> {
        let content = PasteboardContent::Text(text.to_string());
        self.pasteboard.write(&content, &RichText::default(), false)
    }

    fn paste(&self) -> Result<()> {
        toolcrab_platform::paste_into_frontmost()
    }

    fn activate_offered(&self) -> bool {
        toolcrab_platform::capabilities().offers(Some(Capability::AppActivation))
    }

    fn activate(&self, app: &AppId) -> Result<()> {
        toolcrab_platform::activate_app(app)
    }

    fn running(&self, app: &AppId) -> bool {
        toolcrab_platform::running_apps()
            .iter()
            .any(|running| running.app_id.as_ref() == Some(app))
    }

    fn press_enter(&self) -> Result<()> {
        toolcrab_platform::press_enter()
    }
}

#[cfg(test)]
pub(crate) use fake::{Call, FakeOutlet};

#[cfg(test)]
mod fake {
    use std::sync::{Arc, Mutex};

    use anyhow::{Result, bail};
    use toolcrab_platform::AppId;

    use super::Outlet;

    /// What the service asked of a `FakeOutlet`.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub(crate) enum Call {
        Copy(String),
        Paste,
        Activate(AppId),
        Enter,
    }

    /// An outlet whose facts the test sets and which records copies and pastes; clones share
    /// them.
    #[derive(Clone, Default)]
    pub(crate) struct FakeOutlet {
        pub frontmost: Arc<Mutex<Option<AppId>>>,
        pub toolcrab_active: Arc<Mutex<bool>>,
        pub can_paste: Arc<Mutex<bool>>,
        /// Copy and paste fail while set.
        pub failing: Arc<Mutex<bool>>,
        /// `activate_offered` is false while set (Wayland).
        pub no_activation: Arc<Mutex<bool>>,
        /// An activation fails and no app runs while set: the app is gone.
        pub gone: Arc<Mutex<bool>>,
        /// An activation is taken but the app stays in the back while set; else it comes to
        /// the front at once and Toolcrab is no longer active.
        pub stuck: Arc<Mutex<bool>>,
        pub calls: Arc<Mutex<Vec<Call>>>,
    }

    impl FakeOutlet {
        pub(crate) fn calls(&self) -> Vec<Call> {
            self.calls.lock().unwrap().clone()
        }

        fn call(&self, call: Call) -> Result<()> {
            if *self.failing.lock().unwrap() {
                bail!("the fake outlet fails");
            }
            self.calls.lock().unwrap().push(call);
            Ok(())
        }
    }

    impl Outlet for FakeOutlet {
        fn frontmost(&self) -> Option<AppId> {
            self.frontmost.lock().unwrap().clone()
        }

        fn toolcrab_active(&self) -> bool {
            *self.toolcrab_active.lock().unwrap()
        }

        fn can_paste(&self) -> bool {
            *self.can_paste.lock().unwrap()
        }

        fn copy(&self, text: &str) -> Result<()> {
            self.call(Call::Copy(text.to_string()))
        }

        fn paste(&self) -> Result<()> {
            self.call(Call::Paste)
        }

        fn activate_offered(&self) -> bool {
            !*self.no_activation.lock().unwrap()
        }

        fn activate(&self, app: &AppId) -> Result<()> {
            if *self.gone.lock().unwrap() {
                bail!("{app} is not running");
            }
            self.call(Call::Activate(app.clone()))?;
            if !*self.stuck.lock().unwrap() {
                *self.frontmost.lock().unwrap() = Some(app.clone());
                *self.toolcrab_active.lock().unwrap() = false;
            }
            Ok(())
        }

        fn running(&self, _: &AppId) -> bool {
            !*self.gone.lock().unwrap()
        }

        fn press_enter(&self) -> Result<()> {
            self.call(Call::Enter)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::deliver::{Delivery, decide};
    use crate::service::dictation::State;
    use crate::service::dictation::tests::in_state;

    #[test]
    fn the_fake_reports_its_facts_and_records_calls_in_order() {
        let fake = FakeOutlet::default();
        let app = AppId::bundle("com.apple.TextEdit");
        *fake.frontmost.lock().unwrap() = Some(app.clone());
        *fake.can_paste.lock().unwrap() = true;
        let outlet: Box<dyn Outlet> = Box::new(fake.clone());
        let mut d = in_state(State::Done);
        d.text = "Hi.".into();
        assert_eq!(
            decide(&d, true, true, &outlet.moment()),
            Delivery::CopyAndPaste
        );
        outlet.copy("Hi.").unwrap();
        outlet.paste().unwrap();
        assert_eq!(fake.calls(), [Call::Copy("Hi.".into()), Call::Paste]);
        *fake.toolcrab_active.lock().unwrap() = true;
        assert_eq!(decide(&d, true, true, &outlet.moment()), Delivery::Copy);
        *fake.failing.lock().unwrap() = true;
        assert!(outlet.copy("x").is_err() && outlet.paste().is_err());
        assert_eq!(fake.calls().len(), 2, "failed calls are not recorded");
    }
}
