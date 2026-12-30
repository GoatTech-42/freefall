# Freefall desktop app (Windows and Linux), Phases 1 to 4

Tauri 2 shell around the existing Rust client core. Phase 1 of `XPLAT-ROADMAP.md`.
The Swift app in `app/` (repo root) stays the macOS app; the brain is unchanged.

```
clients/app/
  core/     freefall-app-core: brain launcher, session bridge, keyring, i18n (no Tauri, tested everywhere)
  shell/    freefall-app: Tauri 2 shell (tray, popover window, commands), needs the system webview
  ui/       Vue 3 + Vite + TypeScript popover, Vitest tests
  locales/  en.json and nl.json, used by the UI and compiled into the Rust side
```

## What it does

- Tray / menu-bar item (Open, Stop the task, Quit; left click toggles the popover).
- Popover: one request box with the microphone, the mode (dry-run, background, guide; drive is shown and leads
  to its setting while it is off) and the scope (whole screen or one app), and the last task under it. Settings,
  General, Home layout switches to a conversation, with the box at the bottom. What stops a request (no key, no
  brain, nothing accepted yet) replaces the box with the one control that fixes it; a working brain is not shown.
- Brain launcher: when nothing answers on the brain URL (default `ws://127.0.0.1:8765/v1/session`,
  override with `FREEFALL_BRAIN_URL`, loopback only), it starts the brain Python and stops it on quit.
  Python is found in the Windows MSI layout (`brain\python\python.exe`), the AppImage layout
  (`python/bin/python3`), or from `FREEFALL_BRAIN_PYTHON` (a venv, for development). A brain the user
  started is never stopped.
- Bridge: runs `freefall-client-core`'s session against the brain with the OS backend (`freefall-linux`
  or `freefall-windows`, cfg-gated) or the fakes (`--fake`). One task at a time. Stop injects Esc twice into
  the session's user-input monitor, so held input is released as the client already does. Stop, in the window, the
  tray menu or its shortcut, also drops a request that still waits for the brain to start, and never waits for the
  speaker or the microphone.
- Keys: `keyring` crate (Keychain, Credential Manager, Secret Service), service `ai.freefall.app`,
  account = the env var name, as the macOS app. A key is written from the UI and never sent back; the
  only reader builds the brain's environment (plus `FREEFALL_APP_KEYS` with names only). Values print as
  `<redacted>` and are never logged. The app's own environment goes along to the brain, minus a list of well-known
  secrets of other services (`FOREIGN_SECRETS`: GitHub, AWS, npm, Hugging Face and the like). Any other name passes,
  and so does one that the brain's config file names.
- Log: `freefall.log` in the app's local data folder, two files of 512 KB at most: times and errors, never what was
  typed, said or asked. Settings, General, More opens the folder.
- A task ends after 1 hour (`TASK_SECONDS`).
- i18n: every user-facing string has Dutch and English keys; the default follows the OS language
  (webview language in the UI, locale variables for the tray). Tests fail if a key is missing in either.
- Security: CSP `default-src 'none'` with only `'self'` scripts and styles, no remote content, IPC only;
  capability allow-list: the popover its own commands, the overlay only the model and language, the pill additionally
  `confirm_answer`; event listening only; no fs, shell, http, opener or window control from any webview.

## Build and test

```
# Rust (everything except the shell; this is what `cargo test` in clients/ runs)
FREEFALL_PYTHON=$PWD/.venv/bin/python cargo test --locked --manifest-path clients/Cargo.toml -p freefall-app-core
# UI
cd clients/app/ui && npm ci && npm test && npm run build
# Shell (needs the system libraries below)
cd clients/app/ui && npm ci && npm run build
cargo build --locked --manifest-path clients/app/shell/Cargo.toml --features custom-protocol
cargo run --locked --manifest-path clients/app/shell/Cargo.toml --features custom-protocol -- --fake    # fake backends, in-memory keys
```

`FREEFALL_PYTHON` must be a Python with the brain installed; without it the integration tests print a skip
message (`core/tests/brain_e2e.rs`, against `clients/scripts/fake_brain.py`).

