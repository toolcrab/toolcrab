//! What an overlay window at the top of the screen (the island) needs beyond GPUI: the notch
//! geometry, Reduce Motion and the other display settings, screen-change, app-activation and pointer notifications, held
//! modifier keys, and window settings (level, Spaces, shadow, click-through, key status without
//! activating the app).

use std::ptr::NonNull;

use anyhow::{Context, Result, bail};
use block2::RcBlock;
use objc2::rc::Retained;
use objc2::{MainThreadMarker, Message};
use std::ffi::CString;

use objc2::runtime::{AnyClass, AnyObject, Imp, Sel};
use objc2::{Encode, msg_send, sel};
use objc2_app_kit::{
    NSApplicationDidChangeScreenParametersNotification, NSEvent, NSEventMask, NSEventModifierFlags,
    NSEventType, NSRunningApplication, NSScreen, NSStatusWindowLevel, NSView,
    NSViewLayerContentsPlacement, NSWindow, NSWindowCollectionBehavior, NSWindowSharingType,
    NSWorkspace, NSWorkspaceAccessibilityDisplayOptionsDidChangeNotification,
    NSWorkspaceApplicationKey, NSWorkspaceDidActivateApplicationNotification,
};
use objc2_foundation::{
    NSNotification, NSNotificationCenter, NSObjectProtocol, NSPoint, NSRect, NSSize,
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

use super::{Observer, main_queue, primary_height, to_top_left};
use crate::{
    ActivationWatch, Display, DisplayNeeds, DisplayNeedsWatch, Held, ModifierKey, NotchSize,
    PointerEvent, PointerWatch, ScreenRect, ScreenWatch, TopOfScreen,
};

/// The primary screen (the one with the menu bar): its frame, menu bar height and notch.
pub(crate) fn top_of_screen() -> Option<TopOfScreen> {
    let mtm = MainThreadMarker::new()?;
    let screen = NSScreen::screens(mtm).firstObject()?;
    let frame = screen.frame();
    let visible = screen.visibleFrame();
    let menu_bar_height =
        (frame.origin.y + frame.size.height) - (visible.origin.y + visible.size.height);
    let notch_height = screen.safeAreaInsets().top;
    let notch = (notch_height > 0.0).then(|| {
        let left = screen.auxiliaryTopLeftArea();
        let right = screen.auxiliaryTopRightArea();
        NotchSize {
            width: right.origin.x - (left.origin.x + left.size.width),
            height: notch_height,
        }
    });
    let notch = notch.filter(|notch| notch.width > 0.0);
    Some(TopOfScreen {
        screen: to_top_left(frame, primary_height(mtm)),
        menu_bar_height: menu_bar_height.max(0.0),
        notch,
        centre_x: None,
        over_foreign_content: notch.is_none(),
    })
}

pub(crate) fn displays() -> Vec<Display> {
    let Some(mtm) = MainThreadMarker::new() else {
        return Vec::new();
    };
    let primary = primary_height(mtm);
    NSScreen::screens(mtm)
        .iter()
        .enumerate()
        .map(|(index, screen)| Display {
            id: crate::DisplayId(index as u64),
            frame: to_top_left(screen.frame(), primary),
            visible: to_top_left(screen.visibleFrame(), primary),
            scale: screen.backingScaleFactor(),
        })
        .collect()
}

pub(crate) fn reduce_motion() -> bool {
    NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion()
}

/// The class-level flags reflect the hardware state, so this works while the app is inactive.
pub(crate) fn modifier_held(key: ModifierKey) -> bool {
    key_held(key, NSEvent::modifierFlags_class())
}

/// Whether `key` is down in `flags`; other keys held too do not matter.
pub(super) fn key_held(key: ModifierKey, flags: NSEventModifierFlags) -> bool {
    let bit = match key {
        ModifierKey::Option => NSEventModifierFlags::Option,
        ModifierKey::Control => NSEventModifierFlags::Control,
        ModifierKey::Command => NSEventModifierFlags::Command,
        ModifierKey::Shift => NSEventModifierFlags::Shift,
        ModifierKey::Fn => NSEventModifierFlags::Function,
    };
    flags.contains(bit)
}

/// The `NSWindow` behind a GPUI window. Main thread only.
pub(crate) fn overlay_window(window: &dyn HasWindowHandle) -> Result<Retained<NSWindow>> {
    gpui_view(window)?
        .window()
        .context("the view is not in a window")
}

/// The `NSView` GPUI draws a window into (its layer is GPUI's Metal layer). Main thread only.
pub(super) fn gpui_view(window: &dyn HasWindowHandle) -> Result<Retained<NSView>> {
    MainThreadMarker::new().context("windows are changed on the main thread")?;
    let handle = window
        .window_handle()
        .map_err(|error| anyhow::anyhow!("the window has no handle: {error}"))?;
    let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
        bail!("not an AppKit window");
    };
    // SAFETY: an AppKit window handle points to the window's live `NSView`, and we are on the
    // main thread, where AppKit objects may be used.
    let view: &NSView = unsafe { handle.ns_view.cast().as_ref() };
    Ok(view.retain())
}

