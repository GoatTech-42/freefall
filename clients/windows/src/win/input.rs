//! Input. Background mode: window messages posted to the bound target only
//! (the window under the point, or the target's focused window), checked
//! against the target's pid and start time; the pointer never moves. Where the
//! app ignores mouse messages, the control at the point (`at_point`). A plain
//! text line that did not reach a document of a target behind another window
//! is written to that same control with a non-activating `EM_REPLACESEL`
//! message instead (public #3454), never activating the foreground window and
//! never into a password field.
//! Drive mode: SendInput records tagged with EVENT_TAG in dwExtraInfo,
//! refused while the user holds a modifier (keys the agent holds aside), kept
//! on the target's window in Private mode; what the agent holds is tracked
//! and released (`keys::drive`, `Input::release_all`).

use std::mem::ManuallyDrop;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use freefall_client_core::backend::{Input, TypedCheck};
use freefall_client_core::plan::{Held, PlannedEvent};
use freefall_client_core::privacy::TargetBinding;
use freefall_client_core::protocol::Mode;
use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT, VARIANT_TRUE, WPARAM};
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::System::Variant::{VARIANT, VARIANT_0, VARIANT_0_0, VARIANT_0_0_0, VT_BOOL};
use windows::Win32::UI::Accessibility::{
    IUIAutomation, IUIAutomationElement, IUIAutomationTextPattern, IUIAutomationValuePattern, TreeScope_Subtree,
    UIA_HasKeyboardFocusPropertyId, UIA_IsPasswordPropertyId, UIA_TextPatternId, UIA_ValuePatternId,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyboardLayout, HKL, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, IsWindowEnabled,
    KEYBD_EVENT_FLAGS, KEYBDINPUT, MAPVK_VK_TO_VSC, MOUSE_EVENT_FLAGS, MOUSEINPUT, MapVirtualKeyW, SendInput,
    VIRTUAL_KEY, VkKeyScanExW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CS_DBLCLKS, CWP_SKIPINVISIBLE, CWP_SKIPTRANSPARENT, ChildWindowFromPointEx, ES_MULTILINE, EnumChildWindows,
    GA_PARENT, GA_ROOT, GA_ROOTOWNER, GCL_STYLE, GUITHREADINFO, GWL_EXSTYLE, GWL_STYLE, GetAncestor, GetClassLongW,
    GetClassNameW, GetCursorPos, GetForegroundWindow, GetGUIThreadInfo, GetSystemMetrics, GetWindowLongPtrW,
    GetWindowRect, GetWindowThreadProcessId, IsChild, IsHungAppWindow, IsWindow, IsWindowVisible, PostMessageW,
    RealGetWindowClassW, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_SWAPBUTTON, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
    SMTO_ABORTIFHUNG, SMTO_NORMAL, SendMessageTimeoutW, WM_NULL, WS_EX_LAYERED, WS_EX_TRANSPARENT, WindowFromPoint,
};
use windows::core::BOOL;

use super::{at_point, monitor, probe};
use crate::background::{self, Answer, Msg, TaskWindow};
use crate::elevated;
use crate::keys::{self, EXTRA_INFO, Record};
use crate::layout::{self, FrameLayouts};
use crate::surface::{self, Gesture};
use crate::winlist;

const MAX_ANCESTOR_DEPTH: usize = 40;
/// How long after a Start-key line the next typing may still see Start come
/// forward (`TypingWatch::after_start_key`). The brain holds the next key
/// line at most 1.5 s, and a planner may wait a little longer.
const START_KEY_FRESH: Duration = Duration::from_secs(5);

/// The window the task works in, shared with the element actions (`WinAx`).
pub type SharedTask = Arc<Mutex<TaskWindow>>;

pub(super) fn task(shared: &SharedTask) -> MutexGuard<'_, TaskWindow> {
    // One thread runs the session; a poisoned lock holds plain numbers.
    shared.lock().unwrap_or_else(|e| e.into_inner())
}

/// Holds what the agent holds down in drive mode (so the modifier guard skips
/// it and `release_all` lets go), plus lazy UIA and last-clicked state for
/// background typing (public #1155).
#[derive(Default)]
pub struct WinInput {
    /// The left and right button were swapped for the last drive batch.
    swapped: bool,
    task: SharedTask,
    /// Keys posted down in Background mode: a `SendInput` up cannot undo those.
    posted: background::Posted,
    /// The window that took a Return or Tab as the last key of a line: the
    /// next line's keys wait until it is done with it.
    moved_on: Option<isize>,
    /// The last drive batch ended with a Return or Tab: focus may still move.
    drive_moved: bool,
    /// The user said yes to the next line (`Input::allow_secure`).
    allow_secure: bool,
    /// Whether the last drive post may still bring a window forward (#939).
    moving: keys::Moving,
    held: Held,
    /// The layout the keys in `held` went down with (public #1561).
    held_layout: keys::HeldLayout<HKL>,
    uia: Option<IUIAutomation>,
    last_clicked: Option<(TargetBinding, isize)>,
    /// When the last drive batch was a Start-key line (`keys::is_start_key`);
    /// any later batch that is not only pauses clears it.
    start_key_at: Option<Instant>,
    /// The read-back of the text the last post typed (`Input::take_typed_check`).
    typed_check: Option<TypedCheck>,
    /// Full-screen Drive: the windows on screen when each mapped frame went
    /// out (`Input::frame_sent`, `Input::check_frame`).
    frame_layouts: FrameLayouts,
}

fn err(what: &'static str) -> impl Fn(windows::core::Error) -> String {
    move |e| format!("input: {what}: {e}")
}

/// The window is the bound instance's (same pid, same start time).
fn owned_by(h: HWND, target: TargetBinding) -> bool {
    !h.0.is_null() && probe::pid_of(h) == target.pid && probe::start_time(target.pid) == Some(target.start_time)
}

/// As `owned_by`, and for real input also the frame and title bar around a
/// Store app, which the frame host draws (`background::is_targets`).
fn takes_input(h: HWND, target: TargetBinding) -> bool {
    if h.0.is_null() || probe::start_time(target.pid) != Some(target.start_time) {
        return false;
    }
    background::is_targets(target.pid, probe::pid_of(h), || {
        // SAFETY: a plain query; a stale handle gives null, which has no process.
        let root = unsafe { GetAncestor(h, GA_ROOT) };
        (probe::pid_of(root), probe::owner_of(root).0)
    })
}

/// The main window `h` belongs to: a control's or a dialog's, 0 when it is gone.
pub(super) fn main_window(h: isize) -> isize {
    // SAFETY: a plain query; a stale handle gives null.
    unsafe { GetAncestor(probe::hwnd(h), GA_ROOTOWNER) }.0 as isize
}

/// The target's visible windows now, for `TaskWindow::acted`.
pub(super) fn windows_of(target: TargetBinding) -> Vec<isize> {
    let ours = probe::windows().into_iter().filter(|(_, w)| w.owner == target);
    ours.map(|(h, _)| h).collect()
}