Linux system libraries for the shell (Ubuntu 24.04; needs sudo, not run by the build):

```
sudo apt-get install -y build-essential pkg-config libwebkit2gtk-4.1-dev libgtk-3-dev libxdo-dev libssl-dev libayatana-appindicator3-dev librsvg2-dev patchelf
```

Windows needs the WebView2 runtime (present on Windows 11). The shell is its own Cargo workspace (`clients/app/shell`, with its own `Cargo.lock`), outside `clients/Cargo.toml`, so
`make ci-rust` and `cargo test` in `clients/` do not need these libraries or a Windows resource compiler.

## Phase 2: overlay, draw layer, confirm pill, Private mode

Driven by the existing client core, which gained an additive UI view (`core/src/ui.rs`): labels, speech,
errors, task updates, drawings and confirmation requests as `UiEvent`s, and `ConfirmPolicy::Ask`. The
headless binaries set none of it and behave as before.

- Overlay window: transparent, always on top, over the display the task shares (a task in one app: the primary
  monitor), click-through (input region
  emptied after the window is shown; a click on a drawing reaches the window below). Seven companion states
  (idle, listening, thinking, working, paused, error, done) from the brain's labels, task updates, errors
  and stop. It hides a few seconds after a task ends.
- Draw layer: the v1 ink lines the brain sends to clients without the `draw` capability: `circle X Y R`,
  `arrow X1 Y1 X2 Y2`, `highlight X Y W H`, `point X Y`, `clear`, with an optional quoted label. They never
  post input, work in every mode (guide included), are acknowledged as `via: overlay`, and are converted from
  frame pixels to display points. The richer `x-draw` lines (box, step, card, ink, element-following) are not
  implemented, and `draw.event` is not sent.
- Confirm pill: a separate window (the only one that may answer). Cancel denies, Now approves, Esc cancels.
  The countdown is the brain's `countdown_s`; no answer is a denial (protocol rule), so the pill never
  approves itself. The question is shown whole, in the brain's words. Esc twice (the core's stop) denies open confirmations and clears the overlay.
- Esc twice: the real backends' monitors (XInput2 on X11, the portal shortcut on Wayland, hooks on Windows)
  are passed to the session as before; Stop in the popover injects the same event.
- Private mode: the scope menu in the request box (whole screen, or one app from the running list, with a filter). The list comes
  from X11 on Linux (needs X11 or XWayland; on Wayland the portal chooses the window) and from the window list
  on Windows (unverified). Background mode requires an app.
- Drawings are kept off password fields in Private mode (the tree is read only there); a full-screen run cannot
  know where they are.
- Settings, Privacy, More: apps the model never sees. Their windows are black in every picture, as those of password
  managers are, and such an app can not be shared on its own.
- The overlay, the pill and the popover are left out of screen pictures only while a task runs, on Windows and
  macOS. Linux has no such switch: there Freefall's own windows are in the pictures when they are on the screen.
- Not done: companion that follows the pointer, drawings on another display for a task in one app, HiDPI scaling
  of drawings beyond the core's points, `draw.event`.

## Phase 3: voice

- Push to talk: the microphone in the request box (hold) and a global shortcut (default Ctrl+Space; Ctrl+Shift+Space
  when several keyboard layouts are set, read from `setxkbmap` on Linux). The shortcut is registered from Rust
  with `tauri-plugin-global-shortcut` (press and release); no webview can register or listen to shortcuts.
  Where nothing can turn speech into text (`Settings::speech`: no local model or server, no OpenAI key, no DeepSeek
  planner), the microphone leads to that setting and the shortcut says so, before anything is recorded.
  Recorder in Settings; the backend validates it (one key, at least one modifier, no system combinations). While
  a new one is recorded the shortcuts in use are off, except Stop when there is something to stop; they are back
  when it ends, when the window loses the focus or hides, and 3 seconds after the page last said it records.
- Wayland: no global shortcut. The UI says so and the microphone in the box is the way to talk. The GlobalShortcuts
  portal is not used yet.
