//! UI Automation elements to the core's normalized accessibility nodes. Pure:
//! the real backend reads these fields with IUIAutomation (cached properties,
//! a cache request scoped to the target's top-level windows) and hands them
//! here, so the mapping and the privacy rules are tested on any OS.

use std::borrow::Cow;

use freefall_client_core::backend::AxAction;
use freefall_client_core::privacy::{AxNode, PROGRESS_ROLE, SECURE_BACKGROUND_FOCUS, SECURE_ROLE, TargetBinding};
use freefall_client_core::protocol::AxElement;

/// How long UI Automation waits for the app each time it asks it something
/// (Windows' own default is 20 s). The session waits with it, and so does Esc
/// twice, so an app that hangs is given up on soon.
pub const TIMEOUT_MS: u32 = 2_000;
/// UIA_E_TIMEOUT: the app did not answer within that time.
pub const TIMED_OUT: i32 = 0x8013_1505_u32 as i32;
/// The error of an action the app did not answer in time. It may still happen,
/// so nothing may do it a second time without looking first.
pub const NO_ANSWER: &str = "app_not_responding: the app did not answer in time, so this may or may not have \
worked; look at a new screenshot before doing it again";

/// The app did not answer a question that was asked before anything was done.
pub const NOTHING_DONE: &str = "app_not_responding: the app did not answer in time, so nothing was done; look at a new \
screenshot";

/// How this client's UI Automation object is set up (`win::ax::automation`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClientSettings {
    pub timeout_ms: u32,
    /// Windows' default: an action first gives its element the keyboard,
    /// which can bring the app to the front. Background mode never does (#747).
    pub focus_first: bool,
}

pub fn client_settings(background: bool) -> ClientSettings {
    ClientSettings {
        timeout_ms: TIMEOUT_MS,
        focus_first: !background,
    }
}

/// UIA_*ControlTypeId values.
pub mod control {
    pub const BUTTON: i32 = 50000;
    pub const CHECK_BOX: i32 = 50002;
    pub const COMBO_BOX: i32 = 50003;
    pub const EDIT: i32 = 50004;
    pub const HYPERLINK: i32 = 50005;
    pub const IMAGE: i32 = 50006;
    pub const LIST_ITEM: i32 = 50007;
    pub const MENU_ITEM: i32 = 50011;
    pub const RADIO_BUTTON: i32 = 50013;
    pub const SLIDER: i32 = 50015;
    pub const SPINNER: i32 = 50016;
    pub const TAB_ITEM: i32 = 50019;
    pub const TEXT: i32 = 50020;
    pub const PROGRESS_BAR: i32 = 50012;
    pub const TREE_ITEM: i32 = 50024;
    pub const DATA_ITEM: i32 = 50029;
    pub const DOCUMENT: i32 = 50030;
    pub const SPLIT_BUTTON: i32 = 50031;
    pub const WINDOW: i32 = 50032;
}

pub fn role(control_type: i32) -> &'static str {
    use control::*;
    match control_type {
        BUTTON | SPLIT_BUTTON => "button",
        EDIT => "field",
        DOCUMENT => "document", // a whole page or document: not a text field for the focus floor
        HYPERLINK => "link",
        TAB_ITEM => "tab",
        MENU_ITEM => "menuitem",
        DATA_ITEM => "cell",
        LIST_ITEM | TREE_ITEM => "row",
        CHECK_BOX => "checkbox",
        RADIO_BUTTON => "radio",
        COMBO_BOX => "combobox",
        SLIDER | SPINNER => "slider",
        TEXT => "text",
        IMAGE => "image",
        WINDOW => "window",
        PROGRESS_BAR => PROGRESS_ROLE,
        _ => "group",
    }
}

/// UIA_*PropertyId values the backend's one cache request holds. The value
/// (ValuePattern.Value) is deliberately not cached: it is read afterwards for
/// text fields only, and never for a password field or anything under it.
pub mod property {
    pub const BOUNDING_RECTANGLE: i32 = 30001;
    pub const PROCESS_ID: i32 = 30002;
    pub const CONTROL_TYPE: i32 = 30003;
    pub const NAME: i32 = 30005;
    pub const HAS_KEYBOARD_FOCUS: i32 = 30008;
    pub const IS_ENABLED: i32 = 30010;
    pub const AUTOMATION_ID: i32 = 30011;
    pub const HELP_TEXT: i32 = 30013;
    pub const IS_PASSWORD: i32 = 30019;
    pub const IS_OFFSCREEN: i32 = 30022;
    pub const CLASS_NAME: i32 = 30012;
    /// WindowPattern.IsModal.
    pub const WINDOW_IS_MODAL: i32 = 30077;
    /// Windows 10 1809 and later; added to the cache request when the
    /// system knows it (an older one refuses the id).
    pub const IS_DIALOG: i32 = 30174;
    pub const NATIVE_WINDOW_HANDLE: i32 = 30020;

    pub const CACHED: [i32; 11] = [
        BOUNDING_RECTANGLE,
        PROCESS_ID,
        CONTROL_TYPE,
        NAME,
        HAS_KEYBOARD_FOCUS,
        IS_ENABLED,
        AUTOMATION_ID,
        HELP_TEXT,
        IS_PASSWORD,
        NATIVE_WINDOW_HANDLE,
        IS_OFFSCREEN,
    ];

    /// Cached too, each only when the system accepts it: they tell a dialog
    /// (`uia::is_dialog`), and an unknown one reads as "not a dialog".
    pub const DIALOG: [i32; 3] = [CLASS_NAME, WINDOW_IS_MODAL, IS_DIALOG];

    /// TogglePattern.ToggleState.
    pub const TOGGLE_STATE: i32 = 30086;
    /// SelectionItemPattern.IsSelected.
    pub const IS_SELECTED: i32 = 30079;
    /// The element that names this one: the text beside a field.
    pub const LABELED_BY: i32 = 30018;
    /// Cached too, when the system accepts them: whether a switch is on
    /// (`uia::state`), and a field's label on screen.
    pub const STATE: [i32; 3] = [TOGGLE_STATE, IS_SELECTED, LABELED_BY];
}

/// The window class of a classic Win32 dialog box (MessageBox, the common
/// dialogs, DialogBox).
pub const DIALOG_CLASS: &str = "#32770";

/// A dialog or alert: UIA's IsDialog (set by apps and browsers for
/// role="dialog" and role="alertdialog"), a modal window (WindowPattern
/// IsModal), or a classic Win32 dialog box window. Its name and text are the
/// `dialog` of every element in it.
pub fn is_dialog(e: &UiaElement) -> bool {
    e.is_dialog || e.is_modal || (e.control_type == control::WINDOW && e.class_name == DIALOG_CLASS)
}

/// Windows calls the arrow of a drop-down list "Open", and "Close" while the
/// list is out. In a file dialog that makes three buttons "Open", and only one
/// of them opens the file. Say whose arrow it is: "File name: list".
pub fn name_list_arrow(e: &mut UiaElement) {
    if e.control_type != control::COMBO_BOX {
        return;
    }
    let whose = e.name.trim().trim_end_matches(':').trim_end();
    let name = if whose.is_empty() {
        "list".to_string()
    } else {
        format!("{whose}: list")
    };
    // A classic list, or the one of a Windows Forms app. A button in the list
    // of a web page, such as "Clear", keeps its name.
    let class = e.class_name.to_ascii_lowercase();
    let classic = matches!(class.as_str(), "combobox" | "comboboxex32") || class.contains(".combobox.");
    for c in &mut e.children {
        if c.control_type == control::BUTTON
            && (c.automation_id == "DropDown" || (classic && c.automation_id.is_empty()))
        {
            c.name.clone_from(&name);
        }
    }
}

/// One column of a file in File Explorer: an edit field inside the file's list
/// item (UISmartProperty for the name in the Content view). It is no text box:
/// the box that renames a file has a class of its own beside the files. One
/// that has the keyboard, or is a password field, is never left out.
fn is_file_column(row: &UiaElement, e: &UiaElement) -> bool {
    row.control_type == control::LIST_ITEM
        && e.control_type == control::EDIT
        && matches!(e.class_name.as_str(), "UIProperty" | "UISmartProperty")
        && e.process_id == row.process_id
        && !e.is_password
        && !e.has_keyboard_focus
}

/// What the columns of a file say beside its name: "12/22/2026 3:05 AM, Text
/// Document, 1 KB". None: no such columns.
fn file_columns(row: &UiaElement) -> Option<String> {
    let says: Vec<String> = row
        .children
        .iter()
        .filter(|c| is_file_column(row, c) && c.automation_id != "System.ItemNameDisplay")
        .filter_map(|c| c.value.as_deref())
        // Explorer puts marks for the writing direction into its dates.
        .map(|v| v.replace(['\u{200e}', '\u{200f}'], ""))
        .filter(|v| !v.trim().is_empty())
        .collect();
    (!says.is_empty()).then(|| clip_value(&says.join(", ")))
}

/// What a checkbox, switch, radio button or tab shows by a mark, which is
/// easily missed in a scaled-down picture. The numbers are the ones a Mac
/// gives, so the brain reads both the same: "1" on, "0" off, "2" in between.
/// A tab says it only when it is the open one. None: it has no such state.
fn state(e: &UiaElement) -> Option<&'static str> {
    match (e.control_type, e.toggle, e.selected) {
        (_, Some(0), _) | (control::RADIO_BUTTON, None, Some(false)) => Some("0"),
        (_, Some(1), _) | (control::RADIO_BUTTON | control::TAB_ITEM, None, Some(true)) => Some("1"),
        (_, Some(2), _) => Some("2"),
        _ => None,
    }
}

/// Is the label on screen of this element asked for? Fields only, never of a
/// password field or anything under one.
pub fn reads_label(control_type: i32, is_password: bool, under_password: bool) -> bool {
    !is_password
        && !under_password
        && matches!(
            control_type,
            control::EDIT | control::COMBO_BOX | control::SLIDER | control::SPINNER
        )
}

/// The title and label of an element: its name, else the label on screen
/// beside it; then that label when it says more, and the help text. The help
/// text always stays, the gate reads it too.
fn names(e: &UiaElement) -> (Option<&str>, Option<Cow<'_, str>>) {
    let (name, beside, help) = (non_empty(&e.name), non_empty(&e.labeled_by), non_empty(&e.help_text));
    let label = match (name, beside, help) {
        (Some(n), Some(b), None) if b.trim() != n.trim() => Some(Cow::Borrowed(b)),
        (Some(n), Some(b), Some(h)) if b.trim() != n.trim() && b.trim() != h.trim() => {
            Some(Cow::Owned(format!("{b}. {h}")))
        }
        (_, _, h) => h.map(Cow::Borrowed),
    };
    (name.or(beside), label)
}