/// The focus, the caret's window and the active window of `h`'s thread; none
/// when that thread has no answer.
fn thread_windows(h: HWND) -> [HWND; 3] {
    let mut gui = GUITHREADINFO {
        cbSize: size_of::<GUITHREADINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: plain queries into our own struct; both fail for a stale handle.
    match unsafe { GetGUIThreadInfo(GetWindowThreadProcessId(h, None), &mut gui) } {
        Ok(()) => [gui.hwndFocus, gui.hwndCaret, gui.hwndActive],
        Err(_) => [HWND::default(); 3],
    }
}

/// Where keys go in Background: the window and what its thread says has the
/// keyboard there.
struct KeyWindow {
    top: HWND,
    thread: [HWND; 3],
    /// The thread's keyboard is in another window of the app: `thread` is empty.
    elsewhere: bool,
}

fn key_window(target: TargetBinding, task: &TaskWindow) -> Result<KeyWindow, String> {
    let windows = probe::windows();
    // File Explorer: its folder window, not the taskbar on top (public #3285).
    let shared = winlist::shared_windows(winlist::paint_order(&windows, target), |hwnd| {
        probe::class_name(probe::hwnd(hwnd))
    });
    let shared: Vec<(isize, isize)> = shared.iter().map(|(h, _)| (*h, main_window(*h))).collect();
    // A Store app's input thread is its CoreWindow's, not the frame host's.
    let input = |h: isize| probe::hwnd(probe::owner_of(probe::hwnd(h)).1);
    let active = |h: isize| thread_windows(input(h))[2] == input(h);
    let window = task.for_keys(&shared, &active).ok_or("off_target_window")?;
    let top = input(window);
    let mut thread = thread_windows(top);
    let elsewhere = [thread[0], thread[1]]
        .iter()
        .any(|h| !h.0.is_null() && task.elsewhere(&shared, main_window(window), main_window(h.0 as isize)));
    if elsewhere {
        thread = [HWND::default(); 3];
    }
    Ok(KeyWindow { top, thread, elsewhere })
}

/// The bound instance owns the foreground window (for a Store app, its frame).
fn in_front(target: TargetBinding) -> bool {
    // SAFETY: GetForegroundWindow takes no arguments; the result is checked.
    takes_input(unsafe { GetForegroundWindow() }, target)
}

fn class_name(h: HWND) -> String {
    let mut buf = [0u16; 256];
    // SAFETY: valid out buffer; stale handles return 0.
    let n = unsafe { GetClassNameW(h, &mut buf) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

/// The class a window was made from: `Edit` for a WinForms
/// (`WindowsForms10.EDIT...`) or VCL (`TEdit`) edit, whose own class is not.
fn real_class_name(h: HWND) -> String {
    let mut buf = [0u16; 256];
    // SAFETY: valid out buffer; stale handles return 0.
    let n = unsafe { RealGetWindowClassW(h, &mut buf) } as usize;
    String::from_utf16_lossy(&buf[..n.min(buf.len())])
}

/// An `Edit` or `RichEdit*` control by its own class or the one it was made
/// from, so its `ES_*` style bits mean what they say.
fn is_text_control(h: HWND) -> bool {
    winlist::is_text_control_class(&class_name(h)) || winlist::is_text_control_class(&real_class_name(h))
}

/// A box that takes typed text: those, and a Scintilla editor (Notepad++),
/// whose style bits mean something else.
fn is_text_box(h: HWND) -> bool {
    is_text_control(h) || class_name(h) == "Scintilla"
}

/// A box that holds one line, by its own style.
fn is_single_line(h: HWND) -> bool {
    is_text_control(h) && edit_style(h) & ES_MULTILINE as u32 == 0
}

fn edit_style(h: HWND) -> u32 {
    // SAFETY: plain style query; stale handles return 0.
    unsafe { GetWindowLongPtrW(h, GWL_STYLE) as u32 }
}

/// `ES_PASSWORD` on an edit of any class (`Edit`, WinForms, VCL, RichEdit).
pub(super) fn is_password_style(h: HWND) -> bool {
    // The style first: it is the quicker question, asked of every child window.
    edit_style(h) & winlist::ES_PASSWORD != 0 && is_text_control(h)
}

/// A boolean `true` for UI Automation. It owns nothing, so it needs no clear.
pub(super) fn variant_true() -> VARIANT {
    VARIANT {
        Anonymous: VARIANT_0 {
            Anonymous: ManuallyDrop::new(VARIANT_0_0 {
                vt: VT_BOOL,
                Anonymous: VARIANT_0_0_0 { boolVal: VARIANT_TRUE },
                ..Default::default()
            }),
        },
    }
}

/// Whether UI Automation reports a password field at `h` or anywhere inside
/// it, for every class. Fails closed: true when UIA is missing or the answer
/// cannot be read (public #1155 review).
fn uia_holds_password(uia: Option<&IUIAutomation>, h: HWND) -> bool {
    let Some(uia) = uia else {
        return true;
    };
    // SAFETY: a read-only UIA query on a window of the target.
    match unsafe { uia.ElementFromHandle(h) } {
        Ok(el) => holds_password(uia, &el),
        Err(_) => true,
    }
}

/// `el` is a password field, or one is inside it; true when that cannot be read.
fn holds_password(uia: &IUIAutomation, el: &IUIAutomationElement) -> bool {
    // SAFETY: read-only UIA queries on an element of the target.
    unsafe {
        if el.CurrentIsPassword().map(|b| b.as_bool()).unwrap_or(true) {
            return true;
        }
        let Ok(cond) = uia.CreatePropertyCondition(UIA_IsPasswordPropertyId, &variant_true()) else {
            return true;
        };
        match el.FindFirst(TreeScope_Subtree, &cond) {
            Ok(_) => true,
            // No match is an error with a null result in windows-rs.
            Err(e) => e.code().is_err(),
        }
    }
}

/// The window itself is a password field, or that cannot be read.
fn is_password_window(uia: Option<&IUIAutomation>, h: HWND) -> bool {
    // SAFETY: read-only UIA queries on a window of the target.
    is_password_style(h)
        || uia
            .and_then(|uia| unsafe { uia.ElementFromHandle(h).ok()?.CurrentIsPassword().ok() })
            .is_none_or(|b| b.as_bool())
}

/// The control with the keyboard in `h` is or may be a password field: the one
/// UI Automation says has it, else anything in `h`. Fails closed.
fn focus_may_be_password(uia: Option<&IUIAutomation>, h: HWND) -> bool {
    let Some(uia) = uia else {
        return true;
    };
    // SAFETY: read-only UIA queries on a window of the target.
    unsafe {
        let Ok(window) = uia.ElementFromHandle(h) else {
            return true;
        };
        let Ok(cond) = uia.CreatePropertyCondition(UIA_HasKeyboardFocusPropertyId, &variant_true()) else {
            return true;
        };
        match window.FindFirst(TreeScope_Subtree, &cond) {
            Ok(el) => is_password_or_inside(uia, &el),
            Err(e) if e.code().is_err() => true,
            Err(_) => holds_password(uia, &window), // it names none
        }
    }
}

/// Drive: the control with the keyboard is or may be a password field.
fn real_focus_may_be_password(uia: Option<&IUIAutomation>) -> bool {
    let Some(uia) = uia else {
        return true;
    };
    // SAFETY: a read-only UIA query.
    match unsafe { uia.GetFocusedElement() } {
        Ok(el) => is_password_or_inside(uia, &el),
        Err(e) => e.code().is_err(), // no error: nothing has it
    }
}

/// `el` is a password field, is in one or holds one, or that cannot be read. A
/// page that only says it has the keyboard itself may have it in any field.
fn is_password_or_inside(uia: &IUIAutomation, el: &IUIAutomationElement) -> bool {
    // SAFETY: a read-only UIA query on a live element.
    let Ok(pid) = (unsafe { el.CurrentProcessId() }) else {
        return true;
    };
    is_password_or_under(uia, el, pid as u32) || holds_password(uia, el)
}

/// Password, or possibly password, by style or by UI Automation.
fn may_be_password(uia: Option<&IUIAutomation>, h: HWND) -> bool {
    is_password_style(h) || uia_holds_password(uia, h)
}

unsafe extern "system" fn collect_child(h: HWND, lparam: LPARAM) -> BOOL {
    // SAFETY: lparam is &mut Vec<HWND> passed by child_windows below.
    let out = unsafe { &mut *(lparam.0 as *mut Vec<HWND>) };
    out.push(h);
    BOOL(1)
}

/// The windows on screen now, for the full-screen Drive check that a pointer
/// line still lands where it did on its frame (`layout`). Win32 reads only:
/// EnumWindows, EnumChildWindows, IsWindowVisible, GetAncestor, GetWindowRect
/// and window styles never send a message to the window's thread, so a hung
/// app cannot stall it, and no UI Automation call is made.
fn layout_now() -> layout::Layout {
    let mut tops = Vec::new();
    let mut children = Vec::new();
    for raw in probe::raw_windows().into_iter().filter(|w| w.on_screen()) {
        let h = probe::hwnd(raw.hwnd);
        // SAFETY: a plain style read; a stale handle gives 0.
        let ex = unsafe { GetWindowLongPtrW(h, GWL_EXSTYLE) } as u32;
        let click_through = ex & WS_EX_LAYERED.0 != 0 && ex & WS_EX_TRANSPARENT.0 != 0;
        tops.push(layout::Win {
            hwnd: raw.hwnd,
            parent: 0,
            pid: raw.pid,
            rect: raw.bounds,
            click_through,
        });
        if click_through || children.len() > layout::MAX_CHILDREN {
            continue;
        }
        let mut hwnds: Vec<HWND> = Vec::new();
        // SAFETY: the callback pushes into hwnds, which outlives the call.
        let _ = unsafe {
            EnumChildWindows(
                Some(h),
                Some(collect_child),
                LPARAM(&mut hwnds as *mut Vec<HWND> as isize),
            )
        };
        for c in hwnds {
            // SAFETY: read-only queries; a stale handle fails harmlessly and
            // is left out (not visible, or no rect).
            let (visible, parent, rect) = unsafe {
                let mut r = RECT::default();
                let rect = GetWindowRect(c, &mut r)
                    .is_ok()
                    .then_some([r.left, r.top, r.right, r.bottom]);
                (IsWindowVisible(c).as_bool(), GetAncestor(c, GA_PARENT), rect)
            };
            if let (true, Some(rect)) = (visible, rect) {
                children.push(layout::Win {
                    hwnd: c.0 as isize,
                    parent: parent.0 as isize,
                    pid: probe::pid_of(c),
                    rect,
                    click_through: false,
                });
            }
        }
    }
    layout::Layout::new(tops, children)
}

/// The target's child windows for the key target. The password state is read
/// (fail closed) for every window the chooser can pick or that sits in the
/// clicked one; any other is marked as one, so it is never picked.
fn child_windows(
    uia: Option<&IUIAutomation>,
    top: HWND,
    target: TargetBinding,
    clicked: Option<isize>,
) -> Vec<winlist::ChildWindow> {
    let mut hwnds: Vec<HWND> = Vec::new();
    // SAFETY: callback pushes into hwnds which outlives the call.
    let _ = unsafe {
        EnumChildWindows(
            Some(top),
            Some(collect_child),
            LPARAM(&mut hwnds as *mut Vec<HWND> as isize),
        )
    };
    let clicked_hwnd = clicked.map(probe::hwnd);
    hwnds
        .into_iter()
        .filter(|&c| owned_by(c, target))
        .map(|c| {
            let text_control = is_text_box(c);
            // Another control's style bits mean something else.
            let style = if is_text_control(c) { edit_style(c) } else { 0 };
            // SAFETY: plain read-only queries on an owned child window.
            let (visible, enabled, rect, under_clicked) = unsafe {
                let mut r = RECT::default();
                let has_rect = GetWindowRect(c, &mut r).is_ok();
                let under = clicked_hwnd.is_some_and(|ch| ch == c || IsChild(ch, c).as_bool());
                (
                    IsWindowVisible(c).as_bool(),
                    IsWindowEnabled(c).as_bool(),
                    if has_rect { r } else { RECT::default() },
                    under,
                )
            };
            let password = if text_control || under_clicked {
                (text_control && (style & winlist::ES_PASSWORD) != 0) || uia_holds_password(uia, c)
            } else {
                true
            };
            winlist::ChildWindow {
                hwnd: c.0 as isize,
                text_control,
                visible,
                enabled,
                has_area: rect.right > rect.left && rect.bottom > rect.top,
                password,
                read_only: text_control && (style & winlist::ES_READONLY) != 0,
                under_clicked,
            }
        })
        .collect()
}

/// The target's focus window as main defines it (thread focus, then caret,
/// then active, then the window the keys go to (`TaskWindow::for_keys`), each
/// the target's). The
/// accessibility tree marks it as focused, so the gate asks before typing
/// into a password field there. `key_target` goes further only when focus
/// and caret are null, and never to a window that is, holds or may be a
/// password field.
pub(super) fn focus_window(target: TargetBinding, task: &TaskWindow) -> Result<HWND, String> {
    let to = key_window(target, task)?;
    let candidates = to.thread.map(|h| h.0 as isize);
    let h = probe::hwnd(winlist::first_window(&candidates, to.top.0 as isize));
    if !owned_by(h, target) {
        return Err("off_target_window".into());
    }
    Ok(h)
}

/// Target window for background keys/chars: thread focus or caret first (each
/// must be the target's; focus, caret or active in another process refuses
/// the line, as `focus_window` does), then the last clicked text control, a
/// unique visible writable text child (`RichEditD2DPT`, `Edit`) so outer
/// shells like Windows 11 Notepad never swallow `WM_CHAR`, then main's
/// fallback. A window picked beyond focus and caret is checked again for a
/// password field just before use (fail closed).
fn key_target(
    uia: Option<&IUIAutomation>,
    target: TargetBinding,
    task: &TaskWindow,
    last_clicked: Option<(TargetBinding, isize)>,
) -> Result<winlist::KeyTarget, String> {
    let KeyWindow { top, thread, elsewhere } = key_window(target, task)?;
    // SAFETY: plain queries on a window of the target.
    unsafe {
        let [focus, caret, active] = thread.map(|h| (h.0 as isize, !h.0.is_null() && owned_by(h, target)));
        let thread = winlist::ThreadFocus { focus, caret, active };
        let last_click = match last_clicked.filter(|(b, _)| *b == target) {
            None => winlist::LastClick::None,
            Some((_, raw)) => {
                let h = probe::hwnd(raw);
                if IsWindow(Some(h)).as_bool() && owned_by(h, target) && (h == top || IsChild(top, h).as_bool()) {
                    winlist::LastClick::Window(raw)
                } else {
                    winlist::LastClick::Lost
                }
            }
        };
        let clicked = match last_click {
            winlist::LastClick::Window(h) => Some(h),
            _ => None,
        };
        // A hung app answers no UIA call: its password state is unknown.
        let uia = if IsHungAppWindow(top).as_bool() { None } else { uia };
        let children = if thread.focus.0 == 0 && thread.caret.0 == 0 {
            child_windows(uia, top, target, clicked)
        } else {
            Vec::new()
        };
        let chosen = winlist::background_key_target(thread, last_click, &children, top.0 as isize)?;
        // Nothing in the task's own window takes the keys, and the app would
        // give them to the other one: said, never posted to a bare frame.
        if elsewhere && matches!(chosen, winlist::KeyTarget::TopFallback(_)) {
            return Err(background::OTHER_WINDOW.into());
        }
        let h = probe::hwnd(chosen.hwnd());
        if !owned_by(h, target) {
            return Err("off_target_window".into());
        }
        // Read once more right before use: the field may have changed since
        // the list was read.
        if matches!(
            chosen,
            winlist::KeyTarget::ClickedText(_) | winlist::KeyTarget::UniqueText(_) | winlist::KeyTarget::Clicked(_)
        ) && may_be_password(uia, h)
        {
            return Err(winlist::MAY_BE_PASSWORD.into());
        }
        Ok(chosen)
    }
}

#[derive(Clone, Copy)]
enum TextSource {
    TextPattern,
    ValuePattern,
}

struct Readback {
    hwnd: HWND,
    element: IUIAutomationElement,
    /// UI Automation control type of `element`, read before typing.
    control_type: i32,
    source: TextSource,
    before: background::FieldSnapshot,
}

/// True when `el` or any same-process ancestor is a password field, or when
/// that cannot be determined (fail-closed: secrets are never read).
fn is_password_or_under(uia: &IUIAutomation, el: &IUIAutomationElement, pid: u32) -> bool {
    // SAFETY: read-only UIA queries on a live element from this thread's client.
    unsafe {
        if el.CurrentIsPassword().map(|b| b.as_bool()).unwrap_or(true) {
            return true;
        }
        let Ok(walker) = uia.RawViewWalker() else {
            return true;
        };
        let mut cur = el.clone();
        for _ in 0..MAX_ANCESTOR_DEPTH {
            let Ok(parent) = walker.GetParentElement(&cur) else {
                return false;
            };
            let Ok(parent_pid) = parent.CurrentProcessId() else {
                return true;
            };
            if parent_pid as u32 != pid {
                return false;
            }
            if parent.CurrentIsPassword().map(|b| b.as_bool()).unwrap_or(true) {
                return true;
            }
            cur = parent;
        }
        true
    }
}

fn read_text_pattern(tp: &IUIAutomationTextPattern) -> Option<(String, Option<String>)> {
    let cap = (background::MAX_READBACK_CHARS + 1) as i32;
    // SAFETY: read-only UIA TextPattern queries on a verified non-password element.
    unsafe {
        let doc = tp.DocumentRange().ok()?;
        let doc_text = doc.GetText(cap).ok()?.to_string();
        if doc_text.encode_utf16().count() > background::MAX_READBACK_CHARS {
            return None;
        }
        let selection = match tp.GetSelection() {
            Ok(arr) if arr.Length().ok() == Some(1) => {
                let sel = arr.GetElement(0).ok()?.GetText(cap).ok()?.to_string();
                if sel.encode_utf16().count() > background::MAX_READBACK_CHARS {
                    return None;
                }
                Some(sel)
            }
            _ => None,
        };
        Some((doc_text, selection))
    }
}

fn read_value_pattern(el: &IUIAutomationElement) -> Option<String> {
    // SAFETY: read-only UIA ValuePattern query on a verified non-password element.
    unsafe {
        let vp = el
            .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
            .ok()?;
        let val = vp.CurrentValue().ok()?.to_string();
        (val.encode_utf16().count() <= background::MAX_READBACK_CHARS).then_some(val)
    }
}

/// The window a line's keys go to, once it is known.
#[derive(Default)]
struct KeysTo {
    hwnd: Option<HWND>,
    /// The app says it has the keyboard, so it says so again after a Return or
    /// Tab moved it.
    has_focus: bool,
}

impl Readback {
    /// Whether the control's thread handles a message within
    /// `SETTLE_TIMEOUT_MS`: sent messages are handled when it next pumps,
    /// ahead of the keys still queued (`verify_typed`'s settle step).
    fn thread_answers(&self) -> bool {
        // SAFETY: WM_NULL does nothing; SMTO_ABORTIFHUNG gives up on a hung
        // thread at once. A zero result is a timeout or a dead window.
        unsafe {
            SendMessageTimeoutW(
                self.hwnd,
                WM_NULL,
                WPARAM(0),
                LPARAM(0),
                SMTO_ABORTIFHUNG,
                background::SETTLE_TIMEOUT_MS,
                None,
            )
        }
        .0 != 0
    }

    fn read_snapshot(&self, uia: &IUIAutomation, target: TargetBinding) -> Option<background::FieldSnapshot> {
        // SAFETY: plain validity/ownership/privacy checks before reading.
        unsafe {
            if !IsWindow(Some(self.hwnd)).as_bool() || !owned_by(self.hwnd, target) || is_password_style(self.hwnd) {
                return None;
            }
            let pid = self.element.CurrentProcessId().ok()? as u32;
            if pid != target.pid || probe::start_time(pid) != Some(target.start_time) {
                return None;
            }
            if is_password_or_under(uia, &self.element, pid) {
                return None;
            }
        }
        match self.source {
            TextSource::TextPattern => {
                // SAFETY: read-only pattern query on the previously verified element.
                let tp = unsafe {
                    self.element
                        .GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId)
                }
                .ok()?;
                read_text_pattern(&tp).map(|(text, selection)| background::FieldSnapshot { text, selection })
            }
            TextSource::ValuePattern => {
                read_value_pattern(&self.element).map(|text| background::FieldSnapshot { text, selection: None })
            }
        }
    }

    fn read_after(&self, uia: &IUIAutomation, target: TargetBinding) -> Option<String> {
        self.read_snapshot(uia, target).map(|s| s.text)
    }
}

fn post(h: HWND, msg: u32, wparam: usize, lparam: isize) -> Result<(), String> {
    // SAFETY: PostMessageW copies the values; the window was checked to be the target's.
    unsafe { PostMessageW(Some(h), msg, WPARAM(wparam), LPARAM(lparam)) }.map_err(err("post"))
}

/// Post a key message, as the app that gets it needs it.
fn post_key(h: HWND, msg: u32, vk: u16) -> Result<(), String> {
    // SAFETY: a pure mapping call.
    let scan = unsafe { MapVirtualKeyW(vk as u32, MAPVK_VK_TO_VSC) };
    if msg == background::WM_KEYDOWN
        && background::acts_on_the_key(&class_name(h))
        && let Some(msgs) = background::key_down_once(vk, scan)
    {
        return msgs.into_iter().try_for_each(|(msg, w, l)| post(h, msg, w, l));
    }
    let extended = keys::EXTENDED_VKS.contains(&vk);
    post(h, msg, vk as usize, background::key_lparam(msg, scan, extended))
}

/// How the thread of `h` answers now. A window that is gone has taken its keys.
fn ask(h: isize) -> Answer {
    let h = probe::hwnd(h);
    let start = Instant::now();
    // SAFETY: WM_NULL does nothing. A zero result is a timeout or a dead window.
    let sent = unsafe {
        SendMessageTimeoutW(
            h,
            WM_NULL,
            WPARAM(0),
            LPARAM(0),
            SMTO_NORMAL,
            background::ASK_MS as u32,
            None,
        )
    };
    // SAFETY: a plain query.
    if sent.0 == 0 && unsafe { IsWindow(Some(h)) }.as_bool() {
        Answer::Silent
    } else if start.elapsed() <= Duration::from_millis(3) || sent.0 == 0 {
        Answer::AtOnce
    } else {
        Answer::Late
    }
}

/// Wait until `h` has taken the Return or Tab posted to it.
fn wait_taken(h: isize, typed: bool, left: &mut u64) -> Result<(), String> {
    let (mut esc, start) = (background::EscTwice::new(), Instant::now());
    background::wait_taken(
        typed,
        left,
        &mut || ask(h),
        // SAFETY: GetAsyncKeyState only reads key state.
        &mut || esc.pressed(unsafe { GetAsyncKeyState(0x1B) } < 0, start.elapsed().as_secs_f64()),
        &mut |ms| std::thread::sleep(Duration::from_millis(ms)),
    )
}

/// The target's window under a point, the point, and whether another app's
/// window covers it there: then the innermost control of the target's topmost
/// window at the point, which takes posted messages all the same.
fn window_at(x: f64, y: f64, target: TargetBinding) -> Result<(HWND, POINT, bool), String> {
    let screen = POINT {
        x: x.floor() as i32,
        y: y.floor() as i32,
    };
    // SAFETY: a plain query; the result is checked before use.
    let h = unsafe { WindowFromPoint(screen) };
    if owned_by(h, target) {
        return Ok((h, screen, false));
    }
    let order = winlist::shared_windows(winlist::paint_order(&probe::windows(), target), |hwnd| {
        probe::class_name(probe::hwnd(hwnd))
    });
    let covers = |r: &[f64; 4]| surface::covers(*r, screen.x as f64, screen.y as f64);
    let (top, _) = order.iter().rev().find(|(_, r)| covers(r)).ok_or("off_target_window")?;
    // A Store app's controls are under its CoreWindow, not the frame host's.
    let (_, root) = probe::owner_of(probe::hwnd(*top));
    // SAFETY: plain queries on windows of the target.
    let is_on = |raw: isize| unsafe { IsWindowEnabled(probe::hwnd(raw)) }.as_bool();
    if !is_on(*top) {
        return Err("element_disabled".into());
    }
    let inside = |raw: isize| {
        let (h, mut client) = (probe::hwnd(raw), screen);
        // Windows that are off are found too, so what is off refuses the
        // point instead of leaving it to what is around it.
        // SAFETY: plain queries on a window of the target.
        let child = unsafe {
            if !ScreenToClient(h, &mut client).as_bool() {
                return None;
            }
            ChildWindowFromPointEx(h, client, CWP_SKIPINVISIBLE | CWP_SKIPTRANSPARENT)
        };
        (!child.0.is_null()).then_some(child.0 as isize)
    };
    let h = background::control_at(root, &is_on, &inside).ok_or("element_disabled")?;
    let h = probe::hwnd(h);
    if !owned_by(h, target) {
        return Err("off_target_window".into());
    }
    Ok((h, screen, true))
}

/// The window a wheel message for `h` goes to (`background::CHROMIUM_PAGE_CLASS`).
fn wheel_window(h: HWND, target: TargetBinding) -> HWND {
    if class_name(h) != background::CHROMIUM_PAGE_CLASS {
        return h;
    }
    // SAFETY: a plain query; null without a parent.
    let around = unsafe { GetAncestor(h, GA_PARENT) };
    if owned_by(around, target) { around } else { h }
}

impl WinInput {
    pub fn new(task: SharedTask) -> Self {
        WinInput {
            task,
            ..Default::default()
        }
    }

    /// Do a click or scroll through the control at its point, where the app
    /// ignores mouse messages. None: it takes them.
    fn by_element(&mut self, events: &[PlannedEvent], target: TargetBinding) -> Result<Option<&'static str>, String> {
        let gesture = surface::gesture(events);
        let (x, y) = match (&gesture, events) {
            (Some(g), _) => g.point(),
            (None, [PlannedEvent::MouseMove { x, y }]) => (*x, *y),
            _ => return Ok(None),
        };
        let (h, _, is_covered) = window_at(x, y, target)?;
        let Some(uia) = self.uia().cloned() else {
            return Ok(None);
        };
        let Some(gesture) = gesture.filter(|_| !is_covered) else {
            if !at_point::ignores_messages(&uia, h)? {
                return Ok(None);
            }
            return Err(if is_covered {
                surface::covered()
            } else {
                surface::refused("pointing at something does nothing there")
            });
        };
        let known = windows_of(target);
        let via = at_point::act(&uia, gesture, target)?;
        if via.is_some() && matches!(gesture, Gesture::Click { .. }) {
            self.last_clicked = Some((target, h.0 as isize));
            task(&self.task).acted(main_window(h.0 as isize), known);
        }
        Ok(via)
    }

    fn uia(&mut self) -> Option<&IUIAutomation> {
        if self.uia.is_none() {
            // Without UIA the readback is skipped and every password check
            // fails closed. A call the app does not answer in time fails, and
            // failures fail closed. Nothing here ever gives the app the focus.
            self.uia = super::ax::automation(true).ok();
        }
        self.uia.as_ref()
    }

    /// The key target's text before typing, or why it cannot be read back
    /// (`background::PASSWORD` for a password field, else an
    /// `observed.unverified` code).
    fn begin_readback(&mut self, h: HWND, target: TargetBinding) -> Result<Readback, &'static str> {
        use background::unverified::{NO_UIA, OTHER_PROCESS, READ_FAILED};
        if is_password_style(h) {
            return Err(background::PASSWORD);
        }
        let uia = self.uia().ok_or(NO_UIA)?;
        // SAFETY: read-only UIA queries; password fields and other processes are refused.
        let el = unsafe { uia.ElementFromHandle(h) }.map_err(|_| READ_FAILED)?;
        let pid = unsafe { el.CurrentProcessId() }.map_err(|_| READ_FAILED)? as u32;
        if pid != target.pid || probe::start_time(pid) != Some(target.start_time) {
            return Err(OTHER_PROCESS);
        }
        let control_type = unsafe { el.CurrentControlType() }.map_err(|_| READ_FAILED)?.0;
        if let Some(why) = background::readback_refusal(control_type, is_password_or_under(uia, &el, pid)) {
            return Err(why);
        }
        if let Ok(tp) = unsafe { el.GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId) } {
            let (text, selection) = read_text_pattern(&tp).ok_or(READ_FAILED)?;
            return Ok(Readback {
                hwnd: h,
                element: el,
                control_type,
                source: TextSource::TextPattern,
                before: background::FieldSnapshot { text, selection },
            });
        }
        let text = read_value_pattern(&el).ok_or(READ_FAILED)?;
        Ok(Readback {
            hwnd: h,
            element: el,
            control_type,
            source: TextSource::ValuePattern,
            before: background::FieldSnapshot { text, selection: None },
        })
    }

    /// The window keys go to (`key_target`). With text to type, `goes_on` says
    /// that it goes past a Return or Tab.
    fn resolve_key_hwnd(
        &self,
        uia: Option<&IUIAutomation>,
        to: &mut KeysTo,
        target: TargetBinding,
        text: Option<bool>,
    ) -> Result<HWND, String> {
        if let Some(h) = to.hwnd {
            return Ok(h);
        }
        let chosen = {
            let task = task(&self.task);
            key_target(uia, target, &task, self.last_clicked)?
        };
        if text.is_some() && matches!(chosen, winlist::KeyTarget::AmbiguousText(_)) {
            return Err("type_not_delivered: target window has multiple text fields; click one first".into());
        }
        let h = probe::hwnd(chosen.hwnd());
        let has_focus = matches!(chosen, winlist::KeyTarget::Focus(_));
        if text == Some(true) && !has_focus && is_single_line(h) {
            return Err(background::SINGLE_LINE.into());
        }
        *to = KeysTo {
            hwnd: Some(h),
            has_focus,
        };
        Ok(h)
    }

    /// The posted line `text` did not reach `rb`'s control, a document of a
    /// target behind another window (`background::replace_sel_fallback`): write
    /// it to that same control with a non-activating `EM_REPLACESEL` message
    /// (public #3454). The control is the one the posted line went to
    /// (`key_target`, with its password and ambiguity rules), never one picked
    /// by size. Its password and read-only state are checked again right before
    /// the write, failing closed: a password field, a read-only field, or one
    /// whose state cannot be read is never written here. `Ok(None)`: no write
    /// started, and the posted line's error stands. The same control is read
    /// back after the write.
    fn write_replace_sel(
        uia: &IUIAutomation,
        rb: &Readback,
        text: &str,
        target: TargetBinding,
    ) -> Result<Option<TypedCheck>, String> {
        let h = rb.hwnd;
        // SAFETY: read-only Win32/UIA checks run before one EM_REPLACESEL
        // message to the verified non-password text control of the bound
        // target; `wide` outlives `SendMessageTimeoutW`.
        unsafe {
            // A hung app answers no UIA call: its password state is unknown.
            if !IsWindow(Some(h)).as_bool() || !IsWindowEnabled(h).as_bool() || IsHungAppWindow(h).as_bool() {
                return Ok(None);
            }
            let el = &rb.element;
            let pid = el.CurrentProcessId().ok().map(|p| p as u32);
            let same_instance = owned_by(h, target)
                && pid == Some(target.pid)
                && probe::start_time(target.pid) == Some(target.start_time);
            let password = is_password_style(h)
                || uia_holds_password(Some(uia), h)
                || pid.is_none_or(|p| is_password_or_under(uia, el, p));
            let control_type = el.CurrentControlType().map(|c| c.0).unwrap_or(0);
            let text_control = is_text_control(h);
            // EM_REPLACESEL can bypass ES_READONLY on RichEdit controls, so
            // check both the Win32 style bit and UIA ValuePattern.IsReadOnly
            // (failing closed whenever read-only cannot be read).
            let uia_read_only = el
                .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                .and_then(|p| p.CurrentIsReadOnly())
                .map(|b| b.as_bool())
                .unwrap_or(true);
            let read_only = (edit_style(h) & winlist::ES_READONLY) != 0 || uia_read_only;
            let field = background::ReplaceSelField {
                control_type,
                text_control,
                password,
                read_only,
                same_instance,
            };
            if background::replace_sel_refusal(&field).is_some() {
                return Ok(None);
            }
            let Some(wide) = background::replace_sel_utf16(text) else {
                return Ok(None);
            };
            let Some(before) = rb.read_snapshot(uia, target) else {
                return Ok(None);
            };
            let mut result = 0usize;
            let sent = SendMessageTimeoutW(
                h,
                background::EM_REPLACESEL,
                WPARAM(1),
                LPARAM(wide.as_ptr() as isize),
                SMTO_ABORTIFHUNG,
                background::SETTLE_TIMEOUT_MS,
                Some(&mut result),
            );
            if sent.0 == 0 {
                return Err("type_not_delivered: could not write the target control; \
                     look at a new screenshot before typing it again"
                    .to_string());
            }
            let observed = rb.read_after(uia, target);
            background::replace_sel_check(&before, text, observed.as_deref()).map(Some)
        }
    }

    fn background(&mut self, events: &[PlannedEvent], target: TargetBinding) -> Result<&'static str, String> {
        let msgs = background::messages(events)?;
        if let Some(via) = self.by_element(events, target)? {
            return Ok(via);
        }
        let expected = background::readback_target(events);
        let has_unicode = background::has_unicode_text(events);
        // Only a click or double line names the window keys go to next, as
        // the core's `clicked` (a drag, hold or scroll leaves it).
        let click_batch = background::is_click_batch(events);
        let takes_keys = msgs.iter().any(|m| matches!(m, Msg::Key { .. } | Msg::Char { .. }));
        let uia = if takes_keys { self.uia().cloned() } else { None };
        let uia = uia.as_ref();
        let mut to = KeysTo::default();
        let mut readback: Option<Readback> = None;
        let text = has_unicode.then(|| background::goes_on(&msgs));
        let known = windows_of(target);
        // Set once the whole click has posted: a refused button-up leaves the
        // core's `clicked` where it was, so the key target stays too.
        let mut clicked_now: Option<isize> = None;
        // Where the button went down, and how often in this line.
        let mut pressed: Option<HWND> = None;
        let mut presses = 0usize;
        // What this line may still wait for a busy app.
        let mut left = background::BUSY_LINE_MS;
        let moved_on = if takes_keys { self.moved_on.take() } else { None };
        if let Some(h) = moved_on {
            wait_taken(h, false, &mut left)?;
        }
        let mut secure = background::SecureCheck::new(self.allow_secure, moved_on.is_some());

        // A line whose read-back cannot start is unverified (public #3454),
        // except on a password field, which is never read.
        let mut typed_check = None;
        if has_unicode {
            let h = self.resolve_key_hwnd(uia, &mut to, target, text)?;
            secure.check(false, || is_password_window(uia, h), || focus_may_be_password(uia, h))?;
            if expected.is_some() {
                match self.begin_readback(h, target) {
                    Ok(rb) => readback = Some(rb),
                    Err(why) => typed_check = background::check_without_readback(why),
                }
            }
        }

        // Some of the line's text went out: an error is then no refusal, which
        // the brain would answer by typing all of it again.
        let mut typed_any = false;
        for m in msgs {
            let part_typed = |why: String| background::part_typed(typed_any, why);
            if matches!(m, Msg::Key { .. } | Msg::Char { .. })
                && let Some(h) = self.moved_on
                && !matches!(
                    m,
                    Msg::Key {
                        msg: background::WM_KEYUP,
                        ..
                    }
                )
            {
                wait_taken(h, typed_any, &mut left)?;
                self.moved_on = None;
                secure.moved_on();
                if to.has_focus {
                    to = KeysTo::default(); // it may have gone on to another field
                }
            }
            if background::enters(&m) {
                let h = self.resolve_key_hwnd(uia, &mut to, target, text).map_err(part_typed)?;
                secure.check(
                    typed_any,
                    || is_password_window(uia, h),
                    || focus_may_be_password(uia, h),
                )?;
            }
            match m {
                Msg::Mouse { msg, x, y, wparam } => {
                    let is_up = matches!(
                        msg,
                        background::WM_LBUTTONUP | background::WM_RBUTTONUP | background::WM_MBUTTONUP
                    );
                    let mut screen = POINT {
                        x: x.floor() as i32,
                        y: y.floor() as i32,
                    };
                    // The button goes up where it went down, also when that
                    // opened a menu over the point.
                    let h = match pressed.filter(|_| is_up) {
                        // SAFETY: a plain query.
                        Some(h) if !unsafe { IsWindow(Some(h)) }.as_bool() => continue, // the press closed it
                        Some(h) => h,
                        None => {
                            let at = window_at(x, y, target)?;
                            screen = at.1;
                            at.0
                        }
                    };
                    let mut msg = msg;
                    if !is_up && msg != background::WM_MOUSEMOVE {
                        if click_batch {
                            clicked_now = Some(h.0 as isize);
                        }
                        // SAFETY: a plain read of the class style; 0 when it fails.
                        let doubles = unsafe { GetClassLongW(h, GCL_STYLE) } & CS_DBLCLKS.0 != 0;
                        msg = background::press_message(msg, presses, pressed == Some(h), doubles);
                        presses += 1;
                        pressed = Some(h);
                        to = KeysTo::default();
                    }
                    let mut client = screen;
                    // SAFETY: valid window and out pointer.
                    unsafe {
                        let _ = ScreenToClient(h, &mut client);
                    }
                    post(h, msg, wparam, background::point_lparam(client.x, client.y))?;
                }
                Msg::Wheel { msg, x, y, delta } => {
                    let (h, screen, _) = window_at(x, y, target)?;
                    post(
                        wheel_window(h, target),
                        msg,
                        ((delta as u16) as usize) << 16,
                        background::point_lparam(screen.x, screen.y),
                    )?;
                }
                Msg::Key { msg, vk } => {
                    // A key goes up in the window it went down in.
                    let down_in = self.posted.window(vk).filter(|_| msg == background::WM_KEYUP);
                    if down_in.is_some_and(|h| !owned_by(probe::hwnd(h), target)) {
                        self.posted.note(msg, vk, 0, target); // the press closed it
                        continue;
                    }
                    let h = match down_in {
                        Some(h) => probe::hwnd(h),
                        None => self.resolve_key_hwnd(uia, &mut to, target, text).map_err(part_typed)?,
                    };
                    post_key(h, msg, vk).map_err(part_typed)?;
                    self.posted.note(msg, vk, h.0 as isize, target);
                    typed_any |= has_unicode;
                    if background::moves_on(vk) {
                        self.moved_on = Some(h.0 as isize);
                    }
                }
                Msg::Char { unit } => {
                    let h = self.resolve_key_hwnd(uia, &mut to, target, text).map_err(part_typed)?;
                    post(h, background::WM_CHAR, unit as usize, 1).map_err(part_typed)?;
                    typed_any = true;
                }
                Msg::Sleep { ms } => std::thread::sleep(Duration::from_millis(ms)),
            }
        }

        if let Some(h) = clicked_now.or(to.hwnd.map(|h| h.0 as isize)) {
            task(&self.task).acted(main_window(h), known);
        }
        if let Some(h) = clicked_now {
            self.last_clicked = Some((target, h));
        }
        if let (Some(expected), Some(rb), Some(uia)) = (expected.as_deref(), readback, self.uia.as_ref()) {
            let posted = background::verify_typed(
                &rb.before,
                expected,
                &mut || rb.read_after(uia, target),
                &mut || rb.thread_answers(),
                &mut |ms| std::thread::sleep(Duration::from_millis(ms)),
            );
            typed_check = Some(match posted {
                // Nothing arrived at a document behind another window: write
                // to that same control with EM_REPLACESEL instead (public #3454).
                Err(e)
                    if e == background::NOT_DELIVERED
                        && background::replace_sel_fallback(in_front(target), rb.control_type) =>
                {
                    match Self::write_replace_sel(uia, &rb, expected, target)? {
                        Some(check) => check,
                        None => return Err(e),
                    }
                }
                posted => posted?,
            });
        }
        self.typed_check = typed_check;
        Ok("pid-events")
    }
}

