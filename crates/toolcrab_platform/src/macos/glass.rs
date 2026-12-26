//! The system's glass material (`NSGlassEffectView`, macOS 26 and later) under GPUI's view.

use anyhow::{Context, Result};
use objc2::rc::Retained;
use objc2::runtime::AnyClass;
use objc2::{MainThreadMarker, Message};
use objc2_app_kit::{
    NSAppearance, NSAppearanceCustomization, NSAppearanceNameAqua, NSAppearanceNameDarkAqua,
    NSAutoresizingMaskOptions, NSColor, NSGlassEffectView, NSGlassEffectViewStyle, NSView,
    NSWindowOrderingMode,
};
use objc2_foundation::{NSPoint, NSRect, NSSize};
use raw_window_handle::HasWindowHandle;

use super::overlay::gpui_view;
use crate::{GlassLook, GlassPane, Unsupported};

/// Asked at run time: naming the class on an older macOS would panic.
pub(crate) fn glass_available() -> bool {
    AnyClass::get(c"NSGlassEffectView").is_some()
}

pub(crate) fn set_glass(
    window: &dyn HasWindowHandle,
    panes: &[GlassPane],
    look: &GlassLook,
) -> Result<()> {
    if !glass_available() {
        return Err(Unsupported("the system's glass").into());
    }
    lay(&*gpui_view(window)?, panes, look)
}

/// Lays the panes below `view`, beside it in its parent. The parent's other views stay.
fn lay(view: &NSView, panes: &[GlassPane], look: &GlassLook) -> Result<()> {
    let mtm = MainThreadMarker::new().context("windows are changed on the main thread")?;
    // SAFETY: a plain getter on a live view, on the main thread.
    let parent = unsafe { view.superview() }.context("the view has no parent")?;
    let mut old = glass_views(&parent).into_iter();
    for pane in panes {
        let glass = old.next().unwrap_or_else(|| {
            let glass = NSGlassEffectView::new(mtm);
            parent.addSubview_positioned_relativeTo(
                &glass,
                NSWindowOrderingMode::Below,
                Some(view),
            );
            glass
        });
        let size = parent.bounds().size;
        glass.setFrame(frame(pane, size, parent.isFlipped()));
        glass.setAutoresizingMask(if fills(pane, size) {
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable
        } else {
            NSAutoresizingMaskOptions::ViewNotSizable
        });
        glass.setCornerRadius(pane.radius);
        glass.setStyle(if look.clear {
            NSGlassEffectViewStyle::Clear
        } else {
            NSGlassEffectViewStyle::Regular
        });
        let tint = look.tint.map(|[red, green, blue, alpha]| {
            NSColor::colorWithSRGBRed_green_blue_alpha(red, green, blue, alpha)
        });
        glass.setTintColor(tint.as_deref());
        // SAFETY: AppKit's constant strings, there since macOS 10.14.
        let name = unsafe {
            if look.dark {
                NSAppearanceNameDarkAqua
            } else {
                NSAppearanceNameAqua
            }
        };
        glass.setAppearance(NSAppearance::appearanceNamed(name).as_deref());
    }
    for unused in old {
        unused.removeFromSuperview();
    }
    Ok(())
}

fn glass_views(parent: &NSView) -> Vec<Retained<NSGlassEffectView>> {
    parent
        .subviews()
        .iter()
        .filter_map(|view| view.downcast_ref::<NSGlassEffectView>().map(|v| v.retain()))
        .collect()
}

fn frame(pane: &GlassPane, parent: NSSize, flipped: bool) -> NSRect {
    let y = if flipped {
        pane.y
    } else {
        parent.height - pane.y - pane.height
    };
    NSRect::new(
        NSPoint::new(pane.x, y),
        NSSize::new(pane.width, pane.height),
    )
}

/// Whether the pane covers its whole parent, and so follows it when the window is resized.
fn fills(pane: &GlassPane, parent: NSSize) -> bool {
    let close = |a: f64, b: f64| (a - b).abs() < 0.5;
    close(pane.x, 0.0)
        && close(pane.y, 0.0)
        && close(pane.width, parent.width)
        && close(pane.height, parent.height)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PANE: GlassPane = GlassPane {
        x: 10.0,
        y: 20.0,
        width: 100.0,
        height: 40.0,
        radius: 12.0,
    };

    #[test]
    fn a_pane_is_placed_from_the_top_in_both_kinds_of_view() {
        let size = NSSize::new(300.0, 200.0);
        assert_eq!(frame(&PANE, size, true).origin, NSPoint::new(10.0, 20.0));
        let up = frame(&PANE, size, false);
        assert_eq!(up.origin, NSPoint::new(10.0, 140.0));
        assert_eq!(up.size, NSSize::new(100.0, 40.0));
    }

    #[test]
    fn only_a_pane_over_the_whole_view_follows_its_size() {
        let whole = GlassPane {
            x: 0.0,
            y: 0.0,
            ..PANE
        };
        assert!(fills(&whole, NSSize::new(100.0, 40.0)));
        assert!(fills(&whole, NSSize::new(100.4, 39.6)));
        for size in [(100.6, 40.0), (100.0, 41.0), (99.0, 40.0)] {
            assert!(!fills(&whole, NSSize::new(size.0, size.1)), "{size:?}");
        }
        assert!(!fills(&PANE, NSSize::new(100.0, 40.0)), "moved");
    }
}
