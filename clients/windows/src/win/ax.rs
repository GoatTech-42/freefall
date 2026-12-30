//! UI Automation on the bound target only: ElementFromHandleBuildCache on each
//! of the target's top-level windows with one cache request (control view,
//! subtree), then `uia::to_ax`. Field values are read afterwards for plain
//! text fields only; a password field, and anything under one, is never read.
//! What is scrolled or collapsed out of view is not kept (`uia::read_subtree`).
//!
//! A Store app is read from its CoreWindow (winlist::owner), never from the
//! frame host that draws every Store app.
//!
//! Acting never touches the pointer: InvokePattern, TogglePattern,
//! SelectionItemPattern, ExpandCollapsePattern, ValuePattern.SetValue and
//! SetFocus on the element the session picked from the table, and as the last
//! press choice LegacyIAccessible DoDefaultAction (classic Win32 controls with
//! none of those patterns). One action is chosen in `uia::plan_act`; never a
//! password field.

use freefall_client_core::backend::{Accessibility, AxAction, may_have_worked};
use freefall_client_core::privacy::{AxNode, TargetBinding};
use freefall_client_core::protocol::AxElement;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Accessibility::{
    CUIAutomation, CUIAutomation8, IUIAutomation, IUIAutomation2, IUIAutomationCacheRequest, IUIAutomationElement,
    IUIAutomationExpandCollapsePattern, IUIAutomationInvokePattern, IUIAutomationLegacyIAccessiblePattern,
    IUIAutomationSelectionItemPattern, IUIAutomationTogglePattern, IUIAutomationValuePattern, TreeScope_Subtree,
    UIA_AutomationIdPropertyId, UIA_BoundingRectanglePropertyId, UIA_ClassNamePropertyId, UIA_ControlTypePropertyId,
    UIA_E_TIMEOUT, UIA_ExpandCollapsePatternId, UIA_HasKeyboardFocusPropertyId, UIA_HelpTextPropertyId,
    UIA_InvokePatternId, UIA_IsDialogPropertyId, UIA_IsEnabledPropertyId, UIA_IsOffscreenPropertyId,
    UIA_IsPasswordPropertyId, UIA_LabeledByPropertyId, UIA_LegacyIAccessiblePatternId, UIA_NamePropertyId,
    UIA_NativeWindowHandlePropertyId, UIA_PATTERN_ID, UIA_PROPERTY_ID, UIA_ProcessIdPropertyId,
    UIA_SelectionItemIsSelectedPropertyId, UIA_SelectionItemPatternId, UIA_TogglePatternId,
    UIA_ToggleToggleStatePropertyId, UIA_ValuePatternId, UIA_WindowIsModalPropertyId,
};
use windows::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled;
use windows::Win32::UI::WindowsAndMessaging::{
    BM_CLICK, ES_MULTILINE, EnumChildWindows, GA_ROOT, GWL_STYLE, GetAncestor, GetWindowLongPtrW, IsWindow,
    IsWindowVisible, PostMessageW, SMTO_NORMAL, SendMessageTimeoutW, WM_GETTEXT, WM_GETTEXTLENGTH, WM_NULL,
};
use windows::core::{BOOL, BSTR, Interface};

use super::input::{self, SharedTask};
use super::probe;
use crate::uia::{self, Patterns, UiaAct, UiaElement, property};
use crate::winlist;