/// Longest field value put in an element table.
pub const MAX_VALUE_CHARS: usize = 200;

/// Is the value of this element read for the table? Text fields and combo
/// boxes only, never a password field, never anything under one.
pub fn reads_value(control_type: i32, is_password: bool, under_password: bool) -> bool {
    !is_password && !under_password && matches!(control_type, control::EDIT | control::COMBO_BOX)
}

/// A field value as the table holds it: at most MAX_VALUE_CHARS characters.
pub fn clip_value(v: &str) -> String {
    v.chars().take(MAX_VALUE_CHARS).collect()
}

/// The control patterns an element supports, asked at act time.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Patterns {
    pub invoke: bool,
    pub toggle: bool,
    pub selection_item: bool,
    pub expand_collapse: bool,
    pub value: bool,
    /// LegacyIAccessiblePattern: classic Win32 controls that offer none of
    /// the patterns above still have a default action (from public #75).
    pub default_action: bool,
}

/// The UIA properties the backend caches for each element.
#[derive(Debug, Clone, Default)]
pub struct UiaElement {
    /// Index of the live IUIAutomationElement in the backend's store.
    pub handle: usize,
    pub patterns: Patterns,
    pub control_type: i32,
    pub name: String,
    pub automation_id: String,
    pub help_text: String,
    /// ValuePattern.Value; never read for password fields.
    pub value: Option<String>,
    /// The name of UIA_LabeledByPropertyId's element: a field's label on screen.
    pub labeled_by: String,
    /// TogglePattern.ToggleState: 0 off, 1 on, 2 in between. None: no toggle.
    pub toggle: Option<i32>,
    /// SelectionItemPattern.IsSelected. None: nothing to select.
    pub selected: Option<bool>,
    pub is_enabled: bool,
    /// UIA_IsPasswordPropertyId.
    pub is_password: bool,
    /// UIA_HasKeyboardFocusPropertyId (true only while the app is in front),
    /// or the element is the target's focus window (`mark_focus_window`).
    pub has_keyboard_focus: bool,
    /// UIA_NativeWindowHandlePropertyId (0 for windowless elements).
    pub native_window: isize,
    pub process_id: u32,
    /// BoundingRectangle mapped to frame pixels by the backend.
    pub rect: [i64; 4],
    /// UIA_ClassNamePropertyId.
    pub class_name: String,
    /// UIA_IsDialogPropertyId.
    pub is_dialog: bool,
    /// UIA_WindowIsModalPropertyId.
    pub is_modal: bool,
    /// Out of view, kept for the gate's names only (`read_subtree`).
    pub offscreen: bool,
    /// Among the first MAX_NODES elements the read looked at: what the read
    /// kept before out-of-view elements were left out (`AxNode::first_read`).
    pub first_read: bool,
    /// The top-level window this tree was read from (0 unknown), set on its
    /// root only.
    pub top_window: isize,
    pub children: Vec<UiaElement>,
}

/// A window of the target that did not answer in time stands for a password
/// field over all of it that has the keyboard: what is in it is not known, so
/// typing asks and nothing is drawn over it. Out of view: never a row of the
/// table.
pub fn unread_window(top_window: isize, process_id: u32, rect: [i64; 4]) -> UiaElement {
    UiaElement {
        handle: usize::MAX, // no live element
        control_type: control::WINDOW,
        is_password: true,
        has_keyboard_focus: true,
        offscreen: true,
        process_id,
        rect,
        top_window,
        ..Default::default()
    }
}

/// Whether a window whose read failed with `code` still counts
/// ([`unread_window`]): the app did not answer in time, or the window is there
/// all the same. Only one that closed between the list and the read is left out.
pub fn counts_as_unread(code: i32, is_there: bool) -> bool {
    code == TIMED_OUT || is_there
}

/// The element UI Automation found under a point. None: it found nothing. An
/// error (`code`, HRESULT) is not that: what is there is not known, so
/// nothing is posted to it either.
pub fn at_point<T>(found: Result<T, (i32, String)>) -> Result<Option<T>, String> {
    match found {
        Ok(e) => Ok(Some(e)),
        Err((code, _)) if code >= 0 => Ok(None), // no error, no element
        Err((TIMED_OUT, _)) => Err(NOTHING_DONE.into()),
        Err((_, why)) => Err(format!(
            "bad_command: nothing was done, the control at that point cannot be read ({why})"
        )),
    }
}

/// Bounds of one read, so a huge app cannot stall the session: it ends once
/// MAX_NODES elements are kept, or MAX_SEEN were looked at (kept or not).
pub const MAX_NODES: usize = 3000;
pub const MAX_SEEN: usize = 60_000;
pub const MAX_DEPTH: usize = 40;

/// What one read has used of its bounds, over all of the target's windows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Budget {
    pub kept: usize,
    pub seen: usize,
    /// Something lies deeper than MAX_DEPTH: the read went on without it.
    pub deeper: bool,
}

impl Budget {
    /// The read is over, whatever is left: after it, the list is not complete.
    pub fn spent(&self) -> bool {
        self.kept >= MAX_NODES || self.seen >= MAX_SEEN
    }

    /// The read left something out.
    pub fn cut_short(&self) -> bool {
        self.spent() || self.deeper
    }
}

/// One element of a window's cached subtree as the read walks it: the
/// backend's IUIAutomationElement.
pub trait Cached: Sized {
    /// UIA_IsOffscreenPropertyId: scrolled or collapsed out of view. None
    /// when it cannot be read.
    fn is_offscreen(&self) -> Option<bool>;
    /// UIA_IsPasswordPropertyId; unknown is a secret.
    fn is_password(&self) -> bool;
    /// UIA_HasKeyboardFocusPropertyId, or the element is the target's focus
    /// window (`mark_focus_window`).
    fn has_focus(&self) -> bool;
    /// BoundingRectangle as `[left, top, width, height]` in screen pixels.
    fn rect(&self) -> [i64; 4];
    fn children(&self) -> impl Iterator<Item = Self>;
}

/// Is an element its provider calls offscreen in view all the same, going by
/// its box? It is when the box is more than a line and centred in `view`:
/// what shows of the elements in view above it (None: nothing bounds it).
fn shown(rect: [i64; 4], view: Option<[i64; 4]>) -> bool {
    let (cx, cy) = (rect[0] + rect[2] / 2, rect[1] + rect[3] / 2);
    rect[2] > 1 && rect[3] > 1 && view.is_none_or(|v| cx >= v[0] && cy >= v[1] && cx < v[0] + v[2] && cy < v[1] + v[3])
}

/// `view` for what is under an element in view: the part of it the element's
/// box covers. A box with no area bounds nothing, and a box apart from
/// `view` (a menu opened beside its item) is in view by itself.
fn narrow(view: Option<[i64; 4]>, rect: [i64; 4]) -> Option<[i64; 4]> {
    if rect[2] <= 0 || rect[3] <= 0 {
        return view;
    }
    let Some(v) = view else { return Some(rect) };
    let (left, top) = (v[0].max(rect[0]), v[1].max(rect[1]));
    let (right, bottom) = (
        (v[0] + v[2]).min(rect[0] + rect[2]),
        (v[1] + v[3]).min(rect[1] + rect[3]),
    );
    Some(if right > left && bottom > top {
        [left, top, right - left, bottom - top]
    } else {
        rect
    })
}

/// A window's cached subtree to the pure structs. `read` reads one element
/// (told whether it is under a password field); its children are set here.
/// The root is read with `view` None.
///
/// An element scrolled or collapsed out of view is not listed: it would be
/// listed where it is not shown, and a long list scrolled to its end would
/// use up the read before its visible rows. It is out of view when UI
/// Automation calls it offscreen and its box bears that out (`shown`). A
/// provider also calls an element offscreen that has no size of its own and
/// is given the box of what holds it (Chromium: the hidden checkbox of a
/// drawn switch): that one is read as before.
///
/// An element out of view is looked at all the same, and kept when something
/// under it is in view (a page section scrolled away that holds a pinned
/// bar). A window's root is always kept, and an element that cannot say
/// whether it is offscreen is read as before.
///
/// A password field and the element with keyboard focus are always kept as
/// in view, out of view or not, and so are all their ancestors: keys typed
/// now land in the focused one, and the `secure_field` check before typing
/// (`privacy::types_into_secure`) must still see a focused or clicked
/// password field that is scrolled out of view.
///
/// The safety gate still reads the names of what is out of view: a weak
/// field name ("Expiry date") asks when "Card number" is on the page, also
/// scrolled away. So an element out of view among the first MAX_NODES looked
/// at (what the read kept before) is kept too, marked `offscreen`: never a
/// row of the element table, only of the gate's (`privacy::gate_table`).
/// Those do not count against MAX_NODES, which is for what is in view.
pub fn read_subtree<E: Cached>(
    e: &E,
    under_password: bool,
    depth: usize,
    view: Option<[i64; 4]>,
    budget: &mut Budget,
    read: &mut dyn FnMut(&E, bool) -> UiaElement,
) -> Option<UiaElement> {
    budget.seen += 1;
    let first_read = budget.seen <= MAX_NODES;
    let rect = e.rect();
    let in_view = depth == 0 || e.is_offscreen() != Some(true) || shown(rect, view);
    let listed = in_view || e.is_password() || e.has_focus();
    // A listed element counts against the read's bound before its children
    // are walked, so they see what is left of it.
    if listed {
        budget.kept += 1;
    }
    let mut children = Vec::new();
    if depth < MAX_DEPTH && !budget.spent() {
        let under = under_password || e.is_password();
        let view = if in_view { narrow(view, rect) } else { view };
        for c in e.children() {
            if budget.spent() {
                break;
            }
            children.extend(read_subtree(&c, under, depth + 1, view, budget, read));
        }
    } else if depth >= MAX_DEPTH && e.children().next().is_some() {
        budget.deeper = true;
    }
    if !listed && !first_read && children.is_empty() {
        return None;
    }
    let mut out = read(e, under_password);
    out.offscreen = !listed;
    out.first_read = first_read;
    out.children = children;
    name_list_arrow(&mut out);
    Some(out)
}

