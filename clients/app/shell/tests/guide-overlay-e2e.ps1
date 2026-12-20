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
using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Text;

[StructLayout(LayoutKind.Sequential)]
public struct FreefallPoint { public int X; public int Y; }

[StructLayout(LayoutKind.Sequential)]
public struct FreefallRect { public int Left; public int Top; public int Right; public int Bottom; }

public static class FreefallOverlayNative {
    public static string ProbeHitDiagnostics { get; private set; } = string.Empty;

    const int GWL_EXSTYLE = -20;
    const uint GA_ROOT = 2;
    const uint GW_HWNDNEXT = 2;
    const long WS_EX_TOPMOST = 0x00000008L;
    const uint WM_NCHITTEST = 0x0084;
    const int HTCLIENT = 1;
    const int WHITE_BRUSH = 0;
    const int ERROR_CLASS_ALREADY_EXISTS = 1410;
    const string PROBE_WINDOW_CLASS = "FreefallProbeHitTarget";

    [UnmanagedFunctionPointer(CallingConvention.Winapi)]
    delegate IntPtr ProbeWindowProcedure(IntPtr hWnd, uint message, IntPtr wParam, IntPtr lParam);
    static readonly ProbeWindowProcedure ProbeWindowProcedureInstance = ProbeWindowProc;
    static bool probeWindowClassRegistered;

    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    struct ProbeWindowClassEx {
        public uint cbSize;
        public uint style;
        [MarshalAs(UnmanagedType.FunctionPtr)] public ProbeWindowProcedure lpfnWndProc;
        public int cbClsExtra;
        public int cbWndExtra;
        public IntPtr hInstance;
        public IntPtr hIcon;
        public IntPtr hCursor;
        public IntPtr hbrBackground;
        [MarshalAs(UnmanagedType.LPWStr)] public string lpszMenuName;
        [MarshalAs(UnmanagedType.LPWStr)] public string lpszClassName;
        public IntPtr hIconSm;
    }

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
    [DllImport("user32.dll")]
    static extern IntPtr GetAncestor(IntPtr hWnd, uint flags);
    [DllImport("user32.dll")]
    static extern IntPtr GetTopWindow(IntPtr hWnd);
    [DllImport("user32.dll")]
    static extern IntPtr GetWindow(IntPtr hWnd, uint command);
    [DllImport("user32.dll", EntryPoint = "GetWindowLongPtrW")]
    static extern IntPtr GetWindowLongPtr(IntPtr hWnd, int index);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    static extern int GetWindowText(IntPtr hWnd, StringBuilder text, int count);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    static extern int GetClassName(IntPtr hWnd, StringBuilder className, int count);
    [DllImport("user32.dll", EntryPoint = "RegisterClassExW", CharSet = CharSet.Unicode, SetLastError = true)]
    static extern ushort RegisterClassEx(ref ProbeWindowClassEx windowClass);
    [DllImport("user32.dll", EntryPoint = "DefWindowProcW")]
    static extern IntPtr DefWindowProc(IntPtr hWnd, uint message, IntPtr wParam, IntPtr lParam);
    [DllImport("gdi32.dll")]
    static extern IntPtr GetStockObject(int objectType);

    static IntPtr ProbeWindowProc(IntPtr hWnd, uint message, IntPtr wParam, IntPtr lParam) {
        if (message == WM_NCHITTEST) return new IntPtr(HTCLIENT);
        return DefWindowProc(hWnd, message, wParam, lParam);
    }
    static bool EnsureProbeWindowClass(IntPtr instance) {
        if (probeWindowClassRegistered) return true;
        var windowClass = new ProbeWindowClassEx {
            cbSize = (uint)Marshal.SizeOf(typeof(ProbeWindowClassEx)),
            style = 0,
            lpfnWndProc = ProbeWindowProcedureInstance,
            cbClsExtra = 0,
            cbWndExtra = 0,
            hInstance = instance,
            hIcon = IntPtr.Zero,
            hCursor = IntPtr.Zero,
            hbrBackground = GetStockObject(WHITE_BRUSH),
            lpszMenuName = null,
            lpszClassName = PROBE_WINDOW_CLASS,
            hIconSm = IntPtr.Zero,
        };
        var atom = RegisterClassEx(ref windowClass);
        if (atom == 0 && Marshal.GetLastWin32Error() != ERROR_CLASS_ALREADY_EXISTS) return false;
        probeWindowClassRegistered = true;
        return true;
    }

