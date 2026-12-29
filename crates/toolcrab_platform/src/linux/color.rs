//! The screen colour picker: the portal's `Screenshot.PickColor` (version 2 on), asked on the
//! thread `toolcrab-color` with its own connection. The support rule and the reading of the
//! portal's colour are plain Rust; the call builds on Linux only.

use super::awake::{InterfaceSeen, VersionUnread};
use crate::{ColorPickProblem, Support};

/// The first Screenshot version with PickColor.
pub const PICK_COLOR_VERSION: u32 = 2;

/// Whether picking is offered, told from what the bus says of the portal's `interface`. A portal
/// not running yet, or one of which nothing certain is known, counts as offered: the pick itself
/// then says why it fails.
pub fn offered(interface: &str, seen: InterfaceSeen) -> Support {
    let version = match seen {
        InterfaceSeen::Running(version) => version,
        InterfaceSeen::Startable | InterfaceSeen::Unknown => return Support::Available,
        InterfaceSeen::Missing => return Support::Absent,
    };
    match can_pick(interface, version) {
        Err(error) if error.downcast_ref() == Some(&ColorPickProblem::NoPicker) => Support::Absent,
        Ok(()) | Err(_) => Support::Available,
    }
}

/// [`offered`] for the portal's Screenshot.
#[cfg(target_os = "linux")]
pub(crate) fn support(seen: InterfaceSeen) -> Support {
    offered(super::portal::SCREENSHOT, seen)
}

/// An error unless the portal's `interface` can pick, told from the answer to "which version?".
/// It is [`ColorPickProblem::NoPicker`] only when the answer says so.
pub fn can_pick(interface: &str, version: Result<u32, VersionUnread>) -> anyhow::Result<()> {
    match version {
        Ok(version) if version >= PICK_COLOR_VERSION => Ok(()),
        Ok(version) => Err(anyhow::anyhow!(
            "{interface} has version {version}, picking needs {PICK_COLOR_VERSION}"
        )
        .context(ColorPickProblem::NoPicker)),
        Err(unread) => {
            let error =
                anyhow::anyhow!("the version of {interface} was not read: {}", unread.detail);
            Err(if unread.missing {
                error.context(ColorPickProblem::NoPicker)
            } else {
                error
            })
        }
    }
}

/// The portal's colour as sRGB 0..1: components outside are clamped (a backend rounding past
/// the end), a NaN is no colour.
pub fn picked(red: f64, green: f64, blue: f64) -> Option<[f64; 3]> {
    let components = [red, green, blue];
    if components.iter().any(|component| component.is_nan()) {
        return None;
    }
    Some(components.map(|component| component.clamp(0.0, 1.0)))
}

#[cfg(target_os = "linux")]
pub(crate) fn pick_color(on_done: crate::OnColorPicked) -> anyhow::Result<()> {
    std::thread::Builder::new()
        .name("toolcrab-color".into())
        .spawn(move || {
            let answer =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| zbus::block_on(ask())));
            on_done(crate::pick_outcome(answer));
        })?;
    Ok(())
}

/// What the portal's `error` means for the person; `None`: nothing they can be told.
#[cfg(target_os = "linux")]
fn problem(error: &ashpd::Error) -> Option<ColorPickProblem> {
    use ashpd::{Error, PortalError};

    match error {
        Error::PortalNotFound(_) => Some(ColorPickProblem::NoPicker),
        Error::Portal(PortalError::ZBus(_)) => None,
        Error::Portal(_) | Error::Response(_) => Some(ColorPickProblem::Refused),
        _ => None,
    }
}

#[cfg(target_os = "linux")]
fn failure(error: ashpd::Error) -> anyhow::Error {
    let problem = problem(&error);
    let error = anyhow::Error::from(error);
    match problem {
        Some(problem) => error.context(problem),
        None => error,
    }
}

