//! The text caret of the focused app through the Accessibility API (`ax`): the system-wide
//! focused element, the start of its selected text range, the bounds of that range on screen
//! and the element's own frame. `rect_value` reads such a bounds value for the selection reader
//! too.

use std::ffi::c_void;
use std::ptr;

use objc2_foundation::ns_string;

use super::ax::{
    AX_SUCCESS, AXError, CFTypeRef, Owned, attribute, element_attribute, key, system_wide,
};
use crate::{Caret, ScreenRect};

/// `CFRange`: `CFIndex` is a signed long.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
struct CFRange {
    location: isize,
    length: isize,
}

/// `CGRect` on a 64-bit Mac: origin then size, all `f64`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
struct CGRect {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

/// `CGPoint` on a 64-bit Mac.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
struct CGPoint {
    x: f64,
    y: f64,
}

/// `CGSize` on a 64-bit Mac.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
struct CGSize {
    width: f64,
    height: f64,
}

/// A type an AXValue holds, with its `AXValueType`.
trait AxValue: Default {
    const KIND: u32;
}

impl AxValue for CGPoint {
    /// `kAXValueTypeCGPoint`.
    const KIND: u32 = 1;
}

impl AxValue for CGSize {
    /// `kAXValueTypeCGSize`.
    const KIND: u32 = 2;
}

impl AxValue for CFRange {
    /// `kAXValueTypeCFRange`.
    const KIND: u32 = 4;
}

impl AxValue for CGRect {
    /// `kAXValueTypeCGRect`.
    const KIND: u32 = 3;
}

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXUIElementCopyParameterizedAttributeValue(
        element: CFTypeRef,
        attribute: CFTypeRef,
        parameter: CFTypeRef,
        result: *mut CFTypeRef,
    ) -> AXError;
    fn AXValueCreate(kind: u32, value: *const c_void) -> CFTypeRef;
    fn AXValueGetTypeID() -> usize;
    fn AXValueGetValue(value: CFTypeRef, kind: u32, out: *mut c_void) -> u8;
}

/// The caret's rect and its element's frame in global top-left points, as the focused app
/// reports them; `None` without the permission, a focused element or a selected range, or when
/// the app gives no caret bounds. No frame when the element gives no position or size.
pub(crate) fn caret() -> Option<Caret> {
    if !super::paste::accessibility_granted() {
        return None;
    }
    let focused = element_attribute(&system_wide()?, ns_string!("AXFocusedUIElement"))?;
    let selected = attribute(&focused, ns_string!("AXSelectedTextRange"))?;
    let range: CFRange = value(&selected).filter(|range: &CFRange| range.location >= 0)?;
    let at = |location: isize, length: isize| bounds(&focused, CFRange { location, length });
    // An empty range has no bounds in some apps; the character before it ends where it starts.
    let caret = at(range.location, 0)
        .filter(|rect| crate::caret_known(*rect))
        .or_else(|| {
            let before = at(range.location.checked_sub(1).filter(|at| *at >= 0)?, 1)?;
            Some(ScreenRect {
                x: before.x + before.width,
                width: 0.0,
                ..before
            })
        })?;
    Some(Caret {
        caret,
        field: frame(&focused),
    })
}

/// `element`'s frame from its `AXPosition` and `AXSize`.
pub(super) fn frame(element: &Owned) -> Option<ScreenRect> {
    let at: CGPoint = value(&attribute(element, ns_string!("AXPosition"))?)?;
    let size: CGSize = value(&attribute(element, ns_string!("AXSize"))?)?;
    Some(ScreenRect {
        x: at.x,
        y: at.y,
        width: size.width,
        height: size.height,
    })
}

/// The bounds `element` gives for `range` of its text.
fn bounds(element: &Owned, range: CFRange) -> Option<ScreenRect> {
    // SAFETY: `range` is a live CFRange, the type the kind names; the call copies it.
    let parameter = Owned::new(unsafe { AXValueCreate(CFRange::KIND, (&raw const range).cast()) })?;
    let mut out: CFTypeRef = ptr::null();
    // SAFETY: as in `attribute`; `parameter` is a live AXValue.
    let error = unsafe {
        AXUIElementCopyParameterizedAttributeValue(
            element.0,
            key(ns_string!("AXBoundsForRange")),
            parameter.0,
            &raw mut out,
        )
    };
    let result = Owned::new(out)?;
    if error != AX_SUCCESS {
        return None;
    }
    rect_value(&result)
}

/// An Accessibility rect as it is: both are global points from the primary screen's top-left
/// corner, y down.
fn screen(rect: CGRect) -> ScreenRect {
    ScreenRect {
        x: rect.x,
        y: rect.y,
        width: rect.width,
        height: rect.height,
    }
}

/// The rect `object` holds when it is a rect AXValue, taken as `screen` takes it.
pub(super) fn rect_value(object: &Owned) -> Option<ScreenRect> {
    Some(screen(value(object)?))
}

/// What `object` holds when it is an AXValue of `T`'s kind.
fn value<T: AxValue>(object: &Owned) -> Option<T> {
    // SAFETY: reads a constant.
    if object.type_id() != unsafe { AXValueGetTypeID() } {
        return None;
    }
    let mut out = T::default();
    // SAFETY: `object` is a live AXValue (checked above); the call writes a value of the kind
    // `T::KIND` names, which is `T`'s layout, and only when the value holds that kind.
    let read = unsafe { AXValueGetValue(object.0, T::KIND, (&raw mut out).cast()) };
    (read != 0).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_created_value_is_owned_read_back_and_released_once() {
        let range = CFRange {
            location: 7,
            length: 3,
        };
        // SAFETY: as in `bounds`.
        let object = Owned::new(unsafe { AXValueCreate(CFRange::KIND, (&raw const range).cast()) })
            .expect("a new AXValue");
        let back: CFRange = value(&object).expect("a CFRange");
        assert_eq!((back.location, back.length), (7, 3));
        assert!(value::<CGRect>(&object).is_none(), "another kind");
    }

    #[test]
    fn a_point_and_a_size_read_back_as_their_own_kinds_only() {
        let point = CGPoint { x: 12.5, y: -40.0 };
        // SAFETY: as in `bounds`.
        let object = Owned::new(unsafe { AXValueCreate(CGPoint::KIND, (&raw const point).cast()) })
            .expect("a new AXValue");
        let back: CGPoint = value(&object).expect("a CGPoint");
        assert_eq!((back.x, back.y), (12.5, -40.0));
        assert!(value::<CGSize>(&object).is_none(), "a point is not a size");
        let size = CGSize {
            width: 300.0,
            height: 36.0,
        };
        // SAFETY: as in `bounds`.
        let object = Owned::new(unsafe { AXValueCreate(CGSize::KIND, (&raw const size).cast()) })
            .expect("a new AXValue");
        let back: CGSize = value(&object).expect("a CGSize");
        assert_eq!((back.width, back.height), (300.0, 36.0));
        assert!(value::<CGPoint>(&object).is_none(), "a size is not a point");
    }

    fn rect(x: f64, y: f64, width: f64, height: f64) -> ScreenRect {
        ScreenRect {
            x,
            y,
            width,
            height,
        }
    }

    #[test]
    fn an_accessibility_rect_is_taken_as_it_is() {
        let given = CGRect {
            x: -1200.5,
            y: 40.25,
            width: 600.0,
            height: 36.0,
        };
        assert_eq!(screen(given), rect(-1200.5, 40.25, 600.0, 36.0));
    }
}