    public static IntPtr Find(string title) => FindWindow(null, title);
    public static bool Visible(IntPtr hWnd) => hWnd != IntPtr.Zero && IsWindowVisible(hWnd);
    public static int[] Rect(IntPtr hWnd) {
        if (hWnd == IntPtr.Zero || !GetWindowRect(hWnd, out var r)) return Array.Empty<int>();
        return new[] { r.Left, r.Top, r.Right, r.Bottom };
    }
    public static int[] ScreenSize() => new[] { GetSystemMetrics(0), GetSystemMetrics(1) };
    public static IntPtr CreateProbe() {
        var size = ScreenSize();
        var instance = GetModuleHandle(null);
        if (!EnsureProbeWindowClass(instance)) return IntPtr.Zero;
        var hWnd = CreateWindowEx(0x8u, PROBE_WINDOW_CLASS, "Freefall overlay probe", 0x90000000u,
            0, 0, size[0], size[1], IntPtr.Zero, IntPtr.Zero, instance, IntPtr.Zero);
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
        var probeRect = Rect(probe);
        var size = ScreenSize();
        GetWindowThreadProcessId(overlay, out var overlayProcess);
        GetWindowThreadProcessId(popover, out var popoverProcess);
        GetWindowThreadProcessId(pill, out var pillProcess);
        GetWindowThreadProcessId(probe, out var probeProcess);
        var overlayInfo = DescribeWindow("overlay", overlay);
        var popoverInfo = DescribeWindow("popover", popover);
        var pillInfo = DescribeWindow("pill", pill);
        var probeInfo = DescribeWindow("probe", probe);
        var eligiblePoints = 0;
        var noHwndPoints = 0;
        var probeHits = 0;
        var hitDetails = new StringBuilder();
        for (int xTenths = 1; xTenths <= 9; xTenths++) {
            for (int yTenths = 1; yTenths <= 9; yTenths++) {
                var p = new FreefallPoint { X = size[0] * xTenths / 10, Y = size[1] * yTenths / 10 };
                if (!Inside(overlayRect, p) || Inside(popoverRect, p) || Inside(pillRect, p)) continue;
                eligiblePoints++;
                var hit = WindowFromPoint(p);
                if (hit == IntPtr.Zero) {
                    noHwndPoints++;
                    hitDetails.AppendLine($"point=({p.X},{p.Y}) HWND=none owner=none");
                    continue;
                }
                GetWindowThreadProcessId(hit, out var hitProcess);
                var isProbe = hitProcess == probeProcess;
                if (isProbe) probeHits++;
                var owner = isProbe ? "probe" : hitProcess == overlayProcess || hitProcess == popoverProcess || hitProcess == pillProcess ? "app" : "other";
                var hitInfo = DescribeWindow("hit", hit);
                hitDetails.AppendLine($"point=({p.X},{p.Y}) owner={owner} {hitInfo}");
            }
        }
        ProbeHitDiagnostics = $"screen={size[0]}x{size[1]} overlayRect={FormatRect(overlayRect)} popoverRect={FormatRect(popoverRect)} pillRect={FormatRect(pillRect)} probeRect={FormatRect(probeRect)} eligible={eligiblePoints} noHwnd={noHwndPoints} probeHits={probeHits}\n{overlayInfo}\n{popoverInfo}\n{pillInfo}\n{probeInfo}\n{hitDetails}";
        return probeHits > 0;
    }
    static string DescribeWindow(string label, IntPtr hWnd) {
        if (hWnd == IntPtr.Zero) return $"{label}=none";
        GetWindowThreadProcessId(hWnd, out var processId);
        var root = GetAncestor(hWnd, GA_ROOT);
        GetWindowThreadProcessId(root, out var rootProcessId);
        return $"{label}Hwnd={FormatHandle(hWnd)} {label}Pid={processId} {label}Image=\"{ProcessImage(processId)}\" {label}Class=\"{WindowClass(hWnd)}\" {label}Title=\"{WindowTitle(hWnd)}\" {label}RootHwnd={FormatHandle(root)} {label}RootPid={rootProcessId} {label}RootImage=\"{ProcessImage(rootProcessId)}\" {label}RootClass=\"{WindowClass(root)}\" {label}RootTitle=\"{WindowTitle(root)}\" {label}RootTopmost={IsTopmost(root)} {label}RootZ={ZOrder(root)}";
    }
    static string ProcessImage(uint processId) {
        if (processId == 0) return "<no-process>";
        try {
            using (var process = Process.GetProcessById((int)processId)) {
                try {
                    var module = process.MainModule;
                    return SafeText(module == null ? process.ProcessName : module.FileName);
                } catch {
                    return SafeText(process.ProcessName);
                }
            }
        } catch (Exception error) {
            return $"<unavailable:{error.GetType().Name}>";
        }
    }
    static string WindowClass(IntPtr hWnd) {
        if (hWnd == IntPtr.Zero) return "<none>";
        var value = new StringBuilder(256);
        return GetClassName(hWnd, value, value.Capacity) == 0 ? "<unavailable>" : SafeText(value.ToString());
    }
    static string WindowTitle(IntPtr hWnd) {
        if (hWnd == IntPtr.Zero) return "<none>";
        var value = new StringBuilder(512);
        return GetWindowText(hWnd, value, value.Capacity) == 0 ? "<empty>" : SafeText(value.ToString());
    }
    static string SafeText(string value) {
        if (string.IsNullOrEmpty(value)) return "<empty>";
        value = value.Replace("\\", "\\\\").Replace("\"", "\\\"").Replace("\r", " ").Replace("\n", " ");
        return value.Length <= 160 ? value : value.Substring(0, 160);
    }
    static string FormatHandle(IntPtr hWnd) => hWnd == IntPtr.Zero ? "none" : $"0x{hWnd.ToInt64():X}";
    static bool IsTopmost(IntPtr hWnd) => hWnd != IntPtr.Zero && (GetWindowLongPtr(hWnd, GWL_EXSTYLE).ToInt64() & WS_EX_TOPMOST) != 0;
    static int ZOrder(IntPtr hWnd) {
        if (hWnd == IntPtr.Zero) return -1;
        var root = GetAncestor(hWnd, GA_ROOT);
        var current = GetTopWindow(IntPtr.Zero);
        for (int index = 0; current != IntPtr.Zero && index < 1024; index++) {
            if (current == root) return index;
            current = GetWindow(current, GW_HWNDNEXT);
        }
        return -1;
    }
    static string FormatRect(int[] r) => r.Length == 4 ? $"[{r[0]},{r[1]},{r[2]},{r[3]}]" : "<unavailable>";
    static bool Inside(int[] r, FreefallPoint p) => r.Length == 4 && p.X >= r[0] && p.X < r[2] && p.Y >= r[1] && p.Y < r[3];
    public static void CloseProbe(IntPtr hWnd) { if (hWnd != IntPtr.Zero) DestroyWindow(hWnd); }

}
'@

