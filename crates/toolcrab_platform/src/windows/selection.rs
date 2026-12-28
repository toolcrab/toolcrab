//! Copy on select on Windows. A low-level mouse hook (`WH_MOUSE_LL`) on a thread of its own
//! only sends what the left button did to [`pump_gestures_except`], on a second thread, which
//! asks the top-level windows front to back and drops presses on Toolcrab's own windows
//! ([`selection_model::own_press`]). [`SelectionSource::read`], [`SelectionSource::read_click`],
//! [`SelectionSource::pressed_in_field`] and [`selection_bounds`] ask UI Automation on the calling
//! thread, which gets COM for the call. The read and the bounds ask the focused element of the app
//! in front, else its element under the release point, each with its nearest parents
//! ([`selection_model::walk`]), for a text pattern's selection, which Firefox gives paragraph by
//! paragraph as its text has no line ends between them; the other two ask the focused element only.
//! A password field is never read, an app with higher rights than ours is not asked, the app's Copy
//! is never pressed. A browser builds its tree when first asked: until then
//! [`SelectionSource::warming`] tells it. The rules live in [`selection_model`].

use std::cell::{Cell, RefCell};
use std::sync::mpsc::{self, Sender};
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant};

use ::windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use ::windows::Win32::Graphics::Dwm::{DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute};
use ::windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, SAFEARRAY};
use ::windows::Win32::System::Ole::{
    SafeArrayAccessData, SafeArrayDestroy, SafeArrayGetLBound, SafeArrayGetUBound,
    SafeArrayUnaccessData,
};
use ::windows::Win32::System::Variant::{VT_BOOL, VariantClear};
use ::windows::Win32::UI::Accessibility::{
    CUIAutomation8, IUIAutomation, IUIAutomation2, IUIAutomationElement, IUIAutomationTextPattern,
    IUIAutomationTextRange, IUIAutomationTreeWalker, IUIAutomationValuePattern,
    TextPatternRangeEndpoint_End, TextPatternRangeEndpoint_Start, TextUnit_Paragraph,
    UIA_DocumentControlTypeId, UIA_EditControlTypeId, UIA_IsReadOnlyAttributeId, UIA_TextPatternId,
    UIA_ValuePatternId,
};
use ::windows::Win32::UI::Input::KeyboardAndMouse::{GetDoubleClickTime, VK_CONTROL, VK_SHIFT};
use ::windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, ES_MULTILINE, GWL_EXSTYLE, GWL_STYLE, GetForegroundWindow, GetWindowLongPtrW,
    GetWindowRect, HC_ACTION, HHOOK, IsIconic, IsWindowVisible, MSLLHOOKSTRUCT, WH_MOUSE_LL,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WS_EX_TRANSPARENT,
};
use ::windows::core::{BSTR, Interface};
use anyhow::{Context, Result};

use super::hotkeys::{LoopThread, low_level_hook};
use super::imaging::Com;
use super::monitors::{self, Pixels};
use super::screens::{PixelRect, displays_from, primary_scale, to_global};
use super::selection_model::{
    self, Control, Decided, Ends, FocusMet, Met, OnScreen, Route, Seen, Start, Walked, Warming,
    focus_counts, point_counts, to_pixels,
};
use super::{apps, paste};
use crate::select_read::{self, ClickVerdict, Field, MAX_PARENTS, READ_BUDGET};
use crate::{
    ClickRead, Editability, GestureInput, Pid, ScreenRect, Selected, SelectionEnd,
    SelectionGesture, SelectionRead, SelectionSource, SelectionWatch, WindowFrame,
    pump_gestures_except,
};

/// How long UI Automation waits for an app to connect, and for each answer: a hung app costs a
/// read at most about this much past its deadline.
const ASK_TIMEOUT: Duration = Duration::from_millis(200);

/// When each app was first asked, shared by every source of the process.
static WARMING: LazyLock<Mutex<Warming>> = LazyLock::new(Mutex::default);

fn warming() -> std::sync::MutexGuard<'static, Warming> {
    WARMING.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Whether UI Automation can be created here, for [`crate::Capabilities::selection_copy`]: never in
/// a test build, so no test reads another app or hooks the mouse.
pub(crate) fn support() -> crate::Support {
    if cfg!(any(test, feature = "test-support")) {
        return crate::Support::Absent;
    }
    let started = Instant::now();
    let made = Uia::new();
    log::debug!(
        "selection: UI Automation {} in {} ms",
        if made.is_ok() { "starts" } else { "is missing" },
        started.elapsed().as_millis()
    );
    if made.is_ok() {
        crate::Support::Available
    } else {
        crate::Support::Absent
    }
}

