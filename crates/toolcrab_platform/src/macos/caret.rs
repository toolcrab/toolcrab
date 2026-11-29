//! The text caret of the focused app through the Accessibility API: the system-wide focused
//! element, the start of its selected text range, the bounds of that range on screen and the
//! element's own frame. The API may be called from any thread; each message waits at most
//! `TIMEOUT` for the app.

use std::ffi::c_void;
use std::ptr;

use objc2_foundation::{NSString, ns_string};

use crate::{Caret, ScreenRect};

type CFTypeRef = *const c_void;
type AXError = i32;

const AX_SUCCESS: AXError = 0;
/// How long one question to the focused app may take, so a hung app cannot hold us.
const TIMEOUT: f32 = 0.25;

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
    fn AXUIElementCreateSystemWide() -> CFTypeRef;
    fn AXUIElementGetTypeID() -> usize;
    fn AXUIElementSetMessagingTimeout(element: CFTypeRef, seconds: f32) -> AXError;
    fn AXUIElementCopyAttributeValue(
        element: CFTypeRef,
        attribute: CFTypeRef,
        value: *mut CFTypeRef,
    ) -> AXError;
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

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFGetTypeID(object: CFTypeRef) -> usize;
    fn CFRelease(object: CFTypeRef);
}

/// A Core Foundation object we own (a Create or Copy result), released on drop.
struct Owned(CFTypeRef);

impl Owned {
    fn new(object: CFTypeRef) -> Option<Self> {
        // Lazily: an `Owned(null)` built and dropped would call `CFRelease(NULL)`, which traps.
        (!object.is_null()).then(|| Self(object))
    }

    fn type_id(&self) -> usize {
        // SAFETY: `self.0` is a live CF object.
        unsafe { CFGetTypeID(self.0) }
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: we own one reference to a live object and give it up once.
        unsafe { CFRelease(self.0) }
    }
}

fn key(name: &'static NSString) -> CFTypeRef {
    // An NSString is toll-free bridged to the CFString the API takes.
    (name as *const NSString).cast()
}

/// The caret's rect and its element's frame in global top-left points, as the focused app
/// reports them; `None` without the permission, a focused element or a selected range, or when
/// the app gives no caret bounds. No frame when the element gives no position or size.
pub(crate) fn caret() -> Option<Caret> {
    if !super::paste::accessibility_granted() {
        return None;
    }
    // SAFETY: takes nothing and returns a new reference we own.
    let system = Owned::new(unsafe { AXUIElementCreateSystemWide() })?;
    // SAFETY: `system` is a live AXUIElement. On the system-wide element this sets the timeout
    // of this process's every Accessibility call; Toolcrab makes no other such calls.
    unsafe { AXUIElementSetMessagingTimeout(system.0, TIMEOUT) };
    let focused = attribute(&system, ns_string!("AXFocusedUIElement"))?;
    // SAFETY: reads a constant.
    if focused.type_id() != unsafe { AXUIElementGetTypeID() } {
        return None;
    }
    // SAFETY: `focused` is a live AXUIElement (checked above).
    unsafe { AXUIElementSetMessagingTimeout(focused.0, TIMEOUT) };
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
fn frame(element: &Owned) -> Option<ScreenRect> {
    let at: CGPoint = value(&attribute(element, ns_string!("AXPosition"))?)?;
    let size: CGSize = value(&attribute(element, ns_string!("AXSize"))?)?;
    Some(ScreenRect {
        x: at.x,
        y: at.y,
        width: size.width,
        height: size.height,
    })
}

/// The value of attribute `name` of `element`, which we then own.
fn attribute(element: &Owned, name: &'static NSString) -> Option<Owned> {
    let mut out: CFTypeRef = ptr::null();
    // SAFETY: `element` is a live AXUIElement, `name` a live CFString, `out` a live slot the
    // call fills with a reference we own (or leaves null).
    let error = unsafe { AXUIElementCopyAttributeValue(element.0, key(name), &raw mut out) };
    let value = Owned::new(out)?;
    (error == AX_SUCCESS).then_some(value)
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
    let rect: CGRect = value(&result)?;
    Some(ScreenRect {
        x: rect.x,
        y: rect.y,
        width: rect.width,
        height: rect.height,
    })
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
    fn a_null_result_owns_nothing_and_releases_nothing() {
        assert!(Owned::new(ptr::null()).is_none());
    }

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
}
