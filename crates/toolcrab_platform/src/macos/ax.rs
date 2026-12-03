//! The Accessibility API's elements and attributes, shared by the caret and the selection
//! readers. Callable from any thread; each message waits at most `TIMEOUT` for the app.

use std::ffi::c_void;
use std::ptr;

use objc2_foundation::{NSString, ns_string};

pub(super) type CFTypeRef = *const c_void;
pub(super) type AXError = i32;

pub(super) const AX_SUCCESS: AXError = 0;
/// How long one question to an app may take, so a hung app cannot hold us.
pub(super) const TIMEOUT: f32 = 0.25;

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXUIElementCreateSystemWide() -> CFTypeRef;
    fn AXUIElementCreateApplication(pid: i32) -> CFTypeRef;
    fn AXUIElementGetTypeID() -> usize;
    fn AXUIElementGetPid(element: CFTypeRef, pid: *mut i32) -> AXError;
    fn AXUIElementSetMessagingTimeout(element: CFTypeRef, seconds: f32) -> AXError;
    fn AXUIElementCopyAttributeValue(
        element: CFTypeRef,
        attribute: CFTypeRef,
        value: *mut CFTypeRef,
    ) -> AXError;
    fn AXUIElementIsAttributeSettable(
        element: CFTypeRef,
        attribute: CFTypeRef,
        settable: *mut u8,
    ) -> AXError;
    fn AXUIElementSetAttributeValue(
        element: CFTypeRef,
        attribute: CFTypeRef,
        value: CFTypeRef,
    ) -> AXError;
    fn AXUIElementCopyElementAtPosition(
        element: CFTypeRef,
        x: f32,
        y: f32,
        found: *mut CFTypeRef,
    ) -> AXError;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFGetTypeID(object: CFTypeRef) -> usize;
    fn CFStringGetTypeID() -> usize;
    fn CFRelease(object: CFTypeRef);
    static kCFBooleanTrue: CFTypeRef;
    static kCFBooleanFalse: CFTypeRef;
}

/// A Core Foundation object we own (a Create or Copy result), released on drop.
pub(super) struct Owned(pub(super) CFTypeRef);

impl Owned {
    pub(super) fn new(object: CFTypeRef) -> Option<Self> {
        // Lazily: an `Owned(null)` built and dropped would call `CFRelease(NULL)`, which traps.
        (!object.is_null()).then(|| Self(object))
    }

    pub(super) fn type_id(&self) -> usize {
        // SAFETY: `self.0` is a live CF object.
        unsafe { CFGetTypeID(self.0) }
    }

    /// `self` when it is an AXUIElement, with the `TIMEOUT` set on it.
    pub(super) fn element(self) -> Option<Self> {
        // SAFETY: reads a constant.
        if self.type_id() != unsafe { AXUIElementGetTypeID() } {
            return None;
        }
        // SAFETY: `self` is a live AXUIElement (checked above).
        unsafe { AXUIElementSetMessagingTimeout(self.0, TIMEOUT) };
        Some(self)
    }

    /// The text `self` holds when it is a CFString.
    pub(super) fn string(&self) -> Option<String> {
        // SAFETY: reads a constant.
        if self.type_id() != unsafe { CFStringGetTypeID() } {
            return None;
        }
        // SAFETY: a CFString is toll-free bridged to NSString and lives as long as `self`.
        Some(unsafe { &*self.0.cast::<NSString>() }.to_string())
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: we own one reference to a live object and give it up once.
        unsafe { CFRelease(self.0) }
    }
}

pub(super) fn key(name: &'static NSString) -> CFTypeRef {
    // An NSString is toll-free bridged to the CFString the API takes.
    (name as *const NSString).cast()
}

/// The system-wide element, which answers for the focused app.
pub(super) fn system_wide() -> Option<Owned> {
    // SAFETY: takes nothing and returns a new reference we own.
    let system = Owned::new(unsafe { AXUIElementCreateSystemWide() })?;
    // On the system-wide element this sets the timeout of every Accessibility call of this
    // process, which all use `TIMEOUT`.
    system.element()
}

/// The application element of process `pid`.
pub(super) fn application(pid: i32) -> Option<Owned> {
    // SAFETY: takes a plain number and returns a new reference we own.
    Owned::new(unsafe { AXUIElementCreateApplication(pid) })?.element()
}

