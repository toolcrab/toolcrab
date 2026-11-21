//! The screen colour picker: the portal's `Screenshot.PickColor` (version 2 on), asked on the
//! thread `toolcrab-color` with its own connection. The support rule and the reading of the
//! portal's colour are plain Rust; the call builds on Linux only.

use super::awake::InterfaceSeen;
use crate::Support;

/// The first Screenshot version with PickColor.
pub const PICK_COLOR_VERSION: u32 = 2;

/// Whether picking is offered. A portal not running yet counts: a desktop without PickColor
/// then ends the pick as a cancel.
pub fn support(seen: InterfaceSeen) -> Support {
    match seen {
        InterfaceSeen::Running(Some(version)) if version >= PICK_COLOR_VERSION => {
            Support::Available
        }
        InterfaceSeen::Startable => Support::Available,
        InterfaceSeen::Running(_) | InterfaceSeen::Missing => Support::Absent,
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
            let colour = match answer {
                Ok(Ok(colour)) => colour,
                Ok(Err(error)) => {
                    eprintln!("toolcrab: the colour picker failed: {error:#}");
                    None
                }
                Err(panic) => {
                    eprintln!(
                        "toolcrab: the colour picker stopped: {}",
                        super::portal::panic_text(panic.as_ref())
                    );
                    None
                }
            };
            on_done(colour);
        })?;
    Ok(())
}

/// The picked colour, `None` when the user cancelled.
#[cfg(target_os = "linux")]
async fn ask() -> anyhow::Result<Option<[f64; 3]>> {
    use ashpd::desktop::ResponseError;
    use ashpd::desktop::screenshot::{ColorOptions, ScreenshotProxy};

    let connection = zbus::Connection::session().await?;
    super::portal::register_app(&connection).await;
    let proxy = ScreenshotProxy::with_connection(connection).await?;
    if proxy.version() < PICK_COLOR_VERSION {
        anyhow::bail!("the Screenshot portal {} has no PickColor", proxy.version());
    }
    let answer = proxy
        .pick_color(None, ColorOptions::default())
        .await
        .and_then(|request| request.response());
    match answer {
        Ok(colour) => picked(colour.red(), colour.green(), colour.blue())
            .map(Some)
            .ok_or_else(|| anyhow::anyhow!("the portal gave no colour: {colour:?}")),
        Err(ashpd::Error::Response(ResponseError::Cancelled)) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picking_needs_screenshot_version_2() {
        let cases = [
            (InterfaceSeen::Running(Some(0)), Support::Absent),
            (InterfaceSeen::Running(Some(1)), Support::Absent),
            (InterfaceSeen::Running(Some(2)), Support::Available),
            (InterfaceSeen::Running(Some(3)), Support::Available),
            (InterfaceSeen::Running(None), Support::Absent),
            (InterfaceSeen::Startable, Support::Available),
            (InterfaceSeen::Missing, Support::Absent),
        ];
        for (seen, expected) in cases {
            assert_eq!(support(seen), expected, "{seen:?}");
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
}
