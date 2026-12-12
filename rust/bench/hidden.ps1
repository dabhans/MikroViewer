# Starts programs on a separate Windows desktop that is never shown, so measuring doesn't open
# windows or take focus from whoever is using the PC. Dot-source this file.
Add-Type @"
using System; using System.Collections.Generic; using System.Diagnostics; using System.Runtime.InteropServices;
public static class Hidden {
  [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)] struct SI { public int cb; public string r; public string desktop; public string title; public int x, y, xs, ys, xc, yc, fill, flags; public short show, r2; public IntPtr r3, i, o, e; }
  [StructLayout(LayoutKind.Sequential)] struct PI { public IntPtr p, t; public int pid, tid; }
  delegate bool EnumProc(IntPtr h, IntPtr l);
  [DllImport("user32.dll", CharSet = CharSet.Unicode, SetLastError = true)] static extern IntPtr CreateDesktop(string n, IntPtr d, IntPtr m, int f, uint a, IntPtr s);
  [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)] static extern bool CreateProcess(string app, System.Text.StringBuilder cmd, IntPtr a, IntPtr b, bool inherit, uint flags, IntPtr env, string dir, ref SI si, out PI pi);
  [DllImport("user32.dll")] static extern bool EnumDesktopWindows(IntPtr d, EnumProc f, IntPtr l);
  [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32.dll")] static extern int GetWindowTextLength(IntPtr h);
  [DllImport("kernel32.dll")] static extern bool CloseHandle(IntPtr h);
  [DllImport("kernel32.dll")] static extern IntPtr OpenProcess(uint a, bool i, int pid);
  [DllImport("kernel32.dll")] static extern bool QueryProcessCycleTime(IntPtr h, out ulong c);
  [DllImport("kernel32.dll")] static extern bool QueryThreadCycleTime(IntPtr h, out ulong c);
  [DllImport("kernel32.dll")] static extern IntPtr GetCurrentThread();
  static IntPtr desk = IntPtr.Zero;
  static void Open() { if (desk == IntPtr.Zero) { desk = CreateDesktop("mv-bench", IntPtr.Zero, IntPtr.Zero, 0, 0x10000000, IntPtr.Zero); if (desk == IntPtr.Zero) throw new System.ComponentModel.Win32Exception(); } }
  public static int Start(string exe, string args) {
    Open();
    var si = new SI(); si.cb = Marshal.SizeOf(typeof(SI)); si.desktop = "mv-bench"; PI pi;
    if (!CreateProcess(null, new System.Text.StringBuilder("\"" + exe + "\" " + args), IntPtr.Zero, IntPtr.Zero, false, 0x08000000, IntPtr.Zero, null, ref si, out pi)) throw new System.ComponentModel.Win32Exception();
    CloseHandle(pi.p); CloseHandle(pi.t); return pi.pid;
  }
  public static bool HasWindow(int pid) {
    bool found = false;
    EnumDesktopWindows(desk, (h, l) => { uint p; GetWindowThreadProcessId(h, out p); if (p == pid && IsWindowVisible(h) && GetWindowTextLength(h) > 0) { found = true; return false; } return true; }, IntPtr.Zero);
    return found;
  }
  // Milliseconds from start until the main window is visible.
  public static double TimeToWindow(string exe, string args, out int pid) {
    Open(); var sw = Stopwatch.StartNew(); pid = Start(exe, args);
    while (sw.ElapsedMilliseconds < 30000) { if (HasWindow(pid)) return sw.Elapsed.TotalMilliseconds; System.Threading.Thread.Sleep(1); }
    return -1;
  }
  // CPU cycles used so far. Windows' normal process times are sampled in 15.6 ms ticks, too coarse here.
  public static ulong Cycles(int pid) { var h = OpenProcess(0x1000, false, pid); ulong c = 0; if (h != IntPtr.Zero) { QueryProcessCycleTime(h, out c); CloseHandle(h); } return c; }
  // Cycles one fully busy core uses in a second.
  public static double CyclesPerSecond() {
    double best = 0;
    for (int i = 0; i < 5; i++) { ulong a, b; QueryThreadCycleTime(GetCurrentThread(), out a); var sw = Stopwatch.StartNew(); while (sw.ElapsedMilliseconds < 200) { } QueryThreadCycleTime(GetCurrentThread(), out b); best = Math.Max(best, (b - a) / sw.Elapsed.TotalSeconds); }
    return best;
  }
}
"@
function Get-Tree([int]$root) {
  $all = Get-CimInstance Win32_Process -Property ProcessId, ParentProcessId, WorkingSetSize, PrivatePageCount, KernelModeTime, UserModeTime
  $ids = @($root); $added = $true
  while ($added) { $added = $false; foreach ($p in $all) { if ($ids -contains $p.ParentProcessId -and -not ($ids -contains $p.ProcessId)) { $ids += $p.ProcessId; $added = $true } } }
  @($all | Where-Object { $ids -contains $_.ProcessId })
}
function Stop-Tree([int]$root) { & taskkill /PID $root /T /F 2>$null | Out-Null }
