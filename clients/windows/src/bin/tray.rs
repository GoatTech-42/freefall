//! `freefall-tray`: Freefall in the Windows notification area, the
//! counterpart of the Mac menu bar app (app/Sources/FreefallApp).
//!
//! Plain Win32 through the `windows` crate the client already pins: no new
//! crate, no WebView or .NET runtime, one small exe next to the client.
//! It starts one brain with an owner token (keys from Credential Manager,
//! the planner from Settings), and each task runs `freefall-windows` with
//! that token, so consent, the disclosure, Private mode, Esc twice and the
//! owner proof stay the client's own. Decisions live in
//! `freefall_windows::tray` and are tested on any OS.
#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(not(windows))]
fn main() {
    eprintln!("freefall-tray runs on Windows only");
    std::process::exit(2);
}

#[cfg(windows)]
fn main() {
    if let Err(e) = app::run() {
        app::error_box(&e);
        std::process::exit(1);
    }
}

#[cfg(windows)]
mod app {
    use std::cell::RefCell;
    use std::ffi::c_void;
    use std::io::{BufRead, BufReader, Write};
    use std::os::windows::process::CommandExt;
    use std::path::PathBuf;
    use std::process::{Child, ChildStdin, Command, Stdio};
    use std::sync::mpsc::{Receiver, Sender, channel};
    use std::sync::{Arc, Mutex};

    use freefall_client_core::owner::{self, Place};
    use freefall_windows::brain::{self, StartedBrain};
    use freefall_windows::tray as t;
    use windows::Win32::Foundation::*;
    use windows::Win32::Graphics::Gdi::{COLOR_BTNFACE, DEFAULT_GUI_FONT, GetStockObject, HBRUSH, HFONT, UpdateWindow};
    use windows::Win32::Security::Credentials::*;
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::Input::KeyboardAndMouse::{MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, RegisterHotKey, VK_SPACE};
    use windows::Win32::UI::Shell::*;
    use windows::Win32::UI::WindowsAndMessaging::*;
    use windows::core::{PCWSTR, PWSTR, w};

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    // Edit control messages (winuser.h), without the Win32_UI_Controls feature.
    const EM_SETSEL: u32 = 0x00B1;
    const EM_REPLACESEL: u32 = 0x00C2;
    const WM_TRAY: u32 = WM_APP + 1;
    const WM_EVENT: u32 = WM_APP + 2;

    // Menu and control ids.
    const ID_TASK: usize = 1;
    const ID_STOP: usize = 2;
    const ID_SETTINGS: usize = 3;
    const ID_QUIT: usize = 4;
    const ID_STATUS: usize = 5;
    const ID_BRAIN_LOG: usize = 6;
    const ID_TEXT: usize = 101;
    const ID_MODE: usize = 102;
    const ID_PRIVATE: usize = 103;
    const ID_RUN: usize = 104;
    const ID_STOPBTN: usize = 105;
    const ID_LOG: usize = 106;
    const ID_TALK: usize = 107;
    const ID_LIVE: usize = 108;
    const ID_SPEAK: usize = 109;
    const ID_LIVE_PROVIDER: usize = 204;
    const ID_LIVE_KEY: usize = 205;
    const ID_STT: usize = 206;
    /// Ctrl+Alt+Space: Talk (press once to talk, again to send).
    const HOTKEY_TALK: i32 = 1;
    const BM_GETCHECK: u32 = 0x00F0;
    const ID_PROVIDER: usize = 201;
    const ID_KEY: usize = 202;
    const ID_SAVE: usize = 203;

    const PORT: u16 = 8765;

    /// Worker threads talk to the window through these.
    enum Event {
        BrainReady {
            url: String,
            token: Option<String>,
            brain: Option<StartedBrain>,
            note: String,
        },
        BrainFailed(String),
        Line(String),
        Consent {
            question: String,
            args: Vec<String>,
            kind: t::Kind,
        },
        Done(String),
    }

    struct App {
        tray: HWND,
        task: HWND,
        settings: HWND,
        events: Receiver<Event>,
        send: Sender<Event>,
        brain: Option<StartedBrain>,
        url: Option<String>,
        token: Option<String>,
        status: String,
        running: Arc<Mutex<Option<Child>>>,
        /// The running client's stdin: Enter ends a talk or Live, yes/no answers a confirmation.
        stdin: Arc<Mutex<Option<ChildStdin>>>,
        /// What the running client does (Talk and Live toggle their buttons).
        active: Option<t::Kind>,
    }

    /// The hidden tray window, for WM_CLOSE and WM_DESTROY (which may come
    /// while the app state is in use).
    static TRAY_HWND: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

    fn is_tray(hwnd: HWND) -> bool {
        TRAY_HWND.load(std::sync::atomic::Ordering::Relaxed) == hwnd.0 as isize
    }