/// The selections of other apps through UI Automation.
pub(crate) struct WindowsSelection;

impl SelectionSource for WindowsSelection {
    fn watch(
        &self,
        on_gesture: Box<dyn Fn(SelectionGesture) + Send>,
    ) -> Result<Box<dyn SelectionWatch>> {
        let (sender, events) = mpsc::channel();
        // SAFETY: takes nothing.
        let double_click = Duration::from_millis(u64::from(unsafe { GetDoubleClickTime() }));
        std::thread::Builder::new()
            .name("selection gestures".into())
            .spawn(move || {
                let _pixels = Pixels::start();
                let own = std::process::id();
                let scale = || primary_scale(&monitors::monitors());
                let windows = || selection_model::others(&on_screen(), own);
                let ours = |at| selection_model::own_press(at, &on_screen(), own);
                pump_gestures_except(events, double_click, scale, windows, ours, on_gesture);
            })
            .context("cannot start the selection gesture thread")?;
        let hook = LoopThread::spawn("selection mouse hook", move || install_hook(sender))?;
        Ok(Box::new(WindowsSelectionWatch { _hook: hook }))
    }

    fn read(&self, end: SelectionEnd) -> Result<Option<Selected>> {
        let started = Instant::now();
        let deadline = started + READ_BUDGET;
        let in_time = || Instant::now() < deadline;
        let Some(front) = Front::now("selection read") else {
            return Ok(None);
        };
        let since = warming().asked(front.pid, started, apps::process_runs);
        let uia = Uia::new()?;
        let debug = log::log_enabled!(log::Level::Debug);
        let focus = uia.focus(&front);
        let pointed = Cell::new(false);
        let asked = RefCell::new(Vec::new());
        let under = || {
            pointed.set(true);
            end.at.and_then(|at| uia.element_at(&front, at))
        };
        let walked = uia.search(focus.as_ref().ok().cloned(), under, deadline, |element| {
            let password = password(element);
            let mut met = None;
            let seen = match selection_model::unreadable(password) {
                Some(seen) => seen,
                None => match in_time().then(|| text_pattern(element)).flatten() {
                    None => Seen::NoPattern,
                    Some(pattern) => {
                        let taken = selected_text(element, &pattern, deadline);
                        met = Some((taken.ranges, taken.text.encode_utf16().count()));
                        if taken.text.is_empty() {
                            Seen::Empty
                        } else {
                            Seen::Found((taken, element.clone()))
                        }
                    }
                },
            };
            if debug && !pointed.get() {
                let (ranges, units) = met.unwrap_or_default();
                asked.borrow_mut().push(Met {
                    control: control(element),
                    password,
                    pattern: met.is_some(),
                    ranges,
                    units,
                });
            }
            seen
        });
        let by_focus = Route {
            start: Start::Focus,
            depth: 0,
        };
        if debug && !matches!(walked, Walked::Found(_, route) if route == by_focus) {
            let met = focus
                .err()
                .unwrap_or_else(|| FocusMet::Asked(asked.into_inner()));
            log::debug!("selection read: the focus route met {met}");
        }
        let ms = started.elapsed().as_millis();
        warming().read(front.pid, walked.found(), since);
        let found = match walked {
            Walked::Found(_, route) if !in_time() => {
                log::debug!(
                    "selection read: out of time after {route} in {}, {ms} ms",
                    app_name(Some(front.pid)),
                );
                None
            }
            Walked::Found((taken, element), route) => {
                let (editability, decided) =
                    uia.editability(taken.first.as_ref(), &element, deadline);
                let pid = element_pid(&element);
                let read = selection_read(taken.text, editability, pid);
                log::debug!(
                    "selection read: {} chars by {route} in {}, {editability:?} by {decided}, \
                     {ms} ms",
                    read.text.chars().count(),
                    app_name(pid),
                );
                Some(Selected::Text(read))
            }
            Walked::Password => {
                log::debug!(
                    "selection read: a password field in {}",
                    app_name(Some(front.pid))
                );
                None
            }
            Walked::Nothing { pattern } => {
                log::debug!(
                    "selection read: nothing in {}, {} text pattern, {ms} ms",
                    app_name(Some(front.pid)),
                    if pattern { "a" } else { "no" },
                );
                None
            }
        };
        Ok(found)
    }