/// The value of attribute `name` of `element`, which we then own.
pub(super) fn attribute(element: &Owned, name: &'static NSString) -> Option<Owned> {
    let mut out: CFTypeRef = ptr::null();
    // SAFETY: `element` is a live AXUIElement, `name` a live CFString, `out` a live slot the
    // call fills with a reference we own (or leaves null).
    let error = unsafe { AXUIElementCopyAttributeValue(element.0, key(name), &raw mut out) };
    let value = Owned::new(out)?;
    (error == AX_SUCCESS).then_some(value)
}

/// Attribute `name` of `element` as an element.
pub(super) fn element_attribute(element: &Owned, name: &'static NSString) -> Option<Owned> {
    attribute(element, name)?.element()
}

/// Attribute `name` of `element` as text.
pub(super) fn string_attribute(element: &Owned, name: &'static NSString) -> Option<String> {
    attribute(element, name)?.string()
}

/// Whether `element` lets attribute `name` be set; `None` when it does not tell.
pub(super) fn settable(element: &Owned, name: &'static NSString) -> Option<bool> {
    let mut out = 0u8;
    // SAFETY: as in `attribute`; `out` is a live Boolean slot.
    let error = unsafe { AXUIElementIsAttributeSettable(element.0, key(name), &raw mut out) };
    (error == AX_SUCCESS).then_some(out != 0)
}

/// Whether `value` is the CFBoolean true.
pub(super) fn is_true(value: &Owned) -> bool {
    // SAFETY: reads a constant that lives for the whole run.
    ptr::eq(value.0, unsafe { kCFBooleanTrue })
}

/// Sets boolean attribute `name` of `element`; whether the app took it.
pub(super) fn set_flag(element: &Owned, name: &'static NSString, on: bool) -> bool {
    // SAFETY: the constants live for the whole run.
    let value = unsafe { if on { kCFBooleanTrue } else { kCFBooleanFalse } };
    // SAFETY: as in `attribute`; the call only reads `value`.
    unsafe { AXUIElementSetAttributeValue(element.0, key(name), value) == AX_SUCCESS }
}

/// The element of any app at global top-left point `at`, asked through `system`.
pub(super) fn element_at(system: &Owned, at: (f64, f64)) -> Option<Owned> {
    let mut out: CFTypeRef = ptr::null();
    // SAFETY: `system` is a live AXUIElement and `out` a live slot the call fills with a
    // reference we own (or leaves null).
    let error = unsafe {
        AXUIElementCopyElementAtPosition(system.0, at.0 as f32, at.1 as f32, &raw mut out)
    };
    let found = Owned::new(out)?;
    (error == AX_SUCCESS).then_some(found)?.element()
}

/// The process `element` belongs to.
pub(super) fn pid(element: &Owned) -> Option<i32> {
    let mut pid = 0;
    // SAFETY: `element` is a live AXUIElement and `pid` a live slot.
    let error = unsafe { AXUIElementGetPid(element.0, &raw mut pid) };
    (error == AX_SUCCESS && pid > 0).then_some(pid)
}

/// `element`'s parent.
pub(super) fn parent(element: &Owned) -> Option<Owned> {
    element_attribute(element, ns_string!("AXParent"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_null_result_owns_nothing_and_releases_nothing() {
        assert!(Owned::new(ptr::null()).is_none());
    }

    #[test]
    fn a_string_reads_back_and_is_no_element() {
        let text = ns_string!("two words");
        // SAFETY: retains a live, toll-free bridged string we then own a reference to.
        let owned = Owned::new(unsafe { CFRetain(key(text)) }).unwrap();
        assert_eq!(owned.string().as_deref(), Some("two words"));
        assert!(owned.element().is_none());
    }

    #[test]
    fn only_the_true_constant_is_true() {
        // SAFETY: retains constants that live for the whole run; we then own one reference.
        let on = Owned::new(unsafe { CFRetain(kCFBooleanTrue) }).unwrap();
        // SAFETY: as above.
        let off = Owned::new(unsafe { CFRetain(kCFBooleanFalse) }).unwrap();
        assert!(is_true(&on));
        assert!(!is_true(&off));
    }

    #[test]
    fn the_system_wide_element_is_an_element_and_no_string() {
        let system = system_wide().expect("the system-wide element");
        assert!(system.string().is_none());
        assert!(pid(&system).is_none(), "it belongs to no process");
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFRetain(object: CFTypeRef) -> CFTypeRef;
    }
}
