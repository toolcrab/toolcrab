//! macOS backend: the tray icon is an `NSStatusItem` whose button reports clicks to a small
//! Objective-C target object; a right click shows the tray menu.

use std::cell::RefCell;
use std::path::Path;
use std::ptr::NonNull;

use anyhow::{Context, Result, bail};
use block2::{DynBlock, RcBlock};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool, NSObject, ProtocolObject};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSApplication, NSBezierPath, NSColor, NSEventMask, NSEventType, NSImage, NSLineCapStyle,
    NSMenu, NSMenuItem, NSScreen, NSStatusBar, NSStatusBarButton, NSStatusItem,
    NSVariableStatusItemLength, NSView,
};
use objc2_foundation::{
    NSNotification, NSNotificationCenter, NSNotificationName, NSObjectProtocol, NSPoint, NSRect,
    NSSize, NSString, ns_string,
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

use crate::{
    RevealTarget, ScreenRect, TIMER_STEPS, Tray, TrayButton, TrayClick, TrayEvent, TrayMark,
    TrayMenuItem, menu_choice,
};

mod about;
pub(crate) mod app_bundle;
mod app_list;
mod audio;
mod awake;
mod ax;
mod backup;
mod balance;
mod blur;
mod caret;
mod color;
mod devices;
mod downloads;
mod glass;
mod hotkey;
mod icon;
mod item_runs;
mod keyboard_layout;
mod level;
pub(crate) mod login_item;
mod main_queue;
mod media;
mod modifier_taps;
mod monitor;
mod mute;
mod network;
mod notifications;
mod overlay;
mod owner;
mod paste;
mod pasteboard;
mod processes;
mod selection;
mod sound;
mod tap;
mod tap_dump;
mod thumbnail;
mod volume;

pub(crate) use about::{machine_facts, user_full_name, user_name};
pub(crate) use app_list::{installed_apps, launch_app};
pub(crate) use audio::MacAudioSource;
pub(crate) use awake::keep_awake;
pub(crate) use backup::exclude_from_backup;
pub(crate) use blur::set_blur_mask;
pub(crate) use caret::caret;
pub(crate) use color::pick_color;
pub(crate) use devices::headset_call_mode;
pub(crate) use downloads::forbid_downloads_on_this_thread;
pub(crate) use glass::{glass_available, set_glass};
pub(crate) use hotkey::register_hotkey;
pub(crate) use icon::{
    app_icon_png, frontmost_app, installed_app, open_file, open_url, reveal_files, running_apps,
    start_open,
};
pub(crate) use item_runs::item_runs;
#[cfg(test)]
pub(crate) use item_runs::set_attribute;
pub(crate) use level::{microphone, request_microphone};
pub(crate) use media::send_media_key;
pub(crate) use modifier_taps::{watch_escape, watch_key_downs};
pub(crate) use monitor::system_sample;
pub(crate) use mute::{Side as MuteSide, current_mute};
pub(crate) use network::{is_network_folder, mounts};
pub(crate) use notifications::{notifications, notifications_within, request_notifications};
pub(crate) use overlay::{
    display_needs, displays, focus_overlay, modifier_held, overlay_debug, pointer_position,
    reduce_motion, set_capture_hidden, set_ignores_mouse, set_panel_frame, set_window_frame,
    top_of_screen, unfocus_overlay, watch_activations, watch_display_needs, watch_pointer,
    watch_screens,
};
pub(crate) use owner::owning_app;
pub(crate) use paste::{
    accessibility_granted, activate_app, paste_into_frontmost, press_enter, request_accessibility,
    this_app_is_active,
};
pub(crate) use pasteboard::MacPasteboard;
pub(crate) use processes::{listening_ports, process, process_args, user_processes, working_dir};
pub(crate) use selection::{MacSelection, finish_tree_work, selection_bounds};
pub(crate) use sound::play_system_sound;
pub(crate) use thumbnail::file_thumbnail;

struct TargetIvars {
    on_event: Box<dyn Fn(TrayEvent) + Send>,
    item: Retained<NSStatusItem>,
    items: RefCell<Vec<TrayMenuItem>>,
    /// `None` when the tray has no menu items.
    menu: RefCell<Option<Retained<NSMenu>>>,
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
            // Not borrowed while the menu is open: `set_menu` may run meanwhile.
            let menu = ivars.menu.borrow().clone();
            if button == TrayButton::Right
                && let Some(menu) = &menu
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
            // A menu replaced while it was open: its positions are not those of `items`.
            // SAFETY: the menu is only compared.
            let from = unsafe { sender.menu() };
            if from != *ivars.menu.borrow() {
                return;
            }
            if let Some(id) = menu_choice(&ivars.items.borrow(), sender.tag()) {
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

    fn set_menu(&self, items: &[TrayMenuItem]) {
        let ivars = self.ivars();
        if *ivars.items.borrow() == items {
            return;
        }
        let menu = build_menu(items, self.mtm());
        for item in menu.iter().flat_map(|menu| menu.itemArray()) {
            // SAFETY: `MacTray` keeps this target alive for as long as the menu exists, and it
            // implements `menuItemChosen:`.
            unsafe { item.setTarget(Some(self)) };
        }
        ivars.items.replace(items.to_vec());
        ivars.menu.replace(menu);
    }
}

struct MacTray {
    item: Retained<NSStatusItem>,
    // The button and the menu items hold their target weakly, so the tray keeps it alive.
    target: Retained<ClickTarget>,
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

    fn set_menu(&self, menu: &[TrayMenuItem]) -> Result<()> {
        self.target.set_menu(menu);
        Ok(())
    }

    fn set_marks(&self, marks: &[TrayMark]) {
        if let Some(mtm) = MainThreadMarker::new()
            && let Some(button) = self.item.button(mtm)
        {
            show_icon(&button, marks);
        }
    }
}

/// Height of the marks image, about that of the plain icon's symbol.
const MARKS_HEIGHT: f64 = 18.0;
/// Space between two marks.
const MARKS_GAP: f64 = 4.0;
/// A timer ring's outer diameter and stroke.
const RING_SIDE: f64 = 14.0;
const RING_STROKE: f64 = 2.0;

/// The app's own glyph, always kept in the status item.
fn wrench() -> Option<Retained<NSImage>> {
    symbol(ns_string!("wrench.and.screwdriver"))
}

/// One mark as drawn into the marks image.
enum Cell {
    Symbol(Retained<NSImage>),
    Ring(f64),
}

fn symbol(name: &NSString) -> Option<Retained<NSImage>> {
    NSImage::imageWithSystemSymbolName_accessibilityDescription(name, Some(ns_string!("Toolcrab")))
}

/// The SF Symbol of a mark, and the title shown where it is missing; `None` for a ring.
fn mark_symbol(mark: TrayMark) -> Option<(&'static NSString, &'static str)> {
    match mark {
        TrayMark::Recording => Some((ns_string!("mic.fill"), "REC")),
        TrayMark::Awake => Some((ns_string!("cup.and.saucer.fill"), "AWAKE")),
        TrayMark::Warning => Some((ns_string!("exclamationmark.triangle.fill"), "WARN")),
        TrayMark::Error => Some((ns_string!("xmark.circle.fill"), "ERROR")),
        TrayMark::Info => Some((ns_string!("info.circle.fill"), "INFO")),
        TrayMark::Timer(_) => None,
    }
}

/// One template image: the wrench, then the `marks` in a row; `None` when a symbol is missing.
fn marks_image(marks: &[TrayMark]) -> Option<Retained<NSImage>> {
    let cells = std::iter::once(wrench().map(Cell::Symbol))
        .chain(marks.iter().map(|&mark| {
            match mark {
                TrayMark::Timer(step) => Some(Cell::Ring(f64::from(step) / f64::from(TIMER_STEPS))),
                _ => mark_symbol(mark)
                    .and_then(|(name, _)| symbol(name))
                    .map(Cell::Symbol),
            }
        }))
        .collect::<Option<Vec<_>>>()?;
    let width_of = |cell: &Cell| match cell {
        Cell::Symbol(image) => image.size().width,
        Cell::Ring(_) => RING_SIDE,
    };
    let width = cells.iter().map(width_of).sum::<f64>() + MARKS_GAP * (cells.len() - 1) as f64;
    let handler = RcBlock::new(move |_: NSRect| {
        let mut x = 0.0;
        for cell in &cells {
            match cell {
                Cell::Symbol(image) => {
                    let size = image.size();
                    let scale = (MARKS_HEIGHT / size.height).min(1.0);
                    let (w, h) = (size.width * scale, size.height * scale);
                    image.drawInRect(NSRect::new(
                        NSPoint::new(x, (MARKS_HEIGHT - h) / 2.0),
                        NSSize::new(w, h),
                    ));
                }
                Cell::Ring(left) => draw_ring(x, *left),
            }
            x += width_of(cell) + MARKS_GAP;
        }
        Bool::YES
    });
    let image = NSImage::imageWithSize_flipped_drawingHandler(
        NSSize::new(width, MARKS_HEIGHT),
        false,
        &handler,
    );
    image.setTemplate(true);
    Some(image)
}

/// A ring at `x`: a dim full track and over it the part `left` (0–1), from 12 o'clock clockwise
/// as the island's ring is; straight caps so it ends where the time does.
fn draw_ring(x: f64, left: f64) {
    let radius = (RING_SIDE - RING_STROKE) / 2.0;
    let centre = NSPoint::new(x + RING_SIDE / 2.0, MARKS_HEIGHT / 2.0);
    let stroke = |path: &NSBezierPath, alpha: f64| {
        NSColor::colorWithWhite_alpha(0.0, alpha).setStroke();
        path.setLineWidth(RING_STROKE);
        path.setLineCapStyle(NSLineCapStyle::Butt);
        path.stroke();
    };
    let track = NSBezierPath::bezierPath();
    track.appendBezierPathWithArcWithCenter_radius_startAngle_endAngle_clockwise(
        centre, radius, 0.0, 360.0, false,
    );
    stroke(&track, 0.3);
    if left > 0.0 {
        let arc = NSBezierPath::bezierPath();
        arc.appendBezierPathWithArcWithCenter_radius_startAngle_endAngle_clockwise(
            centre,
            radius,
            90.0,
            90.0 - 360.0 * left,
            true,
        );
        stroke(&arc, 1.0);
    }
}

/// The status item's glyph: the wrench, with the marks beside it; a title where a symbol is
/// missing.
fn show_icon(button: &NSStatusBarButton, marks: &[TrayMark]) {
    let image = if marks.is_empty() {
        wrench()
    } else {
        marks_image(marks)
    };
    match image {
        Some(image) => {
            image.setTemplate(true);
            button.setTitle(ns_string!(""));
            button.setImage(Some(&image));
        }
        None => {
            let words = marks
                .iter()
                .map(|&mark| mark_symbol(mark).map_or("TIMER", |(_, word)| word));
            button.setImage(None);
            button.setTitle(&NSString::from_str(
                &std::iter::once("TC")
                    .chain(words)
                    .collect::<Vec<_>>()
                    .join(" "),
            ));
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

    show_icon(&button, &[]);

    let target = ClickTarget::new(
        TargetIvars {
            on_event,
            item: item.clone(),
            items: RefCell::default(),
            menu: RefCell::default(),
        },
        mtm,
    );
    target.set_menu(&menu_items);
    let target_object: &AnyObject = &target;
    // SAFETY: `target` is kept alive by `MacTray` for as long as the button exists, and it
    // implements the `clicked:` selector used here.
    unsafe {
        button.setTarget(Some(target_object));
        button.setAction(Some(sel!(clicked:)));
    }
    button.sendActionOn(NSEventMask::LeftMouseUp | NSEventMask::RightMouseUp);

    Ok(Box::new(MacTray { item, target }))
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

/// A block registered with a notification centre; dropping it removes it.
struct Observer {
    token: Retained<ProtocolObject<dyn NSObjectProtocol>>,
    centre: Retained<NSNotificationCenter>,
}

impl Observer {
    /// Runs `block` for each `name` notification `centre` posts, from any object, on the
    /// posting thread.
    ///
    /// # Safety
    /// `block` must be fit to run on the thread that posts `name`.
    unsafe fn new(
        centre: Retained<NSNotificationCenter>,
        name: &NSNotificationName,
        block: &DynBlock<dyn Fn(NonNull<NSNotification>)>,
    ) -> Self {
        // SAFETY: no object filter; a null queue runs the block on the posting thread, which the
        // caller vouches for.
        let token = unsafe {
            centre.addObserverForName_object_queue_usingBlock(Some(name), None, None, block)
        };
        Self { token, centre }
    }
}

impl Drop for Observer {
    fn drop(&mut self) {
        // SAFETY: the token was returned by `addObserverForName…` of this centre and is removed
        // once.
        unsafe {
            self.centre
                .removeObserver(AsRef::<AnyObject>::as_ref(&*self.token))
        };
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
