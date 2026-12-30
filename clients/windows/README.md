# Freefall for Windows

The Windows client: the shared Rust core (`../core`) plus real Windows
backends. One binary, `freefall-windows`, talks to the brain over the loopback
WebSocket like the macOS app does.

```
freefall-windows [--brain ws://127.0.0.1:8765/v1/session]
                 [--text "..." | --voice | --voice-file WAV | --live [--live-provider SPEC] [--speak]]
                 [--mode dry-run|background|guide|drive --drive-consent]
                 [--private APP | --display N] [--seconds N] [--confirm ask|deny] [--yes]
freefall-windows --list-displays # the numbers --display takes, with the monitors' names
freefall-windows --fake ...      # fake backends, any OS: nothing captured or touched
```

- **Push to talk** (`--voice`): the default microphone (WASAPI, PCM16 24 kHz
  mono) streams to the brain until Enter; the brain transcribes it (a hosted
  speech-to-text you named, or a model on this computer such as
  `whisper:small`, `freefall speech-model install whisper:small`) and starts
  the task, printed as `task: ...`. `--voice-file` sends a WAV instead. A
  spoken "stop" stops like Esc twice.
- **Live** (`--live`): the screen and the microphone stream to the Live model
  (`--live-provider`, e.g. `gemini-live:gemini-live-1`; it needs its key),
  which talks back (`you:` and `live:` lines, its voice on the speaker with
  `--speak`) and acts through the same commands as a task, until Enter, Esc
  twice or `--seconds`.
- **Drive** (`--mode drive --drive-consent`): real clicks and keys with
  `SendInput`; the flag is the user's yes for this run (the tray asks in a
  dialog of its own). A brain gives Drive only to the app that started it
  (owner token) or when its config sets `drive_allowed`. `open` lines launch
  apps, folders and web addresses through the shell, in Drive only.
- **Confirmations** (`--confirm ask`): each `confirm.request` is printed as a
  `confirm-request: ...` line and only a `yes` line on stdin approves it;
  silence until the countdown denies. Without the flag every one is denied.

Dry-run is the default. Full screen is the default capture scope; `--private
APP` (the executable name, e.g. `notepad`) binds the session to the topmost
running instance of that app (pid plus process creation time). It also takes
the usual name of a common app whose executable has another one (`Word`,
`Calculator`), the full path of one copy, and `pid:N` for one of two copies
that run (`pid:N:start`, as the desktop app writes it, only while it is still
the same program); the brain is told the executable's name, never the folder. Background
mode needs `--private APP`: it only acts on the bound app, and a full-screen
session binds none. The client prints what it shares before the first
frame, and Windows draws its yellow capture border around it while the run
lasts. `--private WindowsTerminal` is refused: its tabs can hold other
programs, so the agent could see or type into the wrong one. Start a shell in
a console window of its own (`conhost.exe powershell`) and name the shell.
A Store app is found by its own executable (`Notepad`, `CalculatorApp`), not by
ApplicationFrameHost, which draws every Store app's frame:
`--private ApplicationFrameHost` is refused for that reason. `--private
explorer` shares folder windows only, never the desktop or the taskbar, and
is refused while no folder is open. When no window
matches, the error lists the visible windows it considered (title, executable
file name, and why each did not count); titles can name your files, so edit
them before sharing that list.
In Background (and Drive), a few apps are opened first when they are not
running: `notepad`, `CalculatorApp` (Calculator; on Windows Server calc.exe
starts the classic `win32calc`, which is bound instead), `SystemSettings` (Settings)
and `explorer` (File Explorer, which runs as the desktop and taskbar, so it
counts as open only with a folder window). Each is started from the Windows
folder by its full path, never from PATH or the current folder, without the
model keys in its environment; the client prints "<app> was not open, so
Freefall opened it to share it" and waits up to 20 s for its window. Dry run
and Guide never start anything, and any other app still has to be running.
A later `open` line that names the shared app (by its executable or its
everyday name, `open "Calculator"` for `CalculatorApp`) answers
`already-open` while that process runs, instead of a refusal.
Esc twice stops everything.

Command results and replies go to stdout. The exit status is 0 when the task
is done, when you stopped it with Esc twice, or when there was no `--text`
(a connection check); 1 when the brain stopped the task, `--seconds` ran out
first or the run failed (no brain, for one), with the reason on stderr; 2 for bad arguments, including a blank
`--text`. The Linux client (`freefall-linux`) shares this runner.