// The pure module's ids are the SDK's: checked when this compiles for Windows.
const _: () = {
    assert!(UIA_BoundingRectanglePropertyId.0 == property::BOUNDING_RECTANGLE);
    assert!(UIA_ProcessIdPropertyId.0 == property::PROCESS_ID);
    assert!(UIA_ControlTypePropertyId.0 == property::CONTROL_TYPE);
    assert!(UIA_NamePropertyId.0 == property::NAME);
    assert!(UIA_IsEnabledPropertyId.0 == property::IS_ENABLED);
    assert!(UIA_AutomationIdPropertyId.0 == property::AUTOMATION_ID);
    assert!(UIA_HelpTextPropertyId.0 == property::HELP_TEXT);
    assert!(UIA_IsPasswordPropertyId.0 == property::IS_PASSWORD);
    assert!(UIA_ClassNamePropertyId.0 == property::CLASS_NAME);
    assert!(UIA_WindowIsModalPropertyId.0 == property::WINDOW_IS_MODAL);
    assert!(UIA_IsDialogPropertyId.0 == property::IS_DIALOG);
    assert!(UIA_HasKeyboardFocusPropertyId.0 == property::HAS_KEYBOARD_FOCUS);
    assert!(UIA_NativeWindowHandlePropertyId.0 == property::NATIVE_WINDOW_HANDLE);
    assert!(UIA_IsOffscreenPropertyId.0 == property::IS_OFFSCREEN);
    assert!(UIA_ToggleToggleStatePropertyId.0 == property::TOGGLE_STATE);
    assert!(UIA_SelectionItemIsSelectedPropertyId.0 == property::IS_SELECTED);
    assert!(UIA_LabeledByPropertyId.0 == property::LABELED_BY);
    assert!(UIA_E_TIMEOUT as i32 == uia::TIMED_OUT);
};

fn err(what: &'static str) -> impl Fn(windows::core::Error) -> String {
    move |e| format!("uia: {what}: {e}")
}

/// The app did not answer UI Automation within its time limit.
pub(super) fn timed_out(e: &windows::core::Error) -> bool {
    e.code().0 == uia::TIMED_OUT
}

/// The error of an action: one the app did not answer in time may still happen.
pub(super) fn act_error(e: windows::core::Error) -> String {
    if timed_out(&e) {
        uia::NO_ANSWER.into()
    } else {
        err("act")(e)
    }
}

/// This client's UI Automation object, the one place it is made. An older
/// system without IUIAutomation2 keeps Windows' own time limit and focus.
pub(super) fn automation(background: bool) -> windows::core::Result<IUIAutomation> {
    let settings = uia::client_settings(background);
    // SAFETY: COM is initialized (MTA) by win::init; plain setters on our own object.
    unsafe {
        let uia = CoCreateInstance::<_, IUIAutomation>(&CUIAutomation8, None, CLSCTX_INPROC_SERVER)
            .or_else(|_| CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER))?;
        if let Ok(uia2) = uia.cast::<IUIAutomation2>() {
            let _ = uia2.SetConnectionTimeout(settings.timeout_ms);
            let _ = uia2.SetTransactionTimeout(settings.timeout_ms);
            let _ = uia2.SetAutoSetFocus(settings.focus_first);
        }
        Ok(uia)
    }
}

/// A cached property of a pattern; None when the element does not have it.
/// Without the flag Windows answers with a default, which reads as "off".
unsafe fn cached_state<T: for<'a> TryFrom<&'a VARIANT>>(e: &IUIAutomationElement, id: i32) -> Option<T> {
    // SAFETY: a cached read on an element from this thread's UIA client.
    unsafe { e.GetCachedPropertyValueEx(UIA_PROPERTY_ID(id), true) }
        .ok()
        .and_then(|v| T::try_from(&v).ok())
}

/// A cached boolean property; false when it is not cached, not supported or
/// not a boolean.
unsafe fn cached_bool(e: &IUIAutomationElement, id: i32) -> bool {
    // SAFETY: a cached read on an element from this thread's UIA client.
    unsafe { e.GetCachedPropertyValue(UIA_PROPERTY_ID(id)) }
        .ok()
        .and_then(|v| bool::try_from(&v).ok())
        .unwrap_or(false)
}

/// A cached element of the target, as `uia::read_subtree` walks it, with
/// the target's focus window (`input::focus_window`, 0 when unknown).
struct CachedElement(IUIAutomationElement, isize);

impl uia::Cached for CachedElement {
    fn has_focus(&self) -> bool {
        // SAFETY: a cached read on an element from this thread's UIA client.
        let (focus, hwnd) = unsafe {
            (
                self.0.CachedHasKeyboardFocus().map(|b| b.as_bool()).unwrap_or(false),
                self.0.CachedNativeWindowHandle().map(|h| h.0 as isize).unwrap_or(0),
            )
        };
        focus || (self.1 != 0 && hwnd == self.1)
    }

