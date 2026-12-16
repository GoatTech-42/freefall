# Cross-platform parity checklist (Tauri app, `clients/app`)

Legend. **Y** verified: the test or run happened on that OS (Linux: this work's Linux machine under Xvfb, the same
setup the `linux-e2e` and `app-linux` CI jobs use). **I** implemented, unverified: written and, where the OS allows,
type-checked, but never run on that OS by this work. **P** partial: part of it ran, the rest did not (see the note).
**N** not built.

The macOS column describes the Swift app in `app/` (still the primary macOS app). Its entries come from upstream's
own claims and were not run by this work, so they are **I** at best; nothing here marks macOS **Y**. The Tauri
shell builds on macOS with the fake backends only.

Windows entries are **I** at most: `cargo check --target x86_64-pc-windows-msvc` passes for `freefall-app-core`
(which holds the Windows factory, cpal microphone, WinRT speech, registry autostart and the owner proof); the shell
cannot be checked from Linux (its resource build needs `llvm-rc`). Nothing has run on Windows or on a Mac.

| Feature | macOS (Swift) | Windows | Linux X11 | Linux Wayland | Note |
|---|---|---|---|---|---|
| Brain launcher: starts the bundled or venv brain on loopback, stops it on quit | I | I | **Y** | I | Real `serve` started and stopped in tests; also from a deb's resource folder |
| Owner proof: the app's brain serves only the app; Drive honoured only from it | I | I | **Y** | I | The client core's handshake (0.3.0); the real brain refuses a session without proof; stand-in verifies with the brain's own HMAC |
| Tray / menu-bar icon | I | I | P | I | Created without error; no tray host under Xvfb, so not seen |
| Popover: ask, modes, task list, Stop, brain status | I | I | **Y** | I | Seen under Xvfb with IPC, CSP and capabilities; Vitest |
| Dry-run and Guide through the app | I | I | **Y** | I | Real brain with the fake model; fake backends |
| Background mode (accessibility, no pointer) | I | I | **Y** | I | X11 AT-SPI e2e |
| Private mode (one app): picker | I | I | P | I | App list code compiled and the picker tested with mocks; not exercised in the shell |
| Drive mode: consent (off by default, explicit, revocable) | I | I | **Y** | I | Settings flow, bridge gate, revoke stops a Drive task |
| Drive mode: real input, takeover and held-key release | I | I | **Y** | I | XTest against the GTK fixture; Linux held-key release was missing and is fixed. User input in tests is injected (XTest events are always the agent's) |
| Esc twice stops everything | I | I | **Y** | I | Through the core with the real X11 backends and injected user events; the XInput2 tagging of agent input is tested |
| Companion overlay (7 states), draw layer, confirm pill | I | I | P | I | Rendered, click-through verified under Xvfb; transparency needs a compositor (not run) |
| Drawings kept off password fields | I | I | **Y** | I | Private mode only (the tree is read only there); full-screen runs cannot know |
| Richer `x-draw` lines (box, step, card, ink) and `draw.event` | I | N | N | N | Not built; the app sends no `draw` capability |
| Push-to-talk global shortcut | I | I | **Y** | N | Ctrl+Space registered and recorded under Xvfb; Wayland has no global shortcut, the UI says so and offers the Talk button (P for the degrade) |
| Microphone capture, open only while held | I | I | P | I | `pw-record` path tested with a stand-in program and the tone source; the real microphone was not used in a test |
| Spoken replies (off by default) | I | I | P | I | `spd-say` argument handling tested; no real speech run |
| Local speech models: list, download, remove | I | I | P | I | Listing from the real brain ran (its runtime is not installed here); download not run |
| Onboarding (agent, what is sent, permissions, voice, practice, done) | I | I | **Y** | I | Walked through under Xvfb with the Demo model; the gates are unit tested |
| Permissions page per OS | I | I | **Y** | I | Linux checks real; Windows rows are text and the microphone is not checked |
| Settings: models, voice, shortcuts recorder, privacy | I | I | **Y** | I | Seen under Xvfb; Vitest |
| Secure key storage (credential store) | I | I | P | I | In-memory and mock stores tested; the real Secret Service was not used |
| History, What is sent, per-app notes | I | I | **Y** | I | Notes read through the real brain (add and remove were not run: they write the user's file) |
| Launch at login | I | I | P | I | XDG entry written and removed in a temp folder; not through a desktop session |
| Update check | I | I | P | I | Calls the brain's `update check`; not run (network) |
| Installer: deb, rpm | N | N | **Y** | **Y** | Built here without the brain; the deb extracted and run under Xvfb. Install with a package manager was not run (no sudo) |
| Installer: AppImage | N | N | I | I | Built by Tauri's bundler, which downloads its own tooling (linuxdeploy) from GitHub: the download timed out here, so no AppImage was built |
| Installer: MSI, NSIS | N | I | N | N | Scripts parse; never run |
| Installer: dmg from the Tauri shell | I | N | N | N | Alternate artefact; the Swift dmg stays primary; script never run |
| Brain bundled in the package | I | I | P | I | Linux staging script follows `build-appimage.sh`; the pinned CPython download was not run here |
| SHA256SUMS | I | I | **Y** | **Y** | `sums.py write` and `check` ran |
| CI workflows per OS | I | I | I | I | Written, `actionlint` and the repo's workflow policy pass; not run on GitHub |

What blocks a **Y** elsewhere: Windows and macOS need runners or hardware; Wayland needs a Wayland session with
portals; the tray needs a tray host; transparency needs a compositor; the real microphone, speech engine and
credential store need a desktop session with those services.