If every build script fails on Windows with `LNK1104: cannot open file
...build_script_build-*.exe`, the checkout path is too long: files under
`clients\target` add about 130 characters, and the linker cannot open paths
over 260. Clone to a shorter path, or point Cargo at a short folder for the
session:

```powershell
$env:CARGO_TARGET_DIR = "C:\ft"
```

## The tray app

`freefall-tray` (Start menu: "Freefall (tray)") puts Freefall in the
notification area, like the Mac menu bar app: a task window (task, mode,
Private app, Run and Stop, a log) and Settings (the planner as
`vendor:model`, and its API key, kept in Windows Credential Manager under
`Freefall/<KEY_ENV>`, never in a file). It starts one brain with an owner
token and runs each task with `freefall-windows` next to it, so consent,
the disclosure, Private mode, Esc twice and the owner proof are the client's.
Before a task it runs a connection check and asks, in a dialog, with the
hosted services the brain named. Talk (or Ctrl+Alt+Space) records until it
is pressed again; Live runs until it is pressed again; Drive asks in a
warning dialog of its own every time; each confirmation the brain asks for
becomes a Yes/No dialog (No is the default). Settings also hold the Live
model and its key, and the speech-to-text for Talk. Plain Win32 through
the pinned `windows` crate; decisions in `src/tray.rs`. From a source
checkout, set `FREEFALL_PYTHON` to a Python with the brain installed
(`scripts\windows\dev.ps1 setup`, then `.venv\Scripts\python.exe`).

## What each part does