    fn read_click(&self, end: SelectionEnd) -> Result<ClickRead> {
        let (Some(from), Some(at)) = (end.from, end.at) else {
            log::debug!("click read: the click has no press or release point");
            return Ok(ClickRead::Nothing);
        };
        let deadline = Instant::now() + READ_BUDGET;
        let in_time = || Instant::now() < deadline;
        let late = |before: &str| {
            let late = !in_time();
            if late {
                log::debug!("click read: out of time before {before}");
            }
            late
        };
        let Some(front) = Front::now("click read") else {
            return Ok(ClickRead::Nothing);
        };
        warming().asked(front.pid, Instant::now(), apps::process_runs);
        let uia = Uia::new()?;
        if late("the focus") {
            return Ok(ClickRead::Nothing);
        }
        let Some(focused) = uia.focused(&front) else {
            log::debug!(
                "click read: no focused element in {}",
                app_name(Some(front.pid))
            );
            return Ok(ClickRead::Nothing);
        };
        if late("the field") {
            return Ok(ClickRead::Nothing);
        }
        let field = field_of(&focused);
        let pattern = || in_time().then(|| text_pattern(&focused)).flatten();
        let ends = Cell::new(None);
        let verdict = select_read::click_verdict(
            field,
            || {
                if !in_time() {
                    return (false, false);
                }
                let [press, release] = uia.frame_holds(&focused, [from, at]);
                (press, release)
            },
            || {
                ends.set(pattern().and_then(|pattern| in_time().then(|| field_ends(&pattern))?));
                ends.get()
                    .map(|ends| selection_model::click_numbers(ends).0)
            },
            || {
                ends.get()
                    .map(|ends| selection_model::click_numbers(ends).1)
            },
        );
        let text = (verdict == ClickVerdict::Whole)
            .then(pattern)
            .flatten()
            .map(|pattern| selected_text(&focused, &pattern, deadline).text)
            .filter(|text| !text.is_empty());
        let pid = in_time().then(|| element_pid(&focused)).flatten();
        log::debug!(
            "click read: focus {:?}, {verdict:?}, {} in {}",
            field,
            if text.is_some() {
                "text read"
            } else {
                "no text"
            },
            app_name(pid),
        );
        Ok(match (verdict, text) {
            (ClickVerdict::Whole, Some(_)) if late("its editability") => ClickRead::Nothing,
            (ClickVerdict::Whole, Some(text)) => {
                ClickRead::Selected(selection_read(text, editability(&focused), pid))
            }
            (ClickVerdict::Soon, _) => ClickRead::Soon,
            _ => ClickRead::Nothing,
        })
    }

    fn pressed_in_field(&self, end: SelectionEnd) -> bool {
        let Some(from) = end.from else {
            return false;
        };
        let deadline = Instant::now() + READ_BUDGET;
        let in_time = || Instant::now() < deadline;
        let Some(front) = Front::now("field press") else {
            return false;
        };
        warming().asked(front.pid, Instant::now(), apps::process_runs);
        let Ok(uia) = Uia::new() else {
            return false;
        };
        let Some(focused) = in_time().then(|| uia.focused(&front)).flatten() else {
            return false;
        };
        if !in_time() {
            log::debug!("field press: out of time before the field");
            return false;
        }
        let field = field_of(&focused);
        let inside =
            select_read::field_refusal(field, || in_time() && uia.frame_holds(&focused, [from])[0])
                .is_none();
        log::debug!(
            "field press: focus {field:?}, press inside {} in {}",
            if inside { "yes" } else { "no" },
            app_name(in_time().then(|| element_pid(&focused)).flatten()),
        );
        inside
    }

    fn copy_key_held(&self) -> bool {
        paste::is_down(VK_CONTROL.0)
    }

    fn front(&self) -> Option<Pid> {
        front_window().map(|(_, pid)| Pid(pid))
    }

    fn warming(&self) -> Option<(Pid, Duration)> {
        let (_, pid) = front_window()?;
        let since = warming().warming(pid, Instant::now())?;
        Some((Pid(pid), since))
    }
}

