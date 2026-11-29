//! The system colour loupe (`NSColorSampler`). It shows the magnifier itself and hands back
//! only the colour under the click, so no screen-recording permission is involved.

use std::cell::RefCell;

use anyhow::{Context, Result};
use block2::RcBlock;
use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2_app_kit::{NSColor, NSColorSampler, NSColorSpace};

use crate::OnColorPicked;

thread_local! {
    /// The sampler of the session that runs now (kept alive until its handler ran).
    static SAMPLER: RefCell<Option<Retained<NSColorSampler>>> = const { RefCell::new(None) };
}

pub(crate) fn pick_color(on_done: OnColorPicked) -> Result<()> {
    MainThreadMarker::new().context("the colour loupe is shown from the main thread")?;
    let on_done = RefCell::new(Some(on_done));
    let handler = RcBlock::new(move |color: *mut NSColor| {
        // SAFETY: AppKit passes a valid colour or nil, alive for the duration of the call.
        let picked = unsafe { color.as_ref() }.and_then(srgb);
        if let Some(on_done) = on_done.borrow_mut().take() {
            on_done(Ok(picked));
        }
        SAMPLER.with(|sampler| sampler.borrow_mut().take());
    });
    let sampler = NSColorSampler::new();
    // SAFETY: a valid block; AppKit calls it once on the main thread, with nil on cancel.
    unsafe { sampler.showSamplerWithSelectionHandler(&handler) };
    SAMPLER.with(|slot| *slot.borrow_mut() = Some(sampler));
    Ok(())
}

/// The colour's sRGB components (the loupe samples in the screen's colour space).
fn srgb(color: &NSColor) -> Option<[f64; 3]> {
    let converted = color.colorUsingColorSpace(&NSColorSpace::sRGBColorSpace())?;
    Some([
        converted.redComponent(),
        converted.greenComponent(),
        converted.blueComponent(),
    ])
}