/// Level just above the status bar (one more when `raised`, in front of the other overlay
/// windows), on every Space (also over full-screen apps), not moved by Mission Control, not in
/// the window cycle, without a shadow, and kept on screen when the app is hidden (⌘H).
pub(crate) fn configure_overlay(window: &NSWindow, raised: bool) {
    window.setCanHide(false);
    window.setLevel(NSStatusWindowLevel + 1 + isize::from(raised));
    window.setCollectionBehavior(
        NSWindowCollectionBehavior::CanJoinAllSpaces
            | NSWindowCollectionBehavior::Stationary
            | NSWindowCollectionBehavior::FullScreenAuxiliary
            | NSWindowCollectionBehavior::IgnoresCycle,
    );
    window.setHasShadow(false);
}

/// Lets windows of this window's class sit over the menu bar. AppKit moves a window below the
/// menu bar through `constrainFrameRect:toScreen:` unless its class overrides that, and GPUI's
/// panel class does not; this adds an override that keeps the frame as given. It applies to
/// every GPUI panel in this process (the tray popover too, whose frames stay on screen anyway).
fn allow_top_edge(window: &NSWindow) {
    extern "C-unwind" fn keep_frame(
        _: &AnyObject,
        _: Sel,
        frame: NSRect,
        _: *mut AnyObject,
    ) -> NSRect {
        frame
    }
    let Ok(types) = CString::new(format!("{}@:{}@", NSRect::ENCODING, NSRect::ENCODING)) else {
        return;
    };
    let function: extern "C-unwind" fn(&AnyObject, Sel, NSRect, *mut AnyObject) -> NSRect =
        keep_frame;
    // SAFETY: `keep_frame` has exactly the signature the type string and the selector describe
    // (an `NSRect` result; receiver, selector, `NSRect`, object pointer), so calling it through
    // the generic `Imp` type is sound. `class_addMethod` only adds the method when the class
    // does not define it itself, so a second call changes nothing.
    unsafe {
        let class =
            objc2::ffi::object_getClass((window as *const NSWindow).cast()) as *mut AnyClass;
        let imp: Imp = std::mem::transmute::<
            extern "C-unwind" fn(&AnyObject, Sel, NSRect, *mut AnyObject) -> NSRect,
            Imp,
        >(function);
        objc2::ffi::class_addMethod(
            class,
            sel!(constrainFrameRect:toScreen:),
            imp,
            types.as_ptr(),
        );
    }
}

/// Places the window at `frame` (top-left screen coordinates). Also applies the overlay
/// settings, since GPUI sets its own level and Spaces behaviour when it opens a window.
pub(crate) fn set_window_frame(window: &dyn HasWindowHandle, frame: ScreenRect) -> Result<()> {
    place_overlay(
        &*gpui_view(window)?,
        frame,
        NSViewLayerContentsPlacement::Top,
        false,
    )
    .map(|_| ())
}

