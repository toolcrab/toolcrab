//! macOS backend: the tray icon is an `NSStatusItem` whose button reports clicks to a small
//! Objective-C target object; a right click shows the tray menu.

use std::path::Path;

use anyhow::{Context, Result, bail};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSApplication, NSEventMask, NSEventType, NSImage, NSMenu, NSMenuItem, NSScreen, NSStatusBar,
    NSStatusBarButton, NSStatusItem, NSVariableStatusItemLength, NSView,
};
use objc2_foundation::{NSRect, NSString, ns_string};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

use crate::{
    RevealTarget, ScreenRect, Tray, TrayButton, TrayClick, TrayEvent, TrayMark, TrayMenuItem,
    menu_choice,
};

mod about;
pub(crate) mod app_bundle;
mod audio;
mod awake;
mod backup;
mod balance;
mod caret;
mod color;
mod devices;
mod hotkey;
mod icon;
mod keyboard_layout;
mod level;
pub(crate) mod login_item;
mod main_queue;
mod media;
mod modifier_taps;
mod monitor;
mod mute;
mod overlay;
mod owner;
mod paste;
mod pasteboard;
mod processes;
mod sound;
mod tap;
mod thumbnail;
mod volume;

pub(crate) use about::{machine_facts, user_full_name, user_name};
pub(crate) use audio::MacAudioSource;
pub(crate) use awake::keep_awake;
pub(crate) use backup::exclude_from_backup;
pub(crate) use caret::caret;
pub(crate) use color::pick_color;
pub(crate) use hotkey::register_hotkey;
pub(crate) use icon::{
    app_icon_png, frontmost_app, installed_app, open_file, open_url, reveal_files, running_apps,
};
pub(crate) use level::{microphone, request_microphone};
pub(crate) use media::send_media_key;
pub(crate) use monitor::system_sample;
pub(crate) use mute::{Side as MuteSide, current_mute};
pub(crate) use overlay::{
    displays, focus_overlay, modifier_held, overlay_debug, reduce_motion, set_capture_hidden,
    set_ignores_mouse, set_panel_frame, set_window_frame, top_of_screen, unfocus_overlay,
    watch_pointer, watch_screens,
};
pub(crate) use owner::owning_app;
pub(crate) use paste::{
    accessibility_granted, activate_app, paste_into_frontmost, press_enter, request_accessibility,
    this_app_is_active,
};
pub(crate) use pasteboard::MacPasteboard;
pub(crate) use processes::{listening_ports, process, process_args, user_processes, working_dir};
pub(crate) use sound::play_system_sound;
pub(crate) use thumbnail::file_thumbnail;

struct TargetIvars {
    on_event: Box<dyn Fn(TrayEvent) + Send>,
    item: Retained<NSStatusItem>,
    items: Vec<TrayMenuItem>,
    /// `None` when the tray has no menu items.
    menu: Option<Retained<NSMenu>>,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements and `ClickTarget` does not implement Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "ToolcrabTrayClickTarget"]
    #[ivars = TargetIvars]
    struct ClickTarget;

    impl ClickTarget {
        // SAFETY: the signature matches an AppKit action method: `- (void)clicked:(id)sender`.
        #[unsafe(method(clicked:))]
        fn clicked(&self, sender: &NSStatusBarButton) {
            let mtm = self.mtm();
            let button = match NSApplication::sharedApplication(mtm).currentEvent() {
                Some(event) if event.r#type() == NSEventType::RightMouseUp => TrayButton::Right,
                _ => TrayButton::Left,
            };
            let ivars = self.ivars();
            if button == TrayButton::Right
                && let Some(menu) = &ivars.menu
            {
                // A status item with a menu shows it on click; it is set only for this click so
                // a left click still reaches us.
                ivars.item.setMenu(Some(menu));
                // SAFETY: a nil sender is allowed; the click only opens the menu just set.
                unsafe { sender.performClick(None) };
                ivars.item.setMenu(None);
                return;
            }
            let Some(window) = sender.window() else {
                return;
            };
            let anchor = to_top_left(window.frame(), primary_height(mtm));
            (ivars.on_event)(TrayEvent::Click(TrayClick {
                button,
                anchor: Some(anchor),
                point: None,
            }));
        }

        // SAFETY: the signature matches an AppKit action method: `- (void)menuItemChosen:(id)sender`.
        #[unsafe(method(menuItemChosen:))]
        fn menu_item_chosen(&self, sender: &NSMenuItem) {
            let ivars = self.ivars();
            if let Some(id) = menu_choice(&ivars.items, sender.tag()) {
                (ivars.on_event)(TrayEvent::Menu(id.to_string()));
            }
        }
    }
);