fn non_empty(s: &str) -> Option<&str> {
    (!s.trim().is_empty()).then_some(s)
}

/// `start_time` answers the start time of a pid (GetProcessTimes), so each
/// node carries the app instance it belongs to and the core can drop nodes
/// of any other process.
pub fn to_ax(e: &UiaElement, start_time: &dyn Fn(u32) -> Option<u64>) -> AxNode {
    let (title, label) = names(e);
    AxNode {
        role: role(e.control_type).to_string(),
        title: title.map(str::to_string),
        label: label.map(Cow::into_owned),
        placeholder: None,
        id: non_empty(&e.automation_id).map(str::to_string),
        value: if e.is_password {
            None
        } else {
            e.value
                .clone()
                .or_else(|| file_columns(e))
                .or_else(|| state(e).map(str::to_string))
        },
        enabled: e.is_enabled,
        secure: e.is_password,
        focused: e.has_keyboard_focus,
        owner: start_time(e.process_id).map(|start_time| TargetBinding {
            pid: e.process_id,
            start_time,
        }),
        rect: e.rect,
        dialog: !e.is_password && is_dialog(e),
        offscreen: e.offscreen,
        first_read: e.first_read,
        window: (e.top_window != 0).then_some(e.top_window as i64),
        children: if e.is_password {
            Vec::new()
        } else {
            let listed = e.children.iter().filter(|c| !is_file_column(e, c));
            listed.map(|c| to_ax(c, start_time)).collect()
        },
    }
}

/// Background mode posts keys to the target's focus window
/// (GetGUIThreadInfo) even while another app is in front, when UIA reports
/// no keyboard focus: a password edit that is that window counts as focused,
/// so it is known to take the typing. Only a password edit: any other window
/// may be a container (a browser page, a WPF or WinUI window) whose own focus
/// is somewhere inside it, and the focus reported to the brain's gate
/// (`ax_focus`) must be what really has it, else none.
pub fn mark_focus_window(e: &mut UiaElement, hwnd: isize) {
    if hwnd != 0 && e.native_window == hwnd && e.is_password {
        e.has_keyboard_focus = true;
    }
    for c in &mut e.children {
        mark_focus_window(c, hwnd);
    }
}

/// A BoundingRectangle (`[left, top, width, height]` in screen pixels) to
/// pixels of the frame that shows `region` (global points; on Windows the
/// client is per-monitor DPI aware, so points are physical pixels) at `frame`.
pub fn frame_rect(screen: [f64; 4], region: [f64; 4], frame: [u32; 2]) -> [i64; 4] {
    let sx = frame[0] as f64 / region[2];
    let sy = frame[1] as f64 / region[3];
    [
        ((screen[0] - region[0]) * sx).round() as i64,
        ((screen[1] - region[1]) * sy).round() as i64,
        (screen[2] * sx).round() as i64,
        (screen[3] * sy).round() as i64,
    ]
}

/// The live element the session picked from the table: walked with the same
/// rules as the table (other processes and password subtrees skipped), same
/// role and names, rect within a pixel. A password field is found by its
/// role and rect only, as the table lists it. None when it is gone.
pub fn locate<'a>(
    roots: &'a [UiaElement],
    el: &AxElement,
    start_time: &dyn Fn(u32) -> Option<u64>,
    target: TargetBinding,
) -> Option<&'a UiaElement> {
    fn walk<'a>(
        e: &'a UiaElement,
        el: &AxElement,
        start_time: &dyn Fn(u32) -> Option<u64>,
        target: TargetBinding,
    ) -> Option<&'a UiaElement> {
        if start_time(e.process_id) != Some(target.start_time) || e.process_id != target.pid {
            return None;
        }
        if e.offscreen {
            // Never a row of the table: only what is under it can match.
            return e.children.iter().find_map(|c| walk(c, el, start_time, target));
        }
        let close = |a: i64, b: i64| a.abs_diff(b) <= 1;
        let rect_close = |r: [i64; 4]| close(r[0], el.x) && close(r[1], el.y) && close(r[2], el.w) && close(r[3], el.h);
        if e.is_password {
            // Never anything under it.
            return (el.role == SECURE_ROLE && rect_close(e.rect)).then_some(e);
        }
        // The same names as `to_ax` gives, compared in place: a copy of the
        // element would copy everything under it as well.
        let (title, label) = names(e);
        if role(e.control_type) == el.role
            && title == el.title.as_deref()
            && label.as_deref() == el.label.as_deref()
            && non_empty(&e.automation_id) == el.id.as_deref()
            && rect_close(e.rect)
        {
            return Some(e);
        }
        e.children
            .iter()
            .filter(|c| !is_file_column(e, c))
            .find_map(|c| walk(c, el, start_time, target))
    }
    // Only in the window the line was planned for: a second window of the
    // app can hold the same button in the same place.
    let there = |r: &&UiaElement| r.top_window == 0 || el.window.is_none_or(|w| w == r.top_window as i64);
    roots.iter().filter(there).find_map(|r| walk(r, el, start_time, target))
}

/// A Windows Forms push button, by window class. It answers UI Automation only
/// when its click code is over, which for one that shows a dialog is when the
/// dialog closes; the same click as a posted message leaves both free.
pub fn is_forms_button(class: &str) -> bool {
    class.to_ascii_lowercase().starts_with("windowsforms10.button.")
}

/// A classic edit box, by window class. Text set through ValuePattern shows in
/// it, but a box with several lines does not tell its program (Windows sends
/// no EN_CHANGE for WM_SETTEXT there), which then goes on with the old text.
pub fn is_classic_edit(class: &str) -> bool {
    let class = class.to_ascii_lowercase();
    class == "edit" || class.starts_with("windowsforms10.edit.")
}

/// The text as a classic edit box takes it (its line break is "\r\n"); None
/// when a box with one line would drop the line breaks in it.
pub fn edit_text(text: &str, multiline: bool) -> Option<String> {
    if !multiline && text.contains(['\r', '\n']) {
        return None;
    }
    let lines = text.replace("\r\n", "\n").replace('\r', "\n");
    Some(lines.replace('\n', "\r\n"))
}

/// What a box shows after `typed` went in behind `before`: an error when it
/// kept the old text or took only a part. A program may write it another way
/// ("5" as "5.00"). Never says the text itself.
pub fn took_text(before: &str, typed: &str, shown: &str) -> Result<(), String> {
    let lines = |s: &str| s.replace("\r\n", "\n").replace('\r', "\n");
    let (before, typed, shown) = (lines(before), lines(typed), lines(shown));
    if typed.is_empty() {
        return Ok(());
    }
    if shown == before {
        return Err("type_not_delivered: the box did not take the text".into());
    }
    if let Some(took) = shown.strip_prefix(before.as_str())
        && took != typed
        && typed.starts_with(took)
    {
        return Err(format!(
            "type_not_delivered: the box took only the first {} of {} characters",
            took.chars().count(),
            typed.chars().count()
        ));
    }
    Ok(())
}

/// What the backend does through UI Automation for one action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UiaAct {
    Invoke,
    Toggle,
    Select,
    Expand,
    /// Only for a click by position on an open list or menu ([`crate::surface`]).
    Collapse,
    /// LegacyIAccessiblePattern.DoDefaultAction: the last press fallback.
    DefaultAction,
    Focus,
    /// ValuePattern.SetValue with the whole new value.
    SetValue(String),
}

impl UiaAct {
    /// `observed.via` for the result.
    pub fn via(&self) -> &'static str {
        match self {
            UiaAct::Invoke
            | UiaAct::Toggle
            | UiaAct::Select
            | UiaAct::Expand
            | UiaAct::Collapse
            | UiaAct::DefaultAction => "ax-press",
            UiaAct::Focus => "ax-focus",
            UiaAct::SetValue(_) => "ax-value",
        }
    }
}