fn input(r: &Record, swapped: bool) -> Option<INPUT> {
    Some(match *r {
        Record::Mouse { dx, dy, data, flags } => INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx,
                    dy,
                    mouseData: data as u32,
                    dwFlags: MOUSE_EVENT_FLAGS(if swapped { keys::swap_buttons(flags) } else { flags }),
                    time: 0,
                    dwExtraInfo: EXTRA_INFO,
                },
            },
        },
        Record::Key { vk, scan, flags } => INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(vk),
                    wScan: scan,
                    dwFlags: KEYBD_EVENT_FLAGS(flags),
                    time: 0,
                    dwExtraInfo: EXTRA_INFO,
                },
            },
        },
        Record::Sleep { .. } => return None,
    })
}

/// One SendInput call; returns how many records Windows accepted.
fn send(records: &[Record], swapped: bool) -> usize {
    let inputs: Vec<INPUT> = records.iter().filter_map(|r| input(r, swapped)).collect();
    if inputs.is_empty() {
        return records.len();
    }
    // SAFETY: a slice of fully initialized INPUT records.
    unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) as usize }
}

/// The virtual screen and the foreground thread's keyboard layout.
fn screen_and_layout() -> (keys::VirtualScreen, HKL) {
    // SAFETY: system metrics and the foreground thread's layout are plain reads.
    unsafe {
        let screen = [
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        ];
        // A Store app's keys go to its CoreWindow's thread, not the frame host's.
        let front = probe::owner_of(GetForegroundWindow()).1;
        let thread = GetWindowThreadProcessId(probe::hwnd(front), None);
        (screen, GetKeyboardLayout(thread))
    }
}

