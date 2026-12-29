//! A click or scroll by position in Background mode where posted messages do
//! nothing ([`crate::surface`]): the control at the point, used through UI
//! Automation.

use freefall_client_core::privacy::TargetBinding;
use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::UI::Accessibility::{
    ExpandCollapseState_Expanded, IUIAutomation, IUIAutomation2, IUIAutomationElement,
    IUIAutomationExpandCollapsePattern, IUIAutomationScrollPattern, IUIAutomationTreeWalker,
    UIA_ExpandCollapsePatternId, UIA_ScrollPatternId,
};
use windows::core::Interface;

use super::ax;
use crate::surface::{self, Axis, Gesture};
use crate::uia::{self, UiaElement};

/// How far around its chosen entry a closed drop-down is looked for.
const CLOSED_LIST_DEPTH: usize = 4;

fn is_surface(e: &IUIAutomationElement) -> Result<bool, String> {
    // SAFETY: a plain read on a live element.
    let framework = told(unsafe { e.CurrentFrameworkId() })?;
    Ok(framework.is_some_and(|f| f == surface::FRAMEWORK))
}

/// What UI Automation answered, None for "nothing there" (`uia::at_point`).
fn told<T>(answer: windows::core::Result<T>) -> Result<Option<T>, String> {
    uia::at_point(answer.map_err(|e| (e.code().0, e.to_string())))
}

/// The window draws its controls itself and ignores posted mouse messages.
pub fn ignores_messages(uia: &IUIAutomation, h: HWND) -> Result<bool, String> {
    // SAFETY: a read-only question about a window of the target.
    told(unsafe { uia.ElementFromHandle(h) })?.map_or(Ok(false), |e| is_surface(&e))
}

/// Do the gesture through the control at its point. None: this surface takes
/// posted messages, or says nothing to UI Automation. The caller has checked
/// that the window under the point is the target's, and `uia` never gives an
/// app the focus (`ax::automation(true)`).
pub fn act(uia: &IUIAutomation, gesture: Gesture, target: TargetBinding) -> Result<Option<&'static str>, String> {
    if uia.cast::<IUIAutomation2>().is_err() {
        return Ok(None); // an older system: an action would bring the app to the front
    }
    let (x, y) = gesture.point();
    let point = POINT {
        x: x.floor() as i32,
        y: y.floor() as i32,
    };
    // SAFETY: plain reads on this thread's UIA client and live elements.
    unsafe {
        let Some(innermost) = told(uia.ElementFromPoint(point))? else {
            return Ok(None);
        };
        if !is_surface(&innermost)? {
            return Ok(None);
        }
        if innermost.CurrentProcessId().unwrap_or(0) as u32 != target.pid {
            return Err("off_target_window".into()); // another app came in between
        }
        let walker = uia.ControlViewWalker().map_err(ax::act_error)?;
        let mut next = Some(innermost);
        for _ in 0..uia::MAX_DEPTH {
            let Some(e) = next else { break };
            if e.CurrentProcessId().unwrap_or(0) as u32 != target.pid {
                break; // the frame host around a Store app
            }
            let r = e.CurrentBoundingRectangle().map_err(ax::act_error)?;
            let rect = [r.left, r.top, r.right - r.left, r.bottom - r.top].map(f64::from);
            if !surface::covers(rect, point.x as f64, point.y as f64) {
                break; // the elements around it are not under the point
            }
            let done = match gesture {
                Gesture::Click { .. } if shows_in_closed_list(&walker, &e) => None,
                Gesture::Click { .. } => click(&walker, &e)?,
                Gesture::Scroll { dx, dy, .. } => scroll(&e, rect, dx, dy)?,
                Gesture::Other { .. } => {
                    return Err(surface::refused(
                        "only a plain left click or a scroll works by position there",
                    ));
                }
            };
            if done.is_some() {
                return Ok(done);
            }
            next = walker.GetParentElement(&e).ok();
        }
    }
    Err(surface::refused(match gesture {
        Gesture::Scroll { .. } => "nothing at that point scrolls that way",
        _ => "there is no control at that point",
    }))
}