/// The rect of the selection on screen in global points: the union of the selected ranges'
/// rectangles, found as [`SelectionSource::read`] finds the text; `None` when no app gives one.
pub(crate) fn selection_bounds(at: Option<(f64, f64)>) -> Option<ScreenRect> {
    if !crate::capabilities().selection_copy.usable() {
        return None;
    }
    let started = Instant::now();
    let deadline = started + READ_BUDGET;
    let in_time = || Instant::now() < deadline;
    let front = Front::now("selection bounds")?;
    warming().asked(front.pid, started, apps::process_runs);
    let uia = Uia::new().ok()?;
    let under = || at.and_then(|at| uia.element_at(&front, at));
    let walked = uia.search(uia.focused(&front), under, deadline, |element| {
        if let Some(seen) = selection_model::unreadable(password(element)) {
            return seen;
        }
        let Some(pattern) = in_time().then(|| text_pattern(element)).flatten() else {
            return Seen::NoPattern;
        };
        if !in_time() {
            return Seen::Empty;
        }
        let mut rects = Vec::new();
        for range in selected_ranges(&pattern) {
            if !in_time() {
                return Seen::Empty;
            }
            if !collapsed(&range) {
                rects.extend(rectangles(&range));
            }
        }
        match selection_model::union(&rects) {
            Some(rect) => Seen::Found((rect, rects.len() / 4)),
            None => Seen::Empty,
        }
    });
    let Walked::Found((rect, count), route) = walked else {
        log::debug!(
            "selection bounds: none, {} ms",
            started.elapsed().as_millis()
        );
        return None;
    };
    log::debug!(
        "selection bounds: {count} rects by {route} in {}, {} ms",
        app_name(Some(front.pid)),
        started.elapsed().as_millis()
    );
    Some(to_global(rect, uia.scale))
}

fn selection_read(text: String, editability: Editability, pid: Option<u32>) -> SelectionRead {
    SelectionRead {
        text,
        app: pid.and_then(|pid| apps::owning_app(Pid(pid))?.app_id),
        editability,
        blocks: Vec::new(),
    }
}

/// The foreground window and its process; `None` without one.
fn front_window() -> Option<(HWND, u32)> {
    // SAFETY: takes nothing; the handle may be null.
    let window = unsafe { GetForegroundWindow() };
    let pid = (!window.is_invalid()).then(|| apps::window_pid(window))?;
    (pid != 0).then_some((window, pid))
}

/// The app in front, as a read may ask it.
struct Front {
    pid: u32,
    /// Its window's process and those of its child windows (a packaged app's frame).
    pids: Vec<u32>,
}

impl Front {
    /// The app in front, `None` when it is Toolcrab, or (logged under `what`) when there is none
    /// or it runs with higher rights than ours, which Windows keeps us from asking.
    fn now(what: &str) -> Option<Self> {
        let Some((window, pid)) = front_window() else {
            log::debug!("{what}: no window in front");
            return None;
        };
        if pid == std::process::id() {
            return None;
        }
        if paste::out_of_reach(pid) {
            log::debug!("{what}: the app in front runs with higher rights, not asked");
            return None;
        }
        let mut pids = vec![pid];
        pids.extend(apps::child_pids(window));
        Some(Self { pid, pids })
    }
}

/// UI Automation on this thread for one call: dropped before COM is let go.
struct Uia {
    automation: IUIAutomation,
    walker: IUIAutomationTreeWalker,
    /// Device pixels per global point.
    scale: f64,
    _pixels: Pixels,
    _com: Com,
}

