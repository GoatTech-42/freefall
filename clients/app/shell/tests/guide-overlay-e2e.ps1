param(
  [Parameter(Mandatory = $true)][string] $AppPath,
  [Parameter(Mandatory = $true)][string] $UiPath,
  [Parameter(Mandatory = $true)][string] $ArtifactDirectory
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$identity = [System.Security.Principal.WindowsIdentity]::GetCurrent()
$principal = [System.Security.Principal.WindowsPrincipal]::new($identity)
$runnerIsAdministrator = $principal.IsInRole([System.Security.Principal.WindowsBuiltInRole]::Administrator)

Add-Type -AssemblyName System.Drawing
Add-Type -AssemblyName UIAutomationClient
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
using System.Security.Principal;

[StructLayout(LayoutKind.Sequential)]
public struct FreefallPoint { public int X; public int Y; }

[StructLayout(LayoutKind.Sequential)]
public struct FreefallRect { public int Left; public int Top; public int Right; public int Bottom; }

public static class FreefallOverlayNative {
    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    static extern IntPtr FindWindow(string className, string windowName);
    [DllImport("user32.dll")]
    static extern bool IsWindowVisible(IntPtr hWnd);
    [DllImport("user32.dll")]
    static extern bool GetWindowRect(IntPtr hWnd, out FreefallRect rect);
    [DllImport("user32.dll")]
    static extern IntPtr WindowFromPoint(FreefallPoint point);
    [DllImport("user32.dll")]
    static extern uint GetWindowThreadProcessId(IntPtr hWnd, out uint processId);
    [DllImport("user32.dll")]
    static extern int GetSystemMetrics(int index);
    [DllImport("user32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    static extern IntPtr CreateWindowEx(uint exStyle, string className, string windowName, uint style,
        int x, int y, int width, int height, IntPtr parent, IntPtr menu, IntPtr instance, IntPtr param);
    [DllImport("user32.dll")]
    static extern bool ShowWindow(IntPtr hWnd, int command);
    [DllImport("user32.dll")]
    static extern bool SetForegroundWindow(IntPtr hWnd);
    [DllImport("user32.dll")]
    static extern bool DestroyWindow(IntPtr hWnd);
    [DllImport("kernel32.dll", CharSet = CharSet.Unicode)]
    static extern IntPtr GetModuleHandle(string moduleName);

    public static IntPtr Find(string title) => FindWindow(null, title);
    public static bool Visible(IntPtr hWnd) => hWnd != IntPtr.Zero && IsWindowVisible(hWnd);
    public static int[] Rect(IntPtr hWnd) {
        if (hWnd == IntPtr.Zero || !GetWindowRect(hWnd, out var r)) return Array.Empty<int>();
        return new[] { r.Left, r.Top, r.Right, r.Bottom };
    }
    public static int[] ScreenSize() => new[] { GetSystemMetrics(0), GetSystemMetrics(1) };
    public static IntPtr CreateProbe() {
        var size = ScreenSize();
        var hWnd = CreateWindowEx(0x8u, "STATIC", "Freefall overlay probe", 0x90000000u,
            0, 0, size[0], size[1], IntPtr.Zero, IntPtr.Zero, GetModuleHandle(null), IntPtr.Zero);
        if (hWnd != IntPtr.Zero) {
            ShowWindow(hWnd, 5);
            SetForegroundWindow(hWnd);
        }
        return hWnd;
    }
    public static bool ProbeReceivesHit(IntPtr overlay, IntPtr popover, IntPtr pill, IntPtr probe) {
        var overlayRect = Rect(overlay);
        var popoverRect = Rect(popover);
        var pillRect = Rect(pill);
        var size = ScreenSize();
        var points = new[] {
            new FreefallPoint { X = size[0] / 4, Y = size[1] / 4 },
            new FreefallPoint { X = size[0] * 3 / 4, Y = size[1] / 4 },
            new FreefallPoint { X = size[0] / 4, Y = size[1] * 3 / 4 },
            new FreefallPoint { X = size[0] * 3 / 4, Y = size[1] * 3 / 4 },
            new FreefallPoint { X = size[0] / 2, Y = size[1] / 2 },
        };
        foreach (var p in points) {
            if (!Inside(overlayRect, p) || Inside(popoverRect, p) || Inside(pillRect, p)) continue;
            var hit = WindowFromPoint(p);
            GetWindowThreadProcessId(hit, out var hitProcess);
            GetWindowThreadProcessId(probe, out var probeProcess);
            if (hitProcess == probeProcess) return true;
        }
        return false;
    }
    static bool Inside(int[] r, FreefallPoint p) => r.Length == 4 && p.X >= r[0] && p.X < r[2] && p.Y >= r[1] && p.Y < r[3];
    public static void CloseProbe(IntPtr hWnd) { if (hWnd != IntPtr.Zero) DestroyWindow(hWnd); }

    [StructLayout(LayoutKind.Sequential)]
    struct SidAndAttributes { public IntPtr Sid; public uint Attributes; }

    [StructLayout(LayoutKind.Sequential)]
    struct TokenMandatoryLabel { public SidAndAttributes Label; }

    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    struct StartupInfo {
        public int cb;
        public string lpReserved;
        public string lpDesktop;
        public string lpTitle;
        public int dwX, dwY, dwXSize, dwYSize, dwXCountChars, dwYCountChars;
        public int dwFillAttribute, dwFlags;
        public short wShowWindow, cbReserved2;
        public IntPtr lpReserved2, hStdInput, hStdOutput, hStdError;
    }

    [StructLayout(LayoutKind.Sequential)]
    struct ProcessInformation {
        public IntPtr hProcess, hThread;
        public uint dwProcessId, dwThreadId;
    }

    [DllImport("kernel32.dll")]
    static extern IntPtr GetCurrentProcess();
    [DllImport("advapi32.dll", SetLastError = true)]
    static extern bool OpenProcessToken(IntPtr process, uint access, out IntPtr token);
    [DllImport("advapi32.dll", EntryPoint = "ConvertStringSidToSidW", CharSet = CharSet.Unicode, SetLastError = true)]
    static extern bool ConvertStringSidToSid(string sid, out IntPtr sidPointer);
    [DllImport("advapi32.dll", SetLastError = true)]
    static extern bool CreateRestrictedToken(IntPtr existing, uint flags, uint disableSidCount,
        ref SidAndAttributes sidsToDisable, uint deletePrivilegeCount, IntPtr privilegesToDelete,
        uint restrictedSidCount, IntPtr sidsToRestrict, out IntPtr newToken);
    [DllImport("advapi32.dll", SetLastError = true)]
    static extern bool SetTokenInformation(IntPtr token, int informationClass, IntPtr information, uint length);
    [DllImport("advapi32.dll", SetLastError = true)]
    static extern uint GetLengthSid(IntPtr sid);
    [DllImport("kernel32.dll")]
    static extern IntPtr LocalFree(IntPtr memory);
    [DllImport("kernel32.dll", SetLastError = true)]
    static extern bool CloseHandle(IntPtr handle);
    [DllImport("advapi32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    static extern bool CreateProcessAsUser(IntPtr token, string applicationName, System.Text.StringBuilder commandLine,
        IntPtr processAttributes, IntPtr threadAttributes, bool inheritHandles, uint creationFlags,
        IntPtr environment, string currentDirectory, ref StartupInfo startupInfo, out ProcessInformation processInfo);

    static void Check(bool success) {
        if (!success) throw new System.ComponentModel.Win32Exception(Marshal.GetLastWin32Error());
    }

    static IntPtr Sid(string value) {
        Check(ConvertStringSidToSid(value, out var sid));
        return sid;
    }

    public static int StartStandardUser(string appPath, string arguments, string currentDirectory) {
        const uint tokenAccess = 0x0001 | 0x0002 | 0x0008 | 0x0080;
        const uint disableMaxPrivilege = 0x0001;
        const int tokenIntegrityLevel = 25;
        const uint createUnicodeEnvironment = 0x00000400;
        Check(OpenProcessToken(GetCurrentProcess(), tokenAccess, out var existingToken));
        IntPtr adminSid = IntPtr.Zero, mediumSid = IntPtr.Zero, restrictedToken = IntPtr.Zero;
        IntPtr labelBuffer = IntPtr.Zero;
        try {
            adminSid = Sid("S-1-5-32-544");
            mediumSid = Sid("S-1-16-8192");
            var disabledAdmin = new SidAndAttributes { Sid = adminSid, Attributes = 0 };
            Check(CreateRestrictedToken(existingToken, disableMaxPrivilege, 1, ref disabledAdmin,
                0, IntPtr.Zero, 0, IntPtr.Zero, out restrictedToken));
            var labelSize = Marshal.SizeOf(typeof(TokenMandatoryLabel));
            var sidSize = checked((int)GetLengthSid(mediumSid));
            labelBuffer = Marshal.AllocHGlobal(labelSize + sidSize);
            var embeddedSid = IntPtr.Add(labelBuffer, labelSize);
            var sidBytes = new byte[sidSize];
            Marshal.Copy(mediumSid, sidBytes, 0, sidSize);
            Marshal.Copy(sidBytes, 0, embeddedSid, sidSize);
            Marshal.StructureToPtr(new TokenMandatoryLabel {
                Label = new SidAndAttributes { Sid = embeddedSid, Attributes = 0x20 }
            }, labelBuffer, false);
            Check(SetTokenInformation(restrictedToken, tokenIntegrityLevel, labelBuffer,
                (uint)(labelSize + sidSize)));
            using (var identity = new WindowsIdentity(restrictedToken)) {
                if (new WindowsPrincipal(identity).IsInRole(WindowsBuiltInRole.Administrator))
                    throw new InvalidOperationException("Restricted token still has administrator membership.");
            }
            var startup = new StartupInfo {
                cb = Marshal.SizeOf(typeof(StartupInfo)),
                lpDesktop = @"winsta0\default"
            };
            var commandLine = new System.Text.StringBuilder("\"" + appPath + "\" " + arguments);
            Check(CreateProcessAsUser(restrictedToken, appPath, commandLine, IntPtr.Zero, IntPtr.Zero,
                false, createUnicodeEnvironment, IntPtr.Zero, currentDirectory, ref startup, out var process));
            CloseHandle(process.hThread);
            CloseHandle(process.hProcess);
            return checked((int)process.dwProcessId);
        } finally {
            if (labelBuffer != IntPtr.Zero) Marshal.FreeHGlobal(labelBuffer);
            if (restrictedToken != IntPtr.Zero) CloseHandle(restrictedToken);
            if (mediumSid != IntPtr.Zero) LocalFree(mediumSid);
            if (adminSid != IntPtr.Zero) LocalFree(adminSid);
            CloseHandle(existingToken);
        }
    }
}
'@

function Wait-Window([string] $title, [bool] $visible, [int] $seconds) {
  $end = (Get-Date).AddSeconds($seconds)
  do {
    $window = [FreefallOverlayNative]::Find($title)
    if ($window -ne [IntPtr]::Zero -and [FreefallOverlayNative]::Visible($window) -eq $visible) {
      return $window
    }
    Start-Sleep -Milliseconds 100
  } while ((Get-Date) -lt $end)
  throw "Timed out waiting for window '$title' visibility to be $visible."
}

function Wait-GuideError([int] $processId, [int] $seconds) {
  $root = [System.Windows.Automation.AutomationElement]::RootElement
  $condition = [System.Windows.Automation.PropertyCondition]::new(
    [System.Windows.Automation.AutomationElement]::ProcessIdProperty, $processId)
  $end = (Get-Date).AddSeconds($seconds)
  do {
    $windows = $root.FindAll([System.Windows.Automation.TreeScope]::Children, $condition)
    foreach ($window in $windows) {
      try {
        $children = $window.FindAll([System.Windows.Automation.TreeScope]::Descendants,
          [System.Windows.Automation.Condition]::TrueCondition)
        foreach ($child in $children) {
          try {
            if ($child.Current.Name -like '*on-screen guide could not start*') { return $true }
          } catch {}
        }
      } catch {}
    }
    Start-Sleep -Milliseconds 150
  } while ((Get-Date) -lt $end)
  return $false
}

function Save-Screenshot([string] $name) {
  $size = [FreefallOverlayNative]::ScreenSize()
  $bitmap = [System.Drawing.Bitmap]::new($size[0], $size[1])
  $graphics = [System.Drawing.Graphics]::FromImage($bitmap)
  try {
    $graphics.CopyFromScreen(0, 0, 0, 0, [System.Drawing.Size]::new($size[0], $size[1]))
    $bitmap.Save((Join-Path $ArtifactDirectory $name), [System.Drawing.Imaging.ImageFormat]::Png)
  } finally {
    $graphics.Dispose()
    $bitmap.Dispose()
  }
}

function Start-TestApp([bool] $failClickThrough) {
  if ($failClickThrough) {
    $env:FREEFALL_TEST_FAIL_OVERLAY_CLICK_THROUGH = '1'
  } else {
    Remove-Item Env:FREEFALL_TEST_FAIL_OVERLAY_CLICK_THROUGH -ErrorAction SilentlyContinue
  }
  $arguments = '--fake --e2e-guide'
  if ($runnerIsAdministrator) {
    try {
      $id = [FreefallOverlayNative]::StartStandardUser($AppPath, $arguments, (Get-Location).Path)
      $script:tokenMode = 'restricted-standard-user-medium-integrity'
      Write-Host "Guide overlay app token: $script:tokenMode"
      return Get-Process -Id $id
    } catch {
      $script:tokenMode = 'elevated-runner-token-fallback'
      Write-Host "Restricted-token launch unavailable; running elevated. Standard-user path is NOT verified. $($_.Exception.Message)"
      return Start-Process -FilePath $AppPath -ArgumentList @('--fake', '--e2e-guide') -WorkingDirectory (Get-Location).Path -PassThru
    }
  }
  $script:tokenMode = 'standard-user-runner-token'
  Write-Host "Guide overlay app token: $script:tokenMode"
  return Start-Process -FilePath $AppPath -ArgumentList @('--fake', '--e2e-guide') -WorkingDirectory (Get-Location).Path -PassThru
}

function Stop-TestApp($process) {
  if ($null -ne $process -and -not $process.HasExited) {
    Stop-Process -Id $process.Id -Force
    Wait-Process -Id $process.Id -Timeout 10 -ErrorAction SilentlyContinue
  }
}

if (-not (Test-Path -LiteralPath $AppPath)) { throw "App binary not found: $AppPath" }
if (-not (Test-Path -LiteralPath (Join-Path $UiPath 'node_modules/vite/bin/vite.js'))) { throw 'Run npm ci in the UI directory first.' }
New-Item -ItemType Directory -Force -Path $ArtifactDirectory | Out-Null
$env:FREEFALL_KEEP_POPOVER = '1'
$vite = $null
$probe = [IntPtr]::Zero
$successApp = $null
$failureApp = $null
try {
  $vite = Start-Process -FilePath 'node.exe' -ArgumentList @('node_modules/vite/bin/vite.js', '--host', 'localhost', '--port', '5173', '--strictPort') -WorkingDirectory $UiPath -PassThru -NoNewWindow
  $viteEnd = (Get-Date).AddSeconds(30)
  do {
    try { Invoke-WebRequest -UseBasicParsing 'http://localhost:5173' | Out-Null; break } catch {}
    if ($vite.HasExited) { throw 'Vite exited before serving the app.' }
    Start-Sleep -Milliseconds 150
  } while ((Get-Date) -lt $viteEnd)
  if ((Get-Date) -ge $viteEnd) { throw 'Vite did not start in time.' }

  $probe = [FreefallOverlayNative]::CreateProbe()
  if ($probe -eq [IntPtr]::Zero) { throw 'Could not create the click-through test window.' }

  $successApp = Start-TestApp $false
  $overlay = Wait-Window 'Freefall overlay' $true 30
  $popover = Wait-Window 'Freefall' $true 30
  if (-not [FreefallOverlayNative]::ProbeReceivesHit($overlay, $popover, [FreefallOverlayNative]::Find('Freefall confirm'), $probe)) {
    throw 'Guide overlay appeared but did not pass pointer hits to the window below it.'
  }
  Start-Sleep -Milliseconds 400
  Save-Screenshot 'freefall-guide-overlay-success.png'
  Stop-TestApp $successApp
  $successApp = $null

  $failureApp = Start-TestApp $true
  $popover = Wait-Window 'Freefall' $true 30
  if (-not (Wait-GuideError $failureApp.Id 20)) {
    throw 'The popover did not expose the Guide overlay startup alert.'
  }
  $overlay = [FreefallOverlayNative]::Find('Freefall overlay')
  if ([FreefallOverlayNative]::Visible($overlay)) {
    throw 'The overlay stayed visible after click-through setup failed.'
  }
  Save-Screenshot 'freefall-guide-overlay-failure.png'
  Write-Host "Guide overlay run token mode: $script:tokenMode"
  Write-Host 'Guide overlay passed the Windows hit test; the failure path stayed hidden and displayed its alert.'
} finally {
  Stop-TestApp $failureApp
  Stop-TestApp $successApp
  if ($probe -ne [IntPtr]::Zero) { [FreefallOverlayNative]::CloseProbe($probe) }
  if ($null -ne $vite -and -not $vite.HasExited) {
    Stop-Process -Id $vite.Id -Force
    Wait-Process -Id $vite.Id -Timeout 10 -ErrorAction SilentlyContinue
  }
  Remove-Item Env:FREEFALL_KEEP_POPOVER -ErrorAction SilentlyContinue
  Remove-Item Env:FREEFALL_TEST_FAIL_OVERLAY_CLICK_THROUGH -ErrorAction SilentlyContinue
}