| Part | Windows API | Decisions (tested on any OS) |
|---|---|---|
| Process identity, window list | `OpenProcess` + `GetProcessTimes` (exited processes refused), `EnumWindows`, `IsWindowVisible`, `IsIconic`, `DWMWA_CLOAKED`, `DWMWA_EXTENDED_FRAME_BOUNDS` | `winlist.rs` |
| Capture, full screen | Windows.Graphics.Capture monitor item, D3D11 staging readback, WIC JPEG | `frame.rs` (crop, fit the longer edge to 1920) |
| Capture, Private mode | one capture item per top-level window of the target, composited on black; no window or a failed window capture means no frame; a menu, list or dialog Windows refuses a capture item for (0x80070057) is drawn by `PrintWindow` into a bitmap of its own, unless its app keeps it out of pictures (`GetWindowDisplayAffinity`), it is drawn at another scale than it is shown, or it does not answer: then it is black; `Frame.owner` is the target; a window that grows past its capture gets a new one at the new size, started after the old one is closed (Windows 10 sends nothing to a second capture of the same window); until the new one sends its first frame the old cut-off picture is not used: if it does not start or sends nothing in 2 s, the grab fails and the next one opens a fresh capture | `frame.rs` (composite), `winlist.rs` (paint order) |
| Accessibility | `IUIAutomation`, `ElementFromHandleBuildCache` on the target's windows, one cache request (control view, subtree) | `uia.rs` (`to_ax`, rect mapping, re-locating an element) |
| Password manager windows (desktop apps) | The visible part blacked out of every frame before JPEG, full screen and Private mode: windows whose app image (QueryFullProcessImageNameW) is 1Password, Bitwarden, KeePassXC, KeePass, Dashlane, LastPass, Proton Pass, Keeper, Enpass, NordPass, Password Safe or CredentialUIBroker, and Explorer's window titled exactly "Credential Manager"; a window above covers it unless it is layered, click-through (WS_EX_LAYERED, WS_EX_TRANSPARENT) or left out of capture (GetWindowDisplayAffinity); the list is read before and after each grab; `--show-password-managers` turns it off | `winlist.rs` (`password_manager_rects`), `win/capture.rs` |
| Password fields in the picture | Blacked out of every frame before JPEG, full screen and Private mode: elements UI Automation reports as `IsPassword` (bounds only, `FindAllBuildCache` on each window in the picture) and edit boxes with `ES_PASSWORD`, the one with the keyboard covers its whole window when the app gives no bounds. The window in front is asked after each grab, and before it too when it answers within 50 ms. A window behind is asked at most once a second, so a field that moves there in between can show. A window nobody asked yet is black; one that gave no answer (2 s, or a refusal) is left alone for 10 s and keeps the fields known before, or is sent as it is when none are known, which the log says once. No UI Automation: the same, tried again every 10 s. No list of the windows: no frame | `secrets.rs`, `win/secrets.rs` |
| Secure fields | `IsPassword` cached; the value is never in the cache request and is read afterwards for plain fields only, never for a password field or under one; a password field is never acted on by element | `uia.rs` (`reads_value`, `plan_act`) |
| Act, background | `InvokePattern`, `TogglePattern`, `SelectionItemPattern`, `ExpandCollapsePattern`, `ValuePattern.SetValue`, `SetFocus`; raw lines as messages posted to the target's own windows (`WindowFromPoint` checked against the target; under another app's window the target's own topmost window at that point; where the app ignores mouse messages, as Settings and other XAML apps do, the control at the point through UI Automation, or a `background_click` refusal; a drag is refused; keys stay in the main window the task last acted in, or a new one of the app that took the keyboard, and go to the target thread's focus or caret window, and a focus, caret or active window of another process (a WebView2 or browser embed) refuses the line with `off_target_window`; with neither, the window of the last `click` or `double` line (a drag, hold or scroll never sets it) or a unique visible writable `Edit`/`RichEdit*` child such as Windows 11 Notepad's `RichEditD2DPT`, never guessing across multiple fields; a window beyond focus and caret that is, holds or may be a password field (`ES_PASSWORD` on any edit by its real class, so WinForms and VCL too, or UIA `IsPassword` on it or inside it; unreadable counts as one) refuses the line rather than sending it to another field, and a click on the top window itself or on a window that is gone falls back to the active window (UIA calls time out after 2 s, and a hung app counts as unreadable); plain text typing is read back through UIA `TextPattern`/`ValuePattern` afterwards, never from a password field or one under it: text that changed in any way counts as delivered (autocomplete, autocorrect, a length limit), and only a field left unchanged for 1 s, and still unchanged 300 ms after its UI thread answers a message, fails with `type_not_delivered` (a thread that does not answer within 2 s is not checked)). The pointer never moves. Shortcuts with modifiers need drive mode. | `uia.rs` (`plan_act`), `background.rs` (`verify_typed`), `winlist.rs` (`background_key_target`) |
| Act, drive | `SendInput`, every record tagged `EVENT_TAG` in `dwExtraInfo`; typed text goes one character per call with a 15 ms pause at every length (one burst lost and repeated characters in Windows 11 Notepad, and squeezing long lines down to 6 ms still corrupted 2,000-character runs, public #939); the brain refuses a Drive `type` line over 1,000 characters (about 15 s) and tells the model to split it; before each character after the first, a user key or button press, a scroll, lost hooks, a held modifier or another window in front stops the line and lets go of held keys; refused while the user holds left or right Shift, Ctrl, Alt or Win (keys the agent holds itself are left out); in Private mode every point and press must be on the target's window and keys go out only while it is in front; punctuation through `VkKeyScanExW` on the foreground layout, except `=`, `-`, `,` and `.` with Ctrl or Win, whose key is the same on every layout; swapped mouse buttons (`SM_SWAPBUTTON`) are followed | `keys.rs` (`drive`, `pace_typing`, `modifier_guard`, `require_on_target`) |
| Held keys and buttons | what the agent holds (`hold control`, `hold mouse`) is tracked and let go of on Esc twice, takeover, `release all`, a `SendInput` that Windows cuts short (including a character left half typed) and exit; `computer.input.nack` lists what was released | core `plan::Held`, `Input::release_all`; `keys.rs` |
| Esc twice, takeover | `WH_KEYBOARD_LL` and `WH_MOUSE_LL` on their own thread, never swallowing input; the session polls them between brain messages and before every command; both are put in again every 2 s, because Windows drops a slow hook without a word; if that is refused, or the hook loop fails (`GetMessageW` returns -1) the session stops as if Esc was pressed twice | `hooks.rs`, core `safety.rs`, `session.rs` (`poll_user`) |

Esc twice stops the session in every mode. Takeover (user input interrupting
the agent) applies while commands run or the agent holds a key or button,
and not in background or guide mode, as in the macOS app: the rest of the
batch never runs and held keys are let go.

While the PC is locked, the screen saver is on or a Windows permission prompt
is open, no frame is sent and no line runs in any mode, for what is captured
then is not what the user sees. The brain is told why and the task goes on
when the user's screen is back; it gives up after 30 s, or after three
minutes of waiting for the answer to a permission prompt (`desk.rs`).

Windows does not pass input meant for a window that runs as administrator to
a program that does not, in either direction: the hooks do not hear Esc there,
and clicks and keys sent there are dropped. So while such a window has focus,
no line runs in any mode and a Drive line under way is interrupted; a line
aimed at one is refused. Both errors start with `elevated_target`. Click a
normal window and the run goes on, or close the terminal running
`freefall-windows`. `--private` with an app that runs as administrator does
not start in Background and Drive, and says so in Dry run and Guide. The
levels are read from each program's token (`win/probe.rs`, `level`); one that
cannot be read counts as higher (`elevated.rs`).

Drive runs only with `--drive-consent` (the tray asks first). The drive
fixes above are tested with fakes on any OS and on a real desktop by
`tests/e2e_windows.rs` (`drive_session_clicks_and_types_with_send_input`:
SendInput clicks and typing into the fixture app).

The session sends `platform: "windows"` in `session.create`, so the brain plans
ctrl shortcuts (`cmd` is the Windows key there), the safety gate confirms
Shift+Delete and checks other combos for risk, and typed text goes through
the Windows shell deny rules.

Coordinates: the client is per-monitor DPI aware (v2), so global points are
physical pixels and every display reports scale 1. Full-screen capture uses
the primary monitor (display 1) unless `--display N` names another one; a
number that is not there ends the run before anything is shared. A display
keeps its number for the whole run, also when others are plugged in or out,
and one that is plugged in again gets its number back. At startup, `--private APP` picks the monitor
showing the largest part of the app's topmost visible window. It stays on
that monitor for the session. If you move the app to another monitor, start
a new session there.

## Tests

```
make test-windows      # every decision above, on any OS
make check-windows     # the real backends type-check for x86_64-pc-windows-msvc, warnings denied
make test-clients      # plus the real brain: tests/brain_platform.rs checks ctrl is planned for this client
```

`tests/e2e_windows.rs` runs on a real Windows desktop only (the
`windows-latest` CI job sets `FREEFALL_WINDOWS_E2E=1`): it starts the brain
with a scripted fake model and the fixture app (`src/bin/fixture.rs`: a Name
field, a Password field holding a known secret, a button), binds to the
fixture in Private mode, types into the field and presses the button through
UI Automation, and checks that the fixture saw the press, the secret never
appeared in any tree, every read and frame was the fixture's, a full-screen
frame is a JPEG of the primary display, and the hooks turn the user's Esc
twice into a stop while ignoring the agent's own tagged Esc.

## Windows CI coverage

The [CI workflow](../../.github/workflows/ci.yml) runs Clippy and the Rust
client tests on a Windows runner, then the desktop end-to-end tests against
the fixture app: capture, UI Automation and the hooks. The separate `msi` job
builds the installer, then installs, checks and removes it.

Try the release on your own setup and report differences, especially for
particular apps, Windows versions and display configurations.

## Packaging

`packaging/build-msi.ps1` builds `Freefall-<version>-x64.msi` (WiX 5, pinned):
the release client in `bin\` (added to PATH), the python.org Windows
embeddable Python in `brain\python\` (version and SHA-256 pinned in the
script), the brain and its dependencies next to it, and `freefall.cmd`, the Start
menu entry. `bin\` (on PATH) also holds `freefall-brain`, which starts the
brain on loopback (arguments pass through, e.g. `--port 8799`), and
`freefall`, its command line (`freefall doctor`): pip's console-script
launchers (`freefall-brain.exe`, `freefall.exe`, written by
`packaging/make_launcher.py` with the pip pinned in
`packaging/build-pip-lock.txt`), pointed at the bundled Python. They hand the
arguments on as typed, so cmd.exe never parses them a second time (public
#2555: a `.cmd` with `%*` ran whatever followed an unquoted `&`). All three
work by name in a new terminal (public #1105).

- **Started by hand.** `freefall-windows` run from a terminal, without
  `--fake`, starts the bundled brain itself when nothing listens at `--brain`
  (public #1213: it used to stop at "connection refused"). It finds the brain
  one folder above its own `bin\` (`brain\python\python.exe`), runs it the
  way `freefall-brain` does on the `--brain` port, waits up to a minute
  for it to listen, prints its notes (a missing model key, for one), and
  stops it when the run ends; the brain also exits when the client's pipe to
  it closes. If the brain exits before it listens, never listens, or dies
  during the run, the error ends with the brain's own output, one `brain:`
  line each. `--fake` never starts one (it is the Start menu entry's check),
  and a client outside an install adds how to start a brain to "cannot reach
  the brain".

- **A key set after the brain started.** Windows gives a variable set in
  Settings or with `setx` only to programs started after it, so a brain that
  was already running kept saying the key was missing. Before it reports a
  model key missing, the brain now reads that key's variable (and no other)
  from the user's and the system's environment variables in the registry,
  takes it, and prints a `note:` naming the variable, never its value. A key
  set only in one terminal (`$env:NAME = ...`) never reaches a brain started
  elsewhere: the client then prints that this terminal has the key and the
  brain does not, and to close the "Freefall brain" window and start
  Freefall again, instead of asking to set the key a second time.

- **The brain proves it is ours.** A brain the client or the Start menu entry
  starts gets a fresh 32-byte owner token: from the client on its stdin, from
  the entry in `FREEFALL_OWNER_TOKEN` (a batch file cannot keep a stdin open;
  it makes the token with the bundled Python). Every client run sends a fresh
  nonce and HMAC-SHA256(token, "freefall owner app\n" + nonce) in
  `session.create` and needs HMAC-SHA256(token, "freefall owner brain\n" +
  nonce) back in `session.created`: the Mac app's handshake. Until then the
  client acts on nothing the brain sends (no command, element table or
  confirmation reply), and without it the run stops with "brain not
  verified" before any frame. The token never crosses the socket. If another
  program (not a Freefall brain) holds the asked port, the client starts its
  brain on the next free one, up to 10 ports on. A brain started by hand
  (`freefall-brain`, no token) is used as it is, and the run prints
  "brain not verified: this launch did not start the brain".

- **A second launch.** A brain started with a token serves only the
  Freefall that started it. A second Start menu launch, or
  `freefall-windows` in a terminal, while that brain runs is refused by
  it: the client says "another Freefall is running ... Close that Freefall
  first (on Windows, the "Freefall brain" window on the taskbar)" and exits
  3, and the Start menu entry prints "Freefall is already running" at once
  instead of waiting a minute for a second brain that cannot get the port.
  If the first launch's brain window was closed, `freefall-windows` starts
  its own brain with a fresh token.

- **Keys and hosted services.** The brain the client or the Start menu entry
  starts keeps the keys set in the shell (that is where the planner's key
  lives on Windows), but runs with `serve --only-named-hosted`: the safety
  check and speech-to-text use a hosted model only when you named one
  (`decider` / `stt` in the brain's config file,
  `%USERPROFILE%\.config\freefall\config.toml`, `FREEFALL_DECIDER` /
  `FREEFALL_STT`, or `--decider` / `--stt` to `freefall-brain`).
  Otherwise the safety check is the offline `local` checker and push to talk
  is off, even with `OPENAI_API_KEY` set, and the brain prints a `note:`
  saying so (public #1250). Every run then prints which hosted services the
  brain sends the screen, text or audio to, from its `session.created`, for
  example `hosted services the brain sends screen, text or audio to:
  Anthropic (planner)`. A self-hosted server is named when its
  `FREEFALL_<VENDOR>_BASE_URL` in this shell is not loopback; an
  OpenAI-compatible server without one is named as "set in the brain's
  config". `freefall-brain` run by hand does not add the flag.

- **What a user sees.** The installer shows the license, its progress and a
  last page that says where Freefall was installed and that it is in the
  Start menu (WiX's UI extension, pinned to the WiX version). The Start menu
  entry "Freefall" (all users) runs `freefall.cmd`. It first says that the
  Windows preview plans each task and shows what it would do, and does not
  click or type yet. It starts the brain in its own minimized window through
  `freefall-brain`, unless a brain already answers. It waits up to a
  minute for the connection check to pass (`freefall-windows --fake` with no
  task: fake backends, so the check installs no input hooks and captures no
  screen), then asks for tasks and runs each one with `freefall-windows` in
  dry-run. `cmd.exe` runs it, so no new program ships for it; the build
  writes it with CRLF line ends. Apps and features lists Freefall
  with links to the project and its issues, and removes it.
- **Package check.** Before installing anything, the `msi` CI job and the
  release job run `scripts/ci/check_msi.py tables` on the built MSI. It reads
  the MSI's own database and fails unless it ships `freefall.cmd`,
  `bin\freefall.exe`, `bin\freefall-brain.exe`, the client, the brain's `python.exe` and
  `LICENSE.txt`, the Start menu entry running `freefall.cmd`, the PATH entry,
  the setup pages and the upgrade code. The v0.2.0 MSI had no launchers, no
  Start menu entry and no setup pages (public #1440, #1462). The same script
  runs locally with msitools: `python3 scripts/ci/check_msi.py tables <msi>`.
- **No Visual C++ runtime needed.** The client links the C runtime in
  (`+crt-static`): a clean Windows has no Visual C++ runtime, and the
  v0.2.0 client needed `VCRUNTIME140.dll`. The CI runners have that runtime,
  so the build checks the client's imports (`check_msi.py imports`) instead.
- **Install check.** The `msi` CI job and the release job run
  `packaging/check-msi.ps1` on the runner after the build. It installs the
  MSI silently and checks the Apps and features entry (name, version,
  publisher, uninstall command), the Start menu entry and its target, the
  installed files, that the installed brain imports, and, with the PATH a
  new terminal gets, that `freefall`, `freefall-brain` and `freefall-windows`
  are found by name and the brain starts by name, and that an argument such as
  `a&echo PWNED` reaches `freefall` and `freefall-brain` whole from cmd.exe,
  PowerShell and a program's argument list, with nothing else run. The
  build checks that both launchers are the pinned pip's `t64.exe`
  (`check_msi.py launchers`). Then it uninstalls
  and checks that the entry, the Start menu entry and the folder are gone.

- **Signed Python.** Windows Smart App Control, which runs only signed or
  reputable code, blocked the unsigned `_asyncio.pyd` and `_overlapped.pyd` of
  the earlier standalone CPython, so the brain could not start (public #810).
  python.org's embeddable Python is signed, and the build fails unless every
  `.exe`, `.dll` and `.pyd` in it has a valid signature from an exact,
  expected signer, matched by certificate thumbprint and common name: the
  Python Software Foundation for everything except `vcruntime140.dll` and
  `vcruntime140_1.dll`, which are Microsoft's: their own signature ("Microsoft
  Windows Software Compatibility Publisher"), or the Windows system catalog's
  ("Microsoft Windows"), which Windows can report instead because it ships the
  same DLLs. The SHA-256 pin on the archive fixes the files themselves. A
  failed check lists every file that did not match.
- **Hash-locked dependencies,** as the macOS DMG does: every dependency is an
  exact pin in `pyproject.toml` (with `pywin32`, mcp's Windows-only
  dependency, under a `sys_platform == 'win32'` marker), installed from
  `scripts/brain-lock-windows.txt` (`python3 scripts/dmg_brain.py lock`
  regenerates it with `uv pip compile --python-platform x86_64-pc-windows-msvc
  --generate-hashes`) with `--require-hashes --no-deps`, wheels only, from
  PyPI only, with `PIP_CONFIG_FILE` set to the null device and no `PIP_*`
  variable from the build machine. The build fails if the lock and the pins
  differ or if pip installed anything that is not an exact pin. The embeddable
  Python has no pip, so a host Python of the same minor version installs into
  its `Lib\site-packages` through a throwaway build venv, and the brain itself
  is built offline (`--no-build-isolation --no-index`) with the locked
  setuptools.
- **Only what the brain runs,** as the macOS DMG does (`PRUNE_SITE` in
  `scripts/dmg_brain.py`). setuptools is left out after the build: its
  unsigned launchers would ship, and its `distutils-precedence.pth` would run
  at every brain start. Of pywin32 only what mcp imports stays: `pywintypes`,
  `win32api`, `win32con` and `win32job` (with `_win32sysloader` and the
  pywintypes DLL). Pythonwin, COM, ISAPI, the service host, the demos, tests,
  headers and the other extension modules are left out. The build, and the
  install check on the installed copy, import these modules and fail if they
  do not load.
- **Still unsigned:** the client and the compiled parts of some dependency
  wheels (cffi, cryptography, msgpack, pillow, pydantic-core, pywin32,
  rpds-py, websockets). The build prints them; Smart App Control judges those
  by reputation.
- **Isolated brain:** `freefall-brain` runs `python.exe -I -B`, so user
  site-packages, `PYTHONPATH` and `PYTHONUSERBASE` cannot load code into it.
- **No build-machine paths:** the client is built with `--remap-path-prefix`
  for the checkout and the cargo home, pip installs with `--no-compile`,
  `direct_url.json` and the console-script launchers are removed, byte-code is
  compiled once with
  `python -B -m compileall -f -s <stage> -p brain\python --invalidation-mode unchecked-hash`,
  and the build fails if any staged file still names the checkout, the stage
  folder or the cargo home.

It builds a file; it does not sign, upload or publish. The `msi` CI job runs it
on every pull request, with Python 3.13 as the host.

```
pwsh clients/windows/packaging/build-msi.ps1 -HostPython python
```
