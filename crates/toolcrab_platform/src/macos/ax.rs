//! The Accessibility API's elements and attributes. Callable from any thread; each message waits
//! at most [`TIMEOUT`] for the app.

use std::ffi::c_void;
use std::ptr;
use std::time::Duration;

use objc2_foundation::{NSString, ns_string};

pub(super) type CFTypeRef = *const c_void;
pub(super) type AXError = i32;

pub(super) const AX_SUCCESS: AXError = 0;
/// `kAXErrorCannotComplete`: the app did not answer in time (busy or hung).
const AX_CANNOT_COMPLETE: AXError = -25204;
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
    fn AXUIElementCopyParameterizedAttributeValue(
        element: CFTypeRef,
        attribute: CFTypeRef,
        parameter: CFTypeRef,
        value: *mut CFTypeRef,
    ) -> AXError;
    fn AXUIElementPerformAction(element: CFTypeRef, action: CFTypeRef) -> AXError;
    fn AXValueGetTypeID() -> usize;
    fn AXValueGetType(value: CFTypeRef) -> u32;
    fn AXValueGetValue(value: CFTypeRef, kind: u32, out: *mut c_void) -> u8;
    fn AXValueCreate(kind: u32, value: *const c_void) -> CFTypeRef;
    fn AXTextMarkerRangeCreate(allocator: CFTypeRef, start: CFTypeRef, end: CFTypeRef)
    -> CFTypeRef;
    fn AXTextMarkerRangeCopyStartMarker(range: CFTypeRef) -> CFTypeRef;
    fn AXTextMarkerRangeCopyEndMarker(range: CFTypeRef) -> CFTypeRef;
    fn AXTextMarkerGetTypeID() -> usize;
    fn AXTextMarkerRangeGetTypeID() -> usize;
}

/// `kAXValueCFRangeType`.
const CF_RANGE_TYPE: u32 = 4;
/// `kCFNumberSInt64Type`.
const SINT64_TYPE: isize = 4;

#[repr(C)]
#[derive(Default)]
struct CFRange {
    location: isize,
    length: isize,
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFGetTypeID(object: CFTypeRef) -> usize;
    fn CFStringGetTypeID() -> usize;
    fn CFStringGetLength(string: CFTypeRef) -> isize;
    fn CFStringGetCharacters(string: CFTypeRef, range: CFRange, buffer: *mut u16);
    fn CFEqual(a: CFTypeRef, b: CFTypeRef) -> u8;
    fn CFRelease(object: CFTypeRef);
    fn CFRetain(object: CFTypeRef) -> CFTypeRef;
    fn CFArrayGetTypeID() -> usize;
    fn CFArrayGetCount(array: CFTypeRef) -> isize;
    fn CFArrayGetValueAtIndex(array: CFTypeRef, index: isize) -> CFTypeRef;
    fn CFArrayCreate(
        allocator: CFTypeRef,
        values: *const CFTypeRef,
        count: isize,
        callbacks: *const c_void,
    ) -> CFTypeRef;
    static kCFTypeArrayCallBacks: c_void;
    fn CFNumberGetTypeID() -> usize;
    fn CFNumberGetValue(number: CFTypeRef, kind: isize, out: *mut c_void) -> u8;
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

    /// `self` when it is an AXUIElement, with the [`TIMEOUT`] set on it.
    pub(super) fn element(self) -> Option<Self> {
        // SAFETY: reads a constant.
        if self.type_id() != unsafe { AXUIElementGetTypeID() } {
            return None;
        }
        // SAFETY: `self` is a live AXUIElement (checked above).
        unsafe { AXUIElementSetMessagingTimeout(self.0, TIMEOUT) };
        Some(self)
    }

    /// The text `self` holds when it is a CFString; half of a split surrogate pair reads as
    /// U+FFFD.
    pub(super) fn string(&self) -> Option<String> {
        // SAFETY: reads a constant.
        if self.type_id() != unsafe { CFStringGetTypeID() } {
            return None;
        }
        // Not through UTF-8: Chrome cuts a selection inside a surrogate pair, which NSString
        // cannot turn into UTF-8.
        // SAFETY: `self` is a live CFString.
        let length = unsafe { CFStringGetLength(self.0) };
        let mut units = vec![0u16; usize::try_from(length).ok()?];
        let range = CFRange {
            location: 0,
            length,
        };
        // SAFETY: `range` is the whole string and `units` holds exactly `length` units.
        unsafe { CFStringGetCharacters(self.0, range, units.as_mut_ptr()) };
        Some(String::from_utf16_lossy(&units))
    }
}

impl Clone for Owned {
    fn clone(&self) -> Self {
        // SAFETY: `self.0` is a live CF object; the new reference is ours.
        Self(unsafe { CFRetain(self.0) })
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: we own one reference to a live object and give it up once.
        unsafe { CFRelease(self.0) }
    }
}

pub(super) fn key(name: &'static NSString) -> CFTypeRef {
    (name as *const NSString).cast()
}