    fn is_offscreen(&self) -> Option<bool> {
        // SAFETY: a cached read on an element from this thread's UIA client.
        unsafe { self.0.CachedIsOffscreen() }.ok().map(|b| b.as_bool())
    }

    fn is_password(&self) -> bool {
        // SAFETY: as above.
        unsafe { self.0.CachedIsPassword() }
            .map(|b| b.as_bool())
            .unwrap_or(true) // unknown: treat as secret
    }

    fn rect(&self) -> [i64; 4] {
        // SAFETY: as above.
        let r = unsafe { self.0.CachedBoundingRectangle() }.unwrap_or_default();
        [
            r.left as i64,
            r.top as i64,
            (r.right - r.left) as i64,
            (r.bottom - r.top) as i64,
        ]
    }

    fn children(&self) -> impl Iterator<Item = Self> {
        // SAFETY: as above; the list is the element's cached children.
        let list = unsafe { self.0.GetCachedChildren() }.ok();
        let n = list.as_ref().and_then(|l| unsafe { l.Length() }.ok()).unwrap_or(0);
        let focus = self.1;
        (0..n).filter_map(move |i| {
            unsafe { list.as_ref()?.GetElement(i) }
                .ok()
                .map(|c| CachedElement(c, focus))
        })
    }
}

pub struct WinAx {
    /// Background mode (#747): focus-stealing UIA actions are refused.
    background: bool,
    uia: IUIAutomation,
    cache: IUIAutomationCacheRequest,
    /// Live elements of the last read, indexed by `UiaElement::handle`.
    store: Vec<IUIAutomationElement>,
    last: Vec<UiaElement>,
    /// The window the task works in, shared with the raw lines.
    task: SharedTask,
    /// The app stopped answering during this read: no more live questions,
    /// each would wait for the whole time limit.
    silent: bool,
    /// The last read left something out: it ended at its bounds
    /// (`uia::Budget`), or the app stopped answering.
    cut_short: bool,
}

impl WinAx {
    pub fn new(background: bool, task: SharedTask) -> Result<WinAx, String> {
        // SAFETY: COM is initialized (MTA) by win::init.
        unsafe {
            let uia = automation(background).map_err(err("CUIAutomation"))?;
            let cache = uia.CreateCacheRequest().map_err(err("cache request"))?;
            for id in property::CACHED {
                cache.AddProperty(UIA_PROPERTY_ID(id)).map_err(err("cache property"))?;
            }
            for id in property::DIALOG.into_iter().chain(property::STATE) {
                // An older system refuses IsDialog: the others still tell a dialog.
                let _ = cache.AddProperty(UIA_PROPERTY_ID(id));
            }
            cache.SetTreeScope(TreeScope_Subtree).map_err(err("tree scope"))?;
            cache
                .SetTreeFilter(&uia.ControlViewCondition().map_err(err("control view"))?)
                .map_err(err("tree filter"))?;
            Ok(WinAx {
                background,
                uia,
                cache,
                store: Vec::new(),
                last: Vec::new(),
                task,
                silent: false,
                cut_short: false,
            })
        }
    }