function Test-GuideError([int] $processId) {
  $root = [System.Windows.Automation.AutomationElement]::RootElement
  $condition = [System.Windows.Automation.PropertyCondition]::new(
    [System.Windows.Automation.AutomationElement]::ProcessIdProperty, $processId)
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
  return $false
}

function Wait-Window([string] $title, [bool] $visible, [int] $seconds, [int] $processId = 0) {
  $end = (Get-Date).AddSeconds($seconds)
  do {
    $window = [FreefallOverlayNative]::Find($title)
    if ($window -ne [IntPtr]::Zero -and [FreefallOverlayNative]::Visible($window) -eq $visible) {
      return $window
    }
    if ($processId -gt 0) {
      if (-not (Get-Process -Id $processId -ErrorAction SilentlyContinue)) {
        throw "The app process exited before window '$title' became visible."
      }
      if (Test-GuideError $processId) {
        throw "The app displayed the Guide overlay startup alert before '$title' became visible."
      }
    }
    Start-Sleep -Milliseconds 100
  } while ((Get-Date) -lt $end)
  if ($processId -gt 0) {
    $appState = if (Get-Process -Id $processId -ErrorAction SilentlyContinue) { 'running' } else { 'exited' }
    throw "Timed out waiting for window '$title' visibility to be $visible; app process was $appState."
  }
  throw "Timed out waiting for window '$title' visibility to be $visible."
}

function Wait-GuideError([int] $processId, [int] $seconds) {
  $end = (Get-Date).AddSeconds($seconds)
  do {
    if (Test-GuideError $processId) { return $true }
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
  if ($runnerIsAdministrator) {
    $script:tokenMode = 'elevated-runner-token-fallback'
    Write-Host 'Runner uses an administrator token. Standard-user path is NOT verified.'
  } else {
    $script:tokenMode = 'standard-user-runner-token'
    Write-Host "Guide overlay app token: $script:tokenMode"
  }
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
  $overlay = Wait-Window 'Freefall overlay' $true 30 $successApp.Id
  $popover = Wait-Window 'Freefall' $true 30
  $probeReceivesHits = [FreefallOverlayNative]::ProbeReceivesHit($overlay, $popover, [FreefallOverlayNative]::Find('Freefall confirm'), $probe)
  Write-Host ([FreefallOverlayNative]::ProbeHitDiagnostics)
  if (-not $probeReceivesHits) {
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
} catch {
  try { Save-Screenshot 'freefall-guide-overlay-failure.png' } catch {
    Write-Host "Could not save a failure screenshot: $($_.Exception.Message)"
  }
  throw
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