impl Uia {
    fn new() -> Result<Self> {
        let com = Com::init()?;
        let pixels = Pixels::start();
        // SAFETY: a registered class id; the object is released when dropped, before COM.
        let automation: IUIAutomation =
            unsafe { CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER) }
                .context("creating UI Automation")?;
        if let Ok(timed) = automation.cast::<IUIAutomation2>() {
            let ms = ASK_TIMEOUT.as_millis() as u32;
            // SAFETY: plain values on a live object.
            unsafe {
                let _ = timed.SetConnectionTimeout(ms);
                let _ = timed.SetTransactionTimeout(ms);
            }
        }
        // SAFETY: a live object.
        let walker = unsafe { automation.ControlViewWalker() }.context("no tree walker")?;
        Ok(Self {
            automation,
            walker,
            scale: primary_scale(&monitors::monitors()),
            _pixels: pixels,
            _com: com,
        })
    }

    /// The focused element when it belongs to `front`.
    fn focused(&self, front: &Front) -> Option<IUIAutomationElement> {
        self.focus(front).ok()
    }

    /// The focused element when it belongs to `front`, else what there was instead.
    fn focus(&self, front: &Front) -> Result<IUIAutomationElement, FocusMet> {
        // SAFETY: a live object.
        let focused =
            unsafe { self.automation.GetFocusedElement() }.map_err(|_| FocusMet::NoFocus)?;
        if focus_counts(element_pid(&focused), &front.pids, std::process::id()) {
            Ok(focused)
        } else {
            Err(FocusMet::NotFront)
        }
    }

    /// The element at `at` (global points) when it belongs to `front`.
    fn element_at(&self, front: &Front, at: (f64, f64)) -> Option<IUIAutomationElement> {
        let (x, y) = to_pixels(at, self.scale);
        // SAFETY: a live object; a plain point.
        let element = unsafe { self.automation.ElementFromPoint(POINT { x, y }) }.ok()?;
        point_counts(element_pid(&element), &front.pids, std::process::id()).then_some(element)
    }

    /// [`selection_model::walk`] from `focus`, else from the element `under` gives (the one at
    /// the release point), until `deadline`.
    fn search<T>(
        &self,
        focus: Option<IUIAutomationElement>,
        under: impl FnOnce() -> Option<IUIAutomationElement>,
        deadline: Instant,
        seen: impl FnMut(&IUIAutomationElement) -> Seen<T>,
    ) -> Walked<T> {
        selection_model::walk(
            focus,
            under,
            MAX_PARENTS,
            // SAFETY: live objects.
            |element| unsafe { self.walker.GetParentElement(element) }.ok(),
            seen,
            || Instant::now() < deadline,
        )
    }

    /// The editability of a selection read from `element` whose first range with text is
    /// `range`, and what told it: the range's read-only attribute, else its enclosing element
    /// and its nearest parents ([`selection_model::selection_editability`]), else `element`. Once
    /// `deadline` passes no more parents are asked, and the enclosing element's kind tells it, or
    /// `element` when the enclosing one was not asked for yet.
    fn editability(
        &self,
        range: Option<&IUIAutomationTextRange>,
        element: &IUIAutomationElement,
        deadline: Instant,
    ) -> (Editability, Decided) {
        let in_time = || Instant::now() < deadline;
        selection_model::selection_editability(
            || range.and_then(range_read_only),
            // SAFETY: a live object.
            || {
                range
                    .filter(|_| in_time())
                    .and_then(|range| unsafe { range.GetEnclosingElement() }.ok())
            },
            MAX_PARENTS,
            // SAFETY: live objects.
            |element| unsafe { self.walker.GetParentElement(element) }.ok(),
            read_only,
            |enclosing| (control(enclosing), browser(enclosing)),
            || editability(element),
            in_time,
        )
    }

    /// Whether `element`'s frame holds each of `points` (global points); all `false` when it
    /// tells none.
    fn frame_holds<const N: usize>(
        &self,
        element: &IUIAutomationElement,
        points: [(f64, f64); N],
    ) -> [bool; N] {
        // SAFETY: a live object.
        let Ok(frame) = (unsafe { element.CurrentBoundingRectangle() }) else {
            return [false; N];
        };
        let frame = monitors::pixel_rect(frame);
        points.map(|point| selection_model::holds(frame, to_pixels(point, self.scale)))
    }
}

fn element_pid(element: &IUIAutomationElement) -> Option<u32> {
    // SAFETY: a live object.
    let pid = unsafe { element.CurrentProcessId() }.ok()?;
    u32::try_from(pid).ok().filter(|pid| *pid != 0)
}

/// Whether `element` is a password field; `None` when it does not answer.
fn password(element: &IUIAutomationElement) -> Option<bool> {
    // SAFETY: a live object.
    unsafe { element.CurrentIsPassword() }
        .ok()
        .map(|password| password.as_bool())
}

/// `element`'s own editability ([`selection_model::editability`]).
fn editability(element: &IUIAutomationElement) -> Editability {
    selection_model::editability(read_only(element), control(element), browser(element))
}

fn control(element: &IUIAutomationElement) -> Control {
    // SAFETY: a live object.
    match unsafe { element.CurrentControlType() } {
        Ok(kind) if kind == UIA_EditControlTypeId => Control::Edit,
        Ok(kind) if kind == UIA_DocumentControlTypeId => Control::Document,
        _ => Control::Other,
    }
}

/// Its value pattern's `IsReadOnly`; `None` without one.
fn read_only(element: &IUIAutomationElement) -> Option<bool> {
    // SAFETY: a live object; the pattern is released when dropped.
    unsafe {
        let value: IUIAutomationValuePattern =
            element.GetCurrentPatternAs(UIA_ValuePatternId).ok()?;
        value
            .CurrentIsReadOnly()
            .ok()
            .map(|read_only| read_only.as_bool())
    }
}