    /// One cached element to the pure struct; its value read only when allowed.
    fn read(&mut self, e: &CachedElement, under_password: bool) -> UiaElement {
        let (is_password, rect) = (uia::Cached::is_password(e), uia::Cached::rect(e));
        let e = &e.0;
        // SAFETY: cached reads on an element from this thread's UIA client.
        unsafe {
            let control_type = e.CachedControlType().map(|c| c.0).unwrap_or(0); // unknown: "group", never listed as a control
            let mut out = UiaElement {
                handle: self.store.len(),
                control_type,
                name: e.CachedName().map(|s| s.to_string()).unwrap_or_default(),
                automation_id: e.CachedAutomationId().map(|s| s.to_string()).unwrap_or_default(),
                help_text: e.CachedHelpText().map(|s| s.to_string()).unwrap_or_default(),
                is_enabled: e.CachedIsEnabled().map(|b| b.as_bool()).unwrap_or(false),
                is_password,
                has_keyboard_focus: e.CachedHasKeyboardFocus().map(|b| b.as_bool()).unwrap_or(false),
                native_window: e.CachedNativeWindowHandle().map(|h| h.0 as isize).unwrap_or(0),
                process_id: e.CachedProcessId().unwrap_or(0) as u32,
                class_name: e.CachedClassName().map(|s| s.to_string()).unwrap_or_default(),
                is_dialog: cached_bool(e, property::IS_DIALOG),
                is_modal: cached_bool(e, property::WINDOW_IS_MODAL),
                toggle: cached_state(e, property::TOGGLE_STATE),
                selected: cached_state(e, property::IS_SELECTED),
                // Screen rect for now; mapped to frame pixels by `tree`.
                rect,
                ..Default::default()
            };
            self.store.push(e.clone());
            if uia::reads_label(control_type, is_password, under_password)
                && let Ok(label) = e.CachedLabeledBy()
            {
                let mut name = label.CachedName().unwrap_or_default();
                if name.is_empty() && !self.silent {
                    // The label may come without a cache of its own.
                    name = self.heard(label.CurrentName()).unwrap_or_default();
                }
                out.labeled_by = name.to_string();
            }
            if uia::reads_value(control_type, is_password, under_password) && !self.silent {
                let value = e
                    .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                    .and_then(|p| p.CurrentValue());
                out.value = self.heard(value).map(|v| uia::clip_value(&v.to_string()));
            }
            out
        }
    }

    /// The answer to a live question; one that timed out ends such questions
    /// for this read.
    fn heard<T>(&mut self, answer: windows::core::Result<T>) -> Option<T> {
        self.silent |= answer.as_ref().is_err_and(timed_out);
        answer.ok()
    }
}

const EM_SETSEL: u32 = 0x00B1;
const EM_REPLACESEL: u32 = 0x00C2;

/// The patterns a live element supports; an error only when the app did not
/// answer, which is not the same as "not supported".
pub(super) fn patterns(e: &IUIAutomationElement) -> Result<Patterns, String> {
    fn told<T>(answer: windows::core::Result<T>) -> Result<Option<T>, String> {
        match answer {
            Err(e) if timed_out(&e) => Err(uia::NOTHING_DONE.into()),
            answer => Ok(answer.ok()),
        }
    }
    let has = |id: UIA_PATTERN_ID| {
        // SAFETY: a pattern query on a live element; null or an error means "not supported".
        told(unsafe { e.GetCurrentPattern(id) }).map(|p| p.is_some())
    };
    Ok(Patterns {
        invoke: has(UIA_InvokePatternId)?,
        toggle: has(UIA_TogglePatternId)?,
        selection_item: has(UIA_SelectionItemPatternId)?,
        expand_collapse: has(UIA_ExpandCollapsePatternId)?,
        value: has(UIA_ValuePatternId)?,
        // SAFETY: as above.
        default_action: told(unsafe {
            e.GetCurrentPatternAs::<IUIAutomationLegacyIAccessiblePattern>(UIA_LegacyIAccessiblePatternId)
                .and_then(|p| p.CurrentDefaultAction())
        })?
        .is_some_and(|a| !a.is_empty()),
    })
}

/// Do one chosen action on a live element of the bound target.
pub(super) fn perform(live: &IUIAutomationElement, act: &UiaAct) -> Result<(), String> {
    // SAFETY: pattern calls on a live element; the caller checked whose it is.
    unsafe {
        match act {
            UiaAct::Invoke => live
                .GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)
                .and_then(|p| p.Invoke()),
            UiaAct::Toggle => live
                .GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId)
                .and_then(|p| p.Toggle()),
            UiaAct::Select => live
                .GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId)
                .and_then(|p| p.Select()),
            UiaAct::Expand => live
                .GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(UIA_ExpandCollapsePatternId)
                .and_then(|p| p.Expand()),
            UiaAct::Collapse => live
                .GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(UIA_ExpandCollapsePatternId)
                .and_then(|p| p.Collapse()),
            UiaAct::DefaultAction => live
                .GetCurrentPatternAs::<IUIAutomationLegacyIAccessiblePattern>(UIA_LegacyIAccessiblePatternId)
                .and_then(|p| p.DoDefaultAction()),
            UiaAct::Focus => live.SetFocus(),
            UiaAct::SetValue(v) => live
                .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                .and_then(|p| p.SetValue(&BSTR::from(v.as_str()))),
        }
    }
    .map_err(act_error)
}