/// The elements around this one, the nearest first.
fn around(walker: &IUIAutomationTreeWalker, e: &IUIAutomationElement) -> impl Iterator<Item = IUIAutomationElement> {
    // SAFETY: plain reads on live elements.
    let parent = move |e: &IUIAutomationElement| unsafe { walker.GetParentElement(e) }.ok();
    std::iter::successors(parent(e), parent).take(uia::MAX_DEPTH)
}

/// The entry a closed drop-down shows as its choice. A click there is for the
/// drop-down around it: choosing the entry again would do nothing.
fn shows_in_closed_list(walker: &IUIAutomationTreeWalker, e: &IUIAutomationElement) -> bool {
    // SAFETY: a plain read on a live element.
    let is = |e: &IUIAutomationElement, kind| unsafe { e.CurrentControlType() }.is_ok_and(|c| c.0 == kind);
    is(e, uia::control::LIST_ITEM)
        && around(walker, e)
            .take(CLOSED_LIST_DEPTH)
            .find(|e| is(e, uia::control::COMBO_BOX))
            .is_some_and(|list| !expanded(&list))
}

fn expanded(e: &IUIAutomationElement) -> bool {
    // SAFETY: a plain read on a live element.
    unsafe {
        e.GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(UIA_ExpandCollapsePatternId)
            .and_then(|p| p.CurrentExpandCollapseState())
            .is_ok_and(|s| s == ExpandCollapseState_Expanded)
    }
}

/// None: not a control, look at the element around it.
fn click(walker: &IUIAutomationTreeWalker, e: &IUIAutomationElement) -> Result<Option<&'static str>, String> {
    // SAFETY: plain reads on live elements; unknown is treated as secret.
    let is_password = |e: &IUIAutomationElement| unsafe { e.CurrentIsPassword() }.map_or(true, |b| b.as_bool());
    // SAFETY: as above.
    let (control_type, is_enabled) = unsafe {
        (
            e.CurrentControlType().map(|c| c.0).unwrap_or(0),
            e.CurrentIsEnabled().is_ok_and(|b| b.as_bool()),
        )
    };
    if !surface::is_control(control_type) {
        return Ok(None);
    }
    let found = UiaElement {
        control_type,
        is_enabled,
        // Also a button inside a password field: it can show the password.
        is_password: is_password(e) || around(walker, e).any(|e| is_password(&e)),
        patterns: ax::patterns(e)?,
        ..Default::default()
    };
    let act = surface::click(&found, expanded(e))?;
    ax::perform(e, &act)?;
    Ok(Some(act.via()))
}

/// None: it does not scroll that way, look at the element around it.
fn scroll(e: &IUIAutomationElement, rect: [f64; 4], dx: i64, dy: i64) -> Result<Option<&'static str>, String> {
    // SAFETY: reads and one pattern call on a live element of the target.
    unsafe {
        let Ok(p) = e.GetCurrentPatternAs::<IUIAutomationScrollPattern>(UIA_ScrollPatternId) else {
            return Ok(None);
        };
        let horizontal = Axis {
            scrollable: p.CurrentHorizontallyScrollable().is_ok_and(|b| b.as_bool()),
            percent: p.CurrentHorizontalScrollPercent().unwrap_or(surface::NO_SCROLL),
            view_size: p.CurrentHorizontalViewSize().unwrap_or(0.0),
            length: rect[2],
        };
        let vertical = Axis {
            scrollable: p.CurrentVerticallyScrollable().is_ok_and(|b| b.as_bool()),
            percent: p.CurrentVerticalScrollPercent().unwrap_or(surface::NO_SCROLL),
            view_size: p.CurrentVerticalViewSize().unwrap_or(0.0),
            length: rect[3],
        };
        let Some((h, v)) = surface::scroll(horizontal, vertical, dx, dy) else {
            return Ok(None);
        };
        p.SetScrollPercent(h, v).map_err(ax::act_error)?;
        Ok(Some("ax-value"))
    }
}