impl ClickTarget {
    fn new(ivars: TargetIvars, mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(ivars);
        // SAFETY: `init` is NSObject's designated initializer and ivars are already set.
        unsafe { msg_send![super(this), init] }
    }
}

struct MacTray {
    item: Retained<NSStatusItem>,
    // The button and the menu items hold their target weakly, so the tray keeps it alive.
    _target: Retained<ClickTarget>,
}

impl Tray for MacTray {
    fn anchor(&self) -> Option<ScreenRect> {
        let mtm = MainThreadMarker::new()?;
        let window = self.item.button(mtm)?.window()?;
        let frame = window.frame();
        if frame.size.height <= 0.0 {
            return None;
        }
        Some(to_top_left(frame, primary_height(mtm)))
    }

    fn retitle(&self, menu: &[TrayMenuItem]) -> Result<()> {
        let ivars = self._target.ivars();
        if !crate::same_menu_layout(&ivars.items, menu) {
            bail!("the tray menu can only get new titles, not new items");
        }
        let Some(ns_menu) = &ivars.menu else {
            return Ok(());
        };
        for (position, item) in menu.iter().enumerate() {
            if let TrayMenuItem::Action { title, .. } = item
                && let Some(menu_item) = ns_menu.itemAtIndex(position as isize)
            {
                menu_item.setTitle(&NSString::from_str(title));
            }
        }
        Ok(())
    }

    fn set_mark(&self, mark: Option<TrayMark>) {
        if let Some(mtm) = MainThreadMarker::new()
            && let Some(button) = self.item.button(mtm)
        {
            show_icon(&button, mark);
        }
    }
}

/// The SF Symbol the status item shows for `mark`, and the title shown where it is missing.
fn tray_symbol(mark: Option<TrayMark>) -> (&'static NSString, &'static NSString) {
    match mark {
        None => (ns_string!("wrench.and.screwdriver"), ns_string!("TC")),
        Some(TrayMark::Recording) => (ns_string!("mic.fill"), ns_string!("REC")),
    }
}

fn show_icon(button: &NSStatusBarButton, mark: Option<TrayMark>) {
    let (name, fallback) = tray_symbol(mark);
    match NSImage::imageWithSystemSymbolName_accessibilityDescription(
        name,
        Some(ns_string!("Toolcrab")),
    ) {
        Some(image) => {
            image.setTemplate(true);
            button.setTitle(ns_string!(""));
            button.setImage(Some(&image));
        }
        None => {
            button.setImage(None);
            button.setTitle(fallback);
        }
    }
}

impl Drop for MacTray {
    fn drop(&mut self) {
        NSStatusBar::systemStatusBar().removeStatusItem(&self.item);
    }
}

/// An `NSMenu` for `items`; each action item's tag is its position in `items`. Items get their
/// target later, once the target object exists.
fn build_menu(items: &[TrayMenuItem], mtm: MainThreadMarker) -> Option<Retained<NSMenu>> {
    if items.is_empty() {
        return None;
    }
    let menu = NSMenu::new(mtm);
    for (position, item) in items.iter().enumerate() {
        let menu_item = match item {
            TrayMenuItem::Separator => NSMenuItem::separatorItem(mtm),
            TrayMenuItem::Action { title, .. } => {
                // SAFETY: `menuItemChosen:` is implemented by `ClickTarget`, the item's target.
                let menu_item = unsafe {
                    NSMenuItem::initWithTitle_action_keyEquivalent(
                        NSMenuItem::alloc(mtm),
                        &NSString::from_str(title),
                        Some(sel!(menuItemChosen:)),
                        ns_string!(""),
                    )
                };
                menu_item.setTag(position as isize);
                menu_item
            }
        };
        menu.addItem(&menu_item);
    }
    Some(menu)
}