fn layout_fn(layout: HKL) -> impl Fn(char) -> Option<i16> {
    move |c| {
        let mut units = [0u16; 2];
        // SAFETY: VkKeyScanExW is a pure lookup in the layout.
        (c.encode_utf16(&mut units).len() == 1).then(|| unsafe { VkKeyScanExW(units[0], layout) })
    }
}

impl WinInput {
    fn drive(&mut self, events: &[PlannedEvent], target: Option<TargetBinding>) -> Result<&'static str, String> {
        // Only the batch right after a Start-key line (a `wait` between them
        // aside) may see Start come forward while it types (public #3045).
        let after_start = self.start_key_at.is_some_and(|t| t.elapsed() <= START_KEY_FRESH);
        if !keys::only_pauses(events) {
            self.start_key_at = None;
        }
        // SAFETY: GetAsyncKeyState only reads key state.
        keys::modifier_guard(
            &|vk| unsafe { GetAsyncKeyState(vk as i32) } < 0,
            &keys::held_vks(&self.held),
        )?;
        if let Some(target) = target {
            // Private mode: the pointer and the keys stay on the bound app,
            // as in background mode. Checked before anything is sent.
            let mut cursor = POINT::default();
            // SAFETY: plain reads; results are checked before use.
            let (cursor, front) = unsafe {
                let _ = GetCursorPos(&mut cursor);
                (cursor, GetForegroundWindow())
            };
            let on_target = |x: f64, y: f64| {
                // SAFETY: a plain query; the window is checked against the target.
                takes_input(
                    unsafe {
                        WindowFromPoint(POINT {
                            x: x.floor() as i32,
                            y: y.floor() as i32,
                        })
                    },
                    target,
                )
            };
            keys::require_on_target(
                events,
                (cursor.x as f64, cursor.y as f64),
                &on_target,
                takes_input(front, target),
            )?;
        } else {
            let mut cursor = POINT::default();
            // SAFETY: a plain read into our own struct.
            let _ = unsafe { GetCursorPos(&mut cursor) };
            elevated::check_points(events, (cursor.x as f64, cursor.y as f64), &|x, y| {
                let at = POINT {
                    x: x.floor() as i32,
                    y: y.floor() as i32,
                };
                // SAFETY: a plain query; null over no window.
                let pid = probe::pid_of(unsafe { WindowFromPoint(at) });
                pid != 0 && probe::outranked(pid)
            })?;
        }
        let (screen, front_layout) = screen_and_layout();
        let layout = self.held_layout.for_batch(front_layout);
        // Checked again before each typed character after the first (#939
        // review): Esc, a takeover, a held modifier or another window in
        // front stops the line within one pause.
        let user_input = monitor::user_input_count;
        // SAFETY: GetAsyncKeyState only reads key state.
        let modifiers =
            |held: &Held| keys::modifier_guard(&|vk| unsafe { GetAsyncKeyState(vk as i32) } < 0, &keys::held_vks(held));
        // SAFETY: a plain read.
        let front = || unsafe { GetForegroundWindow() }.0 as isize;
        let on_target = |w: isize| target.is_none_or(|t| takes_input(HWND(w as *mut _), t));
        let is_start =
            |w: isize| probe::image_path(probe::pid_of(probe::hwnd(w))).is_some_and(|p| keys::is_start_image(&p));
        let moved = std::mem::take(&mut self.drive_moved);
        let mut watch = keys::TypingWatch::new(&user_input, &modifiers, &front, &on_target);
        if std::mem::take(&mut task(&self.task).moving) {
            self.moving.acted();
        }
        let still_moving = after_start || self.moving.before_text(events);
        if still_moving {
            watch = watch.after_a_move();
        }
        if after_start {
            watch = watch.after_start_key(&is_start);
        }
        // The session looked at the focus before a Return or Tab of the last
        // line had moved it, or before one in this line does: looked at again.
        let allowed = self.allow_secure;
        let after_a_move = keys::pauses_after_a_move(events);
        let moved_before = moved && keys::enters(events) && !allowed;
        let uia = if moved_before || (!allowed && after_a_move.contains(&true)) {
            self.uia().cloned()
        } else {
            None
        };
        let mut after_a_move = after_a_move.into_iter();
        let mut left = background::BUSY_LINE_MS;
        let mut look_again = |typed: bool| {
            wait_taken(front(), typed, &mut left)?;
            background::SecureCheck::new(allowed, true).check(
                typed,
                || false,
                || real_focus_may_be_password(uia.as_ref()),
            )
        };
        if moved_before {
            look_again(false)?;
            watch.check(&self.held)?; // the user may have done something meanwhile
            if still_moving {
                watch = watch.after_a_move();
            }
        }
        self.swapped = keys::swap_for_batch(&self.held, events, self.swapped, || {
            // SAFETY: a plain system metric read.
            unsafe { GetSystemMetrics(SM_SWAPBUTTON) != 0 }
        });
        let swapped = self.swapped;
        let driven = keys::drive(
            events,
            screen,
            &layout_fn(layout),
            &mut self.held,
            &mut |records| send(records, swapped),
            &mut |ms| std::thread::sleep(Duration::from_millis(ms)),
            &mut |ms, held| {
                std::thread::sleep(Duration::from_millis(ms));
                watch.check(held)?;
                if after_a_move.next() == Some(true) && !allowed {
                    look_again(true)?;
                    watch.check(held)?;
                }
                Ok(())
            },
        );
        self.held_layout.after_batch(&self.held, layout);
        self.drive_moved = keys::ends_with_a_move(events) || (moved && keys::only_pauses(events));
        self.moving.sent(events, driven.is_ok());
        driven?;
        if keys::is_start_key(events) {
            self.start_key_at = Some(Instant::now());
        }
        Ok("hid-events")
    }
}