/// The picked colour, `None` when the user cancelled.
#[cfg(target_os = "linux")]
async fn ask() -> anyhow::Result<Option<[f64; 3]>> {
    use super::portal::{SCREENSHOT, version_of};
    use ashpd::desktop::ResponseError;
    use ashpd::desktop::screenshot::{ColorOptions, ScreenshotProxy};

    let connection = zbus::Connection::session().await?;
    super::portal::register_app(&connection).await;
    can_pick(SCREENSHOT, version_of(&connection, SCREENSHOT).await)?;
    let proxy = ScreenshotProxy::with_connection(connection)
        .await
        .map_err(failure)?;
    let answer = proxy
        .pick_color(None, ColorOptions::default())
        .await
        .and_then(|request| request.response());
    match answer {
        Ok(colour) => picked(colour.red(), colour.green(), colour.blue())
            .map(Some)
            .ok_or_else(|| anyhow::anyhow!("the portal gave no colour: {colour:?}")),
        Err(ashpd::Error::Response(ResponseError::Cancelled)) => Ok(None),
        Err(error) => Err(failure(error)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREENSHOT: &str = "org.freedesktop.portal.Screenshot";

    fn unread(name: Option<&str>, detail: &str) -> Result<u32, VersionUnread> {
        let name = name.map(|name| format!("org.freedesktop.DBus.Error.{name}"));
        Err(VersionUnread::told(
            SCREENSHOT,
            name.as_deref(),
            detail.into(),
        ))
    }

    #[test]
    fn a_portal_that_does_not_run_hides_the_picker_only_when_the_bus_says_there_is_none() {
        for (seen, expected) in [
            (InterfaceSeen::Startable, Support::Available),
            (InterfaceSeen::Unknown, Support::Available),
            (InterfaceSeen::Missing, Support::Absent),
        ] {
            assert_eq!(offered(SCREENSHOT, seen.clone()), expected, "{seen:?}");
        }
    }

    #[test]
    fn a_running_portal_hides_the_picker_only_when_its_answer_says_there_is_none() {
        let gone = "No such interface “org.freedesktop.portal.Screenshot”";
        for (answer, expected) in [
            (Ok(0), Support::Absent),
            (Ok(1), Support::Absent),
            (Ok(2), Support::Available),
            (Ok(3), Support::Available),
            (unread(Some("ServiceUnknown"), "no name"), Support::Absent),
            (unread(Some("UnknownInterface"), "none"), Support::Absent),
            (unread(Some("InvalidArgs"), gone), Support::Absent),
            (
                unread(Some("InvalidArgs"), "a bad call"),
                Support::Available,
            ),
            (unread(Some("NoReply"), "it took long"), Support::Available),
            (unread(Some("AccessDenied"), gone), Support::Available),
            (unread(Some("Failed"), ""), Support::Available),
            (unread(None, "not a number"), Support::Available),
        ] {
            let text = format!("{answer:?}");
            let offered = offered(SCREENSHOT, InterfaceSeen::Running(answer));
            assert_eq!(offered, expected, "{text}");
        }
    }

    #[test]
    fn only_an_answer_that_says_so_means_that_there_is_no_picker() {
        let no_picker = Some(ColorPickProblem::NoPicker);
        for version in [PICK_COLOR_VERSION, PICK_COLOR_VERSION + 1, u32::MAX] {
            assert!(can_pick(SCREENSHOT, Ok(version)).is_ok(), "{version}");
        }
        let gone = "No such interface “org.freedesktop.portal.Screenshot”";
        for (answer, expected, logged) in [
            (Ok(0), no_picker, "has version 0, picking needs 2"),
            (Ok(1), no_picker, "has version 1, picking needs 2"),
            (unread(Some("InvalidArgs"), gone), no_picker, gone),
            (unread(Some("UnknownInterface"), "none"), no_picker, "none"),
            (
                unread(Some("ServiceUnknown"), "no name"),
                no_picker,
                "no name",
            ),
            (
                unread(Some("InvalidArgs"), "a bad call"),
                None,
                "a bad call",
            ),
            (
                unread(Some("NoReply"), "it took long"),
                None,
                "it took long",
            ),
            (unread(Some("AccessDenied"), gone), None, gone),
            (unread(Some("UnknownProperty"), "none"), None, "none"),
            (unread(Some("Failed"), ""), None, "was not read: "),
            (unread(None, "not a number"), None, "not a number"),
        ] {
            let text = format!("{answer:?}");
            let failed = can_pick(SCREENSHOT, answer).map(|()| None);
            let failed = crate::pick_outcome(Ok(failed)).unwrap_err();
            assert_eq!(failed.problem, expected, "{text}");
            assert!(failed.detail.ends_with(logged), "{}", failed.detail);
        }
    }

    #[test]
    fn the_portals_colour_is_kept_in_range_and_a_nan_is_no_colour() {
        assert_eq!(picked(0.0, 0.0, 0.0), Some([0.0, 0.0, 0.0]));
        assert_eq!(picked(1.0, 1.0, 1.0), Some([1.0, 1.0, 1.0]));
        assert_eq!(picked(0.25, 0.5, 0.75), Some([0.25, 0.5, 0.75]));
        assert_eq!(
            picked(-0.01, 1.0000001, f64::INFINITY),
            Some([0.0, 1.0, 1.0]),
            "clamped"
        );
        assert_eq!(picked(f64::NEG_INFINITY, 0.5, 0.5), Some([0.0, 0.5, 0.5]));
        assert_eq!(picked(f64::NAN, 0.5, 0.5), None);
        assert_eq!(picked(0.5, 0.5, f64::NAN), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_portals_error_says_whether_it_has_no_picker_or_refused() {
        use crate::ColorPickProblem::{NoPicker, Refused};
        use ashpd::desktop::ResponseError;
        use ashpd::{Error, PortalError};

        let interface = "org.freedesktop.portal.Screenshot".try_into().unwrap();
        for (error, expected) in [
            (Error::PortalNotFound(interface), Some(NoPicker)),
            (Error::Response(ResponseError::Other), Some(Refused)),
            (
                Error::Portal(PortalError::NotAllowed("no".into())),
                Some(Refused),
            ),
            (
                Error::Portal(PortalError::Failed("no".into())),
                Some(Refused),
            ),
            (
                Error::Portal(PortalError::ZBus(zbus::Error::InvalidReply)),
                None,
            ),
            (Error::Zbus(zbus::Error::InvalidReply), None),
            (Error::NoResponse, None),
        ] {
            let text = error.to_string();
            let failed = crate::pick_outcome(Ok(Err(failure(error)))).unwrap_err();
            assert_eq!(failed.problem, expected, "{text}");
            assert!(failed.detail.ends_with(&text), "{}", failed.detail);
        }
    }
}