- Microphone behind a `Microphone` trait: a fake, a synthetic tone (`--fake`), `pw-record`/`arecord` on
  Linux (already 24 kHz mono PCM16), cpal (WASAPI) on Windows. It is opened on press and closed on release, and
  let go after 60 s if the release is lost. It is also open while its level shows in Settings, Voice, and
  during the test there, which does nothing on the screen; one that is unplugged is closed after a second. Settings names the microphone to use; one that is not
  connected is an error, never another one. Audio goes out as `audio_in` media frames (header `>BdI`, PCM16
  little endian, 40 ms chunks) and `input.audio.end`, as `Audio.swift` and the brain's `media()` expect. The
  brain transcribes it, names the task, and runs it; "No speech heard" and busy errors end the voice task.
- Spoken replies, off by default, behind a `Speaker` trait: `spd-say` on Linux (text passed after `--`),
  WinRT through the `tts` crate on Windows. Stopped by Esc twice, Stop and the talk key.
- Speech to text settings: automatic (the brain's default), an on-device model, or a Whisper server on 127.0.0.1;
  a language code; the on-device model list, download with progress and cancel, and remove, through the
  brain's own `freefall speech-model` command. Changing these restarts the brain this app started, once a
  running task has ended.
- Deviation from the plan: the `cpal` and `tts` crates are used on Windows only. On Linux they need the
  ALSA and speech-dispatcher development headers at build time (not installable here without sudo), so Linux
  drives `pw-record`/`arecord` and `spd-say` instead.

## Phase 4: onboarding and settings

- Onboarding, a tested state machine with three steps: Agent, What is sent, Ready. The disclosure cannot be
  skipped; nothing is sent before it covers everyone who would receive data (the backend refuses requests and the
  talk key until then, and the UI shows "What is sent"). "Set up later" on the first step leaves setup; the home
  page then asks for what is missing. The page left on is saved and resumes.
- Agent page: provider menu, key paste into the credential store (never shown again), "Use my ChatGPT plan"
  (runs `codex login status` from trusted folders only and keeps one category; a sign-in that this can not see is
  asked of the brain), your own server with an OpenAI-compatible address (https, or http on this computer), the Demo model (dry run or
  Guide only). A key is checked with its provider before it is saved: a refused key is not saved, and one that
  could not be checked, or whose account has no credit, is saved only when the user says so.
- Ready page: what this computer still needs, and a first dry run, offered only when a model can answer.
- Permissions per OS: Linux checks the display, the portal (Wayland), AT-SPI, a tray host and a recorder;
  Windows has nothing to grant except the microphone and says the elevated-window Esc limit.
- Settings that cannot be used (a newer version's, or a damaged file) fall back one by one; the file as it was is
  kept as `settings-unread.json`, and the home page says so.
- Settings: models, voice, brain (start automatically, the display to share when there are several, shortcuts that open Freefall and stop the task), privacy (per-app notes through the brain's
  `notes --json`, clear history, What is sent), general (language override, theme, launch at login by XDG autostart
  entry or the per-user Run key, daily update check and Check now through `update check --json`, run the guide
  again). Settings are validated JSON in the app config folder, owner-only.
- History: tasks with their result lines (the task book), search, grouped by day, Run again, Delete this task, Clear. Kept on
  this computer only (JSON, owner-only).
- Not done: update download and install (only the check), HiDPI or multi-monitor tuning, per-step timing clocks
  in History, the Live model option, the richer `x-draw` lines (the app sends no `draw` capability).

## Phase 5: Drive mode

- Consent: Settings, Drive mode. Off by default; turning it on takes a second, explicit step after the
  explanation (it uses the real mouse and keyboard; touching them stops the steps and lets go of held keys; Esc
  twice stops everything; risky actions still ask). Revoking stops a Drive task at once. The bridge refuses Drive
  without consent (`drive_gated`); the bare CLIs still refuse it.
- Owner proof: the brain grants Drive only to the app that started it. This is the client core's own owner
  handshake (`clients/core/src/owner.rs`, `ClientConfig::owner_token`, 0.3.0): the app starts its brain with a
  random owner token on its stdin only, every session sends a nonce and an HMAC-SHA256 proof, and the
  client sends and acts on nothing until the brain's session.created carries the brain's proof. Without the
  brain the app started (a brain you run yourself, auto-start off) Drive is refused with an explanation
  (`drive_owner`). The launcher also probes the port as the command-line clients do: a Freefall brain there is
  used, another program is never talked to and the app's brain moves to the next free port. It moves too when the
  brain there serves another Freefall, and when Windows keeps the port for itself. The app passes
  `--only-named-hosted`, so a key that was only in the environment it was started from never sends voice or the
  safety check to that company; a key saved in the app does name its company.
- Consent before the first frame: also the client core's (`consent.rs`, `disclosure.rs`, 0.3.0). Real runs
  name who receives the screen from the brain's own session.created (planner, safety check, speech service) and
  ask before any frame; the question appears on the confirm pill (Accept or Cancel, no answer in two minutes is
  no) and the answer is kept in `~/.freefall/client-consent.json`, shared with the command-line clients. The
  disclosure page in onboarding and Settings names the planner's company with the same code and writes the same
  file. `--fake` runs ask nothing and keep nothing.
- Linux X11: `XTestInput` now tracks what the agent holds, leaves it out of the "user holds a modifier"
  check, and lets go on takeover, Esc twice and a failed post. Before, a held Shift stayed down.
- Tests: bridge, owner proof and consent against the real brain and a stand-in that verifies the proof with the
  brain's own HMAC; `clients/linux/scripts/e2e.sh` runs Drive against the GTK fixture under Xvfb with XTest (click only
  with consent, takeover and Esc twice release Shift). User input in those tests is injected into the session
  (XTest events are always the agent's), the real XInput2 monitor and its tagging are covered separately.
- Windows Drive: written, type-checked only.

## Phase 6: packaging

`packaging/`: `make-icons.py` (icons drawn from `clients/linux/packaging/freefall.svg`), `stage-brain-linux.sh`
(the AppImage script's pins and checks), `stage-brain-windows.ps1` (steps 2 and 3 of `build-msi.ps1` copied
unchanged: pinned embeddable Python, signature checks, hash-locked wheels), `stage-brain-macos.sh`
(`scripts/dmg_brain.py`), `build-linux.sh` (deb, rpm, AppImage), `build-windows.ps1` (MSI, NSIS),
`build-macos.sh` (dmg, alternate artefact), `sums.py` (SHA256SUMS). Bundle metadata is in `tauri.conf.json`; the
brain is added as resources only through `tauri.bundle.conf.json`, so plain builds do not need it. The app finds
the brain in the bundle's resource folder (`brain/python`). Builds only: nothing is signed or uploaded.

Built and run here: deb and rpm without the brain (`build-linux.sh --no-brain`), the deb extracted and run
under Xvfb (window, CSP, brain from the resource folder with a stand-in Python, quit). Not built here: the
AppImage (Tauri's bundler downloads linuxdeploy from GitHub; it timed out), anything with the real bundled
brain (the pinned CPython download was not run), MSI, NSIS, dmg.

## Phase 7: CI

`.github/workflows/app-linux.yml`, `app-windows.yml`, `app-macos.yml`: independent, per OS: lint, unit,
integration, build (bundles with the brain, SHA256SUMS, artifact), Linux also e2e (Xvfb: X11 and Drive tests and
`scripts/smoke-linux.sh`), and on an `app-v*` tag a release job that only creates or fills a DRAFT release (the
only job with `contents: write`, in the `release` environment). Actions pinned by commit, read-only token by
default, no secrets used. `actionlint` (the repo's pinned copy) and the repo's workflow policy pass; none of it
has run on GitHub. Tauri's own bundler downloads its tools (WiX, NSIS, linuxdeploy), which this repo does not hash-pin.

## Phase 8: docs

`docs/PARITY.md` (feature checklist, only verified entries are Y), `INSTALL.md` (per OS install and limits).

## Status

| Part | State |
|---|---|
| `freefall-client-core` incl. draw, UI events, confirmations, audio | ran and passed on Linux |
| `freefall-app-core`: 90 unit tests, 11 integration tests against the real brain (fake model), a scripted brain and its own tools | ran and passed on Linux |
| UI: Vitest (170 tests, both languages), `vue-tsc`, `vite build` | ran and passed |
| Drive: consent and owner proof against the real brain and a stand-in; X11 Drive e2e (XTest, GTK fixture, takeover, Esc twice) under Xvfb | ran and passed (`clients/linux/scripts/e2e.sh`) |
| Packaging: deb and rpm built, deb extracted and run under Xvfb; SHA256SUMS; actionlint and workflow policy | ran |
| Tauri shell on Linux under Xvfb (no window manager, no compositor): popover, IPC, CSP, capabilities, overlay, pill, onboarding walk-through with the Demo model, history, settings (before the redesign of the popover), speech-model list from the real brain, shortcut recorder, Talk button and Ctrl+Space (tone microphone) through the real brain to a finished task | ran; screenshots in the session notes |
| Real microphone capture (`pw-record`) | the program path is tested with a stand-in; the real microphone was not used in tests |
| Spoken replies with a real speech engine | not run (a fake speaker and a script stand-in were tested) |
| Tray icon | created without error; not seen (no tray host under Xvfb) |
| Transparency of the overlay | not verifiable under Xvfb; the opaque overlay also hides the popover there |
| Wayland: the global shortcut is unavailable by design; screen portal paths | not run |
| Windows (`OsFactory`, cpal, tts, registry autostart, app list, tray, overlay) | `cargo check` for `x86_64-pc-windows-msvc` of `freefall-app-core` passes; the shell cannot be checked from Linux (tauri-build compiles Windows resources and needs `llvm-rc`); nothing has run on Windows |
| macOS | the shell builds only the fake backends there; the Swift app remains the macOS app; nothing run |
| Real Linux backends through the UI (X11 capture, Esc-twice monitor) | compiled, not exercised from the UI |

Under Xvfb set `GDK_BACKEND=x11 GIO_USE_PORTAL=0 GTK_USE_PORTAL=0 NO_AT_BRIDGE=1 WEBKIT_DISABLE_DMABUF_RENDERER=1`
and do not start the app inside `dbus-run-session` (the portal activation blocks window creation there).
`FREEFALL_KEEP_POPOVER=1` keeps the popover open when it loses focus (screenshots, tests).
`FREEFALL_BRAIN_PYTHON` points at a Python with the brain (a venv) for a development brain and the brain tools.
Try the overlay by hand: `python clients/app/scripts/scripted_brain.py` (prints a port), then
`FREEFALL_BRAIN_URL=ws://127.0.0.1:PORT/v1/session freefall-app --fake` and ask for anything.

## Limits

- Add `--features custom-protocol` when building the shell by hand to embed the UI (`tauri build` does it).
- Drive mode is refused by the bridge (and locked in the UI) until it is allowed in Settings, Control.
- No auto-update install, signing or packaging yet (later phases).
- `--fake` ignores the OS credential store, settings file and history file (everything is in memory).
- GNOME needs the AppIndicator extension for a tray icon; Wayland has no free-positioned popover, so the
  popover opens where the compositor puts it.
- The popover hides on focus loss and close; only the tray Quit exits.
- `keyring` uses the pure-Rust Secret Service backend (zbus 4 beside the Linux client's zbus 5); needs a
  running Secret Service (GNOME Keyring or KWallet). Without one the key field shows the error and the
  brain starts without keys.
- Icons are placeholders; no icns (macOS bundling), no signing.
- `npm audit` is clean because package.json overrides `glob` and `minimatch` (test tooling under `@vue/test-utils`)
  to patched exact versions. `typescript` is 5.9.3 because `vue-tsc` 3.4.2 does not run on TypeScript 7.