/// `range`'s `IsReadOnly` text attribute; `None` unless a plain bool, as the mixed and the
/// not-supported answers are objects.
fn range_read_only(range: &IUIAutomationTextRange) -> Option<bool> {
    // SAFETY: a live object; the value is read by its tag and cleared once, which releases an
    // object it holds.
    unsafe {
        let mut value = range.GetAttributeValue(UIA_IsReadOnlyAttributeId).ok()?;
        let inner = &value.Anonymous.Anonymous;
        let read_only = (inner.vt == VT_BOOL).then(|| inner.Anonymous.boolVal.as_bool());
        let _ = VariantClear(&mut value);
        read_only
    }
}

/// Whether `element` belongs to a browser engine's page.
fn browser(element: &IUIAutomationElement) -> bool {
    // SAFETY: a live object.
    unsafe { element.CurrentFrameworkId() }
        .is_ok_and(|framework| selection_model::browser_framework(&framework.to_string()))
}

/// What `element` is to a click's read; an edit's lines are told by its window's style.
fn field_of(element: &IUIAutomationElement) -> Field {
    let control = control(element);
    let multi_line = control == Control::Edit
        // SAFETY: a live object.
        && unsafe { element.CurrentNativeWindowHandle() }.is_ok_and(|window| {
            !window.is_invalid()
                // SAFETY: plain values; a gone or foreign window gives 0.
                && unsafe { GetWindowLongPtrW(window, GWL_STYLE) } & ES_MULTILINE as isize != 0
        });
    selection_model::field(password(element), control, multi_line, read_only(element))
}

fn text_pattern(element: &IUIAutomationElement) -> Option<IUIAutomationTextPattern> {
    // SAFETY: a live object; the pattern is released when dropped.
    unsafe { element.GetCurrentPatternAs(UIA_TextPatternId) }.ok()
}

/// The ranges `pattern` has selected, in order.
fn selected_ranges(pattern: &IUIAutomationTextPattern) -> Vec<IUIAutomationTextRange> {
    // SAFETY: live objects; each range is released when dropped.
    unsafe {
        let Ok(ranges) = pattern.GetSelection() else {
            return Vec::new();
        };
        let count = ranges.Length().unwrap_or(0);
        (0..count)
            .filter_map(|index| ranges.GetElement(index).ok())
            .collect()
    }
}

/// What [`selected_text`] took.
#[derive(Default)]
struct Taken {
    text: String,
    /// How many ranges were selected.
    ranges: usize,
    /// The first range that gave text.
    first: Option<IUIAutomationTextRange>,
}

/// The text `pattern` of `element` has selected, up to
/// [`selection_model::MAX_TEXT_UNITS`] ([`selection_model::joined`]); in Firefox paragraph by
/// paragraph. No text when `deadline` passes before the whole selection is read.
fn selected_text(
    element: &IUIAutomationElement,
    pattern: &IUIAutomationTextPattern,
    deadline: Instant,
) -> Taken {
    let in_time = || Instant::now() < deadline;
    if !in_time() {
        return Taken::default();
    }
    // SAFETY: a live object.
    let apart = unsafe { element.CurrentFrameworkId() }
        .is_ok_and(|framework| selection_model::paragraphs_unbroken(&framework.to_string()));
    if !in_time() {
        return Taken::default();
    }
    let ranges = selected_ranges(pattern);
    let count = ranges.len();
    let mut first = None;
    let mut taken = 0;
    let mut texts = Vec::new();
    for range in ranges {
        let Some(left) = selection_model::units_left(taken) else {
            break;
        };
        let mut parts = apart.then(|| paragraphs(&range, left, deadline)).flatten();
        if parts.is_none() {
            if !in_time() {
                return Taken {
                    ranges: count,
                    ..Taken::default()
                };
            }
            // SAFETY: a live object.
            parts = unsafe { range.GetText(left) }.ok().map(|text| vec![text]);
        }
        for text in parts.into_iter().flatten() {
            if first.is_none() && !text.is_empty() {
                first = Some(range.clone());
            }
            taken += text.len();
            texts.push(text.to_string());
        }
    }
    Taken {
        text: selection_model::joined(texts),
        ranges: count,
        first,
    }
}