/// The move, resize and redraw happen on the next run-loop turn: AppKit reports them to GPUI
/// synchronously, and GPUI drops them while the caller holds the `App`. A window GPUI has
/// closed in between (no delegate any more) is left alone. A window opened hidden
/// (`show: false`) appears once it is placed. Until GPUI draws the new size, the layer shows its
/// last frame unscaled, held to `held_to` (AppKit's `Bottom` is the bottom edge's middle).
/// `raised` as `configure_overlay`.
fn place_overlay(
    view: &NSView,
    frame: ScreenRect,
    held_to: NSViewLayerContentsPlacement,
    raised: bool,
) -> Result<Retained<NSWindow>> {
    let mtm = MainThreadMarker::new().context("main thread")?;
    let ns_window = view.window().context("the view is not in a window")?;
    configure_overlay(&ns_window, raised);
    allow_top_edge(&ns_window);
    // GPUI paces an inactive window (~30 fps) and so may skip the draw AppKit asks for in
    // `setFrame:display:`; the old frame would then be scaled into the new bounds.
    view.setLayerContentsPlacement(held_to);
    let window = ns_window.clone();
    main_queue::defer(mtm, move || {
        if window.delegate().is_none() {
            return;
        }
        let bottom = primary_height(mtm) - (frame.y + frame.height);
        let rect = NSRect::new(
            NSPoint::new(frame.x, bottom),
            NSSize::new(frame.width, frame.height),
        );
        window.setFrame_display(rect, true);
        if !window.isVisible() {
            window.orderFrontRegardless();
        }
    });
    Ok(ns_window)
}

/// Places the window like the overlay and, when it is a panel, keeps a click on it from making
/// it the key window (a view that needs the keyboard, such as a text field, still does).
/// `raised` as `configure_overlay`.
pub(crate) fn set_panel_frame(
    window: &dyn HasWindowHandle,
    frame: ScreenRect,
    held: Held,
    raised: bool,
) -> Result<()> {
    let held_to = match held {
        Held::BottomCentre => NSViewLayerContentsPlacement::Bottom,
        Held::BottomLeft => NSViewLayerContentsPlacement::BottomLeft,
        Held::TopLeft => NSViewLayerContentsPlacement::TopLeft,
    };
    let ns_window = place_overlay(&*gpui_view(window)?, frame, held_to, raised)?;
    let set_only_if_needed = sel!(setBecomesKeyOnlyIfNeeded:);
    if ns_window.respondsToSelector(set_only_if_needed) {
        // SAFETY: the window answers `setBecomesKeyOnlyIfNeeded:`, `NSPanel`'s setter that takes
        // one `BOOL` and returns nothing; we are on the main thread.
        let _: () = unsafe { msg_send![&*ns_window, setBecomesKeyOnlyIfNeeded: true] };
    }
    Ok(())
}

/// The window's drawing flags and frame, for the island's debug dump. A frame requested in
/// the same run-loop turn is not applied yet.
pub(crate) fn overlay_debug(window: &dyn HasWindowHandle) -> Result<String> {
    let ns_window = overlay_window(window)?;
    let background = ns_window.backgroundColor().alphaComponent();
    let frame = ns_window.frame();
    Ok(format!(
        "NSWindow isOpaque {}, backgroundColor alpha {background}, hasShadow {}, ignoresMouseEvents {}, level {}, frame {}×{} at ({}, {})",
        ns_window.isOpaque(),
        ns_window.hasShadow(),
        ns_window.ignoresMouseEvents(),
        ns_window.level(),
        frame.size.width,
        frame.size.height,
        frame.origin.x,
        frame.origin.y,
    ))
}

pub(crate) fn set_ignores_mouse(window: &dyn HasWindowHandle, ignores: bool) -> Result<()> {
    overlay_window(window)?.setIgnoresMouseEvents(ignores);
    Ok(())
}