/// The system-wide element, which answers for the focused app.
///
/// Decision record: `docs/adr/0012-macos-asking-other-apps.md`.
pub(super) fn system_wide() -> Option<Owned> {
    // SAFETY: takes nothing and returns a new reference we own.
    let system = Owned::new(unsafe { AXUIElementCreateSystemWide() })?;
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

/// The app did not answer in the time it was given.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct NoAnswer;

/// [`attribute`] that waits at most `within` for the app instead of [`TIMEOUT`], and asks nothing
/// when that is zero. The limit stays on this `element` and its clones.
pub(super) fn attribute_within(
    element: &Owned,
    name: &'static NSString,
    within: Duration,
) -> Result<Option<Owned>, NoAnswer> {
    if within.is_zero() {
        return Err(NoAnswer);
    }
    // SAFETY: `element` is a live AXUIElement.
    unsafe { AXUIElementSetMessagingTimeout(element.0, within.as_secs_f32()) };
    let mut out: CFTypeRef = ptr::null();
    // SAFETY: as in `attribute`.
    let error = unsafe { AXUIElementCopyAttributeValue(element.0, key(name), &raw mut out) };
    let value = Owned::new(out);
    match error {
        AX_SUCCESS => Ok(value),
        AX_CANNOT_COMPLETE => Err(NoAnswer),
        _ => Ok(None),
    }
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

/// Boolean attribute `name` of `element`; `None` when the app did not answer, `Some(false)`
/// when it has no such attribute or no value.
pub(super) fn flag(element: &Owned, name: &'static NSString) -> Option<bool> {
    let mut out: CFTypeRef = ptr::null();
    // SAFETY: as in `attribute`.
    let error = unsafe { AXUIElementCopyAttributeValue(element.0, key(name), &raw mut out) };
    let value = Owned::new(out);
    match error {
        AX_SUCCESS => Some(value.is_some_and(|value| is_true(&value))),
        AX_CANNOT_COMPLETE => None,
        _ => Some(false),
    }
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

/// Parameterized attribute `name` of `element` for `parameter`, which we then own.
pub(super) fn parameterized(
    element: &Owned,
    name: &'static NSString,
    parameter: &Owned,
) -> Option<Owned> {
    let mut out: CFTypeRef = ptr::null();
    // SAFETY: as in `attribute`; `parameter` is a live CF object the call only reads.
    let error = unsafe {
        AXUIElementCopyParameterizedAttributeValue(element.0, key(name), parameter.0, &raw mut out)
    };
    let value = Owned::new(out)?;
    (error == AX_SUCCESS).then_some(value)
}

/// Performs action `name` (such as `AXPress`) on `element`; whether the app took it.
pub(super) fn perform(element: &Owned, name: &'static NSString) -> bool {
    // SAFETY: `element` is a live AXUIElement and `name` a live CFString.
    unsafe { AXUIElementPerformAction(element.0, key(name)) == AX_SUCCESS }
}

/// The location and length `value` holds when it is a range `AXValue`.
pub(super) fn range(value: &Owned) -> Option<(isize, isize)> {
    // SAFETY: reads a constant.
    if value.type_id() != unsafe { AXValueGetTypeID() } {
        return None;
    }
    let mut range = CFRange::default();
    // SAFETY: `value` is a live AXValue (checked above); `range` is a live `CFRange` slot,
    // filled only when the value is of that type.
    let read = unsafe {
        AXValueGetType(value.0) == CF_RANGE_TYPE
            && AXValueGetValue(value.0, CF_RANGE_TYPE, (&raw mut range).cast()) != 0
    };
    read.then_some((range.location, range.length))
}

/// A range `AXValue`, as a parameter.
pub(super) fn range_value(location: isize, length: isize) -> Option<Owned> {
    let range = CFRange { location, length };
    // SAFETY: the call copies the live `CFRange` and returns a new reference we own.
    Owned::new(unsafe { AXValueCreate(CF_RANGE_TYPE, (&raw const range).cast()) })
}

/// The start and end text markers of text marker range `range`.
pub(super) fn marker_ends(range: &Owned) -> Option<(Owned, Owned)> {
    // SAFETY: reads a constant.
    if range.type_id() != unsafe { AXTextMarkerRangeGetTypeID() } {
        return None;
    }
    // SAFETY: `range` is a live text marker range (checked above); each call returns a new
    // reference we own.
    let start = Owned::new(unsafe { AXTextMarkerRangeCopyStartMarker(range.0) })?;
    // SAFETY: as above.
    let end = Owned::new(unsafe { AXTextMarkerRangeCopyEndMarker(range.0) })?;
    Some((start, end))
}

/// The text marker range from marker `start` to marker `end`; `None` when either is no marker.
pub(super) fn marker_range(start: &Owned, end: &Owned) -> Option<Owned> {
    // SAFETY: reads a constant.
    let marker = unsafe { AXTextMarkerGetTypeID() };
    if start.type_id() != marker || end.type_id() != marker {
        return None;
    }
    // SAFETY: both are live text markers (checked above) the call only reads; it returns a new
    // reference we own.
    Owned::new(unsafe { AXTextMarkerRangeCreate(ptr::null(), start.0, end.0) })
}

/// Markers `a` and `b` in text order, as `element`'s app orders them; `None` when either is no
/// marker or the app cannot tell.
pub(super) fn in_order(element: &Owned, a: &Owned, b: &Owned) -> Option<(Owned, Owned)> {
    // SAFETY: reads a constant.
    let marker = unsafe { AXTextMarkerGetTypeID() };
    if a.type_id() != marker || b.type_id() != marker {
        return None;
    }
    let values = [a.0, b.0];
    // SAFETY: two live markers, retained by the new array we own; the callbacks are a constant.
    let pair = Owned::new(unsafe {
        CFArrayCreate(
            ptr::null(),
            values.as_ptr(),
            2,
            (&raw const kCFTypeArrayCallBacks).cast(),
        )
    })?;
    let range = parameterized(
        element,
        ns_string!("AXTextMarkerRangeForUnorderedTextMarkers"),
        &pair,
    )?;
    marker_ends(&range)
}

/// The integer `value` holds when it is a CFNumber.
pub(super) fn number(value: &Owned) -> Option<i64> {
    // SAFETY: reads a constant.
    if value.type_id() != unsafe { CFNumberGetTypeID() } {
        return None;
    }
    let mut out = 0i64;
    // SAFETY: `value` is a live CFNumber and `out` a live 64-bit slot.
    let exact = unsafe { CFNumberGetValue(value.0, SINT64_TYPE, (&raw mut out).cast()) != 0 };
    exact.then_some(out)
}

/// `element`'s children that are elements.
pub(super) fn children(element: &Owned) -> Vec<Owned> {
    let Some(array) = attribute(element, ns_string!("AXChildren")) else {
        return Vec::new();
    };
    // SAFETY: reads a constant.
    if array.type_id() != unsafe { CFArrayGetTypeID() } {
        return Vec::new();
    }
    // SAFETY: `array` is a live CFArray.
    let count = unsafe { CFArrayGetCount(array.0) };
    (0..count)
        // SAFETY: the index is in bounds; the array keeps its value alive, which we retain.
        .filter_map(|index| Owned::new(unsafe { CFRetain(CFArrayGetValueAtIndex(array.0, index)) }))
        .filter_map(Owned::element)
        .collect()
}

pub(super) fn pid(element: &Owned) -> Option<i32> {
    let mut pid = 0;
    // SAFETY: `element` is a live AXUIElement and `pid` a live slot.
    let error = unsafe { AXUIElementGetPid(element.0, &raw mut pid) };
    (error == AX_SUCCESS && pid > 0).then_some(pid)
}

/// Whether `a` and `b` hold equal values, such as the same text marker.
pub(super) fn same(a: &Owned, b: &Owned) -> bool {
    // SAFETY: both are live CF objects the call only reads.
    unsafe { CFEqual(a.0, b.0) != 0 }
}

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
        assert!(same(&owned, &owned.clone()));
        assert!(owned.element().is_none());
    }

    #[test]
    fn half_a_surrogate_pair_reads_as_a_replacement_character() {
        unsafe extern "C" {
            fn CFStringCreateWithCharacters(
                allocator: CFTypeRef,
                chars: *const u16,
                count: isize,
            ) -> CFTypeRef;
        }
        let units: Vec<u16> = "ab👍".encode_utf16().collect();
        for (count, read) in [(3, "ab\u{FFFD}"), (4, "ab👍"), (0, "")] {
            // SAFETY: reads `count` live units and returns a new string we own.
            let made = unsafe { CFStringCreateWithCharacters(ptr::null(), units.as_ptr(), count) };
            let text = Owned::new(made).unwrap();
            assert_eq!(text.string().as_deref(), Some(read), "{count} units");
        }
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

    #[test]
    fn a_range_value_reads_back_and_nothing_else_is_a_range() {
        let value = range_value(3, 7).expect("a range value");
        assert_eq!(range(&value), Some((3, 7)));
        assert!(number(&value).is_none());
        // SAFETY: retains a live, toll-free bridged string we then own a reference to.
        let text = Owned::new(unsafe { CFRetain(key(ns_string!("12"))) }).unwrap();
        assert_eq!(range(&text), None);
        assert_eq!(number(&text), None);
        assert!(!same(&text, &value));
        let copy = value.clone();
        assert_eq!(range(&copy), Some((3, 7)), "a clone holds the same object");
    }

    #[test]
    fn the_system_wide_element_has_no_children_nor_a_menu_item_to_press() {
        let system = system_wide().expect("the system-wide element");
        assert!(children(&system).is_empty());
        assert!(!perform(&system, ns_string!("AXPress")));
    }

    #[test]
    fn only_two_text_markers_are_put_in_order() {
        let system = system_wide().expect("the system-wide element");
        // SAFETY: retains a live, toll-free bridged string we then own a reference to.
        let text = Owned::new(unsafe { CFRetain(key(ns_string!("marker"))) }).unwrap();
        let value = range_value(0, 1).expect("a range value");
        assert!(in_order(&system, &text, &text).is_none());
        assert!(in_order(&system, &text, &value).is_none());
        assert!(in_order(&system, &value, &value).is_none());
    }
}