/// The status item reports every click with the icon's frame.
pub(crate) fn tray_reports_clicks() -> bool {
    true
}

pub(crate) fn create_tray(
    menu_items: Vec<TrayMenuItem>,
    on_event: Box<dyn Fn(TrayEvent) + Send>,
) -> Result<Box<dyn Tray>> {
    let mtm = MainThreadMarker::new().context("the tray must be created on the main thread")?;
    let item = NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);
    let button = item.button(mtm).context("status item has no button")?;

    show_icon(&button, None);

    let menu = build_menu(&menu_items, mtm);
    let target = ClickTarget::new(
        TargetIvars {
            on_event,
            item: item.clone(),
            items: menu_items,
            menu: menu.clone(),
        },
        mtm,
    );
    let target_object: &AnyObject = &target;
    // SAFETY: `target` is kept alive by `MacTray` for as long as the button and the menu exist,
    // and it implements the `clicked:` and `menuItemChosen:` selectors used here.
    unsafe {
        button.setTarget(Some(target_object));
        button.setAction(Some(sel!(clicked:)));
        if let Some(menu) = &menu {
            for menu_item in menu.itemArray().iter() {
                menu_item.setTarget(Some(target_object));
            }
        }
    }
    button.sendActionOn(NSEventMask::LeftMouseUp | NSEventMask::RightMouseUp);

    Ok(Box::new(MacTray {
        item,
        _target: target,
    }))
}

/// `kCoreEventClass` and `kAEReopenApplication` ('aevt', 'rapp').
const CORE_EVENT_CLASS: u32 = u32::from_be_bytes(*b"aevt");
const REOPEN_APPLICATION: u32 = u32::from_be_bytes(*b"rapp");

define_class!(
    // SAFETY: NSObject has no subclassing requirements and `ReopenHandler` does not implement Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "ToolcrabReopenHandler"]
    #[ivars = Box<dyn Fn()>]
    struct ReopenHandler;

    impl ReopenHandler {
        // SAFETY: the signature matches an Apple event handler:
        // `- (void)handleReopen:(NSAppleEventDescriptor *)event withReplyEvent:(NSAppleEventDescriptor *)reply`.
        #[unsafe(method(handleReopen:withReplyEvent:))]
        fn handle_reopen(&self, _event: *mut AnyObject, _reply: *mut AnyObject) {
            (self.ivars())();
        }
    }
);

pub(crate) fn on_reopen(callback: Box<dyn Fn()>) -> Result<()> {
    let mtm = MainThreadMarker::new().context("the reopen handler is set on the main thread")?;
    let handler = ReopenHandler::alloc(mtm).set_ivars(callback);
    // SAFETY: `init` is NSObject's designated initializer and ivars are already set.
    let handler: Retained<ReopenHandler> = unsafe { msg_send![super(handler), init] };
    let handler_object: &AnyObject = &handler;
    let manager_class = objc2::class!(NSAppleEventManager);
    // SAFETY: `sharedAppleEventManager` returns the process-wide manager; the handler
    // implements the selector with the signature the manager calls it with.
    unsafe {
        let manager: *mut AnyObject = msg_send![manager_class, sharedAppleEventManager];
        let _: () = msg_send![
            manager,
            setEventHandler: handler_object,
            andSelector: sel!(handleReopen:withReplyEvent:),
            forEventClass: CORE_EVENT_CLASS,
            andEventID: REOPEN_APPLICATION,
        ];
    }
    // The manager does not retain its handlers; this one serves the whole run.
    std::mem::forget(handler);
    Ok(())
}