/// The window an element is, when it is one of the target's.
fn window_of(live: &IUIAutomationElement, target: TargetBinding) -> Option<HWND> {
    // SAFETY: a property read on a live element.
    let h = unsafe { live.CurrentNativeWindowHandle() }
        .ok()
        .filter(|h| !h.is_invalid())?;
    (probe::pid_of(h) == target.pid).then_some(h)
}

/// The window is on, and so is the one it sits in: Windows switches a window
/// off while a dialog of its own is open.
fn is_on(h: HWND) -> bool {
    // SAFETY: plain queries; a stale handle is off.
    unsafe { IsWindowEnabled(h).as_bool() && IsWindowEnabled(GetAncestor(h, GA_ROOT)).as_bool() }
}

/// Ask a window something and wait for the answer, no longer than UI
/// Automation does. None: no answer in time, or the window is gone.
/// `lparam` is a number, or points into memory that outlives the call.
fn ask(h: HWND, msg: u32, wparam: usize, lparam: isize) -> Option<usize> {
    let mut answer = 0;
    // SAFETY: Windows copies the text of these messages between the programs.
    let sent = unsafe {
        SendMessageTimeoutW(
            h,
            msg,
            WPARAM(wparam),
            LPARAM(lparam),
            SMTO_NORMAL,
            uia::TIMEOUT_MS,
            Some(&mut answer),
        )
    };
    (sent.0 != 0).then_some(answer)
}

/// Press a Windows Forms button with a posted click (`uia::is_forms_button`
/// says why). None: not one, or it is off or behind a dialog; UI Automation
/// then presses or refuses it, the message would press it all the same.
fn click_forms_button(live: &IUIAutomationElement, target: TargetBinding) -> Option<Result<(), String>> {
    let h = window_of(live, target)?;
    if !uia::is_forms_button(&probe::class_name(h)) || !is_on(h) {
        return None;
    }
    // SAFETY: a message without pointers to a window of the target.
    if let Err(e) = unsafe { PostMessageW(Some(h), BM_CLICK, WPARAM(0), LPARAM(0)) } {
        return Some(Err(act_error(e)));
    }
    // Until the app answers again, so the next picture shows what the click
    // did; an open dialog answers at once. Twice: a busy app answers the
    // first before it gets to the click.
    for _ in 0..2 {
        std::thread::sleep(std::time::Duration::from_millis(30));
        // A button that is gone is fine: the click closed its window.
        // SAFETY: a plain query.
        if ask(h, WM_NULL, 0, 0).is_none() && unsafe { IsWindow(Some(h)) }.as_bool() {
            return Some(Err(uia::NO_ANSWER.into()));
        }
    }
    Some(Ok(()))
}

/// A classic edit box that can be seen and typed into, never a password box.
fn is_edit(h: HWND) -> bool {
    // SAFETY: plain queries; a stale handle fails harmlessly.
    let (style, visible) = unsafe { (GetWindowLongPtrW(h, GWL_STYLE) as u32, IsWindowVisible(h).as_bool()) };
    visible && uia::is_classic_edit(&probe::class_name(h)) && style & (winlist::ES_PASSWORD | winlist::ES_READONLY) == 0
}