    thread_local! {
        static APP: RefCell<Option<App>> = const { RefCell::new(None) };
    }

    /// The app state, or None while it is already in use: Windows calls the
    /// window procedure again from inside our own calls (an edit control's
    /// WM_COMMAND notification during EM_REPLACESEL, a modal MessageBox's
    /// loop). Those nested messages are not ones the tray acts on; events
    /// that arrive meanwhile wait in the channel (see the consent box).
    fn with_app<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
        APP.with(|a| a.try_borrow_mut().ok()?.as_mut().map(f))
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub fn error_box(text: &str) {
        let text = wide(text);
        unsafe { MessageBoxW(None, PCWSTR(text.as_ptr()), w!("Freefall"), MB_ICONERROR | MB_OK) };
    }

    fn post(hwnd: isize, ev: Event, send: &Sender<Event>) {
        if send.send(ev).is_ok() {
            unsafe {
                let _ = PostMessageW(Some(HWND(hwnd as *mut c_void)), WM_EVENT, WPARAM(0), LPARAM(0));
            }
        }
    }

    fn app_data() -> PathBuf {
        std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir)
    }

    fn load(path: PathBuf) -> String {
        std::fs::read_to_string(path)
            .map(|s| s.trim().to_string())
            .unwrap_or_default()
    }

    fn save(path: PathBuf, value: &str) -> Result<(), String> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        std::fs::write(&path, value).map_err(|e| e.to_string())
    }

    fn load_provider() -> String {
        load(t::settings_path(&app_data()))
    }

    // ---- Credential Manager: the keys, never in a file ----

    fn read_key(env: &str) -> Option<String> {
        let target = wide(&t::credential_target(env));
        let mut cred: *mut CREDENTIALW = std::ptr::null_mut();
        unsafe {
            CredReadW(PCWSTR(target.as_ptr()), CRED_TYPE_GENERIC, None, &mut cred).ok()?;
            let c = &*cred;
            let bytes = std::slice::from_raw_parts(c.CredentialBlob, c.CredentialBlobSize as usize);
            let value = String::from_utf8(bytes.to_vec()).ok();
            CredFree(cred as *const c_void);
            value
        }
    }

    fn write_key(env: &str, value: &str) -> Result<(), String> {
        let mut target = wide(&t::credential_target(env));
        let mut user = wide("Freefall");
        let mut blob = value.as_bytes().to_vec();
        let cred = CREDENTIALW {
            Type: CRED_TYPE_GENERIC,
            TargetName: PWSTR(target.as_mut_ptr()),
            CredentialBlobSize: blob.len() as u32,
            CredentialBlob: blob.as_mut_ptr(),
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            UserName: PWSTR(user.as_mut_ptr()),
            ..Default::default()
        };
        unsafe { CredWriteW(&cred, 0) }.map_err(|e| format!("Credential Manager: {e}"))
    }

    // ---- The brain ----

    fn python() -> Option<PathBuf> {
        let exe = std::env::current_exe().ok()?;
        brain::bundled_python(&t::client_exe(&exe)).or_else(|| {
            std::env::var_os("FREEFALL_PYTHON")
                .map(PathBuf::from)
                .filter(|p| p.is_file())
        })
    }

    /// Start (or find) the brain on a worker thread; the answer comes back as an event.
    fn start_brain(hwnd: isize, send: Sender<Event>) {
        std::thread::spawn(move || {
            let ev = match start_brain_now() {
                Ok(ev) => ev,
                Err(e) => Event::BrainFailed(e),
            };
            post(hwnd, ev, &send);
        });
    }

    fn start_brain_now() -> Result<Event, String> {
        let addr: std::net::SocketAddr = ([127, 0, 0, 1], PORT).into();
        let place = owner::place(addr, &|a| owner::listener(a, std::time::Duration::from_secs(1)))?;
        let (addr, moved) = match place {
            Place::Use(_) => {
                return Ok(Event::BrainReady {
                    url: owner::url(addr),
                    token: None,
                    brain: None,
                    note: "Using the Freefall brain already running on this computer.".into(),
                });
            }
            Place::Start { addr, moved } => (addr, moved),
        };
        let python = python().ok_or(
            "No brain to start: this is not an installed Freefall, and FREEFALL_PYTHON does not name a Python \
             with the brain installed (for a source checkout: scripts\\windows\\dev.ps1 setup, then set \
             FREEFALL_PYTHON to .venv\\Scripts\\python.exe).",
        )?;
        let token = owner::random_hex()?;
        let mut cmd = brain::command(&python, addr);
        let provider = load_provider();
        if !provider.is_empty() {
            cmd.arg("--app-provider").arg(&provider);
        }
        // Push to talk: the speech-to-text the user named (a hosted one needs
        // its key; whisper:small and friends run here once downloaded).
        let stt = load(t::stt_path(&app_data()));
        if !stt.is_empty() {
            cmd.arg("--stt").arg(&stt);
        }
        for env in t::KEY_ENVS {
            if let Some(key) = read_key(env) {
                cmd.env(env, key);
            }
        }
        cmd.creation_flags(CREATE_NO_WINDOW);
        let started = StartedBrain::start_with_token(cmd, addr, brain::START_WAIT, Some(&token))?;
        let mut note = format!("Brain ready on {addr}");
        if !provider.is_empty() {
            note.push_str(&format!(" (planner {provider})"));
        }
        for n in started.notes() {
            note.push_str(&format!("\r\nbrain: {n}"));
        }
        if let Some(m) = moved {
            note.push_str(&format!("\r\n{m}"));
        }
        Ok(Event::BrainReady {
            url: owner::url(addr),
            token: Some(token),
            brain: Some(started),
            note,
        })
    }

    // ---- Runs ----

    fn client(args: &[String], token: &Option<String>, url: &str) -> Command {
        let exe = std::env::current_exe().unwrap_or_default();
        let mut cmd = Command::new(t::client_exe(&exe));
        cmd.args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        cmd.env_remove(owner::TOKEN_ENV).env_remove(owner::BRAIN_ENV);
        if let Some(tok) = token {
            cmd.env(owner::TOKEN_ENV, tok).env(owner::BRAIN_ENV, url);
        }
        cmd.creation_flags(CREATE_NO_WINDOW);
        cmd
    }

    /// First a connection check, which names where the screen goes; the
    /// window then asks, and only a yes starts the run.
    fn check_then_ask(
        hwnd: isize,
        send: Sender<Event>,
        url: String,
        token: Option<String>,
        args: Vec<String>,
        private: String,
        kind: t::Kind,
    ) {
        std::thread::spawn(move || {
            let out = client(&["--brain".into(), url.clone()], &token, &url).output();
            let ev = match out {
                Ok(o) if o.status.success() => {
                    let text = String::from_utf8_lossy(&o.stdout).to_string();
                    let who = t::recipients(&text).unwrap_or_else(|| "The brain named no hosted service.".into());
                    Event::Consent {
                        question: t::consent_question(&who, &private, kind),
                        args,
                        kind,
                    }
                }
                Ok(o) => Event::Done(format!(
                    "The connection check failed: {}{}",
                    String::from_utf8_lossy(&o.stdout),
                    String::from_utf8_lossy(&o.stderr)
                )),
                Err(e) => Event::Done(format!("Cannot start freefall-windows.exe next to the tray: {e}")),
            };
            post(hwnd, ev, &send);
        });
    }

    fn run_task(
        hwnd: isize,
        send: Sender<Event>,
        url: String,
        token: Option<String>,
        args: Vec<String>,
        slot: Arc<Mutex<Option<Child>>>,
        input: Arc<Mutex<Option<ChildStdin>>>,
    ) {
        std::thread::spawn(move || {
            let mut child = match client(&args, &token, &url).spawn() {
                Ok(c) => c,
                Err(e) => return post(hwnd, Event::Done(format!("cannot start the client: {e}")), &send),
            };
            *input.lock().unwrap() = child.stdin.take();
            let out = child.stdout.take();
            let err = child.stderr.take();
            *slot.lock().unwrap() = Some(child);
            let s2 = send.clone();
            let errs = std::thread::spawn(move || {
                if let Some(e) = err {
                    for l in BufReader::new(e).lines().map_while(Result::ok) {
                        post(hwnd, Event::Line(l), &s2);
                    }
                }
            });
            if let Some(o) = out {
                for l in BufReader::new(o).lines().map_while(Result::ok) {
                    post(hwnd, Event::Line(l), &send);
                }
            }
            let _ = errs.join();
            let code = slot
                .lock()
                .unwrap()
                .take()
                .and_then(|mut c| c.wait().ok())
                .and_then(|s| s.code());
            input.lock().unwrap().take();
            let done = match code {
                Some(0) => "Done.".to_string(),
                Some(1) => "Stopped (the brain stopped the task, time ran out, or it failed: see above).".into(),
                Some(c) => format!("The client exited with code {c}."),
                None => "Stopped.".into(),
            };
            post(hwnd, Event::Done(done), &send);
        });
    }

    // ---- Windows and controls ----

    #[allow(clippy::too_many_arguments)] // CreateWindowExW's own shape
    unsafe fn control(
        parent: HWND,
        class: PCWSTR,
        text: &str,
        style: WINDOW_STYLE,
        x: i32,
        y: i32,
        w_: i32,
        h: i32,
        id: usize,
    ) -> HWND {
        let text = wide(text);
        let hwnd = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                class,
                PCWSTR(text.as_ptr()),
                WS_CHILD | WS_VISIBLE | style,
                x,
                y,
                w_,
                h,
                Some(parent),
                Some(HMENU(id as *mut c_void)),
                None,
                None,
            )
        }
        .unwrap_or_default();
        let font = unsafe { GetStockObject(DEFAULT_GUI_FONT) };
        unsafe { SendMessageW(hwnd, WM_SETFONT, Some(WPARAM(font.0 as usize)), Some(LPARAM(1))) };
        let _ = HFONT(font.0);
        hwnd
    }

    fn item(parent: HWND, id: usize) -> HWND {
        unsafe { GetDlgItem(Some(parent), id as i32) }.unwrap_or_default()
    }

    fn text_of(hwnd: HWND) -> String {
        let len = unsafe { GetWindowTextLengthW(hwnd) };
        let mut buf = vec![0u16; len as usize + 1];
        let n = unsafe { GetWindowTextW(hwnd, &mut buf) };
        String::from_utf16_lossy(&buf[..n as usize])
    }

    fn set_text(hwnd: HWND, s: &str) {
        let s = wide(s);
        unsafe {
            let _ = SetWindowTextW(hwnd, PCWSTR(s.as_ptr()));
        }
    }

    fn append_log(task: HWND, line: &str) {
        let log = item(task, ID_LOG);
        let len = unsafe { GetWindowTextLengthW(log) } as usize;
        let s = wide(&format!("{line}\r\n"));
        unsafe {
            SendMessageW(log, EM_SETSEL, Some(WPARAM(len)), Some(LPARAM(len as isize)));
            SendMessageW(log, EM_REPLACESEL, Some(WPARAM(0)), Some(LPARAM(s.as_ptr() as isize)));
        }
    }

    fn show(hwnd: HWND) {
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetForegroundWindow(hwnd);
        }
    }

    unsafe fn top_window(class: PCWSTR, title: PCWSTR, w_: i32, h: i32) -> windows::core::Result<HWND> {
        unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                class,
                title,
                WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                w_,
                h,
                None,
                None,
                None,
                None,
            )
        }
    }

    unsafe fn build_task(hwnd: HWND) {
        unsafe {
            let st = WINDOW_STYLE(0);
            let edit = WINDOW_STYLE((ES_AUTOHSCROLL as u32) | WS_BORDER.0 | WS_TABSTOP.0);
            control(
                hwnd,
                w!("STATIC"),
                "What should Freefall do? Type it and Run, or press Talk (Ctrl+Alt+Space) and say it.",
                st,
                12,
                12,
                520,
                18,
                0,
            );
            control(hwnd, w!("EDIT"), "", edit, 12, 32, 520, 24, ID_TEXT);
            control(hwnd, w!("STATIC"), "Mode", st, 12, 66, 250, 18, 0);
            let mode = control(
                hwnd,
                w!("COMBOBOX"),
                "",
                WINDOW_STYLE(CBS_DROPDOWNLIST as u32) | WS_TABSTOP | WS_VSCROLL,
                12,
                86,
                300,
                200,
                ID_MODE,
            );
            for (label, _) in t::MODES {
                let l = wide(label);
                SendMessageW(mode, CB_ADDSTRING, Some(WPARAM(0)), Some(LPARAM(l.as_ptr() as isize)));
            }
            SendMessageW(mode, CB_SETCURSEL, Some(WPARAM(0)), Some(LPARAM(0)));
            control(
                hwnd,
                w!("STATIC"),
                "Only this app (Private mode, optional: e.g. notepad)",
                st,
                322,
                66,
                300,
                18,
                0,
            );
            control(hwnd, w!("EDIT"), "", edit, 322, 86, 210, 24, ID_PRIVATE);
            control(
                hwnd,
                w!("BUTTON"),
                "Run",
                WINDOW_STYLE(BS_DEFPUSHBUTTON as u32) | WS_TABSTOP,
                542,
                32,
                90,
                26,
                ID_RUN,
            );
            control(
                hwnd,
                w!("BUTTON"),
                "Stop",
                WINDOW_STYLE(BS_PUSHBUTTON as u32) | WS_TABSTOP,
                542,
                84,
                90,
                26,
                ID_STOPBTN,
            );
            control(
                hwnd,
                w!("BUTTON"),
                "Talk",
                WINDOW_STYLE(BS_PUSHBUTTON as u32) | WS_TABSTOP,
                640,
                32,
                100,
                26,
                ID_TALK,
            );
            control(
                hwnd,
                w!("BUTTON"),
                "Live",
                WINDOW_STYLE(BS_PUSHBUTTON as u32) | WS_TABSTOP,
                640,
                84,
                100,
                26,
                ID_LIVE,
            );
            control(
                hwnd,
                w!("BUTTON"),
                "Speak (Live voice)",
                WINDOW_STYLE(BS_AUTOCHECKBOX as u32) | WS_TABSTOP,
                640,
                116,
                110,
                20,
                ID_SPEAK,
            );
            control(
                hwnd,
                w!("STATIC"),
                "Starting the brain...",
                st,
                12,
                120,
                620,
                18,
                ID_STATUS,
            );
            control(
                hwnd,
                w!("EDIT"),
                "",
                WINDOW_STYLE((ES_MULTILINE | ES_READONLY | ES_AUTOVSCROLL) as u32) | WS_BORDER | WS_VSCROLL,
                12,
                142,
                728,
                250,
                ID_LOG,
            );
        }
    }

    unsafe fn build_settings(hwnd: HWND) {
        unsafe {
            let st = WINDOW_STYLE(0);
            let edit = WINDOW_STYLE((ES_AUTOHSCROLL as u32) | WS_BORDER.0 | WS_TABSTOP.0);
            control(
                hwnd,
                w!("STATIC"),
                "Planner model (vendor:model), e.g. openrouter:anthropic/claude-haiku-5.5 or ollama:qwen3.5",
                st,
                12,
                12,
                520,
                18,
                0,
            );
            control(hwnd, w!("EDIT"), &load_provider(), edit, 12, 32, 520, 24, ID_PROVIDER);
            control(
                hwnd,
                w!("STATIC"),
                "API key for that vendor (kept in Windows Credential Manager; empty keeps the saved one)",
                st,
                12,
                66,
                520,
                18,
                0,
            );
            control(
                hwnd,
                w!("EDIT"),
                "",
                WINDOW_STYLE(edit.0 | ES_PASSWORD as u32),
                12,
                86,
                520,
                24,
                ID_KEY,
            );
            control(
                hwnd,
                w!("STATIC"),
                "Live model (optional), e.g. gemini-live:gemini-live-1 or openai-realtime:gpt-realtime",
                st,
                12,
                120,
                520,
                18,
                0,
            );
            control(
                hwnd,
                w!("EDIT"),
                &load(t::live_path(&app_data())),
                edit,
                12,
                140,
                520,
                24,
                ID_LIVE_PROVIDER,
            );
            control(
                hwnd,
                w!("STATIC"),
                "API key for the Live model's company (Credential Manager; empty keeps the saved one)",
                st,
                12,
                174,
                520,
                18,
                0,
            );
            control(
                hwnd,
                w!("EDIT"),
                "",
                WINDOW_STYLE(edit.0 | ES_PASSWORD as u32),
                12,
                194,
                520,
                24,
                ID_LIVE_KEY,
            );
            control(
                hwnd,
                w!("STATIC"),
                "Speech-to-text for Talk (optional): whisper:small on this computer, or openai:gpt-4o-mini-transcribe",
                st,
                12,
                228,
                520,
                18,
                0,
            );
            control(
                hwnd,
                w!("EDIT"),
                &load(t::stt_path(&app_data())),
                edit,
                12,
                248,
                520,
                24,
                ID_STT,
            );
            control(
                hwnd,
                w!("BUTTON"),
                "Save and restart the brain",
                WINDOW_STYLE(BS_DEFPUSHBUTTON as u32) | WS_TABSTOP,
                12,
                286,
                220,
                28,
                ID_SAVE,
            );
        }
    }

    fn tray_menu(hwnd: HWND, status: &str, running: bool) {
        unsafe {
            let Ok(menu) = CreatePopupMenu() else { return };
            let s = wide(status);
            let _ = AppendMenuW(menu, MF_STRING | MF_GRAYED, ID_STATUS, PCWSTR(s.as_ptr()));
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
            let _ = AppendMenuW(menu, MF_STRING, ID_TASK, w!("New task..."));
            let stop = if running { MF_STRING } else { MF_STRING | MF_GRAYED };
            let _ = AppendMenuW(menu, stop, ID_STOP, w!("Stop task"));
            let _ = AppendMenuW(menu, MF_STRING, ID_SETTINGS, w!("Settings..."));
            let _ = AppendMenuW(menu, MF_STRING, ID_BRAIN_LOG, w!("Show brain log"));
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
            let _ = AppendMenuW(menu, MF_STRING, ID_QUIT, w!("Quit Freefall"));
            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            let _ = SetForegroundWindow(hwnd);
            let _ = TrackPopupMenu(menu, TPM_RIGHTBUTTON, pt.x, pt.y, None, hwnd, None);
            let _ = DestroyMenu(menu);
        }
    }

    fn set_status(app: &mut App, s: &str) {
        app.status = s.to_string();
        set_text(item(app.task, ID_STATUS), s);
        let mut nid = icon_data(app.tray);
        nid.uFlags = NIF_TIP;
        fill_tip(&mut nid, &format!("Freefall: {s}"));
        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
        }
    }

    fn icon_data(hwnd: HWND) -> NOTIFYICONDATAW {
        NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: 1,
            ..Default::default()
        }
    }

    fn fill_tip(nid: &mut NOTIFYICONDATAW, s: &str) {
        let tip: Vec<u16> = s.encode_utf16().take(nid.szTip.len() - 1).collect();
        nid.szTip[..tip.len()].copy_from_slice(&tip);
    }

    fn stop_task(app: &App) {
        if let Some(c) = app.running.lock().unwrap().as_mut() {
            let _ = c.kill();
        }
    }

    /// One line to the running client: Enter ends a talk or Live, yes/no answers a confirmation.
    fn tell_client(app: &App, line: &str) -> bool {
        let mut slot = app.stdin.lock().unwrap();
        let Some(input) = slot.as_mut() else { return false };
        writeln!(input, "{line}").and_then(|_| input.flush()).is_ok()
    }

    fn set_buttons(app: &App) {
        let (talk, live) = match app.active {
            Some(t::Kind::Talk) => ("Send", "Live"),
            Some(t::Kind::Live) => ("Talk", "Stop Live"),
            _ => ("Talk", "Live"),
        };
        set_text(item(app.task, ID_TALK), talk);
        set_text(item(app.task, ID_LIVE), live);
    }

    fn ask(owner: HWND, question: &str, style: MESSAGEBOX_STYLE) -> bool {
        let q = wide(question);
        unsafe { MessageBoxW(Some(owner), PCWSTR(q.as_ptr()), w!("Freefall"), style) == IDYES }
    }

    /// Run, Talk or Live. Pressing Talk or Live again while it runs sends
    /// Enter to the client: the talk is sent, Live stops.
    fn start_request(app: &mut App, kind: t::Kind) {
        if app.running.lock().unwrap().is_some() {
            if kind != t::Kind::Text && app.active == Some(kind) {
                tell_client(app, "");
                if kind == t::Kind::Talk {
                    append_log(app.task, "Sent; transcribing.");
                    set_status(app, "Transcribing what you said...");
                    app.active = None; // a second press does nothing more
                    set_buttons(app);
                }
                return;
            }
            return append_log(app.task, "A task is running: stop it first.");
        }
        let Some(url) = app.url.clone() else {
            return append_log(app.task, "The brain is not ready yet.");
        };
        let task = text_of(item(app.task, ID_TEXT));
        let private = text_of(item(app.task, ID_PRIVATE));
        let sel = unsafe { SendMessageW(item(app.task, ID_MODE), CB_GETCURSEL, None, None) }.0;
        let mode = t::MODES.get(sel.max(0) as usize).map(|m| m.1).unwrap_or("dry-run");
        let speak = unsafe { SendMessageW(item(app.task, ID_SPEAK), BM_GETCHECK, None, None) }.0 == 1;
        let request = t::Request {
            kind,
            task: task.clone(),
            mode: mode.to_string(),
            private: private.clone(),
            live_provider: load(t::live_path(&app_data())),
            speak,
        };
        let args = match t::client_args(&url, &request) {
            Ok(a) => a,
            Err(e) => return append_log(app.task, &e),
        };
        // Drive: its own question, every time, before the recipients'.
        if mode == "drive"
            && !ask(
                app.task,
                &t::drive_question(&private),
                MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2,
            )
        {
            return append_log(app.task, "Drive not allowed: nothing started.");
        }
        append_log(
            app.task,
            &match kind {
                t::Kind::Text => format!("> {task}"),
                t::Kind::Talk => "> (talk)".into(),
                t::Kind::Live => "> (Live)".into(),
            },
        );
        check_then_ask(
            app.tray.0 as isize,
            app.send.clone(),
            url,
            app.token.clone(),
            args,
            private,
            kind,
        );
    }

    fn on_save(app: &mut App) {
        let spec = match t::check_provider(&text_of(item(app.settings, ID_PROVIDER))) {
            Ok(s) => s,
            Err(e) => return error_box(&e),
        };
        let key = text_of(item(app.settings, ID_KEY));
        if !key.trim().is_empty() {
            let Some(env) = t::key_env(&spec) else {
                return error_box("Pick a vendor first: the key is saved for the planner's vendor.");
            };
            if let Err(e) = write_key(env, key.trim()) {
                return error_box(&e);
            }
            set_text(item(app.settings, ID_KEY), "");
        }
        let live = text_of(item(app.settings, ID_LIVE_PROVIDER)).trim().to_string();
        let live_key = text_of(item(app.settings, ID_LIVE_KEY));
        if !live_key.trim().is_empty() {
            let Some(env) = t::live_key_env(&live) else {
                return error_box("Name the Live model first: its key is saved for that company.");
            };
            if let Err(e) = write_key(env, live_key.trim()) {
                return error_box(&e);
            }
            set_text(item(app.settings, ID_LIVE_KEY), "");
        }
        let stt = text_of(item(app.settings, ID_STT)).trim().to_string();
        for (path, value) in [
            (t::settings_path(&app_data()), spec.as_str()),
            (t::live_path(&app_data()), live.as_str()),
            (t::stt_path(&app_data()), stt.as_str()),
        ] {
            if let Err(e) = save(path, value) {
                return error_box(&format!("Cannot save the settings: {e}"));
            }
        }
        unsafe {
            let _ = ShowWindow(app.settings, SW_HIDE);
        }
        // Stop our brain (dropping it stops it) and start one with the new settings.
        app.brain = None;
        app.url = None;
        app.token = None;
        set_status(app, "Restarting the brain...");
        start_brain(app.tray.0 as isize, app.send.clone());
    }

    fn on_event(app: &mut App, ev: Event) {
        match ev {
            Event::BrainReady {
                url,
                token,
                brain,
                note,
            } => {
                app.url = Some(url);
                app.token = token;
                app.brain = brain;
                for l in note.split("\r\n") {
                    append_log(app.task, l);
                }
                set_status(app, "Ready. Esc twice stops a task.");
            }
            Event::BrainFailed(e) => {
                append_log(app.task, &format!("The brain did not start: {e}"));
                set_status(app, "No brain: see the log, fix Settings, then Save.");
                show(app.task);
            }
            Event::Line(l) => {
                append_log(app.task, &l);
                // A confirmation: only the user's Yes allows the step; No is the default.
                if let Some(question) = t::confirm_request(&l) {
                    show(app.task);
                    let style = MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2 | MB_SETFOREGROUND | MB_TOPMOST;
                    let yes = ask(app.task, &question, style);
                    if !tell_client(app, if yes { "yes" } else { "no" }) {
                        append_log(app.task, "The task ended before the answer.");
                    }
                    unsafe {
                        let _ = PostMessageW(Some(app.tray), WM_EVENT, WPARAM(0), LPARAM(0));
                    }
                }
            }
            Event::Consent { question, args, kind } => {
                if ask(app.task, &question, MB_YESNO | MB_ICONQUESTION) {
                    set_status(
                        app,
                        match kind {
                            t::Kind::Talk => "Listening: speak, then press Send (or Ctrl+Alt+Space).",
                            t::Kind::Live => "Live: talk to it; Stop Live or Esc twice ends it.",
                            t::Kind::Text => "Running. Esc twice stops everything.",
                        },
                    );
                    app.active = Some(kind);
                    set_buttons(app);
                    let url = app.url.clone().unwrap_or_default();
                    run_task(
                        app.tray.0 as isize,
                        app.send.clone(),
                        url,
                        app.token.clone(),
                        args,
                        app.running.clone(),
                        app.stdin.clone(),
                    );
                } else {
                    append_log(app.task, "Not started: nothing was shared.");
                }
                // Events that came while the box was open were left in the channel.
                unsafe {
                    let _ = PostMessageW(Some(app.tray), WM_EVENT, WPARAM(0), LPARAM(0));
                }
            }
            Event::Done(s) => {
                append_log(app.task, &s);
                app.active = None;
                set_buttons(app);
                set_status(app, "Ready. Esc twice stops a task.");
            }
        }
    }

    extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        match msg {
            WM_TRAY => {
                let what = (lp.0 & 0xFFFF) as u32;
                if what == WM_LBUTTONUP {
                    with_app(|a| show(a.task));
                } else if what == WM_RBUTTONUP || what == WM_CONTEXTMENU {
                    let (status, running) =
                        with_app(|a| (a.status.clone(), a.running.lock().unwrap().is_some())).unwrap_or_default();
                    tray_menu(hwnd, &status, running);
                }
                LRESULT(0)
            }
            WM_EVENT => {
                loop {
                    let ev = with_app(|a| a.events.try_recv().ok()).flatten();
                    let Some(ev) = ev else { break };
                    with_app(|a| on_event(a, ev));
                }
                LRESULT(0)
            }
            WM_COMMAND => {
                let id = wp.0 & 0xFFFF;
                with_app(|a| match id {
                    ID_TASK => show(a.task),
                    ID_SETTINGS => show(a.settings),
                    ID_BRAIN_LOG => {
                        let lines = a.brain.as_ref().map(|b| b.recent(40)).unwrap_or_default();
                        append_log(a.task, "--- brain log (last lines) ---");
                        for l in &lines {
                            append_log(a.task, &format!("brain: {l}"));
                        }
                        if lines.is_empty() {
                            append_log(a.task, "(this tray did not start the brain, or it printed nothing)");
                        }
                        show(a.task);
                    }
                    ID_STOP | ID_STOPBTN => stop_task(a),
                    ID_RUN => start_request(a, t::Kind::Text),
                    ID_TALK => start_request(a, t::Kind::Talk),
                    ID_LIVE => start_request(a, t::Kind::Live),
                    ID_SAVE => on_save(a),
                    ID_QUIT => {
                        stop_task(a);
                        unsafe {
                            let _ = DestroyWindow(a.tray);
                        }
                    }
                    _ => {}
                });
                LRESULT(0)
            }
            WM_HOTKEY if wp.0 as i32 == HOTKEY_TALK => {
                with_app(|a| start_request(a, t::Kind::Talk));
                LRESULT(0)
            }
            // The task and settings windows hide instead of closing.
            WM_CLOSE => {
                let is_tray = is_tray(hwnd);
                if is_tray {
                    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
                } else {
                    unsafe {
                        let _ = ShowWindow(hwnd, SW_HIDE);
                    }
                    LRESULT(0)
                }
            }
            WM_DESTROY => {
                let is_tray = is_tray(hwnd);
                if is_tray {
                    let nid = icon_data(hwnd);
                    unsafe {
                        let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
                        PostQuitMessage(0);
                    }
                }
                LRESULT(0)
            }
            _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
        }
    }

    pub fn run() -> Result<(), String> {
        unsafe {
            let instance: HINSTANCE = GetModuleHandleW(None).map_err(|e| e.to_string())?.into();
            let icon = LoadIconW(None, IDI_APPLICATION).unwrap_or_default();
            let class = WNDCLASSW {
                lpfnWndProc: Some(wndproc),
                hInstance: instance,
                hIcon: icon,
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                hbrBackground: HBRUSH((COLOR_BTNFACE.0 + 1) as usize as *mut c_void),
                lpszClassName: w!("FreefallTray"),
                ..Default::default()
            };
            if RegisterClassW(&class) == 0 {
                return Err("cannot register the window class".into());
            }
            // One tray app per user: a second launch just shows the first one's window.
            if let Ok(other) = FindWindowW(w!("FreefallTray"), w!("Freefall task")) {
                show(other);
                return Ok(());
            }
            let tray = CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                w!("FreefallTray"),
                w!("Freefall tray"),
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                Some(instance),
                None,
            )
            .map_err(|e| e.to_string())?;
            TRAY_HWND.store(tray.0 as isize, std::sync::atomic::Ordering::Relaxed);
            let task = top_window(w!("FreefallTray"), w!("Freefall task"), 780, 440).map_err(|e| e.to_string())?;
            build_task(task);
            let settings =
                top_window(w!("FreefallTray"), w!("Freefall settings"), 560, 370).map_err(|e| e.to_string())?;
            build_settings(settings);

            let mut nid = icon_data(tray);
            nid.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
            nid.uCallbackMessage = WM_TRAY;
            nid.hIcon = icon;
            fill_tip(&mut nid, "Freefall: starting the brain");
            if !Shell_NotifyIconW(NIM_ADD, &nid).as_bool() {
                return Err("cannot add the notification area icon".into());
            }

            let (send, events) = channel();
            APP.with(|a| {
                *a.borrow_mut() = Some(App {
                    tray,
                    task,
                    settings,
                    events,
                    send: send.clone(),
                    brain: None,
                    url: None,
                    token: None,
                    status: "Starting the brain...".into(),
                    running: Arc::new(Mutex::new(None)),
                    stdin: Arc::new(Mutex::new(None)),
                    active: None,
                })
            });
            append_log(
                task,
                "Freefall for Windows (preview). Type a task and Run, or Talk (Ctrl+Alt+Space) and say it, or start Live. \
                 Drive (real clicks and keys) asks you first; risky steps ask again.",
            );
            if RegisterHotKey(
                Some(task),
                HOTKEY_TALK,
                MOD_CONTROL | MOD_ALT | MOD_NOREPEAT,
                VK_SPACE.0 as u32,
            )
            .is_err()
            {
                append_log(task, "Ctrl+Alt+Space is taken by another program: use the Talk button.");
            }
            show(task);
            let _ = UpdateWindow(task);
            start_brain(tray.0 as isize, send);

            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                // Tab between controls and Enter on Run in the task window.
                if IsDialogMessageW(task, &msg).as_bool() || IsDialogMessageW(settings, &msg).as_bool() {
                    continue;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            // Dropping the app stops the brain it started.
            APP.with(|a| a.borrow_mut().take());
        }
        Ok(())
    }
}