/// Pick the pattern for an action, without the pointer. `current` is the
/// field's ValuePattern.Value read just before (never for a password field);
/// typed text is appended to it. A password field is only focused (`focus`
/// and `press`); the session types keys into it after the user's yes.
/// `background` is the session mode: in Background mode the client must not
/// steal foreground focus (#747), so actions whose whole point is focusing
/// (a password field's too) are refused with a recoverable
/// `background_focus` error the planner can work around (invoke by
/// coordinate, or switch modes). Invoke/SetValue still run: refusing
/// them would break background element work entirely, and whether the
/// target window incidentally activates is the app's doing, reported
/// honestly in the issue thread for the maintainer's call.
pub fn plan_act(e: &UiaElement, action: &AxAction, current: Option<&str>, background: bool) -> Result<UiaAct, String> {
    if background && e.is_password {
        // Every action on it would focus it: click it, then type.
        return Err(SECURE_BACKGROUND_FOCUS.into());
    }
    if background {
        let wants_focus = match action {
            AxAction::Focus => true,
            // Press on a field plans to Focus (below): same refusal.
            AxAction::Press => matches!(role(e.control_type), "field" | "combobox" | "document"),
            AxAction::Insert(_) => false,
        };
        if wants_focus {
            return Err("background_focus: focusing would steal the foreground in Background mode; use coordinates or Drive mode".into());
        }
    }
    if e.is_password {
        return match action {
            AxAction::Focus | AxAction::Press => Ok(UiaAct::Focus),
            AxAction::Insert(_) => Err("bad_command: secure text fields are never read or typed by element".into()),
        };
    }
    let p = e.patterns;
    let field = matches!(role(e.control_type), "field" | "combobox" | "document");
    Ok(match action {
        AxAction::Focus => UiaAct::Focus,
        AxAction::Press if p.invoke => UiaAct::Invoke,
        AxAction::Press if p.toggle => UiaAct::Toggle,
        AxAction::Press if p.selection_item => UiaAct::Select,
        AxAction::Press if p.expand_collapse => UiaAct::Expand,
        // "press #N" on a text field focuses it (the planner prompt says so).
        AxAction::Press if field => UiaAct::Focus,
        // Only when no modern pattern is there: one action, chosen here, never a try-and-fall-through.
        AxAction::Press if p.default_action => UiaAct::DefaultAction,
        AxAction::Press => return Err("bad_command: element has no press action".into()),
        AxAction::Insert(text) if p.value => {
            let current = current.ok_or("bad_command: could not read the current field value")?;
            UiaAct::SetValue(format!("{current}{text}"))
        }
        AxAction::Insert(_) => return Err("bad_command: element takes no text".into()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use freefall_client_core::backend::may_have_worked;
    use freefall_client_core::privacy::element_table;

    #[test]
    fn a_document_is_not_a_text_field() {
        // The brain treats "field" as a text field that keeps focus; a
        // Document is a whole web page or document.
        assert_eq!(role(control::DOCUMENT), "document");
        assert_eq!(role(control::EDIT), "field");
    }

    #[test]
    fn maps_controls_lists_password_fields_by_role_and_frame_only_and_never_other_processes() {
        let me = TargetBinding {
            pid: 10,
            start_time: 99,
        };
        let el = |control_type, name: &str, pid, rect| UiaElement {
            control_type,
            name: name.into(),
            is_enabled: true,
            process_id: pid,
            rect,
            ..Default::default()
        };
        let mut pw = el(control::EDIT, "Password", 10, [0, 40, 100, 20]);
        pw.is_password = true;
        pw.value = Some("hunter2".into());
        let mut window = el(control::WINDOW, "Sign in", 10, [0, 0, 400, 300]);
        window.children = vec![
            el(control::EDIT, "User", 10, [0, 10, 100, 20]),
            pw,
            el(control::BUTTON, "OK", 10, [0, 80, 50, 20]),
            el(control::BUTTON, "Injected", 11, [0, 120, 50, 20]),
        ];
        let start = |pid: u32| Some(if pid == 10 { 99 } else { 1 });
        let node = to_ax(&window, &start);
        assert_eq!(node.children[1].value, None);
        let (table, _) = element_table(&[node], me, [400, 300]);
        let names: Vec<_> = table.iter().map(|e| (e.role.as_str(), e.title.clone())).collect();
        assert_eq!(
            names,
            vec![
                ("field", Some("User".to_string())),
                ("password", None),
                ("button", Some("OK".to_string()))
            ]
        );
        // The password row: role and frame only, never its name or value.
        assert_eq!((table[1].x, table[1].y, table[1].w, table[1].h), (0, 40, 100, 20));
        let listed = format!("{table:?}");
        assert!(!listed.contains("hunter2") && !listed.contains("Password"), "{listed}");
        assert_eq!(role(control::SPLIT_BUTTON), "button");
        assert_eq!(role(12345), "group");
    }

    #[test]
    fn a_button_in_a_dialog_carries_its_text() {
        let me = TargetBinding {
            pid: 10,
            start_time: 99,
        };
        let start = |pid: u32| (pid == 10).then_some(99);
        let el = |control_type, name: &str, rect| UiaElement {
            control_type,
            name: name.into(),
            is_enabled: true,
            process_id: 10,
            rect,
            ..Default::default()
        };
        type Mark = fn(&mut UiaElement);
        let dialogs: [(&str, Mark); 4] = [
            ("IsDialog", |d| d.is_dialog = true),
            ("modal window", |d| d.is_modal = true),
            ("Win32 dialog box", |d| d.class_name = DIALOG_CLASS.into()),
            ("pane with IsDialog (a web dialog)", |d| {
                d.control_type = 50033; // Pane
                d.is_dialog = true;
            }),
        ];
        for (what, mark) in dialogs {
            let mut d = el(control::WINDOW, "Delete report?", [50, 50, 300, 200]);
            mark(&mut d);
            d.children = vec![
                el(control::TEXT, "This cannot be undone.", [60, 60, 200, 20]),
                el(control::BUTTON, "OK", [60, 150, 50, 20]),
            ];
            let mut main = el(control::WINDOW, "Reports", [0, 0, 400, 300]);
            main.children = vec![el(control::BUTTON, "New", [10, 10, 50, 20]), d];
            let (table, _) = element_table(&[to_ax(&main, &start)], me, [400, 300]);
            let dialog = |t: &str| {
                table
                    .iter()
                    .find(|e| e.title.as_deref() == Some(t))
                    .unwrap()
                    .dialog
                    .clone()
            };
            assert_eq!(
                dialog("OK").as_deref(),
                Some("Delete report? This cannot be undone."),
                "{what}"
            );
            assert_eq!(dialog("New"), None, "{what}: outside the dialog");
        }
        // An ordinary window, and a pane that only has the dialog class name, are not dialogs.
        let mut pane = el(50033, "x", [0, 0, 1, 1]);
        pane.class_name = DIALOG_CLASS.into();
        assert!(!is_dialog(&el(control::WINDOW, "Reports", [0, 0, 1, 1])) && !is_dialog(&pane));
    }

    #[test]
    fn a_hung_app_is_given_up_on_soon_and_background_never_focuses() {
        let (background, drive) = (client_settings(true), client_settings(false));
        // Windows' own default is 20 s per question.
        assert!(background.timeout_ms <= 2_000 && drive.timeout_ms <= 2_000);
        assert!(!background.focus_first && drive.focus_first);
        assert!(NO_ANSWER.starts_with("app_not_responding: "));
    }

    #[test]
    fn what_may_have_happened_all_the_same_counts_as_done() {
        // The task window and the session's own record go on from it.
        assert!(may_have_worked(NO_ANSWER));
        assert!(may_have_worked(&took_text("", "report", "rep").unwrap_err()));
        for nothing in [
            NOTHING_DONE,
            "stale_target",
            "element_disabled",
            crate::winlist::MAY_BE_PASSWORD,
        ] {
            assert!(!may_have_worked(nothing), "{nothing}");
        }
    }

    #[test]
    fn a_window_that_cannot_be_read_counts_while_it_is_there() {
        const E_FAIL: i32 = 0x8000_4005_u32 as i32;
        assert!(counts_as_unread(TIMED_OUT, false));
        assert!(counts_as_unread(E_FAIL, true), "its password field was not seen");
        assert!(!counts_as_unread(E_FAIL, false), "it closed");
    }

    #[test]
    fn a_point_that_cannot_be_read_is_not_an_empty_one() {
        const E_FAIL: i32 = 0x8000_4005_u32 as i32;
        assert_eq!(at_point(Ok(1)), Ok(Some(1)));
        assert_eq!(at_point::<i32>(Err((0, String::new()))), Ok(None));
        assert_eq!(
            at_point::<i32>(Err((TIMED_OUT, String::new()))),
            Err(NOTHING_DONE.into())
        );
        let why = at_point::<i32>(Err((E_FAIL, "failed".into()))).unwrap_err();
        assert!(why.starts_with("bad_command: nothing was done"), "{why}");
    }

    #[test]
    fn a_window_that_does_not_answer_counts_as_a_password_field() {
        use freefall_client_core::privacy::{gate_table, secure_rects, types_into_secure};
        let (window, me) = fixture();
        let start = |pid: u32| (pid == me.pid).then_some(me.start_time);
        let hung = to_ax(&unread_window(7, me.pid, [0, 0, 400, 300]), &start);
        let roots = [hung];
        assert!(types_into_secure(&roots, me, None), "typing asks");
        assert_eq!(secure_rects(&roots, me), [[0, 0, 400, 300]], "nothing is drawn there");
        let (table, _) = element_table(&roots, me, [400, 300]);
        assert!(table.is_empty() && gate_table(&roots, me, [400, 300], &table).is_empty());
        // Nor can an element line find it.
        let (table, _) = element_table(&[to_ax(&window, &start)], me, [400, 300]);
        for el in &table {
            assert!(locate(&[unread_window(7, me.pid, [el.x, el.y, el.w, el.h])], el, &start, me).is_none());
        }
    }

    #[test]
    fn the_arrow_of_a_drop_down_list_says_whose_it_is() {
        let name = |class: &str, list: &str, id: &str| {
            let mut e = UiaElement {
                control_type: control::COMBO_BOX,
                class_name: class.into(),
                name: list.into(),
                children: vec![UiaElement {
                    control_type: control::BUTTON,
                    name: "Open".into(),
                    automation_id: id.into(),
                    ..Default::default()
                }],
                ..Default::default()
            };
            name_list_arrow(&mut e);
            e.children.remove(0).name
        };
        assert_eq!(name("ComboBox", "File name:", ""), "File name: list");
        assert_eq!(name("WindowsForms10.COMBOBOX.app.0.1", "Size", ""), "Size: list");
        assert_eq!(name("ComboBox", "", ""), "list");
        assert_eq!(name("AppControlHost", "File name:", "DropDown"), "File name: list");
        assert_eq!(name("ComboBox", "Size", "help"), "Open");
        assert_eq!(name("search combobox", "Search", ""), "Open", "a web page's own button");
        // The read gives it that name.
        let mut list = fake(
            control::COMBO_BOX,
            "File name:",
            [0, 0, 100, 20],
            vec![fake(control::BUTTON, "Open", [80, 0, 20, 20], vec![])],
        );
        list.class = "ComboBox";
        assert_eq!(read_fake(&list).0.children[0].name, "File name: list");
    }

    #[test]
    fn a_file_in_explorer_is_one_row_with_its_columns() {
        let me = TargetBinding {
            pid: 42,
            start_time: 1000,
        };
        let el = |control_type, name: &str, class: &str, value: Option<&str>, rect| UiaElement {
            control_type,
            name: name.into(),
            class_name: class.into(),
            value: value.map(Into::into),
            is_enabled: true,
            process_id: 42,
            rect,
            ..Default::default()
        };
        let mut file = el(control::LIST_ITEM, "report", "UIItem", None, [174, 0, 598, 24]);
        let column = |id: &str, name, value| UiaElement {
            automation_id: id.into(),
            ..el(control::EDIT, name, "UIProperty", Some(value), [196, 0, 200, 19])
        };
        file.children = vec![
            column("System.ItemNameDisplay", "Name", "report"),
            column(
                "System.DateModified",
                "Date modified",
                "\u{200e}12/22/2026 \u{200f}3:05 AM",
            ),
            column("System.ItemTypeText", "Type", "Text Document"),
            column("System.Size", "Size", "1 KB"),
        ];
        let start = |_| Some(1000);
        let rows = |e: &UiaElement| -> Vec<(String, Option<String>, Option<String>)> {
            let (table, _) = element_table(&[to_ax(e, &start)], me, [1920, 1080]);
            table.into_iter().map(|e| (e.role, e.title, e.value)).collect()
        };
        let row = |role: &str, title: &str, value: Option<&str>| {
            (role.to_string(), Some(title.to_string()), value.map(str::to_string))
        };
        let says = "12/22/2026 3:05 AM, Text Document, 1 KB";
        assert_eq!(rows(&file), [row("row", "report", Some(says))]);
        // An element line cannot name a column either.
        let (table, _) = element_table(&[to_ax(&file.children[1], &start)], me, [1920, 1080]);
        assert!(locate(std::slice::from_ref(&file), &table[0], &start, me).is_none());
        // One with the keyboard, or a password field, is never hidden.
        file.children[3].has_keyboard_focus = true;
        file.children[2].is_password = true;
        let shown = rows(&file);
        assert!(shown.contains(&row("field", "Size", Some("1 KB"))) && shown.iter().any(|r| r.0 == SECURE_ROLE));
        // A text box of another app inside a row stays a field.
        let mut task = el(control::LIST_ITEM, "Task", "ListBoxItem", None, [174, 0, 598, 24]);
        task.children = vec![el(control::EDIT, "Note", "TextBox", Some("call"), [196, 0, 200, 19])];
        assert_eq!(
            rows(&task),
            [row("row", "Task", None), row("field", "Note", Some("call"))]
        );
    }

    #[test]
    fn the_table_says_whether_a_switch_is_on() {
        let shown = |control_type, toggle, selected| {
            let e = UiaElement {
                control_type,
                toggle,
                selected,
                ..Default::default()
            };
            to_ax(&e, &|_| None).value
        };
        for (toggle, says) in [(0, "0"), (1, "1"), (2, "2")] {
            for kind in [control::CHECK_BOX, control::BUTTON, control::MENU_ITEM] {
                assert_eq!(shown(kind, Some(toggle), None).as_deref(), Some(says));
            }
        }
        assert_eq!(shown(control::CHECK_BOX, Some(9), None), None, "not a state we know");
        assert_eq!(shown(control::RADIO_BUTTON, None, Some(true)).as_deref(), Some("1"));
        assert_eq!(shown(control::RADIO_BUTTON, None, Some(false)).as_deref(), Some("0"));
        assert_eq!(shown(control::TAB_ITEM, None, Some(true)).as_deref(), Some("1"));
        assert_eq!(shown(control::TAB_ITEM, None, Some(false)), None);
        assert_eq!(shown(control::LIST_ITEM, None, Some(true)), None);
        assert_eq!(shown(control::BUTTON, None, None), None);
        // A field's own text comes first, and a password field says nothing.
        let field = UiaElement {
            control_type: control::COMBO_BOX,
            value: Some("Blue".into()),
            toggle: Some(1),
            ..Default::default()
        };
        assert_eq!(to_ax(&field, &|_| None).value.as_deref(), Some("Blue"));
        let secret = UiaElement {
            is_password: true,
            ..field
        };
        assert_eq!(to_ax(&secret, &|_| None).value, None);
    }

    #[test]
    fn a_field_is_called_what_the_screen_calls_it() {
        let shown = |name: &str, beside: &str, help: &str| {
            let e = UiaElement {
                control_type: control::EDIT,
                name: name.into(),
                labeled_by: beside.into(),
                help_text: help.into(),
                ..Default::default()
            };
            let n = to_ax(&e, &|_| None);
            (n.title.unwrap_or_default(), n.label.unwrap_or_default())
        };
        let is = |title: &str, label: &str| (title.to_string(), label.to_string());
        assert_eq!(shown("", "Account name", ""), is("Account name", ""));
        assert_eq!(
            shown("", "Account name", "As on the card"),
            is("Account name", "As on the card")
        );
        assert_eq!(
            shown("txtAccount", "Account name", ""),
            is("txtAccount", "Account name")
        );
        // The help text stays: the gate reads it.
        assert_eq!(
            shown("txtNo", "Number", "Card number"),
            is("txtNo", "Number. Card number")
        );
        assert_eq!(shown("Name", "Name", "Help"), is("Name", "Help"));
        assert_eq!(shown("Name", " ", ""), is("Name", ""));
        assert!(reads_label(control::EDIT, false, false));
        assert!(!reads_label(control::EDIT, true, false) && !reads_label(control::EDIT, false, true));
        assert!(!reads_label(control::BUTTON, false, false), "a button names itself");
        // An element line finds the field by those names.
        let (mut window, me) = fixture();
        let start = |pid: u32| (pid == me.pid).then_some(me.start_time);
        window.children[1].name.clear();
        window.children[1].labeled_by = "Account name".into();
        let (table, _) = element_table(&[to_ax(&window, &start)], me, [400, 300]);
        let field = table.iter().find(|e| e.role == "field").unwrap();
        assert_eq!(field.title.as_deref(), Some("Account name"));
        assert_eq!(
            locate(std::slice::from_ref(&window), field, &start, me).unwrap().handle,
            1
        );
    }

    #[test]
    fn locate_asks_once_per_element_and_keeps_its_one_pixel() {
        let (mut window, me) = fixture();
        let start = |_: u32| Some(me.start_time);
        let (table, _) = element_table(&[to_ax(&window, &start)], me, [400, 300]);
        let mut button = table.into_iter().find(|e| e.role == "button").unwrap();
        let calls = std::cell::Cell::new(0);
        let counted = |pid| {
            calls.set(calls.get() + 1);
            start(pid)
        };
        assert!(locate(std::slice::from_ref(&window), &button, &counted, me).is_some());
        assert_eq!(calls.get(), 4, "the window, the password field, the field, the button");
        window.children[2].rect[0] = i64::MIN;
        button.x = i64::MIN + 1;
        assert!(locate(std::slice::from_ref(&window), &button, &start, me).is_some());
        for x in [i64::MIN + 2, 0, i64::MAX] {
            button.x = x;
            assert!(locate(std::slice::from_ref(&window), &button, &start, me).is_none());
        }
    }

    #[test]
    fn classic_controls_are_told_by_class() {
        assert!(is_forms_button("WindowsForms10.BUTTON.app.0.141b42a_r8_ad1"));
        for other in ["Button", "WindowsForms10.EDIT.app.0.1", "MyButton", ""] {
            assert!(!is_forms_button(other), "{other}");
        }
        assert!(is_classic_edit("Edit") && is_classic_edit("WindowsForms10.EDIT.app.0.1"));
        for other in [
            "RichEdit20W",
            "RICHEDIT50W",
            "Scintilla",
            "WindowsForms10.BUTTON.app.0.1",
        ] {
            assert!(!is_classic_edit(other), "{other}");
        }
        assert_eq!(edit_text("a\nb\r\nc", true).as_deref(), Some("a\r\nb\r\nc"));
        assert_eq!(edit_text("a\nb", false), None);
        assert_eq!(edit_text("ab", false).as_deref(), Some("ab"));
    }

    #[test]
    fn a_box_that_keeps_its_text_or_cuts_the_new_one_is_said() {
        assert_eq!(took_text("a", "b", "ab"), Ok(()));
        assert_eq!(took_text("a", "b\nc", "ab\r\nc"), Ok(()));
        assert_eq!(took_text("", "5", "5.00"), Ok(()), "written another way");
        assert_eq!(took_text("a", "", "a"), Ok(()), "nothing was typed");
        assert!(took_text("3", "5", "3").is_err());
        let cut = took_text("report", " two shopping", "report two").unwrap_err();
        assert_eq!(
            cut,
            "type_not_delivered: the box took only the first 4 of 13 characters"
        );
        assert!(!cut.contains("shopping"));
    }

    #[test]
    fn rects_map_into_the_frame() {
        // A 2560-wide region shown in a 1280-wide frame, offset by its origin.
        assert_eq!(
            frame_rect([300.0, 200.0, 100.0, 40.0], [100.0, 100.0, 2560.0, 1600.0], [1280, 800]),
            [100, 50, 50, 20]
        );
        assert_eq!(
            frame_rect([0.0, 0.0, 10.0, 10.0], [0.0, 0.0, 100.0, 100.0], [100, 100]),
            [0, 0, 10, 10]
        );
    }

    fn fixture() -> (UiaElement, TargetBinding) {
        let me = TargetBinding {
            pid: 10,
            start_time: 99,
        };
        let mut field = UiaElement {
            handle: 1,
            control_type: control::EDIT,
            name: "Name".into(),
            is_enabled: true,
            process_id: 10,
            rect: [10, 20, 200, 24],
            ..Default::default()
        };
        field.patterns.value = true;
        let mut button = UiaElement {
            handle: 2,
            control_type: control::BUTTON,
            name: "Press me".into(),
            is_enabled: true,
            process_id: 10,
            rect: [10, 100, 90, 30],
            ..Default::default()
        };
        button.patterns.invoke = true;
        let mut pw = UiaElement {
            handle: 3,
            control_type: control::EDIT,
            name: "Press me".into(),
            is_password: true,
            is_enabled: true,
            process_id: 10,
            rect: [10, 100, 90, 30],
            ..Default::default()
        };
        pw.patterns = Patterns {
            invoke: true,
            value: true,
            ..Default::default()
        };
        let window = UiaElement {
            handle: 0,
            control_type: control::WINDOW,
            name: "Fixture".into(),
            is_enabled: true,
            process_id: 10,
            rect: [0, 0, 400, 300],
            children: vec![pw, field, button],
            ..Default::default()
        };
        (window, me)
    }

    #[test]
    fn locate_finds_the_table_element_and_never_a_password_field() {
        let (window, me) = fixture();
        let start = |pid: u32| (pid == 10).then_some(99);
        let (table, _) = element_table(&[to_ax(&window, &start)], me, [400, 300]);
        let button = table.iter().find(|e| e.role == "button").unwrap();
        // The password field has the same name and rect; it is skipped, the button found.
        assert_eq!(
            locate(std::slice::from_ref(&window), button, &start, me)
                .unwrap()
                .handle,
            2
        );
        let mut moved = button.clone();
        moved.y += 5;
        assert!(locate(std::slice::from_ref(&window), &moved, &start, me).is_none());
        let reused = TargetBinding { pid: 10, start_time: 1 };
        assert!(
            locate(std::slice::from_ref(&window), button, &start, reused).is_none(),
            "pid reused"
        );
        // The password row is found by role and rect (for focus #N and a
        // confirmed type #N), never by a name.
        let pw = table.iter().find(|e| e.role == "password").unwrap();
        assert_eq!(pw.title, None);
        assert_eq!(locate(std::slice::from_ref(&window), pw, &start, me).unwrap().handle, 3);
    }

    #[test]
    fn locate_stays_in_the_window_the_element_was_read_from() {
        // Two windows of the app with the same button in the same place.
        let (mut front, me) = fixture();
        let mut back = front.clone();
        (front.top_window, back.top_window) = (0x10, 0x20);
        back.children[2].handle = 9;
        let start = |pid: u32| (pid == 10).then_some(99);
        let (table, _) = element_table(&[to_ax(&back, &start)], me, [400, 300]);
        let button = table.iter().find(|e| e.role == "button").unwrap();
        assert_eq!(button.window, Some(0x20));
        let both = [front, back];
        assert_eq!(locate(&both, button, &start, me).unwrap().handle, 9);
        assert!(locate(&both[..1], button, &start, me).is_none(), "its window closed");
    }

    #[test]
    fn the_focus_window_marks_a_password_edit_focused() {
        let (mut window, me) = fixture();
        window.children[0].native_window = 0x1234;
        window.children[1].native_window = 0x5678;
        let start = |pid: u32| (pid == 10).then_some(99);
        let typing_secure =
            |w: &UiaElement| freefall_client_core::privacy::types_into_secure(&[to_ax(w, &start)], me, None);
        assert!(!typing_secure(&window));
        let mut plain = window.clone();
        mark_focus_window(&mut plain, 0x5678);
        assert!(!typing_secure(&plain), "the Name field has focus");
        // A focus window that is not a password edit may be a container whose
        // own focus is inside it: never reported to the gate as the focus.
        assert!(!plain.children[1].has_keyboard_focus);
        assert_eq!(
            freefall_client_core::privacy::focused_element(&[to_ax(&plain, &start)], me),
            None
        );
        mark_focus_window(&mut window, 0x1234);
        assert!(window.children[0].has_keyboard_focus);
        assert!(typing_secure(&window), "the password edit is the focus window");
        mark_focus_window(&mut window, 0);
        let mut fg = fixture().0;
        fg.children[0].has_keyboard_focus = true; // UIA HasKeyboardFocus, app in front
        assert!(typing_secure(&fg));
    }

    #[test]
    fn actions_pick_a_pattern_without_the_pointer() {
        let (window, _) = fixture();
        let [pw, field, button] = [&window.children[0], &window.children[1], &window.children[2]];
        assert_eq!(plan_act(button, &AxAction::Press, None, false).unwrap(), UiaAct::Invoke);
        assert_eq!(
            plan_act(button, &AxAction::Focus, None, false).unwrap().via(),
            "ax-focus"
        );
        assert!(plan_act(button, &AxAction::Insert("x".into()), None, false).is_err());
        assert_eq!(plan_act(field, &AxAction::Press, None, false).unwrap(), UiaAct::Focus);
        let insert = AxAction::Insert("lo".into());
        let set = plan_act(field, &insert, Some("hel"), false).unwrap();
        assert_eq!((set.via(), set), ("ax-value", UiaAct::SetValue("hello".into())));
        let empty = plan_act(field, &insert, Some(""), false).unwrap();
        assert_eq!(empty, UiaAct::SetValue("lo".into()));
        assert!(plan_act(field, &insert, None, false).is_err());
        assert!(plan_act(pw, &AxAction::Insert("secret".into()), Some(""), false).is_err());
        assert_eq!(plan_act(pw, &AxAction::Press, None, false).unwrap(), UiaAct::Focus);
        assert_eq!(plan_act(pw, &AxAction::Focus, None, false).unwrap(), UiaAct::Focus);
        // Background: every action on a password field would focus it and
        // steal the foreground: refused with the click-then-type hint.
        for a in [AxAction::Press, AxAction::Focus, AxAction::Insert("secret".into())] {
            assert_eq!(plan_act(pw, &a, Some(""), true).unwrap_err(), SECURE_BACKGROUND_FOCUS);
        }
        let mut check = UiaElement {
            control_type: control::CHECK_BOX,
            ..Default::default()
        };
        check.patterns.toggle = true;
        assert_eq!(plan_act(&check, &AxAction::Press, None, false).unwrap(), UiaAct::Toggle);
        let text = UiaElement {
            control_type: control::TEXT,
            ..Default::default()
        };
        assert!(plan_act(&text, &AxAction::Press, None, false).is_err());
    }

    #[test]
    fn default_action_is_the_last_press_fallback_and_never_for_passwords() {
        // A classic Win32 control with only LegacyIAccessible: pressable without the pointer.
        let mut legacy = UiaElement {
            control_type: control::BUTTON,
            ..Default::default()
        };
        legacy.patterns.default_action = true;
        let act = plan_act(&legacy, &AxAction::Press, None, false).unwrap();
        assert_eq!((act.via(), act), ("ax-press", UiaAct::DefaultAction));
        // A modern pattern always wins; a text field is still focused, not "pressed".
        legacy.patterns.invoke = true;
        assert_eq!(
            plan_act(&legacy, &AxAction::Press, None, false).unwrap(),
            UiaAct::Invoke
        );
        let mut field = UiaElement {
            control_type: control::EDIT,
            ..Default::default()
        };
        field.patterns.default_action = true;
        assert_eq!(plan_act(&field, &AxAction::Press, None, false).unwrap(), UiaAct::Focus);
        // Never on a password field, and never for typing.
        let mut pw = UiaElement {
            control_type: control::EDIT,
            is_password: true,
            ..Default::default()
        };
        pw.patterns.default_action = true;
        assert_eq!(
            plan_act(&pw, &AxAction::Press, None, false).unwrap(),
            UiaAct::Focus,
            "focus only"
        );
        let mut other = UiaElement {
            control_type: control::BUTTON,
            ..Default::default()
        };
        other.patterns.default_action = true;
        assert!(plan_act(&other, &AxAction::Insert("x".into()), None, false).is_err());
    }

    #[test]
    fn values_are_read_for_plain_fields_only() {
        assert!(reads_value(control::EDIT, false, false));
        assert!(!reads_value(control::EDIT, true, false), "password field");
        assert!(!reads_value(control::EDIT, false, true), "under a password field");
        assert!(!reads_value(control::BUTTON, false, false));
        assert!(!reads_value(control::DOCUMENT, false, false), "documents can be huge");
        assert_eq!(clip_value(&"x".repeat(500)).len(), MAX_VALUE_CHARS);
        assert!(
            !property::CACHED.contains(&30045) && !property::DIALOG.contains(&30045),
            "the value is never in the cache request"
        );
    }
    #[test]
    fn background_refuses_focus_stealing_actions() {
        // #747: in Background mode, Focus and Press-on-a-field (which plans
        // to Focus) would steal the foreground window. Refuse recoverably.
        let button = UiaElement {
            control_type: control::BUTTON,
            patterns: Patterns {
                invoke: true,
                ..Default::default()
            },
            ..Default::default()
        };
        let field = UiaElement {
            control_type: control::EDIT,
            patterns: Patterns {
                value: true,
                ..Default::default()
            },
            ..Default::default()
        };
        let err = plan_act(&button, &AxAction::Focus, None, true).unwrap_err();
        assert!(err.starts_with("background_focus"), "{err}");
        let err = plan_act(&field, &AxAction::Press, None, true).unwrap_err();
        assert!(err.starts_with("background_focus"), "{err}");
        // Invoke and SetValue still run in Background.
        assert_eq!(plan_act(&button, &AxAction::Press, None, true).unwrap(), UiaAct::Invoke);
        assert!(matches!(
            plan_act(&field, &AxAction::Insert("x".into()), Some(""), true).unwrap(),
            UiaAct::SetValue(_)
        ));
        // Drive mode (background=false) keeps Focus.
        assert_eq!(plan_act(&button, &AxAction::Focus, None, false).unwrap(), UiaAct::Focus);
    }

    const LIST: i32 = 50008;
    const TOOL_BAR: i32 = 50021;
    const GROUP: i32 = 50026;

    /// A cached element as its provider reports it, for `read_subtree`.
    #[derive(Default)]
    struct Fake {
        control_type: i32,
        name: String,
        class: &'static str,
        offscreen: Option<bool>,
        password: bool,
        focused: bool,
        rect: [i64; 4],
        children: Vec<Fake>,
    }

    impl Cached for &Fake {
        fn is_offscreen(&self) -> Option<bool> {
            self.offscreen
        }
        fn is_password(&self) -> bool {
            self.password
        }
        fn has_focus(&self) -> bool {
            self.focused
        }
        fn rect(&self) -> [i64; 4] {
            self.rect
        }
        fn children(&self) -> impl Iterator<Item = Self> {
            self.children.iter()
        }
    }

    /// An element in view.
    fn fake(control_type: i32, name: &str, rect: [i64; 4], children: Vec<Fake>) -> Fake {
        Fake {
            control_type,
            name: name.into(),
            offscreen: Some(false),
            rect,
            children,
            ..Default::default()
        }
    }

    /// Called offscreen by its provider, with all that is under it.
    fn out(mut e: Fake) -> Fake {
        e.offscreen = Some(true);
        e.children = e.children.into_iter().map(out).collect();
        e
    }

    /// One read of a window of pid 10, as the backend does it: what is kept,
    /// what the read used of its bounds, and which elements `read` was told
    /// are under a password field.
    fn read_fake(root: &Fake) -> (UiaElement, Budget, Vec<String>) {
        let (mut budget, mut under) = (Budget::default(), Vec::new());
        let e = read_subtree(&root, false, 0, None, &mut budget, &mut |e: &&Fake, under_password| {
            if under_password {
                under.push(e.name.clone());
            }
            UiaElement {
                control_type: e.control_type,
                name: e.name.clone(),
                class_name: e.class.into(),
                is_enabled: true,
                is_password: e.password,
                has_keyboard_focus: e.focused,
                process_id: 10,
                rect: e.rect,
                ..Default::default()
            }
        })
        .expect("a window's root is always kept");
        (e, budget, under)
    }

    /// The children of a kept element: name, and whether it is out of view.
    fn kept(e: &UiaElement) -> Vec<(&str, bool)> {
        e.children.iter().map(|c| (c.name.as_str(), c.offscreen)).collect()
    }

    /// The table of one kept window, each row as "role title".
    fn listed(e: &UiaElement, frame: [u32; 2]) -> Vec<String> {
        let me = TargetBinding {
            pid: 10,
            start_time: 99,
        };
        let (table, _) = element_table(&[to_ax(e, &|_| Some(99))], me, frame);
        table
            .iter()
            .map(|e| format!("{} {}", e.role, e.title.as_deref().unwrap_or_default()))
            .collect()
    }

    #[test]
    fn what_is_scrolled_or_collapsed_out_of_view_is_not_listed() {
        // A browser whose page is scrolled: the link "Pricing" is above the
        // page, so its rect lies over the address field. A closed combo box
        // has its options all the same, where its open list would be: over
        // the Send button.
        let options = fake(
            LIST,
            "Country",
            [120, 424, 200, 40],
            vec![
                fake(control::LIST_ITEM, "Albania", [120, 424, 200, 20], vec![]),
                fake(control::LIST_ITEM, "Belgium", [120, 444, 200, 20], vec![]),
            ],
        );
        let window = fake(
            control::WINDOW,
            "Example - Browser",
            [0, 0, 1280, 800],
            vec![
                fake(
                    TOOL_BAR,
                    "Toolbar",
                    [0, 30, 1280, 60],
                    vec![
                        fake(control::BUTTON, "Back", [8, 40, 32, 32], vec![]),
                        fake(control::EDIT, "Address and search bar", [100, 40, 900, 32], vec![]),
                    ],
                ),
                fake(
                    control::DOCUMENT,
                    "Example",
                    [0, 90, 1280, 710],
                    vec![
                        out(fake(control::HYPERLINK, "Pricing", [120, 50, 80, 20], vec![])),
                        fake(control::HYPERLINK, "Docs", [120, 300, 60, 20], vec![]),
                        fake(control::COMBO_BOX, "Country", [120, 400, 200, 24], vec![out(options)]),
                        fake(control::BUTTON, "Send", [120, 430, 80, 30], vec![]),
                    ],
                ),
            ],
        );
        let (e, budget, _) = read_fake(&window);
        assert_eq!(
            listed(&e, [1280, 800]),
            [
                "button Back",
                "field Address and search bar",
                "document Example",
                "link Docs",
                "combobox Country",
                "button Send"
            ]
        );
        assert_eq!(
            budget,
            Budget {
                kept: 8,
                seen: 12,
                deeper: false
            }
        );
    }

    #[test]
    fn a_long_list_scrolled_to_its_end_still_lists_what_is_in_view() {
        // 4000 rows, each with its text. The last ten show; the others are
        // scrolled out above the list, more of them than a read keeps. OK
        // comes after the list.
        let rows = (0..4000i64)
            .map(|i| {
                let (name, rect) = (format!("Row {i}"), [20, 100 + (i - 3990) * 20, 300, 20]);
                let row = fake(
                    control::LIST_ITEM,
                    &name,
                    rect,
                    vec![fake(control::TEXT, &name, rect, vec![])],
                );
                if i < 3990 { out(row) } else { row }
            })
            .collect();
        let window = fake(
            control::WINDOW,
            "Picker",
            [0, 0, 1280, 800],
            vec![
                fake(LIST, "Items", [20, 100, 300, 200], rows),
                fake(control::BUTTON, "OK", [1100, 740, 80, 30], vec![]),
            ],
        );
        let (e, budget, _) = read_fake(&window);
        let rows = listed(&e, [1280, 800]);
        let shown: Vec<_> = rows.iter().filter(|r| r.starts_with("row ")).collect();
        assert_eq!(
            (shown.len(), shown[0].as_str(), shown[9].as_str()),
            (10, "row Row 3990", "row Row 3999")
        );
        assert!(rows.iter().any(|r| r == "button OK"), "{rows:?}");
        // The 7980 elements out of view were looked at, and none was kept.
        assert_eq!(
            budget,
            Budget {
                kept: 23,
                seen: 8003,
                deeper: false
            }
        );
    }

    #[test]
    fn an_element_out_of_view_is_kept_for_what_is_in_view_under_it() {
        // A page header scrolled away, whose bar stays pinned to the top of
        // the page: the header says it is out of view, its bar says it is not.
        let header = Fake {
            offscreen: Some(true),
            ..fake(
                GROUP,
                "Header",
                [0, -200, 1280, 120],
                vec![
                    out(fake(control::HYPERLINK, "Old news", [20, -150, 80, 20], vec![])),
                    fake(
                        TOOL_BAR,
                        "Pinned bar",
                        [0, 90, 1280, 40],
                        vec![fake(control::HYPERLINK, "Home", [20, 100, 60, 20], vec![])],
                    ),
                ],
            )
        };
        let footer = fake(
            GROUP,
            "Footer",
            [0, 2000, 1280, 120],
            vec![fake(control::HYPERLINK, "Contact", [20, 2040, 80, 20], vec![])],
        );
        let window = fake(
            control::WINDOW,
            "Example - Browser",
            [0, 0, 1280, 800],
            vec![fake(
                control::DOCUMENT,
                "Example",
                [0, 90, 1280, 710],
                vec![header, out(footer)],
            )],
        );
        let (e, budget, _) = read_fake(&window);
        let page = &e.children[0];
        // The header is kept, out of view, for its bar; the footer and the
        // old link only for the gate's names.
        assert_eq!(kept(page), [("Header", true), ("Footer", true)]);
        assert_eq!(kept(&page.children[0]), [("Old news", true), ("Pinned bar", false)]);
        assert_eq!(kept(&page.children[0].children[1]), [("Home", false)]);
        assert_eq!(listed(&e, [1280, 800]), ["document Example", "link Home"]);
        assert_eq!(
            budget,
            Budget {
                kept: 4,
                seen: 8,
                deeper: false
            }
        );
    }

    #[test]
    fn an_element_called_offscreen_is_out_of_view_only_when_its_box_agrees() {
        // Chromium calls a control offscreen that has no size of its own, and
        // gives it the box of what holds it: the hidden checkbox of a drawn
        // switch, which is still what toggles it. Read as before.
        let checkbox = |name: &str, rect| out(fake(control::CHECK_BOX, name, rect, vec![]));
        // A menu opened beside its item is in view by itself: its rows are
        // judged against the menu's own box, not the item's.
        let menu = fake(
            LIST,
            "Products",
            [100, 130, 200, 300],
            vec![
                fake(control::HYPERLINK, "Tables", [100, 130, 200, 30], vec![]),
                out(fake(control::CHECK_BOX, "Only new", [100, 160, 200, 30], vec![])),
                out(fake(control::HYPERLINK, "Scrolled away", [100, 60, 200, 30], vec![])),
            ],
        );
        let page = fake(
            control::DOCUMENT,
            "Example",
            [0, 90, 1280, 710],
            vec![
                fake(control::MENU_ITEM, "Products", [100, 100, 80, 30], vec![menu]),
                fake(
                    GROUP,
                    "Dark mode",
                    [400, 300, 60, 34],
                    vec![checkbox("Dark mode", [400, 300, 60, 34])],
                ),
                // The same kind of switch further up the page, scrolled away with it.
                out(fake(
                    GROUP,
                    "Compact",
                    [400, -300, 60, 34],
                    vec![checkbox("Compact", [400, -300, 60, 34])],
                )),
                // Clipped to a line at the edge of the page: nothing of it shows.
                out(fake(control::HYPERLINK, "Clipped", [120, 90, 80, 1], vec![])),
            ],
        );
        let (e, budget, _) = read_fake(&fake(
            control::WINDOW,
            "Example - Browser",
            [0, 0, 1280, 800],
            vec![page],
        ));
        assert_eq!(
            listed(&e, [1280, 800]),
            [
                "document Example",
                "menuitem Products",
                "link Tables",
                "checkbox Only new",
                "checkbox Dark mode"
            ]
        );
        assert_eq!(
            budget,
            Budget {
                kept: 8,
                seen: 12,
                deeper: false
            }
        );
    }

    #[test]
    fn a_root_and_an_element_that_cannot_say_are_read_as_before() {
        let buttons = vec![
            Fake {
                offscreen: None,
                ..fake(control::BUTTON, "Cannot say", [10, 10, 80, 30], vec![])
            },
            fake(control::BUTTON, "Shown", [10, 50, 80, 30], vec![]),
            out(fake(control::BUTTON, "Scrolled away", [10, -40, 80, 30], vec![])),
        ];
        // A root is kept whatever it says of itself.
        let window = Fake {
            offscreen: Some(true),
            ..fake(control::WINDOW, "Window", [0, 0, 400, 300], buttons)
        };
        let (e, budget, _) = read_fake(&window);
        assert_eq!(listed(&e, [400, 300]), ["button Cannot say", "button Shown"]);
        assert_eq!(
            budget,
            Budget {
                kept: 3,
                seen: 4,
                deeper: false
            }
        );
        // With nothing in view under it, a root is kept alone: also a root
        // with no box (it bounds nothing, so a line under it is what is dropped).
        for (window, button) in [([0, 0, 400, 300], [10, -40, 80, 30]), ([0, 0, 0, 0], [10, 0, 80, 1])] {
            let away = fake(control::BUTTON, "Scrolled away", button, vec![]);
            let (e, budget, _) = read_fake(&out(fake(control::WINDOW, "Window", window, vec![away])));
            assert_eq!(kept(&e), [("Scrolled away", true)], "for the gate only");
            assert!(listed(&e, [400, 300]).is_empty());
            assert_eq!(
                budget,
                Budget {
                    kept: 1,
                    seen: 2,
                    deeper: false
                }
            );
        }
    }

    #[test]
    fn what_is_under_a_password_field_is_still_told_so() {
        // `reads_value` never reads a value under a password element: also
        // when that element is out of view and kept for what is under it.
        let vault = Fake {
            password: true,
            offscreen: Some(true),
            ..fake(
                GROUP,
                "Vault",
                [0, 0, 0, 0],
                vec![fake(
                    control::EDIT,
                    "Pin",
                    [10, 10, 80, 30],
                    vec![fake(control::TEXT, "Hint", [10, 10, 80, 30], vec![])],
                )],
            )
        };
        let window = fake(
            control::WINDOW,
            "Window",
            [0, 0, 400, 300],
            vec![vault, fake(control::EDIT, "Name", [10, 50, 80, 30], vec![])],
        );
        let (e, _, under) = read_fake(&window);
        assert_eq!(under, ["Hint", "Pin"]);
        assert_eq!(listed(&e, [400, 300]), ["field Name"]);
    }

    #[test]
    fn a_read_ends_at_what_it_keeps_or_looks_at() {
        let buttons = |n: usize, y: i64| -> Vec<Fake> {
            (0..n)
                .map(|i| fake(control::BUTTON, &format!("Button {i}"), [0, y, 10, 10], vec![]))
                .collect()
        };
        // All in view: MAX_NODES are kept, as before.
        let wide = fake(control::WINDOW, "Wide", [0, 0, 10, 10], buttons(MAX_NODES + 500, 0));
        let (e, budget, _) = read_fake(&wide);
        assert_eq!(e.children.len(), MAX_NODES - 1);
        assert_eq!(
            budget,
            Budget {
                kept: MAX_NODES,
                seen: MAX_NODES,
                deeper: false
            }
        );
        // With one slot left, a hidden parent does not use it (it is kept,
        // out of view, for its pinned button): the button takes it, and the
        // read ends there.
        let mut children = buttons(MAX_NODES - 2, 0);
        children.push(Fake {
            offscreen: Some(true),
            ..fake(GROUP, "Scrolled", [0, -100, 10, 10], buttons(1, 0))
        });
        children.push(fake(control::BUTTON, "Last", [0, 0, 10, 10], vec![]));
        let (e, budget, _) = read_fake(&fake(control::WINDOW, "Full", [0, 0, 10, 10], children));
        assert_eq!(budget.kept, MAX_NODES);
        let last = e.children.last().unwrap();
        assert_eq!((last.name.as_str(), last.offscreen), ("Scrolled", true));
        assert_eq!(kept(last), [("Button 0", false)]);
        // All out of view: the read ends at MAX_SEEN, before the button after
        // them. Those among the first MAX_NODES looked at are kept for the
        // gate's names (the read kept them before), none for the table.
        let mut children: Vec<Fake> = buttons(MAX_SEEN, -100).into_iter().map(out).collect();
        children.push(fake(control::BUTTON, "Last", [0, 0, 10, 10], vec![]));
        let (e, budget, _) = read_fake(&fake(control::WINDOW, "Long", [0, 0, 10, 10], children));
        assert_eq!(e.children.len(), MAX_NODES - 1);
        assert!(
            e.children
                .iter()
                .all(|c| c.offscreen && c.first_read && c.name != "Last")
        );
        assert_eq!(
            budget,
            Budget {
                kept: 1,
                seen: MAX_SEEN,
                deeper: false
            }
        );
        // Deeper than MAX_DEPTH: cut there, as before.
        let mut deep = fake(GROUP, "Deepest", [0, 0, 10, 10], vec![]);
        for _ in 0..MAX_DEPTH + 5 {
            deep = fake(GROUP, "Group", [0, 0, 10, 10], vec![deep]);
        }
        let budget = read_fake(&deep).1;
        assert_eq!(budget.kept, MAX_DEPTH + 1);
        // And the list says so: a password field may be down there.
        assert!(budget.cut_short() && !budget.spent());
        let mut whole = fake(GROUP, "Deepest", [0, 0, 10, 10], vec![]);
        for _ in 0..MAX_DEPTH {
            whole = fake(GROUP, "Group", [0, 0, 10, 10], vec![whole]);
        }
        let budget = read_fake(&whole).1;
        assert_eq!((budget.kept, budget.cut_short()), (MAX_DEPTH + 1, false));
    }

    #[test]
    fn a_click_at_a_point_is_judged_by_what_is_shown_there() {
        // The safety gate judges a click at coordinates by the smallest
        // listed element under the point (the brain's `_hit`). A closed combo
        // box keeps its option "Albania" where its open list would be: over
        // the Delete button, and smaller than it. The click there presses
        // Delete, so Delete is what the gate must see, never the hidden option.
        let window = fake(
            control::WINDOW,
            "Files",
            [0, 0, 800, 600],
            vec![
                fake(
                    control::COMBO_BOX,
                    "Country",
                    [100, 300, 200, 24],
                    vec![out(fake(
                        LIST,
                        "Country",
                        [100, 324, 200, 40],
                        vec![fake(control::LIST_ITEM, "Albania", [130, 335, 40, 15], vec![])],
                    ))],
                ),
                fake(control::BUTTON, "Delete", [120, 330, 80, 30], vec![]),
            ],
        );
        let (e, _, _) = read_fake(&window);
        let me = TargetBinding {
            pid: 10,
            start_time: 99,
        };
        let (table, _) = element_table(&[to_ax(&e, &|_| Some(99))], me, [800, 600]);
        let (x, y) = (150, 342);
        let hit = table
            .iter()
            .filter(|el| el.x <= x && x < el.x + el.w && el.y <= y && y < el.y + el.h)
            .min_by_key(|el| el.w * el.h)
            .map(|el| format!("{} {}", el.role, el.title.as_deref().unwrap_or_default()));
        assert_eq!(hit.as_deref(), Some("button Delete"));
    }

    /// A sign-in form scrolled up until its fields are above the window:
    /// Windows calls them offscreen and their boxes agree. Only Next shows.
    fn scrolled_sign_in(password_focused: bool, user_focused: bool) -> Fake {
        let user = Fake {
            focused: user_focused,
            ..out(fake(control::EDIT, "Card number", [10, -100, 200, 24], vec![]))
        };
        let password = Fake {
            password: true,
            focused: password_focused,
            ..out(fake(control::EDIT, "Password", [10, -60, 200, 24], vec![]))
        };
        let fields = out(fake(GROUP, "Fields", [0, -110, 400, 90], vec![user, password]));
        fake(
            control::WINDOW,
            "Sign in",
            [0, 0, 400, 300],
            vec![fake(
                GROUP,
                "Form",
                [0, 0, 400, 300],
                vec![fields, fake(control::BUTTON, "Next", [10, 50, 80, 30], vec![])],
            )],
        )
    }

    /// Would the client ask (`secure_field`) before typing into what has
    /// focus, or after a click at `clicked`, given this read of the window?
    fn types_into_secure(e: &UiaElement, clicked: Option<(i64, i64)>) -> bool {
        let me = TargetBinding {
            pid: 10,
            start_time: 99,
        };
        freefall_client_core::privacy::types_into_secure(&[to_ax(e, &|_| Some(99))], me, clicked)
    }

    #[test]
    fn zz_probe_offscreen_password_field() {
        // An offscreen password field under
        // a form, nothing in view under it, is kept.
        let pw = Fake {
            password: true,
            ..out(fake(control::EDIT, "Password", [10, -60, 200, 24], vec![]))
        };
        let window = fake(
            control::WINDOW,
            "Sign in",
            [0, 0, 400, 300],
            vec![fake(
                GROUP,
                "Form",
                [0, 0, 400, 300],
                vec![pw, fake(control::BUTTON, "Next", [10, 50, 80, 30], vec![])],
            )],
        );
        let (e, _, _) = read_fake(&window);
        let names: Vec<_> = e.children[0].children.iter().map(|c| c.name.clone()).collect();
        assert!(
            names.contains(&"Password".to_string()),
            "password field dropped: {names:?}"
        );
    }

    #[test]
    fn typing_into_a_focused_password_field_scrolled_out_of_view_still_asks() {
        let (e, _, _) = read_fake(&scrolled_sign_in(true, false));
        // The password field and its hidden group are kept, the field as in
        // view; the plain field beside it, out of view and without focus,
        // only for the gate's names.
        let fields = &e.children[0].children[0];
        assert_eq!(fields.name, "Fields");
        assert_eq!(kept(fields), [("Card number", true), ("Password", false)]);
        assert!(fields.children[1].has_keyboard_focus);
        assert!(types_into_secure(&e, None), "the secure_field confirmation fires");
        // Not focused, but the last click landed on it: it asks too.
        let (e, _, _) = read_fake(&scrolled_sign_in(false, false));
        assert!(
            types_into_secure(&e, Some((20, -50))),
            "clicked into the password field"
        );
        assert!(!types_into_secure(&e, None), "focus is elsewhere");
    }

    #[test]
    fn a_focused_control_scrolled_out_of_view_is_kept_with_its_ancestors() {
        let (e, _, _) = read_fake(&scrolled_sign_in(false, true));
        // The focused field and its hidden group are kept (keys typed now land
        // there), and the gate is told it has focus. The password field is
        // kept as well, as always.
        let fields = &e.children[0].children[0];
        assert_eq!(fields.name, "Fields");
        let focus: Vec<_> = fields
            .children
            .iter()
            .map(|c| (c.name.as_str(), c.has_keyboard_focus))
            .collect();
        assert_eq!(focus, [("Card number", true), ("Password", false)]);
        assert_eq!(
            kept(fields),
            [("Card number", false), ("Password", false)],
            "both listed as in view"
        );
        let ax = to_ax(&e, &|_| Some(99));
        let focused = |n: &AxNode| -> Vec<String> {
            fn walk(n: &AxNode, out: &mut Vec<String>) {
                if n.focused {
                    out.push(n.title.clone().unwrap_or_default());
                }
                n.children.iter().for_each(|c| walk(c, out));
            }
            let mut out = Vec::new();
            walk(n, &mut out);
            out
        };
        assert_eq!(focused(&ax), ["Card number"]);
        // Typing there is no password entry: no secure_field question, but a
        // click into the hidden password field beside it still asks.
        assert!(!types_into_secure(&e, None));
        assert!(types_into_secure(&e, Some((20, -50))));
    }

    #[test]
    fn names_scrolled_out_of_view_still_reach_the_gate() {
        // Two cases: the field typed into has a weak name, and
        // the strong name that makes it ask is scrolled up the page (out of
        // view, inside the frame). It is no row of the table, so the model
        // and a click never see it, but the gate's rows hold it as before.
        for (weak, strong) in [("Expiry date", "Card number"), ("Initials", "Signature")] {
            let window = fake(
                control::WINDOW,
                "Checkout",
                [0, 0, 400, 300],
                vec![fake(
                    control::DOCUMENT,
                    "Page",
                    [0, 100, 400, 200],
                    vec![
                        out(fake(control::EDIT, strong, [10, 40, 200, 24], vec![])),
                        fake(control::EDIT, weak, [10, 150, 200, 24], vec![]),
                    ],
                )],
            );
            let (e, _, _) = read_fake(&window);
            assert_eq!(listed(&e, [400, 300]), ["document Page", &format!("field {weak}")]);
            let me = TargetBinding {
                pid: 10,
                start_time: 99,
            };
            let tree = [to_ax(&e, &|_| Some(99))];
            let (table, _) = element_table(&tree, me, [400, 300]);
            let gate = freefall_client_core::privacy::gate_table(&tree, me, [400, 300], &table);
            let names: Vec<_> = gate
                .iter()
                .map(|r| (r.n, r.role.as_str(), r.title.as_deref()))
                .collect();
            assert_eq!(names, [(None, "field", Some(strong))], "{weak}");
        }
    }
}