/// `NSWindowSharingNone` keeps the window out of screenshots, recordings and screen sharing;
/// `ReadOnly` is AppKit's default.
pub(crate) fn set_capture_hidden(window: &dyn HasWindowHandle, hidden: bool) -> Result<()> {
    let sharing = if hidden {
        NSWindowSharingType::None
    } else {
        NSWindowSharingType::ReadOnly
    };
    overlay_window(window)?.setSharingType(sharing);
    Ok(())
}

/// Gives the window keyboard focus without activating the app (it is a non-activating panel).
pub(crate) fn focus_overlay(window: &dyn HasWindowHandle) -> Result<()> {
    overlay_window(window)?.makeKeyWindow();
    Ok(())
}

/// Gives keyboard focus back to the app the user works in: hiding and showing the panel again
/// drops its key status, and a non-activating panel never took the app's place.
pub(crate) fn unfocus_overlay(window: &dyn HasWindowHandle) -> Result<()> {
    let ns_window = overlay_window(window)?;
    if ns_window.isKeyWindow() {
        ns_window.orderOut(None);
        ns_window.orderFrontRegardless();
    }
    Ok(())
}

struct MacPointerWatch {
    global: Option<Retained<AnyObject>>,
    local: Option<Retained<AnyObject>>,
}

impl PointerWatch for MacPointerWatch {}

impl Drop for MacPointerWatch {
    fn drop(&mut self) {
        for monitor in [self.global.take(), self.local.take()]
            .into_iter()
            .flatten()
        {
            // SAFETY: the object was returned by an `add…Monitor` call and is removed once.
            unsafe { NSEvent::removeMonitor(&monitor) };
        }
    }
}

const LEFT_BUTTON: usize = 1;
const RIGHT_BUTTON: usize = 2;

/// A mouse event as the pointer watch sorts it; a button is its bit in `pressedMouseButtons`.
#[derive(Debug, Clone, Copy, PartialEq)]
enum MouseKind {
    Down(usize),
    Up(usize),
    /// A move with the button held: proof it is down, whatever `pressedMouseButtons` reads.
    Dragged(usize),
    Moved,
}

/// The events to report for a `kind` event at `(x, y)`, with the buttons the watch saw go down
/// and not up (`held`) and the buttons down now (`pressed`, `pressedMouseButtons`' mask), and the
/// buttons held after. One `Down` starts the hold and one `Up` ends it: a second button neither
/// starts nor ends it. `pressed` only tells whether another held button is still down, since it
/// can lag the events (a quick click, a trackpad drag, injected events). A release a nested
/// tracking loop kept from the monitors (the tray icon, a menu, a window dragged by its title
/// bar) comes with the next plain move, or press begun, with no other button down.
fn mouse_reports(
    kind: MouseKind,
    held: usize,
    pressed: usize,
    (x, y): (f64, f64),
) -> (Vec<PointerEvent>, usize) {
    let (up, down, moved) = (
        PointerEvent::Up(x, y),
        PointerEvent::down(x, y),
        PointerEvent::Moved(x, y),
    );
    match kind {
        MouseKind::Down(button) if held & !button & pressed != 0 => (vec![moved], held | button),
        MouseKind::Down(button) if held != 0 => (vec![up, down], button),
        MouseKind::Down(button) => (vec![down], button),
        MouseKind::Up(button) if held & !button & pressed != 0 => (vec![moved], held & !button),
        MouseKind::Up(_) => (vec![up], 0),
        MouseKind::Dragged(_) if held != 0 => (vec![moved], held),
        // The press went unseen (the watch began mid-drag); the drag is a hold all the same.
        MouseKind::Dragged(button) => (vec![down], button),
        MouseKind::Moved if held != 0 && pressed == 0 => (vec![up, moved], 0),
        MouseKind::Moved => (vec![moved], held),
    }
}

pub(crate) fn pointer_position() -> Option<(f64, f64)> {
    Some(pointer_at(MainThreadMarker::new()?))
}