/// The classic edit box behind a field, or the one text box in an editable
/// drop-down or a number box.
fn edit_box(live: &IUIAutomationElement, target: TargetBinding) -> Option<HWND> {
    unsafe extern "system" fn collect(h: HWND, lparam: LPARAM) -> BOOL {
        // SAFETY: lparam is the &mut Vec<HWND> passed to EnumChildWindows below.
        unsafe { &mut *(lparam.0 as *mut Vec<HWND>) }.push(h);
        BOOL(1)
    }
    let h = window_of(live, target)?;
    if is_edit(h) {
        return Some(h);
    }
    let mut inside: Vec<HWND> = Vec::new();
    // SAFETY: the callback only pushes into `inside`, which outlives the call.
    let _ = unsafe { EnumChildWindows(Some(h), Some(collect), LPARAM(&mut inside as *mut Vec<HWND> as isize)) };
    inside.retain(|h| is_edit(*h) && probe::pid_of(*h) == target.pid);
    match inside[..] {
        [one] => Some(one),
        _ => None,
    }
}

/// Put text into a classic edit box behind the text in it, the way typing
/// does, so its program hears of it, and read back what the box shows. None:
/// left to ValuePattern (line breaks in a box with one line).
fn type_into_edit(h: HWND, text: &str) -> Option<Result<(), String>> {
    // SAFETY: a plain query.
    let style = unsafe { GetWindowLongPtrW(h, GWL_STYLE) as u32 };
    let text = uia::edit_text(text, style & ES_MULTILINE as u32 != 0)?;
    if !is_on(h) {
        return Some(Err("element_disabled".into()));
    }
    let shown = || {
        let mut buf = vec![0u16; ask(h, WM_GETTEXTLENGTH, 0, 0)? + 1];
        let n = ask(h, WM_GETTEXT, buf.len(), buf.as_mut_ptr() as isize)?;
        Some(String::from_utf16_lossy(&buf[..n.min(buf.len())]))
    };
    let Some(before) = shown() else {
        return Some(Err(uia::NOTHING_DONE.into()));
    };
    let end = before.encode_utf16().count();
    if ask(h, EM_SETSEL, end, end as isize).is_none() {
        return Some(Err(uia::NOTHING_DONE.into()));
    }
    let units: Vec<u16> = text.encode_utf16().chain([0]).collect();
    if ask(h, EM_REPLACESEL, 1, units.as_ptr() as isize).is_none() {
        return Some(Err(uia::NO_ANSWER.into()));
    }
    Some(match shown() {
        Some(after) => uia::took_text(&before, &text, &after),
        None => Err(uia::NO_ANSWER.into()),
    })
}

fn map_rects(e: &mut UiaElement, region: [f64; 4], frame: [u32; 2]) {
    let r = e.rect;
    e.rect = uia::frame_rect([r[0] as f64, r[1] as f64, r[2] as f64, r[3] as f64], region, frame);
    for c in &mut e.children {
        map_rects(c, region, frame);
    }
}

impl Accessibility for WinAx {
    fn tree(&mut self, target: TargetBinding, region: [f64; 4], frame: [u32; 2]) -> Result<Vec<AxNode>, String> {
        self.store.clear();
        self.last.clear();
        self.silent = false;
        if probe::start_time(target.pid) != Some(target.start_time) {
            return Err("uia: the target app exited".into());
        }
        // Only the target's own top-level windows: no other process is read.
        // File Explorer's desktop and taskbars are left out (winlist::ax_windows).
        let mut budget = uia::Budget::default();
        let mut unread = false;
        // Keys in Background go to the target's focus window even while
        // another app is in front (UIA then reports no keyboard focus).
        let focus = input::focus_window(target, &input::task(&self.task))
            .map(|h| h.0 as isize)
            .unwrap_or(0);
        let windows = probe::windows();
        let order = winlist::paint_order(&windows, target);
        let classes: Vec<(isize, String)> = order
            .iter()
            .rev()
            .map(|(hwnd, _)| (*hwnd, probe::class_name(probe::hwnd(*hwnd))))
            .collect();
        let classes: Vec<(isize, &str)> = classes.iter().map(|(h, c)| (*h, c.as_str())).collect();
        for hwnd in winlist::ax_windows(&classes) {
            // A Store app is read from its CoreWindow: the frame around it
            // belongs to the frame host, and to_ax drops other processes' nodes.
            let (pid, root) = probe::owner_of(probe::hwnd(hwnd));
            if pid != target.pid {
                continue; // changed owner between the list and the read
            }
            // SAFETY: a window of the target, checked just above.
            let root = match unsafe { self.uia.ElementFromHandleBuildCache(probe::hwnd(root), &self.cache) } {
                Ok(r) => r,
                // SAFETY: a plain query.
                Err(e) if uia::counts_as_unread(e.code().0, unsafe { IsWindow(Some(probe::hwnd(root))) }.as_bool()) => {
                    let at = order.iter().find(|(h, _)| *h == hwnd).map_or([0.0; 4], |(_, r)| *r);
                    let mut e = uia::unread_window(hwnd, pid, at.map(|v| v.round() as i64));
                    map_rects(&mut e, region, frame);
                    self.last.push(e);
                    unread = true;
                    continue;
                }
                Err(_) => continue, // closed between the list and the read
            };
            let mut read = |e: &CachedElement, under_password| self.read(e, under_password);
            let root = CachedElement(root, focus);
            if let Some(mut e) = uia::read_subtree(&root, false, 0, None, &mut budget, &mut read) {
                map_rects(&mut e, region, frame);
                e.top_window = hwnd;
                self.last.push(e);
            }
        }
        self.cut_short = budget.cut_short() || self.silent || unread;
        for e in &mut self.last {
            uia::mark_focus_window(e, focus);
        }
        let start = probe::memo_start_time();
        Ok(self.last.iter().map(|e| uia::to_ax(e, &start)).collect())
    }

