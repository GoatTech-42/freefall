//! The user-input monitor: WH_KEYBOARD_LL and WH_MOUSE_LL on a thread of its
//! own with a message loop. Every event is passed on (CallNextHookEx); a copy
//! goes to the session through a channel, via [`crate::hooks`]. Esc twice
//! stops everything; other user input while the agent works takes over.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use freefall_client_core::safety::UserEvent;
use windows::Win32::Foundation::{HINSTANCE, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetMessageW, HC_ACTION, HHOOK, KBDLLHOOKSTRUCT, KillTimer, MSG, MSLLHOOKSTRUCT,
    PM_NOREMOVE, PeekMessageW, PostThreadMessageW, SetTimer, SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx,
    WH_KEYBOARD_LL, WH_MOUSE_LL, WM_QUIT, WM_TIMER,
};

use super::probe;
use crate::elevated::Deaf;
use crate::hooks::{self, Pumped, RENEW_S};

// Reserve the process-wide sink until both the monitor and its hook thread
// are gone. A delayed worker must never deliver input to a replacement.
static OWNER: Mutex<Weak<()>> = Mutex::new(Weak::new());
static SINK: OnceLock<Mutex<Option<Sender<UserEvent>>>> = OnceLock::new();
static CLOCK: OnceLock<Instant> = OnceLock::new();

fn now() -> f64 {
    CLOCK.get_or_init(Instant::now).elapsed().as_secs_f64()
}

/// Key or button presses and scrolls by the user (not the agent's own
/// tagged input), counted on the hook thread. Drive mode reads it between
/// typed characters to stop a long line at once (`keys::TypingWatch`); the
/// events still go to the session, which decides Esc twice or a takeover.
static USER_INPUT: AtomicU64 = AtomicU64::new(0);

/// Mirrors whether the active monitor lost its hooks unexpectedly, so
/// `user_input_count()` can stop drive-mode typing without locking. Reset on
/// `Monitor::start()` and after joining the hook thread in `Monitor::drop()`.
static ACTIVE_LOST: AtomicBool = AtomicBool::new(false);

/// The user-input count; `u64::MAX` once the active monitor's hooks are lost
/// (Esc twice can no longer be seen, so typing stops).
pub fn user_input_count() -> u64 {
    if ACTIVE_LOST.load(Ordering::SeqCst) {
        return u64::MAX;
    }
    USER_INPUT.load(Ordering::SeqCst)
}

fn clear_sink() {
    if let Some(sink) = SINK.get()
        && let Ok(mut g) = sink.lock()
    {
        *g = None;
    }
}

fn forward(e: Option<UserEvent>) {
    if let Some(e) = &e
        && hooks::counts_as_user_input(e)
    {
        USER_INPUT.fetch_add(1, Ordering::SeqCst);
    }
    if let (Some(e), Some(sink)) = (e, SINK.get())
        && let Ok(guard) = sink.lock()
        && let Some(tx) = guard.as_ref()
    {
        let _ = tx.send(e);
    }
}

unsafe extern "system" fn keyboard(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        // SAFETY: for HC_ACTION, lparam points to a KBDLLHOOKSTRUCT.
        let k = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        forward(hooks::keyboard(wparam.0 as u32, k.vkCode, k.dwExtraInfo, now()));
    }
    // SAFETY: always pass the event on; the monitor never swallows input.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

unsafe extern "system" fn mouse(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        // SAFETY: for HC_ACTION, lparam points to an MSLLHOOKSTRUCT.
        let m = unsafe { &*(lparam.0 as *const MSLLHOOKSTRUCT) };
        forward(hooks::mouse(wparam.0 as u32, m.dwExtraInfo, now()));
    }
    // SAFETY: as above.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

/// Both hooks, or none: with only one, half of what the user does is unheard.
fn install() -> Option<[HHOOK; 2]> {
    // SAFETY: called on the hook thread, which runs the message loop they need.
    unsafe {
        let module = GetModuleHandleW(None).ok().map(|m| HINSTANCE(m.0));
        let kb = SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard), module, 0).ok()?;
        match SetWindowsHookExW(WH_MOUSE_LL, Some(mouse), module, 0) {
            Ok(ms) => Some([kb, ms]),
            Err(_) => {
                remove([kb, HHOOK::default()]);
                None
            }
        }
    }
}

/// An error is fine here: Windows may have removed the hook by itself.
fn remove(hooks: [HHOOK; 2]) {
    for h in hooks.into_iter().filter(|h| !h.is_invalid()) {
        // SAFETY: a handle from SetWindowsHookExW, given back once.
        let _ = unsafe { UnhookWindowsHookEx(h) };
    }
}