/// The pointer in top-left screen points.
fn pointer_at(mtm: MainThreadMarker) -> (f64, f64) {
    let location = NSEvent::mouseLocation();
    (location.x, primary_height(mtm) - location.y)
}

/// Reports pointer moves and button presses anywhere on screen (other apps' windows through a
/// global monitor, ours through a local one), on the main thread. Mouse monitors need no
/// permission. Dropping the result stops them.
pub(crate) fn watch_pointer(on_event: Box<dyn Fn(PointerEvent)>) -> Result<Box<dyn PointerWatch>> {
    let mtm = MainThreadMarker::new().context("the pointer is watched from the main thread")?;
    let mask = NSEventMask::MouseMoved
        | NSEventMask::LeftMouseDragged
        | NSEventMask::LeftMouseDown
        | NSEventMask::LeftMouseUp
        | NSEventMask::RightMouseDown
        | NSEventMask::RightMouseUp
        | NSEventMask::RightMouseDragged;
    let on_event = std::rc::Rc::new(on_event);
    let held = std::rc::Rc::new(std::cell::Cell::new(0));
    let report = move |event: NonNull<NSEvent>| {
        // SAFETY: AppKit passes a valid event for the duration of the handler.
        let kind = match unsafe { event.as_ref() }.r#type() {
            NSEventType::LeftMouseDown => MouseKind::Down(LEFT_BUTTON),
            NSEventType::RightMouseDown => MouseKind::Down(RIGHT_BUTTON),
            NSEventType::LeftMouseUp => MouseKind::Up(LEFT_BUTTON),
            NSEventType::RightMouseUp => MouseKind::Up(RIGHT_BUTTON),
            NSEventType::LeftMouseDragged => MouseKind::Dragged(LEFT_BUTTON),
            NSEventType::RightMouseDragged => MouseKind::Dragged(RIGHT_BUTTON),
            _ => MouseKind::Moved,
        };
        let pressed = NSEvent::pressedMouseButtons();
        let (events, still_held) = mouse_reports(kind, held.get(), pressed, pointer_at(mtm));
        held.set(still_held);
        for event in events {
            on_event(event);
        }
    };
    let global_report = report.clone();
    let global = RcBlock::new(move |event: NonNull<NSEvent>| global_report(event));
    let local = RcBlock::new(move |event: NonNull<NSEvent>| -> *mut NSEvent {
        report(event);
        event.as_ptr()
    });
    let global = NSEvent::addGlobalMonitorForEventsMatchingMask_handler(mask, &global);
    // SAFETY: the block returns the event it was given, a valid pointer, so it is passed on.
    let local = unsafe { NSEvent::addLocalMonitorForEventsMatchingMask_handler(mask, &local) };
    Ok(Box::new(MacPointerWatch { global, local }))
}

struct MacScreenWatch {
    _observer: Observer,
}

impl ScreenWatch for MacScreenWatch {}

/// Calls `on_change` (on the main thread) when screens are added, removed or change
/// resolution, which also moves or removes the notch. Dropping the result stops it.
pub(crate) fn watch_screens(on_change: Box<dyn Fn()>) -> Result<Box<dyn ScreenWatch>> {
    MainThreadMarker::new().context("screens are watched from the main thread")?;
    let block = RcBlock::new(move |_: NonNull<NSNotification>| on_change());
    // SAFETY: an AppKit constant, posted on the main thread, where the block may run.
    let observer = unsafe {
        Observer::new(
            NSNotificationCenter::defaultCenter(),
            NSApplicationDidChangeScreenParametersNotification,
            &block,
        )
    };
    Ok(Box::new(MacScreenWatch {
        _observer: observer,
    }))
}

pub(crate) fn display_needs() -> DisplayNeeds {
    let workspace = NSWorkspace::sharedWorkspace();
    DisplayNeeds {
        reduce_transparency: workspace.accessibilityDisplayShouldReduceTransparency(),
        increase_contrast: workspace.accessibilityDisplayShouldIncreaseContrast(),
    }
}

struct MacDisplayNeedsWatch {
    _observer: Observer,
}

