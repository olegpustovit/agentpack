using System;
using System.ComponentModel;
using System.Diagnostics;
using System.IO;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;
using System.Web.Script.Serialization;

public static class LauncherFixture
{
    public static int Main(string[] args)
    {
        try
        {
            if (args.Length == 3 && args[0] == "--fixture-console")
                return TestInterrupt(args[1], uint.Parse(args[2]));
            if (Array.IndexOf(args, "--fixture-console-child") >= 0)
                return AwaitInterrupt();
        }
        catch (Exception error)
        {
            Console.Error.WriteLine(error);
            return 98;
        }
        if (args.Length == 1 && args[0] == "--version")
        {
            Console.WriteLine("1.2.3");
            return 0;
        }
        if (Array.IndexOf(args, "--fixture-exit-37") >= 0)
            return 37;
        Console.OutputEncoding = new UTF8Encoding(false);
        Console.Write(Environment.CurrentDirectory + "\0");
        foreach (var arg in args)
            Console.Write(arg + "\0");
        return 0;
    }

    private const int FixtureTimeout = 12000;
    private static readonly JavaScriptSerializer Json = new JavaScriptSerializer();
    private static readonly string Exe = Process.GetCurrentProcess().MainModule.FileName;

    private delegate bool ControlHandler(uint control);
    [DllImport("kernel32", SetLastError = true)] private static extern bool FreeConsole();
    [DllImport("kernel32", SetLastError = true)] private static extern bool AllocConsole();
    [DllImport("kernel32", SetLastError = true)] private static extern bool SetConsoleCtrlHandler(ControlHandler handler, bool add);
    [DllImport("kernel32", SetLastError = true)] private static extern bool GenerateConsoleCtrlEvent(uint control, uint group);
    [DllImport("kernel32", SetLastError = true)] private static extern bool CloseHandle(IntPtr handle);
    [DllImport("kernel32", SetLastError = true)] private static extern bool GetExitCodeProcess(IntPtr process, out uint code);
    [DllImport("kernel32", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern bool CreateProcess(string application, StringBuilder command, IntPtr processAttributes,
        IntPtr threadAttributes, bool inherit, uint flags, IntPtr environment, string directory,
        ref Startup startup, out ProcessInfo process);

    [StructLayout(LayoutKind.Sequential)]
    private struct Startup
    {
        public int size;
        public IntPtr reserved, desktop, title;
        public int x, y, xSize, ySize, xChars, yChars, fill, flags;
        public short show, extraSize;
        public IntPtr extra, input, output, error;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct ProcessInfo
    {
        public IntPtr process, thread;
        public uint pid, tid;
    }

    private static void Check(bool success, string context)
    {
        if (!success) throw new Win32Exception(Marshal.GetLastWin32Error(), context);
    }

    private static string Quote(string text) { return "\"" + text + "\""; }

    private static int TestInterrupt(string host, uint control)
    {
        TextWriter receipt = Console.Out;
        FreeConsole();
        Check(AllocConsole(), "allocate private test console");
        Check(SetConsoleCtrlHandler(null, false), "enable Ctrl+C in the private console");
        ControlHandler keepController = delegate { return true; };
        Check(SetConsoleCtrlHandler(keepController, true), "protect console controller");
        // CTRL+C addresses the private console. CTRL_BREAK addresses the launcher's group.
        uint flags = control == 1 ? 0x200u : 0u; // CREATE_NEW_PROCESS_GROUP
        var startup = new Startup { size = Marshal.SizeOf(typeof(Startup)) };
        ProcessInfo child;
        var args = new StringBuilder(Quote(host) + " --workspace " + Quote(Environment.CurrentDirectory) + " --no-progress opencode --fixture-console-child");
        Check(CreateProcess(host, args, IntPtr.Zero, IntPtr.Zero, false, flags,
            IntPtr.Zero, null, ref startup, out child), "start launcher in private console");
        using (var launcher = Process.GetProcessById((int)child.pid))
        {
            try { PinProcess(launcher); }
            finally { CloseHandle(child.process); CloseHandle(child.thread); }
            try
            {
                int agentId = int.Parse(WaitForFile("console-ready", launcher));
                using (var agent = Process.GetProcessById(agentId))
                {
                    try
                    {
                        PinProcess(agent);
                        Check(GenerateConsoleCtrlEvent(control, control == 1 ? child.pid : 0), "send interrupt");
                        ExpectExit(agent, 40 + (int)control);
                        int exit = ExpectExit(launcher, 40 + (int)control);
                        receipt.WriteLine(Json.Serialize(new { control = control, exit = exit }));
                    }
                    finally { Kill(agent); }
                }
            }
            finally { Kill(launcher); }
        }
        GC.KeepAlive(keepController);
        return 0;
    }

    private static int AwaitInterrupt()
    {
        using (var received = new ManualResetEvent(false))
        {
            int code = 99;
            ControlHandler handler = control => {
                if (control > 1) return false;
                code = 40 + (int)control;
                received.Set();
                return true;
            };
            Check(SetConsoleCtrlHandler(handler, true), "register synthetic agent handler");
            Publish("console-ready", Process.GetCurrentProcess().Id.ToString());
            received.WaitOne(FixtureTimeout);
            GC.KeepAlive(handler);
            return code;
        }
    }

    private static void Publish(string path, string value)
    {
        File.WriteAllText(path + ".tmp", value);
        File.Move(path + ".tmp", path);
    }

    private static string WaitForFile(string path, Process owner)
    {
        var deadline = Stopwatch.StartNew();
        while (!File.Exists(path))
        {
            if (owner != null && owner.HasExited)
                throw new Exception(path + ": fixture process exited " + ExitCode(owner));
            if (deadline.ElapsedMilliseconds >= FixtureTimeout) throw new TimeoutException(path);
            Thread.Sleep(5);
        }
        return File.ReadAllText(path);
    }

    private static void Kill(Process process)
    {
        if (!process.HasExited) { process.Kill(); process.WaitForExit(FixtureTimeout); }
    }

    private static int ExitCode(Process process)
    {
        uint code;
        Check(GetExitCodeProcess(process.Handle, out code), "get process exit code");
        return unchecked((int)code);
    }

    private static int ExpectExit(Process process, int? code)
    {
        if (!process.WaitForExit(FixtureTimeout))
            throw new TimeoutException("PID " + process.Id + " still running");
        int observed = ExitCode(process);
        if (observed == 99 || (code.HasValue && observed != code))
            throw new Exception("unexpected exit for PID " + process.Id + ", expected " +
                (code.HasValue ? code.ToString() : "job termination") + ", observed " + observed);
        return observed;
    }

    private static void PinProcess(Process process)
    {
        // Force .NET to keep an OS handle before a signal or a job can end the process.
        if (process.Handle == IntPtr.Zero || process.HasExited)
            throw new Exception("PID " + process.Id + " exited prematurely");
    }
}