/// Selects `path` in a Finder window. A missing file opens its folder instead.
pub(crate) fn reveal_in_file_manager(path: &Path) -> Result<()> {
    let mut open = std::process::Command::new("/usr/bin/open");
    match crate::reveal_target(path, Path::exists)? {
        RevealTarget::Select(path) => open.arg("-R").arg(path),
        RevealTarget::OpenFolder(folder) => open.arg(folder),
    };
    let status = open.status().context("cannot run `open`")?;
    if !status.success() {
        bail!("`open` failed for {}", path.display());
    }
    Ok(())
}

/// Sets the height of the window's content area to `height` points, keeping its top edge in
/// place (AppKit's own resize keeps the bottom edge).
pub(crate) fn set_window_height_keep_top(window: &dyn HasWindowHandle, height: f64) -> Result<()> {
    let _mtm = MainThreadMarker::new().context("windows are resized on the main thread")?;
    let handle = window
        .window_handle()
        .map_err(|error| anyhow::anyhow!("the window has no handle: {error}"))?;
    let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
        bail!("not an AppKit window");
    };
    // SAFETY: an AppKit window handle points to the window's live `NSView`, and we are on the
    // main thread, where AppKit objects may be used.
    let view: &NSView = unsafe { handle.ns_view.cast().as_ref() };
    let window = view.window().context("the view is not in a window")?;
    let frame = window.frame();
    let content_height = window.contentRectForFrameRect(frame).size.height;
    let new_height = frame.size.height + (height - content_height);
    let top = frame.origin.y + frame.size.height;
    let mut new_frame = frame;
    new_frame.size.height = new_height;
    new_frame.origin.y = top - new_height;
    window.setFrame_display(new_frame, true);
    Ok(())
}

/// Height of the primary screen (the one with the menu bar) in points.
pub(crate) fn primary_height(mtm: MainThreadMarker) -> f64 {
    NSScreen::screens(mtm)
        .firstObject()
        .map_or(0.0, |screen| screen.frame().size.height)
}

/// Converts an AppKit rectangle (origin bottom-left of the primary screen, y up) to a
/// `ScreenRect` (origin top-left of the primary screen, y down). `primary_height` is the
/// primary screen's height in points.
pub(crate) fn to_top_left(rect: NSRect, primary_height: f64) -> ScreenRect {
    ScreenRect {
        x: rect.origin.x,
        y: primary_height - (rect.origin.y + rect.size.height),
        width: rect.size.width,
        height: rect.size.height,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use objc2_foundation::{NSPoint, NSSize};

    fn rect(x: f64, y: f64, width: f64, height: f64) -> NSRect {
        NSRect::new(NSPoint::new(x, y), NSSize::new(width, height))
    }

    #[test]
    fn status_item_at_top_of_primary_screen_gets_y_zero() {
        let converted = to_top_left(rect(1200.0, 1093.0, 30.0, 24.0), 1117.0);
        assert_eq!(
            converted,
            ScreenRect {
                x: 1200.0,
                y: 0.0,
                width: 30.0,
                height: 24.0
            }
        );
    }

    #[test]
    fn rect_at_bottom_left_gets_y_screen_minus_height() {
        assert_eq!(to_top_left(rect(0.0, 0.0, 10.0, 20.0), 1000.0).y, 980.0);
    }

    #[test]
    fn rect_in_the_middle() {
        assert_eq!(to_top_left(rect(5.0, 400.0, 10.0, 100.0), 1000.0).y, 500.0);
    }

    #[test]
    fn screen_above_the_primary_gets_negative_y() {
        assert_eq!(to_top_left(rect(0.0, 1500.0, 10.0, 24.0), 1000.0).y, -524.0);
    }

    #[test]
    fn empty_rect_keeps_zero_size() {
        let converted = to_top_left(rect(7.0, 1000.0, 0.0, 0.0), 1000.0);
        assert_eq!(
            (converted.x, converted.y, converted.width, converted.height),
            (7.0, 0.0, 0.0, 0.0)
        );
    }
}