impl DisplayNeedsWatch for MacDisplayNeedsWatch {}

pub(crate) fn watch_display_needs(on_change: Box<dyn Fn()>) -> Result<Box<dyn DisplayNeedsWatch>> {
    MainThreadMarker::new().context("the display settings are watched from the main thread")?;
    let block = RcBlock::new(move |_: NonNull<NSNotification>| on_change());
    // SAFETY: an AppKit constant, posted on the main thread, where the block may run; only the
    // workspace's own centre posts it.
    let observer = unsafe {
        Observer::new(
            NSWorkspace::sharedWorkspace().notificationCenter(),
            NSWorkspaceAccessibilityDisplayOptionsDidChangeNotification,
            &block,
        )
    };
    Ok(Box::new(MacDisplayNeedsWatch {
        _observer: observer,
    }))
}

struct MacActivationWatch {
    _observer: Observer,
}

impl ActivationWatch for MacActivationWatch {}

/// Calls `on_activate` (on the main thread) when an app other than Toolcrab becomes the active
/// app, from the workspace's notification. Dropping the result stops it.
pub(crate) fn watch_activations(on_activate: Box<dyn Fn()>) -> Box<dyn ActivationWatch> {
    let own = std::process::id() as i32;
    let block = RcBlock::new(move |notification: NonNull<NSNotification>| {
        // SAFETY: AppKit passes a valid notification for the duration of the block.
        if activated_pid(unsafe { notification.as_ref() }) != Some(own) {
            on_activate();
        }
    });
    // SAFETY: an AppKit constant; the workspace posts its notifications on the main thread,
    // where the block may run.
    let observer = unsafe {
        Observer::new(
            NSWorkspace::sharedWorkspace().notificationCenter(),
            NSWorkspaceDidActivateApplicationNotification,
            &block,
        )
    };
    Box::new(MacActivationWatch {
        _observer: observer,
    })
}

