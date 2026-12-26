//! The shape of the system blur GPUI puts under a window: an image mask on its effect view.

use anyhow::{Context, Result};
use block2::RcBlock;
use objc2::Message;
use objc2::rc::Retained;
use objc2_app_kit::{NSBezierPath, NSColor, NSImage, NSImageResizingMode, NSVisualEffectView};
use objc2_foundation::{NSEdgeInsets, NSPoint, NSRect, NSSize};
use raw_window_handle::HasWindowHandle;

use super::overlay::gpui_view;
use crate::{BlurMask, BlurOutline, BlurStep};

/// GPUI removes its effect view and makes a new one when the window's appearance changes, so it
/// is looked up on each call.
fn effect_view(window: &dyn HasWindowHandle) -> Result<Option<Retained<NSVisualEffectView>>> {
    let view = gpui_view(window)?;
    // SAFETY: a plain getter on a live view, on the main thread (`gpui_view` checked it).
    let parent = unsafe { view.superview() }.context("the view has no parent")?;
    Ok(parent.subviews().iter().find_map(|view| {
        view.downcast_ref::<NSVisualEffectView>()
            .map(|v| v.retain())
    }))
}

pub(crate) fn set_blur_mask(
    window: &dyn HasWindowHandle,
    mask: &BlurMask,
    changed: bool,
) -> Result<()> {
    let Some(view) = effect_view(window)? else {
        return Ok(());
    };
    let size = view.bounds().size;
    // An outline is drawn for one size and would stretch with the window.
    let fits = |image: &NSImage| !matches!(mask, BlurMask::Outlines(_)) || image.size() == size;
    let image = match mask {
        BlurMask::Hidden => {
            view.setHidden(true);
            return Ok(());
        }
        _ if !changed && view.maskImage().is_some_and(|image| fits(&image)) => return Ok(()),
        BlurMask::Rounded(radius) => rounded(*radius),
        BlurMask::Outlines(outlines) => outlined(size, outlines.clone()),
    };
    view.setMaskImage(Some(&image));
    view.setHidden(false);
    Ok(())
}

/// The smallest rounded rectangle of `radius`; its middle stretches to any size.
fn rounded(radius: f64) -> Retained<NSImage> {
    let side = 2.0 * radius + 1.0;
    let image = image(NSSize::new(side, side), move |bounds| {
        NSColor::blackColor().setFill();
        NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(bounds, radius, radius).fill();
    });
    image.setCapInsets(NSEdgeInsets {
        top: radius,
        left: radius,
        bottom: radius,
        right: radius,
    });
    image.setResizingMode(NSImageResizingMode::Stretch);
    image
}

fn outlined(size: NSSize, outlines: Vec<BlurOutline>) -> Retained<NSImage> {
    image(size, move |_| {
        for outline in &outlines {
            NSColor::blackColor()
                .colorWithAlphaComponent(outline.alpha)
                .setFill();
            let path = NSBezierPath::bezierPath();
            for step in &outline.steps {
                let at = |(x, y): (f64, f64)| NSPoint::new(x, y);
                match *step {
                    BlurStep::Move(to) => path.moveToPoint(at(to)),
                    BlurStep::Line(to) => path.lineToPoint(at(to)),
                    BlurStep::Curve { to, first, second } => {
                        path.curveToPoint_controlPoint1_controlPoint2(at(to), at(first), at(second))
                    }
                }
            }
            path.closePath();
            path.fill();
        }
    })
}

/// An image `draw` fills from its top-left corner, at the scale of the screen it is shown on.
fn image(size: NSSize, draw: impl Fn(NSRect) + 'static) -> Retained<NSImage> {
    let draw = RcBlock::new(move |bounds: NSRect| {
        draw(bounds);
        true.into()
    });
    NSImage::imageWithSize_flipped_drawingHandler(size, true, &draw)
}

#[cfg(test)]
mod tests {
    use super::*;
    use objc2::AnyThread;
    use objc2_app_kit::{NSBitmapImageRep, NSDeviceRGBColorSpace, NSGraphicsContext};

    /// The alpha at each of `points` (from the top left) of `image` drawn over `size` points.
    fn alphas(image: &NSImage, size: (f64, f64), points: &[(isize, isize)]) -> Vec<f64> {
        // SAFETY: null planes make AppKit allocate the pixels; the format is plain 8-bit RGBA.
        let bitmap = unsafe {
            NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
                NSBitmapImageRep::alloc(),
                std::ptr::null_mut(),
                size.0 as isize,
                size.1 as isize,
                8,
                4,
                true,
                false,
                NSDeviceRGBColorSpace,
                0,
                0,
            )
        }
        .unwrap();
        let context = NSGraphicsContext::graphicsContextWithBitmapImageRep(&bitmap).unwrap();
        NSGraphicsContext::saveGraphicsState_class();
        NSGraphicsContext::setCurrentContext(Some(&context));
        image.drawInRect(NSRect::new(
            NSPoint::new(0.0, 0.0),
            NSSize::new(size.0, size.1),
        ));
        NSGraphicsContext::restoreGraphicsState_class();
        points
            .iter()
            .map(|&(x, y)| bitmap.colorAtX_y(x, y).unwrap().alphaComponent())
            .collect()
    }

    #[test]
    fn a_stretched_rounded_mask_keeps_its_corners() {
        let found = alphas(
            &rounded(12.0),
            (300.0, 100.0),
            &[
                (0, 0),
                (299, 0),
                (0, 99),
                (299, 99),
                (5, 5),
                (13, 0),
                (0, 13),
                (150, 50),
                (286, 99),
            ],
        );
        assert_eq!(found[..4], [0.0; 4], "corners");
        assert_eq!(found[4..], [1.0; 5], "inside: {found:?}");
    }

    #[test]
    fn an_outline_is_drawn_from_the_top_with_its_alpha() {
        let square = |x: f64, y: f64, side: f64, alpha| BlurOutline {
            steps: vec![
                BlurStep::Move((x, y)),
                BlurStep::Line((x + side, y)),
                BlurStep::Line((x + side, y + side)),
                BlurStep::Line((x, y + side)),
            ],
            alpha,
        };
        let image = outlined(
            NSSize::new(100.0, 60.0),
            vec![square(0.0, 0.0, 20.0, 1.0), square(50.0, 10.0, 20.0, 0.5)],
        );
        let points = [(5, 5), (19, 19), (21, 5), (5, 55), (60, 20), (60, 35)];
        let found = alphas(&image, (100.0, 60.0), &points);
        assert_eq!(found[..4], [1.0, 1.0, 0.0, 0.0], "top left, not bottom");
        assert!((found[4] - 0.5).abs() < 0.01, "{found:?}");
        assert_eq!(found[5], 0.0);
    }
}