impl Input for WinInput {
    fn name(&self) -> &'static str {
        "win32"
    }

    fn post(
        &mut self,
        events: &[PlannedEvent],
        mode: Mode,
        target: Option<TargetBinding>,
    ) -> Result<&'static str, String> {
        self.typed_check = None;
        // Before anything goes out. Letting go (`release_all`) is not here.
        if let Some(why) = super::desk::away() {
            return Err(crate::desk::refusal(why));
        }
        elevated::check(
            target.is_some_and(|t| probe::outranked(t.pid)),
            probe::front_outranked(),
        )?;
        match mode {
            Mode::Background => {
                self.start_key_at = None;
                self.background(events, target.ok_or("no_target_app")?)
            }
            Mode::Drive => self.drive(events, target),
            Mode::DryRun | Mode::Guide => Err("bad_command: nothing is posted in this mode".into()),
        }
    }

    fn allow_secure(&mut self, yes: bool) {
        self.allow_secure = yes;
    }

    fn take_typed_check(&mut self) -> Option<TypedCheck> {
        self.typed_check.take()
    }

    fn held(&self) -> Vec<String> {
        let mut names = self.held.names();
        names.extend(self.posted.names());
        names
    }

    fn release_all(&mut self) -> Result<Vec<String>, String> {
        let posted = self.release_posted();
        let mut names = self.release_with(keys::release_records)?;
        names.extend(posted?);
        Ok(names)
    }

    fn let_go(&mut self) -> Result<Vec<String>, String> {
        let posted = self.release_posted();
        let mut names = self.release_with(keys::let_go_records)?;
        names.extend(posted?);
        Ok(names)
    }

    fn frame_sent(&mut self, seq: u32, oldest_kept: u32) {
        self.frame_layouts.sent(seq, oldest_kept, layout_now());
    }

    fn focus_may_be_password(&mut self) -> bool {
        real_focus_may_be_password(self.uia())
    }

    fn check_frame(&mut self, seq: u32, events: &[PlannedEvent]) -> Result<(), String> {
        let dragging = self.held.names().iter().any(|n| n.starts_with("mouse_"));
        self.frame_layouts.check(seq, events, dragging, layout_now)
    }
}

type Records = fn(&Held, keys::VirtualScreen, &dyn Fn(char) -> Option<i16>) -> Vec<keys::Record>;

impl WinInput {
    /// Let go of the keys posted down in Background mode, each in its own
    /// window while that is still the app's. Forgotten either way.
    fn release_posted(&mut self) -> Result<Vec<String>, String> {
        let names = self.posted.names();
        let mut result = Ok(names);
        for (vk, h, target) in self.posted.take() {
            let h = probe::hwnd(h);
            if owned_by(h, target)
                && let Err(e) = post_key(h, background::WM_KEYUP, vk)
            {
                result = Err(e);
            }
        }
        result
    }

    fn release_with(&mut self, records_for: Records) -> Result<Vec<String>, String> {
        if self.held.is_empty() {
            return Ok(Vec::new());
        }
        let names = self.held.names();
        let (screen, front_layout) = screen_and_layout();
        let layout = self.held_layout.for_release(front_layout);
        let records = records_for(&self.held, screen, &layout_fn(layout));
        // Forget them either way: retrying a blocked release would only repeat.
        self.held.clear();
        if send(&records, self.swapped) < records.len() {
            return Err(format!("input: Windows blocked releasing {}", names.join(", ")));
        }
        Ok(names)
    }
}