/// The process of the app an activation notification names.
fn activated_pid(notification: &NSNotification) -> Option<i32> {
    // SAFETY: the key is an AppKit constant.
    let key: &AnyObject = unsafe { NSWorkspaceApplicationKey }.as_ref();
    let app = notification.userInfo()?.objectForKey(key)?;
    Some(
        app.downcast::<NSRunningApplication>()
            .ok()?
            .processIdentifier(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEYS: [(ModifierKey, NSEventModifierFlags); 5] = [
        (ModifierKey::Option, NSEventModifierFlags::Option),
        (ModifierKey::Control, NSEventModifierFlags::Control),
        (ModifierKey::Command, NSEventModifierFlags::Command),
        (ModifierKey::Shift, NSEventModifierFlags::Shift),
        (ModifierKey::Fn, NSEventModifierFlags::Function),
    ];

    #[test]
    fn each_key_is_held_only_with_its_own_flag() {
        for (key, flag) in KEYS {
            assert!(key_held(key, flag), "{key:?} alone");
            assert!(
                !key_held(key, NSEventModifierFlags::empty()),
                "{key:?}: nothing held"
            );
            for (other, other_flag) in KEYS {
                if other != key {
                    assert!(!key_held(key, other_flag), "{key:?} with only {other:?}");
                }
            }
        }
    }

    use super::{LEFT_BUTTON as LEFT, RIGHT_BUTTON as RIGHT};
    const AT: (f64, f64) = (3.0, 4.0);

    /// Feeds `events` (kind, buttons down when the handler runs) from no press held; returns
    /// every reported event and the buttons held at the end.
    fn reports(events: &[(MouseKind, usize)]) -> (Vec<PointerEvent>, usize) {
        events
            .iter()
            .fold((Vec::new(), 0), |(mut all, held), &(kind, pressed)| {
                let (more, held) = mouse_reports(kind, held, pressed, AT);
                all.extend(more);
                (all, held)
            })
    }

    /// How many presses and releases `events` hold.
    fn presses_and_releases(events: &[PointerEvent]) -> (usize, usize) {
        let count = |wanted: fn(&PointerEvent) -> bool| events.iter().filter(|e| wanted(e)).count();
        (
            count(|e| matches!(e, PointerEvent::Down { .. })),
            count(|e| matches!(e, U(..))),
        )
    }

    use MouseKind::{Down, Dragged, Moved, Up};
    use PointerEvent::{Moved as M, Up as U};

    const DOWN: PointerEvent = PointerEvent::Down { at: AT, from: AT };

    #[test]
    fn a_click_and_a_drag_report_one_press_and_one_release() {
        assert_eq!(
            reports(&[
                (Moved, 0),
                (Down(LEFT), LEFT),
                (Dragged(LEFT), LEFT),
                (Up(LEFT), 0),
                (Moved, 0)
            ]),
            (
                vec![M(3.0, 4.0), DOWN, M(3.0, 4.0), U(3.0, 4.0), M(3.0, 4.0)],
                0
            )
        );
        // A quick click: the buttons are read after the release already happened.
        assert_eq!(
            reports(&[(Down(LEFT), 0), (Up(LEFT), 0)]),
            (vec![DOWN, U(3.0, 4.0)], 0)
        );
    }

    #[test]
    fn a_drag_holds_even_when_the_buttons_read_none() {
        // A trackpad drag, tap-and-drag or injected events: `pressedMouseButtons` reads 0.
        let (events, held) = reports(&[
            (Down(LEFT), 0),
            (Dragged(LEFT), 0),
            (Dragged(LEFT), 0),
            (Up(LEFT), 0),
        ]);
        assert_eq!(events, vec![DOWN, M(3.0, 4.0), M(3.0, 4.0), U(3.0, 4.0)]);
        assert_eq!(held, 0);
        assert_eq!(
            mouse_reports(Dragged(LEFT), LEFT, 0, AT),
            (vec![M(3.0, 4.0)], LEFT),
            "no release in the middle of the drag"
        );
        assert_eq!(
            mouse_reports(Dragged(RIGHT), RIGHT, 0, AT),
            (vec![M(3.0, 4.0)], RIGHT)
        );
    }

    #[test]
    fn a_drag_whose_press_went_unseen_starts_the_hold() {
        assert_eq!(
            reports(&[(Dragged(LEFT), LEFT), (Dragged(LEFT), LEFT)]),
            (vec![DOWN, M(3.0, 4.0)], LEFT)
        );
        assert_eq!(
            reports(&[(Dragged(LEFT), 0), (Dragged(LEFT), 0), (Up(LEFT), 0)]),
            (vec![DOWN, M(3.0, 4.0), U(3.0, 4.0)], 0)
        );
    }

    #[test]
    fn a_release_kept_from_the_watch_comes_with_the_next_move_without_a_button() {
        // The tray icon's tracking loop read the release: no `Up` event ever arrives.
        let (events, held) = reports(&[(Down(LEFT), LEFT)]);
        assert_eq!((events, held), (vec![DOWN], LEFT));
        assert_eq!(
            mouse_reports(Moved, LEFT, 0, AT),
            (vec![U(3.0, 4.0), M(3.0, 4.0)], 0)
        );
        assert_eq!(
            mouse_reports(Moved, LEFT, LEFT, AT),
            (vec![M(3.0, 4.0)], LEFT),
            "a plain move while the buttons still read down makes nothing up"
        );
        assert_eq!(mouse_reports(Moved, 0, 0, AT), (vec![M(3.0, 4.0)], 0));
        // The next press with no move between: the lost release first, then the press.
        assert_eq!(
            mouse_reports(Down(LEFT), LEFT, LEFT, AT),
            (vec![U(3.0, 4.0), DOWN], LEFT)
        );
        assert_eq!(
            mouse_reports(Down(LEFT), LEFT, 0, AT),
            (vec![U(3.0, 4.0), DOWN], LEFT),
            "a quick click read after its release"
        );
        assert_eq!(
            mouse_reports(Down(RIGHT), LEFT, RIGHT, AT),
            (vec![U(3.0, 4.0), DOWN], RIGHT),
            "the left button is no longer down"
        );
    }

    #[test]
    fn a_second_button_neither_starts_nor_ends_the_hold() {
        assert_eq!(
            reports(&[
                (Down(LEFT), LEFT),
                (Down(RIGHT), LEFT | RIGHT),
                (Up(LEFT), RIGHT),
                (Dragged(RIGHT), RIGHT),
                (Up(RIGHT), 0),
            ]),
            (
                vec![DOWN, M(3.0, 4.0), M(3.0, 4.0), M(3.0, 4.0), U(3.0, 4.0)],
                0
            )
        );
        // The right one released first: the hold ends with the left one.
        let (events, held) = reports(&[
            (Down(LEFT), LEFT),
            (Down(RIGHT), LEFT | RIGHT),
            (Up(RIGHT), LEFT),
        ]);
        assert_eq!(events.last(), Some(&M(3.0, 4.0)));
        assert_eq!(held, LEFT);
        assert_eq!(mouse_reports(Up(LEFT), held, 0, AT), (vec![U(3.0, 4.0)], 0));
    }

    #[test]
    fn a_mask_that_lags_the_events_still_gives_one_press_and_one_release() {
        for (down_reads, up_reads) in [(0, 0), (0, LEFT), (LEFT, LEFT), (LEFT, RIGHT), (0, RIGHT)] {
            let (events, held) = reports(&[
                (Down(LEFT), down_reads),
                (Dragged(LEFT), 0),
                (Up(LEFT), up_reads),
            ]);
            assert_eq!(
                (presses_and_releases(&events), held),
                ((1, 1), 0),
                "down reads {down_reads}, up reads {up_reads}: {events:?}"
            );
            assert_eq!(events.last(), Some(&U(3.0, 4.0)));
        }
    }

    #[test]
    fn a_release_without_a_reported_press_is_still_a_release() {
        assert_eq!(reports(&[(Up(LEFT), 0)]), (vec![U(3.0, 4.0)], 0));
        assert_eq!(reports(&[(Up(LEFT), RIGHT)]), (vec![U(3.0, 4.0)], 0));
        assert_eq!(reports(&[(Moved, 0)]), (vec![M(3.0, 4.0)], 0));
    }

    #[test]
    fn other_keys_and_caps_lock_held_too_do_not_matter() {
        let all = KEYS
            .iter()
            .fold(NSEventModifierFlags::CapsLock, |flags, (_, flag)| {
                flags | *flag
            });
        for (key, flag) in KEYS {
            assert!(key_held(key, all), "{key:?} with everything");
            assert!(!key_held(key, all - flag), "{key:?} missing, the rest held");
        }
        assert!(!key_held(
            ModifierKey::Shift,
            NSEventModifierFlags::CapsLock
        ));
    }

    #[test]
    fn an_activation_names_its_app_by_process_and_a_bare_one_names_none() {
        use objc2_foundation::{NSDictionary, NSString};
        let me = NSRunningApplication::currentApplication();
        // SAFETY: AppKit constants.
        let (name, key) = unsafe {
            (
                NSWorkspaceDidActivateApplicationNotification,
                NSWorkspaceApplicationKey,
            )
        };
        let info = NSDictionary::<NSString, AnyObject>::from_slices(&[key], &[me.as_ref()]);
        // SAFETY: a dictionary of strings to objects is one of objects to objects.
        let info: Retained<NSDictionary> = unsafe { Retained::cast_unchecked(info) };
        // SAFETY: no object; the user info holds what the workspace puts there.
        let told = unsafe {
            NSNotification::notificationWithName_object_userInfo(name, None, Some(&info))
        };
        // In a test binary the app's own record reads pid -1.
        assert_eq!(activated_pid(&told), Some(me.processIdentifier()));
        // SAFETY: no object.
        let bare = unsafe { NSNotification::notificationWithName_object(name, None) };
        assert_eq!(activated_pid(&bare), None);
    }
}