/// The paragraphs of `range`, each cut to the range's ends, up to `left` UTF-16 units in all;
/// `None` when UI Automation fails or `deadline` passes first.
fn paragraphs(range: &IUIAutomationTextRange, left: i32, deadline: Instant) -> Option<Vec<BSTR>> {
    let (start, end) = (TextPatternRangeEndpoint_Start, TextPatternRangeEndpoint_End);
    let mut parts = Vec::new();
    let mut taken = 0;
    // SAFETY: live objects; the clone is released when dropped.
    unsafe {
        let part = range.Clone().ok()?;
        part.MoveEndpointByRange(end, range, start).ok()?;
        loop {
            if Instant::now() >= deadline {
                return None;
            }
            let moved = part.MoveEndpointByUnit(end, TextUnit_Paragraph, 1).ok()?;
            let last = moved == 0 || part.CompareEndpoints(end, range, end).ok()? >= 0;
            if last {
                part.MoveEndpointByRange(end, range, end).ok()?;
            }
            if Instant::now() >= deadline {
                return None;
            }
            let text = part.GetText(left - taken).ok()?;
            taken += i32::try_from(text.len()).unwrap_or(i32::MAX);
            parts.push(text);
            if last || taken >= left {
                return Some(parts);
            }
            part.MoveEndpointByRange(start, &part, end).ok()?;
        }
    }
}

/// Where the one selected range of `pattern` lies in its text; `None` without exactly one.
fn field_ends(pattern: &IUIAutomationTextPattern) -> Option<Ends> {
    let [selected] = <[IUIAutomationTextRange; 1]>::try_from(selected_ranges(pattern)).ok()?;
    // SAFETY: live objects.
    unsafe {
        let whole = pattern.DocumentRange().ok()?;
        let compare = |own, other: &IUIAutomationTextRange, theirs| {
            selected.CompareEndpoints(own, other, theirs).ok()
        };
        Some(Ends {
            at_start: compare(
                TextPatternRangeEndpoint_Start,
                &whole,
                TextPatternRangeEndpoint_Start,
            )? == 0,
            at_end: compare(
                TextPatternRangeEndpoint_End,
                &whole,
                TextPatternRangeEndpoint_End,
            )? == 0,
            empty: collapsed(&selected),
            field_empty: whole.GetText(1).ok()?.is_empty(),
        })
    }
}

/// Whether `range` selects nothing: a caret, whose rectangle a browser still gives.
fn collapsed(range: &IUIAutomationTextRange) -> bool {
    // SAFETY: live objects.
    unsafe {
        range.CompareEndpoints(
            TextPatternRangeEndpoint_Start,
            range,
            TextPatternRangeEndpoint_End,
        )
    }
    .is_ok_and(|order| order == 0)
}

/// `range`'s bounding rectangles as UI Automation gives them: four values each.
fn rectangles(range: &IUIAutomationTextRange) -> Vec<f64> {
    // SAFETY: a live object; the array is ours and destroyed once below.
    let Ok(array) = (unsafe { range.GetBoundingRectangles() }) else {
        return Vec::new();
    };
    if array.is_null() {
        return Vec::new();
    }
    let values = doubles(array);
    // SAFETY: the array came from the call above and is not used again.
    let _ = unsafe { SafeArrayDestroy(array) };
    values
}

/// The doubles of a one-dimensional `SAFEARRAY` of `VT_R8`.
fn doubles(array: *const SAFEARRAY) -> Vec<f64> {
    // SAFETY: `array` is a live one-dimensional array of doubles; its data is read only between
    // the access and the unaccess, and copied out.
    unsafe {
        let (Ok(lower), Ok(upper)) = (SafeArrayGetLBound(array, 1), SafeArrayGetUBound(array, 1))
        else {
            return Vec::new();
        };
        let count = usize::try_from(upper - lower + 1).unwrap_or(0);
        let mut data = std::ptr::null_mut();
        if count == 0 || SafeArrayAccessData(array, &raw mut data).is_err() {
            return Vec::new();
        }
        let values = std::slice::from_raw_parts(data as *const f64, count).to_vec();
        let _ = SafeArrayUnaccessData(array);
        values
    }
}

/// The app of process `pid` for the log.
fn app_name(pid: Option<u32>) -> String {
    let Some(pid) = pid else {
        return "an unknown app".into();
    };
    apps::owning_app(Pid(pid))
        .and_then(|app| app.app_id)
        .map_or_else(|| format!("process {pid}"), |app| app.to_string())
}