    fn cut_short(&self) -> bool {
        self.cut_short
    }

    fn act(&mut self, target: TargetBinding, element: &AxElement, action: &AxAction) -> Result<&'static str, String> {
        if let Some(why) = super::desk::away() {
            return Err(crate::desk::refusal(why));
        }
        crate::elevated::check(probe::outranked(target.pid), probe::front_outranked())?;
        let start = probe::memo_start_time();
        // One window's tree at a time: which window it is in tells where the
        // next keys go.
        let (top, found) = self
            .last
            .iter()
            .find_map(|root| {
                uia::locate(std::slice::from_ref(root), element, &start, target).map(|e| (root.top_window, e))
            })
            .ok_or("stale_target")?;
        let live = self.store.get(found.handle).ok_or("stale_target")?.clone();
        // Only what `plan_act` asks for, never a copy of what is under it.
        let e = UiaElement {
            control_type: found.control_type,
            is_password: found.is_password,
            patterns: patterns(&live)?,
            ..Default::default()
        };
        // The current text, to append to (never read for a password field:
        // plan_act refuses those before anything is read or written).
        let current = if matches!(action, AxAction::Insert(_)) && !e.is_password {
            // SAFETY: ValuePattern on a live, non-password element of the target.
            unsafe {
                let p = live
                    .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                    .ok();
                if let Some(p) = &p
                    && p.CurrentIsReadOnly().map(|b| b.as_bool()).unwrap_or(true)
                {
                    return Err("bad_command: the field is read-only".into());
                }
                p.and_then(|p| p.CurrentValue().ok()).map(|v| v.to_string())
            }
        } else {
            None
        };
        let act = uia::plan_act(&e, action, current.as_deref(), self.background)?;
        let known = input::windows_of(target);
        let by_message = match (&act, action) {
            (UiaAct::Invoke | UiaAct::DefaultAction, _) => click_forms_button(&live, target),
            (UiaAct::SetValue(_), AxAction::Insert(text)) => edit_box(&live, target).and_then(|h| {
                if !self.background {
                    // As UI Automation does before it sets a value: the next
                    // keys are meant for this box.
                    // SAFETY: a live element of the target.
                    let _ = unsafe { live.SetFocus() };
                }
                type_into_edit(h, text)
            }),
            _ => None,
        };
        let done = by_message.unwrap_or_else(|| perform(&live, &act));
        if done.as_ref().is_err_and(|e| !may_have_worked(e)) {
            return done.map(|()| act.via());
        }
        // Also when it may have happened: the next keys go where it left them.
        let mut task = input::task(&self.task);
        task.acted(input::main_window(top), known);
        task.moving = true;
        done.map(|()| act.via())
    }
}
