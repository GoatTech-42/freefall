# Installing the Freefall app (Windows and Linux)

The Tauri app is a tray icon with a popover. Builds are **unsigned**: no code-signing certificate and no
notarization. Check the download against `SHA256SUMS` before installing. For macOS the Swift app (`app/`) is the
primary build; a dmg from this shell is an alternate artefact only.

Nothing here has been run on Windows or macOS by the people who wrote it. Linux packages were built and the deb was
extracted and run under a virtual display only.

## Linux (deb, rpm, AppImage)

```
sha256sum --check SHA256SUMS
sudo apt install ./Freefall_0.3.0_amd64.deb        # Debian, Ubuntu
sudo dnf install ./Freefall-0.3.0-1.x86_64.rpm     # Fedora
chmod +x Freefall*.AppImage && ./Freefall*.AppImage
```

The package depends on WebKitGTK 4.1, GTK 3 and the AppIndicator library. Voice wants `pipewire-bin` (`pw-record`)
or `alsa-utils` (`arecord`); spoken replies want `speech-dispatcher` (`spd-say`); Private mode wants `at-spi2-core`.
The brain's Python is bundled in the package.

Limits:
- **Wayland:** no global talk shortcut (use the Talk button in the popover); screen capture and Drive go through
  the desktop portals and ask each session; free-positioned overlays are not guaranteed. None of this has been run.
- **GNOME:** shows no tray icon without the AppIndicator extension. The onboarding permissions page says so; open
  the app from its launcher entry meanwhile.
- **Secret Service** (GNOME Keyring or KWallet) is needed to store keys. Without one, the key panel shows the
  error and the brain starts without keys.
- X11 is the best supported session (capture, Drive by XTest, global shortcut, Esc twice by XInput2).

## Windows (MSI, NSIS)

```
Get-FileHash .\Freefall_0.3.0_x64_en-US.msi -Algorithm SHA256     # compare with SHA256SUMS
```

Windows SmartScreen warns about unsigned installers: choose More info, then Run anyway, only after the checksum
matches. WebView2 (Windows 11 has it) is downloaded by the installer if missing. The brain is the python.org
embeddable Python, checked against its pin and the Python Software Foundation's signatures at build time.

Limits:
- Windows hides input to **elevated (administrator) windows**: Esc twice may not reach Freefall while one has
  focus. Click another window first, or use Stop.
- Nothing needs to be granted for the screen or accessibility. Microphone access is in Windows Settings, Privacy.
- Drive mode is written but has never run on a Windows desktop.

## macOS

Use the Swift app. The Tauri dmg is built by `clients/app/packaging/build-macos.sh` as an alternate artefact: it
is unsigned, so Gatekeeper blocks it until you allow it in System Settings, Privacy and Security. It has the fake
backends only.

## Drive mode

Off by default. Turn it on in Settings, Drive mode, after reading what it does: it uses your real mouse and keyboard.
If you touch the mouse or keyboard while it works, it stops its steps and lets go of held keys; Esc twice stops
everything. It works only with the brain the app started itself (turn on "Start the brain automatically").

## Building from source

See `README.md` in this folder: `packaging/build-linux.sh`, `packaging/build-windows.ps1`,
`packaging/build-macos.sh`. They build files and never upload.