pub struct Monitor {
    _owner: Arc<()>,
    post_quit: fn(u32) -> bool,
    rx: Receiver<UserEvent>,
    thread: u32,
    stopping: Arc<AtomicBool>,
    /// Set when the hook loop exits without `Drop` requesting shutdown (hooks are gone).
    lost: Arc<AtomicBool>,
    /// Whether a window that runs as administrator has the keyboard, and when
    /// that was looked at last.
    deaf: RefCell<(Deaf, f64)>,
    handle: Option<JoinHandle<()>>,
}

/// How often the window in front is looked at, seconds: the session drains
/// far more often than that.
const LOOK_S: f64 = 0.1;

impl Monitor {
    /// Install both hooks. One monitor per process.
    pub fn start() -> Result<Monitor, String> {
        let owner = Arc::new(());
        {
            let mut current = OWNER.lock().map_err(|_| "monitor: poisoned")?;
            if current.upgrade().is_some() {
                return Err("monitor: already running or still shutting down".into());
            }
            *current = Arc::downgrade(&owner);
        }
        let worker_owner = owner.clone();
        let (tx, rx) = channel();
        let sink = SINK.get_or_init(|| Mutex::new(None));
        *sink.lock().map_err(|_| "monitor: poisoned")? = Some(tx);
        ACTIVE_LOST.store(false, Ordering::SeqCst);
        now();
        let stopping = Arc::new(AtomicBool::new(false));
        let lost = Arc::new(AtomicBool::new(false));
        let thread_stopping = stopping.clone();
        let thread_lost = lost.clone();
        let (ready_tx, ready_rx) = channel::<Result<u32, String>>();
        let handle = match std::thread::Builder::new()
            .name("freefall-input-monitor".into())
            .spawn(move || {
                let _owner = worker_owner;
                // SAFETY: hooks are installed and removed on this thread, which
                // runs the message loop they need.
                unsafe {
                    let mut msg = MSG::default();
                    // Create this thread's message queue before another thread can post WM_QUIT.
                    let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
                    let Some(first) = install() else {
                        let _ = ready_tx.send(Err("monitor: cannot install the low-level hooks".into()));
                        return;
                    };
                    let mut installed = Some(first);
                    // Wake an idle GetMessageW even if posting WM_QUIT fails.
                    // A busy queue also checks the flag between messages.
                    let timer = SetTimer(None, 0, 100, None);
                    if timer == 0 {
                        remove(first);
                        let _ = ready_tx.send(Err("monitor: cannot create shutdown timer".into()));
                        return;
                    }
                    let started = ready_tx.send(Ok(GetCurrentThreadId())).is_ok();
                    let mut renewed = now();
                    while started && !thread_stopping.load(Ordering::SeqCst) {
                        let step = hooks::pumped(GetMessageW(&mut msg, None, 0, 0).0);
                        match step {
                            Pumped::Message => {
                                let _ = TranslateMessage(&msg);
                                DispatchMessageW(&msg);
                                if msg.message == WM_TIMER && now() - renewed >= RENEW_S {
                                    renewed = now();
                                    installed = installed.and_then(|h| hooks::renew(h, remove, install));
                                    if installed.is_none() {
                                        // Nobody hears Esc now: the session stops.
                                        ACTIVE_LOST.store(true, Ordering::SeqCst);
                                        thread_lost.store(true, Ordering::SeqCst);
                                        break;
                                    }
                                }
                            }
                            Pumped::Quit | Pumped::Failed => {
                                // Never spin on -1, and fail safe if the loop ends
                                // without Monitor::drop requesting shutdown.
                                if hooks::loop_lost(step, thread_stopping.load(Ordering::SeqCst)) {
                                    ACTIVE_LOST.store(true, Ordering::SeqCst);
                                    thread_lost.store(true, Ordering::SeqCst);
                                }
                                break;
                            }
                        }
                    }
                    let _ = KillTimer(None, timer);
                    if let Some(h) = installed {
                        remove(h);
                    }
                }
            }) {
            Ok(handle) => handle,
            Err(e) => {
                clear_sink();
                return Err(format!("monitor: {e}"));
            }
        };
        let thread = match ready_rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(thread)) => thread,
            Ok(Err(e)) => {
                clear_sink();
                let _ = handle.join();
                return Err(e);
            }
            Err(_) => {
                // A late ready send may still succeed before ready_rx drops.
                stopping.store(true, Ordering::SeqCst);
                clear_sink();
                return Err("monitor: hook thread did not start".into());
            }
        };
        Ok(Monitor {
            _owner: owner,
            // SAFETY: wake the monitor's own message queue for prompt shutdown.
            post_quit: |thread| unsafe { PostThreadMessageW(thread, WM_QUIT, WPARAM(0), LPARAM(0)).is_ok() },
            rx,
            thread,
            stopping,
            lost,
            deaf: RefCell::default(),
            handle: Some(handle),
        })
    }

    /// Everything the user did since the last call. If the hook thread died,
    /// Esc twice can no longer be seen: that stops everything (fail-safe).
    pub fn drain(&self) -> Vec<UserEvent> {
        let mut events: Vec<UserEvent> = self.rx.try_iter().collect();
        if self.lost.swap(false, Ordering::SeqCst) {
            events.extend(hooks::hooks_lost(now()));
        }
        let (deaf, looked) = &mut *self.deaf.borrow_mut();
        let t = now();
        if t - *looked >= LOOK_S {
            *looked = t;
            events.extend(deaf.look(probe::front_outranked(), t));
        }
        events
    }
}