/// The top-level windows on screen now, front to back, in global points. Asks the window
/// manager only: no app can hang it.
fn on_screen() -> Vec<OnScreen> {
    let monitors = monitors::monitors();
    let scale = primary_scale(&monitors);
    let displays: Vec<ScreenRect> = displays_from(&monitors)
        .into_iter()
        .map(|display| display.frame)
        .collect();
    apps::top_level_windows()
        .into_iter()
        .filter(|window| {
            // SAFETY: a window that is gone answers no.
            let shown =
                unsafe { IsWindowVisible(*window).as_bool() && !IsIconic(*window).as_bool() };
            shown && !apps::cloaked(*window)
        })
        .filter_map(|window| {
            let frame = to_global(frame(window)?, scale);
            // SAFETY: a window that is gone answers 0 and no.
            let (style, captioned) = unsafe {
                (
                    GetWindowLongPtrW(window, GWL_EXSTYLE),
                    selection_model::captioned(GetWindowLongPtrW(window, GWL_STYLE)),
                )
            };
            Some(OnScreen {
                frame: WindowFrame {
                    id: window.0 as usize as u32,
                    frame,
                    full_screen: selection_model::full_screen(frame, captioned, &displays),
                },
                pid: apps::window_pid(window),
                click_through: style & WS_EX_TRANSPARENT.0 as isize != 0,
            })
        })
        .collect()
}

/// `window`'s frame as drawn, without the invisible resize borders, else as `GetWindowRect`
/// tells it.
fn frame(window: HWND) -> Option<PixelRect> {
    let mut rect = RECT::default();
    // SAFETY: the attribute is a RECT written into the live local.
    let drawn = unsafe {
        DwmGetWindowAttribute(
            window,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&raw mut rect).cast(),
            size_of::<RECT>() as u32,
        )
    };
    // SAFETY: `rect` is a live RECT; a gone window makes the call fail, not write.
    if drawn.is_err() && unsafe { GetWindowRect(window, &raw mut rect) }.is_err() {
        return None;
    }
    Some(monitors::pixel_rect(rect))
}

/// What the mouse hook keeps on its thread.
struct Hook {
    /// What the left button did, in device pixels.
    events: Sender<(GestureInput, Instant)>,
    /// The left button is down: a move is a drag.
    held: Cell<bool>,
}

thread_local! {
    static HOOK: RefCell<Option<Hook>> = const { RefCell::new(None) };
}

/// The mouse hook: sends what the left button did (injected input too: a remote desktop, a
/// pen) and passes every event on unchanged.
unsafe extern "system" fn on_mouse(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        // SAFETY: for `HC_ACTION` a low-level mouse hook's `lparam` points to the event.
        let event = unsafe { &*(lparam.0 as *const MSLLHOOKSTRUCT) };
        HOOK.with_borrow(|hook| {
            if let Some(hook) = hook {
                hook.take(wparam.0 as u32, event.pt);
            }
        });
    }
    // SAFETY: the event this hook was given, passed on as it came.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

impl Hook {
    fn take(&self, message: u32, pixel: POINT) {
        let at = || (f64::from(pixel.x), f64::from(pixel.y));
        let input = match message {
            WM_LBUTTONDOWN => {
                self.held.set(true);
                GestureInput::Down {
                    at: at(),
                    shift: paste::is_down(VK_SHIFT.0),
                }
            }
            WM_MOUSEMOVE if self.held.get() => GestureInput::Drag { at: at() },
            WM_LBUTTONUP => {
                self.held.set(false);
                GestureInput::Up { at: at() }
            }
            _ => return,
        };
        let _ = self.events.send((input, Instant::now()));
    }
}

/// Installs the mouse hook on this hook thread, which sends to `events` until the returned
/// guard is dropped.
fn install_hook(events: Sender<(GestureInput, Instant)>) -> Result<(HHOOK, MouseHook)> {
    let kept = MouseHook {
        _pixels: Pixels::start(),
    };
    HOOK.set(Some(Hook {
        events,
        held: Cell::new(false),
    }));
    let hook = low_level_hook(WH_MOUSE_LL, Some(on_mouse))
        .map_err(|error| anyhow::anyhow!("cannot watch the mouse: {error}"))?;
    Ok((hook, kept))
}

/// The hook thread's coordinates in device pixels and its [`HOOK`], cleared on drop, which ends
/// the gesture thread.
struct MouseHook {
    _pixels: Pixels,
}

impl Drop for MouseHook {
    fn drop(&mut self) {
        HOOK.set(None);
    }
}

/// A running watch: dropping it removes the hook and so ends both threads.
struct WindowsSelectionWatch {
    _hook: LoopThread,
}

impl SelectionWatch for WindowsSelectionWatch {}