impl Drop for Monitor {
    fn drop(&mut self) {
        clear_sink();
        hooks::shutdown_monitor(self.handle.take(), &self.stopping, &ACTIVE_LOST, || {
            (self.post_quit)(self.thread)
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use freefall_client_core::safety::{Decision, InputArbiter};

    static TEST_LOCK: Mutex<()> = Mutex::new(());

    fn desktop_tests_enabled() -> bool {
        if std::env::var("FREEFALL_WINDOWS_E2E").as_deref() != Ok("1") {
            eprintln!("skipped: set FREEFALL_WINDOWS_E2E=1 on a Windows desktop you can give to the test");
            return false;
        }
        true
    }

    #[test]
    fn unexpected_quit_fails_safe() {
        if !desktop_tests_enabled() {
            return;
        }
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let monitor = Monitor::start().unwrap();
        // Simulate an unexpected WM_QUIT ending the hook message loop while the
        // session is still alive: Esc twice can no longer be seen, so drain()
        // must fail safe with KillAll.
        // SAFETY: posts WM_QUIT to our own live hook thread.
        unsafe {
            PostThreadMessageW(monitor.thread, WM_QUIT, WPARAM(0), LPARAM(0)).unwrap();
        }
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut arbiter = InputArbiter::new();
        let mut killed = false;
        while Instant::now() < deadline {
            let decisions: Vec<Decision> = monitor.drain().into_iter().map(|e| arbiter.observe(e, false)).collect();
            if decisions.contains(&Decision::KillAll) {
                killed = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(killed, "unexpected WM_QUIT must trigger fail-safe KillAll");
        assert_eq!(
            user_input_count(),
            u64::MAX,
            "unexpected WM_QUIT must stop drive typing via user_input_count"
        );
    }

    #[test]
    fn fresh_monitor_does_not_inherit_an_undrained_loss() {
        if !desktop_tests_enabled() {
            return;
        }
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        // Even an undrained lost monitor must not poison the next one.
        let undrained = Monitor::start().unwrap();
        // SAFETY: posts WM_QUIT to our own live hook thread.
        unsafe {
            PostThreadMessageW(undrained.thread, WM_QUIT, WPARAM(0), LPARAM(0)).unwrap();
        }
        let deadline = Instant::now() + Duration::from_secs(2);
        while !undrained.lost.load(Ordering::SeqCst) {
            assert!(Instant::now() < deadline, "hook thread did not record lost flag");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(user_input_count(), u64::MAX);
        drop(undrained);

        let fresh = Monitor::start().unwrap();
        assert_ne!(
            user_input_count(),
            u64::MAX,
            "fresh monitor must not inherit stale lost state"
        );
        let mut arbiter = InputArbiter::new();
        let decisions: Vec<Decision> = fresh.drain().into_iter().map(|e| arbiter.observe(e, false)).collect();
        assert!(!decisions.contains(&Decision::KillAll), "{decisions:?}");
    }

    #[test]
    fn failed_quit_post_releases_hooks_before_restart() {
        if !desktop_tests_enabled() {
            return;
        }
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut monitor = Monitor::start().unwrap();
        assert!(Monitor::start().is_err(), "a second monitor must not replace the sink");
        monitor.post_quit = |_| false;
        let (done_tx, done_rx) = channel();
        let waiter = std::thread::spawn(move || {
            drop(monitor);
            done_tx.send(()).unwrap();
        });
        done_rx.recv_timeout(Duration::from_secs(4)).expect("drop hung");
        waiter.join().unwrap();
        assert!(!ACTIVE_LOST.load(Ordering::SeqCst), "worker failed to join");
        let fresh = Monitor::start().expect("old hook thread still owns the sink");
        assert!(!fresh.lost.load(Ordering::SeqCst));
        assert_ne!(user_input_count(), u64::MAX);
    }

    #[test]
    fn rapid_start_and_drop_joins_hook_thread_cleanly() {
        if !desktop_tests_enabled() {
            return;
        }
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        for _ in 0..20 {
            let monitor = Monitor::start().unwrap();
            assert!(!monitor.lost.load(Ordering::SeqCst));
            drop(monitor);
        }
    }
}
